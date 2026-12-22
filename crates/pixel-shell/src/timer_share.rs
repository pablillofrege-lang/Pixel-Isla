//! The island's focus timer, shared with the bar through one small text file.
//!
//! The island and the bar are different processes, so the island writes its
//! timer state with [`publish`] whenever it starts, pauses, resumes, resets or
//! finishes, and the bar shows it. The bar learns of a change from [`FileWatch`]
//! (a directory change notification: no polling, 0 ms CPU while nothing changes)
//! and counts seconds itself from the saved end time, so the file is written
//! once per change, not once per second.

use std::{
    env, fs,
    path::PathBuf,
    thread::{self, JoinHandle},
    time::{SystemTime, UNIX_EPOCH},
};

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

/// Debounce so a write that lands in two steps posts one message.
const DEBOUNCE_MS: u32 = 60;

/// The timer as the island last saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerSnapshot {
    /// Focus phase (`true`) or break phase (`false`).
    pub focus: bool,
    pub running: bool,
    /// Seconds left when the snapshot was written.
    pub remaining_secs: u32,
    /// Length of the whole phase, in seconds.
    pub total_secs: u32,
    /// Wall-clock time of the write, in milliseconds since the Unix epoch.
    pub saved_at_ms: u64,
}

impl TimerSnapshot {
    /// Seconds left at `now_ms`. A paused timer keeps its value; a running one
    /// loses the whole seconds since the write and never goes below zero.
    #[must_use]
    pub fn remaining_at(&self, now_ms: u64) -> u32 {
        if !self.running {
            return self.remaining_secs;
        }
        let elapsed =
            u32::try_from(now_ms.saturating_sub(self.saved_at_ms) / 1000).unwrap_or(u32::MAX);
        self.remaining_secs.saturating_sub(elapsed)
    }

    /// Share of the phase already spent, `0.0..=1.0`.
    #[must_use]
    pub fn progress_at(&self, now_ms: u64) -> f32 {
        let left = self.remaining_at(now_ms) as f32;
        (1.0 - left / self.total_secs.max(1) as f32).clamp(0.0, 1.0)
    }

    /// An untouched timer (full time, not running) is not worth showing.
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.running || self.remaining_secs != self.total_secs || !self.focus
    }
}

