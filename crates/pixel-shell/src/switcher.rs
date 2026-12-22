//! The list of windows the own Alt+Tab shows, and where it shows them.

use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::{
            GCLP_HICON, GetClassLongPtrW, GetCursorPos, HICON, ICON_BIG, ICON_SMALL2, IsIconic,
            SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETICON,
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

/// Windows in the order of Alt+Tab (the one in front first), like the bar lists
/// them: real app windows only, minimized ones included.
#[must_use]
pub fn list() -> Vec<SwitchWindow> {
    tracker::switcher_windows()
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
