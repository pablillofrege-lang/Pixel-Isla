//! System tray icon discovery, live event-driven watching, and click forwarding.
//!
//! - Uses classic `ToolbarWindow32` (`Shell_TrayWnd` / `NotifyIconOverflowWindow`)
//!   when present to read real `TRAYDATA` (`HWND`, `uID`, `uCallbackMessage`) and
//!   forward clicks directly via `PostMessageW`.
//! - On Windows 11 22H2/24H2 where the XAML tray replaced `ToolbarWindow32`,
//!   discovers running tray apps from `HKCU\Control Panel\NotifyIconSettings`
//!   matched by **full normalized executable path** (never basename), includes
//!   Explorer-hosted Bluetooth (`{7820AE78-23E3-4229-82C1-E41CB67D5B9C}`), caches
//!   extracted icons by path, and invokes real tray buttons via UI Automation or
//!   activates an existing window of the exact executable — **never** relaunching
//!   an `.exe` read from the registry.
//! - `TrayWatch` keeps the list fresh off the UI thread using
//!   `RegNotifyChangeKeyValue` + on-demand process-change signals (0 ms idle CPU).

use std::{
    collections::{HashMap, HashSet},
    env,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Diagnostics::{
                Debug::ReadProcessMemory,
                ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                    TH32CS_SNAPPROCESS,
                },
            },
            Memory::{
                MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
            },
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ, REG_NOTIFY_CHANGE_LAST_SET,
                REG_NOTIFY_CHANGE_NAME, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
                RegCloseKey, RegEnumKeyExW, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW,
            },
            Threading::{
                CreateEventW, INFINITE, OpenProcess, PROCESS_NAME_FORMAT,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ,
                QueryFullProcessImageNameW, ResetEvent, SetEvent, WaitForMultipleObjects,
                WaitForSingleObject,
            },
            Variant::VARIANT,
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationInvokePattern, TreeScope_Descendants,
                UIA_InvokePatternId, UIA_NamePropertyId,
            },
            WindowsAndMessaging::{
                AllowSetForegroundWindow, EnumWindows, FindWindowExW, FindWindowW,
                GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageW,
                SetForegroundWindow, WM_CONTEXTMENU, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN,
                WM_RBUTTONUP, WM_USER,
            },
        },
    },
    core::{BOOL, HSTRING, PCWSTR, PWSTR, w},
};

use crate::icons::IconImage;

const NOTIFY_SETTINGS_KEY: PCWSTR = w!(r"Control Panel\NotifyIconSettings");
/// Windows Explorer-hosted Bluetooth notification icon GUID (`bthprops.cpl`).
pub const BLUETOOTH_NOTIFY_GUID: &str = "{7820AE78-23E3-4229-82C1-E41CB67D5B9C}";
/// Hard ceiling for `IconSnapshot` PNG blobs read from `NotifyIconSettings`.
const MAX_ICON_SNAPSHOT_BYTES: usize = 256 * 1024;
const MAX_ICON_SNAPSHOT_PIXELS: u64 = 256 * 256;
const MAX_SNAPSHOT_CACHE_ENTRIES: usize = 64;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Fast 64-bit FNV-1a fingerprint over raw bytes (length-salted).
fn bytes_fingerprint(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ (bytes.len() as u64);
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Bounded cache of decoded `IconSnapshot` blobs keyed by registry entry id and byte fingerprint.
struct SnapshotIconCache {
    cap: usize,
    entries: HashMap<String, (u64, Option<IconImage>)>,
    order: std::collections::VecDeque<String>,
}

impl SnapshotIconCache {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }

    fn get_or_decode(
        &mut self,
        entry_id: &str,
        bytes: &[u8],
        decode: impl FnOnce(&[u8]) -> Option<IconImage>,
    ) -> Option<IconImage> {
        let fp = bytes_fingerprint(bytes);
        if let Some((cached_fp, img)) = self.entries.get(entry_id)
            && *cached_fp == fp
        {
            return img.clone();
        }
        let decoded = decode(bytes);
        let existed = self
            .entries
            .insert(entry_id.to_owned(), (fp, decoded.clone()))
            .is_some();
        if !existed {
            self.order.push_back(entry_id.to_owned());
            while self.entries.len() > self.cap {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        decoded
    }
}

static SNAPSHOT_CACHE: OnceLock<Mutex<SnapshotIconCache>> = OnceLock::new();

fn cached_icon_snapshot(entry_id: &str, bytes: &[u8]) -> Option<IconImage> {
    let cache = SNAPSHOT_CACHE
        .get_or_init(|| Mutex::new(SnapshotIconCache::new(MAX_SNAPSHOT_CACHE_ENTRIES)));
    if let Ok(mut guard) = cache.lock() {
        guard.get_or_decode(entry_id, bytes, decode_icon_snapshot)
    } else {
        decode_icon_snapshot(bytes)
    }
}

/// Merges `NotifyIconSettings` entries that share both executable path and tooltip text.
/// When an app changes UID across restarts, stale registry entries remain under the same
/// executable path and cannot be individually probed for liveness; collapsing identical
/// `(exe_path, tooltip)` pairs removes duplicates while keeping distinct icons from the same app.
fn merge_same_exe_same_tooltip(items: Vec<TrayIcon>) -> Vec<TrayIcon> {
    let mut out: Vec<TrayIcon> = Vec::with_capacity(items.len());
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for item in items {
        if matches!(item.click_kind, TrayClickKind::XamlOrExistingWindow) {
            let key = (
                item.exe_path.replace('/', "\\").to_ascii_lowercase(),
                item.tooltip.trim().to_ascii_lowercase(),
            );
            if let Some(&idx) = seen.get(&key) {
                let existing = &mut out[idx];
                if item.promoted {
                    existing.promoted = true;
                }
                if existing.icon.is_none() && item.icon.is_some() {
                    existing.icon = item.icon;
                }
                continue;
            }
            seen.insert(key, out.len());
        }
        out.push(item);
    }
    out
}

/// Builds the deduplication key for a `NotifyIconSettings` entry: prefers
/// `IconGuid`, otherwise `exe_path + UID`, falling back to `exe_path` alone.
#[must_use]
pub fn notify_icon_dedup_key(guid: Option<&str>, exe_key: &str, uid: Option<u32>) -> String {
    if let Some(g) = guid.map(str::trim).filter(|g| !g.is_empty()) {
        return format!("guid:{}", g.to_ascii_lowercase());
    }
    match uid {
        Some(u) => format!("exe:{exe_key}#uid:{u}"),
        None => format!("exe:{exe_key}"),
    }
}

/// Safely decodes a `NotifyIconSettings` `IconSnapshot` PNG blob into a 32 px
/// premultiplied BGRA [`IconImage`], enforcing size, PNG magic, and pixel limits.
#[must_use]
pub fn decode_icon_snapshot(bytes: &[u8]) -> Option<IconImage> {
    if bytes.len() < PNG_MAGIC.len()
        || bytes.len() > MAX_ICON_SNAPSHOT_BYTES
        || !bytes.starts_with(PNG_MAGIC)
    {
        return None;
    }
    // SAFETY: Initializes COM STA if this thread has none; uninitializes only if we initialized it.
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let decoded = crate::imagery::decode(bytes, 32, MAX_ICON_SNAPSHOT_PIXELS);
    if com_init {
        // SAFETY: Balances our own successful CoInitializeEx call on this thread.
        unsafe { CoUninitialize() };
    }
    decoded
}

const TB_GETBUTTON: u32 = WM_USER + 23;
const TB_BUTTONCOUNT: u32 = WM_USER + 24;

/// Native Win32 tray callback target read from `ToolbarWindow32`'s `TRAYDATA`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayCallbackTarget {
    pub hwnd: isize,
    pub uid: u32,
    pub callback_msg: u32,
}

/// How clicking a tray icon should behave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayClickKind {
    /// Forward the click to the real Win32 tray callback window.
    Callback(TrayCallbackTarget),
    /// Explorer-hosted Bluetooth icon.
    Bluetooth,
    /// Windows 11 XAML tray icon: try UIA invoke on Shell_TrayWnd, then activate
    /// an existing visible window matching the exact full executable path.
    /// Never launches an `.exe` from the registry.
    XamlOrExistingWindow,
}

