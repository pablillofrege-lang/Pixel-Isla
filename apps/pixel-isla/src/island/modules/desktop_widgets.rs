//! Widgets fixed to the desktop, under the windows («widgets en el
//! escritorio»). Each one is its own small window with glass that follows the
//! wallpaper (also the animated one: the blur is the compositor's, over whatever
//! is behind); they sit at the bottom of the stack, come back on top while the
//! desktop itself is in front («Mostrar escritorio») and are saved in the
//! settings. Nothing exists, no hook and no timer, until the first one is pinned.
//!
//! This file owns the windows. What a widget draws and when it is redrawn is
//! decided by `widgets.rs`, which keeps the data.

use std::sync::atomic::{AtomicIsize, Ordering};

use anyhow::Result;
use pixel_config::{DeskTint, DesktopWidget, IslandWidgets, WidgetKind};
use pixel_core::island::desktop::{self, Area};
use windows::{
    UI::{Color, Composition::Desktop::DesktopWindowTarget},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
                DestroyWindow, EVENT_SYSTEM_FOREGROUND, GWLP_USERDATA, GetClassNameW, GetCursorPos,
                GetWindowLongPtrW, GetWindowRect, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HWND_BOTTOM,
                HWND_NOTOPMOST, HWND_TOPMOST, MA_NOACTIVATE, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
                MF_STRING, PostMessageW, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW,
                SetWindowPos, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
                TrackPopupMenu, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_EXITSIZEMOVE,
                WM_MOUSEACTIVATE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONUP, WM_SIZING, WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::{
    gfx::{Canvas, Gfx},
    island::{
        face::painted,
        ids::{MSG_DESKTOP_MENU, MSG_DESKTOP_MOVED, MSG_DESKTOP_SHOWN, MSG_DESKTOP_WHEEL},
    },
};

const CLASS: PCWSTR = w!("PixelIslaDesktopWidget");
const GRIP: f32 = 18.0;
const RADIUS: f32 = 18.0;
/// The window that the island owns: where the windows post their events.
static OWNER: AtomicIsize = AtomicIsize::new(0);

/// What draws one widget: `(canvas, kind, (w, h) px, scale)`.
pub type PaintFn<'a> = dyn FnMut(&Canvas<'_>, WidgetKind, (f32, f32), f32) -> Result<()> + 'a;

/// What a window or the foreground hook tells the module.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// Moved or resized by hand: new place and size in screen pixels.
    Moved {
        kind: WidgetKind,
        rect: (i32, i32, i32, i32),
    },
    Wheel {
        kind: WidgetKind,
        notches: i32,
    },
    Menu {
        kind: WidgetKind,
    },
    /// The desktop itself came to the front (`true`) or left it.
    DesktopShown(bool),
}

/// A choice in a widget's right-click menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuChoice {
    Size(u32),
    Tint(DeskTint),
    ToggleLock,
    Remove,
}

