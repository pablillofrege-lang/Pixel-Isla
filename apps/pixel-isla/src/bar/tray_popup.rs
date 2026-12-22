//! Own system tray overflow popup, and the same grid for the
//! apps that do not fit in the bar (the «…» button):
//! Dark rounded 5-column grid rising above the chevron in 100–200 ms, showing
//! real hidden tray icons with hover highlight and click-outside dismissal
//! (Esc does NOT close it).

use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

use anyhow::Result;
use pixel_config::BarPosition;
use pixel_core::bar::{BASE_ICON, BASE_IND_ACTIVE_W, BASE_IND_H, BASE_IND_SHORT_W};
use pixel_shell::tray::{self, TrayIcon};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionDrawingSurface, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Direct2D::{
            Common::{D2D_RECT_F, D2D1_COLOR_F},
            D2D1_ROUNDED_RECT,
        },
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
                HWND_TOPMOST, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE,
                SW_SHOW, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
                ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_KEYDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::gfx::themed;
use crate::{
    bar::{
        menu::MouseHook,
        scene::{BarRenderApp, MarkSizes, paint_app_mark},
    },
    gfx::{Canvas, Gfx, TextStyle},
};

const TRAY_POPUP_CLASS: PCWSTR = w!("PixelIsla.TrayPopup");
/// A click lasts less than this from press to release.
const REOPEN_GUARD: Duration = Duration::from_millis(500);
const WM_MOUSELEAVE: u32 = 0x02A3;

pub const MSG_TRAY_CLOSE: u32 = WM_APP + 46;
pub const MSG_TRAY_REPAINT: u32 = WM_APP + 47;
/// An app of the «…» panel was clicked: its index in `wParam`, 1 in `lParam`
/// for the right button.
pub const MSG_OVERFLOW_PICK: u32 = WM_APP + 48;

/// Tray overflow grid metrics (5 columns, 192×120 DIP for 12 icons = 240×150 px at 125%).
pub const TRAY_COLS: usize = 5;
pub const TRAY_CELL_DIP: f32 = 36.0;
pub const TRAY_PAD_DIP: f32 = 6.0;
pub const TRAY_ICON_DIP: f32 = 18.0;
pub const TRAY_RADIUS_DIP: f32 = 12.0;
pub const TRAY_GAP_ABOVE_BAR: f32 = 8.0;
pub const TRAY_ANIM_MS: f32 = 160.0;

const TRAY_BG: Color = Color {
    A: 252,
    R: 11,
    G: 11,
    B: 12,
};
const TRAY_BORDER: Color = Color {
    A: 255,
    R: 48,
    G: 48,
    B: 52,
};
const TRAY_HOVER: Color = Color {
    A: 255,
    R: 40,
    G: 40,
    B: 44,
};
const TRAY_INK: Color = Color {
    A: 240,
    R: 243,
    G: 243,
    B: 245,
};

/// The «…» panel, measured the same way (302x128 px at 125% for two rows).
const APPS_CELL_DIP: f32 = 46.4;
const APPS_PAD_DIP: f32 = 5.0;
/// From the middle of the icon to the mark under it.
const APPS_MARK_DIP: f32 = 18.4;

/// What the popup shows.
#[derive(Clone, Debug)]
pub enum GridContent {
    Tray(Vec<TrayIcon>),
    Apps {
        apps: Vec<BarRenderApp>,
        /// The bar's own scale: the panel's icons are the size of the bar's.
        scale: f32,
    },
}

impl GridContent {
    fn len(&self) -> usize {
        match self {
            Self::Tray(icons) => icons.len(),
            Self::Apps { apps, .. } => apps.len(),
        }
    }

    /// `(cell, padding)` in DIPs.
    fn cell(&self) -> (f32, f32) {
        match self {
            Self::Tray(_) => (TRAY_CELL_DIP, TRAY_PAD_DIP),
            Self::Apps { scale, .. } => (APPS_CELL_DIP * scale, APPS_PAD_DIP * scale),
        }
    }

