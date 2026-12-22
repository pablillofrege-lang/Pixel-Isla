//! File drag-over / drop support for bottom bar app icons:
//! - Dragging a file over an app icon for `DRAG_ACTIVATE_DELAY_MS` (~450 ms)
//!   brings that app's window to the foreground so the user can drop into it.
//! - Dropping a file directly onto an app icon opens the file with that app
//!   (or brings the app forward if it cannot take file arguments).

use std::time::{Duration, Instant};

use windows::Win32::{
    Foundation::HWND,
    UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP},
};

/// Hover duration while dragging a file over an app icon before bringing the app forward.
#[allow(dead_code)]
pub const DRAG_ACTIVATE_DELAY: Duration = Duration::from_millis(450);

/// Pure tracker for file-drag hover activation on bar app icons.
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct FileHoverTracker {
    target_app: Option<String>,
    entered_at: Option<Instant>,
    activated: bool,
}

#[allow(dead_code)]
impl FileHoverTracker {
    /// Updates the hovered app during a file drag. Returns `Some(app_id)` once
    /// the pointer has stayed on the same app for `DRAG_ACTIVATE_DELAY`.
    pub fn update(&mut self, app_id: Option<&str>, now: Instant) -> Option<String> {
        let Some(id) = app_id else {
            self.reset();
            return None;
        };
        if self.target_app.as_deref() != Some(id) {
            self.target_app = Some(id.to_owned());
            self.entered_at = Some(now);
            self.activated = false;
            return None;
        }
        if !self.activated
            && self
                .entered_at
                .is_some_and(|t| now.duration_since(t) >= DRAG_ACTIVATE_DELAY)
        {
            self.activated = true;
            return Some(id.to_owned());
        }
        None
    }

    pub fn reset(&mut self) {
        self.target_app = None;
        self.entered_at = None;
        self.activated = false;
    }
}

/// Classification of a bar app icon as a file-drop target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTargetKind<'a> {
    /// Classic Win32 executable path.
    Classic(&'a str),
    /// Microsoft Store / UWP / packaged app with its AppUserModelID.
    Store(&'a str),
    /// Unrecognized or empty app id; cannot receive files.
    Unsupported,
}

/// Classifies `app_id` for file drop handling without touching the OS.
#[must_use]
pub fn classify_drop_target(app_id: &str) -> DropTargetKind<'_> {
    if super::menu::is_classic_app(app_id) {
        DropTargetKind::Classic(app_id)
    } else if let Some(aumid) = pixel_shell::launcher::store_app_aumid(app_id) {
        DropTargetKind::Store(aumid)
    } else {
        DropTargetKind::Unsupported
    }
}

/// Routes a file drop onto `app_id`:
/// - Store apps use `open_store(aumid, files)` and call `on_reject()` on failure
///   without ever falling back to another app.
/// - Classic apps use `open_classic(app_id, files)`.
/// - Unsupported targets immediately call `on_reject()`.
pub fn dispatch_drop_target(
    app_id: &str,
    files: &[String],
    mut open_store: impl FnMut(&str, &[String]) -> Result<(), ()>,
    mut open_classic: impl FnMut(&str, &[String]),
    mut on_reject: impl FnMut(),
) {
    if files.is_empty() {
        return;
    }
    match classify_drop_target(app_id) {
        DropTargetKind::Classic(exe) => open_classic(exe, files),
        DropTargetKind::Store(aumid) => {
            if open_store(aumid, files).is_err() {
                on_reject();
            }
        }
        DropTargetKind::Unsupported => on_reject(),
    }
}

/// Enables `WM_DROPFILES` on a bar surface window.
pub fn enable_drop_files(hwnd: HWND) {
    // SAFETY: Registers our own window to accept Explorer file drops.
    unsafe {
        DragAcceptFiles(hwnd, true);
    }
}

/// Extracts the drop client point `(x_px, y_px)` and dropped file paths from a
/// `WM_DROPFILES` `HDROP` handle, freeing the handle afterwards.
pub fn take_dropped_files(hdrop: HDROP) -> ((i32, i32), Vec<String>) {
    let mut pt = windows::Win32::Foundation::POINT::default();
    let mut files = Vec::new();
    // SAFETY: Standard Win32 Shell `DragQuery*` + `DragFinish` on a live `HDROP`.
    unsafe {
        let _ = DragQueryPoint(hdrop, &mut pt);
        let count = DragQueryFileW(hdrop, u32::MAX, None);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
            if copied > 0 {
                files.push(String::from_utf16_lossy(&buf[..copied as usize]));
            }
        }
        DragFinish(hdrop);
    }
    ((pt.x, pt.y), files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_hover_activates_after_delay_once_and_resets_on_app_change() {
        let mut tracker = FileHoverTracker::default();
        let t0 = Instant::now();
        assert_eq!(tracker.update(Some("chrome.exe"), t0), None);
        assert_eq!(
            tracker.update(Some("chrome.exe"), t0 + Duration::from_millis(300)),
            None
        );
        assert_eq!(
            tracker.update(Some("chrome.exe"), t0 + Duration::from_millis(460)),
            Some("chrome.exe".to_owned())
        );
        // Does not fire repeatedly for the same app.
        assert_eq!(
            tracker.update(Some("chrome.exe"), t0 + Duration::from_millis(900)),
            None
        );
        // Switching to another app restarts the timer.
        let t1 = t0 + Duration::from_millis(1000);
        assert_eq!(tracker.update(Some("notepad.exe"), t1), None);
        assert_eq!(
            tracker.update(Some("notepad.exe"), t1 + Duration::from_millis(500)),
            Some("notepad.exe".to_owned())
        );
    }

    #[test]
    fn classify_and_dispatch_drop_opens_store_apps_and_rejects_unsupported_without_fallback() {
        assert_eq!(
            classify_drop_target(r"C:\Windows\notepad.exe"),
            DropTargetKind::Classic(r"C:\Windows\notepad.exe")
        );
        assert_eq!(
            classify_drop_target(r"shell:AppsFolder\Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
            DropTargetKind::Store("Microsoft.Windows.Photos_8wekyb3d8bbwe!App")
        );
        assert_eq!(classify_drop_target(""), DropTargetKind::Unsupported);

        // Store app accepts files -> opens via Store API, never classic, never rejects.
        let mut store_calls = Vec::new();
        let mut classic_calls = 0usize;
        let mut rejections = 0usize;
        dispatch_drop_target(
            r"shell:AppsFolder\Microsoft.Windows.Photos_8wekyb3d8bbwe!App",
            &[r"C:\pic.png".to_owned()],
            |aumid, files| {
                store_calls.push((aumid.to_owned(), files.len()));
                Ok(())
            },
            |_, _| classic_calls += 1,
            || rejections += 1,
        );
        assert_eq!(
            store_calls,
            vec![("Microsoft.Windows.Photos_8wekyb3d8bbwe!App".to_owned(), 1)]
        );
        assert_eq!(classic_calls, 0);
        assert_eq!(rejections, 0);

        // Store app rejects files -> triggers visual rejection, never falls back to classic/other app.
        let mut classic_calls = 0usize;
        let mut rejections = 0usize;
        dispatch_drop_target(
            r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            &[r"C:\notes.txt".to_owned()],
            |_, _| Err(()),
            |_, _| classic_calls += 1,
            || rejections += 1,
        );
        assert_eq!(classic_calls, 0);
        assert_eq!(rejections, 1);
    }
}