/// Words of the menu.
pub struct MenuText {
    pub size: &'static str,
    pub sizes: [(&'static str, u32); 4],
    pub color: &'static str,
    pub tints: [(&'static str, DeskTint); 8],
    pub lock: &'static str,
    pub remove: &'static str,
}

struct DeskWindow {
    hwnd: HWND,
    target: DesktopWindowTarget,
    spec: DesktopWidget,
}

impl DeskWindow {
    fn new(gfx: &Gfx, spec: DesktopWidget) -> Result<Self> {
        register_class();
        // SAFETY: A popup owned by this UI thread; no owner window, so it can sink
        // to the bottom of the stack.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                CLASS,
                w!("Pixel Isla Widget"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )?
        };
        // SAFETY: A live window created on the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, false)?
        };
        Ok(Self { hwnd, target, spec })
    }

    fn dpi_scale(&self) -> f32 {
        // SAFETY: Read-only query.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    /// Size of the window in pixels at its own scale.
    fn pixels(&self) -> (i32, i32) {
        let (w, h) = desktop::size_at(self.spec.kind, self.spec.size_percent);
        let s = self.dpi_scale();
        ((w * s).round() as i32, (h * s).round() as i32)
    }

    fn rect(&self) -> RECT {
        let mut rect = RECT::default();
        // SAFETY: Read-only query of our window.
        let _ = unsafe { GetWindowRect(self.hwnd, &mut rect) };
        rect
    }

    /// Puts the window where `spec` says, with the size it needs.
    fn place(&self, primary_scale: f32, bottom: bool) {
        let (x, y) = (
            (self.spec.x as f32 * primary_scale).round() as i32,
            (self.spec.y as f32 * primary_scale).round() as i32,
        );
        // SAFETY: Moves our own popup without taking the focus.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(if bottom { HWND_BOTTOM } else { HWND_TOPMOST }),
                x,
                y,
                1,
                1,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            // The scale is known only once the window is on its screen.
            let (w, h) = self.pixels();
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
            );
        }
    }

    fn set_flags(&self, locked: bool) {
        let (w, h) = desktop::base_size(self.spec.kind);
        let aspect = (w / h * 1000.0).round() as isize;
        // SAFETY: Our own window's user data: lock bit and aspect ratio.
        unsafe {
            SetWindowLongPtrW(
                self.hwnd,
                GWLP_USERDATA,
                isize::from(locked) | (aspect << 8),
            );
        }
    }

    fn raise(&self, on_top: bool) {
        // SAFETY: Our own window.
        unsafe {
            if on_top {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

impl Drop for DeskWindow {
    fn drop(&mut self) {
        // SAFETY: Destroys our own window.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// The set of windows, the foreground hook and what the layer last saw of the config.
pub struct DesktopLayer {
    windows: Vec<DeskWindow>,
    hook: Option<HWINEVENTHOOK>,
    seen: Vec<DesktopWidget>,
    locked: bool,
    on_top: bool,
}

impl DesktopLayer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            windows: Vec::new(),
            hook: None,
            seen: Vec::new(),
            locked: false,
            on_top: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub fn has(&self, kind: WidgetKind) -> bool {
        self.windows.iter().any(|w| w.spec.kind == kind)
    }

    pub fn kinds(&self) -> impl Iterator<Item = WidgetKind> + '_ {
        self.windows.iter().map(|w| w.spec.kind)
    }

    /// The saved list as the layer holds it now (after hand edits).
    pub fn specs(&self) -> Vec<DesktopWidget> {
        self.windows.iter().map(|w| w.spec.clone()).collect()
    }

    /// Makes the windows match the config. A list equal to the last one seen
    /// changes nothing, so a move the user just made is not undone by an older
    /// copy of the file.
    pub fn sync(&mut self, gfx: &Gfx, owner: HWND, cfg: &IslandWidgets) -> Result<()> {
        if cfg.desktop == self.seen && cfg.lock_desktop == self.locked && !self.windows.is_empty()
            || (cfg.desktop.is_empty() && self.windows.is_empty())
        {
            self.seen = cfg.desktop.clone();
            return Ok(());
        }
        OWNER.store(owner.0 as isize, Ordering::Relaxed);
        let primary = primary_scale();
        self.windows
            .retain(|w| cfg.desktop.iter().any(|spec| spec.kind == w.spec.kind));
        for spec in &cfg.desktop {
            match self.windows.iter_mut().find(|w| w.spec.kind == spec.kind) {
                Some(window) => {
                    if window.spec != *spec {
                        window.spec = spec.clone();
                        window.place(primary, !self.on_top);
                    }
                }
                None => {
                    let window = DeskWindow::new(gfx, spec.clone())?;
                    window.place(primary, !self.on_top);
                    self.windows.push(window);
                }
            }
        }
        self.locked = cfg.lock_desktop;
        for window in &self.windows {
            window.set_flags(self.locked);
        }
        self.seen = cfg.desktop.clone();
        self.sync_hook();
        Ok(())
    }

    /// Draws every window: `paint(canvas, kind, (w, h) px, scale)`; the glass is
    /// under it.
    pub fn redraw(&self, gfx: &Gfx, paint: &mut PaintFn<'_>) -> Result<()> {
        for window in &self.windows {
            let (w, h) = window.pixels();
            let (w, h) = (w as f32, h as f32);
            let scale = window.dpi_scale() * window.spec.size_percent as f32 / 100.0;
            let visual = glass_visual(gfx, window.spec.tint, w, h, scale, true, |canvas| {
                paint(canvas, window.spec.kind, (w, h), scale)
            })?;
            window.target.SetRoot(&visual)?;
        }
        Ok(())
    }

    /// Records a move by hand: reads the window's rectangle, snaps it and returns
    /// the spec it settles on.
    pub fn moved(&mut self, kind: WidgetKind, snap: bool, area: Area) -> Option<DesktopWidget> {
        let primary = primary_scale();
        let window = self.windows.iter_mut().find(|w| w.spec.kind == kind)?;
        let rect = window.rect();
        let scale = window.dpi_scale();
        // A corner drag changes the width: it becomes the new size.
        let width_dip = (rect.right - rect.left) as f32 / scale;
        let percent = desktop::percent_for_width(window.spec.kind, width_dip);
        window.spec.size_percent = percent;
        let size = desktop::size_at(window.spec.kind, percent);
        let (x, y) = desktop::place(
            rect.left as f32 / primary,
            rect.top as f32 / primary,
            size,
            area,
            snap,
        );
        window.spec.x = x;
        window.spec.y = y;
        window.place(primary, !self.on_top);
        Some(window.spec.clone())
    }

    /// Changes a window's size or colour from the wheel or the menu.
    pub fn edit(&mut self, kind: WidgetKind, edit: impl FnOnce(&mut DesktopWidget)) -> bool {
        let primary = primary_scale();
        let on_top = self.on_top;
        let Some(window) = self.windows.iter_mut().find(|w| w.spec.kind == kind) else {
            return false;
        };
        edit(&mut window.spec);
        window.place(primary, !on_top);
        true
    }

    pub fn spec_of(&self, kind: WidgetKind) -> Option<&DesktopWidget> {
        self.windows
            .iter()
            .find(|w| w.spec.kind == kind)
            .map(|w| &w.spec)
    }

    pub fn kind_of(&self, hwnd: isize) -> Option<WidgetKind> {
        self.windows
            .iter()
            .find(|w| w.hwnd.0 as isize == hwnd)
            .map(|w| w.spec.kind)
    }

    /// Follows a drag that began on the island's card: the window of `kind` goes
    /// under the pointer, `grab` being the point inside the widget that is held.
    pub fn follow(&mut self, kind: WidgetKind, cursor: (i32, i32), grab: (f32, f32)) {
        let primary = primary_scale();
        let on_top = self.on_top;
        if let Some(window) = self.windows.iter_mut().find(|w| w.spec.kind == kind) {
            window.spec.x = ((cursor.0 as f32 - grab.0 * primary) / primary).round() as i32;
            window.spec.y = ((cursor.1 as f32 - grab.1 * primary) / primary).round() as i32;
            window.place(primary, !on_top);
        }
    }

    /// The desktop came to the front or left it: widgets rise above the minimised
    /// windows or sink back under them.
    pub fn set_on_top(&mut self, on_top: bool) {
        if self.on_top == on_top {
            return;
        }
        self.on_top = on_top;
        for window in &self.windows {
            window.raise(on_top);
        }
    }

    /// Shows the right-click menu at the cursor and returns what was chosen.
    pub fn menu(&self, kind: WidgetKind, text: &MenuText, locked: bool) -> Option<MenuChoice> {
        let window = self.windows.iter().find(|w| w.spec.kind == kind)?;
        let spec = &window.spec;
        const BASE: usize = 100;
        // SAFETY: A popup menu built, shown and destroyed here, on the UI thread.
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let sizes = CreatePopupMenu().ok()?;
            let tints = CreatePopupMenu().ok()?;
            let label = |s: &str| windows::core::HSTRING::from(s);
            for (i, (name, percent)) in text.sizes.iter().enumerate() {
                let checked = if spec.size_percent.abs_diff(*percent) < 5 {
                    MF_CHECKED
                } else {
                    windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0)
                };
                let _ = AppendMenuW(sizes, MF_STRING | checked, BASE + i, &label(name));
            }
            for (i, (name, tint)) in text.tints.iter().enumerate() {
                let checked = if spec.tint == *tint {
                    MF_CHECKED
                } else {
                    windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0)
                };
                let _ = AppendMenuW(tints, MF_STRING | checked, BASE + 10 + i, &label(name));
            }
            let _ = AppendMenuW(menu, MF_POPUP, sizes.0 as usize, &label(text.size));
            let _ = AppendMenuW(menu, MF_POPUP, tints.0 as usize, &label(text.color));
            let lock_flag = if locked {
                MF_CHECKED
            } else {
                windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS(0)
            };
            let _ = AppendMenuW(menu, MF_STRING | lock_flag, BASE + 30, &label(text.lock));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, BASE + 31, &label(text.remove));
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // A menu needs the foreground to close when the user clicks elsewhere.
            let _ = SetForegroundWindow(window.hwnd);
            let picked = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                at.x,
                at.y,
                None,
                window.hwnd,
                None,
            );
            let _ = DestroyMenu(menu); // Destroys the submenus with it.
            let id = usize::try_from(picked.0).ok()?;
            match id.checked_sub(BASE)? {
                i @ 0..=3 => Some(MenuChoice::Size(text.sizes[i].1)),
                i @ 10..=17 => Some(MenuChoice::Tint(text.tints[i - 10].1)),
                30 => Some(MenuChoice::ToggleLock),
                31 => Some(MenuChoice::Remove),
                _ => None,
            }
        }
    }

