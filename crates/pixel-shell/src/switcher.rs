//! The list of windows the own Alt+Tab shows, and where it shows them.

use std::sync::{Mutex, PoisonError};

use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            GA_ROOTOWNER, GCLP_HICON, GetAncestor, GetClassLongPtrW, GetCursorPos, HICON, ICON_BIG,
            ICON_SMALL2, IsIconic, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETICON,
        },
    },
};

use crate::{icons::IconImage, tracker};

/// One card of the switcher.
#[derive(Clone, Debug)]
pub struct SwitchWindow {
    pub hwnd: isize,
    pub title: String,
    pub minimized: bool,
    pub icon: Option<IconImage>,
}

/// The monitor the switcher appears on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchMonitor {
    pub rect: RECT,
    /// 1.0 at 96 dpi.
    pub dpi: f32,
}

/// Windows that were in front, the last one first.
static RECENT: Mutex<Vec<isize>> = Mutex::new(Vec::new());
const RECENT_MAX: usize = 64;

/// Remembers that `hwnd` has come to the front. Windows sends a minimized window
/// to the bottom of the pile, and a game minimizes itself when it is left: by
/// the pile alone, going back to it would take a trip through the whole list.
pub fn note_front(hwnd: isize) {
    let hwnd = card_of(hwnd);
    if hwnd != 0 {
        let mut recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
        to_front(&mut recent, hwnd);
    }
}

/// The window whose card stands for `hwnd`: a dialog has none, its app's does.
#[must_use]
pub fn card_of(hwnd: isize) -> isize {
    if hwnd == 0 || tracker::is_listed_app_window(hwnd) {
        return hwnd;
    }
    // SAFETY: Read-only query on a window handle.
    let owner = unsafe { GetAncestor(HWND(hwnd as *mut _), GA_ROOTOWNER) };
    if owner.is_invalid() {
        hwnd
    } else {
        owner.0 as isize
    }
}

fn to_front(recent: &mut Vec<isize>, hwnd: isize) {
    recent.retain(|&other| other != hwnd);
    recent.insert(0, hwnd);
    recent.truncate(RECENT_MAX);
}

/// The most recently used first; the ones never seen in front keep their order, last.
fn by_use(recent: &[isize], hwnd: isize) -> usize {
    recent
        .iter()
        .position(|&seen| seen == hwnd)
        .unwrap_or(usize::MAX)
}

/// Windows in the order of Alt+Tab (the last used first), like the bar lists
/// them: real app windows only, minimized ones included.
#[must_use]
pub fn list() -> Vec<SwitchWindow> {
    note_front(tracker::foreground_window());
    let mut windows = tracker::switcher_windows();
    {
        let recent = RECENT.lock().unwrap_or_else(PoisonError::into_inner);
        windows.sort_by_key(|hwnd| by_use(&recent, hwnd.0 as isize));
    }
    windows
        .into_iter()
        .map(|hwnd| {
            let raw = hwnd.0 as isize;
            SwitchWindow {
                hwnd: raw,
                title: tracker::title(raw),
                // SAFETY: Read-only query on a window handle.
                minimized: unsafe { IsIconic(hwnd) }.as_bool(),
                icon: window_icon(hwnd),
            }
        })
        .collect()
}

fn window_icon(hwnd: HWND) -> Option<IconImage> {
    let ask = |kind: usize| {
        let mut result = 0usize;
        // SAFETY: A timed, abortable request: a hung window cannot block us.
        let sent = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(kind),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                40,
                Some(&mut result),
            )
        };
        (sent.0 != 0 && result != 0).then_some(HICON(result as *mut _))
    };
    let handle = ask(ICON_BIG as usize)
        .or_else(|| ask(ICON_SMALL2 as usize))
        // SAFETY: Reads the class icon of a window.
        .or_else(|| {
            let raw = unsafe { GetClassLongPtrW(hwnd, GCLP_HICON) };
            (raw != 0).then_some(HICON(raw as *mut _))
        });
    handle
        .and_then(crate::icons::icon_image)
        .or_else(|| tracker::window_app_icon(hwnd, 32))
}

/// The monitor of the window in front, or the one under the cursor.
#[must_use]
pub fn monitor() -> Option<SwitchMonitor> {
    let front = tracker::foreground_window();
    // SAFETY: Read-only monitor queries.
    let handle = unsafe {
        if front != 0 {
            MonitorFromWindow(HWND(front as *mut _), MONITOR_DEFAULTTONEAREST)
        } else {
            let mut at = POINT::default();
            GetCursorPos(&mut at).ok()?;
            MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST)
        }
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a valid, sized output.
    if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    // SAFETY: Valid outputs; a failure leaves 96 dpi.
    let _ = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    Some(SwitchMonitor {
        rect: info.rcMonitor,
        dpi: dpi_x as f32 / 96.0,
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_game_minimized_on_leaving_is_still_the_next_one() {
        let (game, desk, old, never) = (1, 2, 3, 4);
        let mut recent = Vec::new();
        for hwnd in [old, game, desk] {
            to_front(&mut recent, hwnd);
        }
        // The pile has the game at the bottom.
        let mut pile = [desk, never, old, game];
        pile.sort_by_key(|&hwnd| by_use(&recent, hwnd));
        assert_eq!(pile, [desk, game, old, never]);
        to_front(&mut recent, game);
        assert_eq!(recent, [game, desk, old], "no repeats");
    }

    #[test]
    fn the_list_has_only_titled_windows_and_the_monitor_is_found() {
        for window in list() {
            assert!(!window.title.is_empty());
        }
        let monitor = monitor();
        if let Some(m) = monitor {
            assert!(m.rect.right > m.rect.left && m.dpi >= 1.0);
        }
    }
}
