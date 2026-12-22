//! The liquid metal of the Chroma themes: a slow, folded surface lit like polished
//! steel, with a bevel that follows the edge of the shape it fills.
//!
//! The folds are smooth, so they are worked out on a coarse grid; only the light is
//! looked up for every pixel. That keeps a whole Start panel within a few milliseconds.

/// Pixels between two points of the grid where the folds are worked out.
const STEP: usize = 4;
/// Width of the bevel inside the edge, in DIPs.
const BEVEL: f32 = 9.0;
/// Size of a fold, in DIPs.
const FOLD: f32 = 33.0;
/// How steep the folds are.
const RELIEF: f32 = 16.0;

/// The room the metal reflects, by how far the surface leans towards the light.
const LEAN: [f32; 14] = [
    -3.0, -1.5, -1.1, -0.85, -0.6, -0.35, -0.1, 0.1, 0.3, 0.5, 0.75, 1.0, 1.4, 3.0,
];
const LIGHT: [f32; 14] = [
    0.70, 0.76, 0.45, 0.62, 0.80, 0.86, 0.74, 0.70, 0.84, 0.98, 1.0, 0.86, 0.93, 0.97,
];
const DARK: [f32; 14] = [
    0.14, 0.34, 0.58, 0.20, 0.13, 0.05, 0.03, 0.09, 0.19, 0.23, 0.08, 0.04, 0.42, 0.16,
];
/// Entries of the light table between the ends of [`LEAN`].
const TABLE: usize = 512;

/// What to fill: a rounded rectangle inside a picture of `width` × `height` pixels.
#[derive(Clone, Copy, Debug)]
pub struct Metal {
    pub width: usize,
    pub height: usize,
    /// Pixels per DIP.
    pub scale: f32,
    /// Left, top, width and height of the shape in pixels of the picture.
    pub shape: [f32; 4],
    /// Corner radius of the shape in pixels.
    pub radius: f32,
    /// Where the pattern starts, in DIPs, so that neighbours do not look the same.
    pub origin: (f32, f32),
    pub seconds: f32,
    pub dark: bool,
    /// Panels full of text use a calmer metal than the bar and the island.
    pub calm: bool,
}

/// Height of the liquid at a point (in DIPs).
fn height(x: f32, y: f32, t: f32) -> f32 {
    let mut a = (x * 0.86 + y * 0.5) / FOLD;
    let mut b = (y * 0.86 - x * 0.5) / FOLD * 0.72;
    for (amp, k, phase, speed) in [
        (1.0, 0.62, 0.0, 0.23),
        (0.75, 1.05, 1.7, -0.31),
        (0.5, 1.75, 4.1, 0.27),
        (0.24, 2.9, 2.6, -0.22),
    ] {
        let next = a + amp * (k * b + phase + speed * t + 0.3 * a).sin();
        b += amp * (k * 0.93 * a + 2.1 * phase + 1.3 - speed * 0.8 * t - 0.25 * b).sin();
        a = next;
    }
    (a * 0.95 + 0.1 * t).sin()
        + 0.6 * (b * 1.25 + 1.0 - 0.17 * t).sin()
        + 0.35 * ((a + b) * 0.8 + 0.2 * t).sin()
}

/// Brightness (0..=1) for every lean, plain in the middle of a calm panel.
fn light_table(dark: bool, calm: bool) -> [f32; TABLE] {
    let tones = if dark { &DARK } else { &LIGHT };
    let (first, last) = (LEAN[0], LEAN[LEAN.len() - 1]);
    let mut at = 1;
    std::array::from_fn(|i| {
        let lean = first + (last - first) * i as f32 / (TABLE - 1) as f32;
        while at < LEAN.len() - 1 && lean > LEAN[at] {
            at += 1;
        }
        let part = (lean - LEAN[at - 1]) / (LEAN[at] - LEAN[at - 1]);
        let tone = tones[at - 1] + (tones[at] - tones[at - 1]) * part;
        match (calm, dark) {
            (false, _) => tone,
            (true, true) => tone * 0.72,
            (true, false) => 0.86 + (tone - 0.70) * 0.47,
        }
    })
}

