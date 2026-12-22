//! Windows sensor privacy indicator (microphone / webcam in use).
//!
//! Reads the standard Windows CapabilityAccessManager ConsentStore under HKCU
//! (`LastUsedTimeStart > 0 && LastUsedTimeStop == 0`) and watches changes via
//! asynchronous `RegNotifyChangeKeyValue` on a background thread (0 ms idle CPU).

use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        System::{
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_READ, REG_NOTIFY_CHANGE_LAST_SET,
                REG_NOTIFY_CHANGE_NAME, RRF_RT_REG_QWORD, RegCloseKey, RegEnumKeyExW, RegGetValueW,
                RegNotifyChangeKeyValue, RegOpenKeyExW,
            },
            Threading::{
                CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

const MIC_CONSENT_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
const CAM_CONSENT_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam";

/// Coalesces rapid bursts of ConsentStore registry writes (e.g. app opening
/// mic and camera together) while keeping stop cancellation instant.
const COALESCE_MS: u32 = 150;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivacyState {
    pub mic_app: Option<String>,
    pub camera_app: Option<String>,
}

impl PrivacyState {
    #[must_use]
    pub fn active(&self) -> bool {
        self.mic_app.is_some() || self.camera_app.is_some()
    }
}

/// Checks whether any app is actively using the microphone or webcam.
#[must_use]
pub fn read_sensors() -> PrivacyState {
    read_sensors_ignoring(&[])
}

/// Like [`read_sensors`], but the apps in `ignore` (names or paths, any case)
/// never count: the next app in use is shown instead, or none.
#[must_use]
pub fn read_sensors_ignoring(ignore: &[String]) -> PrivacyState {
    PrivacyState {
        mic_app: find_active_app(MIC_CONSENT_PATH, ignore),
        camera_app: find_active_app(CAM_CONSENT_PATH, ignore),
    }
}

/// Whether a ConsentStore entry (`raw` key, `friendly` label) is one of the
/// apps the user asked to ignore. The list holds names (`Discord`) or paths
/// (`C:\...\Discord.exe`); only the file name counts, without `.exe`.
#[must_use]
pub fn is_ignored(raw: &str, friendly: &str, ignore: &[String]) -> bool {
    let stem = |text: &str| -> String {
        let file = text.rsplit(['\\', '/', '#']).next().unwrap_or(text).trim();
        let lower = file.to_ascii_lowercase();
        lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
    };
    let (raw_stem, friendly_stem) = (stem(raw), stem(friendly));
    ignore.iter().any(|entry| {
        let wanted = stem(entry);
        !wanted.is_empty() && (wanted == raw_stem || wanted == friendly_stem)
    })
}

/// Event-driven watcher over the HKCU ConsentStore keys using
/// `RegNotifyChangeKeyValue`. Consumes 0 ms CPU when idle and stops cleanly on `Drop`.
pub struct PrivacyWatch {
    stop: isize,
    thread: Option<JoinHandle<()>>,
    state: Arc<Mutex<PrivacyState>>,
}

impl PrivacyWatch {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Option<Self> {
        Self::start_ignoring(window, message, Vec::new())
    }

    /// As [`PrivacyWatch::start`], skipping the apps in `ignore`.
    #[must_use]
    pub fn start_ignoring(window: isize, message: u32, ignore: Vec<String>) -> Option<Self> {
        // SAFETY: Creating a manual-reset Win32 event closed on `Drop`.
        let stop_handle = unsafe { CreateEventW(None, true, false, None).ok()? };
        let stop_raw = stop_handle.0 as isize;
        let initial = read_sensors_ignoring(&ignore);
        let state = Arc::new(Mutex::new(initial));
        let shared = Arc::clone(&state);

        let thread = thread::Builder::new()
            .name("pixel-isla-privacy".into())
            .spawn(move || {
                watch_loop(stop_raw, window, message, &shared, &ignore);
            })
            .ok();

        let Some(thread) = thread else {
            // SAFETY: Handle never handed to a thread.
            unsafe {
                let _ = CloseHandle(stop_handle);
            }
            return None;
        };

        Some(Self {
            stop: stop_raw,
            thread: Some(thread),
            state,
        })
    }

    #[must_use]
    pub fn state(&self) -> PrivacyState {
        self.state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl Drop for PrivacyWatch {
    fn drop(&mut self) {
        let stop = HANDLE(self.stop as *mut _);
        // SAFETY: Signals the stop event so the watcher thread wakes immediately.
        unsafe {
            let _ = SetEvent(stop);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // SAFETY: Handle is no longer referenced by the joined thread.
        unsafe {
            let _ = CloseHandle(stop);
        }
    }
}

fn open_watch_key(path: &str) -> Option<(HKEY, HANDLE)> {
    let wide = HSTRING::from(path);
    let mut key = HKEY::default();
    // SAFETY: Opening HKCU ConsentStore key for read/notify; closed before thread exits.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &wide,
            Some(0),
            KEY_READ | KEY_NOTIFY,
            &mut key,
        )
    }
    .is_err()
    {
        return None;
    }
    // SAFETY: Auto-reset event for `RegNotifyChangeKeyValue`.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        unsafe {
            let _ = RegCloseKey(key);
        }
        return None;
    };
    Some((key, event))
}

