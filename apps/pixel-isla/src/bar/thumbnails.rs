//! Live DWM window thumbnails and hover preview popup for running apps.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use anyhow::Result;
use pixel_core::bar::{EaseAnim, PREVIEW_FADE_IN_MS, PREVIEW_FADE_OUT_MS};

use super::anchor::PopupAnchor;
use pixel_shell::{icons::IconImage, launcher, tracker::TrackedWindow};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionDrawingSurface, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Direct2D::{
                Common::{D2D_RECT_F, D2D1_COLOR_F},
                D2D1_ROUNDED_RECT,
            },
            Dwm::{
                DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
                DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize,
                DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
            },
        },
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
                GetWindowRect, HWND_TOPMOST, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassW,
                SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetWindowLongPtrW, SetWindowPos,
                ShowWindow, WM_APP, WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::gfx::themed;
use crate::gfx::{Canvas, Gfx, TextStyle};

const PREVIEW_CLASS: PCWSTR = w!("PixelIsla.BarPreview");
const WM_MOUSELEAVE: u32 = 0x02A3;
pub const MSG_PREVIEW_DISMISS: u32 = WM_APP + 20;
pub const MSG_PREVIEW_LEAVE: u32 = WM_APP + 21;
pub const MSG_PREVIEW_ENTER: u32 = WM_APP + 22;
pub const MSG_PREVIEW_HOVER: u32 = WM_APP + 23;

/// Preview dimensions in DIPs:
/// Outer frame: 236×176.8 DIP, radius 16 DIP (`#0B0B0C`).
/// Inner card: 220×160.8 DIP, radius 10 DIP (hovered `#2D2D2E`, active `#1C1C1D`, others transparent).
/// Thumbnail area: 204×114.4 DIP, radius 3 DIP.
pub const FRAME_PAD_X: f32 = 8.0;
pub const FRAME_PAD_Y: f32 = 8.0;
pub const FRAME_RADIUS: f32 = 16.0;
pub const CARD_W: f32 = 220.0;
pub const CARD_H: f32 = 160.8;
pub const CARD_RADIUS: f32 = 10.0;
pub const CARD_GAP: f32 = 6.4;
pub const HEADER_H: f32 = 38.4;
pub const THUMB_PAD_X: f32 = 8.0;
pub const THUMB_PAD_BOTTOM: f32 = 8.0;
pub const THUMB_RADIUS: f32 = 3.0;
pub const CLOSE_SIZE: f32 = 20.0;
pub const HEADER_ICON_SIZE: f32 = 16.0;
pub const FALLBACK_ICON_SIZE: f32 = 54.0;
/// Gap between the preview bottom edge and the top of the dock bulge, in DIPs (~9 DIP).
pub const PREVIEW_GAP_ABOVE_BULGE: f32 = 9.0;

const FRAME_BG: Color = Color {
    A: 255,
    R: 11,
    G: 11,
    B: 12,
};
const FRAME_BORDER: Color = Color {
    A: 255,
    R: 38,
    G: 38,
    B: 40,
};
pub const CARD_ACTIVE_BG: Color = Color {
    A: 255,
    R: 28,
    G: 28,
    B: 29,
};
pub const CARD_HOVER_BG: Color = Color {
    A: 255,
    R: 45,
    G: 45,
    B: 46,
};
/// Subtle light backdrop behind live thumbnails (~7.5% white).
const THUMB_LIVE_BG: Color = Color {
    A: 19,
    R: 255,
    G: 255,
    B: 255,
};
const THUMB_FALLBACK_BG: Color = Color {
    A: 255,
    R: 18,
    G: 18,
    B: 20,
};

/// Decides the fill color for a preview card:
/// Highlights at most ONE card: the hovered card, or if none is
/// hovered, the active window's card. Other cards have no fill (`None`).
#[must_use]
pub fn card_highlight_color(card: &PreviewCardSpec, any_hovered: bool) -> Option<Color> {
    if card.hovered {
        Some(themed(CARD_HOVER_BG))
    } else if !any_hovered && card.active {
        Some(themed(CARD_ACTIVE_BG))
    } else {
        None
    }
}

