//! Detail popup card for bar widgets (AI limits & weather), styled like the
//! window preview popups and anchored centered above the clicked widget.

use std::cell::RefCell;

use anyhow::Result;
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
            Common::{
                D2D_RECT_F, D2D_SIZE_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
                D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
            },
            D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND,
            D2D1_ELLIPSE, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
            D2D1_SWEEP_DIRECTION_CLOCKWISE, ID2D1DeviceContext, ID2D1StrokeStyle,
        },
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
            HWND_TOPMOST, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE,
            SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos,
            ShowWindow, WM_APP, WM_KEYDOWN, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
    core::{Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use super::anchor::PopupAnchor;
use crate::gfx::themed;
use crate::{
    bar::{
        menu::MouseHook,
        weather::{Condition, Forecast},
    },
    gfx::{Canvas, Gfx, TextStyle},
    usage::{self, Level, Provider},
};

const CARD_CLASS: PCWSTR = w!("PixelIsla.BarWidgetCard");
pub const MSG_WIDGET_CARD_CLOSE: u32 = WM_APP + 30;

pub const CARD_GAP_ABOVE_BAR: f32 = 10.0;
const CARD_RADIUS: f32 = 18.0;
const LIMITS_CARD_W: f32 = 360.0;
const WEATHER_CARD_W: f32 = 244.0;

const CARD_BG: Color = Color {
    A: 255,
    R: 11,
    G: 11,
    B: 12,
};
const CARD_BORDER: Color = Color {
    A: 255,
    R: 41,
    G: 41,
    B: 43,
};
const CARD_DIVIDER: Color = Color {
    A: 255,
    R: 31,
    G: 31,
    B: 33,
};
const TEXT_PRIMARY: Color = Color {
    A: 255,
    R: 255,
    G: 255,
    B: 255,
};
const TEXT_MUTED: Color = Color {
    A: 255,
    R: 156,
    G: 156,
    B: 160,
};
const TRACK_BG: Color = Color {
    A: 36,
    R: 255,
    G: 255,
    B: 255,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WidgetCardKind {
    Limits,
    Weather,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarLimitRow {
    pub label: String,
    pub percent: Option<u8>,
    pub reset: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarLimitItem {
    pub provider: Provider,
    pub name: &'static str,
    pub percent_5h: Option<u8>,
    pub reset_5h_short: Option<String>,
    pub age_label: String,
    pub card_rows: Vec<BarLimitRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarLimitsData {
    /// Active providers shown as rings inside the bar (0..=3).
    pub bar_items: Vec<BarLimitItem>,
    /// All three subscriptions (Claude, Codex, Antigravity) shown in the detail card.
    pub card_items: Vec<BarLimitItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarWeatherData {
    pub forecast: Option<Forecast>,
    pub city_configured: bool,
    pub loading: bool,
    pub fahrenheit: bool,
}

/// Formats a Celsius temperature for the bar widget and card (respecting °F).
#[must_use]
pub fn format_bar_temp(celsius: i16, fahrenheit: bool) -> String {
    pixel_core::island::widgets::format_temp(f32::from(celsius), fahrenheit)
}

/// Formats a compact daily high/low range (`15°/6°` in °C, `59°/43°` in °F).
#[must_use]
pub fn format_bar_range(max_c: i16, min_c: i16, fahrenheit: bool) -> String {
    if fahrenheit {
        let hi = (f32::from(max_c) * 9.0 / 5.0 + 32.0).round() as i32;
        let lo = (f32::from(min_c) * 9.0 / 5.0 + 32.0).round() as i32;
        format!("{hi}°/{lo}°")
    } else {
        format!("{max_c}°/{min_c}°")
    }
}

/// Pure state machine for opening, toggling, switching and closing the detail card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CardState {
    open: Option<WidgetCardKind>,
}

impl CardState {
    #[must_use]
    pub fn open_kind(&self) -> Option<WidgetCardKind> {
        self.open
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Toggles `kind`: opens it if closed or another kind was open; closes it if already open.
    #[cfg(test)]
    pub fn toggle(&mut self, kind: WidgetCardKind) -> Option<WidgetCardKind> {
        if self.open == Some(kind) {
            self.open = None;
        } else {
            self.open = Some(kind);
        }
        self.open
    }

    /// Closes the card. Returns `true` if a card was open.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some()
    }
}

/// Color for a usage percentage matching the top island (`white` / `amber >=80%` / `red >=95%`).
#[must_use]
pub fn level_color(percent: Option<u8>) -> Color {
    match percent.map(usage::level) {
        None => themed(TEXT_MUTED),
        Some(Level::Normal) => themed(TEXT_PRIMARY),
        Some(Level::Warn) => Color {
            A: 255,
            R: 255,
            G: 194,
            B: 71,
        },
        Some(Level::Critical) => Color {
            A: 255,
            R: 255,
            G: 100,
            B: 82,
        },
    }
}

fn color_f(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(c.R) / 255.0,
        g: f32::from(c.G) / 255.0,
        b: f32::from(c.B) / 255.0,
        a: f32::from(c.A) / 255.0,
    }
}

fn round_stroke(dc: &ID2D1DeviceContext) -> Result<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        ..Default::default()
    };
    // SAFETY: Creates an immutable Direct2D stroke style on the factory of `dc`.
    unsafe {
        let factory = dc.GetFactory()?;
        Ok(factory.CreateStrokeStyle(&props, None)?)
    }
}

/// Paints a 30-DIP-style circular usage ring centered at `(cx, cy)` with `diameter` in px,
/// drawing the provider logo inside. When `percent` is `None`, draws an unlit ring.
#[allow(clippy::too_many_arguments)]
pub fn paint_limit_ring(
    canvas: &Canvas<'_>,
    provider: Provider,
    percent: Option<u8>,
    cx: f32,
    cy: f32,
    diameter: f32,
    stroke_w: f32,
    transparent_bar: bool,
) -> Result<()> {
    let radius = (diameter - stroke_w) * 0.5;
    let dc = canvas.dc();
    let track = Color {
        A: if transparent_bar { 96 } else { 44 },
        R: 255,
        G: 255,
        B: 255,
    };

    // SAFETY: Brushes and geometries live strictly within the draw calls.
    unsafe {
        let track_brush = dc.CreateSolidColorBrush(&color_f(track), None)?;
        let ellipse = D2D1_ELLIPSE {
            point: Vector2::new(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        dc.DrawEllipse(&ellipse, &track_brush, stroke_w, None);

        if let Some(pct) = percent {
            let frac = (f32::from(pct.min(100))) / 100.0;
            if frac > 0.005 {
                let val_color = level_color(Some(pct));
                let val_brush = dc.CreateSolidColorBrush(&color_f(val_color), None)?;
                if frac >= 0.995 {
                    dc.DrawEllipse(&ellipse, &val_brush, stroke_w, None);
                } else {
                    let start_angle = -std::f32::consts::FRAC_PI_2;
                    let sweep = frac * std::f32::consts::TAU;
                    let end_angle = start_angle + sweep;
                    let sx = cx + radius * start_angle.cos();
                    let sy = cy + radius * start_angle.sin();
                    let ex = cx + radius * end_angle.cos();
                    let ey = cy + radius * end_angle.sin();

                    let factory = dc.GetFactory()?;
                    let geo = factory.CreatePathGeometry()?;
                    let sink = geo.Open()?;
                    sink.BeginFigure(Vector2::new(sx, sy), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: Vector2::new(ex, ey),
                        size: D2D_SIZE_F {
                            width: radius,
                            height: radius,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: if sweep > std::f32::consts::PI {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()?;
                    let style = round_stroke(dc)?;
                    dc.DrawGeometry(&geo, &val_brush, stroke_w, &style);
                }
            }
        }
    }

    // Provider logo centered inside the ring (~44% of diameter, e.g. 13 DIP in a 30 DIP ring).
    let logo_size = diameter * 0.44;
    if let Some(logo) = usage::logo(provider) {
        canvas.image(
            logo,
            cx - logo_size * 0.5,
            cy - logo_size * 0.5,
            logo_size,
            logo_size,
            0.0,
        )?;
    }
    Ok(())
}

/// Paints a crisp Direct2D weather icon inside the square `(x, y, size, size)`.
pub fn paint_weather_icon(
    canvas: &Canvas<'_>,
    condition: Option<Condition>,
    is_day: bool,
    x: f32,
    y: f32,
    size: f32,
) -> Result<()> {
    let dc = canvas.dc();
    let s = size / 24.0;
    let sun_color = Color {
        A: 255,
        R: 255,
        G: 214,
        B: 107,
    };
    let cloud_color = if condition.is_some() {
        themed(TEXT_PRIMARY)
    } else {
        Color {
            A: 110,
            R: 255,
            G: 255,
            B: 255,
        }
    };
    let rain_color = Color {
        A: 255,
        R: 108,
        G: 192,
        B: 255,
    };
    let snow_color = Color {
        A: 255,
        R: 216,
        G: 240,
        B: 255,
    };

    // Helper: draw a fluffy cloud centered around `(cx, cy)` with width scale `sc`.
    let draw_cloud = |cx: f32, cy: f32, sc: f32, col: Color| -> Result<()> {
        // SAFETY: Brush is scoped to the draw calls.
        unsafe {
            let brush = dc.CreateSolidColorBrush(&color_f(col), None)?;
            // Base rounded bar
            let base_w = 13.5 * sc;
            let base_h = 5.8 * sc;
            let base = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - base_w * 0.5,
                    top: cy - base_h * 0.2,
                    right: cx + base_w * 0.5,
                    bottom: cy + base_h * 0.8,
                },
                radiusX: base_h * 0.5,
                radiusY: base_h * 0.5,
            };
            dc.FillRoundedRectangle(&base, &brush);
            // Left bump
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(cx - 2.8 * sc, cy - 0.8 * sc),
                    radiusX: 3.4 * sc,
                    radiusY: 3.4 * sc,
                },
                &brush,
            );
            // Center-right larger bump
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(cx + 1.5 * sc, cy - 2.0 * sc),
                    radiusX: 4.3 * sc,
                    radiusY: 4.3 * sc,
                },
                &brush,
            );
        }
        Ok(())
    };

    let draw_sun = |cx: f32, cy: f32, r: f32, rays: bool| -> Result<()> {
        // SAFETY: Brush and stroke live within this block.
        unsafe {
            let brush = dc.CreateSolidColorBrush(&color_f(sun_color), None)?;
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2::new(cx, cy),
                    radiusX: r,
                    radiusY: r,
                },
                &brush,
            );
            if rays {
                let style = round_stroke(dc)?;
                let stroke = (1.8 * s).max(1.0);
                for i in 0..8 {
                    let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                    let r0 = r + 2.2 * s;
                    let r1 = r + 4.4 * s;
                    dc.DrawLine(
                        Vector2::new(cx + r0 * angle.cos(), cy + r0 * angle.sin()),
                        Vector2::new(cx + r1 * angle.cos(), cy + r1 * angle.sin()),
                        &brush,
                        stroke,
                        &style,
                    );
                }
            }
        }
        Ok(())
    };

    let draw_moon = |cx: f32, cy: f32, r: f32| -> Result<()> {
        // Crescent moon via filled arc + inner cutout using path geometry.
        // SAFETY: Direct2D resources scoped to this block.
        unsafe {
            let brush = dc.CreateSolidColorBrush(&color_f(sun_color), None)?;
            let factory = dc.GetFactory()?;
            let geo = factory.CreatePathGeometry()?;
            let sink = geo.Open()?;
            let top = Vector2::new(cx + r * 0.25, cy - r * 0.95);
            let bot = Vector2::new(cx + r * 0.9, cy + r * 0.45);
            sink.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: bot,
                size: D2D_SIZE_F {
                    width: r,
                    height: r,
                },
                rotationAngle: 0.0,
                sweepDirection:
                    windows::Win32::Graphics::Direct2D::D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_LARGE,
            });
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: top,
                size: D2D_SIZE_F {
                    width: r * 0.82,
                    height: r * 0.82,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            dc.FillGeometry(&geo, &brush, None);
        }
        Ok(())
    };

    match condition {
        Some(Condition::Clear) if is_day => {
            draw_sun(x + 12.0 * s, y + 12.0 * s, 4.5 * s, true)?;
        }
        Some(Condition::Clear) => {
            draw_moon(x + 12.0 * s, y + 12.0 * s, 5.8 * s)?;
        }
        Some(Condition::Cloudy) => {
            if is_day {
                draw_sun(x + 16.2 * s, y + 8.0 * s, 3.6 * s, false)?;
            } else {
                draw_moon(x + 16.5 * s, y + 7.5 * s, 4.4 * s)?;
            }
            draw_cloud(x + 11.4 * s, y + 14.5 * s, s, cloud_color)?;
        }
        Some(Condition::Rain) => {
            draw_cloud(x + 12.0 * s, y + 10.6 * s, s, cloud_color)?;
            unsafe {
                let brush = dc.CreateSolidColorBrush(&color_f(rain_color), None)?;
                let style = round_stroke(dc)?;
                let stroke = (1.8 * s).max(1.0);
                for dx in [8.2_f32, 12.2, 16.2] {
                    dc.DrawLine(
                        Vector2::new(x + dx * s, y + 17.5 * s),
                        Vector2::new(x + (dx - 1.0) * s, y + 20.5 * s),
                        &brush,
                        stroke,
                        &style,
                    );
                }
            }
        }
        Some(Condition::Snow) => {
            draw_cloud(x + 12.0 * s, y + 10.6 * s, s, cloud_color)?;
            unsafe {
                let brush = dc.CreateSolidColorBrush(&color_f(snow_color), None)?;
                for dx in [8.0_f32, 12.0, 16.0] {
                    dc.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: Vector2::new(x + dx * s, y + 19.0 * s),
                            radiusX: 1.3 * s,
                            radiusY: 1.3 * s,
                        },
                        &brush,
                    );
                }
            }
        }
        Some(Condition::Thunderstorm) => {
            draw_cloud(x + 12.0 * s, y + 10.0 * s, s, cloud_color)?;
            unsafe {
                let brush = dc.CreateSolidColorBrush(&color_f(sun_color), None)?;
                let style = round_stroke(dc)?;
                let stroke = (1.8 * s).max(1.0);
                dc.DrawLine(
                    Vector2::new(x + 13.0 * s, y + 15.2 * s),
                    Vector2::new(x + 10.6 * s, y + 18.6 * s),
                    &brush,
                    stroke,
                    &style,
                );
                dc.DrawLine(
                    Vector2::new(x + 10.6 * s, y + 18.6 * s),
                    Vector2::new(x + 13.6 * s, y + 18.6 * s),
                    &brush,
                    stroke,
                    &style,
                );
                dc.DrawLine(
                    Vector2::new(x + 13.6 * s, y + 18.6 * s),
                    Vector2::new(x + 11.2 * s, y + 22.0 * s),
                    &brush,
                    stroke,
                    &style,
                );
            }
        }
        Some(Condition::Fog) => {
            draw_cloud(x + 12.0 * s, y + 10.6 * s, s, cloud_color)?;
            unsafe {
                let fog = Color {
                    A: 180,
                    R: 220,
                    G: 224,
                    B: 230,
                };
                let brush = dc.CreateSolidColorBrush(&color_f(fog), None)?;
                let style = round_stroke(dc)?;
                let stroke = (1.6 * s).max(1.0);
                dc.DrawLine(
                    Vector2::new(x + 6.5 * s, y + 17.8 * s),
                    Vector2::new(x + 17.5 * s, y + 17.8 * s),
                    &brush,
                    stroke,
                    &style,
                );
                dc.DrawLine(
                    Vector2::new(x + 8.5 * s, y + 20.6 * s),
                    Vector2::new(x + 15.5 * s, y + 20.6 * s),
                    &brush,
                    stroke,
                    &style,
                );
            }
        }
        None => {
            draw_cloud(x + 12.0 * s, y + 13.0 * s, s, cloud_color)?;
        }
    }
    Ok(())
}

