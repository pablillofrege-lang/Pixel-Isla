//! The closed island while there is music: cover on the left, bars on the right.

use anyhow::Result;
use pixel_config::VisualizerStyle;
use pixel_core::island::{
    Shape,
    geometry::{NOTCH_PILL_HEIGHT, PILL_HEIGHT, PILL_WIDTH, title_pill_width},
    spectrum::BANDS,
};
use pixel_shell::icons::IconImage;
use windows::{
    UI::{
        Color,
        Composition::{ContainerVisual, SpriteVisual},
    },
    core::Interface,
};
use windows_numerics::{Vector2, Vector3};

use super::paint_cover;
use crate::{
    gfx::{Gfx, TextStyle, add_visual},
    island::{module::PillTimer, modules::widgets::paint_progress_arc},
};

// The cover and the dots, for a pill 36 high:
// see `inner_scale`. The dots are further apart sideways than upwards.
const COVER: f32 = 24.0;
const COVER_LEFT: f32 = 12.0;
const COVER_RADIUS: f32 = 4.0;
const DOTS_RIGHT: f32 = 12.8;
const DOT: f32 = 3.0;
const DOT_PITCH_X: f32 = 5.5;
const DOT_PITCH_Y: f32 = 4.5;
const BARS_RIGHT: f32 = 12.0;
const ROWS: usize = 4;
// The timer, also measured there.
const TIMER_RING: f32 = 17.0;
const TIMER_STROKE: f32 = 2.6;
const TIMER_GAP: f32 = 1.5;
const TIMER_SIZE: f32 = 11.4;
const TIMER_RIGHT: f32 = 12.2;
// The title and the artist share one line: the
// cover 14 from the side, the title 10 after it and the artist 7 after the title.
const LABEL_COVER_LEFT: f32 = 14.0;
const LABEL_GAP: f32 = 10.0;
const LABEL_SIZE: f32 = 14.7;
const ARTIST_GAP: f32 = 7.0;
/// Less room than this and the artist is left out instead of showing a lone «…».
const ARTIST_MIN: f32 = 24.0;
const TITLE_ALPHA: u8 = 240;
const ARTIST_ALPHA: u8 = 128;

/// Where the artist goes on the line of the title: `(x, width)`, or `None`
/// when the title leaves no room for it.
fn artist_span(title_width: f32, line_width: f32, scale: f32) -> Option<(f32, f32)> {
    let x = title_width + ARTIST_GAP * scale;
    let width = line_width - x;
    (width >= ARTIST_MIN * scale).then_some((x, width))
}

/// Sizes what is inside the pill by its height. The notch is taller, so the cover and the dots grow with it.
fn inner_scale(shape: Shape, scale: f32) -> f32 {
    match shape {
        Shape::Island => scale,
        Shape::Notch => scale * NOTCH_PILL_HEIGHT / PILL_HEIGHT,
    }
}

/// `[column][row]`, row 0 at the bottom.
type Grid = [[bool; ROWS]; BANDS];

/// Which dots shine. The bottom row always does: it is all a pause leaves.
pub fn lit(levels: [u8; BANDS], playing: bool) -> Grid {
    levels.map(|level| std::array::from_fn(|row| row == 0 || (playing && row < usize::from(level))))
}

pub struct Pill {
    root: ContainerVisual,
    dots: Option<Dots>,
    bars: Option<Bars>,
    width_dip: f32,
}

struct Dots {
    visuals: [[SpriteVisual; ROWS]; BANDS],
    shown: Grid,
}

struct Bars {
    visuals: [SpriteVisual; BANDS],
    shown: [u8; BANDS],
}

impl Pill {
    /// `height` in pixels. Widens to `title_pill_width` when `label` has a non-empty title.
    #[cfg(test)]
    pub fn build(
        gfx: &Gfx,
        cover: Option<&IconImage>,
        height: f32,
        scale: f32,
        visualizer: bool,
    ) -> Result<Self> {
        Self::build_with_label(gfx, cover, None, height, scale, visualizer)
    }

