//! Live Windows implementation of `ControlsBackend` for the Quick Controls tab:
//! DDC/CI brightness, Core Audio volume/mute/output switching (`eConsole`, `eMultimedia`,
//! `eCommunications`), WinRT Wi-Fi & Bluetooth radios, real Wi-Fi/Bluetooth enumeration,
//! safe CloudStore Night Light toggle + warmth with 7-bit varint timestamp and backup,
//! honest Focus Assist state, and Power Overlay / Power Plan switching.
//!
//! Unit tests MUST use `MockControlsBackend` and never invoke `WindowsControlsBackend`
//! setters on a developer's PC.

use std::{ffi::OsStr, fs, os::windows::ffi::OsStrExt, path::PathBuf, ptr};

use pixel_core::island::controls::{
    AudioDevice, BtDevice, ControlsBackend, ControlsState, PowerMode, WifiNetwork,
};
use windows::{
    Devices::Radios::{Radio, RadioKind, RadioState},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{ERROR_SUCCESS, FreeLibrary, HWND, LocalFree},
        Media::Audio::{
            DEVICE_STATE_ACTIVE, EDataFlow, ERole, Endpoints::IAudioEndpointVolume,
            IMMDeviceEnumerator, MMDeviceEnumerator, eCommunications, eConsole, eMultimedia,
            eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, STGM_READ,
                StructuredStorage::PropVariantToStringAlloc,
            },
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_BINARY, REG_DWORD, RegCloseKey,
                RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
            },
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    core::{GUID, HRESULT, Interface, PCWSTR, s, w},
};

use crate::brightness;

// Windows Power Overlay GUIDs (identical to Windows Settings):
const OVERLAY_BATTERY: GUID = GUID::from_u128(0x961c_c777_2547_4f9d_8174_7d86_181b_8a7a);
const OVERLAY_BALANCED: GUID = GUID::from_u128(0);
const OVERLAY_PERFORMANCE: GUID = GUID::from_u128(0xded5_74b5_45a0_4f42_8737_4634_5c09_c238);

// Standard Windows Power Plan GUIDs (fallback / `PowerRowMode::Plans`):
const PLAN_SAVER: GUID = GUID::from_u128(0xa184_1308_3541_4fab_bc81_f715_56f2_0b4a);
const PLAN_BALANCED: GUID = GUID::from_u128(0x381b_4222_f694_41f0_9685_ff5b_b260_df2e);
const PLAN_HIGH_PERF: GUID = GUID::from_u128(0x8c5e_7fda_e8bf_4a96_9a85_a6e2_3a8c_635c);

const NIGHT_LIGHT_STATE_KEY: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate"
);
const NIGHT_LIGHT_SETTINGS_KEY: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.settings\windows.data.bluelightreduction.settings"
);
const NOTIFICATIONS_SETTINGS_KEY: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings");

/// Undocumented-but-standard Windows `IPolicyConfig` COM interface used to change
/// the default audio playback endpoint without opening Settings.
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870a_f99c_171d_4f9e_af0d_e63d_f40c_2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf867_9f50_850a_41cf_9c72_430f_2902_90c8);

/// Live Windows backend for Quick Controls.
#[derive(Default)]
pub struct WindowsControlsBackend {
    use_power_plans: bool,
}

impl WindowsControlsBackend {
    #[must_use]
    pub fn new() -> Self {
        Self {
            use_power_plans: false,
        }
    }

    pub fn set_use_power_plans(&mut self, use_plans: bool) {
        self.use_power_plans = use_plans;
    }
}