/// One live system tray icon.
#[derive(Clone, Debug)]
pub struct TrayIcon {
    pub id: String,
    pub exe_path: String,
    pub tooltip: String,
    pub promoted: bool,
    pub icon: Option<IconImage>,
    pub click_kind: TrayClickKind,
}

/// Normalized path comparison (case-insensitive, full path, never basename).
#[must_use]
pub fn paths_match_exact(a: &str, b: &str) -> bool {
    let a = a.trim().replace('/', "\\");
    let b = b.trim().replace('/', "\\");
    !a.is_empty() && a.eq_ignore_ascii_case(&b)
}

#[must_use]
pub fn is_bluetooth_notify_guid(guid: &str) -> bool {
    guid.trim().eq_ignore_ascii_case(BLUETOOTH_NOTIFY_GUID)
}

/// Expands Windows Known Folder GUID prefixes stored in `NotifyIconSettings`'s
/// `ExecutablePath` values into real filesystem paths.
#[must_use]
pub fn expand_known_folder_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix('{') else {
        return trimmed.to_owned();
    };
    let Some((guid, tail)) = rest.split_once('}') else {
        return trimmed.to_owned();
    };
    let tail = tail.trim_start_matches(['\\', '/']);
    let upper = guid.to_ascii_uppercase();
    let base = match upper.as_str() {
        // FOLDERID_ProgramFiles
        "905E63B6-C1BF-494E-B29C-65B732D3D21A" => {
            env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_owned())
        }
        // FOLDERID_ProgramFilesX64
        "6D809377-6AF0-444B-8957-A3773F02200E" => {
            env::var("ProgramW6432").unwrap_or_else(|_| r"C:\Program Files".to_owned())
        }
        // FOLDERID_ProgramFilesX86
        "7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E" => {
            env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".to_owned())
        }
        // FOLDERID_Windows
        "F38BF404-1D43-42F2-9305-67DE0B28FC23" => {
            env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned())
        }
        // FOLDERID_System
        "1AC14E77-02E7-4E5D-B744-2EB1AE5198B7" => {
            let root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
            format!(r"{root}\System32")
        }
        // FOLDERID_LocalAppData
        "F1B32785-6FBA-4FCF-9D55-7B8E7F157091" => env::var("LOCALAPPDATA").unwrap_or_default(),
        // FOLDERID_RoamingAppData
        "3EB685DB-65F9-4CF6-A03A-E3EF65729F3D" => env::var("APPDATA").unwrap_or_default(),
        _ => return trimmed.to_owned(),
    };
    if base.is_empty() {
        trimmed.to_owned()
    } else if tail.is_empty() {
        base
    } else {
        format!(r"{base}\{tail}")
    }
}

