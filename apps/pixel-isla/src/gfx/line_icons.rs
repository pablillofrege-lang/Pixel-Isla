//! Outline icons drawn with strokes, for the ones Windows' icon font has otherwise.

use anyhow::Result;
use windows::UI::Color;

use super::Canvas;
use crate::bar::weather::Condition;

/// Side of the square the shapes are written in.
const GRID: f32 = 24.0;

/// Private code points: the icons of the tabs that are not in Windows' font.
pub const CLIPBOARD: char = '\u{100001}';
pub const SLIDERS: char = '\u{100002}';
pub const SIX_DOTS: char = '\u{100003}';
pub const MOON: char = '\u{100004}';
/// Windows' own code: every bell of the island is this outline.
pub const BELL: char = '\u{EA8F}';

struct Pen<'a> {
    canvas: &'a Canvas<'a>,
    left: f32,
    top: f32,
    unit: f32,
    stroke: f32,
    color: Color,
}

impl Pen<'_> {
    fn path(&self, points: &[(f32, f32)], closed: bool) -> Result<()> {
        let points: Vec<_> = points
            .iter()
            .map(|&(x, y)| (self.left + x * self.unit, self.top + y * self.unit))
            .collect();
        self.canvas
            .stroke_path(&points, closed, self.stroke, self.color)
    }

    fn dot(&self, x: f32, y: f32, radius: f32) -> Result<()> {
        self.canvas.fill_circle(
            self.left + x * self.unit,
            self.top + y * self.unit,
            radius * self.unit,
            self.color,
        )
    }
}

/// Points of an arc, in degrees clockwise from the right.
fn arc((x, y): (f32, f32), radius: f32, from: f32, to: f32) -> impl Iterator<Item = (f32, f32)> {
    const STEPS: u8 = 12;
    (0..=STEPS).map(move |i| {
        let angle = (from + (to - from) * f32::from(i) / f32::from(STEPS)).to_radians();
        (x + radius * angle.cos(), y + radius * angle.sin())
    })
}