struct LiveThumb {
    handle: isize,
    source: SIZE,
    dest: RECT,
}

impl Drop for LiveThumb {
    fn drop(&mut self) {
        // SAFETY: `handle` came from DwmRegisterThumbnail and is released once.
        unsafe {
            let _ = DwmUnregisterThumbnail(self.handle);
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreviewCardSpec {
    pub hwnd: isize,
    pub title: String,
    pub active: bool,
    pub hovered: bool,
    pub has_live_thumb: bool,
    pub rect: (f32, f32, f32, f32),
    pub close_rect: (f32, f32, f32, f32),
}

/// Computes outer frame size `(width, height)` in DIPs for `card_count` cards.
#[must_use]
pub fn preview_frame_size_dip(card_count: usize) -> (f32, f32) {
    let n = card_count.max(1);
    let w = FRAME_PAD_X * 2.0 + (n as f32) * CARD_W + (n.saturating_sub(1) as f32) * CARD_GAP;
    let h = FRAME_PAD_Y * 2.0 + CARD_H;
    (w, h)
}

/// Builds the card layout specs for `count` cards in DIPs.
#[must_use]
pub fn build_card_specs(
    titles: &[(isize, String, bool, bool)],
    hovered_idx: Option<usize>,
) -> Vec<PreviewCardSpec> {
    titles
        .iter()
        .enumerate()
        .map(|(i, (hwnd, title, active, has_live_thumb))| {
            let cx = FRAME_PAD_X + (i as f32) * (CARD_W + CARD_GAP);
            let cy = FRAME_PAD_Y;
            PreviewCardSpec {
                hwnd: *hwnd,
                title: title.clone(),
                active: *active,
                hovered: hovered_idx == Some(i),
                has_live_thumb: *has_live_thumb,
                rect: (cx, cy, CARD_W, CARD_H),
                close_rect: (
                    cx + CARD_W - CLOSE_SIZE - 8.0,
                    cy + (HEADER_H - CLOSE_SIZE) * 0.5,
                    CLOSE_SIZE,
                    CLOSE_SIZE,
                ),
            }
        })
        .collect()
}

/// Paints the preview frame and cards onto `canvas` (used by both the live
/// popup window and the off-screen preview renderer).
pub fn paint_preview_surface(
    canvas: &Canvas<'_>,
    cards: &[PreviewCardSpec],
    app_icon: Option<&IconImage>,
    width_px: f32,
    height_px: f32,
    dpi: f32,
) -> Result<()> {
    canvas.fill_panel(
        0.0,
        0.0,
        width_px,
        height_px,
        FRAME_RADIUS * dpi,
        dpi,
        themed(FRAME_BG),
    )?;

    // Subtle 1 px outer border.
    let stroke = (1.0 * dpi).max(1.0);
    let border_f = D2D1_COLOR_F {
        r: f32::from(themed(FRAME_BORDER).R) / 255.0,
        g: f32::from(themed(FRAME_BORDER).G) / 255.0,
        b: f32::from(themed(FRAME_BORDER).B) / 255.0,
        a: f32::from(themed(FRAME_BORDER).A) / 255.0,
    };
    let border_rect = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: stroke * 0.5,
            top: stroke * 0.5,
            right: width_px - stroke * 0.5,
            bottom: height_px - stroke * 0.5,
        },
        radiusX: (FRAME_RADIUS * dpi - stroke * 0.5).max(0.0),
        radiusY: (FRAME_RADIUS * dpi - stroke * 0.5).max(0.0),
    };
    // SAFETY: Direct2D brush lives for the duration of DrawRoundedRectangle.
    unsafe {
        let brush = canvas.dc().CreateSolidColorBrush(&border_f, None)?;
        canvas
            .dc()
            .DrawRoundedRectangle(&border_rect, &brush, stroke, None);
    }

    let title_style = TextStyle {
        size: 13.5 * dpi,
        bold: true,
        mono: false,
        color: Color {
            A: 245,
            R: 243,
            G: 243,
            B: 243,
        },
    };

    let any_hovered = cards.iter().any(|c| c.hovered);
    for card in cards {
        let (cx, cy, cw, ch) = card.rect;
        if let Some(bg) = card_highlight_color(card, any_hovered) {
            canvas.fill_rounded(
                cx * dpi,
                cy * dpi,
                cw * dpi,
                ch * dpi,
                CARD_RADIUS * dpi,
                bg,
            )?;
        }

        // Header: app icon (16×16 DIP at +8 DIP) + truncated title with ellipsis + ✕ button.
        let mut title_left = cx + 8.0;
        if let Some(icon) = app_icon {
            let icon_y = cy + (HEADER_H - HEADER_ICON_SIZE) * 0.5;
            canvas.image(
                icon,
                (cx + 8.0) * dpi,
                icon_y * dpi,
                HEADER_ICON_SIZE * dpi,
                HEADER_ICON_SIZE * dpi,
                0.0,
            )?;
            title_left = cx + 8.0 + HEADER_ICON_SIZE + 9.0;
        }
        let max_title_w = ((cx + cw - CLOSE_SIZE - 12.0) - title_left).max(20.0) * dpi;
        let (_, th) = canvas.measure(&card.title, title_style, max_title_w)?;
        let title_y = cy * dpi + (HEADER_H * dpi - th) * 0.5;
        canvas.text(
            &card.title,
            title_style,
            title_left * dpi,
            title_y,
            max_title_w,
        )?;

        let (bx, by, bw, bh) = card.close_rect;
        canvas.glyph(
            '\u{E711}',
            10.0 * dpi,
            Color {
                A: 220,
                R: 220,
                G: 220,
                B: 224,
            },
            (bx + bw * 0.5) * dpi,
            (by + bh * 0.5) * dpi,
        )?;

        // Thumbnail region: 204×114.4 DIP, radius 3 DIP.
        let tx = (cx + THUMB_PAD_X) * dpi;
        let ty = (cy + HEADER_H) * dpi;
        let tw = (cw - THUMB_PAD_X * 2.0) * dpi;
        let th = (ch - HEADER_H - THUMB_PAD_BOTTOM) * dpi;
        if card.has_live_thumb {
            canvas.fill_rounded(tx, ty, tw, th, THUMB_RADIUS * dpi, themed(THUMB_LIVE_BG))?;
        } else {
            canvas.fill_rounded(
                tx,
                ty,
                tw,
                th,
                THUMB_RADIUS * dpi,
                themed(THUMB_FALLBACK_BG),
            )?;
            if let Some(icon) = app_icon {
                let sz = FALLBACK_ICON_SIZE * dpi;
                canvas.image(
                    icon,
                    tx + (tw - sz) * 0.5,
                    ty + (th - sz) * 0.5,
                    sz,
                    sz,
                    0.0,
                )?;
            }
        }
    }
    Ok(())
}

struct PopupCallback {
    host_hwnd: HWND,
    cards: Vec<PreviewCardSpec>,
    dpi: f32,
    tracking_leave: bool,
    hovered_card: Option<usize>,
}

struct CachedPreviewChrome {
    width: u32,
    height: u32,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
}

/// Floating popup showing live DWM thumbnails for a hovered running app.
pub struct PreviewPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    cached_chrome: Option<CachedPreviewChrome>,
    thumbs: HashMap<isize, LiveThumb>,
    state: Box<RefCell<PopupCallback>>,
    visible: bool,
    fading_out: bool,
    opacity_anim: EaseAnim,
    app_id: Option<String>,
    app_icon: Option<Arc<IconImage>>,
    size_px: (i32, i32),
}