/// Captures a fresh live Windows snapshot (intended to run on a background worker thread).
#[must_use]
pub fn take_live_snapshot(use_power_plans: bool) -> ControlsState {
    let (volume, muted) = read_master_volume().unwrap_or((50, false));
    let audio_devices = list_audio_outputs();
    let output_name = audio_devices
        .iter()
        .find(|d| d.active)
        .map(|d| d.name.clone())
        .unwrap_or_else(|| "Altavoces".into());
    let wifi_on = read_radio_state(RadioKind::WiFi).unwrap_or(false);
    let bluetooth_on = read_radio_state(RadioKind::Bluetooth).unwrap_or(false);
    let night_light_on = read_night_light_enabled().unwrap_or(false);
    let night_light_strength = read_night_light_strength().unwrap_or(50);
    let focus_assist_on = read_focus_assist_active();
    let power_mode = if use_power_plans {
        read_power_plan().unwrap_or(PowerMode::Balanced)
    } else {
        read_power_overlay()
            .or_else(read_power_plan)
            .unwrap_or(PowerMode::Balanced)
    };
    let brightness = brightness::read_primary_percent();
    let wifi_networks = if wifi_on {
        list_wifi_networks()
    } else {
        Vec::new()
    };
    let wifi_ssid = wifi_networks
        .iter()
        .find(|n| n.connected)
        .map(|n| n.ssid.clone());
    let bt_devices = if bluetooth_on {
        list_bluetooth_devices()
    } else {
        Vec::new()
    };
    let bluetooth_device = bt_devices
        .iter()
        .find(|d| d.connected)
        .map(|d| d.name.clone());

    ControlsState {
        brightness,
        volume,
        muted,
        wifi_on,
        wifi_ssid,
        bluetooth_on,
        bluetooth_device,
        night_light_on,
        night_light_strength,
        focus_assist_on,
        output_name,
        power_mode,
        wifi_networks,
        bt_devices,
        audio_devices,
    }
}

impl ControlsBackend for WindowsControlsBackend {
    fn snapshot(&mut self) -> ControlsState {
        take_live_snapshot(self.use_power_plans)
    }

    fn set_brightness(&mut self, percent: u8) -> Option<u8> {
        brightness::set_primary_percent(percent)
    }

    fn set_volume(&mut self, percent: u8) -> u8 {
        let clamped = percent.min(100);
        let _ = write_master_volume(clamped);
        clamped
    }

    fn set_muted(&mut self, muted: bool) -> bool {
        let _ = write_master_mute(muted);
        muted
    }

    fn set_wifi(&mut self, enabled: bool) -> bool {
        // Never lie if Windows denies the toggle: return actual observed radio state.
        set_radio_state(RadioKind::WiFi, enabled)
            .or_else(|| read_radio_state(RadioKind::WiFi))
            .unwrap_or(false)
    }

    fn set_bluetooth(&mut self, enabled: bool) -> bool {
        set_radio_state(RadioKind::Bluetooth, enabled)
            .or_else(|| read_radio_state(RadioKind::Bluetooth))
            .unwrap_or(false)
    }

    fn set_night_light(&mut self, enabled: bool) -> bool {
        if set_night_light_enabled(enabled) {
            enabled
        } else {
            read_night_light_enabled().unwrap_or(false)
        }
    }

    fn set_night_light_strength(&mut self, strength: u8) -> u8 {
        let clamped = strength.min(100);
        if set_night_light_strength_reg(clamped) {
            clamped
        } else {
            read_night_light_strength().unwrap_or(50)
        }
    }

    fn set_focus_assist(&mut self, _enabled: bool) -> bool {
        // Windows 11 has no public non-UWP setter for Focus/DND: open Settings and
        // return the real observed state instead of faking a toggle.
        self.open_windows_settings("ms-settings:quiethours");
        read_focus_assist_active()
    }

    fn select_audio_output(&mut self, id: &str) -> Option<String> {
        if set_default_audio_endpoint(id) {
            list_audio_outputs()
                .into_iter()
                .find(|d| d.id == id)
                .map(|d| d.name)
        } else {
            None
        }
    }

    fn cycle_audio_output(&mut self) -> Option<String> {
        let devices = list_audio_outputs();
        if devices.len() < 2 {
            return devices.first().map(|d| d.name.clone());
        }
        let cur = devices.iter().position(|d| d.active).unwrap_or(0);
        let next = &devices[(cur + 1) % devices.len()];
        if set_default_audio_endpoint(&next.id) {
            Some(next.name.clone())
        } else {
            None
        }
    }

    fn set_power_mode(&mut self, mode: PowerMode) -> PowerMode {
        if self.use_power_plans {
            if write_power_plan(mode) {
                mode
            } else {
                read_power_plan().unwrap_or(PowerMode::Balanced)
            }
        } else if write_power_overlay(mode) || write_power_plan(mode) {
            mode
        } else {
            read_power_overlay()
                .or_else(read_power_plan)
                .unwrap_or(PowerMode::Balanced)
        }
    }