    #[cfg(test)]
    pub fn build_with_label(
        gfx: &Gfx,
        cover: Option<&IconImage>,
        label: Option<(&str, &str)>,
        height: f32,
        scale: f32,
        visualizer: bool,
    ) -> Result<Self> {
        Self::build_styled(
            gfx,
            cover,
            label,
            Shape::Island,
            height,
            scale,
            visualizer,
            VisualizerStyle::Pixels,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_styled(
        gfx: &Gfx,
        cover: Option<&IconImage>,
        label: Option<(&str, &str)>,
        shape: Shape,
        height: f32,
        scale: f32,
        visualizer: bool,
        style: VisualizerStyle,
        ink: Option<Color>,
        timer: Option<&PillTimer>,
    ) -> Result<Self> {
        let label = label.filter(|(title, _)| !title.trim().is_empty());
        let inner = inner_scale(shape, scale);
        // With a title the cover keeps the margin measured in that pill.
        let (width_dip, cover_left) = if label.is_some() {
            (title_pill_width(shape), LABEL_COVER_LEFT * scale)
        } else {
            (PILL_WIDTH, COVER_LEFT * inner)
        };
        let c = &gfx.compositor;
        let width = width_dip * scale;
        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(width, height))?;
        let layers = root.Children()?;
        // Drawn without a cover too: with the visualizer off there would be
        // nothing else in the pill.
        let side = (COVER * inner).round().max(1.0);
        let brush = gfx.canvas(side as u32, side as u32, |canvas| {
            paint_cover(canvas, cover, side, COVER_RADIUS * inner)
        })?;
        add_visual(
            c,
            &layers,
            &brush.cast()?,
            cover_left,
            (height - side) / 2.0,
            side,
            side,
        )?;
        let mut dots_left = width - DOTS_RIGHT * inner;
        let accent = ink.unwrap_or_else(crate::gfx::ui_accent_color);
        let (dots, bars) = if let Some(timer) = timer {
            // The timer takes the place of the visualizer, and the pill keeps its size.
            let style = TextStyle {
                size: TIMER_SIZE * inner,
                bold: true,
                mono: true,
                color: crate::gfx::ui_text(),
            };
            let ring = (TIMER_RING * inner).round();
            let room = (width * 0.5).ceil();
            let mut left = 0.0;
            let brush = gfx.canvas(room as u32, height.ceil() as u32, |canvas| {
                let (text_w, text_h) = canvas.measure(&timer.label, style, room)?;
                let text_x = room - TIMER_RIGHT * inner - text_w;
                canvas.text(
                    &timer.label,
                    style,
                    text_x,
                    (height - text_h) * 0.5,
                    text_w + 2.0,
                )?;
                left = text_x - TIMER_GAP * inner - ring;
                let stroke = TIMER_STROKE * inner;
                let (x, y, r) = (left + ring * 0.5, height * 0.5, (ring - stroke) * 0.5);
                canvas.stroke_circle(x, y, r, stroke, crate::gfx::ui_text_alpha(60))?;
                paint_progress_arc(
                    canvas,
                    x,
                    y,
                    r,
                    timer.progress,
                    stroke,
                    crate::gfx::ui_text(),
                )
            })?;
            add_visual(
                c,
                &layers,
                &brush.cast()?,
                (width - room).round(),
                0.0,
                room,
                height.ceil(),
            )?;
            dots_left = width - room + left;
            (None, None)
        } else if visualizer && style == VisualizerStyle::Bars {
            let bar_w = (3.0 * scale).round().max(2.0);
            let gap = (2.0 * scale).round().max(1.0);
            let max_h = (16.0 * scale).round().max(6.0);
            let pitch = bar_w + gap;
            let left = width - BARS_RIGHT * scale - (pitch * (BANDS - 1) as f32 + bar_w);
            dots_left = left;
            let top = (height - max_h) * 0.5;
            let bar_brush = gfx.canvas(bar_w as u32, max_h as u32, |canvas| {
                canvas.fill_rounded(0.0, 0.0, bar_w, max_h, bar_w * 0.5, accent)
            })?;
            let make_bar = |col: usize| -> Result<SpriteVisual> {
                let v = add_visual(
                    c,
                    &layers,
                    &bar_brush.cast()?,
                    left.round() + pitch * col as f32,
                    top.round(),
                    bar_w,
                    max_h,
                )?;
                v.SetCenterPoint(Vector3::new(bar_w * 0.5, max_h, 0.0))?;
                v.SetScale(Vector3::new(1.0, 0.25, 1.0))?;
                Ok(v)
            };
            (
                None,
                Some(Bars {
                    visuals: [make_bar(0)?, make_bar(1)?, make_bar(2)?, make_bar(3)?],
                    shown: [0; BANDS],
                }),
            )
        } else if visualizer {
            // Whole pixels, so that every dot and every gap look the same.
            let dot = (DOT * inner).round().max(1.0);
            let pitch_x = (DOT_PITCH_X * inner).round().max(dot + 1.0);
            let pitch_y = (DOT_PITCH_Y * inner).round().max(dot + 1.0);
            let left = width - DOTS_RIGHT * inner - (pitch_x * (BANDS - 1) as f32 + dot);
            dots_left = left;
            let top = (height - (pitch_y * (ROWS - 1) as f32 + dot)) / 2.0;
            let ink = c.CreateColorBrushWithColor(accent)?.cast()?;
            let shown = lit([0; BANDS], false);
            let place = |column: usize, row: usize, on: bool| -> Result<SpriteVisual> {
                let visual = add_visual(
                    c,
                    &layers,
                    &ink,
                    left.round() + pitch_x * column as f32,
                    top.round() + pitch_y * (ROWS - 1 - row) as f32,
                    dot,
                    dot,
                )?;
                visual.SetOpacity(opacity(on))?;
                Ok(visual)
            };
            let column = |column: usize| -> Result<[SpriteVisual; ROWS]> {
                let on = shown.get(column).copied().unwrap_or_default();
                let [a, b, c, d] = on;
                Ok([
                    place(column, 0, a)?,
                    place(column, 1, b)?,
                    place(column, 2, c)?,
                    place(column, 3, d)?,
                ])
            };
            (
                Some(Dots {
                    visuals: [column(0)?, column(1)?, column(2)?, column(3)?],
                    shown,
                }),
                None,
            )
        } else {
            (None, None)
        };
        if let Some((title, artist)) = label {
            // Where the text was measured, whatever the cover grows.
            let text_x = cover_left + (COVER + LABEL_GAP) * scale;
            let text_w = (dots_left - LABEL_GAP * scale - text_x).max(1.0);
            let surface_w = text_w.ceil().max(1.0) as u32;
            let surface_h = height.ceil().max(1.0) as u32;
            let text_brush = gfx.canvas(surface_w, surface_h, |canvas| {
                let title_style = TextStyle {
                    size: LABEL_SIZE * scale,
                    bold: false,
                    mono: false,
                    color: crate::gfx::ui_text_alpha(TITLE_ALPHA),
                };
                let artist_style = TextStyle {
                    color: crate::gfx::ui_text_alpha(ARTIST_ALPHA),
                    ..title_style
                };
                // Both in the same size, so one line and one baseline. A long
                // title is cut with «…» and pushes the artist out.
                let (title_w, title_h) = canvas.measure(title, title_style, text_w)?;
                let top = (height - title_h) * 0.5;
                canvas.text(title, title_style, 0.0, top, text_w)?;
                if !artist.trim().is_empty()
                    && let Some((x, width)) = artist_span(title_w, text_w, scale)
                {
                    canvas.text(artist, artist_style, x, top, width)?;
                }
                Ok(())
            })?;
            add_visual(c, &layers, &text_brush.cast()?, text_x, 0.0, text_w, height)?;
        }
        Ok(Self {
            root,
            dots,
            bars,
            width_dip,
        })
    }

    pub fn width_dip(&self) -> f32 {
        self.width_dip
    }

    pub fn root(&self) -> &ContainerVisual {
        &self.root
    }

    /// Only opacities/scales change, and only those of the elements that differ.
    pub fn show(&mut self, levels: [u8; BANDS], playing: bool) -> Result<()> {
        if let Some(bars) = &mut self.bars {
            let next = if playing { levels } else { [0; BANDS] };
            for ((visual, shown), level) in bars.visuals.iter().zip(&mut bars.shown).zip(next) {
                if *shown != level {
                    *shown = level;
                    let scale_y = match level {
                        0 => 0.22,
                        1 => 0.42,
                        2 => 0.65,
                        3 => 0.85,
                        _ => 1.0,
                    };
                    visual.SetScale(Vector3::new(1.0, scale_y, 1.0))?;
                }
            }
            return Ok(());
        }
        let Some(dots) = &mut self.dots else {
            return Ok(());
        };
        let next = lit(levels, playing);
        for ((visuals, shown), next) in dots.visuals.iter().zip(&dots.shown).zip(&next) {
            for ((visual, was), on) in visuals.iter().zip(shown).zip(next) {
                if was != on {
                    visual.SetOpacity(opacity(*on))?;
                }
            }
        }
        dots.shown = next;
        Ok(())
    }

    #[cfg(test)]
    pub fn opacities(&self) -> Result<Option<[[f32; ROWS]; BANDS]>> {
        let Some(dots) = &self.dots else {
            return Ok(None);
        };
        let mut read = [[0.0; ROWS]; BANDS];
        for (visuals, read) in dots.visuals.iter().zip(&mut read) {
            for (visual, read) in visuals.iter().zip(read) {
                *read = visual.Opacity()?;
            }
        }
        Ok(Some(read))
    }
}

fn opacity(on: bool) -> f32 {
    if on { 1.0 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use pixel_core::island::geometry::{NOTCH_TITLE_PILL_WIDTH, TITLE_PILL_WIDTH};

    use super::*;
    use crate::island::modules::music::tests::{composition, plain_image};

    #[test]
    fn bars_light_from_the_bottom() {
        let grid = lit([4, 0, 2, 1], true);
        assert_eq!(grid[0], [true; 4]);
        assert_eq!(grid[1], [true, false, false, false]);
        assert_eq!(grid[2], [true, true, false, false]);
        assert_eq!(lit([4; 4], false), [[true, false, false, false]; 4]);
    }

    #[test]
    fn the_pill_follows_the_levels() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let cover = plain_image(8, 8);
        for scale in [1.0, 1.59] {
            let mut pill = Pill::build(&gfx, Some(&cover), 36.0 * scale, scale, true)?;
            assert_eq!(
                pill.root().Size()?,
                Vector2::new(PILL_WIDTH * scale, 36.0 * scale)
            );
            pill.show([4, 0, 2, 1], true)?;
            assert_eq!(
                pill.opacities()?,
                Some([
                    [1.0; 4],
                    [1.0, 0.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0, 0.0]
                ])
            );
            pill.show([4; 4], false)?;
            assert_eq!(pill.opacities()?, Some([[1.0, 0.0, 0.0, 0.0]; 4]));
        }
        let mut plain = Pill::build(&gfx, None, 40.0, 1.0, false)?;
        plain.show([4; 4], true)?;
        assert_eq!(plain.opacities()?, None);
        Ok(())
    }

    #[test]
    fn the_dots_sit_where_the_design_puts_them() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let pill = Pill::build(&gfx, None, 40.0, 2.0, true)?;
        let Some(dots) = &pill.dots else {
            anyhow::bail!("the visualizer is on");
        };
        let last = &dots.visuals[3][0];
        let right = last.Offset()?.X + last.Size()?.X;
        assert!((right - (PILL_WIDTH - DOTS_RIGHT) * 2.0).abs() <= 0.5);
        let first = &dots.visuals[0][3];
        assert_eq!(first.Size()?, Vector2::new(6.0, 6.0));
        // Further apart sideways than upwards, and centred in the height.
        assert_eq!(dots.visuals[1][3].Offset()?.X - first.Offset()?.X, 11.0);
        assert_eq!(dots.visuals[0][2].Offset()?.Y - first.Offset()?.Y, 9.0);
        assert_eq!(
            first.Offset()?.Y,
            ((40.0 - (3.0 * 9.0 + 6.0)) / 2.0_f32).round()
        );
        // Row 0 is the lowest one.
        assert!(dots.visuals[0][0].Offset()?.Y > first.Offset()?.Y);
        Ok(())
    }