/// `6:15`, or `1:02:05` from an hour up.
#[must_use]
pub fn clock_label(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn render(snap: &TimerSnapshot) -> String {
    format!(
        "focus={}\nrunning={}\nremaining={}\ntotal={}\nsaved={}\n",
        u8::from(snap.focus),
        u8::from(snap.running),
        snap.remaining_secs,
        snap.total_secs,
        snap.saved_at_ms
    )
}

fn parse(text: &str) -> Option<TimerSnapshot> {
    let (mut focus, mut running, mut remaining, mut total, mut saved) =
        (None, None, None, None, None);
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        match key.trim() {
            "focus" => focus = Some(value == "1"),
            "running" => running = Some(value == "1"),
            "remaining" => remaining = value.parse::<u32>().ok(),
            "total" => total = value.parse::<u32>().ok(),
            "saved" => saved = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    let snap = TimerSnapshot {
        focus: focus?,
        running: running?,
        remaining_secs: remaining?,
        total_secs: total?,
        saved_at_ms: saved?,
    };
    (snap.total_secs > 0 && snap.remaining_secs <= snap.total_secs).then_some(snap)
}

/// Folder that holds only this file, so the watch fires for nothing else.
#[must_use]
pub fn dir() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("PixelIsla")
        .join("timer")
}

fn file() -> PathBuf {
    dir().join("state.txt")
}

/// Island side: saves the timer, or `None` to say there is no timer to show.
pub fn publish(snapshot: Option<&TimerSnapshot>) {
    let path = file();
    match snapshot {
        Some(snap) => {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Written whole next to the target and renamed, so the bar never
            // reads half a file.
            let tmp = path.with_extension("tmp");
            if fs::write(&tmp, render(snap)).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        }
        None => {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Island side, the usual call: stamps the snapshot with the current time and
/// saves it. `focus` is the phase, `remaining_secs` what is left of `total_secs`.
pub fn publish_now(focus: bool, running: bool, remaining_secs: u32, total_secs: u32) {
    publish(Some(&TimerSnapshot {
        focus,
        running,
        remaining_secs: remaining_secs.min(total_secs),
        total_secs: total_secs.max(1),
        saved_at_ms: now_ms(),
    }));
}

/// Bar side: the last saved timer, if any.
#[must_use]
pub fn read() -> Option<TimerSnapshot> {
    parse(&fs::read_to_string(file()).ok()?)
}

/// Posts `message` to `window` whenever the timer file changes.
pub struct FileWatch {
    stop: isize,
    thread: Option<JoinHandle<()>>,
}

impl FileWatch {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Option<Self> {
        let folder = dir();
        fs::create_dir_all(&folder).ok()?;
        // SAFETY: A manual-reset event closed in `Drop`.
        let stop = unsafe { CreateEventW(None, true, false, None).ok()? };
        let stop_raw = stop.0 as isize;
        let thread = thread::Builder::new()
            .name("pixel-isla-timer-watch".into())
            .spawn(move || watch_loop(&folder, stop_raw, window, message))
            .ok();
        let Some(thread) = thread else {
            // SAFETY: Never handed to a thread.
            unsafe {
                let _ = CloseHandle(stop);
            }
            return None;
        };
        Some(Self {
            stop: stop_raw,
            thread: Some(thread),
        })
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        let stop = HANDLE(self.stop as *mut _);
        // SAFETY: Wakes the watcher thread, which is joined before closing.
        unsafe {
            let _ = SetEvent(stop);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // SAFETY: No thread uses the handle any more.
        unsafe {
            let _ = CloseHandle(stop);
        }
    }
}

fn watch_loop(folder: &std::path::Path, stop_raw: isize, window: isize, message: u32) {
    let wide = HSTRING::from(folder.as_os_str());
    // SAFETY: Directory change notification on a folder that exists.
    let Ok(change) = (unsafe {
        FindFirstChangeNotificationW(
            &wide,
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
        )
    }) else {
        return;
    };
    let stop = HANDLE(stop_raw as *mut _);
    let handles = [stop, change];
    loop {
        // SAFETY: Both handles are live; 0 ms CPU while nothing changes.
        if unsafe { WaitForMultipleObjects(&handles, false, INFINITE) } == WAIT_OBJECT_0 {
            break;
        }
        // SAFETY: Our live stop event.
        if unsafe { WaitForSingleObject(stop, DEBOUNCE_MS) } == WAIT_OBJECT_0 {
            break;
        }
        // SAFETY: Re-arms the notification before the receiver reads the file.
        let rearmed = unsafe { FindNextChangeNotification(change) }.is_ok();
        // SAFETY: Posting to the owner's window; a dead window drops the message.
        unsafe {
            let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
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

    fn focus(running: bool, remaining: u32, saved_ms: u64) -> TimerSnapshot {
        TimerSnapshot {
            focus: true,
            running,
            remaining_secs: remaining,
            total_secs: 1500,
            saved_at_ms: saved_ms,
        }
    }

    #[test]
    fn a_snapshot_survives_a_round_trip_through_text() {
        let snap = TimerSnapshot {
            focus: false,
            running: true,
            remaining_secs: 61,
            total_secs: 300,
            saved_at_ms: 1_700_000_000_123,
        };
        assert_eq!(parse(&render(&snap)), Some(snap));
    }

    #[test]
    fn garbage_missing_fields_and_zero_totals_are_rejected() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("hola"), None);
        assert_eq!(parse("focus=1\nrunning=1\n"), None);
        let zero_total = "focus=1\nrunning=0\nremaining=5\ntotal=0\nsaved=1\n";
        assert_eq!(parse(zero_total), None);
        let more_left_than_total = "focus=1\nrunning=0\nremaining=9\ntotal=5\nsaved=1\n";
        assert_eq!(parse(more_left_than_total), None);
    }

    #[test]
    fn a_running_timer_counts_down_from_its_saved_time_and_a_paused_one_does_not() {
        let running = focus(true, 100, 10_000);
        assert_eq!(running.remaining_at(10_000), 100);
        assert_eq!(running.remaining_at(12_999), 98);
        assert_eq!(running.remaining_at(500_000), 0);
        // A clock that went backwards never adds time.
        assert_eq!(running.remaining_at(5_000), 100);
        let paused = focus(false, 100, 10_000);
        assert_eq!(paused.remaining_at(900_000), 100);
    }

    #[test]
    fn progress_is_the_elapsed_share_and_labels_read_like_a_clock() {
        let snap = focus(false, 375, 0);
        assert!((snap.progress_at(0) - 0.75).abs() < 1e-6);
        assert_eq!(clock_label(375), "6:15");
        assert_eq!(clock_label(5), "0:05");
        assert_eq!(clock_label(3_725), "1:02:05");
        assert_eq!(clock_label(0), "0:00");
    }

    #[test]
    fn an_idle_timer_is_not_shown_but_a_started_one_is() {
        assert!(!focus(false, 1500, 0).is_shown());
        assert!(focus(false, 1499, 0).is_shown());
        assert!(focus(true, 1500, 0).is_shown());
    }
}