    fn open_windows_settings(&mut self, uri: &str) {
        let wide: Vec<u16> = OsStr::new(uri).encode_wide().chain(Some(0)).collect();
        // SAFETY: Opens a `ms-settings:` URI via ShellExecuteW.
        unsafe {
            let _ = ShellExecuteW(
                Some(HWND::default()),
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

/// Switches Windows power plan directly (used when `PowerRowMode::Plans` is chosen).
pub fn apply_power_plan(mode: PowerMode) -> PowerMode {
    if write_power_plan(mode) {
        mode
    } else {
        read_power_plan().unwrap_or(PowerMode::Balanced)
    }
}

fn read_master_volume() -> Option<(u8, bool)> {
    // SAFETY: Standard Core Audio read-only endpoint volume query.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        let scalar = vol.GetMasterVolumeLevelScalar().ok()?;
        let muted = vol.GetMute().ok()?.as_bool();
        Some(((scalar.clamp(0.0, 1.0) * 100.0).round() as u8, muted))
    }
}

fn write_master_volume(percent: u8) -> Option<()> {
    // SAFETY: Sets master volume scalar via Core Audio.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        vol.SetMasterVolumeLevelScalar(f32::from(percent.min(100)) / 100.0, ptr::null())
            .ok()?;
        if percent > 0 {
            let _ = vol.SetMute(false, ptr::null());
        }
        Some(())
    }
}

fn write_master_mute(muted: bool) -> Option<()> {
    // SAFETY: Sets master mute state via Core Audio.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
        vol.SetMute(muted, ptr::null()).ok()
    }
}

/// Enumerates all active audio playback devices and marks the current default.
#[must_use]
pub fn list_audio_outputs() -> Vec<AudioDevice> {
    // SAFETY: Standard Core Audio read-only device enumeration.
    unsafe {
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .ok()
            .and_then(|d| d.GetId().ok())
            .and_then(|raw| raw.to_string().ok());
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        let Ok(count) = collection.GetCount() else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(dev) = collection.Item(i) else {
                continue;
            };
            let Ok(id_raw) = dev.GetId() else {
                continue;
            };
            let Ok(id) = id_raw.to_string() else {
                continue;
            };
            let name = dev
                .OpenPropertyStore(STGM_READ)
                .ok()
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName).ok())
                .and_then(|prop| PropVariantToStringAlloc(&prop).ok())
                .and_then(|pw| pw.to_string().ok())
                .unwrap_or_else(|| id.clone());
            let active = default_id.as_deref() == Some(id.as_str());
            out.push(AudioDevice { id, name, active });
        }
        out
    }
}

/// Switches the default Windows playback device using `IPolicyConfig::SetDefaultEndpoint`
/// for `eConsole`, `eMultimedia`, and `eCommunications`.
fn set_default_audio_endpoint(device_id: &str) -> bool {
    let wide: Vec<u16> = OsStr::new(device_id).encode_wide().chain(Some(0)).collect();
    // SAFETY: Calls `IPolicyConfig::SetDefaultEndpoint` (vtable slot 13) on the
    // standard Windows PolicyConfig COM server.
    unsafe {
        let mut raw: *mut std::ffi::c_void = ptr::null_mut();
        let hr = windows::Win32::System::Com::CoCreateInstance::<_, windows::core::IUnknown>(
            &CLSID_POLICY_CONFIG,
            None,
            CLSCTX_INPROC_SERVER,
        );
        let Ok(unk) = hr else {
            return false;
        };
        if unk.query(&IID_POLICY_CONFIG, &mut raw).is_err() || raw.is_null() {
            return false;
        }
        type SetDefaultEndpointFn =
            unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, ERole) -> HRESULT;
        let vtable = *(raw as *const *const usize);
        let set_default: SetDefaultEndpointFn = std::mem::transmute(*vtable.add(13));
        let ok_console = set_default(raw, PCWSTR(wide.as_ptr()), eConsole).is_ok();
        let _ = set_default(raw, PCWSTR(wide.as_ptr()), eMultimedia);
        let _ = set_default(raw, PCWSTR(wide.as_ptr()), eCommunications);
        let release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
            std::mem::transmute(*vtable.add(2));
        release(raw);
        let _ = EDataFlow::default();
        ok_console
    }
}

fn read_radio_state(kind: RadioKind) -> Option<bool> {
    let radios = Radio::GetRadiosAsync().ok()?.join().ok()?;
    for i in 0..radios.Size().ok()? {
        if let Ok(radio) = radios.GetAt(i)
            && radio.Kind().ok() == Some(kind)
        {
            return Some(radio.State().ok() == Some(RadioState::On));
        }
    }
    None
}