impl PreviewPopup {
    pub fn new(gfx: &Gfx, host_hwnd: HWND) -> Result<Self> {
        register_class();
        // SAFETY: Registers a lightweight popup window owned by this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                PREVIEW_CLASS,
                w!("Pixel Isla Preview"),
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
        // SAFETY: `hwnd` is a live window created on the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let state = Box::new(RefCell::new(PopupCallback {
            host_hwnd,
            cards: Vec::new(),
            dpi: 1.0,
            tracking_leave: false,
            hovered_card: None,
        }));
        // SAFETY: `state` lives inside `Self` behind `RefCell` and is cleared before `DestroyWindow`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *state) as isize);
        }
        Ok(Self {
            hwnd,
            _target: target,
            root,
            cached_chrome: None,
            thumbs: HashMap::new(),
            state,
            visible: false,
            fading_out: false,
            opacity_anim: EaseAnim::at(0.0),
            app_id: None,
            app_icon: None,
            size_px: (1, 1),
        })
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn is_fading_out(&self) -> bool {
        self.fading_out
    }

    pub fn current_app_id(&self) -> Option<&str> {
        self.app_id.as_deref()
    }

    pub fn is_animating(&self) -> bool {
        self.visible && !self.opacity_anim.is_settled()
    }

    pub fn contains_screen_point(&self, pt: POINT) -> bool {
        if !self.visible {
            return false;
        }
        let mut rect = RECT::default();
        // SAFETY: `rect` is a valid out-parameter.
        unsafe {
            GetWindowRect(self.hwnd, &mut rect).is_ok()
                && pt.x >= rect.left
                && pt.x < rect.right
                && pt.y >= rect.top
                && pt.y < rect.bottom
        }
    }

    /// Starts the 300 ms fade-out animation.
    pub fn start_fade_out(&mut self) {
        if !self.visible || self.fading_out {
            return;
        }
        self.fading_out = true;
        self.opacity_anim.animate_to(0.0, PREVIEW_FADE_OUT_MS);
    }

    /// Cancels an in-progress fade-out (e.g. pointer re-entered the preview or bar).
    pub fn cancel_fade_out(&mut self) {
        if self.visible && self.fading_out {
            self.fading_out = false;
            self.opacity_anim.animate_to(1.0, PREVIEW_FADE_IN_MS);
        }
    }

    /// Advances opacity fade-in / fade-out by `dt_ms`. Returns `true` if still animating.
    pub fn step_anim(&mut self, dt_ms: f32) -> bool {
        if !self.visible {
            return false;
        }
        if self.opacity_anim.step_ms(dt_ms) {
            let alpha = self.opacity_anim.value.clamp(0.0, 1.0);
            let _ = self.root.SetOpacity(alpha);
            let byte = (alpha * 255.0).round() as u8;
            self.update_thumb_opacities(byte);
        }
        if self.opacity_anim.is_settled() {
            if self.fading_out || self.opacity_anim.value <= 0.001 {
                self.hide();
            }
            return false;
        }
        true
    }

    fn update_thumb_opacities(&self, opacity: u8) {
        for thumb in self.thumbs.values() {
            if thumb.handle == 0 || thumb.source.cx <= 0 || thumb.source.cy <= 0 {
                continue;
            }
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: thumb.dest,
                opacity,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            // SAFETY: Valid DWM thumbnail handle owned by `self.thumbs`.
            unsafe {
                let _ = DwmUpdateThumbnailProperties(thumb.handle, &props);
            }
        }
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.thumbs.clear();
        {
            let mut st = self.state.borrow_mut();
            st.cards.clear();
            st.tracking_leave = false;
            st.hovered_card = None;
        }
        self.app_id = None;
        self.app_icon = None;
        self.visible = false;
        self.fading_out = false;
        self.opacity_anim.set_immediate(0.0);
        // SAFETY: Hides our own popup window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Repaints cards when the hovered card inside the preview changes.
    pub fn repaint_hover(&mut self, gfx: &Gfx) -> Result<()> {
        if !self.visible {
            return Ok(());
        }
        {
            let mut st = self.state.borrow_mut();
            let hovered = st.hovered_card;
            for (i, card) in st.cards.iter_mut().enumerate() {
                card.hovered = hovered == Some(i);
            }
        }
        self.repaint_chrome(gfx)
    }

    pub fn repaint_chrome(&mut self, gfx: &Gfx) -> Result<()> {
        let (w_px, h_px) = self.size_px;
        let w_u32 = w_px.max(1) as u32;
        let h_u32 = h_px.max(1) as u32;
        let size = Vector2::new(w_u32 as f32, h_u32 as f32);
        self.root.SetSize(size)?;
        let need_new = self
            .cached_chrome
            .as_ref()
            .is_none_or(|c| c.width != w_u32 || c.height != h_u32);
        if need_new {
            let (surface, brush) = gfx.create_drawing_surface(w_u32, h_u32)?;
            let visual = gfx.compositor.CreateSpriteVisual()?;
            visual.SetBrush(&brush)?;
            visual.SetSize(size)?;
            let children = self.root.Children()?;
            children.RemoveAll()?;
            children.InsertAtTop(&visual)?;
            self.cached_chrome = Some(CachedPreviewChrome {
                width: w_u32,
                height: h_u32,
                surface,
                visual,
            });
        }
        let (cards_snapshot, dpi) = {
            let st = self.state.borrow();
            (st.cards.clone(), st.dpi)
        };
        let icon_ref = self.app_icon.as_deref();
        if let Some(chrome) = &self.cached_chrome {
            chrome.visual.SetSize(size)?;
            gfx.redraw_canvas(&chrome.surface, |canvas| {
                paint_preview_surface(
                    canvas,
                    &cards_snapshot,
                    icon_ref,
                    w_u32 as f32,
                    h_u32 as f32,
                    dpi,
                )
            })?;
        }
        Ok(())
    }

    /// Shows live thumbnails for `windows` beside the bar, at `anchor` (screen pixels).
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        gfx: &Gfx,
        app_id: &str,
        app_icon: Option<Arc<IconImage>>,
        windows: &[TrackedWindow],
        foreground_hwnd: isize,
        anchor: PopupAnchor,
        screen: RECT,
        dpi: f32,
    ) -> Result<()> {
        if windows.is_empty() {
            self.hide();
            return Ok(());
        }
        let was_visible = self.visible && !self.fading_out;
        let max_cards = (((screen.right - screen.left) as f32 / dpi - 24.0) / (CARD_W + CARD_GAP))
            .floor()
            .clamp(1.0, 5.0) as usize;
        let shown = &windows[..windows.len().min(max_cards)];
        let (total_w, total_h) = preview_frame_size_dip(shown.len());
        let w_px = (total_w * dpi).ceil() as i32;
        let h_px = (total_h * dpi).ceil() as i32;

        let (x, y) = anchor.origin(
            w_px,
            h_px,
            (PREVIEW_GAP_ABOVE_BULGE * dpi).round() as i32,
            screen,
        );

        {
            let mut st = self.state.borrow_mut();
            st.dpi = dpi;
            st.hovered_card = None;
        }
        self.app_icon = app_icon;
        self.size_px = (w_px, h_px);

        // Register/update live DWM thumbnails first so we know which cards have
        // a valid live thumbnail vs. needing the large-icon fallback.
        let wanted: Vec<isize> = shown.iter().map(|w| w.hwnd).collect();
        self.thumbs.retain(|hwnd, _| wanted.contains(hwnd));

        let mut card_inputs = Vec::with_capacity(shown.len());
        for win in shown {
            let thumb = self.thumbs.entry(win.hwnd).or_insert_with(|| {
                // SAFETY: Registers a live DWM thumbnail for the window.
                let handle = unsafe { DwmRegisterThumbnail(self.hwnd, HWND(win.hwnd as *mut _)) }
                    .unwrap_or(0);
                let source = if handle != 0 {
                    unsafe { DwmQueryThumbnailSourceSize(handle) }.unwrap_or_default()
                } else {
                    SIZE::default()
                };
                LiveThumb {
                    handle,
                    source,
                    dest: RECT::default(),
                }
            });
            let has_live = thumb.handle != 0 && thumb.source.cx > 0 && thumb.source.cy > 0;
            let win_title = pixel_shell::tracker::title(win.hwnd);
            let title = if win_title.is_empty() {
                app_id.to_owned()
            } else {
                win_title
            };
            card_inputs.push((win.hwnd, title, win.hwnd == foreground_hwnd, has_live));
        }

        let cards = build_card_specs(&card_inputs, None);
        self.state.borrow_mut().cards = cards.clone();
        self.repaint_chrome(gfx)?;

        self.fading_out = false;
        if was_visible {
            self.opacity_anim.set_immediate(1.0);
        } else {
            self.opacity_anim.set_immediate(0.0);
            self.opacity_anim.animate_to(1.0, PREVIEW_FADE_IN_MS);
        }
        let initial_alpha = self.opacity_anim.value.clamp(0.0, 1.0);
        let _ = self.root.SetOpacity(initial_alpha);

        // Position and show popup without stealing focus.
        // SAFETY: Positions and shows our own popup window.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w_px,
                h_px,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }

        let initial_byte = (initial_alpha * 255.0).round() as u8;
        for card in &cards {
            let Some(thumb) = self.thumbs.get_mut(&card.hwnd) else {
                continue;
            };
            if thumb.handle == 0 || thumb.source.cx <= 0 || thumb.source.cy <= 0 {
                continue;
            }
            let (cx, cy, cw, ch) = card.rect;
            let area_x = (cx + THUMB_PAD_X) * dpi;
            let area_y = (cy + HEADER_H) * dpi;
            let area_w = (cw - THUMB_PAD_X * 2.0) * dpi;
            let area_h = (ch - HEADER_H - THUMB_PAD_BOTTOM) * dpi;
            let (dw, dh) = fit_aspect(thumb.source, area_w, area_h);
            let dx = (area_x + (area_w - dw) * 0.5).round() as i32;
            let dy = (area_y + (area_h - dh) * 0.5).round() as i32;
            let dest = RECT {
                left: dx,
                top: dy,
                right: dx + dw.round().max(1.0) as i32,
                bottom: dy + dh.round().max(1.0) as i32,
            };
            thumb.dest = dest;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: dest,
                opacity: initial_byte,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            // SAFETY: Valid DWM thumbnail handle owned by `self.thumbs`.
            unsafe {
                let _ = DwmUpdateThumbnailProperties(thumb.handle, &props);
            }
        }

        self.app_id = Some(app_id.to_owned());
        self.visible = true;
        Ok(())
    }
}

