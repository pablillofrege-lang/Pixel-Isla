//! Host-owned pill face renderers: idle clock and toasts.

use anyhow::Result;
use pixel_core::island::geometry::{
    CLOCK_PILL_WIDTH, CLOCK_WEATHER_PILL_WIDTH, DATE_PILL_WIDTH, EVENT_PILL_WIDTH, HUD_WIDTH,
    Metrics, NOTICE_HEIGHT, NOTICE_WIDTH, SYSTEM_PILL_WIDTH, Target, WEATHER_PILL_WIDTH, form,
};
use windows::{
    UI::{
        Color,
        Composition::{CompositionStretch, ContainerVisual},
    },
    core::Interface,
};
use windows_numerics::Vector2;

use super::module::{AgentIcon, Badge, Icon, Indicator, PillFace, Toast, ToastSize};
use crate::{
    gfx::{Canvas, Gfx, TextStyle, glyph},
    strings,
};

// DIP at 100 % size.
const TITLE: f32 = 13.0;
const NOTICE_TITLE: f32 = 14.0;
const BODY: f32 = 12.0;
const GAP: f32 = 10.0;

const HUD_INSET: f32 = 16.0;
const HUD_RIGHT: f32 = 16.0;
const HUD_ICON: f32 = 16.0;
const METER_HEIGHT: f32 = 5.5;
const INDICATOR_RADIUS: f32 = 4.0;
const INDICATOR_STROKE: f32 = 1.5;

const NOTICE_INSET: f32 = 16.0;
const NOTICE_RIGHT: f32 = 18.0;
const NOTICE_ICON: f32 = 38.0;
const NOTICE_ICON_RADIUS: f32 = 10.0;

const SECONDARY: f32 = 0.60;
const TRACK: f32 = 0.24;

/// The meter leaves room for this reading and for the muted text, so it does
/// not move while the volume goes from 9 % to 100 % or is muted.
const WIDEST_READING: &str = "100 %";

/// The idle clock, centred in a pill of `CLOCK_PILL_WIDTH`.
pub fn clock(gfx: &Gfx, text: &str, metrics: Metrics) -> Result<PillFace> {
    centred_pill(gfx, text, CLOCK_PILL_WIDTH, true, true, white(1.0), metrics)
}

/// Formats a short date (`"JUE 17 DE DIC"` in Spanish, `"THU DEC 17"` in English).
#[must_use]
pub fn format_date_label(
    weekday_mon0: usize,
    day: u32,
    month_1based: u32,
    text: &strings::Strings,
) -> String {
    let day_name = text
        .weekdays_short
        .get(weekday_mon0)
        .copied()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_uppercase();
    let month_name = month_1based
        .checked_sub(1)
        .and_then(|i| text.months_short.get(i as usize))
        .copied()
        .unwrap_or("");
    text.island_date_fmt
        .replace("{day}", &day_name)
        .replace("{num}", &day.to_string())
        .replace("{month}", month_name)
}

/// Idle date pill (`"LUN 21 DE DIC"`).
pub fn idle_date(gfx: &Gfx, text: &str, metrics: Metrics) -> Result<PillFace> {
    centred_pill(
        gfx,
        text,
        DATE_PILL_WIDTH,
        true,
        false,
        white(0.95),
        metrics,
    )
}

/// Idle next event pill (`"Nada más hoy"` in muted gray).
pub fn idle_next_event(gfx: &Gfx, text: &str, metrics: Metrics) -> Result<PillFace> {
    centred_pill(
        gfx,
        text,
        EVENT_PILL_WIDTH,
        false,
        false,
        white(SECONDARY),
        metrics,
    )
}

/// Idle weather pill (weather icon + temperature).
pub fn idle_weather(gfx: &Gfx, temp_text: &str, metrics: Metrics) -> Result<PillFace> {
    let s = metrics.scale();
    let width = WEATHER_PILL_WIDTH * s;
    let height = pill_height(WEATHER_PILL_WIDTH, metrics);
    let visual = painted(gfx, width, height, |canvas| {
        let style = TextStyle {
            mono: true,
            ..title_style(s)
        };
        let middle = height * 0.5;
        let icon_side = 15.0 * s;
        let gap = 6.0 * s;
        let (tw, th) = canvas.measure(temp_text, style, width - icon_side - 2.0 * gap)?;
        let total = icon_side + gap + tw;
        let start = (width - total) * 0.5;
        canvas.glyph(
            glyph::BRIGHTNESS,
            icon_side,
            white(0.92),
            start + icon_side * 0.5,
            middle,
        )?;
        canvas.text(
            temp_text,
            style,
            start + icon_side + gap,
            middle - th * 0.5,
            tw + 2.0,
        )?;
        Ok(())
    })?;
    Ok(PillFace {
        visual,
        width: WEATHER_PILL_WIDTH,
    })
}