/// Computes the detail card size `(width_dip, height_dip)` for `kind`.
#[must_use]
pub fn card_size_dip(kind: WidgetCardKind, limits: &BarLimitsData) -> (f32, f32) {
    match kind {
        WidgetCardKind::Limits => {
            let body_h: f32 = if limits.card_items.is_empty() {
                72.0
            } else {
                limits
                    .card_items
                    .iter()
                    .map(|item| 30.0 + (item.card_rows.len().max(1) as f32) * 21.0)
                    .sum()
            };
            let h = 34.0 + body_h + 10.0;
            (LIMITS_CARD_W, h)
        }
        WidgetCardKind::Weather => (WEATHER_CARD_W, 146.0),
    }
}

fn paint_card_frame(canvas: &Canvas<'_>, w_px: f32, h_px: f32, dpi: f32) -> Result<()> {
    let radius = CARD_RADIUS * dpi;
    canvas.fill_panel(0.0, 0.0, w_px, h_px, radius, dpi, themed(CARD_BG))?;
    let stroke = (1.0 * dpi).max(1.0);
    let border_rect = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: stroke * 0.5,
            top: stroke * 0.5,
            right: w_px - stroke * 0.5,
            bottom: h_px - stroke * 0.5,
        },
        radiusX: (radius - stroke * 0.5).max(0.0),
        radiusY: (radius - stroke * 0.5).max(0.0),
    };
    // SAFETY: Direct2D brush scoped to this draw call.
    unsafe {
        let brush = canvas
            .dc()
            .CreateSolidColorBrush(&color_f(themed(CARD_BORDER)), None)?;
        canvas
            .dc()
            .DrawRoundedRectangle(&border_rect, &brush, stroke, None);
    }
    Ok(())
}