fn watch_loop(
    stop_raw: isize,
    window: isize,
    message: u32,
    shared: &Mutex<PrivacyState>,
    ignore: &[String],
) {
    let watched: Vec<(HKEY, HANDLE)> = [MIC_CONSENT_PATH, CAM_CONSENT_PATH]
        .into_iter()
        .filter_map(open_watch_key)
        .collect();
    if watched.is_empty() {
        return;
    }

    let stop = HANDLE(stop_raw as *mut _);
    let mut handles = Vec::with_capacity(1 + watched.len());
    handles.push(stop);
    for &(_, ev) in &watched {
        handles.push(ev);
    }

    let filter = REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME;
    loop {
        let mut armed = false;
        for &(key, ev) in &watched {
            // SAFETY: Async subtree registry watch tied to `ev` and this thread.
            if unsafe { RegNotifyChangeKeyValue(key, true, filter, Some(ev), true) }.is_ok() {
                armed = true;
            }
        }
        if !armed {
            break;
        }
        // SAFETY: Waiting on live stop + registry change events (0 ms idle CPU).
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            break;
        }
        // Coalesce rapid registry writes; exits immediately if stop is signaled.
        // SAFETY: Waiting on our live stop event.
        if unsafe { WaitForSingleObject(stop, COALESCE_MS) } == WAIT_OBJECT_0 {
            break;
        }
        let next = read_sensors_ignoring(ignore);
        let changed = if let Ok(mut guard) = shared.lock() {
            if *guard != next {
                *guard = next;
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed && window != 0 {
            // SAFETY: Posting an app message to our own live window handle.
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
            }
        }
    }

    for (key, ev) in watched {
        // SAFETY: Balanced with `open_watch_key`.
        unsafe {
            let _ = RegCloseKey(key);
            let _ = CloseHandle(ev);
        }
    }
}

fn find_active_app(base_path: &str, ignore: &[String]) -> Option<String> {
    if let Some(app) = scan_key(base_path, false, ignore) {
        return Some(app);
    }
    let non_packaged = format!(r"{base_path}\NonPackaged");
    scan_key(&non_packaged, true, ignore)
}