fn set_radio_state(kind: RadioKind, on: bool) -> Option<bool> {
    let radios = Radio::GetRadiosAsync().ok()?.join().ok()?;
    let target = if on { RadioState::On } else { RadioState::Off };
    for i in 0..radios.Size().ok()? {
        if let Ok(radio) = radios.GetAt(i)
            && radio.Kind().ok() == Some(kind)
        {
            let _ = radio.SetStateAsync(target).ok()?.join().ok();
            return Some(radio.State().ok() == Some(RadioState::On));
        }
    }
    None
}

/* --------------------------------- Real Wi-Fi & Bluetooth enumeration */

#[repr(C)]
struct WlanInterfaceInfo {
    guid: GUID,
    desc: [u16; 256],
    state: u32,
}

#[repr(C)]
struct WlanInterfaceInfoList {
    num_items: u32,
    index: u32,
    items: [WlanInterfaceInfo; 1],
}

#[repr(C)]
struct Dot11Ssid {
    len: u32,
    ssid: [u8; 32],
}

#[repr(C)]
struct WlanAvailableNetwork {
    profile_name: [u16; 256],
    dot11_ssid: Dot11Ssid,
    bss_type: u32,
    num_bssids: u32,
    connectable: i32,
    not_connectable_reason: u32,
    num_phy_types: u32,
    phy_types: [u32; 8],
    more_phy_types: i32,
    signal_quality: u32,
    security_enabled: i32,
    default_auth: u32,
    default_cipher: u32,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
struct WlanAvailableNetworkList {
    num_items: u32,
    index: u32,
    items: [WlanAvailableNetwork; 1],
}

/// Lists available Wi-Fi networks via `wlanapi.dll` (returns empty if no Wi-Fi adapter
/// or if Windows location permission is not granted).
fn list_wifi_networks() -> Vec<WifiNetwork> {
    // SAFETY: Standard dynamic calls to `wlanapi.dll`, always closing handles and freeing memory.
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("wlanapi.dll")) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let (Some(p_open), Some(p_enum), Some(p_list), Some(p_free), Some(p_close)) = (
            GetProcAddress(lib, s!("WlanOpenHandle")),
            GetProcAddress(lib, s!("WlanEnumInterfaces")),
            GetProcAddress(lib, s!("WlanGetAvailableNetworkList")),
            GetProcAddress(lib, s!("WlanFreeMemory")),
            GetProcAddress(lib, s!("WlanCloseHandle")),
        ) {
            type OpenFn = unsafe extern "system" fn(
                u32,
                *mut std::ffi::c_void,
                *mut u32,
                *mut *mut std::ffi::c_void,
            ) -> u32;
            type EnumFn = unsafe extern "system" fn(
                *mut std::ffi::c_void,
                *mut std::ffi::c_void,
                *mut *mut WlanInterfaceInfoList,
            ) -> u32;
            type ListFn = unsafe extern "system" fn(
                *mut std::ffi::c_void,
                *const GUID,
                u32,
                *mut std::ffi::c_void,
                *mut *mut WlanAvailableNetworkList,
            ) -> u32;
            type FreeFn = unsafe extern "system" fn(*mut std::ffi::c_void);
            type CloseFn =
                unsafe extern "system" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> u32;

            let wlan_open: OpenFn = std::mem::transmute(p_open);
            let wlan_enum: EnumFn = std::mem::transmute(p_enum);
            let wlan_list: ListFn = std::mem::transmute(p_list);
            let wlan_free: FreeFn = std::mem::transmute(p_free);
            let wlan_close: CloseFn = std::mem::transmute(p_close);

            let mut negotiated = 0u32;
            let mut handle: *mut std::ffi::c_void = ptr::null_mut();
            if wlan_open(2, ptr::null_mut(), &mut negotiated, &mut handle) == 0 && !handle.is_null()
            {
                let mut if_list: *mut WlanInterfaceInfoList = ptr::null_mut();
                if wlan_enum(handle, ptr::null_mut(), &mut if_list) == 0 && !if_list.is_null() {
                    let if_count = (*if_list).num_items as usize;
                    let if_slice = std::slice::from_raw_parts((*if_list).items.as_ptr(), if_count);
                    for iface in if_slice {
                        let mut net_list: *mut WlanAvailableNetworkList = ptr::null_mut();
                        if wlan_list(handle, &iface.guid, 0, ptr::null_mut(), &mut net_list) == 0
                            && !net_list.is_null()
                        {
                            let n_count = (*net_list).num_items as usize;
                            let nets =
                                std::slice::from_raw_parts((*net_list).items.as_ptr(), n_count);
                            for net in nets {
                                let len = (net.dot11_ssid.len as usize).min(32);
                                if len == 0 {
                                    continue;
                                }
                                let ssid = String::from_utf8_lossy(&net.dot11_ssid.ssid[..len])
                                    .into_owned();
                                let connected = (net.flags & 1) != 0; // WLAN_AVAILABLE_NETWORK_CONNECTED
                                if !out
                                    .iter()
                                    .any(|existing: &WifiNetwork| existing.ssid == ssid)
                                {
                                    out.push(WifiNetwork {
                                        ssid,
                                        connected,
                                        signal_percent: net.signal_quality.min(100) as u8,
                                    });
                                }
                            }
                            wlan_free(net_list.cast());
                        }
                    }
                    wlan_free(if_list.cast());
                }
                let _ = wlan_close(handle, ptr::null_mut());
            }
        }
        let _ = FreeLibrary(lib);
        out.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then(b.signal_percent.cmp(&a.signal_percent))
        });
        out
    }
}

