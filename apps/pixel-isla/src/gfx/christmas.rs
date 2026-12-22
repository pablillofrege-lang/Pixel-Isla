//! What the Christmas theme hangs on every surface: snow, lights and holly.

use anyhow::Result;
use pixel_config::SurfaceTheme;
use pixel_core::island::snow;
use windows::UI::Color;

use super::{Canvas, Gfx, ui_surface};

/// How long a light keeps its strength in the bar, which paints them.
pub(crate) const TWINKLE_MS: u32 = 900;
/// A light at this distance of the pointer no longer notices it.
const GLOW_REACH: f32 = 70.0;

const SNOW: Color = rgb(238, 243, 250);
const WIRE: Color = rgb(36, 74, 48);
const LEAF: Color = rgb(38, 128, 66);
const LEAF_LIGHT: Color = rgb(74, 168, 98);
const BERRY: Color = rgb(226, 48, 56);
/// The colours of the lights, in order.
pub(crate) const LIGHTS: [Color; 4] = [
    rgb(255, 84, 84),
    rgb(255, 206, 84),
    rgb(96, 220, 128),
    rgb(104, 176, 255),
];

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

fn faded(color: Color, opacity: f32) -> Color {
    Color {
        A: (f32::from(color.A) * opacity.clamp(0.0, 1.0)).round() as u8,
        ..color
    }
}

pub(crate) fn is_christmas() -> bool {
    ui_surface() == SurfaceTheme::Christmas
}

/// Number of the twinkle due now; 0 with any other theme.
pub(crate) fn twinkle() -> u32 {
    if cfg!(test) || !is_christmas() || super::metal_still() {
        return 0;
    }
    super::elapsed_ms() / TWINKLE_MS
}

/// How much a light at `x` notices the pointer: 1 under it, 0 far away.
#[must_use]
pub(crate) fn glow(x: f32, pointer: Option<f32>) -> f32 {
    pointer.map_or(0.0, |at| (1.0 - (x - at).abs() / GLOW_REACH).max(0.0))
}

impl Gfx {
    /// A soft flake of `size` pixels.
    pub(crate) fn flake(
        &self,
        size: u32,
    ) -> Result<windows::UI::Composition::CompositionSurfaceBrush> {
        self.canvas(size, size, |canvas| {
            let middle = size as f32 * 0.5;
            for (radius, opacity) in [(1.0, 0.18), (0.78, 0.3), (0.56, 0.5), (0.36, 0.8)] {
                canvas.fill_circle(middle, middle, middle * radius, faded(SNOW, opacity))?;
            }
            Ok(())
        })
    }
}