/// Paints the metal as opaque BGRA. Outside the shape it goes on as its edge, so the
/// caller cuts it with the exact outline. `lift` raises the top edge at a column (in
/// pixels), for a bar that bulges under the pointer.
#[must_use]
pub fn paint(metal: &Metal, lift: impl Fn(f32) -> f32) -> Vec<u8> {
    let Metal {
        width,
        height: rows,
        scale,
        shape: [left, top, w, h],
        ..
    } = *metal;
    let (columns, lines) = (width / STEP + 3, rows / STEP + 3);
    let step = STEP as f32;
    let mut heights = Vec::with_capacity(columns * lines);
    for line in 0..lines {
        for column in 0..columns {
            let x = (column as f32 - 1.0) * step / scale + metal.origin.0;
            let y = (line as f32 - 1.0) * step / scale + metal.origin.1;
            heights.push(height(x, y, metal.seconds));
        }
    }
    // Slope at every point of the grid, softened where it gets very steep.
    let node = |column: usize, line: usize| heights[line * columns + column];
    let per_dip = RELIEF * scale / (2.0 * step);
    let mut slopes = Vec::with_capacity(columns * lines);
    for line in 0..lines {
        for column in 0..columns {
            let across = node((column + 1).min(columns - 1), line) - node(column.max(1) - 1, line);
            let down = node(column, (line + 1).min(lines - 1)) - node(column, line.max(1) - 1);
            let (gx, gy) = (across * per_dip, down * per_dip);
            let soft = 1.0 / (1.0 + 0.25 * (gx * gx + gy * gy)).sqrt();
            slopes.push((gx * soft, gy * soft));
        }
    }

    let calm = light_table(metal.dark, metal.calm);
    let edge = light_table(metal.dark, false);
    let (first, last) = (LEAN[0], LEAN[LEAN.len() - 1]);
    let per_lean = (TABLE - 1) as f32 / (last - first);
    let bevel = BEVEL * scale;
    let middle = top + h * 0.5;
    let blue = if metal.dark { 1.12 } else { 1.0 };
    let lifts: Vec<f32> = (0..width).map(|x| lift(x as f32 + 0.5).max(0.0)).collect();
    let mut out = Vec::with_capacity(width * rows * 4);
    for row in 0..rows {
        let gy = row as f32 / step;
        let line = gy as usize;
        let fy = gy - line as f32;
        let upper = &slopes[(line + 1) * columns..(line + 2) * columns];
        let lower = &slopes[((line + 2).min(lines - 1)) * columns..];
        for (column, &raised) in lifts.iter().enumerate() {
            let gx = column as f32 / step;
            let cell = gx as usize;
            let fx = gx - cell as f32;
            let mix = |a: f32, b: f32, c: f32, d: f32| {
                let near = a + (b - a) * fx;
                near + (c + (d - c) * fx - near) * fy
            };
            let (a, b) = (upper[cell + 1], upper[cell + 2]);
            let (c, d) = (lower[cell + 1], lower[cell + 2]);
            let mut lean_x = mix(a.0, b.0, c.0, d.0);
            let mut lean_y = mix(a.1, b.1, c.1, d.1);

            // Distance to the edge and the way out of the shape.
            let x = column as f32 + 0.5;
            let mut y = row as f32 + 0.5;
            if raised > 0.0 && y < middle {
                y = middle - (middle - y) * (middle - top) / (middle - top + raised);
            }
            let (dx, dy) = (x - left - w * 0.5, y - middle);
            let qx = dx.abs() - w * 0.5 + metal.radius;
            let qy = dy.abs() - h * 0.5 + metal.radius;
            let (inside, nx, ny) = if qx > 0.0 && qy > 0.0 {
                let far = (qx * qx + qy * qy).sqrt();
                (metal.radius - far, qx / far, qy / far)
            } else if qx > qy {
                (metal.radius - qx, 1.0, 0.0)
            } else {
                (metal.radius - qy, 0.0, 1.0)
            };
            let mut rim = 0.0;
            if inside < bevel {
                let near = (1.0 - inside.max(0.0) / bevel).powi(2) * 2.2;
                rim = near.min(1.0);
                let kept = 1.0 - rim * 0.7;
                // The way the surface falls at the edge.
                lean_x = lean_x * kept - nx * near * dx.signum();
                lean_y = lean_y * kept - ny * near * dy.signum();
            }

            let lean = lean_x * 0.55 + lean_y * 0.85;
            let at = ((lean.clamp(first, last) - first) * per_lean) as usize;
            let tone = (calm[at] + (edge[at] - calm[at]) * rim).clamp(0.0, 1.0) * 255.0;
            let cool = (lean_x * 0.5 + 0.5).clamp(0.0, 1.0);
            let warm = if tone < 250.0 { cool } else { 0.0 };
            out.extend_from_slice(&[
                (tone * (1.0 + (blue - 1.0) * cool)).min(255.0) as u8,
                (tone * (1.0 - 0.02 * warm)) as u8,
                (tone * (1.0 - 0.045 * warm)) as u8,
                255,
            ]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pill(dark: bool, seconds: f32) -> Metal {
        Metal {
            width: 200,
            height: 50,
            scale: 1.25,
            shape: [0.0, 0.0, 200.0, 50.0],
            radius: 25.0,
            origin: (0.0, 0.0),
            seconds,
            dark,
            calm: false,
        }
    }

    fn mean(pixels: &[u8]) -> f32 {
        pixels.chunks(4).map(|p| f32::from(p[1])).sum::<f32>() / (pixels.len() / 4) as f32
    }

    #[test]
    fn each_metal_is_opaque_and_keeps_its_tone() {
        for (dark, range) in [(false, 170.0..240.0), (true, 5.0..60.0)] {
            let pixels = paint(&pill(dark, 0.0), |_| 0.0);
            assert_eq!(pixels.len(), 200 * 50 * 4);
            assert!(pixels.chunks(4).all(|p| p[3] == 255));
            let tone = mean(&pixels);
            assert!(range.contains(&tone), "{dark} {tone}");
        }
    }

    #[test]
    fn it_flows_smoothly_with_time() {
        let change = |a: f32, b: f32| {
            let (a, b) = (
                paint(&pill(false, a), |_| 0.0),
                paint(&pill(false, b), |_| 0.0),
            );
            let total: u32 = a
                .iter()
                .zip(&b)
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum();
            total as f32 / a.len() as f32
        };
        assert_eq!(change(1.0, 1.0), 0.0);
        assert!(change(1.0, 1.05) < change(1.0, 2.0));
        assert!(change(1.0, 1.05) < 4.0);
    }

    #[test]
    fn odd_sizes_and_bulges_never_leave_the_picture() {
        for (width, height) in [(1, 1), (3, 7), (4, 4), (5, 9), (64, 33)] {
            let metal = Metal {
                width,
                height,
                ..pill(true, 9.0)
            };
            assert_eq!(paint(&metal, |x| x * 0.1).len(), width * height * 4);
        }
    }
}