/// Splits tray icons into `(visible_on_bar, overflow_popup)` according to
/// `show_all` (`TaskbarAllTrayIcons`) and each icon's `promoted` flag.
#[must_use]
pub fn partition_tray_icons(icons: &[TrayIcon], show_all: bool) -> (Vec<TrayIcon>, Vec<TrayIcon>) {
    if show_all {
        return (icons.to_vec(), Vec::new());
    }
    let mut on_bar = Vec::new();
    let mut overflow = Vec::new();
    for icon in icons {
        if icon.promoted {
            on_bar.push(icon.clone());
        } else {
            overflow.push(icon.clone());
        }
    }
    (on_bar, overflow)
}

fn icon_cache() -> &'static Mutex<HashMap<String, Option<IconImage>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<IconImage>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_icon(cache_key: &str, source_path: &str) -> Option<IconImage> {
    if let Ok(map) = icon_cache().lock()
        && let Some(cached) = map.get(cache_key)
    {
        return cached.clone();
    }
    let loaded = crate::icons::load_icon(source_path, 32).ok();
    if let Ok(mut map) = icon_cache().lock() {
        map.insert(cache_key.to_owned(), loaded.clone());
    }
    loaded
}

fn running_process_paths() -> HashSet<String> {
    let mut paths = HashSet::new();
    // SAFETY: Standard Toolhelp32 process snapshot; handles closed before return.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return paths;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                if entry.th32ProcessID != 0
                    && let Some(full) = process_path_for_pid(entry.th32ProcessID)
                {
                    paths.insert(full.replace('/', "\\").to_ascii_lowercase());
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    paths
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TbButton64 {
    bitmap: i32,
    id_command: i32,
    fs_state: u8,
    fs_style: u8,
    b_reserved: [u8; 6],
    dw_data: usize,
    i_string: isize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TrayData64 {
    hwnd: usize,
    uid: u32,
    callback_msg: u32,
    reserved: [u32; 2],
    hicon: usize,
}

/// Reads real tray buttons from a classic `ToolbarWindow32` (Windows 10 / ExplorerPatcher).
/// Returns an empty list on Windows 11 22H2+ where XAML replaced `ToolbarWindow32`.
fn enumerate_toolbar_icons(toolbar: HWND, promoted: bool) -> Vec<TrayIcon> {
    let mut out = Vec::new();
    if toolbar.0.is_null() {
        return out;
    }
    // SAFETY: Read-only cross-process `TB_GETBUTTON` + `ReadProcessMemory` on explorer's toolbar.
    unsafe {
        let count = SendMessageW(toolbar, TB_BUTTONCOUNT, Some(WPARAM(0)), Some(LPARAM(0))).0;
        if count <= 0 || count > 256 {
            return out;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(toolbar, Some(&mut pid));
        if pid == 0 {
            return out;
        }
        let Ok(proc_handle) = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ, false, pid)
        else {
            return out;
        };
        let remote_buf = VirtualAllocEx(
            proc_handle,
            None,
            size_of::<TbButton64>(),
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_buf.is_null() {
            let _ = CloseHandle(proc_handle);
            return out;
        }

        for idx in 0..count {
            let ok = SendMessageW(
                toolbar,
                TB_GETBUTTON,
                Some(WPARAM(idx as usize)),
                Some(LPARAM(remote_buf as isize)),
            )
            .0 != 0;
            if !ok {
                continue;
            }
            let mut btn = TbButton64::default();
            if ReadProcessMemory(
                proc_handle,
                remote_buf,
                (&raw mut btn).cast(),
                size_of::<TbButton64>(),
                None,
            )
            .is_err()
                || btn.dw_data == 0
            {
                continue;
            }
            let mut data = TrayData64::default();
            if ReadProcessMemory(
                proc_handle,
                btn.dw_data as *const _,
                (&raw mut data).cast(),
                size_of::<TrayData64>(),
                None,
            )
            .is_err()
                || data.hwnd == 0
            {
                continue;
            }
            let mut owner_pid = 0u32;
            GetWindowThreadProcessId(HWND(data.hwnd as *mut _), Some(&mut owner_pid));
            let Some(exe_path) = (owner_pid != 0)
                .then(|| process_path_for_pid(owner_pid))
                .flatten()
            else {
                continue;
            };
            let basename = Path::new(&exe_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if basename == "pixel-isla.exe" {
                continue;
            }
            let mut tip_buf = [0u16; 128];
            let tooltip = if btn.i_string > 0
                && ReadProcessMemory(
                    proc_handle,
                    btn.i_string as *const _,
                    tip_buf.as_mut_ptr().cast(),
                    size_of_val(&tip_buf),
                    None,
                )
                .is_ok()
            {
                let end = tip_buf
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(tip_buf.len());
                String::from_utf16_lossy(&tip_buf[..end]).trim().to_owned()
            } else {
                String::new()
            };
            let tooltip = if tooltip.is_empty() {
                Path::new(&exe_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&basename)
                    .to_owned()
            } else {
                tooltip
            };
            let cache_key = exe_path.to_ascii_lowercase();
            let icon = cached_icon(&cache_key, &exe_path);
            out.push(TrayIcon {
                id: format!("tb:{}:{}", data.hwnd, data.uid),
                exe_path,
                tooltip,
                promoted,
                icon,
                click_kind: TrayClickKind::Callback(TrayCallbackTarget {
                    hwnd: data.hwnd as isize,
                    uid: data.uid,
                    callback_msg: data.callback_msg,
                }),
            });
        }

        let _ = VirtualFreeEx(proc_handle, remote_buf, 0, MEM_RELEASE);
        let _ = CloseHandle(proc_handle);
    }
    out
}

fn find_classic_tray_toolbars() -> Vec<(HWND, bool)> {
    let mut toolbars = Vec::new();
    // SAFETY: Read-only window hierarchy lookup.
    unsafe {
        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            && !tray.0.is_null()
            && let Ok(notify) = FindWindowExW(Some(tray), None, w!("TrayNotifyWnd"), PCWSTR::null())
            && !notify.0.is_null()
            && let Ok(pager) = FindWindowExW(Some(notify), None, w!("SysPager"), PCWSTR::null())
            && !pager.0.is_null()
            && let Ok(tb) = FindWindowExW(Some(pager), None, w!("ToolbarWindow32"), PCWSTR::null())
            && !tb.0.is_null()
        {
            toolbars.push((tb, true));
        }
        if let Ok(over) = FindWindowW(w!("NotifyIconOverflowWindow"), PCWSTR::null())
            && !over.0.is_null()
            && let Ok(tb) = FindWindowExW(Some(over), None, w!("ToolbarWindow32"), PCWSTR::null())
            && !tb.0.is_null()
        {
            toolbars.push((tb, false));
        }
    }
    toolbars
}

fn reg_string(parent: HKEY, subkey: &HSTRING, value: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut bytes = size_of_val(&buf) as u32;
    // SAFETY: Read-only registry query into a bounded UTF-16 buffer.
    unsafe {
        RegGetValueW(
            parent,
            subkey,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn reg_dword(parent: HKEY, subkey: &HSTRING, value: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    // SAFETY: Read-only DWORD query.
    unsafe {
        RegGetValueW(
            parent,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
    }
    Some(data)
}

fn reg_binary(parent: HKEY, subkey: &HSTRING, value: PCWSTR, max_bytes: usize) -> Option<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: Read-only size query for a REG_BINARY value.
    unsafe {
        RegGetValueW(
            parent,
            subkey,
            value,
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    let len = size as usize;
    if len == 0 || len > max_bytes {
        return None;
    }
    let mut buf = vec![0u8; len];
    let mut actual = size;
    // SAFETY: Read-only binary query into a buffer of the exact queried size.
    unsafe {
        RegGetValueW(
            parent,
            subkey,
            value,
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual),
        )
        .ok()
        .ok()?;
    }
    buf.truncate((actual as usize).min(len));
    Some(buf)
}

fn bluetooth_icon_path() -> String {
    let root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    format!(r"{root}\System32\bthprops.cpl")
}

/// Discovers active system tray icons. Prefers real `ToolbarWindow32` buttons
/// when available, and falls back to Windows 11's `NotifyIconSettings` filtered
/// by exact running executable paths + Explorer-hosted Bluetooth.
#[must_use]
pub fn enumerate_tray_icons() -> Vec<TrayIcon> {
    let mut classic = Vec::new();
    for (tb, promoted) in find_classic_tray_toolbars() {
        classic.extend(enumerate_toolbar_icons(tb, promoted));
    }
    if !classic.is_empty() {
        classic.sort_by(|a, b| {
            b.promoted.cmp(&a.promoted).then_with(|| {
                a.tooltip
                    .to_ascii_lowercase()
                    .cmp(&b.tooltip.to_ascii_lowercase())
            })
        });
        return classic;
    }

    let running = running_process_paths();
    let mut key = HKEY::default();
    // SAFETY: Read-only enumeration of HKCU\Control Panel\NotifyIconSettings.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            NOTIFY_SETTINGS_KEY,
            None,
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return Vec::new();
        }
    }

    let mut by_key: HashMap<String, TrayIcon> = HashMap::new();
    let mut index = 0u32;
    loop {
        let mut name_buf = [0u16; 128];
        let mut name_len = name_buf.len() as u32;
        // SAFETY: Enumerates child subkeys of the open registry key.
        let ok = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
            .is_ok()
        };
        if !ok {
            break;
        }
        index += 1;
        let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let sub_h = HSTRING::from(&sub_name);
        let promoted = reg_dword(key, &sub_h, w!("IsPromoted")).unwrap_or(0) != 0;

        let icon_guid = reg_string(key, &sub_h, w!("IconGuid"));
        let snapshot_icon = || {
            reg_binary(key, &sub_h, w!("IconSnapshot"), MAX_ICON_SNAPSHOT_BYTES)
                .and_then(|bytes| cached_icon_snapshot(&sub_name, &bytes))
        };

        // Explorer-hosted Bluetooth icon.
        if let Some(ref guid) = icon_guid
            && is_bluetooth_notify_guid(guid)
        {
            let bth_path = bluetooth_icon_path();
            if Path::new(&bth_path).exists() {
                let tooltip = reg_string(key, &sub_h, w!("InitialTooltip"))
                    .unwrap_or_else(|| "Bluetooth".to_owned());
                let icon = snapshot_icon().or_else(|| cached_icon("system:bluetooth", &bth_path));
                by_key.insert(
                    "system:bluetooth".to_owned(),
                    TrayIcon {
                        id: sub_name,
                        exe_path: bth_path,
                        tooltip,
                        promoted,
                        icon,
                        click_kind: TrayClickKind::Bluetooth,
                    },
                );
            }
            continue;
        }

        let Some(raw_exe) = reg_string(key, &sub_h, w!("ExecutablePath")) else {
            continue;
        };
        let exe_path = expand_known_folder_path(&raw_exe);
        let exe_key = exe_path.replace('/', "\\").to_ascii_lowercase();
        let basename = Path::new(&exe_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // Skip explorer/system hosts and processes not currently running (exact path match).
        if basename.is_empty()
            || matches!(
                basename.as_str(),
                "explorer.exe" | "shellexperiencehost.exe" | "shellhost.exe" | "pixel-isla.exe"
            )
            || !running.contains(&exe_key)
        {
            continue;
        }
        let tooltip = reg_string(key, &sub_h, w!("InitialTooltip")).unwrap_or_else(|| {
            Path::new(&exe_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&basename)
                .to_owned()
        });
        let uid = reg_dword(key, &sub_h, w!("UID"));
        let dedup_key = notify_icon_dedup_key(icon_guid.as_deref(), &exe_key, uid);
        let snap = snapshot_icon();

        by_key
            .entry(dedup_key)
            .and_modify(|existing| {
                if promoted {
                    existing.promoted = true;
                }
                if existing.tooltip.len() < tooltip.len() {
                    existing.tooltip.clone_from(&tooltip);
                }
                if let Some(ref img) = snap {
                    existing.icon = Some(img.clone());
                }
            })
            .or_insert_with(|| {
                let icon = snap.or_else(|| cached_icon(&exe_key, &exe_path));
                TrayIcon {
                    id: sub_name,
                    exe_path,
                    tooltip,
                    promoted,
                    icon,
                    click_kind: TrayClickKind::XamlOrExistingWindow,
                }
            });
    }
    // SAFETY: Closes the registry key opened above.
    unsafe {
        let _ = RegCloseKey(key);
    }

    let mut result = merge_same_exe_same_tooltip(by_key.into_values().collect());
    result.sort_by(|a, b| {
        b.promoted.cmp(&a.promoted).then_with(|| {
            a.tooltip
                .to_ascii_lowercase()
                .cmp(&b.tooltip.to_ascii_lowercase())
        })
    });
    result
}

/// Pure decision for what clicking a tray icon should do (never launches an `.exe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayClickOutcome {
    ForwardCallback(TrayCallbackTarget),
    OpenBluetoothSettings,
    InvokeUiaOrActivateExistingWindow,
}

#[must_use]
pub const fn decide_tray_click(kind: &TrayClickKind) -> TrayClickOutcome {
    match kind {
        TrayClickKind::Callback(target) => TrayClickOutcome::ForwardCallback(*target),
        TrayClickKind::Bluetooth => TrayClickOutcome::OpenBluetoothSettings,
        TrayClickKind::XamlOrExistingWindow => TrayClickOutcome::InvokeUiaOrActivateExistingWindow,
    }
}

/// Handles a left or right click on a tray icon:
/// - Forwards real `PostMessageW` notifications when a `ToolbarWindow32` target exists.
/// - Opens Bluetooth settings for the Explorer-hosted Bluetooth icon.
/// - Otherwise tries UI Automation `Invoke` on Windows' tray button, falling back
///   to activating an existing visible window of the **exact** executable path.
/// - **Never** relaunches an `.exe` read from the registry.
pub fn activate_tray_icon(icon: &TrayIcon, right_click: bool) {
    match decide_tray_click(&icon.click_kind) {
        TrayClickOutcome::ForwardCallback(target) => {
            forward_tray_callback(target, right_click);
        }
        TrayClickOutcome::OpenBluetoothSettings => {
            let _ = crate::launcher::open("ms-settings:bluetooth");
        }
        TrayClickOutcome::InvokeUiaOrActivateExistingWindow => {
            if !right_click && invoke_uia_tray_button(&icon.tooltip) {
                return;
            }
            activate_existing_window_exact(&icon.exe_path);
        }
    }
}

fn forward_tray_callback(target: TrayCallbackTarget, right_click: bool) {
    let hwnd = HWND(target.hwnd as *mut _);
    // SAFETY: Sends standard Shell_NotifyIcon callback messages to the owner window.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        let _ = SetForegroundWindow(hwnd);
        if right_click {
            let _ = PostMessageW(
                Some(hwnd),
                target.callback_msg,
                WPARAM(target.uid as usize),
                LPARAM(WM_RBUTTONDOWN as isize),
            );
            let _ = PostMessageW(
                Some(hwnd),
                target.callback_msg,
                WPARAM(target.uid as usize),
                LPARAM(WM_RBUTTONUP as isize),
            );
            let _ = PostMessageW(
                Some(hwnd),
                target.callback_msg,
                WPARAM(target.uid as usize),
                LPARAM(WM_CONTEXTMENU as isize),
            );
        } else {
            let _ = PostMessageW(
                Some(hwnd),
                target.callback_msg,
                WPARAM(target.uid as usize),
                LPARAM(WM_LBUTTONDOWN as isize),
            );
            let _ = PostMessageW(
                Some(hwnd),
                target.callback_msg,
                WPARAM(target.uid as usize),
                LPARAM(WM_LBUTTONUP as isize),
            );
        }
    }
}

fn invoke_uia_tray_button(tooltip: &str) -> bool {
    if tooltip.trim().is_empty() {
        return false;
    }
    // SAFETY: Initializes COM STA on this worker thread, queries Shell_TrayWnd via UIA.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let com_init = hr.is_ok();
        let invoked = (|| -> Option<bool> {
            let tray = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
            if tray.0.is_null() {
                return None;
            }
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = uia.ElementFromHandle(tray).ok()?;
            let cond = uia
                .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(tooltip))
                .ok()?;
            let elem = root.FindFirst(TreeScope_Descendants, &cond).ok()?;
            let pattern: IUIAutomationInvokePattern =
                elem.GetCurrentPatternAs(UIA_InvokePatternId).ok()?;
            Some(pattern.Invoke().is_ok())
        })()
        .unwrap_or(false);
        if com_init {
            CoUninitialize();
        }
        invoked
    }
}

fn activate_existing_window_exact(exe_path: &str) {
    if exe_path.trim().is_empty() {
        return;
    }
    struct Search {
        target_path: String,
        found: Vec<isize>,
    }
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points to `Search` for the duration of EnumWindows.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return true.into();
            }
            let search = &mut *(data.0 as *mut Search);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0
                && let Some(path) = process_path_for_pid(pid)
                && paths_match_exact(&path, &search.target_path)
            {
                search.found.push(hwnd.0 as isize);
            }
        }
        true.into()
    }

    let mut search = Search {
        target_path: exe_path.to_owned(),
        found: Vec::new(),
    };
    // SAFETY: Synchronous top-level window enumeration.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&raw mut search as isize));
    }
    if !search.found.is_empty() {
        crate::launcher::activate(&search.found);
    }
}