    #[test]
    fn a_notch_has_the_cover_and_the_dots() -> Result<()> {
        let (_queue, gfx) = composition()?;
        // A pill 48 px high: a scale of 1.2.
        let (scale, style) = (1.2, VisualizerStyle::Pixels);
        let ink = Color {
            A: 255,
            R: 82,
            G: 122,
            B: 255,
        };
        let label = Some(("ME JALO", "Fuerza Regida"));
        let build = |label| {
            Pill::build_styled(
                &gfx,
                None,
                label,
                Shape::Notch,
                48.0,
                scale,
                true,
                style,
                Some(ink),
                None,
            )
        };
        let pill = build(label)?;
        let Some(cover) = pill.root().Children()?.into_iter().next() else {
            anyhow::bail!("the cover is always drawn");
        };
        // 31.8 px there, from 17 px of the side and centred.
        assert_eq!(cover.Size()?, Vector2::new(32.0, 32.0));
        assert_eq!((cover.Offset()?.X, cover.Offset()?.Y), (17.0, 8.0));
        let Some(dots) = &pill.dots else {
            anyhow::bail!("the visualizer is on");
        };
        // Dots of 4 px every 7.3 across and 6 down, 16.9 px from the side; the
        // row left by a pause goes from 30.8 to 34.8.
        let low = &dots.visuals[3][0];
        assert_eq!(low.Size()?, Vector2::new(4.0, 4.0));
        assert_eq!(low.Offset()?.X + 4.0, 372.0 - 17.0);
        assert_eq!(low.Offset()?.Y, 31.0);
        assert_eq!(low.Offset()?.X - dots.visuals[2][0].Offset()?.X, 7.0);
        assert_eq!(low.Offset()?.Y - dots.visuals[3][1].Offset()?.Y, 6.0);
        // Without a title the cover is 16 px from the side.
        let plain = build(None)?;
        let Some(cover) = plain.root().Children()?.into_iter().next() else {
            anyhow::bail!("the cover is always drawn");
        };
        assert_eq!(cover.Offset()?.X, 16.0);
        Ok(())
    }

