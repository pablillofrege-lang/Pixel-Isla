//! Reveals a bar hidden over maximized windows when the pointer touches the
//! edge of its screen the bar sticks to (bottom, left or right), without polling.
//!
//! Method: while a screen's bar is hidden, one tiny (2 px thick, full length)
//! topmost window lies on that screen's edge. It is a layered window at
//! alpha 1/255 (invisible, but it still receives mouse input), never activates
//! and has no timer, thread or global hook: Windows delivers `WM_MOUSEMOVE` to
//! it only when the pointer actually moves over it, so idle CPU is exactly 0.
//! The strips exist only for screens whose bar is hidden and not yet revealed.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
            HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, LoadCursorW, MA_NOACTIVATE, PostMessageW,
            RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
            SWP_NOSIZE, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowLongPtrW,
            SetWindowPos, ShowWindow, WM_APP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WNDCLASSW,
            WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
    core::{PCWSTR, w},
};

use pixel_config::BarPosition;

use super::diag;

/// Posted to the coordinator when the pointer touches a trigger strip
/// (`wparam` = handle of the strip). Immediate reveal: 0 ms dwell.
pub const CHANGED: u32 = WM_APP + 26;
/// Height of the strip in physical pixels.
pub const EDGE_DEPTH_PX: i32 = 2;

const TRIGGER_CLASS: PCWSTR = w!("PixelIsla.BarEdge");

/// Set while a `CHANGED` is queued, so a stream of mouse moves over the strip
/// posts a single message until the coordinator has handled it.
static POSTED: AtomicBool = AtomicBool::new(false);

/// Rectangle of the trigger strip for `screen`: its whole bottom, left or right edge.
#[must_use]
pub fn trigger_rect(screen: RECT, position: BarPosition) -> RECT {
    match position {
        BarPosition::Bottom => RECT {
            top: screen.bottom - EDGE_DEPTH_PX,
            ..screen
        },
        BarPosition::Left => RECT {
            right: screen.left + EDGE_DEPTH_PX,
            ..screen
        },
        BarPosition::Right => RECT {
            left: screen.right - EDGE_DEPTH_PX,
            ..screen
        },
    }
}

/// Whether the screen point `(x, y)` touches the edge strip of `screen` for a bar at `position`.
#[must_use]
pub fn touches_edge(screen: RECT, position: BarPosition, x: i32, y: i32) -> bool {
    let strip = trigger_rect(screen, position);
    x >= strip.left && x < strip.right && y >= strip.top && y < strip.bottom.max(strip.top + 1)
}

struct Trigger {
    screen: RECT,
    position: BarPosition,
    hwnd: HWND,
}

/// The trigger strips currently alive (one per screen with a hidden bar).
pub struct EdgeTriggers {
    host: HWND,
    triggers: Vec<Trigger>,
}

impl EdgeTriggers {
    #[must_use]
    pub fn new(host: HWND) -> Self {
        Self {
            host,
            triggers: Vec::new(),
        }
    }

    /// Makes the set of strips match `wanted` (screens whose hidden bar can be
    /// revealed from the edge): creates the missing ones, destroys the rest.
    pub fn sync(&mut self, wanted: &[(RECT, BarPosition)]) {
        self.triggers.retain(|trigger| {
            let keep = wanted.contains(&(trigger.screen, trigger.position));
            if !keep {
                // SAFETY: Destroys a strip window created by this struct.
                unsafe {
                    let _ = DestroyWindow(trigger.hwnd);
                }
            }
            keep
        });
        // A topmost window activated later (game, player, Task Manager) can
        // cover a strip; re-raise the survivors on every (event-driven) sync.
        for trigger in &self.triggers {
            // SAFETY: Z-order only, on a strip window created by this struct.
            unsafe {
                let _ = SetWindowPos(
                    trigger.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                );
            }
        }
        for &(screen, position) in wanted {
            if self
                .triggers
                .iter()
                .any(|t| t.screen == screen && t.position == position)
            {
                continue;
            }
            match create_strip(self.host, screen, position) {
                Ok(hwnd) => self.triggers.push(Trigger {
                    screen,
                    position,
                    hwnd,
                }),
                Err(error) => pixel_shell::log::line(&format!("borde de pantalla: {error}")),
            }
        }
    }

