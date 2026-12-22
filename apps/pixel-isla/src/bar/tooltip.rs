//! Custom dark-pill hover tooltips for the bottom bar.

use anyhow::Result;
use pixel_shell::status::{Network, Volume};

use super::anchor::PopupAnchor;
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionDrawingSurface, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, RegisterClassW, SW_HIDE,
            SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetWindowPos, ShowWindow, WNDCLASSW,
            WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::gfx::themed;
use crate::{
    gfx::{Canvas, Gfx, TextStyle},
    strings::Strings,
};

const TOOLTIP_CLASS: PCWSTR = w!("PixelIsla.BarTooltip");

/// Dark-pill tooltip metrics in DIPs (27.2 DIP tall capsule, #1C1C1E opaque, no border).
pub const TOOLTIP_RADIUS: f32 = 14.0;
pub const TOOLTIP_PAD_X: f32 = 11.5;
pub const TOOLTIP_PAD_Y: f32 = 5.2;
pub const TOOLTIP_FONT_SIZE: f32 = 12.5;
pub const TOOLTIP_GAP_ABOVE_BAR: f32 = 8.0;
pub const TOOLTIP_MAX_W: f32 = 320.0;

const TIP_BG: Color = Color {
    A: 255,
    R: 28,
    G: 28,
    B: 30,
};
const TIP_TEXT: Color = Color {
    A: 255,
    R: 243,
    G: 243,
    B: 243,
};

/// Formats the combined network + volume tooltip (e.g. «Ethernet · Volumen 34 %»).
#[must_use]
pub fn format_quick_settings_tooltip(network: Network, volume: Volume, t: &Strings) -> String {
    let net_label = match network {
        Network::Ethernet => t.bar_tip_ethernet,
        Network::Wifi { .. } => t.bar_tip_wifi,
        Network::Offline => t.bar_tip_offline,
    };
    let vol_label = if volume.muted {
        t.island_muted.to_owned()
    } else {
        format!("{} {} %", t.bar_tip_volume, volume.percent)
    };
    format!("{net_label} · {vol_label}")
}

/// Formats the media tooltip from title and artist.
#[must_use]
pub fn format_media_tooltip(title: &str, artist: &str) -> String {
    let title = title.trim();
    let artist = artist.trim();
    if artist.is_empty() {
        title.to_owned()
    } else if title.is_empty() {
        artist.to_owned()
    } else {
        format!("{title} – {artist}")
    }
}

fn tooltip_text_style(dpi: f32) -> TextStyle {
    TextStyle {
        size: TOOLTIP_FONT_SIZE * dpi,
        bold: true,
        mono: false,
        color: themed(TIP_TEXT),
    }
}

/// Measures the capsule dimensions `(width_px, height_px)` for `text` at `dpi`
/// via DirectWrite without allocating a scratch drawing surface.
#[must_use]
pub fn measure_tooltip_size(gfx: &Gfx, text: &str, dpi: f32) -> (f32, f32) {
    let style = tooltip_text_style(dpi);
    let measured = gfx
        .measure_text(text.trim(), style, TOOLTIP_MAX_W * dpi)
        .unwrap_or((80.0 * dpi, 16.0 * dpi));
    let w = (measured.0 + TOOLTIP_PAD_X * 2.0 * dpi)
        .ceil()
        .max(24.0 * dpi);
    let h = (measured.1 + TOOLTIP_PAD_Y * 2.0 * dpi)
        .ceil()
        .max((27.2 * dpi).round());
    (w, h)
}

/// Paints a dark-pill capsule tooltip centered in `(width_px, height_px)` (no border).
pub fn paint_tooltip(
    canvas: &Canvas<'_>,
    text: &str,
    width_px: f32,
    height_px: f32,
    dpi: f32,
) -> Result<()> {
    let radius = (TOOLTIP_RADIUS * dpi).min(height_px * 0.5);
    canvas.fill_panel(0.0, 0.0, width_px, height_px, radius, dpi, themed(TIP_BG))?;

    let style = tooltip_text_style(dpi);
    let max_w = (width_px - TOOLTIP_PAD_X * 2.0 * dpi).max(16.0);
    let (tw, th) = canvas.measure(text, style, max_w)?;
    canvas.text(
        text,
        style,
        (width_px - tw) * 0.5,
        (height_px - th) * 0.5,
        max_w,
    )?;
    Ok(())
}