impl Canvas<'_> {
    /// Snow that settled on a line from `x` of `width`, whose ends are as round as
    /// `radius`: `thick` at the most, all of it above `y`.
    pub fn snow_line(
        &self,
        (x, y): (f32, f32),
        width: f32,
        radius: f32,
        thick: f32,
        scale: f32,
        seed: u32,
    ) -> Result<()> {
        if width < 2.0 {
            return Ok(());
        }
        let radius = radius.min(width * 0.5);
        // The snow does not hold on the steep part of the corners.
        let inset = radius * 0.6;
        let steps = ((width - inset * 2.0) / (2.0 * scale)).ceil().max(2.0) as usize;
        let mut top = Vec::with_capacity(steps * 2 + 2);
        let mut under = Vec::with_capacity(steps + 1);
        for step in 0..=steps {
            let along = inset + (width - inset * 2.0) * step as f32 / steps as f32;
            let corner = (radius - along.min(width - along)).max(0.0);
            let base = y + radius - (radius * radius - corner * corner).max(0.0).sqrt();
            let end = (step.min(steps - step) as f32 * 0.25).min(1.0);
            let height = thick * end * (0.4 + 0.6 * snow::drift(along / scale, seed));
            top.push((x + along, base - height));
            under.push((x + along, base + 0.8 * scale));
        }
        top.extend(under.into_iter().rev());
        self.fill_polygon(&top, SNOW)
    }

    /// The snow at the bottom of a screen: from side to side, `thick` at the most.
    pub fn settled_snow(
        &self,
        width: f32,
        bottom: f32,
        thick: f32,
        scale: f32,
        seed: u32,
    ) -> Result<()> {
        let steps = (width / (2.0 * scale)).ceil() as usize;
        let mut edge: Vec<_> = (0..=steps)
            .map(|step| {
                let x = width * step as f32 / steps as f32;
                let height = thick * (0.6 + 0.4 * snow::drift(x / scale, seed));
                (x, bottom - height)
            })
            .collect();
        edge.extend([(width, bottom), (0.0, bottom)]);
        self.fill_polygon(&edge, SNOW)
    }

    /// One light with its halo; `strength` from 0 (off) to 1.
    pub fn light(&self, x: f32, y: f32, radius: f32, color: Color, strength: f32) -> Result<()> {
        for (size, opacity) in [(3.2, 0.10), (2.4, 0.16), (1.7, 0.26)] {
            self.fill_circle(x, y, radius * size, faded(color, opacity * strength))?;
        }
        self.fill_circle(x, y, radius, faded(color, 0.45 + 0.55 * strength))?;
        let shine = faded(rgb(255, 255, 255), 0.3 + 0.55 * strength);
        self.fill_circle(x - radius * 0.25, y - radius * 0.3, radius * 0.35, shine)
    }

    /// A string of lights hanging from `y`, between `x` and `x + width`.
    pub fn garland(
        &self,
        (x, y): (f32, f32),
        width: f32,
        scale: f32,
        pointer: Option<f32>,
    ) -> Result<()> {
        let gaps = (width / (30.0 * scale)).round().max(1.0) as usize;
        let step = width / gaps as f32;
        let sag = 2.4 * scale;
        for gap in 0..gaps {
            let from = x + step * gap as f32;
            let mut last = (from, y);
            for part in 1..=6 {
                let t = part as f32 / 6.0;
                let next = (from + step * t, y + sag * 4.0 * t * (1.0 - t));
                self.line(last.0, last.1, next.0, next.1, 0.9 * scale, WIRE)?;
                last = next;
            }
        }
        let phase = twinkle() as f32;
        for index in 0..=gaps {
            let at = x + step * index as f32;
            let near = glow(at / scale, pointer);
            let blink = 0.5 + 0.35 * (phase * 1.9 + index as f32 * 2.4).sin();
            self.light(
                at,
                y + 1.6 * scale,
                (1.7 + 0.7 * near) * scale,
                LIGHTS[index % LIGHTS.len()],
                blink.max(near),
            )?;
        }
        Ok(())
    }

    /// Two leaves of holly and three berries, `size` wide, around (`x`, `y`).
    pub fn holly(&self, x: f32, y: f32, size: f32) -> Result<()> {
        for (side, color) in [(-1.0_f32, LEAF), (1.0, LEAF_LIGHT)] {
            // From the berries to the point, with the lobes of the edge.
            let mut edge = Vec::with_capacity(22);
            for way in [1.0_f32, -1.0] {
                for step in 0..=10 {
                    let step = if way > 0.0 { step } else { 10 - step };
                    let t = step as f32 / 10.0;
                    let lobe = if step % 2 == 0 { 0.72 } else { 1.0 };
                    let half = (t * std::f32::consts::PI).sin() * 0.2 * lobe * way;
                    let (along, across) = (t * 0.56, half);
                    // Leaves point outwards and a little up.
                    edge.push((
                        x + side * size * (along * 0.94 + across * 0.34 * side),
                        y + size * (across * 0.94 * side - along * 0.34),
                    ));
                }
            }
            self.fill_polygon(&edge, color)?;
        }
        for (dx, dy) in [(-0.09, 0.05), (0.09, 0.05), (0.0, -0.09)] {
            let (cx, cy, r) = (x + dx * size, y + dy * size, size * 0.1);
            self.fill_circle(cx, cy, r, BERRY)?;
            let shine = faded(rgb(255, 255, 255), 0.6);
            self.fill_circle(cx - r * 0.3, cy - r * 0.3, r * 0.28, shine)?;
        }
        Ok(())
    }

    /// The snow of a panel: some flakes on its background and a line on its top edge.
    pub(super) fn snowy_panel(&self, area: [f32; 4], radius: f32, scale: f32) -> Result<()> {
        let [x, y, width, height] = area;
        let seed = (width / scale) as u32;
        for flake in snow::fall(width / scale, height / scale, seed)
            .iter()
            .flat_map(|group| &group.flakes)
        {
            let r = flake.diameter * 0.4 * scale;
            let inside = |at: f32, size: f32| at * scale > r + 2.0 && at * scale < size - r - 2.0;
            if inside(flake.x, width) && inside(flake.y, height) {
                let (cx, cy) = (x + flake.x * scale, y + flake.y * scale);
                self.fill_circle(cx, cy, r, faded(SNOW, flake.opacity * 0.3))?;
            }
        }
        let thick = 3.2 * scale;
        self.snow_line((x, y + thick), width, radius, thick, scale, seed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_notices_the_pointer_only_when_it_is_near() {
        assert!((glow(100.0, Some(100.0)) - 1.0).abs() < 1e-6);
        assert!(glow(100.0, Some(130.0)) > 0.5);
        assert!(glow(100.0, Some(300.0)).abs() < 1e-6);
        assert!(glow(100.0, None).abs() < 1e-6);
    }
}