#[repr(C)]
struct BluetoothDeviceSearchParams {
    dw_size: u32,
    f_return_authenticated: i32,
    f_return_remembered: i32,
    f_return_unknown: i32,
    f_return_connected: i32,
    f_issue_inquiry: i32,
    c_timeout_multiplier: u8,
    h_radio: *mut std::ffi::c_void,
}

#[repr(C)]
struct SystemTimeRaw {
    words: [u16; 8],
}

#[repr(C)]
struct BluetoothDeviceInfo {
    dw_size: u32,
    address: u64,
    ul_class_of_device: u32,
    f_connected: i32,
    f_remembered: i32,
    f_authenticated: i32,
    st_last_seen: SystemTimeRaw,
    st_last_used: SystemTimeRaw,
    sz_name: [u16; 248],
}

/// Enumerates paired and connected Bluetooth devices via `BluetoothApis.dll`.
fn list_bluetooth_devices() -> Vec<BtDevice> {
    // SAFETY: Standard read-only Bluetooth device enumeration, freeing handles and DLL.
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("BluetoothApis.dll")) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let (Some(p_first), Some(p_next), Some(p_close)) = (
            GetProcAddress(lib, s!("BluetoothFindFirstDevice")),
            GetProcAddress(lib, s!("BluetoothFindNextDevice")),
            GetProcAddress(lib, s!("BluetoothFindDeviceClose")),
        ) {
            type FirstFn = unsafe extern "system" fn(
                *const BluetoothDeviceSearchParams,
                *mut BluetoothDeviceInfo,
            ) -> *mut std::ffi::c_void;
            type NextFn =
                unsafe extern "system" fn(*mut std::ffi::c_void, *mut BluetoothDeviceInfo) -> i32;
            type CloseFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;

            let find_first: FirstFn = std::mem::transmute(p_first);
            let find_next: NextFn = std::mem::transmute(p_next);
            let find_close: CloseFn = std::mem::transmute(p_close);

            let params = BluetoothDeviceSearchParams {
                dw_size: std::mem::size_of::<BluetoothDeviceSearchParams>() as u32,
                f_return_authenticated: 1,
                f_return_remembered: 1,
                f_return_unknown: 0,
                f_return_connected: 1,
                f_issue_inquiry: 0, // Never block waiting for inquiry scan.
                c_timeout_multiplier: 1,
                h_radio: ptr::null_mut(),
            };
            let mut info: BluetoothDeviceInfo = std::mem::zeroed();
            info.dw_size = std::mem::size_of::<BluetoothDeviceInfo>() as u32;
            let hfind = find_first(&params, &mut info);
            if !hfind.is_null() {
                loop {
                    let len = info
                        .sz_name
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(info.sz_name.len());
                    let name = String::from_utf16_lossy(&info.sz_name[..len])
                        .trim()
                        .to_owned();
                    if !name.is_empty() {
                        out.push(BtDevice {
                            name,
                            connected: info.f_connected != 0,
                        });
                    }
                    if find_next(hfind, &mut info) == 0 {
                        break;
                    }
                }
                let _ = find_close(hfind);
            }
        }
        let _ = FreeLibrary(lib);
        out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
        out
    }
}

/* -------------------------------- Safe Night Light CloudStore helpers */

