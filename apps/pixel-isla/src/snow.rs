//! The snow of the Christmas theme over the desktop: one window for every screen,
//! under all the others, that lets the mouse through. The compositor moves the
//! flakes by itself, so it costs this process nothing.

use std::sync::Once;

use anyhow::Result;
use pixel_core::island::snow;
use pixel_shell::{system::Monitor, tracker::screen_is_covered_by_fullscreen};
use windows::{
    Foundation::TimeSpan,
    UI::Composition::{
        AnimationIterationBehavior, CompositionSurfaceBrush, ContainerVisual,
        Desktop::DesktopWindowTarget,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_BOTTOM, IsWindowVisible,
            RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer,
            SetWindowPos, ShowWindow, WINDOWPOS, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSW,
            WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{Interface, PCWSTR, h, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::gfx::Gfx;

const CLASS: PCWSTR = w!("PixelIsla.Snow");
/// Height of the settled snow.
const DRIFT_HEIGHT: f32 = 8.0;
/// Sizes a flake is painted at, in pixels: every flake uses the nearest above.
const FLAKE_SIZES: [u32; 5] = [4, 6, 9, 13, 20];
/// How often a window looks whether a game or a video covers it.
const COVER_CHECK_MS: u32 = 2000;

/// The snow of every screen, while the theme has it.
#[derive(Default)]
pub struct Snow {
    windows: Vec<SnowWindow>,
    still: bool,
}

impl Snow {
    /// Leaves one window for each of `screens`; with none the snow is gone. A `still`
    /// snow only shows what already settled.
    pub fn apply(&mut self, gfx: &Gfx, screens: &[Monitor], still: bool) {
        if self.still != still {
            self.windows.clear();
            self.still = still;
        }
        self.windows.retain(|window| {
            screens
                .iter()
                .any(|m| m.screen == window.screen && m.scale == window.scale)
        });
        for monitor in screens {
            if self.windows.iter().any(|w| w.screen == monitor.screen) {
                continue;
            }
            match SnowWindow::new(gfx, monitor, still) {
                Ok(window) => self.windows.push(window),
                Err(error) => pixel_shell::log::line(&format!("nieve: no arrancó: {error:#}")),
            }
        }
    }
}

struct SnowWindow {
    hwnd: HWND,
    screen: RECT,
    scale: f32,
    _target: DesktopWindowTarget,
}

impl Drop for SnowWindow {
    fn drop(&mut self) {
        // SAFETY: Our own window, on its own thread.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

impl SnowWindow {
    fn new(gfx: &Gfx, monitor: &Monitor, still: bool) -> Result<Self> {
        register_class();
        let screen = monitor.screen;
        let (width, height) = (screen.right - screen.left, screen.bottom - screen.top);
        // SAFETY: A popup of this UI thread without an owner, so it can stay under the
        // other windows. Layered and transparent: the mouse goes through.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                CLASS,
                w!("Pixel Isla Nieve"),
                WS_POPUP,
                screen.left,
                screen.top,
                width,
                height,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?
        };
        // SAFETY: A live window created on the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()
                .and_then(|interop| interop.CreateDesktopWindowTarget(hwnd, false))
        };
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                // SAFETY: The window made above, that nobody else has.
                let _ = unsafe { DestroyWindow(hwnd) };
                return Err(error.into());
            }
        };
        let window = Self {
            hwnd,
            screen,
            scale: monitor.scale,
            _target: target,
        };
        let root = build(gfx, (width as f32, height as f32), monitor.scale, still)?;
        window._target.SetRoot(&root)?;
        // SAFETY: Our own window, placed without taking the focus.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_BOTTOM),
                screen.left,
                screen.top,
                width,
                height,
                SWP_NOACTIVATE,
            )?;
            SetTimer(Some(hwnd), 1, COVER_CHECK_MS, None);
        }
        sync_cover(hwnd, screen);
        Ok(window)
    }
}