    /// `(width, height)` in DIPs of the 5-column grid.
    #[must_use]
    pub fn size_dip(&self) -> (f32, f32) {
        let count = self.len();
        if count == 0 {
            return (148.0, 44.0);
        }
        let (cell, pad) = self.cell();
        let cols = count.min(TRAY_COLS);
        let rows = count.div_ceil(TRAY_COLS);
        (
            pad * 2.0 + cols as f32 * cell,
            pad * 2.0 + rows as f32 * cell,
        )
    }

    /// The item under popup-local DIP coordinates.
    #[must_use]
    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> Option<usize> {
        let count = self.len();
        let (cell, pad) = self.cell();
        let (lx, ly) = (x_dip - pad, y_dip - pad);
        if lx < 0.0 || ly < 0.0 {
            return None;
        }
        let col = (lx / cell) as usize;
        let idx = (ly / cell) as usize * TRAY_COLS + col;
        (col < TRAY_COLS && idx < count).then_some(idx)
    }
}

/// Paints the 5-column tray overflow popup at morph `progress` (`0.0..=1.0`).
#[allow(clippy::too_many_arguments)]
pub fn paint_tray_popup(
    canvas: &Canvas<'_>,
    content: &GridContent,
    hovered: Option<usize>,
    width_dip: f32,
    height_dip: f32,
    position: BarPosition,
    progress: f32,
    dpi: f32,
) -> Result<()> {
    let p = progress.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - p).powi(2);
    let cur_w = (width_dip * (0.45 + 0.55 * ease)) * dpi;
    let cur_h = (height_dip * (0.35 + 0.65 * ease)) * dpi;
    // The popup grows out of the bar: up from the bottom bar's middle, or from the
    // middle of the height of the column's side.
    let (bx, by) = match position {
        BarPosition::Bottom => ((width_dip * dpi - cur_w) * 0.5, height_dip * dpi - cur_h),
        BarPosition::Left => (0.0, (height_dip * dpi - cur_h) * 0.5),
        BarPosition::Right => (width_dip * dpi - cur_w, (height_dip * dpi - cur_h) * 0.5),
    };
    let radius = ((TRAY_RADIUS_DIP + (1.0 - ease) * 16.0) * dpi)
        .min(cur_w * 0.5)
        .min(cur_h * 0.5);

    canvas.fill_panel(bx, by, cur_w, cur_h, radius, dpi, themed(TRAY_BG))?;

    let stroke = (1.0 * dpi).max(1.0);
    let border_f = D2D1_COLOR_F {
        r: f32::from(themed(TRAY_BORDER).R) / 255.0,
        g: f32::from(themed(TRAY_BORDER).G) / 255.0,
        b: f32::from(themed(TRAY_BORDER).B) / 255.0,
        a: f32::from(themed(TRAY_BORDER).A) / 255.0,
    };
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: bx + stroke * 0.5,
            top: by + stroke * 0.5,
            right: bx + cur_w - stroke * 0.5,
            bottom: by + cur_h - stroke * 0.5,
        },
        radiusX: (radius - stroke * 0.5).max(0.0),
        radiusY: (radius - stroke * 0.5).max(0.0),
    };
    // SAFETY: Brush lives for DrawRoundedRectangle.
    unsafe {
        let brush = canvas.dc().CreateSolidColorBrush(&border_f, None)?;
        canvas.dc().DrawRoundedRectangle(&rr, &brush, stroke, None);
    }

    if p < 0.35 {
        return Ok(());
    }

    if content.len() == 0 {
        let style = TextStyle {
            size: 12.0 * dpi,
            bold: false,
            mono: false,
            color: themed(TRAY_INK),
        };
        let label = crate::strings::text().tray_no_hidden_icons;
        if let Ok((tw, th)) = canvas.measure(label, style, width_dip * dpi) {
            let _ = canvas.text(
                label,
                style,
                (width_dip * dpi - tw) * 0.5,
                (height_dip * dpi - th) * 0.5,
                width_dip * dpi,
            );
        }
        return Ok(());
    }

    let (cell_dip, pad_dip) = content.cell();
    for idx in 0..content.len() {
        let col = idx % TRAY_COLS;
        let row = idx / TRAY_COLS;
        let cx = (pad_dip + col as f32 * cell_dip) * dpi;
        let cy = (pad_dip + row as f32 * cell_dip) * dpi;
        let cell = cell_dip * dpi;
        if hovered == Some(idx) {
            canvas.fill_rounded(
                cx + 2.0 * dpi,
                cy + 2.0 * dpi,
                cell - 4.0 * dpi,
                cell - 4.0 * dpi,
                7.0 * dpi,
                themed(TRAY_HOVER),
            )?;
        }
        let (icon, label, icon_dip) = match content {
            GridContent::Tray(icons) => (
                icons[idx].icon.as_ref(),
                icons[idx].tooltip.as_str(),
                TRAY_ICON_DIP,
            ),
            GridContent::Apps { apps, scale } => (
                apps[idx].icon.as_deref(),
                apps[idx].label.as_str(),
                BASE_ICON * scale,
            ),
        };
        let icon_s = icon_dip * dpi;
        let ix = cx + (cell - icon_s) * 0.5;
        let iy = cy + (cell - icon_s) * 0.5;
        if let GridContent::Apps { apps, scale } = content {
            let px = scale * dpi;
            let sizes = MarkSizes {
                short_w: BASE_IND_SHORT_W * px,
                active_w: BASE_IND_ACTIVE_W * px,
                height: BASE_IND_H * px,
            };
            let mark_y = cy + cell * 0.5 + APPS_MARK_DIP * px;
            paint_app_mark(canvas, &apps[idx], ix, mark_y, icon_s, sizes)?;
        }
        if let Some(img) = icon {
            canvas.image(img, ix, iy, icon_s, icon_s, 3.0 * dpi)?;
        } else {
            canvas.fill_rounded(ix, iy, icon_s, icon_s, 4.0 * dpi, themed(TRAY_HOVER))?;
            let ch = label
                .chars()
                .next()
                .unwrap_or('•')
                .to_uppercase()
                .to_string();
            let style = TextStyle {
                size: 10.5 * dpi,
                bold: true,
                mono: false,
                color: themed(TRAY_INK),
            };
            if let Ok((tw, th)) = canvas.measure(&ch, style, icon_s) {
                let _ = canvas.text(
                    &ch,
                    style,
                    ix + (icon_s - tw) * 0.5,
                    iy + (icon_s - th) * 0.5,
                    icon_s,
                );
            }
        }
    }
    Ok(())
}