/// Decodes a 7-bit LEB128 varint from `bytes`, returning `(value, byte_count)`.
#[must_use]
pub fn decode_varint_7bit(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for (i, &b) in bytes.iter().take(10).enumerate() {
        val |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Some((val, i + 1));
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

/// Encodes `value` as a 7-bit LEB128 varint.
#[must_use]
pub fn encode_varint_7bit(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
    out
}

/// Validates a Windows CloudStore Night Light state blob before mutating it.
#[must_use]
pub fn validate_night_light_blob(data: &[u8]) -> bool {
    if data.len() < 25 {
        return false;
    }
    let state_byte = data[18];
    if state_byte != 0x15 && state_byte != 0x13 {
        return false;
    }
    decode_varint_7bit(&data[10..]).is_some()
}

/// Safely increments the 7-bit varint timestamp at offset 10 in a CloudStore blob.
/// Returns `false` if the blob is malformed (leaving `data` untouched).
pub fn bump_cloudstore_timestamp(data: &mut Vec<u8>) -> bool {
    if data.len() < 15 {
        return false;
    }
    let Some((ts, len)) = decode_varint_7bit(&data[10..]) else {
        return false;
    };
    let encoded = encode_varint_7bit(ts.saturating_add(1));
    data.splice(10..10 + len, encoded);
    true
}

/// Reads Windows Night Light on/off state from the CloudStore `Data` blob.
#[must_use]
pub fn read_night_light_enabled() -> Option<bool> {
    let data = read_registry_blob(NIGHT_LIGHT_STATE_KEY)?;
    parse_night_light_enabled(&data)
}

/// Pure parser for Windows CloudStore Night Light `Data` blob.
#[must_use]
pub fn parse_night_light_enabled(data: &[u8]) -> Option<bool> {
    if data.len() < 20 {
        return None;
    }
    match data[18] {
        0x15 => Some(true),
        0x13 => Some(false),
        _ => None,
    }
}

/// Converts Night Light strength percentage (`0..=100`) to Kelvin (`6500..=1200`).
#[must_use]
pub fn strength_to_kelvin(strength: u8) -> u16 {
    let s = u32::from(strength.min(100));
    (6500 - (s * 5300) / 100) as u16
}

/// Converts Kelvin (`1200..=6500`) back to Night Light strength percentage (`0..=100`).
#[must_use]
pub fn kelvin_to_strength(kelvin: u16) -> u8 {
    let k = u32::from(kelvin.clamp(1200, 6500));
    (((6500 - k) * 100) / 5300).min(100) as u8
}

fn read_night_light_strength() -> Option<u8> {
    let data = read_registry_blob(NIGHT_LIGHT_SETTINGS_KEY)?;
    // CloudStore stores color temperature as a 2-byte sequence after marker `0xCF, 0x28`.
    let pos = data.windows(2).position(|w| w == [0xCF, 0x28])?;
    let lo = *data.get(pos + 2)?;
    let hi = *data.get(pos + 3)?;
    let kelvin = ((u16::from(hi) << 6) | (u16::from(lo & 0x7F) >> 1)).clamp(1200, 6500);
    Some(kelvin_to_strength(kelvin))
}

fn set_night_light_strength_reg(strength: u8) -> bool {
    let Some(mut data) = read_registry_blob(NIGHT_LIGHT_SETTINGS_KEY) else {
        return false;
    };
    let Some(pos) = data.windows(2).position(|w| w == [0xCF, 0x28]) else {
        return false;
    };
    if pos + 3 >= data.len() || decode_varint_7bit(&data[10..]).is_none() {
        return false;
    }
    backup_blob_once("nightlight-settings-backup.bin", &data);
    let kelvin = strength_to_kelvin(strength);
    let lo = (((kelvin & 0x3F) << 1) as u8) | 0x80;
    let hi = (kelvin >> 6) as u8;
    data[pos + 2] = lo;
    data[pos + 3] = hi;
    if !bump_cloudstore_timestamp(&mut data) {
        return false;
    }
    write_registry_blob(NIGHT_LIGHT_SETTINGS_KEY, &data)
}

fn backup_blob_once(filename: &str, data: &[u8]) {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let path = PathBuf::from(appdata).join("PixelIsla").join(filename);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, data);
        }
    }
}

fn read_registry_blob(key: PCWSTR) -> Option<Vec<u8>> {
    // SAFETY: Standard read-only registry query under HKCU.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let mut len = 0u32;
        let query = RegQueryValueExW(hkey, w!("Data"), None, None, None, Some(&mut len));
        if query != ERROR_SUCCESS || len == 0 || len > 4096 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let ok = RegQueryValueExW(
            hkey,
            w!("Data"),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        ) == ERROR_SUCCESS;
        let _ = RegCloseKey(hkey);
        ok.then_some(buf)
    }
}