impl Drop for PreviewPopup {
    fn drop(&mut self) {
        self.thumbs.clear();
        // SAFETY: Clear user pointer before destroying our own window.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn fit_aspect(source: SIZE, max_w: f32, max_h: f32) -> (f32, f32) {
    if source.cx <= 0 || source.cy <= 0 {
        return (max_w, max_h);
    }
    let scale = (max_w / source.cx as f32).min(max_h / source.cy as f32);
    (
        (source.cx as f32 * scale).max(1.0),
        (source.cy as f32 * scale).max(1.0),
    )
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with a valid wndproc.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(preview_wndproc),
                hInstance: module.into(),
                lpszClassName: PREVIEW_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn preview_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONUP => {
            // SAFETY: `GWLP_USERDATA` points to `RefCell<PopupCallback>` while the window lives.
            let ptr =
                unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<PopupCallback>;
            if !ptr.is_null()
                && let Ok(state) = unsafe { &*ptr }.try_borrow()
            {
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.dpi;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi;
                for card in &state.cards {
                    let (bx, by, bw, bh) = card.close_rect;
                    if x >= bx && x < bx + bw && y >= by && y < by + bh {
                        launcher::close(&[card.hwnd]);
                        // SAFETY: Notifies host UI thread so `PreviewPopup::hide` runs cleanly.
                        unsafe {
                            let _ = PostMessageW(
                                Some(state.host_hwnd),
                                MSG_PREVIEW_DISMISS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        return LRESULT(0);
                    }
                    let (cx, cy, cw, ch) = card.rect;
                    if x >= cx && x < cx + cw && y >= cy && y < cy + ch {
                        launcher::activate(&[card.hwnd]);
                        // SAFETY: Notifies host UI thread so `PreviewPopup::hide` runs cleanly.
                        unsafe {
                            let _ = PostMessageW(
                                Some(state.host_hwnd),
                                MSG_PREVIEW_DISMISS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                        return LRESULT(0);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // SAFETY: `GWLP_USERDATA` points to `RefCell<PopupCallback>` owned by this UI thread.
            let ptr =
                unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<PopupCallback>;
            if !ptr.is_null()
                && let Ok(mut state) = unsafe { &*ptr }.try_borrow_mut()
            {
                if !state.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: Valid TRACKMOUSEEVENT for our own popup window.
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                        let _ = PostMessageW(
                            Some(state.host_hwnd),
                            MSG_PREVIEW_ENTER,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    state.tracking_leave = true;
                }
                let x = (lparam.0 & 0xFFFF) as i16 as f32 / state.dpi;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi;
                let hovered = state.cards.iter().position(|c| {
                    let (cx, cy, cw, ch) = c.rect;
                    x >= cx && x < cx + cw && y >= cy && y < cy + ch
                });
                if hovered != state.hovered_card {
                    state.hovered_card = hovered;
                    unsafe {
                        let _ = PostMessageW(
                            Some(state.host_hwnd),
                            MSG_PREVIEW_HOVER,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            // SAFETY: `GWLP_USERDATA` points to `RefCell<PopupCallback>` owned by this UI thread.
            let ptr =
                unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<PopupCallback>;
            if !ptr.is_null()
                && let Ok(mut state) = unsafe { &*ptr }.try_borrow_mut()
            {
                state.tracking_leave = false;
                if state.hovered_card.take().is_some() {
                    unsafe {
                        let _ = PostMessageW(
                            Some(state.host_hwnd),
                            MSG_PREVIEW_HOVER,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                // SAFETY: Notifies host UI thread to start the 300 ms leave grace period.
                unsafe {
                    let _ = PostMessageW(
                        Some(state.host_hwnd),
                        MSG_PREVIEW_LEAVE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_window_frame_uses_236x176_8_dip() {
        let (w, h) = preview_frame_size_dip(1);
        assert!((w - 236.0).abs() < 0.01);
        assert!((h - 176.8).abs() < 0.01);

        let (w2, h2) = preview_frame_size_dip(2);
        assert!((w2 - 462.4).abs() < 0.01);
        assert!((h2 - 176.8).abs() < 0.01);
    }

    #[test]
    fn card_highlight_highlights_only_hovered_or_else_active() {
        let specs = build_card_specs(
            &[
                (1, "Ventana 1".into(), true, true),
                (2, "Ventana 2".into(), false, false),
            ],
            Some(1),
        );
        // When card 1 is hovered, active card 0 has no fill and card 1 gets hover fill.
        assert_eq!(card_highlight_color(&specs[0], true), None);
        assert_eq!(
            card_highlight_color(&specs[1], true),
            Some(themed(CARD_HOVER_BG))
        );

        // When no card is hovered, only the active card gets active fill.
        let specs_idle = build_card_specs(
            &[
                (1, "Ventana 1".into(), true, true),
                (2, "Ventana 2".into(), false, false),
            ],
            None,
        );
        assert_eq!(
            card_highlight_color(&specs_idle[0], false),
            Some(themed(CARD_ACTIVE_BG))
        );
        assert_eq!(card_highlight_color(&specs_idle[1], false), None);
        assert!(specs[1].rect.0 > specs[0].rect.0 + specs[0].rect.2);
    }

    #[test]
    fn never_more_than_one_card_is_highlighted() {
        for hovered in [None, Some(0), Some(1), Some(2)] {
            let specs = build_card_specs(
                &[
                    (1, "A".into(), true, true),
                    (2, "B".into(), false, true),
                    (3, "C".into(), false, false),
                ],
                hovered,
            );
            let any_hovered = specs.iter().any(|c| c.hovered);
            let lit: Vec<_> = specs
                .iter()
                .filter_map(|c| card_highlight_color(c, any_hovered))
                .collect();
            assert_eq!(lit.len(), 1, "hovered={hovered:?}");
            // Hover color #2D2D2E wins over the active color #1C1C1D.
            let expected = if hovered.is_some() {
                themed(CARD_HOVER_BG)
            } else {
                themed(CARD_ACTIVE_BG)
            };
            assert_eq!(lit[0], expected);
        }
    }
}