struct TrayCallback {
    host_hwnd: HWND,
    dpi: f32,
    content: GridContent,
    hovered: Option<usize>,
    tracking_leave: bool,
    closing: bool,
}

struct CachedTrayChrome {
    width: u32,
    height: u32,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
}

/// 5-column system tray overflow popup window.
pub struct TrayOverflowPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    cached: Option<CachedTrayChrome>,
    state: Box<RefCell<TrayCallback>>,
    mouse_hook: Option<MouseHook>,
    dismissed: Option<Instant>,
    visible: bool,
    anim_ms: f32,
    liquid: bool,
    size_dip: (f32, f32),
    position: BarPosition,
}

impl TrayOverflowPopup {
    pub fn new(gfx: &Gfx, host_hwnd: HWND) -> Result<Self> {
        register_class();
        // SAFETY: Lightweight popup window on this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                TRAY_POPUP_CLASS,
                w!("Pixel Isla Bandeja"),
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
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let state = Box::new(RefCell::new(TrayCallback {
            host_hwnd,
            dpi: 1.0,
            content: GridContent::Tray(Vec::new()),
            hovered: None,
            tracking_leave: false,
            closing: false,
        }));
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *state) as isize);
        }
        Ok(Self {
            hwnd,
            _target: target,
            root,
            cached: None,
            state,
            mouse_hook: None,
            dismissed: None,
            visible: false,
            anim_ms: 0.0,
            liquid: true,
            size_dip: (1.0, 1.0),
            position: BarPosition::Bottom,
        })
    }

    /// The app at `idx`, while the popup shows apps.
    #[must_use]
    pub fn app_id(&self, idx: usize) -> Option<String> {
        match &self.state.borrow().content {
            GridContent::Apps { apps, .. } => Some(apps.get(idx)?.id.clone()),
            GridContent::Tray(_) => None,
        }
    }

    /// Closed by a click outside. The same click may be on the button that opens
    /// it, which must then leave it closed.
    pub fn dismiss(&mut self) {
        if self.visible {
            self.dismissed = Some(Instant::now());
        }
        self.hide();
    }

    /// Whether the click under way is the one that just closed it.
    pub fn take_dismissed(&mut self) -> bool {
        self.dismissed
            .take()
            .is_some_and(|at| at.elapsed() < REOPEN_GUARD)
    }

    /// Refreshes the apps of an open panel, and closes it when they are others.
    pub fn update_apps(&mut self, gfx: &Gfx, fresh: &[BarRenderApp]) {
        if !self.visible {
            return;
        }
        let same = match &mut self.state.borrow_mut().content {
            GridContent::Tray(_) => return,
            GridContent::Apps { apps, .. } => {
                let same = apps.iter().map(|a| &a.id).eq(fresh.iter().map(|a| &a.id));
                if same {
                    apps.clone_from_slice(fresh);
                }
                same
            }
        };
        if same {
            let _ = self.repaint(gfx);
        } else {
            self.hide();
        }
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.visible
    }

    pub fn hide(&mut self) {
        self.mouse_hook = None;
        if !self.visible {
            return;
        }
        self.state.borrow_mut().closing = true;
        self.visible = false;
        self.anim_ms = 0.0;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.state.borrow_mut().closing = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        gfx: &Gfx,
        content: GridContent,
        bar_pos: BarPosition,
        anchor_px: (i32, i32),
        bar_edge_px: i32,
        screen: RECT,
        dpi: f32,
        liquid: bool,
    ) -> Result<()> {
        let (w_dip, h_dip) = content.size_dip();
        let w_px = (w_dip * dpi).ceil() as i32;
        let h_px = (h_dip * dpi).ceil() as i32;
        let gap_px = (TRAY_GAP_ABOVE_BAR * dpi).round() as i32;
        let (x, y) =
            compute_tray_popup_pos(bar_pos, anchor_px, bar_edge_px, w_px, h_px, gap_px, screen);

        {
            let mut st = self.state.borrow_mut();
            st.closing = false;
            st.dpi = dpi;
            st.content = content;
            st.hovered = None;
            st.tracking_leave = false;
        }
        self.size_dip = (w_dip, h_dip);
        self.position = bar_pos;
        self.liquid = liquid;
        self.visible = true;
        self.anim_ms = if liquid { 0.0 } else { TRAY_ANIM_MS };

        self.repaint(gfx)?;

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w_px,
                h_px,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        let host = self.state.borrow().host_hwnd;
        self.mouse_hook = None;
        self.mouse_hook = MouseHook::install(host, [x, y, x + w_px, y + h_px], MSG_TRAY_CLOSE);
        Ok(())
    }

    pub fn step_anim(&mut self, gfx: &Gfx, dt_ms: f32) -> bool {
        if !self.visible || self.anim_ms >= TRAY_ANIM_MS {
            return false;
        }
        self.anim_ms = (self.anim_ms + dt_ms.clamp(0.0, 24.0)).min(TRAY_ANIM_MS);
        let _ = self.repaint(gfx);
        self.anim_ms < TRAY_ANIM_MS
    }

    pub fn repaint(&mut self, gfx: &Gfx) -> Result<()> {
        if !self.visible {
            return Ok(());
        }
        let (w_dip, h_dip) = self.size_dip;
        let dpi = self.state.borrow().dpi;
        let w_px = (w_dip * dpi).ceil().max(1.0) as u32;
        let h_px = (h_dip * dpi).ceil().max(1.0) as u32;
        let size = Vector2::new(w_px as f32, h_px as f32);
        self.root.SetSize(size)?;
        let need_new = self
            .cached
            .as_ref()
            .is_none_or(|c| c.width != w_px || c.height != h_px);
        if need_new {
            let (surface, brush) = gfx.create_drawing_surface(w_px, h_px)?;
            let visual = gfx.compositor.CreateSpriteVisual()?;
            visual.SetBrush(&brush)?;
            visual.SetSize(size)?;
            let children = self.root.Children()?;
            children.RemoveAll()?;
            children.InsertAtTop(&visual)?;
            self.cached = Some(CachedTrayChrome {
                width: w_px,
                height: h_px,
                surface,
                visual,
            });
        }
        let progress = (self.anim_ms / TRAY_ANIM_MS).clamp(0.0, 1.0);
        let position = self.position;
        if let Some(cached) = &self.cached {
            cached.visual.SetSize(size)?;
            let st = self.state.borrow();
            gfx.redraw_canvas(&cached.surface, |canvas| {
                paint_tray_popup(
                    canvas,
                    &st.content,
                    st.hovered,
                    w_dip,
                    h_dip,
                    position,
                    progress,
                    dpi,
                )
            })?;
        }
        Ok(())
    }

    pub fn update_icons(&mut self, gfx: &Gfx, icons: Vec<TrayIcon>) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.content = GridContent::Tray(icons);
            st.hovered = None;
        }
        if self.visible {
            let _ = self.repaint(gfx);
        }
    }
}