/// A box with round corners.
fn round_box(left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> Vec<(f32, f32)> {
    let r = radius;
    arc((left + r, top + r), r, 180.0, 270.0)
        .chain(arc((right - r, top + r), r, 270.0, 360.0))
        .chain(arc((right - r, bottom - r), r, 0.0, 90.0))
        .chain(arc((left + r, bottom - r), r, 90.0, 180.0))
        .collect()
}

fn pen<'a>(canvas: &'a Canvas<'a>, size: f32, color: Color, cx: f32, cy: f32) -> Pen<'a> {
    Pen {
        canvas,
        left: cx - size * 0.5,
        top: cy - size * 0.5,
        unit: size / GRID,
        stroke: 2.0 * size / GRID,
        color,
    }
}

fn paint_bell(pen: &Pen<'_>) -> Result<()> {
    // Down one side of the bell, to its rim.
    let side = |t: f32| {
        let rest = 1.0 - t;
        let along = |points: [f32; 4]| {
            points[0] * rest.powi(3)
                + 3.0 * points[1] * rest * rest * t
                + 3.0 * points[2] * rest * t * t
                + points[3] * t.powi(3)
        };
        (along([6.0, 6.0, 3.0, 3.0]), along([8.0, 15.0, 17.0, 17.0]))
    };
    let left = (0..=10u8).rev().map(|i| side(f32::from(i) / 10.0));
    let right = (0..=10u8).map(|i| {
        let (x, y) = side(f32::from(i) / 10.0);
        (24.0 - x, y)
    });
    let outline: Vec<_> = left
        .chain(arc((12.0, 8.0), 6.0, 180.0, 360.0))
        .chain(right)
        .collect();
    pen.path(&outline, true)?;
    let clapper: Vec<_> = arc((12.0, 20.0), 2.0, 30.0, 150.0).collect();
    pen.path(&clapper, false)
}

/// The bell with a stroke of its own, for the big one of an empty tab.
pub fn bell(
    canvas: &Canvas<'_>,
    (size, stroke): (f32, f32),
    color: Color,
    cx: f32,
    cy: f32,
) -> Result<()> {
    paint_bell(&Pen {
        stroke,
        ..pen(canvas, size, color, cx, cy)
    })
}

/// A disc bitten by another one.
fn moon() -> Vec<(f32, f32)> {
    let mut moon: Vec<_> = arc((12.0, 12.0), 9.0, -10.0, 280.0).collect();
    moon.extend(arc((16.5, 7.5), 5.5, 215.0, 55.0));
    moon
}

/// Draws one of the icons above; `false` for any other character.
pub fn tab(
    canvas: &Canvas<'_>,
    icon: char,
    size: f32,
    color: Color,
    cx: f32,
    cy: f32,
) -> Result<bool> {
    let pen = pen(canvas, size, color, cx, cy);
    match icon {
        CLIPBOARD => {
            pen.path(&round_box(8.0, 2.0, 16.0, 6.0, 1.0), true)?;
            let mut board: Vec<_> = vec![(16.0, 4.0)];
            board.extend(arc((18.0, 6.0), 2.0, 270.0, 360.0));
            board.extend(arc((18.0, 20.0), 2.0, 0.0, 90.0));
            board.extend(arc((6.0, 20.0), 2.0, 90.0, 180.0));
            board.extend(arc((6.0, 6.0), 2.0, 180.0, 270.0));
            board.push((8.0, 4.0));
            pen.path(&board, false)?;
        }
        SLIDERS => {
            for (y, gap, knob) in [
                (4.0, (10.0, 14.0), 14.0),
                (12.0, (8.0, 12.0), 8.0),
                (20.0, (12.0, 16.0), 16.0),
            ] {
                pen.path(&[(3.0, y), (gap.0, y)], false)?;
                pen.path(&[(gap.1, y), (21.0, y)], false)?;
                pen.path(&[(knob, y - 2.0), (knob, y + 2.0)], false)?;
            }
        }
        BELL => paint_bell(&pen)?,
        MOON => pen.path(&moon(), true)?,
        SIX_DOTS => {
            for x in [5.0, 12.0, 19.0] {
                for y in [8.0, 16.0] {
                    pen.dot(x, y, 1.7)?;
                }
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The outline of a cloud `up` units higher.
fn cloud(up: f32) -> Vec<(f32, f32)> {
    let mut points: Vec<_> = arc((9.0, 12.0), 7.0, 90.0, 344.0).collect();
    points.extend(arc((17.5, 14.5), 4.5, 270.0, 450.0));
    for point in &mut points {
        point.1 -= up;
    }
    points
}

/// The weather as an outline, inside the square centred at `(cx, cy)`.
pub fn weather(
    canvas: &Canvas<'_>,
    condition: Option<Condition>,
    is_day: bool,
    size: f32,
    color: Color,
    cx: f32,
    cy: f32,
) -> Result<()> {
    let pen = pen(canvas, size, color, cx, cy);
    let strokes = |lines: &[[(f32, f32); 2]]| -> Result<()> {
        lines.iter().try_for_each(|line| pen.path(line, false))
    };
    match condition {
        Some(Condition::Clear) if is_day => {
            pen.path(
                &arc((12.0, 12.0), 4.0, 0.0, 360.0).collect::<Vec<_>>(),
                true,
            )?;
            for step in 0..8u8 {
                let (sin, cos) = (f32::from(step) * 45.0).to_radians().sin_cos();
                pen.path(
                    &[
                        (12.0 + 8.0 * cos, 12.0 + 8.0 * sin),
                        (12.0 + 10.0 * cos, 12.0 + 10.0 * sin),
                    ],
                    false,
                )?;
            }
            Ok(())
        }
        Some(Condition::Clear) => pen.path(&moon(), true),
        Some(Condition::Cloudy) | None => pen.path(&cloud(0.0), true),
        Some(Condition::Rain) => {
            pen.path(&cloud(3.0), true)?;
            strokes(&[
                [(8.0, 19.0), (8.0, 22.0)],
                [(12.0, 20.0), (12.0, 23.0)],
                [(16.0, 19.0), (16.0, 22.0)],
            ])
        }
        Some(Condition::Snow) => {
            pen.path(&cloud(3.0), true)?;
            for (x, y) in [(8.0, 19.5), (12.0, 22.0), (16.0, 19.5)] {
                pen.dot(x, y, 1.3)?;
            }
            Ok(())
        }
        Some(Condition::Thunderstorm) => {
            pen.path(&cloud(3.0), true)?;
            pen.path(
                &[(13.0, 11.0), (9.5, 16.5), (14.0, 16.5), (10.5, 22.0)],
                false,
            )
        }
        Some(Condition::Fog) => {
            pen.path(&cloud(3.0), true)?;
            strokes(&[[(6.0, 19.0), (18.0, 19.0)], [(8.0, 22.5), (16.0, 22.5)]])
        }
    }
}
