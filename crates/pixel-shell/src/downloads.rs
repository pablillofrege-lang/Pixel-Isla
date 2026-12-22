//! Event-driven watcher for browser downloads in the user's Downloads folder.
//!
//! Uses `FindFirstChangeNotificationW` + a manual-reset stop event (0 ms idle
//! CPU), coalesces rapid size updates over 300 ms, and scans only partial
//! browser extensions (`*.crdownload`, `*.part`, `*.opdownload`) via
//! `FindFirstFileW` instead of reading the entire Downloads directory.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_SIZE,
            FindClose, FindCloseChangeNotification, FindFirstChangeNotificationW, FindFirstFileW,
            FindNextChangeNotification, FindNextFileW, WIN32_FIND_DATAW,
        },
        System::{
            Com::CoTaskMemFree,
            Threading::{
                CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
            WindowsAndMessaging::PostMessageW,
        },
    },
    core::HSTRING,
};

/// Debounce window to coalesce rapid `FILE_NOTIFY_CHANGE_SIZE` bursts during
/// active downloads (exits immediately when `stop` is signaled).
const DEBOUNCE_MS: u32 = 300;

const PARTIAL_PATTERNS: [&str; 3] = ["*.crdownload", "*.part", "*.opdownload"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveDownload {
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletedDownload {
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DownloadSnapshot {
    pub active: Option<ActiveDownload>,
    pub completed: Option<CompletedDownload>,
}

/// Returns the user's Downloads folder path via Windows Known Folders.
#[must_use]
pub fn downloads_dir() -> Option<PathBuf> {
    // SAFETY: `SHGetKnownFolderPath` allocates a CoTaskMem UTF-16 string freed below.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text.map(PathBuf::from)
    }
}

/// Recognizes browser partial download extensions (Chrome/Edge, Firefox, Opera).
#[must_use]
pub fn partial_target_name(file_name: &str) -> Option<String> {
    for suffix in [".crdownload", ".part", ".opdownload"] {
        if let Some(stem) = file_name.strip_suffix(suffix) {
            let trimmed = stem.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Pure diff tracker: observes maps of `(partial_name -> bytes)` and resolves
/// final file sizes ONLY for partial names that disappeared.
#[derive(Default)]
pub struct DownloadTracker {
    active_partials: BTreeMap<String, u64>,
}

impl DownloadTracker {
    /// Observes current active partials and resolves any vanished partial via
    /// `final_size(target_name)` (so unchanged files in Downloads are never stat'd).
    pub fn observe_with(
        &mut self,
        partials: &BTreeMap<String, u64>,
        mut final_size: impl FnMut(&str) -> Option<u64>,
    ) -> DownloadSnapshot {
        let mut completed = None;
        for (target_name, &prev_bytes) in &self.active_partials {
            if !partials.contains_key(target_name)
                && let Some(final_bytes) = final_size(target_name)
            {
                completed = Some(CompletedDownload {
                    name: target_name.clone(),
                    bytes: final_bytes.max(prev_bytes),
                });
            }
        }
        self.active_partials = partials.clone();
        let active = self
            .active_partials
            .iter()
            .max_by_key(|(_, bytes)| *bytes)
            .map(|(name, &bytes)| ActiveDownload {
                name: name.clone(),
                bytes,
            });
        DownloadSnapshot { active, completed }
    }

    pub fn observe(
        &mut self,
        partials: &BTreeMap<String, u64>,
        finals: &BTreeMap<String, u64>,
    ) -> DownloadSnapshot {
        self.observe_with(partials, |name| finals.get(name).copied())
    }
}

/// Scans ONLY browser partial files (`*.crdownload`, `*.part`, `*.opdownload`)
/// in `dir` via `FindFirstFileW`, avoiding enumerating thousands of unrelated files.
fn scan_partials(dir: &Path) -> BTreeMap<String, u64> {
    let mut partials = BTreeMap::new();
    for pattern in PARTIAL_PATTERNS {
        let query = HSTRING::from(dir.join(pattern).as_os_str());
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: Standard Win32 wildcard file search; closed with `FindClose`.
        let Ok(handle) = (unsafe { FindFirstFileW(&query, &mut data) }) else {
            continue;
        };
        loop {
            if (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
                let len = data
                    .cFileName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(data.cFileName.len());
                let name = String::from_utf16_lossy(&data.cFileName[..len]);
                if let Some(target) = partial_target_name(&name) {
                    let size = (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow);
                    partials.insert(target, size);
                }
            }
            // SAFETY: Advancing live find handle.
            if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
                break;
            }
        }
        // SAFETY: Balanced with `FindFirstFileW`.
        unsafe {
            let _ = FindClose(handle);
        }
    }
    partials
}

fn read_final_size(dir: &Path, name: &str) -> Option<u64> {
    let meta = fs::metadata(dir.join(name)).ok()?;
    meta.is_file().then_some(meta.len())
}

/// Background watcher that posts `message` to `window` whenever browser
/// downloads in the Downloads folder progress or finish.
pub struct DownloadWatch {
    stop: isize,
    thread: Option<JoinHandle<()>>,
    state: Arc<Mutex<DownloadSnapshot>>,
}

impl DownloadWatch {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Option<Self> {
        let dir = downloads_dir()?;
        // SAFETY: Creating a manual-reset Win32 event closed on Drop.
        let stop_handle = unsafe { CreateEventW(None, true, false, None).ok()? };
        let stop_raw = stop_handle.0 as isize;
        let state = Arc::new(Mutex::new(DownloadSnapshot::default()));
        let shared = Arc::clone(&state);

        let thread = thread::Builder::new()
            .name("pixel-isla-downloads".into())
            .spawn(move || {
                watch_loop(&dir, stop_raw, window, message, &shared);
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

    pub fn take_snapshot(&self) -> DownloadSnapshot {
        let Ok(mut guard) = self.state.lock() else {
            return DownloadSnapshot::default();
        };
        let snap = guard.clone();
        guard.completed = None;
        snap
    }
}

impl Drop for DownloadWatch {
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

fn watch_loop(
    dir: &Path,
    stop_raw: isize,
    window: isize,
    message: u32,
    shared: &Mutex<DownloadSnapshot>,
) {
    let wide = HSTRING::from(dir.as_os_str());
    // SAFETY: Standard directory change notification on the Downloads folder.
    let Ok(change) = (unsafe {
        FindFirstChangeNotificationW(
            &wide,
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE,
        )
    }) else {
        return;
    };
    let mut tracker = DownloadTracker::default();
    let initial = scan_partials(dir);
    let _ = tracker.observe_with(&initial, |_| None);

    let stop = HANDLE(stop_raw as *mut _);
    let handles = [stop, change];
    loop {
        // SAFETY: Waiting on our two live Win32 handles (0 ms idle CPU).
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            break;
        }
        // Coalesce bursts of `FILE_NOTIFY_CHANGE_SIZE`; wakes immediately on stop.
        // SAFETY: Waiting on our live stop event.
        if unsafe { WaitForSingleObject(stop, DEBOUNCE_MS) } == WAIT_OBJECT_0 {
            break;
        }
        // Re-arm before scanning so changes arriving during scan are never missed.
        // SAFETY: Re-arming directory change notification.
        let rearmed = unsafe { FindNextChangeNotification(change) }.is_ok();

        let partials = scan_partials(dir);
        let snap = tracker.observe_with(&partials, |name| read_final_size(dir, name));
        let should_notify = if let Ok(mut guard) = shared.lock() {
            let changed = guard.active != snap.active || snap.completed.is_some();
            guard.active = snap.active;
            if snap.completed.is_some() {
                guard.completed = snap.completed;
            }
            changed
        } else {
            false
        };
        if should_notify {
            // SAFETY: Posting an app message to our own live window handle.
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
            }
        }
        if !rearmed {
            break;
        }
    }
    // SAFETY: Balanced with `FindFirstChangeNotificationW`.
    unsafe {
        let _ = FindCloseChangeNotification(change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_extensions_are_detected_and_completion_fires_once() {
        assert_eq!(
            partial_target_name("installer.exe.crdownload"),
            Some("installer.exe".into())
        );
        assert_eq!(
            partial_target_name("archive.zip.part"),
            Some("archive.zip".into())
        );
        assert_eq!(partial_target_name("video.mp4"), None);

        let mut tracker = DownloadTracker::default();
        let mut partials = BTreeMap::new();
        partials.insert("installer.exe".into(), 5_242_880);
        let snap = tracker.observe(&partials, &BTreeMap::new());
        assert_eq!(
            snap.active,
            Some(ActiveDownload {
                name: "installer.exe".into(),
                bytes: 5_242_880
            })
        );
        assert_eq!(snap.completed, None);

        // Partial disappears and final file is present -> CompletedDownload!
        let mut looked_up = Vec::new();
        let done = tracker.observe_with(&BTreeMap::new(), |name| {
            looked_up.push(name.to_owned());
            (name == "installer.exe").then_some(10_485_760)
        });
        assert_eq!(looked_up, vec!["installer.exe"]);
        assert_eq!(done.active, None);
        assert_eq!(
            done.completed,
            Some(CompletedDownload {
                name: "installer.exe".into(),
                bytes: 10_485_760
            })
        );
    }

    #[test]
    fn scan_partials_ignores_unrelated_files_in_directory() -> Result<(), std::io::Error> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-dl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("notes.txt"), b"unrelated")?;
        fs::write(dir.join("video.mp4"), b"already done")?;
        fs::write(dir.join("game.iso.crdownload"), vec![0u8; 4096])?;
        fs::write(dir.join("patch.zip.part"), vec![0u8; 1024])?;

        let partials = scan_partials(&dir);
        assert_eq!(partials.len(), 2);
        assert_eq!(partials.get("game.iso"), Some(&4096));
        assert_eq!(partials.get("patch.zip"), Some(&1024));

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