    /// Reads the island's messages from the windows and the hook.
    pub fn event(&self, msg: u32, w: WPARAM, l: LPARAM) -> Option<Event> {
        match msg {
            MSG_DESKTOP_SHOWN => Some(Event::DesktopShown(w.0 != 0)),
            MSG_DESKTOP_MOVED => {
                let window = self.windows.iter().find(|x| x.hwnd.0 as usize == w.0)?;
                let r = window.rect();
                Some(Event::Moved {
                    kind: window.spec.kind,
                    rect: (r.left, r.top, r.right, r.bottom),
                })
            }
            MSG_DESKTOP_WHEEL => Some(Event::Wheel {
                kind: self.kind_of(w.0 as isize)?,
                notches: (l.0 as i32).signum(),
            }),
            MSG_DESKTOP_MENU => Some(Event::Menu {
                kind: self.kind_of(w.0 as isize)?,
            }),
            _ => None,
        }
    }

    /// Installs the hook while there are windows and removes it when there are none.
    fn sync_hook(&mut self) {
        if self.windows.is_empty() {
            if let Some(hook) = self.hook.take() {
                // SAFETY: Unhooks a handle created by `SetWinEventHook`.
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
            self.on_top = false;
        } else if self.hook.is_none() {
            // SAFETY: Out-of-context WinEvent hook on this UI thread; its
            // callback only posts a message.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(foreground_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.0.is_null() {
                self.hook = Some(hook);
            }
        }
    }
}