impl Drop for TrayOverflowPopup {
    fn drop(&mut self) {
        self.mouse_hook = None;
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_wndproc),
            hInstance: module.into(),
            lpszClassName: TRAY_POPUP_CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
    });
}

unsafe fn callback<'a>(hwnd: HWND) -> Option<&'a RefCell<TrayCallback>> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<TrayCallback>;
    unsafe { ptr.as_ref() }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            // By design, Esc does NOT close the tray overflow popup.
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE
                && let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(st) = cell.try_borrow()
                && !st.closing
            {
                unsafe {
                    let _ = PostMessageW(Some(st.host_hwnd), MSG_TRAY_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                if !st.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    st.tracking_leave = true;
                }
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / st.dpi;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / st.dpi;
                let next = st.content.hit_test(x, y);
                if next != st.hovered {
                    st.hovered = next;
                    unsafe {
                        let _ = PostMessageW(
                            Some(st.host_hwnd),
                            MSG_TRAY_REPAINT,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                st.tracking_leave = false;
                if st.hovered.take().is_some() {
                    unsafe {
                        let _ = PostMessageW(
                            Some(st.host_hwnd),
                            MSG_TRAY_REPAINT,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let right_click = msg == WM_RBUTTONUP;
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(st) = cell.try_borrow()
            {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / st.dpi;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / st.dpi;
                if let Some(idx) = st.content.hit_test(x, y) {
                    let (msg, wparam, lparam) = match &st.content {
                        GridContent::Tray(icons) => {
                            let item = icons[idx].clone();
                            std::thread::spawn(move || {
                                tray::activate_tray_icon(&item, right_click)
                            });
                            (MSG_TRAY_CLOSE, 0, 0)
                        }
                        GridContent::Apps { .. } => {
                            (MSG_OVERFLOW_PICK, idx, isize::from(right_click))
                        }
                    };
                    // SAFETY: Our own host window; no pointers travel.
                    unsafe {
                        let _ =
                            PostMessageW(Some(st.host_hwnd), msg, WPARAM(wparam), LPARAM(lparam));
                    }
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Computes the tray overflow popup top-left `(x, y)` in screen pixels for
/// bottom, left, and right bars.
#[must_use]
pub fn compute_tray_popup_pos(
    bar_pos: BarPosition,
    anchor_px: (i32, i32),
    bar_edge_px: i32,
    w_px: i32,
    h_px: i32,
    gap_px: i32,
    screen: RECT,
) -> (i32, i32) {
    match bar_pos {
        BarPosition::Bottom => {
            let x = (anchor_px.0 - w_px / 2)
                .clamp(screen.left + 8, (screen.right - w_px - 8).max(screen.left));
            let y = (bar_edge_px - h_px - gap_px).max(screen.top + 8);
            (x, y)
        }
        BarPosition::Left => {
            let x = (bar_edge_px + gap_px).min((screen.right - w_px - 8).max(screen.left + 8));
            let y = (anchor_px.1 - h_px / 2)
                .clamp(screen.top + 8, (screen.bottom - h_px - 8).max(screen.top));
            (x, y)
        }
        BarPosition::Right => {
            let x = (bar_edge_px - w_px - gap_px).max(screen.left + 8);
            let y = (anchor_px.1 - h_px / 2)
                .clamp(screen.top + 8, (screen.bottom - h_px - 8).max(screen.top));
            (x, y)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pixel_shell::tray::TrayClickKind;

    fn tray(count: usize) -> GridContent {
        GridContent::Tray(
            (0..count)
                .map(|n| TrayIcon {
                    id: n.to_string(),
                    exe_path: String::new(),
                    tooltip: String::new(),
                    promoted: false,
                    icon: None,
                    click_kind: TrayClickKind::Bluetooth,
                })
                .collect(),
        )
    }

    fn apps(count: usize, scale: f32) -> GridContent {
        GridContent::Apps {
            apps: (0..count)
                .map(|n| BarRenderApp {
                    id: n.to_string(),
                    label: String::new(),
                    icon: None,
                    running: true,
                    active: false,
                    attention: false,
                    progress: None,
                })
                .collect(),
            scale,
        }
    }

    #[test]
    fn tray_grid_uses_five_columns_and_exact_dimensions() {
        // 12 icons -> 5 columns × 3 rows = 192 × 120 DIP (240 × 150 px at 125%).
        assert_eq!(tray(12).size_dip(), (192.0, 120.0));
        assert_eq!(tray(5).size_dip(), (192.0, 48.0));
        assert_eq!(tray(3).size_dip(), (120.0, 48.0));
    }

    #[test]
    fn tray_grid_hit_testing_maps_cells_accurately() {
        let grid = tray(12);
        assert_eq!(grid.hit_test(10.0, 10.0), Some(0));
        assert_eq!(grid.hit_test(160.0, 10.0), Some(4));
        assert_eq!(grid.hit_test(10.0, 50.0), Some(5));
        assert_eq!(grid.hit_test(50.0, 90.0), Some(11));
        assert_eq!(grid.hit_test(100.0, 90.0), None);
        assert_eq!(grid.hit_test(190.0, 10.0), None);
        assert_eq!(tray(0).hit_test(10.0, 10.0), None);
    }

    #[test]
    fn the_panel_of_apps_grows_with_the_bar() {
        let (w, h) = apps(9, 1.0).size_dip();
        assert!((w * 1.25 - 302.0).abs() < 1.0 && (h * 1.25 - 128.0).abs() < 1.0);
        let big = apps(9, 1.25);
        assert!((big.size_dip().0 - w * 1.25).abs() < 0.01);
        assert_eq!(big.hit_test(100.0, 100.0), Some(6));
    }
}