struct CachedTooltipChrome {
    width: u32,
    height: u32,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
}

/// Click-through floating tooltip window for bar buttons.
pub struct TooltipPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    cached_chrome: Option<CachedTooltipChrome>,
    visible: bool,
    last_text: String,
}

impl TooltipPopup {
    pub fn new(gfx: &Gfx) -> Result<Self> {
        register_class();
        // SAFETY: Lightweight click-through popup owned by this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOREDIRECTIONBITMAP,
                TOOLTIP_CLASS,
                w!("Pixel Isla Tooltip"),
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
        Ok(Self {
            hwnd,
            _target: target,
            root,
            cached_chrome: None,
            visible: false,
            last_text: String::new(),
        })
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.last_text.clear();
        // SAFETY: Hides our own tooltip window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Shows a dark-pill tooltip beside the bar (above a bottom bar, centred on the
    /// icon) with `8` DIP between it and the bar edge in `anchor`.
    pub fn show(
        &mut self,
        gfx: &Gfx,
        text: &str,
        anchor: PopupAnchor,
        screen: RECT,
        dpi: f32,
    ) -> Result<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.hide();
            return Ok(());
        }
        let (w_f, h_f) = measure_tooltip_size(gfx, trimmed, dpi);
        let w_px = w_f as i32;
        let h_px = h_f as i32;
        let w_u32 = w_px.max(1) as u32;
        let h_u32 = h_px.max(1) as u32;

        let (x, y) = anchor.origin(
            w_px,
            h_px,
            (TOOLTIP_GAP_ABOVE_BAR * dpi).round() as i32,
            screen,
        );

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
            self.cached_chrome = Some(CachedTooltipChrome {
                width: w_u32,
                height: h_u32,
                surface,
                visual,
            });
        }
        if let Some(chrome) = &self.cached_chrome {
            chrome.visual.SetSize(size)?;
            gfx.redraw_canvas(&chrome.surface, |canvas| {
                paint_tooltip(canvas, trimmed, w_u32 as f32, h_u32 as f32, dpi)
            })?;
        }

        // SAFETY: Positions and shows our own click-through popup without stealing focus.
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
        self.visible = true;
        self.last_text = trimmed.to_owned();
        Ok(())
    }
}

impl Drop for TooltipPopup {
    fn drop(&mut self) {
        // SAFETY: Destroys our own tooltip window.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with default wndproc.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(tooltip_wndproc),
                hInstance: module.into(),
                lpszClassName: TOOLTIP_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn tooltip_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Standard default window procedure for a non-interactive tooltip.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use pixel_config::Language;

    use super::*;
    use crate::strings;

    #[test]
    fn quick_settings_tooltip_formats_network_and_volume() {
        let es = strings::text_in(Language::Es);
        assert_eq!(
            format_quick_settings_tooltip(
                Network::Ethernet,
                Volume {
                    muted: false,
                    level: 2,
                    percent: 34,
                },
                es,
            ),
            "Ethernet · Volumen 34 %"
        );
        assert_eq!(
            format_quick_settings_tooltip(
                Network::Offline,
                Volume {
                    muted: true,
                    level: 0,
                    percent: 0,
                },
                es,
            ),
            "Sin conexión · Silencio"
        );
    }

    #[test]
    fn media_tooltip_joins_title_and_artist() {
        assert_eq!(
            format_media_tooltip("Antes de Perderte", "Duki"),
            "Antes de Perderte – Duki"
        );
        assert_eq!(format_media_tooltip("Solo título", ""), "Solo título");
    }
}
