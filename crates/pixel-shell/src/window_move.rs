//! Moves a window to another screen, scaling its normal rectangle into the
//! target monitor's work area and preserving its maximized state. Used when
//! clicking or starting an app from another screen's bar.

use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::{
        GetWindowPlacement, GetWindowRect, IsIconic, IsWindow, IsZoomed, SW_SHOWMAXIMIZED,
        SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPlacement, SetWindowPos, ShowWindow,
        WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    },
};

/// Where a window of `size` goes on `target` so it keeps its offset inside the
/// screen it left, never leaving `target`. Pure, so it is tested without windows.
#[must_use]
pub fn place_on(window: RECT, from_screen: RECT, target: RECT) -> (i32, i32) {
    let (w, h) = (window.right - window.left, window.bottom - window.top);
    let (dx, dy) = (window.left - from_screen.left, window.top - from_screen.top);
    let max_x = (target.right - w).max(target.left);
    let max_y = (target.bottom - h).max(target.top);
    (
        (target.left + dx).clamp(target.left, max_x),
        (target.top + dy).clamp(target.top, max_y),
    )
}

/// Scales `window` proportionally from `from_work` into `target_work`, keeping
/// it fully inside `target_work` across monitors with different resolutions or
/// DPI scales (e.g. 2560×1440 @125% ↔ 3840×2160 4K).
#[must_use]
pub fn place_rect_on(window: RECT, from_work: RECT, target_work: RECT) -> RECT {
    let from_w = i64::from((from_work.right - from_work.left).max(1));
    let from_h = i64::from((from_work.bottom - from_work.top).max(1));
    let target_w = i64::from((target_work.right - target_work.left).max(1));
    let target_h = i64::from((target_work.bottom - target_work.top).max(1));

    let win_w = i64::from((window.right - window.left).max(1));
    let win_h = i64::from((window.bottom - window.top).max(1));
    let dx = i64::from(window.left - from_work.left);
    let dy = i64::from(window.top - from_work.top);

    let new_w = ((win_w * target_w + from_w / 2) / from_w).clamp(1, target_w) as i32;
    let new_h = ((win_h * target_h + from_h / 2) / from_h).clamp(1, target_h) as i32;
    let scaled_dx = ((dx * target_w) / from_w) as i32;
    let scaled_dy = ((dy * target_h) / from_h) as i32;

    let max_left = (target_work.right - new_w).max(target_work.left);
    let max_top = (target_work.bottom - new_h).max(target_work.top);
    let left = (target_work.left + scaled_dx).clamp(target_work.left, max_left);
    let top = (target_work.top + scaled_dy).clamp(target_work.top, max_top);
    RECT {
        left,
        top,
        right: left + new_w,
        bottom: top + new_h,
    }
}

/// Returns the monitor bounds (`rcMonitor`) that own `hwnd`, even when `hwnd`
/// is minimized (`IsIconic`). `None` if `hwnd` is invalid.
#[must_use]
pub fn window_monitor_rect(hwnd: isize) -> Option<RECT> {
    let window = HWND(hwnd as *mut _);
    // SAFETY: Read-only Win32 monitor lookup on a window handle.
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            return None;
        }
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info)
            .as_bool()
            .then_some(info.rcMonitor)
    }
}

/// Moves `hwnd` onto `target` unless it is already there or minimized.
/// Preserves maximized state and scales the normal rect to the target screen.
pub fn move_to_screen(hwnd: isize, target: RECT) -> bool {
    move_to_screen_work(hwnd, target, target, false)
}

/// Moves `hwnd` onto `target_screen` (scaling its normal rect into
/// `target_work`). When `restore_if_minimized` is `true`, minimized windows are
/// restored onto `target_screen` (re-maximizing if `WPF_RESTORETOMAXIMIZED` or
/// `IsZoomed` was set). Returns whether the window was moved.
pub fn move_to_screen_work(
    hwnd: isize,
    target_screen: RECT,
    target_work: RECT,
    restore_if_minimized: bool,
) -> bool {
    let hwnd = HWND(hwnd as *mut _);
    // SAFETY: Standard Win32 placement/move calls on a handle that may be
    // stale; each call fails harmlessly if the window closed meanwhile.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let iconic = IsIconic(hwnd).as_bool();
        if iconic && !restore_if_minimized {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        if info.rcMonitor == target_screen {
            return false;
        }

        let zoomed = IsZoomed(hwnd).as_bool();
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let have_wp = GetWindowPlacement(hwnd, &mut wp).is_ok();
        let was_maximized =
            zoomed || (iconic && have_wp && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);

        let src_rect = if !iconic && !zoomed {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                r
            } else if have_wp {
                wp.rcNormalPosition
            } else {
                return false;
            }
        } else if have_wp {
            wp.rcNormalPosition
        } else {
            return false;
        };

        let target_rect = place_rect_on(src_rect, info.rcWork, target_work);
        if was_maximized || iconic {
            wp.rcNormalPosition = target_rect;
            wp.showCmd = SW_SHOWNORMAL.0 as u32;
            let moved = SetWindowPlacement(hwnd, &wp).is_ok();
            if moved && was_maximized {
                let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            }
            moved
        } else {
            SetWindowPos(
                hwnd,
                None,
                target_rect.left,
                target_rect.top,
                target_rect.right - target_rect.left,
                target_rect.bottom - target_rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn a_window_keeps_its_offset_on_the_new_screen() {
        let main = rect(0, 0, 1920, 1080);
        let second = rect(1920, 0, 3840, 1080);
        assert_eq!(place_on(rect(100, 50, 700, 450), main, second), (2020, 50));
    }

    #[test]
    fn a_window_that_would_stick_out_is_pulled_back_inside() {
        let big = rect(0, 0, 3840, 2160);
        let small = rect(3840, 0, 5120, 720);
        let (x, y) = place_on(rect(3000, 1500, 3900, 2100), big, small);
        assert!(x >= small.left && x + 900 <= small.right, "{x}");
        assert!(y >= small.top, "{y}");
    }

    #[test]
    fn place_rect_scales_between_primary_1440p_and_negative_secondary_4k() {
        let primary = rect(0, 0, 2560, 1440);
        let secondary_4k = rect(-3840, -405, 0, 1755);
        // 1600x1000 at (200, 100) on 2560x1440 scales 1.5x to 2400x1500 on 3840x2160
        let moved = place_rect_on(rect(200, 100, 1800, 1100), primary, secondary_4k);
        assert_eq!(moved, rect(-3540, -255, -1140, 1245));
        assert!(moved.left >= secondary_4k.left && moved.right <= secondary_4k.right);
        assert!(moved.top >= secondary_4k.top && moved.bottom <= secondary_4k.bottom);

        // Moving back from 4K to 1440p scales back down and stays inside primary.
        let back = place_rect_on(moved, secondary_4k, primary);
        assert_eq!(back, rect(200, 100, 1800, 1100));
    }
}