fn scan_key(subkey: &str, non_packaged: bool, ignore: &[String]) -> Option<String> {
    let wide = HSTRING::from(subkey);
    let mut root = HKEY::default();
    // SAFETY: Read-only HKCU registry open, always closed below.
    let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &wide, Some(0), KEY_READ, &mut root) };
    if opened.is_err() {
        return None;
    }
    let mut found = None;
    let mut index = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut name_len = name_buf.len() as u32;
        // SAFETY: Standard registry subkey enumeration.
        let status = unsafe {
            RegEnumKeyExW(
                root,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if status.is_err() {
            break;
        }
        index += 1;
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if !non_packaged && name.eq_ignore_ascii_case("NonPackaged") {
            continue;
        }
        if is_entry_active(root, &name) {
            let friendly = friendly_app_name(&name, non_packaged);
            if is_ignored(&name, &friendly, ignore) {
                continue;
            }
            found = Some(friendly);
            break;
        }
    }
    // SAFETY: Matches `RegOpenKeyExW`.
    unsafe {
        let _ = RegCloseKey(root);
    }
    found
}

fn is_entry_active(parent: HKEY, subkey: &str) -> bool {
    let wide = HSTRING::from(subkey);
    let mut key = HKEY::default();
    // SAFETY: Read-only subkey open, closed below.
    if unsafe { RegOpenKeyExW(parent, &wide, Some(0), KEY_READ, &mut key) }.is_err() {
        return false;
    }
    let start = read_qword(key, w!("LastUsedTimeStart")).unwrap_or(0);
    let stop = read_qword(key, w!("LastUsedTimeStop")).unwrap_or(1);
    // SAFETY: Matches `RegOpenKeyExW`.
    unsafe {
        let _ = RegCloseKey(key);
    }
    start > 0 && stop == 0
}

fn read_qword(key: HKEY, value: PCWSTR) -> Option<u64> {
    let mut out = 0u64;
    let mut size = size_of::<u64>() as u32;
    // SAFETY: `out` is sized for a single QWORD.
    let status = unsafe {
        RegGetValueW(
            key,
            None,
            value,
            RRF_RT_REG_QWORD,
            None,
            Some((&raw mut out).cast()),
            Some(&mut size),
        )
    };
    status.is_ok().then_some(out)
}

/// Turns a ConsentStore key name into a readable app label.
#[must_use]
pub fn friendly_app_name(raw: &str, non_packaged: bool) -> String {
    if non_packaged {
        // NonPackaged keys encode paths with `#` in place of `\`.
        let file = raw.rsplit('#').next().unwrap_or(raw);
        let stem = file
            .strip_suffix(".exe")
            .or_else(|| file.strip_suffix(".EXE"))
            .unwrap_or(file);
        return stem.to_owned();
    }
    // Packaged apps look like `Microsoft.WindowsCamera_8wekyb3d8bbwe`.
    let base = raw.split('_').next().unwrap_or(raw);
    base.rsplit('.').next().unwrap_or(base).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_app_name_cleans_packaged_and_win32_keys() {
        assert_eq!(
            friendly_app_name(r"C:#Program Files#Discord#Discord.exe", true),
            "Discord"
        );
        assert_eq!(
            friendly_app_name("Microsoft.WindowsCamera_8wekyb3d8bbwe", false),
            "WindowsCamera"
        );
        assert_eq!(friendly_app_name("obs64.EXE", true), "obs64");
    }

    #[test]
    fn an_ignored_app_is_matched_by_name_or_by_path_in_any_case() {
        let ignore = vec![
            r"C:\Program Files\Discord\Discord.exe".to_owned(),
            "obs64".to_owned(),
            "  ".to_owned(),
        ];
        assert!(is_ignored(
            r"C:#Program Files#Discord#Discord.exe",
            "Discord",
            &ignore
        ));
        assert!(is_ignored(r"D:#Otra#DISCORD.EXE", "DISCORD", &ignore));
        assert!(is_ignored("obs64.exe", "obs64", &ignore));
        assert!(!is_ignored(
            "Microsoft.WindowsCamera_8wekyb3d8bbwe",
            "WindowsCamera",
            &ignore
        ));
        assert!(!is_ignored("Discord2.exe", "Discord2", &ignore));
        assert!(!is_ignored("x.exe", "x", &[]));
    }

    #[test]
    fn privacy_watch_starts_and_stops_cleanly_without_polling() {
        let watch = PrivacyWatch::start(0, 0);
        assert!(watch.is_some());
        drop(watch);
    }
}
