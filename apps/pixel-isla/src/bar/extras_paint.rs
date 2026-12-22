//! Drawing of the extra bar widgets (see `extras.rs`). Everything is painted at
//! the bar's own scale into one cached region, so a widget that did not change
//! costs nothing.

use std::sync::OnceLock;

use anyhow::Result;
use pixel_core::bar::RightZone;
use pixel_shell::{icons::IconImage, recycle_bin};
use windows::UI::Color;

use super::{
    extras::{DeviceGlyph, ExtraFace, MicState},
    social::{self, Reading},
};
use crate::gfx::{Canvas, TextStyle, glyph};

const PREVIOUS: char = '\u{E892}';
const NEXT: char = '\u{E893}';
const PLAY: char = '\u{E768}';
const PAUSE: char = '\u{E769}';
const MOUSE: char = '\u{E962}';
const HEADSET: char = '\u{E95B}';
const GAMEPAD: char = '\u{E7FC}';
const LOW_BATTERY_PCT: u8 = 20;
const TRASH_ICON_SIDE: u32 = 64;

fn ink() -> Color {
    crate::gfx::ui_text()
}

fn ink_dim() -> Color {
    crate::gfx::ui_secondary()
}

fn white(alpha: u8) -> Color {
    Color {
        A: alpha,
        R: 255,
        G: 255,
        B: 255,
    }
}

const RED: Color = Color {
    A: 255,
    R: 255,
    G: 69,
    B: 58,
};
const GREEN: Color = Color {
    A: 255,
    R: 52,
    G: 199,
    B: 89,
};

/// GitHub's own greens for activity levels 1 to 4.
const GITHUB_LEVELS: [Color; 4] = [
    Color {
        A: 255,
        R: 14,
        G: 68,
        B: 41,
    },
    Color {
        A: 255,
        R: 0,
        G: 109,
        B: 50,
    },
    Color {
        A: 255,
        R: 38,
        G: 166,
        B: 65,
    },
    Color {
        A: 255,
        R: 57,
        G: 211,
        B: 83,
    },
];

fn text_style(size: f32, bold: bool, color: Color) -> TextStyle {
    TextStyle {
        size,
        bold,
        mono: false,
        color,
    }
}

/// Draws `text` vertically centered at `cy`; returns its width.
fn centered_text(
    canvas: &Canvas<'_>,
    text: &str,
    style: TextStyle,
    x: f32,
    cy: f32,
    max_w: f32,
) -> Result<f32> {
    let (w, h) = canvas.measure(text, style, max_w)?;
    canvas.text(text, style, x, cy - h * 0.5, max_w)?;
    Ok(w)
}

/// A progress ring: a faint track and an arc from 12 o'clock clockwise.
fn ring(
    canvas: &Canvas<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    stroke: f32,
    frac: f32,
    arc: Color,
) -> Result<()> {
    canvas.stroke_circle(cx, cy, r, stroke, white(60))?;
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.005 {
        return Ok(());
    }
    let steps = ((frac * 48.0).ceil() as usize).max(2);
    let start = -std::f32::consts::FRAC_PI_2;
    let (mut px, mut py) = (cx, cy - r);
    for i in 1..=steps {
        let angle = start + (i as f32 / steps as f32) * frac * std::f32::consts::TAU;
        let (nx, ny) = (cx + r * angle.cos(), cy + r * angle.sin());
        canvas.line(px, py, nx, ny, stroke, arc)?;
        (px, py) = (nx, ny);
    }
    Ok(())
}

/// The real Windows recycle bin icon (empty or full), read once.
fn bin_icon(full: bool) -> Option<&'static IconImage> {
    static ICONS: OnceLock<[Option<IconImage>; 2]> = OnceLock::new();
    ICONS.get_or_init(|| {
        [false, true].map(|full| {
            let (file, index) = recycle_bin::icon_location(full)?;
            pixel_shell::icons::load_icon_at(&file, index, TRASH_ICON_SIDE).ok()
        })
    })[usize::from(full)]
    .as_ref()
}

