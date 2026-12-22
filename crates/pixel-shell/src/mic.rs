//! Microphone mute watcher and global mute toggle (`MicSwitch`, Ctrl+Alt+M).

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM},
        Media::Audio::{
            AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
            Endpoints::{
                IAudioEndpointVolume, IAudioEndpointVolumeCallback,
                IAudioEndpointVolumeCallback_Impl,
            },
            IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
            MMDeviceEnumerator, eCapture, eConsole,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{PCWSTR, Result, implement},
};

const MUTE_UNKNOWN: u8 = 2;

/// Device IDs of microphones that Pixel Isla itself muted on the last toggle,
/// so the next toggle only unmutes those and leaves user-muted mics alone.
static MUTED_BY_US: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn notify(window: isize, message: u32) {
    // SAFETY: Posts a notification to our own live window handle.
    unsafe {
        let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct MicVolumeChanged {
    window: isize,
    message: u32,
    last_muted: Arc<AtomicU8>,
}

impl IAudioEndpointVolumeCallback_Impl for MicVolumeChanged_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if !data.is_null() {
            // SAFETY: Core Audio passes a valid pointer for the duration of `OnNotify`.
            let muted = unsafe { (*data).bMuted.as_bool() };
            let next = u8::from(muted);
            let prev = self.last_muted.swap(next, Ordering::AcqRel);
            // Ignore AGC/gain-only volume changes (e.g. Discord/Teams) when mute didn't change.
            if prev == next {
                return Ok(());
            }
        }
        notify(self.window, self.message);
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DefaultMicChanged {
    window: isize,
    message: u32,
    dirty: Arc<AtomicBool>,
}

impl IMMNotificationClient_Impl for DefaultMicChanged_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> Result<()> {
        self.dirty.store(true, Ordering::Release);
        notify(self.window, self.message);
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> Result<()> {
        self.dirty.store(true, Ordering::Release);
        notify(self.window, self.message);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> Result<()> {
        self.dirty.store(true, Ordering::Release);
        notify(self.window, self.message);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> Result<()> {
        if flow == eCapture && role == eConsole {
            self.dirty.store(true, Ordering::Release);
            notify(self.window, self.message);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// Watches the default capture device for mute/unmute changes (whether from our
/// hotkey, hardware button, or another app). Handles systems with no microphone
/// gracefully without erroring.
pub struct MicWatch {
    enumerator: IMMDeviceEnumerator,
    endpoint: Option<IAudioEndpointVolume>,
    callback: IAudioEndpointVolumeCallback,
    device_client: IMMNotificationClient,
    device_changed: Arc<AtomicBool>,
    last_muted: Arc<AtomicU8>,
}

impl MicWatch {
    #[must_use]
    pub fn new(window: isize, message: u32) -> Option<Self> {
        // SAFETY: Standard Core Audio COM enumerator on an apartment-initialized thread.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()? };
        let last_muted = Arc::new(AtomicU8::new(MUTE_UNKNOWN));
        let callback: IAudioEndpointVolumeCallback = MicVolumeChanged {
            window,
            message,
            last_muted: Arc::clone(&last_muted),
        }
        .into();
        let dirty = Arc::new(AtomicBool::new(false));
        let device_client: IMMNotificationClient = DefaultMicChanged {
            window,
            message,
            dirty: Arc::clone(&dirty),
        }
        .into();
        // SAFETY: Registration balanced in `Drop`.
        let _ = unsafe { enumerator.RegisterEndpointNotificationCallback(&device_client) };
        let mut watch = Self {
            enumerator,
            endpoint: None,
            callback,
            device_client,
            device_changed: dirty,
            last_muted,
        };
        watch.attach();
        Some(watch)
    }

    fn attach(&mut self) {
        self.detach();
        self.last_muted.store(MUTE_UNKNOWN, Ordering::Release);
        // SAFETY: Querying default console capture endpoint.
        let endpoint = unsafe {
            self.enumerator
                .GetDefaultAudioEndpoint(eCapture, eConsole)
                .ok()
                .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok())
        };
        if let Some(ep) = endpoint {
            // Seed `last_muted` so gain-only changes right after attach are ignored.
            // SAFETY: Read-only mute query.
            if let Ok(muted) = unsafe { ep.GetMute() } {
                self.last_muted
                    .store(u8::from(muted.as_bool()), Ordering::Release);
            }
            // SAFETY: Balanced in `detach` / `Drop`.
            let _ = unsafe { ep.RegisterControlChangeNotify(&self.callback) };
            self.endpoint = Some(ep);
        }
    }

    fn detach(&mut self) {
        if let Some(ep) = self.endpoint.take() {
            // SAFETY: Matches `RegisterControlChangeNotify`.
            let _ = unsafe { ep.UnregisterControlChangeNotify(&self.callback) };
        }
    }

    /// Returns `true` if the default capture device changed since the last call
    /// and re-attaches the volume callback.
    pub fn take_device_changed(&mut self) -> bool {
        let changed = self.device_changed.swap(false, Ordering::AcqRel);
        if changed {
            self.attach();
        }
        changed
    }

    /// Current mute state of the default microphone, or `None` if no mic exists.
    #[must_use]
    pub fn muted(&self) -> Option<bool> {
        let ep = self.endpoint.as_ref()?;
        // SAFETY: Read-only mute query.
        unsafe { ep.GetMute().ok().map(|b| b.as_bool()) }
    }
}

impl Drop for MicWatch {
    fn drop(&mut self) {
        self.detach();
        // SAFETY: Matches `RegisterEndpointNotificationCallback`.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.device_client)
        };
    }
}

/// Pure plan for a global mic mute toggle that preserves user-muted devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicTogglePlan {
    pub target_muted: bool,
    pub target_ids: Vec<String>,
    pub remembered_muted: Vec<String>,
}

/// Pure decision:
/// - If any active microphone is live (`!muted`), mute all live microphones and
///   remember their IDs.
/// - If all active microphones are muted, unmute **only** the IDs previously
///   muted by us. If none are remembered (e.g. after a restart), unmute only
///   `default_id` (falling back to the first device if `default_id` is absent).
#[must_use]
pub fn plan_mic_toggle(
    devices: &[(String, bool)],
    previously_muted_by_us: &[String],
    default_id: Option<&str>,
) -> Option<MicTogglePlan> {
    if devices.is_empty() {
        return None;
    }
    let live_ids: Vec<String> = devices
        .iter()
        .filter(|(_, muted)| !*muted)
        .map(|(id, _)| id.clone())
        .collect();
    if !live_ids.is_empty() {
        return Some(MicTogglePlan {
            target_muted: true,
            target_ids: live_ids.clone(),
            remembered_muted: live_ids,
        });
    }
    let mut to_unmute: Vec<String> = devices
        .iter()
        .filter(|(id, _)| previously_muted_by_us.iter().any(|r| r == id))
        .map(|(id, _)| id.clone())
        .collect();
    if to_unmute.is_empty() {
        if let Some(def) = default_id
            && devices.iter().any(|(id, _)| id == def)
        {
            to_unmute.push(def.to_owned());
        } else {
            to_unmute.push(devices[0].0.clone());
        }
    }
    Some(MicTogglePlan {
        target_muted: false,
        target_ids: to_unmute,
        remembered_muted: Vec::new(),
    })
}

fn device_id(dev: &IMMDevice) -> Option<String> {
    // SAFETY: `GetId` allocates a CoTaskMem UTF-16 string freed below.
    unsafe {
        let raw = dev.GetId().ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text
    }
}

/// Toggles mute on active Windows capture endpoints (`MicSwitch`), remembering
/// which devices were live so user-muted microphones are never accidentally
/// unmuted. Returns `Some(true)` if muted, `Some(false)` if unmuted, or `None`
/// if no active microphone exists on this PC.
pub fn toggle_all_mics() -> Option<bool> {
    // SAFETY: Standard Core Audio enumeration and mute update on active capture devices.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let default_id = enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .ok()
            .and_then(|dev| device_id(&dev));
        let collection = enumerator
            .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            .ok()?;
        let count = collection.GetCount().ok()?;
        if count == 0 {
            return None;
        }
        let mut endpoints: Vec<(String, IAudioEndpointVolume)> = Vec::with_capacity(count as usize);
        let mut states: Vec<(String, bool)> = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(dev) = collection.Item(i)
                && let Some(id) = device_id(&dev)
                && let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                && let Ok(muted) = ep.GetMute()
            {
                states.push((id.clone(), muted.as_bool()));
                endpoints.push((id, ep));
            }
        }
        let prev = MUTED_BY_US
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let plan = plan_mic_toggle(&states, &prev, default_id.as_deref())?;
        for (id, ep) in &endpoints {
            if plan.target_ids.iter().any(|target| target == id) {
                let _ = ep.SetMute(plan.target_muted, std::ptr::null());
            }
        }
        if let Ok(mut guard) = MUTED_BY_US.lock() {
            *guard = plan.remembered_muted;
        }
        Some(plan.target_muted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_remembers_which_mics_were_live_and_leaves_user_muted_mics_off() {
        let devices = vec![("mic-a".into(), false), ("mic-b".into(), true)];
        let mute = plan_mic_toggle(&devices, &[], Some("mic-a"));
        assert_eq!(
            mute,
            Some(MicTogglePlan {
                target_muted: true,
                target_ids: vec!["mic-a".into()],
                remembered_muted: vec!["mic-a".into()],
            })
        );

        let all_muted = vec![("mic-a".into(), true), ("mic-b".into(), true)];
        let remembered = mute.map(|p| p.remembered_muted).unwrap_or_default();
        let unmute = plan_mic_toggle(&all_muted, &remembered, Some("mic-a"));
        assert_eq!(
            unmute,
            Some(MicTogglePlan {
                target_muted: false,
                target_ids: vec!["mic-a".into()],
                remembered_muted: Vec::new(),
            })
        );
    }

    #[test]
    fn unmute_with_empty_memory_only_enables_default_mic() {
        let all_muted = vec![("mic-a".into(), true), ("mic-b".into(), true)];
        let plan = plan_mic_toggle(&all_muted, &[], Some("mic-b"));
        assert_eq!(
            plan,
            Some(MicTogglePlan {
                target_muted: false,
                target_ids: vec!["mic-b".into()],
                remembered_muted: Vec::new(),
            })
        );
        assert_eq!(plan_mic_toggle(&[], &[], None), None);
    }
}