fn write_registry_blob(key: PCWSTR, data: &[u8]) -> bool {
    // SAFETY: Standard HKCU registry write for the user's Night Light state.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_WRITE, &mut hkey) != ERROR_SUCCESS {
            return false;
        }
        let ok = RegSetValueExW(hkey, w!("Data"), None, REG_BINARY, Some(data)) == ERROR_SUCCESS;
        let _ = RegCloseKey(hkey);
        ok
    }
}

fn set_night_light_enabled(enable: bool) -> bool {
    let Some(mut data) = read_registry_blob(NIGHT_LIGHT_STATE_KEY) else {
        return false;
    };
    if !validate_night_light_blob(&data) {
        return false;
    }
    let currently_on = parse_night_light_enabled(&data).unwrap_or(false);
    if currently_on == enable {
        return true;
    }
    backup_blob_once("nightlight-state-backup.bin", &data);
    if enable {
        data[18] = 0x15;
        if data.len() > 23 {
            data.insert(23, 0x10);
            data.insert(24, 0x00);
        }
    } else {
        data[18] = 0x13;
        if data.len() > 25 && data[23] == 0x10 && data[24] == 0x00 {
            data.remove(24);
            data.remove(23);
        }
    }
    if !bump_cloudstore_timestamp(&mut data) {
        return false;
    }
    write_registry_blob(NIGHT_LIGHT_STATE_KEY, &data)
}

/// Reads real Do-Not-Disturb / global notifications-disabled state from HKCU without
/// falsely treating fullscreen games (`QUNS_BUSY`) or lock screen (`QUNS_NOT_PRESENT`) as Focus.
fn read_focus_assist_active() -> bool {
    // SAFETY: Read-only HKCU registry query.
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            NOTIFICATIONS_SETTINGS_KEY,
            None,
            KEY_READ,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let mut val = 1u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let mut kind = REG_DWORD;
        let ok = RegQueryValueExW(
            hkey,
            w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"),
            None,
            Some(&mut kind),
            Some((&raw mut val).cast::<u8>()),
            Some(&mut len),
        ) == ERROR_SUCCESS;
        let _ = RegCloseKey(hkey);
        ok && val == 0
    }
}

/* ------------------------------------- Power Overlay & Power Plans */

fn read_power_overlay() -> Option<PowerMode> {
    // SAFETY: Dynamic lookup of `PowerGetEffectiveOverlayScheme` in `powrprof.dll`, freed after call.
    unsafe {
        let lib = LoadLibraryW(w!("powrprof.dll")).ok()?;
        let res = GetProcAddress(lib, s!("PowerGetEffectiveOverlayScheme")).and_then(|proc| {
            type GetOverlayFn = unsafe extern "system" fn(*mut GUID) -> u32;
            let func: GetOverlayFn = std::mem::transmute(proc);
            let mut guid = GUID::default();
            (func(&mut guid) == 0).then(|| overlay_guid_to_mode(guid))
        });
        let _ = FreeLibrary(lib);
        res
    }
}

fn write_power_overlay(mode: PowerMode) -> bool {
    let guid = mode_to_overlay_guid(mode);
    // SAFETY: Dynamic lookup of `PowerSetActiveOverlayScheme` in `powrprof.dll`, freed after call.
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("powrprof.dll")) else {
            return false;
        };
        let ok = GetProcAddress(lib, s!("PowerSetActiveOverlayScheme")).is_some_and(|proc| {
            type SetOverlayFn = unsafe extern "system" fn(*const GUID) -> u32;
            let func: SetOverlayFn = std::mem::transmute(proc);
            func(&guid) == 0
        });
        let _ = FreeLibrary(lib);
        ok
    }
}

fn read_power_plan() -> Option<PowerMode> {
    // SAFETY: Dynamic lookup of `PowerGetActiveScheme` in `powrprof.dll`, freeing GUID & DLL.
    unsafe {
        let lib = LoadLibraryW(w!("powrprof.dll")).ok()?;
        let res = GetProcAddress(lib, s!("PowerGetActiveScheme")).and_then(|proc| {
            type GetSchemeFn =
                unsafe extern "system" fn(*mut std::ffi::c_void, *mut *mut GUID) -> u32;
            let func: GetSchemeFn = std::mem::transmute(proc);
            let mut guid_ptr: *mut GUID = ptr::null_mut();
            if func(ptr::null_mut(), &mut guid_ptr) == 0 && !guid_ptr.is_null() {
                let guid = *guid_ptr;
                let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(guid_ptr.cast())));
                Some(plan_guid_to_mode(guid))
            } else {
                None
            }
        });
        let _ = FreeLibrary(lib);
        res
    }
}