/// Idle time + weather pill (time on left, weather on right).
pub fn idle_clock_weather(
    gfx: &Gfx,
    time_text: &str,
    temp_text: &str,
    metrics: Metrics,
) -> Result<PillFace> {
    let s = metrics.scale();
    let width = CLOCK_WEATHER_PILL_WIDTH * s;
    let height = pill_height(CLOCK_WEATHER_PILL_WIDTH, metrics);
    let visual = painted(gfx, width, height, |canvas| {
        let style = TextStyle {
            mono: true,
            ..title_style(s)
        };
        let middle = height * 0.5;
        let inset = 16.0 * s;
        let room = width * 0.48;
        centred_line(canvas, time_text, style, inset, middle, room)?;
        let icon_side = 14.0 * s;
        let gap = 5.0 * s;
        let (tw, th) = canvas.measure(temp_text, style, room)?;
        let right = width - inset;
        let temp_x = right - tw;
        canvas.glyph(
            glyph::BRIGHTNESS,
            icon_side,
            white(0.90),
            temp_x - gap - icon_side * 0.5,
            middle,
        )?;
        canvas.text(temp_text, style, temp_x, middle - th * 0.5, tw + 2.0)?;
        Ok(())
    })?;
    Ok(PillFace {
        visual,
        width: CLOCK_WEATHER_PILL_WIDTH,
    })
}

/// Idle battery pill (battery/charging icon + percent).
pub fn idle_battery(gfx: &Gfx, percent: u8, charging: bool, metrics: Metrics) -> Result<PillFace> {
    let s = metrics.scale();
    let width = CLOCK_PILL_WIDTH * s;
    let height = pill_height(CLOCK_PILL_WIDTH, metrics);
    let text = format!("{percent} %");
    let icon_glyph = if charging {
        glyph::BATTERY_CHARGE
    } else {
        glyph::BATTERY
    };
    let visual = painted(gfx, width, height, |canvas| {
        let style = TextStyle {
            mono: true,
            ..title_style(s)
        };
        let middle = height * 0.5;
        let icon_side = 16.0 * s;
        let gap = 6.0 * s;
        let (tw, th) = canvas.measure(&text, style, width - icon_side - 2.0 * gap)?;
        let total = icon_side + gap + tw;
        let start = (width - total) * 0.5;
        canvas.glyph(
            icon_glyph,
            icon_side,
            white(0.95),
            start + icon_side * 0.5,
            middle,
        )?;
        canvas.text(
            &text,
            style,
            start + icon_side + gap,
            middle - th * 0.5,
            tw + 2.0,
        )?;
        Ok(())
    })?;
    Ok(PillFace {
        visual,
        width: CLOCK_PILL_WIDTH,
    })
}

/// Idle CPU & RAM pill (`"CPU 4 %  RAM 51 %"`, gray labels + white mono values).
pub fn idle_system(
    gfx: &Gfx,
    cpu: Option<u8>,
    mem: Option<u8>,
    metrics: Metrics,
) -> Result<PillFace> {
    let s = metrics.scale();
    let width = SYSTEM_PILL_WIDTH * s;
    let height = pill_height(SYSTEM_PILL_WIDTH, metrics);
    let cpu_val = cpu.map_or_else(|| "--".to_owned(), |v| format!("{v}%"));
    let mem_val = mem.map_or_else(|| "--".to_owned(), |v| format!("{v}%"));
    let visual = painted(gfx, width, height, |canvas| {
        let label_style = TextStyle {
            size: 11.5 * s,
            bold: false,
            mono: true,
            color: white(SECONDARY),
        };
        let val_style = TextStyle {
            size: 12.0 * s,
            bold: true,
            mono: true,
            color: white(1.0),
        };
        let middle = height * 0.5;
        let gap_sm = 4.0 * s;
        let gap_lg = 12.0 * s;
        let (w_c_lbl, h_lbl) = canvas.measure("CPU", label_style, width)?;
        let (w_c_val, h_val) = canvas.measure(&cpu_val, val_style, width)?;
        let (w_r_lbl, _) = canvas.measure("RAM", label_style, width)?;
        let (w_r_val, _) = canvas.measure(&mem_val, val_style, width)?;
        let total = w_c_lbl + gap_sm + w_c_val + gap_lg + w_r_lbl + gap_sm + w_r_val;
        let mut x = ((width - total) * 0.5).max(8.0 * s);
        canvas.text("CPU", label_style, x, middle - h_lbl * 0.5, w_c_lbl + 2.0)?;
        x += w_c_lbl + gap_sm;
        canvas.text(&cpu_val, val_style, x, middle - h_val * 0.5, w_c_val + 2.0)?;
        x += w_c_val + gap_lg;
        canvas.text("RAM", label_style, x, middle - h_lbl * 0.5, w_r_lbl + 2.0)?;
        x += w_r_lbl + gap_sm;
        canvas.text(&mem_val, val_style, x, middle - h_val * 0.5, w_r_val + 2.0)?;
        Ok(())
    })?;
    Ok(PillFace {
        visual,
        width: SYSTEM_PILL_WIDTH,
    })
}