/// The falling flakes and the settled line of a screen of `size` pixels.
fn build(gfx: &Gfx, size: (f32, f32), scale: f32, still: bool) -> Result<ContainerVisual> {
    let c = &gfx.compositor;
    let (width, height) = size;
    let seed = width as u32 ^ (height as u32) << 8;
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(width, height))?;
    if !still {
        let flakes = falling(gfx, size, scale, seed)?;
        root.Children()?.InsertAtTop(&flakes)?;
    }
    let deep = ((DRIFT_HEIGHT + 2.0) * scale).ceil();
    let drift = c.CreateSpriteVisual()?;
    drift.SetSize(Vector2::new(width, deep))?;
    drift.SetOffset(Vector3::new(0.0, height - deep, 0.0))?;
    drift.SetBrush(&gfx.canvas(width as u32, deep as u32, |canvas| {
        canvas.settled_snow(width, deep, DRIFT_HEIGHT * scale, scale, seed)
    })?)?;
    root.Children()?.InsertAtTop(&drift)?;
    Ok(root)
}

/// Snow that falls for ever over an area of `size` pixels.
pub(crate) fn falling(
    gfx: &Gfx,
    (width, height): (f32, f32),
    scale: f32,
    seed: u32,
) -> Result<ContainerVisual> {
    let c = &gfx.compositor;
    let brushes: Vec<(u32, CompositionSurfaceBrush)> = FLAKE_SIZES
        .iter()
        .map(|&size| Ok((size, gfx.flake(size)?)))
        .collect::<Result<_>>()?;
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(width, height))?;
    let linear = c.CreateLinearEasingFunction()?;
    let soft =
        c.CreateCubicBezierEasingFunction(Vector2::new(0.45, 0.0), Vector2::new(0.55, 1.0))?;
    for group in snow::fall(width / scale, height / scale, seed) {
        let falling = c.CreateContainerVisual()?;
        for flake in &group.flakes {
            let size = (flake.diameter * scale).max(2.0);
            let brush = brushes
                .iter()
                .find(|(drawn, _)| *drawn as f32 >= size)
                .or(brushes.last())
                .map(|(_, brush)| brush);
            // Repeated one height above: when the fall starts again nothing jumps.
            for above in [0.0, height] {
                let sprite = c.CreateSpriteVisual()?;
                sprite.SetSize(Vector2::new(size, size))?;
                sprite.SetOffset(Vector3::new(flake.x * scale, flake.y * scale - above, 0.0))?;
                sprite.SetOpacity(flake.opacity)?;
                if let Some(brush) = brush {
                    sprite.SetBrush(brush)?;
                }
                falling.Children()?.InsertAtTop(&sprite)?;
            }
        }
        let fall = c.CreateScalarKeyFrameAnimation()?;
        fall.SetDuration(ticks(group.fall_ms))?;
        fall.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        fall.InsertKeyFrameWithEasingFunction(0.0, 0.0, &linear)?;
        fall.InsertKeyFrameWithEasingFunction(1.0, height, &linear)?;
        falling.StartAnimation(h!("Offset.Y"), &fall)?;
        let sway = c.CreateScalarKeyFrameAnimation()?;
        sway.SetDuration(ticks(group.sway_ms))?;
        sway.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        let side = group.sway * scale;
        for (at, x) in [(0.0, -side), (0.5, side), (1.0, -side)] {
            sway.InsertKeyFrameWithEasingFunction(at, x, &soft)?;
        }
        falling.StartAnimation(h!("Offset.X"), &sway)?;
        root.Children()?.InsertAtTop(&falling)?;
    }
    Ok(root)
}

fn ticks(ms: f32) -> TimeSpan {
    TimeSpan {
        Duration: (ms * 10_000.0) as i64,
    }
}

/// Under a game or a video in full screen there is no snow to move.
fn sync_cover(hwnd: HWND, screen: RECT) {
    let covered = screen_is_covered_by_fullscreen(screen);
    // SAFETY: Our own window.
    unsafe {
        if IsWindowVisible(hwnd).as_bool() == covered {
            let _ = ShowWindow(hwnd, if covered { SW_HIDE } else { SW_SHOWNOACTIVATE });
        }
    }
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Constant class name and a procedure that lives as long as the program.
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassW(&class);
        }
    });
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            // SAFETY: Windows passes a WINDOWPOS that lives through the message.
            let pos = unsafe { &mut *(l.0 as *mut WINDOWPOS) };
            // Whatever brings it to the front leaves it at the bottom.
            pos.hwndInsertAfter = HWND_BOTTOM;
            pos.flags &= !SWP_NOZORDER;
            LRESULT(0)
        }
        WM_TIMER => {
            let mut screen = RECT::default();
            // SAFETY: Read-only query of our own window.
            if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut screen) }
                .is_ok()
            {
                sync_cover(hwnd, screen);
            }
            LRESULT(0)
        }
        // SAFETY: Default handling of our own window.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}