/// Paints every present widget. `origin_x` is the left edge of the region in
/// bar DIPs; `dpi` converts DIPs to pixels.
pub fn paint_extras(
    canvas: &Canvas<'_>,
    right: RightZone,
    faces: &[Option<ExtraFace>],
    scale: f32,
    dpi: f32,
    origin_x: f32,
) -> Result<()> {
    for (rect, face) in right.extras.iter().zip(faces) {
        let (Some(rect), Some(face)) = (rect, face) else {
            continue;
        };
        let (x, w, h) = (
            (rect.x - origin_x) * dpi,
            rect.width * dpi,
            rect.height * dpi,
        );
        paint_face(canvas, face, x, w, h, scale * dpi)?;
    }
    Ok(())
}

/// `u` is one DIP in pixels (bar scale x screen scale).
/// Icon on the left, the number big and how many came today small below it.
fn paint_counter(
    canvas: &Canvas<'_>,
    icon: char,
    reading: Option<&Reading>,
    x: f32,
    w: f32,
    cy: f32,
    u: f32,
) -> Result<()> {
    canvas.glyph(icon, 15.0 * u, ink_dim(), x + 15.0 * u, cy)?;
    let text_x = x + 28.0 * u;
    let text_w = (x + w - text_x - 4.0 * u).max(8.0);
    let (count, gain) = match reading {
        Some(r) => (social::compact(r.count), format!("{:+}", r.gain)),
        None => ("—".to_owned(), String::new()),
    };
    centered_text(
        canvas,
        &count,
        text_style(13.5 * u, true, ink()),
        text_x,
        cy - 6.5 * u,
        text_w,
    )?;
    if !gain.is_empty() {
        let color = match reading.map(|r| r.gain) {
            Some(g) if g > 0 => GREEN,
            Some(g) if g < 0 => RED,
            _ => ink_dim(),
        };
        centered_text(
            canvas,
            &gain,
            text_style(10.5 * u, false, color),
            text_x,
            cy + 7.5 * u,
            text_w,
        )?;
    }
    Ok(())
}