fn centred_pill(
    gfx: &Gfx,
    text: &str,
    width_dip: f32,
    bold: bool,
    mono: bool,
    color: Color,
    metrics: Metrics,
) -> Result<PillFace> {
    let s = metrics.scale();
    let width = width_dip * s;
    let height = pill_height(width_dip, metrics);
    let visual = painted(gfx, width, height, |canvas| {
        let style = TextStyle {
            size: TITLE * s,
            bold,
            mono,
            color,
        };
        let room = width - 2.0 * GAP * s;
        let (text_width, text_height) = canvas.measure(text, style, room)?;
        let (x, y) = ((width - text_width) * 0.5, (height - text_height) * 0.5);
        canvas.text(text, style, x, y, room)?;
        Ok(())
    })?;
    Ok(PillFace {
        visual,
        width: width_dip,
    })
}

/// Live download activity pill (download icon + status text).
pub fn activity_pill(
    gfx: &Gfx,
    icon_glyph: char,
    label: &str,
    height: f32,
    s: f32,
) -> Result<PillFace> {
    let width_dip = 220.0;
    let width = width_dip * s;
    let visual = painted(gfx, width, height, |canvas| {
        let middle = height * 0.5;
        let icon_side = HUD_ICON * s;
        let left = HUD_INSET * s + icon_side + GAP * s;
        let room = width - HUD_RIGHT * s - left;
        canvas.glyph(
            icon_glyph,
            icon_side,
            white(0.92),
            HUD_INSET * s + icon_side * 0.5,
            middle,
        )?;
        let style = TextStyle {
            size: TITLE * s,
            bold: false,
            mono: false,
            color: white(0.95),
        };
        centred_line(canvas, label, style, left, middle, room.max(1.0))
    })?;
    Ok(PillFace {
        visual,
        width: width_dip,
    })
}

/// Sensor privacy pill: colored dot (green = camera, orange = mic) + app name.
pub fn privacy_pill(
    gfx: &Gfx,
    is_camera: bool,
    app: &str,
    height: f32,
    s: f32,
) -> Result<PillFace> {
    let width_dip = 200.0;
    let width = width_dip * s;
    let dot_color = if is_camera {
        Color {
            A: 255,
            R: 48,
            G: 209,
            B: 88,
        }
    } else {
        Color {
            A: 255,
            R: 255,
            G: 159,
            B: 10,
        }
    };
    let visual = painted(gfx, width, height, |canvas| {
        let middle = height * 0.5;
        let r = 4.5 * s;
        let cx = HUD_INSET * s + r;
        canvas.fill_circle(cx, middle, r, dot_color)?;
        let left = cx + r + GAP * s;
        let room = width - HUD_RIGHT * s - left;
        let style = TextStyle {
            size: TITLE * s,
            bold: false,
            mono: false,
            color: white(0.92),
        };
        centred_line(canvas, app, style, left, middle, room.max(1.0))
    })?;
    Ok(PillFace {
        visual,
        width: width_dip,
    })
}

/// A toast of the size of its `Target::Toast`.
pub fn toast(gfx: &Gfx, toast: &Toast, metrics: Metrics) -> Result<ContainerVisual> {
    let s = metrics.scale();
    match toast.size {
        ToastSize::Hud => {
            let (width, height) = (HUD_WIDTH * s, pill_height(HUD_WIDTH, metrics));
            painted(gfx, width, height, |canvas| {
                hud(canvas, toast, width, height, s)
            })
        }
        ToastSize::Notice => {
            let (width, height) = (NOTICE_WIDTH * s, NOTICE_HEIGHT * s);
            painted(gfx, width, height, |canvas| {
                notice(canvas, toast, width, height, s)
            })
        }
    }
}