fn process_path_for_pid(pid: u32) -> Option<String> {
    // SAFETY: Read-only process query; handle closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        (ok && len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Event-driven background watcher for system tray icons (0 ms idle CPU).
///
/// Re-enumerates icons off the UI thread on:
/// 1. Startup (immediately after `start`).
/// 2. Any registry write under `HKCU\Control Panel\NotifyIconSettings`
///    (`RegNotifyChangeKeyValue`).
/// 3. Explicit `request_refresh()` calls (e.g. when a process/window opens or closes).
pub struct TrayWatch {
    snapshot: Arc<Mutex<Vec<TrayIcon>>>,
    refresh_event: isize,
    stop_event: isize,
    handle: Option<JoinHandle<()>>,
}

impl TrayWatch {
    pub fn start(host_hwnd: isize, notify_msg: u32) -> Option<Self> {
        // SAFETY: Auto-reset refresh event + manual-reset stop event.
        let refresh_event = unsafe { CreateEventW(None, false, false, PCWSTR::null()).ok()? };
        let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok() };
        let Some(stop_event) = stop_event else {
            unsafe {
                let _ = CloseHandle(refresh_event);
            }
            return None;
        };

        let snapshot = Arc::new(Mutex::new(Vec::new()));
        let worker_snapshot = Arc::clone(&snapshot);
        let refresh_raw = refresh_event.0 as isize;
        let stop_raw = stop_event.0 as isize;

        let handle = thread::Builder::new()
            .name("pixel-isla-traywatch".to_owned())
            .spawn(move || {
                tray_watch_loop(
                    host_hwnd,
                    notify_msg,
                    worker_snapshot,
                    refresh_raw,
                    stop_raw,
                );
            })
            .ok()?;

        Some(Self {
            snapshot,
            refresh_event: refresh_raw,
            stop_event: stop_raw,
            handle: Some(handle),
        })
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<TrayIcon> {
        self.snapshot.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Signals the background thread to re-enumerate tray icons (debounced).
    pub fn request_refresh(&self) {
        // SAFETY: `refresh_event` remains valid until `Drop` joins the worker thread.
        unsafe {
            let _ = SetEvent(HANDLE(self.refresh_event as *mut _));
        }
    }
}

impl Drop for TrayWatch {
    fn drop(&mut self) {
        // SAFETY: Signal stop, join worker, then close both event handles.
        unsafe {
            let _ = SetEvent(HANDLE(self.stop_event as *mut _));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        unsafe {
            let _ = CloseHandle(HANDLE(self.refresh_event as *mut _));
            let _ = CloseHandle(HANDLE(self.stop_event as *mut _));
        }
    }
}

fn tray_watch_loop(
    host_hwnd: isize,
    notify_msg: u32,
    snapshot: Arc<Mutex<Vec<TrayIcon>>>,
    refresh_raw: isize,
    stop_raw: isize,
) {
    let publish = |snap: &Arc<Mutex<Vec<TrayIcon>>>| {
        let items = enumerate_tray_icons();
        if let Ok(mut guard) = snap.lock() {
            *guard = items;
        }
        if host_hwnd != 0 {
            // SAFETY: Asynchronous notification to UI thread.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(host_hwnd as *mut _)),
                    notify_msg,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    };

    // Initial off-UI-thread scan at startup.
    publish(&snapshot);

    // SAFETY: Open registry key with KEY_NOTIFY and create a dedicated wait event.
    let mut reg_key = HKEY::default();
    let has_reg = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            NOTIFY_SETTINGS_KEY,
            None,
            KEY_NOTIFY,
            &mut reg_key,
        )
        .is_ok()
    };
    let reg_event = if has_reg {
        unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok() }
    } else {
        None
    };

    let arm_reg = |key: HKEY, ev: HANDLE| -> bool {
        unsafe {
            let _ = ResetEvent(ev);
            RegNotifyChangeKeyValue(
                key,
                true,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
                Some(ev),
                true,
            )
            .is_ok()
        }
    };

    let mut reg_armed = reg_event.is_some_and(|ev| arm_reg(reg_key, ev));
    let stop_handle = HANDLE(stop_raw as *mut _);
    let refresh_handle = HANDLE(refresh_raw as *mut _);

    loop {
        let mut handles = [stop_handle, refresh_handle, HANDLE::default()];
        let count = if let Some(ev) = reg_event
            && reg_armed
        {
            handles[2] = ev;
            3
        } else {
            2
        };

        let wait = unsafe { WaitForMultipleObjects(&handles[..count], false, INFINITE) };
        if wait == WAIT_OBJECT_0 {
            // Stop signaled.
            break;
        }
        if wait.0 == WAIT_OBJECT_0.0 + 2
            && let Some(ev) = reg_event
        {
            reg_armed = arm_reg(reg_key, ev);
        }

        // Coalesce bursts of registry/process events for 150 ms; abort immediately on stop.
        if unsafe { WaitForSingleObject(stop_handle, 150) } == WAIT_OBJECT_0 {
            break;
        }
        publish(&snapshot);
    }

    if let Some(ev) = reg_event {
        unsafe {
            let _ = CloseHandle(ev);
        }
    }
    if has_reg {
        unsafe {
            let _ = RegCloseKey(reg_key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_folder_guids_expand_to_real_paths() {
        let expanded =
            expand_known_folder_path(r"{F38BF404-1D43-42F2-9305-67DE0B28FC23}\explorer.exe");
        assert!(expanded.to_ascii_lowercase().ends_with(r"\explorer.exe"));
        assert!(!expanded.starts_with('{'));

        let plain = r"C:\Users\demo\App.exe";
        assert_eq!(expand_known_folder_path(plain), plain);
    }

    #[test]
    fn exact_path_matching_distinguishes_same_basename_in_different_dirs() {
        assert!(paths_match_exact(
            r"C:\Program Files\AppA\app.exe",
            r"c:/program files/appa/app.exe"
        ));
        assert!(!paths_match_exact(
            r"C:\Program Files\AppA\app.exe",
            r"C:\Users\evil\app.exe"
        ));
    }

    #[test]
    fn bluetooth_guid_is_recognized_case_insensitively() {
        assert!(is_bluetooth_notify_guid(BLUETOOTH_NOTIFY_GUID));
        assert!(is_bluetooth_notify_guid(
            "{7820ae78-23e3-4229-82c1-e41cb67d5b9c}"
        ));
        assert!(!is_bluetooth_notify_guid(
            "{6DA68F06-00F1-4E6E-8158-7F1FFD4F9DB9}"
        ));
    }

    #[test]
    fn tray_click_never_launches_exe_and_routes_callbacks_and_bluetooth() {
        let cb = TrayCallbackTarget {
            hwnd: 42,
            uid: 7,
            callback_msg: 0x0500,
        };
        assert_eq!(
            decide_tray_click(&TrayClickKind::Callback(cb)),
            TrayClickOutcome::ForwardCallback(cb)
        );
        assert_eq!(
            decide_tray_click(&TrayClickKind::Bluetooth),
            TrayClickOutcome::OpenBluetoothSettings
        );
        assert_eq!(
            decide_tray_click(&TrayClickKind::XamlOrExistingWindow),
            TrayClickOutcome::InvokeUiaOrActivateExistingWindow
        );
    }

    #[test]
    fn partition_respects_show_all_and_promoted_flag() {
        let sample = vec![
            TrayIcon {
                id: "1".into(),
                exe_path: "a.exe".into(),
                tooltip: "OneDrive".into(),
                promoted: true,
                icon: None,
                click_kind: TrayClickKind::XamlOrExistingWindow,
            },
            TrayIcon {
                id: "2".into(),
                exe_path: "b.exe".into(),
                tooltip: "Steam".into(),
                promoted: false,
                icon: None,
                click_kind: TrayClickKind::XamlOrExistingWindow,
            },
        ];
        let (bar, over) = partition_tray_icons(&sample, false);
        assert_eq!(bar.len(), 1);
        assert_eq!(bar[0].tooltip, "OneDrive");
        assert_eq!(over.len(), 1);
        assert_eq!(over[0].tooltip, "Steam");

        let (bar_all, over_all) = partition_tray_icons(&sample, true);
        assert_eq!(bar_all.len(), 2);
        assert!(over_all.is_empty());
    }

    #[test]
    fn tray_watch_starts_refreshes_and_stops_cleanly() {
        let Some(watch) = TrayWatch::start(0, 0) else {
            panic!("TrayWatch must start");
        };
        watch.request_refresh();
        drop(watch);
    }

    #[test]
    fn notify_icon_dedup_key_separates_by_guid_or_exe_and_uid() {
        let k_guid =
            notify_icon_dedup_key(Some("{AAA-111}"), r"c:\program files\app\app.exe", Some(1));
        let k_guid_upper = notify_icon_dedup_key(Some("{aaa-111}"), r"c:\other\app.exe", Some(2));
        assert_eq!(k_guid, k_guid_upper);

        let k_uid1 = notify_icon_dedup_key(None, r"c:\app\multi.exe", Some(10));
        let k_uid2 = notify_icon_dedup_key(None, r"c:\app\multi.exe", Some(20));
        let k_no_uid = notify_icon_dedup_key(None, r"c:\app\multi.exe", None);
        assert_ne!(k_uid1, k_uid2);
        assert_ne!(k_uid1, k_no_uid);
    }

    #[test]
    fn decode_icon_snapshot_validates_png_and_rejects_bad_or_oversized_blobs() {
        // Minimal valid 1x1 red RGBA PNG.
        const PNG_1X1: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
            0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let Some(img) = decode_icon_snapshot(PNG_1X1) else {
            panic!("valid 1x1 PNG must decode");
        };
        assert_eq!(img.width, 1);
        assert_eq!(img.height, 1);
        assert_eq!(img.bgra.len(), 4);

        // Non-PNG, empty, truncated, and oversized blobs are rejected safely.
        assert!(decode_icon_snapshot(&[]).is_none());
        assert!(decode_icon_snapshot(b"not a png at all").is_none());
        assert!(decode_icon_snapshot(&PNG_1X1[..16]).is_none());
        let mut oversized = vec![0u8; MAX_ICON_SNAPSHOT_BYTES + 1];
        oversized[..8].copy_from_slice(PNG_MAGIC);
        assert!(decode_icon_snapshot(&oversized).is_none());
    }

    #[test]
    fn snapshot_icon_cache_reuses_matching_fingerprint_and_evicts_over_cap() {
        let mut cache = SnapshotIconCache::new(2);
        let mut decodes = 0usize;
        let fake_decode = |b: &[u8], count: &mut usize| -> Option<IconImage> {
            *count += 1;
            Some(IconImage {
                width: 1,
                height: 1,
                bgra: vec![b.first().copied().unwrap_or(0), 0, 0, 255],
            })
        };

        let first = cache.get_or_decode("entry-a", b"png-v1", |b| fake_decode(b, &mut decodes));
        let second = cache.get_or_decode("entry-a", b"png-v1", |b| fake_decode(b, &mut decodes));
        assert_eq!(decodes, 1, "same entry and bytes must hit cache");
        assert_eq!(
            first.as_ref().map(|i| &i.bgra),
            second.as_ref().map(|i| &i.bgra)
        );

        // Changed bytes for the same entry invalidate its cached image and re-decode.
        let updated = cache.get_or_decode("entry-a", b"Xng-v2", |b| fake_decode(b, &mut decodes));
        assert_eq!(decodes, 2);
        assert_eq!(updated.as_ref().map(|i| i.bgra[0]), Some(b'X'));

        // Filling beyond capacity (2) evicts the oldest entry ("entry-a").
        let _ = cache.get_or_decode("entry-b", b"B", |b| fake_decode(b, &mut decodes));
        let _ = cache.get_or_decode("entry-c", b"C", |b| fake_decode(b, &mut decodes));
        assert_eq!(cache.entries.len(), 2);
        let _ = cache.get_or_decode("entry-a", b"Xng-v2", |b| fake_decode(b, &mut decodes));
        assert_eq!(decodes, 5, "evicted entry-a must be decoded again");
    }

    #[test]
    fn merge_same_exe_same_tooltip_collapses_stale_uids_but_keeps_distinct_tooltips() {
        let icon = Some(IconImage {
            width: 1,
            height: 1,
            bgra: vec![1, 2, 3, 255],
        });
        let items = vec![
            TrayIcon {
                id: "sub-old-uid".into(),
                exe_path: r"C:\Apps\Sync\sync.exe".into(),
                tooltip: "Cloud Sync".into(),
                promoted: false,
                icon: None,
                click_kind: TrayClickKind::XamlOrExistingWindow,
            },
            TrayIcon {
                id: "sub-new-uid".into(),
                exe_path: r"c:\apps\sync\sync.exe".into(),
                tooltip: "  cloud sync  ".into(),
                promoted: true,
                icon: icon.clone(),
                click_kind: TrayClickKind::XamlOrExistingWindow,
            },
            // Same exe, different tooltip -> distinct icon, must stay separate.
            TrayIcon {
                id: "sub-other-tooltip".into(),
                exe_path: r"C:\Apps\Sync\sync.exe".into(),
                tooltip: "Cloud Sync · Alerts".into(),
                promoted: false,
                icon: None,
                click_kind: TrayClickKind::XamlOrExistingWindow,
            },
            // Different exe, same tooltip -> different app, must stay separate.
            TrayIcon {
                id: "sub-other-exe".into(),
                exe_path: r"C:\Apps\Other\other.exe".into(),
                tooltip: "Cloud Sync".into(),
                promoted: false,
                icon: None,
                click_kind: TrayClickKind::XamlOrExistingWindow,
            },
        ];

        let merged = merge_same_exe_same_tooltip(items);
        assert_eq!(merged.len(), 3);
        assert!(
            merged[0].promoted,
            "promoted flag must be preserved on merge"
        );
        assert!(
            merged[0].icon.is_some(),
            "available icon must be preserved on merge"
        );
        assert_eq!(merged[1].tooltip, "Cloud Sync · Alerts");
        assert_eq!(merged[2].exe_path, r"C:\Apps\Other\other.exe");
    }
}