    #[test]
    fn the_cover_is_as_far_from_its_side_as_the_dots() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let image = plain_image(8, 8);
        // Without a cover its place is still taken, even with no dots.
        for cover in [Some(&image), None] {
            let pill = Pill::build(&gfx, cover, 40.0, 2.0, false)?;
            let layers = pill.root().Children()?;
            assert_eq!(layers.Count()?, 1);
            let cover = layers.into_iter().next();
            let Some(cover) = cover else {
                anyhow::bail!("the cover is always drawn");
            };
            assert_eq!(cover.Offset()?.X, COVER_LEFT * 2.0);
            assert_eq!(cover.Size()?, Vector2::new(48.0, 48.0));
        }
        Ok(())
    }

    #[test]
    fn title_in_pill_widens_the_closed_pill_to_280_dip() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let pill = Pill::build_with_label(
            &gfx,
            None,
            Some(("Lluvia de marzo", "Nadia Corral")),
            40.0,
            1.5,
            true,
        )?;
        assert_eq!(pill.width_dip(), TITLE_PILL_WIDTH);
        assert_eq!(
            pill.root().Size()?,
            Vector2::new(TITLE_PILL_WIDTH * 1.5, 40.0)
        );
        Ok(())
    }

    #[test]
    fn the_title_pill_of_a_notch_is_as_wide_as_designed() -> Result<()> {
        let (_queue, gfx) = composition()?;
        // 125 % screen with the size at 96 %: 372 x 48 px.
        let scale = 1.2;
        let label = Some(("ME JALO", "Fuerza Regida"));
        let style = VisualizerStyle::Pixels;
        let pill = Pill::build_styled(
            &gfx,
            None,
            label,
            Shape::Notch,
            48.0,
            scale,
            true,
            style,
            None,
            None,
        )?;
        assert_eq!(pill.width_dip(), NOTCH_TITLE_PILL_WIDTH);
        assert_eq!(pill.root().Size()?, Vector2::new(372.0, 48.0));
        // Cover, dots and one single surface for the line of text.
        let layers: Vec<_> = pill.root().Children()?.into_iter().collect();
        assert_eq!(layers.len(), 1 + ROWS * BANDS + 1);
        let cover = &layers[0];
        // Visuals sit on whole pixels.
        assert_eq!(cover.Offset()?.X, (LABEL_COVER_LEFT * scale).round());
        let Some(text) = layers.last() else {
            anyhow::bail!("the text is drawn last");
        };
        let text_x = cover.Offset()?.X + (COVER + LABEL_GAP) * scale;
        assert!((text.Offset()?.X - text_x).abs() <= 1.0);
        // The line takes the whole height, so the text is centred in the pill.
        assert_eq!((text.Offset()?.Y, text.Size()?.Y), (0.0, 48.0));
        let Some(dots) = &pill.dots else {
            anyhow::bail!("the visualizer is on");
        };
        let dots_left = dots.visuals[0][0].Offset()?.X;
        let right = text.Offset()?.X + text.Size()?.X;
        assert!((dots_left - right - LABEL_GAP * scale).abs() <= 1.0);
        // Without a title: the narrow pill, and the margin of that one.
        let plain = Pill::build_styled(
            &gfx,
            None,
            None,
            Shape::Notch,
            48.0,
            scale,
            true,
            style,
            None,
            None,
        )?;
        assert_eq!(plain.width_dip(), PILL_WIDTH);
        let first = plain.root().Children()?.into_iter().next();
        let Some(first) = first else {
            anyhow::bail!("the cover is always drawn");
        };
        assert_eq!(
            first.Offset()?.X,
            (COVER_LEFT * inner_scale(Shape::Notch, scale)).round()
        );
        Ok(())
    }

    #[test]
    fn the_artist_follows_the_title_on_the_same_line_or_is_left_out() {
        // Room for both: the artist starts 7 after the title and takes the rest.
        assert_eq!(artist_span(60.0, 200.0, 1.0), Some((67.0, 133.0)));
        assert_eq!(artist_span(60.0, 200.0, 2.0), Some((74.0, 126.0)));
        // A title that fills the line (cut with an ellipsis) leaves no artist.
        assert_eq!(artist_span(200.0, 200.0, 1.0), None);
        assert_eq!(artist_span(170.0, 200.0, 1.0), None);
        assert_eq!(artist_span(169.0, 200.0, 1.0), Some((176.0, 24.0)));
    }

    #[test]
    fn bars_visualizer_builds_and_scales_levels() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let mut pill = Pill::build_styled(
            &gfx,
            None,
            None,
            Shape::Notch,
            40.0,
            1.5,
            true,
            VisualizerStyle::Bars,
            None,
            None,
        )?;
        pill.show([4, 2, 1, 3], true)?;
        pill.show([4, 2, 1, 3], false)?;
        Ok(())
    }
}