/// How far a HUD toast of one lone title moves right to sit in the middle.
fn centring_shift(width: f32, title_width: f32, s: f32) -> f32 {
    let group = (HUD_ICON + GAP) * s + title_width;
    ((width - group) * 0.5 - HUD_INSET * s).max(0.0)
}

/// Icon, then either a meter that fills the pill (with optional reading), or
/// the title with optional body/indicator on the right.
fn hud(canvas: &Canvas<'_>, toast: &Toast, width: f32, height: f32, s: f32) -> Result<()> {
    let middle = height * 0.5;
    let icon_side = HUD_ICON * s;
    let left = HUD_INSET * s + icon_side + GAP * s;
    let right = width - HUD_RIGHT * s;
    let is_left_aligned = toast.indicator.is_some()
        || matches!(
            toast.icon,
            Icon::Badge(Badge::CopiedCheck | Badge::CapsLock | Badge::NumLock | Badge::ScrollLock)
        );
    let title = TextStyle {
        bold: !is_left_aligned,
        ..title_style(s)
    };
    let shift = if toast.meter.is_none() && toast.body.is_empty() && !is_left_aligned {
        let title_width = canvas.measure(&toast.title, title, right - left)?.0;
        centring_shift(width, title_width, s)
    } else {
        0.0
    };
    icon(
        canvas,
        &toast.icon,
        HUD_INSET * s + shift,
        middle,
        icon_side,
        4.0 * s,
    )?;

    if let Some(value) = toast.meter {
        let meter_height = (METER_HEIGHT * s).round().max(2.0);
        let x = left.round();
        let meter_right = if toast.title.is_empty() {
            right.round()
        } else {
            let room = (right - left) * 0.5;
            let mut reserved = canvas.measure(&toast.title, title, room)?.0;
            for reading in [WIDEST_READING, strings::text().island_muted] {
                reserved = reserved.max(canvas.measure(reading, title, room)?.0);
            }
            let text_x = right - reserved;
            centred_line(canvas, &toast.title, title, text_x, middle, room)?;
            (text_x - GAP * s).round()
        };
        let meter_width = (meter_right - x).max(meter_height);
        let y = (middle - meter_height * 0.5).round();
        let radius = meter_height * 0.5;
        canvas.fill_rounded(x, y, meter_width, meter_height, radius, white(TRACK))?;
        let value = if value.is_finite() { value } else { 0.0 };
        let filled = meter_width * value.clamp(0.0, 1.0);
        if filled > 0.0 {
            // Never narrower than its own round ends.
            let filled = filled.max(meter_height);
            canvas.fill_rounded(x, y, filled, meter_height, radius, white(1.0))?;
        }
        return Ok(());
    }

    let mut title_room = right - left;
    if let Some(ind) = toast.indicator {
        let r = INDICATOR_RADIUS * s;
        let cx = right - r;
        match ind {
            Indicator::Dot => canvas.fill_circle(cx, middle, r, white(1.0))?,
            Indicator::Ring => {
                canvas.stroke_circle(
                    cx,
                    middle,
                    r,
                    (INDICATOR_STROKE * s).max(1.0),
                    white(0.55),
                )?;
            }
        }
        title_room -= 2.0 * r + GAP * s;
    } else if !toast.body.is_empty() {
        let body = body_style(s);
        let room = title_room * 0.5;
        let body_width = canvas.measure(&toast.body, body, room)?.0;
        centred_line(canvas, &toast.body, body, right - body_width, middle, room)?;
        title_room -= body_width + GAP * s;
    }
    centred_line(
        canvas,
        &toast.title,
        title,
        left + shift,
        middle,
        title_room.max(1.0),
    )
}

/// Icon, and the title over the body, one line each. Either one alone goes in
/// the middle.
fn notice(canvas: &Canvas<'_>, toast: &Toast, width: f32, height: f32, s: f32) -> Result<()> {
    let middle = height * 0.5;
    let icon_side = NOTICE_ICON * s;
    let radius = NOTICE_ICON_RADIUS * s;
    icon(
        canvas,
        &toast.icon,
        NOTICE_INSET * s,
        middle,
        icon_side,
        radius,
    )?;
    let left = NOTICE_INSET * s + icon_side + GAP * 1.2 * s;
    let room = width - NOTICE_RIGHT * s - left;
    let title = TextStyle {
        size: NOTICE_TITLE * s,
        bold: true,
        mono: false,
        color: white(1.0),
    };
    let body = body_style(s);
    if toast.body.is_empty() {
        return centred_line(canvas, &toast.title, title, left, middle, room);
    }
    if toast.title.is_empty() {
        return centred_line(canvas, &toast.body, body, left, middle, room);
    }
    let title_height = canvas.measure(&toast.title, title, room)?.1;
    let body_height = canvas.measure(&toast.body, body, room)?.1;
    let line_gap = 2.0 * s;
    let top = middle - (title_height + line_gap + body_height) * 0.5;
    canvas.text(&toast.title, title, left, top, room)?;
    canvas.text(&toast.body, body, left, top + title_height + line_gap, room)?;
    Ok(())
}