fn paint_face(canvas: &Canvas<'_>, face: &ExtraFace, x: f32, w: f32, h: f32, u: f32) -> Result<()> {
    let cy = h * 0.5;
    match face {
        ExtraFace::Timer {
            label,
            progress_pct,
            running,
            ..
        } => {
            let (cx, r) = (x + 24.0 * u, 9.5 * u);
            ring(
                canvas,
                cx,
                cy,
                r,
                2.2 * u,
                f32::from(*progress_pct) / 100.0,
                crate::gfx::ui_accent_color(),
            )?;
            if !running {
                canvas.fill_circle(cx, cy, 2.5 * u, white(170))?;
            }
            let style = TextStyle {
                size: 13.5 * u,
                bold: true,
                mono: true,
                color: ink(),
            };
            let (tw, _) = canvas.measure(label, style, w)?;
            centered_text(canvas, label, style, x + w - 9.0 * u - tw, cy, tw + 4.0 * u)?;
        }
        ExtraFace::Song {
            title,
            artist,
            playing,
            progress_pct,
            cover,
        } => {
            let cover_side = 28.0 * u;
            let cover_x = x + 8.0 * u;
            match cover {
                Some(art) => canvas.image(
                    &art.0,
                    cover_x,
                    cy - cover_side * 0.5,
                    cover_side,
                    cover_side,
                    6.0 * u,
                )?,
                None => canvas.fill_rounded(
                    cover_x,
                    cy - cover_side * 0.5,
                    cover_side,
                    cover_side,
                    6.0 * u,
                    white(34),
                )?,
            }
            let text_x = x + 42.0 * u;
            let text_w = (w - 42.0 * u - 80.0 * u).max(10.0);
            let title_style = text_style(12.0 * u, true, ink());
            let artist_style = text_style(10.5 * u, false, ink_dim());
            let two_lines = !artist.is_empty();
            let ty = if two_lines { cy - 8.0 * u } else { cy };
            centered_text(canvas, title, title_style, text_x, ty - 1.0 * u, text_w)?;
            if two_lines {
                centered_text(canvas, artist, artist_style, text_x, cy + 7.0 * u, text_w)?;
            }
            if let Some(pct) = progress_pct {
                let (bx, by, bh) = (text_x, h - 7.0 * u, 2.5 * u);
                canvas.fill_rounded(bx, by, text_w, bh, bh * 0.5, white(44))?;
                let fill = text_w * f32::from(*pct) / 100.0;
                if fill > 0.5 {
                    canvas.fill_rounded(
                        bx,
                        by,
                        fill,
                        bh,
                        bh * 0.5,
                        crate::gfx::ui_accent_color(),
                    )?;
                }
            }
            let buttons_x = x + w - 76.0 * u;
            canvas.glyph(PREVIOUS, 13.0 * u, ink(), buttons_x + 12.0 * u, cy)?;
            canvas.glyph(
                if *playing { PAUSE } else { PLAY },
                16.0 * u,
                ink(),
                buttons_x + 36.0 * u,
                cy,
            )?;
            canvas.glyph(NEXT, 13.0 * u, ink(), buttons_x + 60.0 * u, cy)?;
        }
        ExtraFace::Github { summary } => {
            let (cell, gap) = (4.2 * u, 1.2 * u);
            let grid_x = x + 8.0 * u;
            let grid_h = 7.0 * (cell + gap) - gap;
            let grid_y = cy - grid_h * 0.5;
            for i in 0..84usize {
                let (col, row) = (i / 7, i % 7);
                let level = summary
                    .as_ref()
                    .and_then(|s| s.levels.get(i))
                    .copied()
                    .unwrap_or(0);
                let color = match level {
                    1..=4 => GITHUB_LEVELS[usize::from(level) - 1],
                    _ => white(30),
                };
                canvas.fill_rounded(
                    grid_x + col as f32 * (cell + gap),
                    grid_y + row as f32 * (cell + gap),
                    cell,
                    cell,
                    1.0 * u,
                    color,
                )?;
            }
            let text_x = grid_x + 12.0 * (cell + gap) + 6.0 * u;
            let text_w = (x + w - text_x - 4.0 * u).max(8.0);
            let (today, streak) = summary
                .as_ref()
                .map_or(("—".to_owned(), String::new()), |s| {
                    (s.today.to_string(), format!("{}d", s.streak))
                });
            centered_text(
                canvas,
                &today,
                text_style(13.5 * u, true, ink()),
                text_x,
                cy - 6.5 * u,
                text_w,
            )?;
            if !streak.is_empty() {
                centered_text(
                    canvas,
                    &streak,
                    text_style(10.5 * u, false, ink_dim()),
                    text_x,
                    cy + 7.5 * u,
                    text_w,
                )?;
            }
        }
        ExtraFace::Devices { items } => {
            if items.is_empty() {
                canvas.glyph(glyph::BATTERY, 15.0 * u, ink_dim(), x + 18.0 * u, cy)?;
                centered_text(
                    canvas,
                    "—",
                    text_style(12.0 * u, false, ink_dim()),
                    x + 32.0 * u,
                    cy,
                    16.0 * u,
                )?;
            }
            for (i, chip) in items.iter().enumerate() {
                let item_x = x + 10.0 * u + i as f32 * 42.0 * u;
                let icon = match chip.glyph {
                    DeviceGlyph::Mouse => MOUSE,
                    DeviceGlyph::Headset => HEADSET,
                    DeviceGlyph::Gamepad => GAMEPAD,
                };
                canvas.glyph(icon, 14.0 * u, ink(), item_x + 7.0 * u, cy)?;
                let (text, color) = match chip.percent {
                    Some(p) if p < LOW_BATTERY_PCT => (format!("{p}%"), RED),
                    Some(p) => (format!("{p}%"), ink()),
                    None => ("—".to_owned(), ink_dim()),
                };
                centered_text(
                    canvas,
                    &text,
                    text_style(11.5 * u, true, color),
                    item_x + 17.0 * u,
                    cy,
                    26.0 * u,
                )?;
            }
        }
        ExtraFace::Gif {
            frame,
            aspect,
            paused,
        } => {
            let side_h = 34.0 * u;
            let side_w = (side_h * aspect).clamp(24.0 * u, 108.0 * u);
            let gx = x + (w - side_w) * 0.5;
            canvas.image(&frame.0, gx, cy - side_h * 0.5, side_w, side_h, 6.0 * u)?;
            if *paused {
                canvas.fill_rounded(
                    gx,
                    cy - side_h * 0.5,
                    side_w,
                    side_h,
                    6.0 * u,
                    Color {
                        A: 120,
                        R: 0,
                        G: 0,
                        B: 0,
                    },
                )?;
                canvas.glyph(PLAY, 14.0 * u, white(230), gx + side_w * 0.5, cy)?;
            }
        }
        ExtraFace::Followers { reading } => {
            paint_counter(canvas, '\u{E716}', reading.as_ref(), x, w, cy, u)?;
        }
        ExtraFace::Views { reading } => {
            paint_counter(canvas, '\u{E7B3}', reading.as_ref(), x, w, cy, u)?;
        }
        ExtraFace::Mic { state } => {
            let (icon, color) = match state {
                MicState::Muted => (glyph::MIC_OFF, RED),
                MicState::Live => (glyph::MICROPHONE, ink()),
                MicState::InUse => (glyph::MICROPHONE, GREEN),
                MicState::Missing => (glyph::MIC_OFF, ink_dim()),
            };
            canvas.glyph(icon, 16.0 * u, color, x + w * 0.5, cy)?;
            if *state == MicState::InUse {
                canvas.fill_circle(x + w * 0.5 + 8.0 * u, cy - 8.0 * u, 2.4 * u, GREEN)?;
            }
        }
        ExtraFace::Storage { free, used_pct } => {
            let style = text_style(12.5 * u, true, ink());
            let (tw, _) = canvas.measure(free, style, w)?;
            centered_text(
                canvas,
                free,
                style,
                x + (w - tw) * 0.5,
                cy - 4.0 * u,
                tw + 4.0 * u,
            )?;
            let (bw, bh) = (w - 22.0 * u, 3.0 * u);
            let (bx, by) = (x + 11.0 * u, cy + 9.0 * u);
            canvas.fill_rounded(bx, by, bw, bh, bh * 0.5, white(44))?;
            let fill = bw * f32::from(*used_pct) / 100.0;
            if fill > 0.5 {
                let color = if *used_pct >= 90 {
                    RED
                } else {
                    crate::gfx::ui_accent_color()
                };
                canvas.fill_rounded(bx, by, fill.min(bw), bh, bh * 0.5, color)?;
            }
        }
        ExtraFace::Trash { items } => {
            let side = 26.0 * u;
            let full = *items > 0;
            let icon_x = x + 9.0 * u;
            match bin_icon(full) {
                Some(icon) => canvas.image(icon, icon_x, cy - side * 0.5, side, side, 0.0)?,
                None => canvas.glyph('\u{E74D}', 16.0 * u, ink(), icon_x + side * 0.5, cy)?,
            }
            if full {
                let text = if *items > 99 {
                    "99+".to_owned()
                } else {
                    items.to_string()
                };
                centered_text(
                    canvas,
                    &text,
                    text_style(11.5 * u, true, ink()),
                    icon_x + side + 3.0 * u,
                    cy,
                    22.0 * u,
                )?;
            }
        }
    }
    Ok(())
}