impl Default for DesktopLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DesktopLayer {
    fn drop(&mut self) {
        self.windows.clear();
        self.sync_hook();
    }
}

/// The work area of the screen the pointer is on, in DIPs, to keep widgets in sight.
#[must_use]
pub fn screen_area() -> Area {
    let primary = primary_scale();
    let rect = pixel_shell::system::primary_monitor()
        .map(|m| m.screen)
        .unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        });
    Area {
        left: rect.left as f32 / primary,
        top: rect.top as f32 / primary,
        right: rect.right as f32 / primary,
        bottom: rect.bottom as f32 / primary,
    }
}

#[must_use]
pub fn primary_scale() -> f32 {
    pixel_shell::system::primary_monitor().map_or(1.0, |m| m.scale.max(0.5))
}

/// The look of a widget on the glass: the compositor's blur of what lies behind
/// (when `backdrop`), the colour over it, a hairline, and `content` on top, all
/// clipped to rounded corners.
pub fn glass_visual(
    gfx: &Gfx,
    tint: DeskTint,
    width: f32,
    height: f32,
    scale: f32,
    backdrop: bool,
    content: impl FnOnce(&Canvas<'_>) -> Result<()>,
) -> Result<windows::UI::Composition::ContainerVisual> {
    let c = &gfx.compositor;
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(width, height))?;
    let radius = RADIUS * scale;
    let colour = desktop::tint_color(tint);
    if colour.is_some() {
        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetSize(Vector2::new(width, height))?;
        geometry.SetCornerRadius(Vector2::new(radius, radius))?;
        root.SetClip(&c.CreateGeometricClipWithGeometry(&geometry)?)?;
        root.SetBorderMode(windows::UI::Composition::CompositionBorderMode::Soft)?;
        if backdrop && let Ok(brush) = c.CreateHostBackdropBrush() {
            let sprite = c.CreateSpriteVisual()?;
            sprite.SetSize(Vector2::new(width, height))?;
            sprite.SetBrush(&brush)?;
            root.Children()?.InsertAtTop(&sprite)?;
        }
    }
    let body = painted(gfx, width, height, |canvas| {
        if let Some((r, g, b, a)) = colour {
            canvas.fill_rounded(
                0.0,
                0.0,
                width,
                height,
                radius,
                Color {
                    A: a,
                    R: r,
                    G: g,
                    B: b,
                },
            )?;
            canvas.stroke_rounded(
                0.5,
                0.5,
                width - 1.0,
                height - 1.0,
                radius,
                1.0,
                Color {
                    A: 38,
                    R: 255,
                    G: 255,
                    B: 255,
                },
            )?;
        }
        content(canvas)
    })?;
    root.Children()?.InsertAtTop(&body)?;
    Ok(root)
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with the procedure below.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(desk_proc),
                hInstance: module.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

fn post_owner(msg: u32, w: usize, l: isize) {
    let owner = OWNER.load(Ordering::Relaxed);
    if owner != 0 {
        // SAFETY: Posting a plain message to the island's window; if it is gone it is lost.
        unsafe {
            let _ = PostMessageW(Some(HWND(owner as *mut _)), msg, WPARAM(w), LPARAM(l));
        }
    }
}

unsafe extern "system" fn desk_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => {
            // SAFETY: Read-only queries of our own window.
            let (locked, corner) = unsafe {
                let flags = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                let (x, y) = (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16));
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                let dpi = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                let grip = (GRIP * dpi) as i32;
                (
                    flags & 1 != 0,
                    x > rect.right - grip && y > rect.bottom - grip,
                )
            };
            LRESULT(if locked {
                HTCLIENT
            } else if corner {
                HTBOTTOMRIGHT
            } else {
                HTCAPTION
            } as isize)
        }
        WM_SIZING => {
            // Corner drags keep the shape of the widget.
            // SAFETY: For WM_SIZING `l` points to the window's RECT.
            unsafe {
                let aspect = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) >> 8) as f32 / 1000.0;
                if aspect > 0.0 {
                    let rect = &mut *(l.0 as *mut RECT);
                    rect.bottom = rect.top + ((rect.right - rect.left) as f32 / aspect) as i32;
                }
            }
            LRESULT(1)
        }
        WM_EXITSIZEMOVE => {
            post_owner(MSG_DESKTOP_MOVED, hwnd.0 as usize, 0);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = i32::from((w.0 >> 16) as i16);
            post_owner(MSG_DESKTOP_WHEEL, hwnd.0 as usize, delta as isize);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            post_owner(MSG_DESKTOP_MENU, hwnd.0 as usize, 0);
            LRESULT(0)
        }
        // SAFETY: Default handling of the remaining messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// Tells the island whether the desktop itself (not a window) is now in front.
unsafe extern "system" fn foreground_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let mut name = [0u16; 32];
    // SAFETY: Reads the class name of a window the system just reported.
    let len = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
    let class = String::from_utf16_lossy(&name[..len.min(name.len())]);
    post_owner(MSG_DESKTOP_SHOWN, usize::from(is_desktop_class(&class)), 0);
}

/// The classes the desktop has when «Mostrar escritorio» (or a click on it) puts it in front.
#[must_use]
pub fn is_desktop_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "SHELLDLL_DefView")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_desktop_classes_raise_the_widgets() {
        for class in ["Progman", "WorkerW", "SHELLDLL_DefView"] {
            assert!(is_desktop_class(class), "{class}");
        }
        for class in [
            "Chrome_WidgetWin_1",
            "CabinetWClass",
            "Shell_TrayWnd",
            "",
            "progman",
        ] {
            assert!(!is_desktop_class(class), "{class}");
        }
    }

    #[test]
    fn the_layer_starts_with_no_windows_and_no_hook() {
        let layer = DesktopLayer::new();
        assert!(layer.is_empty());
        assert!(layer.hook.is_none());
        assert!(!layer.has(WidgetKind::Date));
    }
}