    /// Screen of the strip with window handle `hwnd`.
    #[must_use]
    pub fn screen_of(&self, hwnd: isize) -> Option<RECT> {
        self.triggers
            .iter()
            .find(|t| t.hwnd.0 as isize == hwnd)
            .map(|t| t.screen)
    }
}

impl Drop for EdgeTriggers {
    fn drop(&mut self) {
        self.sync(&[]);
    }
}

/// The coordinator handled a `CHANGED`: further mouse moves may post again.
pub fn acknowledge() {
    POSTED.store(false, Ordering::Release);
}

fn create_strip(host: HWND, screen: RECT, position: BarPosition) -> windows::core::Result<HWND> {
    register_class();
    let rect = trigger_rect(screen, position);
    // SAFETY: Creates our own tiny topmost layered window on the UI thread.
    unsafe {
        let module = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            TRIGGER_CLASS,
            w!("Pixel Isla Edge"),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, host.0 as isize);
        // Alpha 1/255: invisible, but (unlike alpha 0 / click-through) it
        // receives mouse input.
        if let Err(error) = SetLayeredWindowAttributes(hwnd, Default::default(), 1, LWA_ALPHA) {
            let _ = DestroyWindow(hwnd);
            return Err(error);
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(hwnd)
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with a valid wndproc.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(strip_wndproc),
                hInstance: module.into(),
                lpszClassName: TRIGGER_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn strip_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            diag::edge_event();
            // SAFETY: Reads the coordinator handle stored at creation.
            let host = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            if host != 0 && !POSTED.swap(true, Ordering::AcqRel) {
                // SAFETY: Scalar notification to the coordinator window.
                let posted = unsafe {
                    PostMessageW(
                        Some(HWND(host as *mut _)),
                        CHANGED,
                        WPARAM(hwnd.0 as usize),
                        LPARAM(0),
                    )
                };
                if posted.is_err() {
                    // Nothing queued: let the next mouse move try again.
                    POSTED.store(false, Ordering::Release);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1080,
    };

    #[test]
    fn strip_is_two_pixels_on_the_bottom_edge_of_the_screen() {
        let strip = trigger_rect(SCREEN, BarPosition::Bottom);
        assert_eq!(strip.left, SCREEN.left);
        assert_eq!(strip.right, SCREEN.right);
        assert_eq!(strip.bottom, SCREEN.bottom);
        assert_eq!(strip.bottom - strip.top, EDGE_DEPTH_PX);
        assert_eq!(EDGE_DEPTH_PX, 2);
    }

    #[test]
    fn the_pointer_touches_the_edge_the_bar_sticks_to() {
        // Bottom: the last two pixel rows, over the whole width.
        assert!(touches_edge(SCREEN, BarPosition::Bottom, -500, 1079));
        assert!(!touches_edge(SCREEN, BarPosition::Bottom, -500, 1070));
        // Left and right: the outer two columns, over the whole height.
        assert!(touches_edge(SCREEN, BarPosition::Left, -1919, 400));
        assert!(!touches_edge(SCREEN, BarPosition::Left, -1000, 400));
        assert!(touches_edge(SCREEN, BarPosition::Right, -1, 400));
        assert!(!touches_edge(SCREEN, BarPosition::Right, -1, 1100));
        assert!(!touches_edge(SCREEN, BarPosition::Bottom, -2000, 1079));
    }

    #[test]
    fn strip_of_a_side_bar_lies_on_that_edge_over_the_screen_height() {
        let left = trigger_rect(SCREEN, BarPosition::Left);
        assert_eq!((left.left, left.top, left.bottom), (SCREEN.left, 0, 1080));
        assert_eq!(left.right - left.left, EDGE_DEPTH_PX);
        let right = trigger_rect(SCREEN, BarPosition::Right);
        assert_eq!(
            (right.right, right.top, right.bottom),
            (SCREEN.right, 0, 1080)
        );
        assert_eq!(right.right - right.left, EDGE_DEPTH_PX);
    }
}