fn write_power_plan(mode: PowerMode) -> bool {
    let guid = mode_to_plan_guid(mode);
    // SAFETY: Dynamic lookup of `PowerSetActiveScheme` in `powrprof.dll`, freed after call.
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("powrprof.dll")) else {
            return false;
        };
        let ok = GetProcAddress(lib, s!("PowerSetActiveScheme")).is_some_and(|proc| {
            type SetSchemeFn = unsafe extern "system" fn(*mut std::ffi::c_void, *const GUID) -> u32;
            let func: SetSchemeFn = std::mem::transmute(proc);
            func(ptr::null_mut(), &guid) == 0
        });
        let _ = FreeLibrary(lib);
        ok
    }
}

#[must_use]
pub fn overlay_guid_to_mode(guid: GUID) -> PowerMode {
    if guid == OVERLAY_BATTERY {
        PowerMode::Battery
    } else if guid == OVERLAY_PERFORMANCE {
        PowerMode::Performance
    } else {
        PowerMode::Balanced
    }
}

#[must_use]
pub fn mode_to_overlay_guid(mode: PowerMode) -> GUID {
    match mode {
        PowerMode::Battery => OVERLAY_BATTERY,
        PowerMode::Balanced => OVERLAY_BALANCED,
        PowerMode::Performance => OVERLAY_PERFORMANCE,
    }
}

#[must_use]
pub fn plan_guid_to_mode(guid: GUID) -> PowerMode {
    if guid == PLAN_SAVER {
        PowerMode::Battery
    } else if guid == PLAN_HIGH_PERF {
        PowerMode::Performance
    } else {
        PowerMode::Balanced
    }
}

#[must_use]
pub fn mode_to_plan_guid(mode: PowerMode) -> GUID {
    match mode {
        PowerMode::Battery => PLAN_SAVER,
        PowerMode::Balanced => PLAN_BALANCED,
        PowerMode::Performance => PLAN_HIGH_PERF,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_overlay_and_plan_guids_round_trip() {
        for mode in [
            PowerMode::Battery,
            PowerMode::Balanced,
            PowerMode::Performance,
        ] {
            assert_eq!(overlay_guid_to_mode(mode_to_overlay_guid(mode)), mode);
            assert_eq!(plan_guid_to_mode(mode_to_plan_guid(mode)), mode);
        }
    }

    #[test]
    fn night_light_blob_parser_and_validator_detect_on_off_and_invalid() {
        let mut on = vec![0u8; 25];
        on[10] = 0x20;
        on[18] = 0x15;
        assert_eq!(parse_night_light_enabled(&on), Some(true));
        assert!(validate_night_light_blob(&on));

        let mut off = vec![0u8; 25];
        off[10] = 0x20;
        off[18] = 0x13;
        assert_eq!(parse_night_light_enabled(&off), Some(false));
        assert!(validate_night_light_blob(&off));

        let invalid = vec![0u8; 25];
        assert_eq!(parse_night_light_enabled(&invalid), None);
        assert!(!validate_night_light_blob(&invalid));
        assert!(!validate_night_light_blob(&[0u8; 5]));
    }

    #[test]
    fn cloudstore_varint_timestamp_bump_handles_0xff_carry_safely() -> Result<(), &'static str> {
        // Varint representing 0x7F (127) encoded as single byte 0x7F -> incrementing produces [0x80, 0x01].
        let mut blob = vec![0u8; 25];
        blob[10] = 0x7F;
        blob[18] = 0x15;
        assert!(bump_cloudstore_timestamp(&mut blob));
        let (v1, _) = decode_varint_7bit(&blob[10..]).ok_or("decode v1")?;
        assert_eq!(v1, 128);

        // Multi-byte varint with 0xFF at byte 10 (127 + 1*128 = 255 -> 256).
        let mut blob2 = vec![0u8; 25];
        blob2[10] = 0xFF;
        blob2[11] = 0x01;
        assert!(bump_cloudstore_timestamp(&mut blob2));
        let (v2, _) = decode_varint_7bit(&blob2[10..]).ok_or("decode v2")?;
        assert_eq!(v2, 256);
        Ok(())
    }

    #[test]
    fn night_light_strength_kelvin_round_trips() {
        assert_eq!(strength_to_kelvin(0), 6500);
        assert_eq!(strength_to_kelvin(100), 1200);
        assert_eq!(kelvin_to_strength(strength_to_kelvin(50)), 50);
    }
}