/// Paints the AI limits detail card (proposal C card) onto `canvas`.
pub fn paint_limits_card(
    canvas: &Canvas<'_>,
    data: &BarLimitsData,
    w_dip: f32,
    h_dip: f32,
    dpi: f32,
) -> Result<()> {
    let px = |d: f32| d * dpi;
    paint_card_frame(canvas, px(w_dip), px(h_dip), dpi)?;

    let t = crate::strings::text();
    let pad_x = 16.0;
    let header_style = TextStyle {
        size: px(11.5),
        bold: true,
        mono: false,
        color: themed(TEXT_MUTED),
    };
    let age_style = TextStyle {
        size: px(11.0),
        bold: false,
        mono: false,
        color: themed(TEXT_MUTED),
    };
    canvas.text(
        t.bar_limits_title,
        header_style,
        px(pad_x),
        px(13.0),
        px(w_dip - pad_x * 2.0),
    )?;

    let mut y = 34.0;
    for item in &data.card_items {
        // Divider line
        canvas.fill_rounded(
            px(pad_x),
            px(y),
            px(w_dip - pad_x * 2.0),
            px(1.0).max(1.0),
            0.0,
            themed(CARD_DIVIDER),
        )?;
        y += 8.0;

        // Provider logo + name (left) and per-subscription reading age (right).
        let logo_sz = 15.0;
        let mut name_x = pad_x;
        if let Some(logo) = usage::logo(item.provider) {
            canvas.image(logo, px(pad_x), px(y + 1.0), px(logo_sz), px(logo_sz), 0.0)?;
            name_x += logo_sz + 7.0;
        }
        let name_style = TextStyle {
            size: px(13.5),
            bold: true,
            mono: false,
            color: themed(TEXT_PRIMARY),
        };
        canvas.text(item.name, name_style, px(name_x), px(y), px(170.0))?;
        if !item.age_label.is_empty() {
            let (aw, _) = canvas.measure(&item.age_label, age_style, px(130.0))?;
            canvas.text(
                &item.age_label,
                age_style,
                px(w_dip - pad_x) - aw,
                px(y + 1.5),
                px(130.0),
            )?;
        }
        y += 22.0;

        for row in &item.card_rows {
            paint_limit_row(
                canvas,
                &row.label,
                row.percent,
                row.reset.as_deref(),
                pad_x,
                y,
                w_dip - pad_x * 2.0,
                dpi,
            )?;
            y += 21.0;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paint_limit_row(
    canvas: &Canvas<'_>,
    label: &str,
    percent: Option<u8>,
    reset: Option<&str>,
    x_dip: f32,
    y_dip: f32,
    row_w_dip: f32,
    dpi: f32,
) -> Result<()> {
    let px = |d: f32| d * dpi;
    let label_w = 44.0;
    let pct_w = 42.0;
    let reset_w = 96.0;
    let gap = 8.0;
    let bar_w = (row_w_dip - label_w - pct_w - reset_w - gap * 3.0).max(40.0);

    let lbl_style = TextStyle {
        size: px(11.5),
        bold: false,
        mono: false,
        color: themed(TEXT_MUTED),
    };
    canvas.text(label, lbl_style, px(x_dip), px(y_dip + 2.0), px(label_w))?;

    let bar_x = x_dip + label_w + gap;
    let bar_y = y_dip + 8.0;
    let bar_h = 4.0;
    canvas.fill_rounded(
        px(bar_x),
        px(bar_y),
        px(bar_w),
        px(bar_h),
        px(2.0),
        themed(TRACK_BG),
    )?;
    if let Some(pct) = percent {
        let fill_w = (bar_w * f32::from(pct.min(100)) / 100.0).max(if pct > 0 { 4.0 } else { 0.0 });
        if fill_w > 0.0 {
            canvas.fill_rounded(
                px(bar_x),
                px(bar_y),
                px(fill_w),
                px(bar_h),
                px(2.0),
                level_color(Some(pct)),
            )?;
        }
    }

    let pct_text = match percent {
        Some(p) => format!("{p} %"),
        None => "—".to_owned(),
    };
    let pct_style = TextStyle {
        size: px(12.0),
        bold: true,
        mono: false,
        color: level_color(percent),
    };
    let pct_right = bar_x + bar_w + gap + pct_w;
    let (pw, _) = canvas.measure(&pct_text, pct_style, px(pct_w))?;
    canvas.text(
        &pct_text,
        pct_style,
        px(pct_right) - pw,
        px(y_dip + 1.5),
        px(pct_w),
    )?;

    let reset_text = reset.unwrap_or("—");
    let reset_style = TextStyle {
        size: px(11.0),
        bold: false,
        mono: false,
        color: themed(TEXT_MUTED),
    };
    let reset_right = x_dip + row_w_dip;
    let (rw, _) = canvas.measure(reset_text, reset_style, px(reset_w))?;
    canvas.text(
        reset_text,
        reset_style,
        px(reset_right) - rw,
        px(y_dip + 2.0),
        px(reset_w),
    )?;
    Ok(())
}

/// Paints the weather detail card (proposal C card) onto `canvas`.
pub fn paint_weather_card(
    canvas: &Canvas<'_>,
    data: &BarWeatherData,
    w_dip: f32,
    h_dip: f32,
    dpi: f32,
) -> Result<()> {
    let px = |d: f32| d * dpi;
    paint_card_frame(canvas, px(w_dip), px(h_dip), dpi)?;

    let t = crate::strings::text();
    let pad_x = 16.0;
    let pad_top = 14.0;

    if let Some(f) = &data.forecast {
        paint_weather_icon(
            canvas,
            f.condition,
            f.is_day,
            px(pad_x),
            px(pad_top),
            px(44.0),
        )?;
        let temp_str = format_bar_temp(f.temperature, data.fahrenheit);
        let temp_style = TextStyle {
            size: px(32.0),
            bold: false,
            mono: false,
            color: themed(TEXT_PRIMARY),
        };
        canvas.text(
            &temp_str,
            temp_style,
            px(pad_x + 54.0),
            px(pad_top - 4.0),
            px(150.0),
        )?;

        let desc = match f.condition {
            Some(c) => format!("{} · {}", f.city, c.label(t)),
            None => f.city.clone(),
        };
        let sub_style = TextStyle {
            size: px(11.5),
            bold: false,
            mono: false,
            color: Color {
                A: 255,
                R: 201,
                G: 201,
                B: 204,
            },
        };
        canvas.text(
            &desc,
            sub_style,
            px(pad_x + 54.0),
            px(pad_top + 33.0),
            px(w_dip - pad_x * 2.0 - 54.0),
        )?;

        // Divider
        let div_y = 70.0;
        canvas.fill_rounded(
            px(pad_x),
            px(div_y),
            px(w_dip - pad_x * 2.0),
            px(1.0).max(1.0),
            0.0,
            themed(CARD_DIVIDER),
        )?;

        // 4-day forecast grid
        let col_count = f.days.len().min(4);
        if col_count > 0 {
            let col_w = (w_dip - pad_x * 2.0) / 4.0;
            let day_style = TextStyle {
                size: px(11.0),
                bold: false,
                mono: false,
                color: themed(TEXT_MUTED),
            };
            let hi_lo_style = TextStyle {
                size: px(11.5),
                bold: true,
                mono: false,
                color: themed(TEXT_PRIMARY),
            };
            for (i, day) in f.days.iter().take(4).enumerate() {
                let col_x = pad_x + (i as f32) * col_w;
                let col_cx = col_x + col_w * 0.5;
                let wd = day.weekday_short(t);
                let (ww, _) = canvas.measure(wd, day_style, px(col_w))?;
                canvas.text(
                    wd,
                    day_style,
                    px(col_cx) - ww * 0.5,
                    px(div_y + 9.0),
                    px(col_w),
                )?;

                paint_weather_icon(
                    canvas,
                    day.condition,
                    true,
                    px(col_cx - 11.0),
                    px(div_y + 25.0),
                    px(22.0),
                )?;

                let range = format_bar_range(day.max, day.min, data.fahrenheit);
                let (rw, _) = canvas.measure(&range, hi_lo_style, px(col_w + 4.0))?;
                canvas.text(
                    &range,
                    hi_lo_style,
                    px(col_cx) - rw * 0.5,
                    px(div_y + 50.0),
                    px(col_w + 4.0),
                )?;
            }
        }
    } else {
        paint_weather_icon(canvas, None, true, px(pad_x), px(pad_top), px(44.0))?;
        let dash_style = TextStyle {
            size: px(32.0),
            bold: false,
            mono: false,
            color: themed(TEXT_MUTED),
        };
        canvas.text(
            "—",
            dash_style,
            px(pad_x + 54.0),
            px(pad_top - 2.0),
            px(150.0),
        )?;
        let hint = if !data.city_configured {
            t.bar_weather_no_city
        } else if data.loading {
            t.bar_weather_loading
        } else {
            t.bar_weather_no_data
        };
        let hint_style = TextStyle {
            size: px(12.0),
            bold: false,
            mono: false,
            color: themed(TEXT_MUTED),
        };
        canvas.text(
            hint,
            hint_style,
            px(pad_x),
            px(86.0),
            px(w_dip - pad_x * 2.0),
        )?;
    }
    Ok(())
}

struct CachedCardSurface {
    width: u32,
    height: u32,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
}

struct CardCallback {
    host_hwnd: HWND,
}

/// Topmost DirectComposition popup window for widget detail cards.
pub struct WidgetCardPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    cached: Option<CachedCardSurface>,
    _state: Box<RefCell<CardCallback>>,
    mouse_hook: Option<MouseHook>,
    card_state: CardState,
    rect: RECT,
}

impl WidgetCardPopup {
    pub fn new(gfx: &Gfx, host_hwnd: HWND) -> Result<Self> {
        register_class();
        // SAFETY: Lightweight topmost popup window on this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                CARD_CLASS,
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
        // SAFETY: `hwnd` is a live window on the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let state = Box::new(RefCell::new(CardCallback { host_hwnd }));
        // SAFETY: Pointer cleared in `Drop` before `DestroyWindow`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *state) as isize);
        }
        Ok(Self {
            hwnd,
            _target: target,
            root,
            cached: None,
            _state: state,
            mouse_hook: None,
            card_state: CardState::default(),
            rect: RECT::default(),
        })
    }

    #[must_use]
    pub fn open_kind(&self) -> Option<WidgetCardKind> {
        self.card_state.open_kind()
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.card_state.is_open()
    }

    pub fn hide(&mut self) {
        self.mouse_hook = None;
        if !self.card_state.close() {
            return;
        }
        // SAFETY: Hides our own popup window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        gfx: &Gfx,
        kind: WidgetCardKind,
        limits: &BarLimitsData,
        weather: &BarWeatherData,
        anchor: PopupAnchor,
        screen: RECT,
        dpi: f32,
    ) -> Result<()> {
        let (w_dip, h_dip) = card_size_dip(kind, limits);
        let w_px = (w_dip * dpi).ceil().max(1.0) as i32;
        let h_px = (h_dip * dpi).ceil().max(1.0) as i32;
        let gap_px = (CARD_GAP_ABOVE_BAR * dpi).round() as i32;

        let (x, y) = anchor.origin(w_px, h_px, gap_px, screen);
        self.repaint_surface(
            gfx,
            kind,
            limits,
            weather,
            w_dip,
            h_dip,
            w_px as u32,
            h_px as u32,
            dpi,
        )?;
        self.rect = RECT {
            left: x,
            top: y,
            right: x + w_px,
            bottom: y + h_px,
        };
        self.card_state = CardState { open: Some(kind) };

        // SAFETY: Positions and shows our own non-activating popup window.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w_px,
                h_px,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        let host = self._state.borrow().host_hwnd;
        self.mouse_hook = None;
        self.mouse_hook =
            MouseHook::install(host, [x, y, x + w_px, y + h_px], MSG_WIDGET_CARD_CLOSE);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn repaint_surface(
        &mut self,
        gfx: &Gfx,
        kind: WidgetCardKind,
        limits: &BarLimitsData,
        weather: &BarWeatherData,
        w_dip: f32,
        h_dip: f32,
        w_px: u32,
        h_px: u32,
        dpi: f32,
    ) -> Result<()> {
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
            self.cached = Some(CachedCardSurface {
                width: w_px,
                height: h_px,
                surface,
                visual,
            });
        }
        if let Some(c) = &self.cached {
            c.visual.SetSize(size)?;
            gfx.redraw_canvas(&c.surface, |canvas| match kind {
                WidgetCardKind::Limits => paint_limits_card(canvas, limits, w_dip, h_dip, dpi),
                WidgetCardKind::Weather => paint_weather_card(canvas, weather, w_dip, h_dip, dpi),
            })?;
        }
        Ok(())
    }
}

impl Drop for WidgetCardPopup {
    fn drop(&mut self) {
        self.mouse_hook = None;
        // SAFETY: Clear user pointer before destroying our own window.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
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
                lpfnWndProc: Some(card_wndproc),
                hInstance: module.into(),
                lpszClassName: CARD_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn card_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 == 0x1B {
        // Escape closes the card if it ever receives keyboard focus.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<CardCallback>;
        if let Some(cell) = unsafe { ptr.as_ref() }
            && let Ok(st) = cell.try_borrow()
        {
            unsafe {
                let _ = PostMessageW(
                    Some(st.host_hwnd),
                    MSG_WIDGET_CARD_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        return LRESULT(0);
    }
    // SAFETY: Default handling for all other messages.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_state_opens_switches_toggles_and_closes() {
        let mut state = CardState::default();
        assert!(!state.is_open());
        assert_eq!(state.open_kind(), None);

        // First click on Limits opens Limits card.
        assert_eq!(
            state.toggle(WidgetCardKind::Limits),
            Some(WidgetCardKind::Limits)
        );
        assert!(state.is_open());

        // Clicking Weather switches directly to Weather card.
        assert_eq!(
            state.toggle(WidgetCardKind::Weather),
            Some(WidgetCardKind::Weather)
        );
        assert_eq!(state.open_kind(), Some(WidgetCardKind::Weather));

        // Second click on Weather closes it.
        assert_eq!(state.toggle(WidgetCardKind::Weather), None);
        assert!(!state.is_open());

        // Explicit close (outside click / bar hiding).
        state.toggle(WidgetCardKind::Limits);
        assert!(state.close());
        assert!(!state.close());
        assert!(!state.is_open());
    }

    #[test]
    fn level_color_matches_island_thresholds_and_missing_data() {
        assert_eq!(level_color(None), themed(TEXT_MUTED));
        assert_eq!(level_color(Some(0)), themed(TEXT_PRIMARY));
        assert_eq!(level_color(Some(79)), themed(TEXT_PRIMARY));
        assert_eq!(
            level_color(Some(80)),
            Color {
                A: 255,
                R: 255,
                G: 194,
                B: 71
            }
        );
        assert_eq!(
            level_color(Some(94)),
            Color {
                A: 255,
                R: 255,
                G: 194,
                B: 71
            }
        );
        assert_eq!(
            level_color(Some(95)),
            Color {
                A: 255,
                R: 255,
                G: 100,
                B: 82
            }
        );
        assert_eq!(
            level_color(Some(100)),
            Color {
                A: 255,
                R: 255,
                G: 100,
                B: 82
            }
        );
    }

    #[test]
    fn bar_weather_formats_celsius_and_fahrenheit_for_temp_and_range() {
        assert_eq!(format_bar_temp(0, false), "0°");
        assert_eq!(format_bar_temp(0, true), "32°F");
        assert_eq!(format_bar_temp(20, true), "68°F");
        assert_eq!(format_bar_range(15, 6, false), "15°/6°");
        assert_eq!(format_bar_range(15, 6, true), "59°/43°");
    }
}