/// One line of text with its middle at `middle`.
fn centred_line(
    canvas: &Canvas<'_>,
    text: &str,
    style: TextStyle,
    x: f32,
    middle: f32,
    room: f32,
) -> Result<()> {
    let height = canvas.measure(text, style, room)?.1;
    canvas.text(text, style, x, middle - height * 0.5, room)?;
    Ok(())
}

/// `icon` in a square of `side` from `x`, centred on `middle`.
fn icon(
    canvas: &Canvas<'_>,
    icon: &Icon,
    x: f32,
    middle: f32,
    side: f32,
    radius: f32,
) -> Result<()> {
    match icon {
        Icon::Glyph(glyph) => canvas.glyph(*glyph, side, white(1.0), x + side * 0.5, middle),
        // Direct2D refuses an empty bitmap, and the toast matters more.
        Icon::Image(image) if image.width == 0 || image.height == 0 => Ok(()),
        Icon::Image(image) => {
            let (x, y, side) = (x.round(), (middle - side * 0.5).round(), side.round());
            canvas.image(image, x, y, side, side, radius)
        }
        Icon::Badge(badge) => draw_badge(canvas, *badge, x, middle, side, radius),
    }
}

fn draw_badge(
    canvas: &Canvas<'_>,
    badge: Badge,
    x: f32,
    middle: f32,
    side: f32,
    radius: f32,
) -> Result<()> {
    let cx = x + side * 0.5;
    let stroke = (side * 0.11).max(1.2);
    match badge {
        Badge::CapsLock => {
            // Upward outline arrow with underline bar.
            let top = middle - side * 0.34;
            let shoulder_y = middle + side * 0.02;
            let stem_bot = middle + side * 0.22;
            let half_w = side * 0.34;
            let stem_w = side * 0.15;
            let ink = white(0.95);
            canvas.line(cx, top, cx - half_w, shoulder_y, stroke, ink)?;
            canvas.line(cx, top, cx + half_w, shoulder_y, stroke, ink)?;
            canvas.line(
                cx - half_w,
                shoulder_y,
                cx - stem_w,
                shoulder_y,
                stroke,
                ink,
            )?;
            canvas.line(
                cx + half_w,
                shoulder_y,
                cx + stem_w,
                shoulder_y,
                stroke,
                ink,
            )?;
            canvas.line(cx - stem_w, shoulder_y, cx - stem_w, stem_bot, stroke, ink)?;
            canvas.line(cx + stem_w, shoulder_y, cx + stem_w, stem_bot, stroke, ink)?;
            canvas.line(cx - stem_w, stem_bot, cx + stem_w, stem_bot, stroke, ink)?;
            let bar_y = middle + side * 0.38;
            canvas.line(
                cx - stem_w * 1.4,
                bar_y,
                cx + stem_w * 1.4,
                bar_y,
                stroke,
                ink,
            )
        }
        Badge::NumLock => {
            // Crisp `#` icon.
            let style = TextStyle {
                size: side * 0.95,
                bold: false,
                mono: true,
                color: white(0.90),
            };
            let (tw, th) = canvas.measure("#", style, side * 1.5)?;
            canvas.text("#", style, cx - tw * 0.5, middle - th * 0.5, side * 1.5)?;
            Ok(())
        }
        Badge::ScrollLock => {
            // Up/down scroll arrows with center bar.
            let ink = white(0.90);
            let h = side * 0.32;
            let w = side * 0.22;
            canvas.line(cx, middle - h, cx - w, middle - h * 0.3, stroke, ink)?;
            canvas.line(cx, middle - h, cx + w, middle - h * 0.3, stroke, ink)?;
            canvas.line(cx - w, middle, cx + w, middle, stroke, ink)?;
            canvas.line(cx, middle + h, cx - w, middle + h * 0.3, stroke, ink)?;
            canvas.line(cx, middle + h, cx + w, middle + h * 0.3, stroke, ink)
        }
        Badge::CopiedCheck => {
            // Filled white circle with dark checkmark inside.
            let r = side * 0.48;
            canvas.fill_circle(cx, middle, r, white(1.0))?;
            let dark = Color {
                A: 255,
                R: 15,
                G: 15,
                B: 16,
            };
            let check_stroke = (side * 0.13).max(1.5);
            canvas.line(
                cx - r * 0.38,
                middle + r * 0.02,
                cx - r * 0.08,
                middle + r * 0.32,
                check_stroke,
                dark,
            )?;
            canvas.line(
                cx - r * 0.08,
                middle + r * 0.32,
                cx + r * 0.40,
                middle - r * 0.26,
                check_stroke,
                dark,
            )
        }
        Badge::Agent(agent) => agent_logo(canvas, agent, x, middle, side, radius),
        Badge::CameraBox => {
            // Dark gray rounded square with white camera glyph inside.
            let box_bg = Color {
                A: 255,
                R: 38,
                G: 38,
                B: 40,
            };
            let top = (middle - side * 0.5).round();
            canvas.fill_rounded(x.round(), top, side.round(), side.round(), radius, box_bg)?;
            canvas.glyph(glyph::CAMERA, side * 0.48, white(0.92), cx, middle)
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

/// The square logo of an agent: a dark rounded square with its mark in it.
pub(super) fn agent_logo(
    canvas: &Canvas<'_>,
    agent: AgentIcon,
    x: f32,
    middle: f32,
    side: f32,
    radius: f32,
) -> Result<()> {
    let top = (middle - side * 0.5).round();
    let (left, side) = (x.round(), side.round());
    let cx = left + side * 0.5;
    let cy = top + side * 0.5;
    let (edge, fill) = match agent {
        AgentIcon::Claude => (rgb(150, 86, 62), rgb(48, 30, 25)),
        AgentIcon::Antigravity => (rgb(86, 104, 190), rgb(26, 30, 52)),
        AgentIcon::Codex | AgentIcon::Custom => (rgb(70, 70, 74), rgb(38, 38, 40)),
    };
    let rim = (side * 0.045).max(1.0);
    canvas.fill_rounded(left, top, side, side, radius, edge)?;
    canvas.fill_rounded(
        left + rim,
        top + rim,
        side - 2.0 * rim,
        side - 2.0 * rim,
        (radius - rim).max(0.0),
        fill,
    )?;
    match agent {
        AgentIcon::Claude => {
            // The orange asterisk: eight spokes of different length.
            let ink = rgb(222, 122, 90);
            let stroke = (side * 0.075).max(1.4);
            for (index, spoke) in (0..8).enumerate() {
                let angle = spoke as f32 * std::f32::consts::FRAC_PI_4 + 0.2;
                let length = side * if index % 2 == 0 { 0.27 } else { 0.21 };
                canvas.line(
                    cx + angle.cos() * side * 0.04,
                    cy + angle.sin() * side * 0.04,
                    cx + angle.cos() * length,
                    cy + angle.sin() * length,
                    stroke,
                    ink,
                )?;
            }
            Ok(())
        }
        AgentIcon::Antigravity => {
            let ink = rgb(150, 172, 255);
            let (long, short) = (side * 0.3, side * 0.09);
            let stroke = (side * 0.07).max(1.3);
            for (dx, dy) in [(1.0, 0.0), (0.0, 1.0)] {
                canvas.line(
                    cx - dx * long,
                    cy - dy * long,
                    cx + dx * long,
                    cy + dy * long,
                    stroke,
                    ink,
                )?;
            }
            for (dx, dy) in [(1.0, 1.0), (1.0, -1.0)] {
                canvas.line(
                    cx - dx * short * 2.0,
                    cy - dy * short * 2.0,
                    cx + dx * short * 2.0,
                    cy + dy * short * 2.0,
                    stroke * 0.8,
                    ink,
                )?;
            }
            Ok(())
        }
        AgentIcon::Codex | AgentIcon::Custom => {
            let style = TextStyle {
                size: side * 0.42,
                bold: true,
                mono: true,
                color: white(if agent == AgentIcon::Codex { 0.95 } else { 0.7 }),
            };
            let (tw, th) = canvas.measure(">_", style, side)?;
            canvas.text(">_", style, cx - tw * 0.5, cy - th * 0.5, side)?;
            Ok(())
        }
    }
}

/// What the resting pill says about an agent: logo, project, what it does, a
/// state dot and the time. Fixed width: long names are cut with an ellipsis.
#[allow(clippy::too_many_arguments)]
pub fn agent_pill(
    gfx: &Gfx,
    agent: AgentIcon,
    project: &str,
    action: &str,
    elapsed: &str,
    state_colour: Color,
    height: f32,
    s: f32,
) -> Result<PillFace> {
    const WIDTH: f32 = 290.0;
    const PAD_LEFT: f32 = 7.5;
    const LOGO: f32 = 22.0;
    const AFTER_LOGO: f32 = 6.5;
    const PAD_RIGHT: f32 = 12.5;
    const DOT: f32 = 3.4;
    const DOT_TO_TIME: f32 = 8.0;
    const BETWEEN: f32 = 9.0;
    let width = WIDTH * s;
    // Smaller than the rest of the pills: this one carries three texts.
    let text_size = 12.0 * s;
    let visual = painted(gfx, width, height, |canvas| {
        let middle = height * 0.5;
        let logo = LOGO * s;
        agent_logo(canvas, agent, PAD_LEFT * s, middle, logo, 7.0 * s)?;
        let time_style = TextStyle {
            size: text_size,
            bold: false,
            mono: false,
            // Light grey: only the dot carries the state colour.
            color: white(0.72),
        };
        let (time_width, _) = canvas.measure(elapsed, time_style, width)?;
        let time_x = width - PAD_RIGHT * s - time_width;
        let dot_x = time_x - DOT_TO_TIME * s - DOT * s;
        canvas.fill_circle(dot_x, middle, DOT * s, state_colour)?;
        centred_line(
            canvas,
            elapsed,
            time_style,
            time_x,
            middle,
            time_width + 2.0,
        )?;
        let text_x = (PAD_LEFT + LOGO + AFTER_LOGO) * s;
        let room = (dot_x - DOT * s - 4.0 * s - text_x).max(10.0);
        let title_style = TextStyle {
            size: text_size,
            bold: true,
            mono: false,
            color: white(0.96),
        };
        let action_style = TextStyle {
            size: text_size,
            bold: false,
            mono: false,
            color: white(0.62),
        };
        let gap = BETWEEN * s;
        let (title_natural, _) = canvas.measure(project, title_style, room)?;
        let (action_natural, _) = canvas.measure(action, action_style, room)?;
        let (title_room, action_room) = if title_natural + gap + action_natural <= room {
            (title_natural + 1.0, action_natural + 1.0)
        } else {
            // Both give way, the title a little less.
            let text = room - gap;
            let title = (text * 0.59).max(title_natural.min(text * 0.4));
            (title, (text - title).max(8.0))
        };
        centred_line(canvas, project, title_style, text_x, middle, title_room)?;
        centred_line(
            canvas,
            action,
            action_style,
            text_x + title_room.min(title_natural + 1.0) + gap,
            middle,
            action_room,
        )
    })?;
    Ok(PillFace {
        visual,
        width: WIDTH,
    })
}

/// A visual of exactly `width` × `height` px, drawn once at its own size.
pub(super) fn painted(
    gfx: &Gfx,
    width: f32,
    height: f32,
    paint: impl FnOnce(&Canvas<'_>) -> Result<()>,
) -> Result<ContainerVisual> {
    let pixels = |length: f32| length.ceil().max(1.0) as u32;
    let brush = gfx.canvas(pixels(width), pixels(height), paint)?;
    // The surface is up to a pixel larger than the visual: stretching it to
    // fit would blur the text.
    brush.SetStretch(CompositionStretch::None)?;
    brush.SetHorizontalAlignmentRatio(0.0)?;
    brush.SetVerticalAlignmentRatio(0.0)?;
    let sprite = gfx.compositor.CreateSpriteVisual()?;
    sprite.SetSize(Vector2::new(width, height))?;
    sprite.SetBrush(&brush)?;
    Ok(sprite.cast()?)
}

pub(super) fn white(opacity: f32) -> Color {
    crate::gfx::ui_text_alpha((opacity.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn title_style(scale: f32) -> TextStyle {
    TextStyle {
        size: TITLE * scale,
        bold: true,
        mono: false,
        color: white(1.0),
    }
}

fn body_style(scale: f32) -> TextStyle {
    TextStyle {
        size: BODY * scale,
        bold: false,
        mono: false,
        color: white(SECONDARY),
    }
}

/// The pill is taller on a notch, and toasts of one line share its height.
fn pill_height(width: f32, metrics: Metrics) -> f32 {
    form(Target::Pill { width }, metrics).height
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use pixel_core::island::{
        Shape,
        geometry::{NOTCH_PILL_HEIGHT, PILL_HEIGHT},
    };
    use pixel_shell::icons::IconImage;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    fn a_toast(size: ToastSize, icon: Icon, title: &str, body: &str, meter: Option<f32>) -> Toast {
        Toast {
            key: 1,
            priority: 1,
            duration_ms: 2000,
            size,
            icon,
            title: title.into(),
            body: body.into(),
            meter,
            indicator: None,
            open_tab: None,
            log: false,
        }
    }

    #[test]
    fn a_lone_title_sits_in_the_middle() {
        for s in [1.0, 1.59] {
            let width = HUD_WIDTH * s;
            let shift = centring_shift(width, 120.0 * s, s);
            let before = HUD_INSET * s + shift;
            let after = width - (before + (HUD_ICON + GAP + 120.0) * s);
            assert!((before - after).abs() < 0.01, "{before} {after}");
        }
        // As wide as it gets: it stays inside the pill.
        let room = HUD_WIDTH - HUD_RIGHT - HUD_INSET - HUD_ICON - GAP;
        assert_eq!(centring_shift(HUD_WIDTH, room, 1.0), 0.0);
        assert_eq!(centring_shift(HUD_WIDTH, 500.0, 1.0), 0.0);
    }

    #[test]
    fn the_faces_draw() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let glyph = || Icon::Glyph('\u{E767}');
        let image = |side: u32| {
            Icon::Image(Arc::new(IconImage {
                width: side,
                height: side,
                bgra: vec![255; (side * side * 4) as usize],
            }))
        };
        let long = "x".repeat(500);
        for (shape, height) in [
            (Shape::Island, PILL_HEIGHT),
            (Shape::Notch, NOTCH_PILL_HEIGHT),
        ] {
            let metrics = Metrics {
                shape,
                dpi: 1.5,
                zoom: 1.06,
                top_gap: 6.0,
                roundness: 1.0,
                open_zoom: 1.0,
            };
            let scale = metrics.scale();
            for text in ["0:40", "12:40 PM", ""] {
                let face = clock(&gfx, text, metrics)?;
                assert_eq!(face.width, CLOCK_PILL_WIDTH);
                let size = face.visual.Size()?;
                assert_eq!((size.X, size.Y), (CLOCK_PILL_WIDTH * scale, height * scale));
            }
            for (title, body, meter) in [
                ("62 %", "", Some(0.62)),
                (&*long, "", Some(7.0)),
                ("Silencio", "", Some(0.0)),
                ("", "", Some(f32::NAN)),
                ("Bloq Mayús activado", "", None),
                ("WH-1000XM5", "Conectado · 80 %", None),
                (&*long, &*long, None),
                ("", "", None),
            ] {
                for icon in [glyph(), image(4), image(0)] {
                    let toast = a_toast(ToastSize::Hud, icon, title, body, meter);
                    let size = super::toast(&gfx, &toast, metrics)?.Size()?;
                    assert_eq!((size.X, size.Y), (HUD_WIDTH * scale, height * scale));
                }
            }
            for (title, body) in [(&*long, &*long), ("Aviso", ""), ("", "listo"), ("", "")] {
                for icon in [glyph(), image(4), image(0)] {
                    let toast = a_toast(ToastSize::Notice, icon, title, body, None);
                    let size = super::toast(&gfx, &toast, metrics)?.Size()?;
                    assert_eq!(
                        (size.X, size.Y),
                        (NOTICE_WIDTH * scale, NOTICE_HEIGHT * scale)
                    );
                }
            }
            assert_eq!(
                idle_date(&gfx, "LUN 21 DE DIC", metrics)?.width,
                DATE_PILL_WIDTH
            );
            assert_eq!(
                idle_weather(&gfx, "14°", metrics)?.width,
                WEATHER_PILL_WIDTH
            );
            assert_eq!(
                idle_clock_weather(&gfx, "0:40", "14°", metrics)?.width,
                CLOCK_WEATHER_PILL_WIDTH
            );
            assert_eq!(
                idle_battery(&gfx, 85, true, metrics)?.width,
                CLOCK_PILL_WIDTH
            );
            assert_eq!(
                idle_system(&gfx, Some(4), Some(51), metrics)?.width,
                SYSTEM_PILL_WIDTH
            );
            assert_eq!(
                idle_next_event(&gfx, "Nada más hoy", metrics)?.width,
                EVENT_PILL_WIDTH
            );
            let _ = activity_pill(
                &gfx,
                glyph::DOWNLOAD,
                "Descargando · 12,0 MB",
                height * scale,
                scale,
            )?;
            let _ = privacy_pill(&gfx, false, "Discord", height * scale, scale)?;
        }
        assert_eq!(
            format_date_label(3, 17, 12, strings::text_in(pixel_config::Language::Es)),
            "JUE 17 DE DIC"
        );
        Ok(())
    }
}
