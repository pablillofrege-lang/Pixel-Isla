//! Watcher of the render folders of the user's editor. It wakes only when the
//! system says something changed in one of them (0 ms CPU otherwise), looks at
//! the files touched in the last seconds and gives the island their sizes; the
//! island decides what is an export (`pixel_core::island::export`).

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use pixel_core::island::export::Observed;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::{
            CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::HSTRING,
};

/// Folders watched at most (a wait handle each).
pub const MAX_FOLDERS: usize = 8;
/// Bursts of size changes are read once per this many milliseconds.
const DEBOUNCE_MS: u32 = 300;
/// Only files written this recently are looked at.
const RECENT: Duration = Duration::from_secs(30);

/// The files of `folders` written lately, with their size.
#[must_use]
pub fn scan(folders: &[PathBuf]) -> Vec<Observed> {
    let now = SystemTime::now();
    let mut out = Vec::new();
    for folder in folders {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let recent = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_none_or(|age| age <= RECENT);
            if meta.is_file() && recent {
                out.push(Observed {
                    name: entry.path().to_string_lossy().into_owned(),
                    size: meta.len(),
                });
            }
        }
    }
    out
}

pub struct ExportWatch {
    stop: isize,
    thread: Option<JoinHandle<()>>,
    files: Arc<Mutex<Vec<Observed>>>,
}

impl ExportWatch {
    /// `None` when no folder exists or the thread cannot start.
    #[must_use]
    pub fn start(window: isize, message: u32, folders: Vec<PathBuf>) -> Option<Self> {
        let folders: Vec<PathBuf> = folders
            .into_iter()
            .filter(|f| f.is_dir())
            .take(MAX_FOLDERS)
            .collect();
        if folders.is_empty() {
            return None;
        }
        // SAFETY: Creating a manual-reset Win32 event closed on Drop.
        let stop_handle = unsafe { CreateEventW(None, true, false, None).ok()? };
        let stop_raw = stop_handle.0 as isize;
        let files = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&files);
        let thread = thread::Builder::new()
            .name("pixel-isla-export".into())
            .spawn(move || watch_loop(&folders, stop_raw, window, message, &shared))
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
            files,
        })
    }

    /// What the last scan saw.
    #[must_use]
    pub fn files(&self) -> Vec<Observed> {
        self.files.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for ExportWatch {
    fn drop(&mut self) {
        let stop = HANDLE(self.stop as *mut _);
        // SAFETY: Signals the stop event so the thread wakes at once.
        unsafe {
            let _ = SetEvent(stop);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // SAFETY: The thread no longer uses the handle.
        unsafe {
            let _ = CloseHandle(stop);
        }
    }
}

fn watch_loop(
    folders: &[PathBuf],
    stop_raw: isize,
    window: isize,
    message: u32,
    shared: &Mutex<Vec<Observed>>,
) {
    let filter =
        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
    let mut changes: Vec<HANDLE> = Vec::new();
    for folder in folders {
        let wide = HSTRING::from(folder.as_os_str());
        // SAFETY: Standard directory change notification on a folder that exists.
        if let Ok(handle) = unsafe { FindFirstChangeNotificationW(&wide, false, filter) } {
            changes.push(handle);
        }
    }
    if changes.is_empty() {
        return;
    }
    let stop = HANDLE(stop_raw as *mut _);
    let mut handles = vec![stop];
    handles.extend(&changes);
    loop {
        // SAFETY: Waiting on live Win32 handles (0 ms idle CPU).
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            break;
        }
        // SAFETY: Waits for the end of a burst; wakes at once on stop.
        if unsafe { WaitForSingleObject(stop, DEBOUNCE_MS) } == WAIT_OBJECT_0 {
            break;
        }
        // Re-arm every notification before scanning so nothing is missed.
        let mut alive = true;
        for &change in &changes {
            // SAFETY: Re-arming our own notification handle.
            alive &= unsafe { FindNextChangeNotification(change) }.is_ok();
        }
        let seen = scan(folders);
        if let Ok(mut guard) = shared.lock() {
            *guard = seen;
        }
        // SAFETY: Posting an app message to the island's live window.
        unsafe {
            let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
        }
        if !alive {
            break;
        }
    }
    for change in changes {
        // SAFETY: Balanced with `FindFirstChangeNotificationW`.
        unsafe {
            let _ = FindCloseChangeNotification(change);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scan_sees_recent_files_and_skips_folders_that_do_not_exist() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("pixel-export-scan-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("a.mp4"), vec![0u8; 1234])?;
        let seen = scan(&[dir.clone(), dir.join("no-existe")]);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].size, 1234);
        assert!(seen[0].name.ends_with("a.mp4"));
        Ok(())
    }

    #[test]
    fn no_folder_means_no_watcher_and_no_thread() {
        assert!(ExportWatch::start(0, 0, vec![PathBuf::from(r"Z:\no\existe")]).is_none());
        assert!(ExportWatch::start(0, 0, Vec::new()).is_none());
    }
}
