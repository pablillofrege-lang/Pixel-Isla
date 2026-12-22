//! Progress of the track: its times, and the bars the compositor moves.

use std::time::{Duration, Instant};

use anyhow::Result;
use pixel_config::IslandProgress;
use pixel_core::island::motion::Spring;
use windows::{
    UI::{
        Color,
        Composition::{
            AnimationIterationBehavior, CompositionClip, CompositionObject, CompositionPropertySet,
            Compositor, ContainerVisual, ScalarKeyFrameAnimation, SpriteVisual,
        },
    },
    Win32::Graphics::Direct2D::{
        Common::{D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN},
        ID2D1DeviceContext,
    },
    core::{HSTRING, Interface, h},
};
use windows_numerics::{Vector2, Vector3};

use super::{fade, ink, spring_to, time_span, white};
use crate::{
    gfx::Gfx,
    gfx::add_visual,
    media::{Timeline, Track},
};

/// The compositor refuses longer animations (24 days).
const LONGEST_MS: f64 = 2_000_000_000.0;
const WAVE_LENGTH: f32 = 24.0;
const WAVE_AMPLITUDE: f32 = 3.0;
const WAVE_STROKE: f32 = 2.5;
const WAVE_LOOP_MS: u32 = 1200;
const HEAD: (f32, f32) = (3.0, 12.0);
const SIMPLE_THICKNESS: f32 = 6.0;
/// The part of a bar not reached yet.
const REST: f32 = 0.19;

pub fn clock(at: Duration) -> String {
    let seconds = at.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Counted in whole seconds, so that both times change together.
pub fn remaining(position: Duration, duration: Duration) -> String {
    let left = duration.as_secs().saturating_sub(position.as_secs());
    format!("-{}", clock(Duration::from_secs(left)))
}

/// Live streams publish no duration.
pub fn has_progress(track: &Track) -> bool {
    track.timeline.is_some()
}

/// Milliseconds until the elapsed time shows another second.
pub fn next_tick_ms(position: Duration) -> u32 {
    // A little late on purpose: early, the text would not have changed yet.
    1015 - position.subsec_millis()
}

pub fn fraction_at(position: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        return 0.0;
    }
    (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
}

/// Where a bar is and, while the track advances, where it ends and when.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glide {
    pub from: f32,
    pub to: Option<(f32, u32)>,
}

pub fn glide(timeline: Timeline, now: Instant) -> Glide {
    const PROBE: Duration = Duration::from_millis(100);
    let here = timeline.position_at(now).as_secs_f64();
    let total = timeline.duration.as_secs_f64();
    let from = fraction_at(timeline.position_at(now), timeline.duration);
    // The playback rate is not public; two readings give it.
    let moved = timeline.position_at(now + PROBE).as_secs_f64() - here;
    if !timeline.advancing(now) || moved == 0.0 {
        return Glide { from, to: None };
    }
    let (end, left) = if moved > 0.0 {
        (1.0, total - here)
    } else {
        (0.0, here)
    };
    let ms = left / moved.abs() * PROBE.as_secs_f64() * 1000.0;
    Glide {
        from,
        to: Some((end, ms.clamp(1.0, LONGEST_MS) as u32)),
    }
}

/// A horizontal bar whose filled part is one number, `At`, in a property set:
/// everything that depends on it follows by expression, in the compositor.
pub struct Bar {
    root: ContainerVisual,
    height: f32,
    position: CompositionPropertySet,
    /// Value of `At` at the end of the bar.
    travel: f32,
    wave: Option<Wave>,
}

struct Wave {
    curve: SpriteVisual,
    flat: SpriteVisual,
    length: f32,
    moving: bool,
}

impl Bar {
    /// A rounded bar, both as a whole and at the end of its filled part.
    pub fn rounded(gfx: &Gfx, width: f32, thickness: f32, ink: Color) -> Result<Self> {
        let c = &gfx.compositor;
        let height = thickness.round().max(2.0);
        let (root, position) = base(c, width, height)?;
        root.SetClip(&pill_clip(c, width, height)?)?;
        let layers = root.Children()?;
        let rest = c.CreateColorBrushWithColor(white(REST))?;
        add_visual(c, &layers, &rest.cast()?, 0.0, 0.0, width, height)?;
        let ink = c.CreateColorBrushWithColor(ink)?;
        let fill = add_visual(c, &layers, &ink.cast()?, 0.0, 0.0, width, height)?;
        fill.SetClip(&pill_clip(c, width, height)?)?;
        follow(
            c,
            &fill.cast()?,
            h!("Offset.X"),
            h!("bar.At - edge"),
            &position,
            width,
        )?;
        Ok(Self {
            root,
            height,
            position,
            travel: width,
            wave: None,
        })
    }

    pub fn simple(gfx: &Gfx, width: f32, scale: f32, ink: Color) -> Result<Self> {
        Self::rounded(gfx, width, SIMPLE_THICKNESS * scale, ink)
    }

    /// The bar of a track without duration (a live stream): only the part not
    /// reached yet, as thick as the look's own. It keeps the row from being a
    /// hole, and sits where the real bar appears if a duration comes later.
    pub fn empty(gfx: &Gfx, width: f32, scale: f32, look: IslandProgress) -> Result<Self> {
        let thickness = match look {
            IslandProgress::Wave | IslandProgress::Comet => WAVE_STROKE,
            IslandProgress::Simple => SIMPLE_THICKNESS,
            IslandProgress::Pixels | IslandProgress::Waveform | IslandProgress::Hearts => 4.0,
        };
        let bar = Self::rounded(gfx, width, thickness * scale, ink())?;
        bar.set(0.0)?;
        Ok(bar)
    }

    /// Builds a progress bar in any of the 6 styles.
    pub fn styled(
        gfx: &Gfx,
        width: f32,
        scale: f32,
        style: IslandProgress,
        playing: bool,
        ink: Color,
    ) -> Result<Self> {
        match style {
            IslandProgress::Wave => Self::wave(gfx, width, scale, playing, ink),
            IslandProgress::Simple => Self::simple(gfx, width, scale, ink),
            IslandProgress::Pixels => Self::pixels(gfx, width, scale, ink),
            IslandProgress::Comet => Self::comet(gfx, width, scale, ink),
            IslandProgress::Waveform => Self::waveform(gfx, width, scale, ink),
            IslandProgress::Hearts => Self::hearts(gfx, width, scale, ink),
        }
    }

    /// Row of glowing pixel squares with a bright square playhead.
    pub fn pixels(gfx: &Gfx, width: f32, scale: f32, accent: Color) -> Result<Self> {
        let height = (10.0 * scale).round().max(6.0);
        let head_w = (6.0 * scale).round().max(4.0);
        let sq = (3.5 * scale).round().max(2.0);
        let step = (6.0 * scale).round().max(sq + 2.0);
        let y = ((height - sq) * 0.5).round();
        let paint_row = |color: Color| {
            gfx.canvas(width.ceil().max(1.0) as u32, height as u32, |canvas| {
                let mut x = 0.0;
                while x + sq <= width {
                    canvas.fill_rounded(x, y, sq, sq, 0.5 * scale, color)?;
                    x += step;
                }
                Ok(())
            })
        };
        let rest_brush = paint_row(white(REST))?;
        let lit_brush = paint_row(accent)?;
        let head_brush = gfx.canvas(head_w as u32, head_w as u32, |canvas| {
            canvas.fill_rounded(0.0, 0.0, head_w, head_w, 1.0 * scale, ink())
        })?;
        Self::split_pattern(
            gfx,
            width,
            height,
            head_w,
            &rest_brush.cast()?,
            &lit_brush.cast()?,
            &head_brush.cast()?,
        )
    }

    /// Thin line with a glowing comet head and subtle sparks.
    pub fn comet(gfx: &Gfx, width: f32, scale: f32, accent: Color) -> Result<Self> {
        let height = (14.0 * scale).round().max(8.0);
        let head_w = (12.0 * scale).round().max(8.0);
        let stroke = (2.5 * scale).round().max(1.5);
        let y = ((height - stroke) * 0.5).round();
        let rest_brush = gfx.canvas(width.ceil().max(1.0) as u32, height as u32, |canvas| {
            canvas.fill_rounded(0.0, y, width, stroke, stroke * 0.5, white(REST))
        })?;
        let lit_brush = gfx.canvas(width.ceil().max(1.0) as u32, height as u32, |canvas| {
            canvas.fill_rounded(0.0, y, width, stroke, stroke * 0.5, accent)
        })?;
        let head_brush = gfx.canvas(head_w as u32, height as u32, |canvas| {
            let cy = height * 0.5;
            let cx = head_w * 0.55;
            let glow = Color {
                A: 90,
                R: accent.R,
                G: accent.G,
                B: accent.B,
            };
            canvas.fill_circle(cx, cy, head_w * 0.42, glow)?;
            canvas.fill_circle(cx, cy, head_w * 0.28, ink())?;
            canvas.fill_circle(
                cx - head_w * 0.35,
                cy - 2.0 * scale,
                1.0 * scale,
                white(0.7),
            )?;
            canvas.fill_circle(
                cx - head_w * 0.42,
                cy + 2.2 * scale,
                0.9 * scale,
                white(0.55),
            )?;
            Ok(())
        })?;
        Self::split_pattern(
            gfx,
            width,
            height,
            head_w,
            &rest_brush.cast()?,
            &lit_brush.cast()?,
            &head_brush.cast()?,
        )
    }

    /// Vertical waveform bars across the track width.
    pub fn waveform(gfx: &Gfx, width: f32, scale: f32, accent: Color) -> Result<Self> {
        let height = (14.0 * scale).round().max(8.0);
        let bar_w = (2.2 * scale).round().max(1.5);
        let step = (4.2 * scale).round().max(bar_w + 1.5);
        let paint_bars = |color: Color| {
            gfx.canvas(width.ceil().max(1.0) as u32, height as u32, |canvas| {
                let mut i = 0u32;
                let mut x = 0.0;
                while x + bar_w <= width {
                    let phase =
                        (i as f32 * 0.47).sin().abs() * 0.65 + (i as f32 * 1.13).cos().abs() * 0.35;
                    let h = (height * (0.22 + 0.72 * phase)).max(2.0 * scale);
                    let y = (height - h) * 0.5;
                    canvas.fill_rounded(x, y, bar_w, h, bar_w * 0.5, color)?;
                    x += step;
                    i += 1;
                }
                Ok(())
            })
        };
        let rest_brush = paint_bars(white(REST))?;
        let lit_brush = paint_bars(accent)?;
        let head_w = (2.5 * scale).round().max(2.0);
        let head_brush = gfx.canvas(head_w as u32, height as u32, |canvas| {
            canvas.fill_rounded(0.0, 0.0, head_w, height, head_w * 0.5, ink())
        })?;
        Self::split_pattern(
            gfx,
            width,
            height,
            head_w,
            &rest_brush.cast()?,
            &lit_brush.cast()?,
            &head_brush.cast()?,
        )
    }

    /// Row of hearts that fill one by one as the track progresses.
    pub fn hearts(gfx: &Gfx, width: f32, scale: f32, accent: Color) -> Result<Self> {
        let height = (14.0 * scale).round().max(10.0);
        let step = (13.0 * scale).round().max(9.0);
        let font_sz = 9.5 * scale;
        let paint_hearts = |glyph: char, color: Color| {
            gfx.canvas(width.ceil().max(1.0) as u32, height as u32, |canvas| {
                let mut x = step * 0.5;
                while x + step * 0.3 <= width {
                    canvas.glyph(glyph, font_sz, color, x, height * 0.5)?;
                    x += step;
                }
                Ok(())
            })
        };
        let rest_brush = paint_hearts('\u{EB51}', white(REST))?;
        let lit_brush = paint_hearts('\u{EB52}', accent)?;
        let head_w = (12.0 * scale).round().max(8.0);
        let head_brush = gfx.canvas(head_w as u32, height as u32, |canvas| {
            canvas.glyph('\u{EB52}', 11.5 * scale, ink(), head_w * 0.5, height * 0.5)
        })?;
        Self::split_pattern(
            gfx,
            width,
            height,
            head_w,
            &rest_brush.cast()?,
            &lit_brush.cast()?,
            &head_brush.cast()?,
        )
    }

    /// Shared compositor helper: unplayed pattern on the right, played pattern
    /// clipped to `bar.At` on the left, and a playhead sprite following `bar.At`.
    fn split_pattern(
        gfx: &Gfx,
        width: f32,
        height: f32,
        head_w: f32,
        rest_brush: &windows::UI::Composition::CompositionBrush,
        lit_brush: &windows::UI::Composition::CompositionBrush,
        head_brush: &windows::UI::Composition::CompositionBrush,
    ) -> Result<Self> {
        let c = &gfx.compositor;
        let (root, position) = base(c, width, height)?;
        let layers = root.Children()?;

        let rest = c.CreateContainerVisual()?;
        rest.SetSize(Vector2::new(width, height))?;
        let rest_clip = c.CreateInsetClip()?;
        follow(
            c,
            &rest_clip.cast()?,
            h!("LeftInset"),
            h!("bar.At + edge"),
            &position,
            head_w * 0.5,
        )?;
        rest.SetClip(&rest_clip)?;
        add_visual(c, &rest.Children()?, rest_brush, 0.0, 0.0, width, height)?;
        layers.InsertAtTop(&rest)?;

        let played = c.CreateContainerVisual()?;
        played.SetSize(Vector2::new(width, height))?;
        let played_clip = c.CreateInsetClip()?;
        follow(
            c,
            &played_clip.cast()?,
            h!("RightInset"),
            h!("edge - bar.At"),
            &position,
            width,
        )?;
        played.SetClip(&played_clip)?;
        add_visual(c, &played.Children()?, lit_brush, 0.0, 0.0, width, height)?;
        layers.InsertAtTop(&played)?;

        let head = add_visual(c, &layers, head_brush, 0.0, 0.0, head_w, height)?;
        follow(
            c,
            &head.cast()?,
            h!("Offset.X"),
            h!("bar.At + edge"),
            &position,
            0.0,
        )?;

        Ok(Self {
            root,
            height,
            position,
            travel: (width - head_w).max(1.0),
            wave: None,
        })
    }

    /// A sine up to the head, a small stick, and a flat line after it.
    pub fn wave(gfx: &Gfx, width: f32, scale: f32, playing: bool, accent: Color) -> Result<Self> {
        let c = &gfx.compositor;
        let height = (HEAD.1 * scale).round();
        let head_width = (HEAD.0 * scale).round().max(2.0);
        let stroke = (WAVE_STROKE * scale).round().max(1.0);
        let line_top = ((height - stroke) / 2.0).floor();
        let length = WAVE_LENGTH * scale;
        let (root, position) = base(c, width, height)?;
        let layers = root.Children()?;
        let ink = c.CreateColorBrushWithColor(accent)?;

        let rest = c.CreateContainerVisual()?;
        rest.SetSize(Vector2::new(width, height))?;
        let rest_clip = c.CreateInsetClip()?;
        follow(
            c,
            &rest_clip.cast()?,
            h!("LeftInset"),
            h!("bar.At + edge"),
            &position,
            head_width,
        )?;
        rest.SetClip(&rest_clip)?;
        let line = add_visual(
            c,
            &rest.Children()?,
            &c.CreateColorBrushWithColor(white(REST))?.cast()?,
            0.0,
            line_top,
            width,
            stroke,
        )?;
        line.SetClip(&pill_clip(c, width, stroke)?)?;
        layers.InsertAtTop(&rest)?;

        let played = c.CreateContainerVisual()?;
        played.SetSize(Vector2::new(width, height))?;
        let played_clip = c.CreateInsetClip()?;
        follow(
            c,
            &played_clip.cast()?,
            h!("RightInset"),
            h!("edge - bar.At"),
            &position,
            width,
        )?;
        played.SetClip(&played_clip)?;
        let inside = played.Children()?;
        let flat = add_visual(c, &inside, &ink.cast()?, 0.0, line_top, width, stroke)?;
        flat.SetClip(&pill_clip(c, width, stroke)?)?;
        // One wavelength longer than the bar, to slide that much and repeat.
        let curve_width = (width + length).ceil();
        let curve_brush = gfx.canvas(curve_width as u32, height as u32, |canvas| {
            draw_sine(
                canvas.dc(),
                curve_width,
                line_top + stroke / 2.0,
                length,
                WAVE_AMPLITUDE * scale,
                stroke,
                accent,
            )
        })?;
        let curve = add_visual(
            c,
            &inside,
            &curve_brush.cast()?,
            0.0,
            0.0,
            curve_width,
            height,
        )?;
        curve.SetCenterPoint(Vector3::new(0.0, line_top + stroke / 2.0, 0.0))?;
        layers.InsertAtTop(&played)?;

        let stick = c.CreateColorBrushWithColor(self::ink())?.cast()?;
        let head = add_visual(c, &layers, &stick, 0.0, 0.0, head_width, height)?;
        head.SetClip(&pill_clip(c, head_width, height)?)?;
        follow(
            c,
            &head.cast()?,
            h!("Offset.X"),
            h!("bar.At + edge"),
            &position,
            0.0,
        )?;

        let mut bar = Self {
            root,
            height,
            position,
            travel: width - head_width,
            wave: Some(Wave {
                curve,
                flat,
                length,
                moving: !playing,
            }),
        };
        bar.play(playing, 0)?;
        Ok(bar)
    }

    pub fn root(&self) -> &ContainerVisual {
        &self.root
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    /// Moves the bar at once and leaves it there.
    pub fn set(&self, fraction: f32) -> Result<()> {
        self.position.StopAnimation(h!("At"))?;
        self.position
            .InsertScalar(h!("At"), fraction.clamp(0.0, 1.0) * self.travel)?;
        Ok(())
    }

    /// Hands the rest of the track to the compositor.
    pub fn glide(&self, glide: Glide) -> Result<()> {
        self.set(glide.from)?;
        let Some((to, ms)) = glide.to else {
            return Ok(());
        };
        let c = self.root.Compositor()?;
        let ends = [(0.0, glide.from * self.travel), (1.0, to * self.travel)];
        let slide = linear(&c, &ends, ms)?;
        self.position.StartAnimation(h!("At"), &slide)?;
        Ok(())
    }

    pub fn spring(&self, fraction: f32, spring: Spring) -> Result<()> {
        spring_to(
            &self.position.cast()?,
            h!("At"),
            fraction.clamp(0.0, 1.0) * self.travel,
            spring,
        )
    }

    /// The wave slides while the track plays and flattens when it stops.
    pub fn play(&mut self, playing: bool, ms: u32) -> Result<()> {
        let Some(wave) = &mut self.wave else {
            return Ok(());
        };
        if wave.moving == playing {
            return Ok(());
        }
        wave.moving = playing;
        if playing {
            let c = wave.curve.Compositor()?;
            let slide = linear(&c, &[(0.0, -wave.length), (1.0, 0.0)], WAVE_LOOP_MS)?;
            slide.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
            wave.curve.StartAnimation(h!("Offset.X"), &slide)?;
        } else {
            wave.curve.StopAnimation(h!("Offset.X"))?;
        }
        let (curve, flat) = if playing { (1.0, 0.0) } else { (0.0, 1.0) };
        if ms == 0 {
            wave.curve.StopAnimation(h!("Scale.Y"))?;
            wave.curve.SetScale(Vector3::new(1.0, curve, 1.0))?;
        } else {
            let squash = linear(&wave.curve.Compositor()?, &[(1.0, curve)], ms)?;
            wave.curve.StartAnimation(h!("Scale.Y"), &squash)?;
        }
        fade(&wave.flat.cast()?, flat, ms)
    }

    #[cfg(test)]
    pub fn at(&self) -> Result<f32> {
        let mut at = 0.0;
        self.position.TryGetScalar(h!("At"), &mut at)?;
        Ok(at / self.travel)
    }

    #[cfg(test)]
    pub fn moving(&self) -> bool {
        self.wave.as_ref().is_some_and(|wave| wave.moving)
    }
}

fn base(
    c: &Compositor,
    width: f32,
    height: f32,
) -> Result<(ContainerVisual, CompositionPropertySet)> {
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(width, height))?;
    let position = c.CreatePropertySet()?;
    position.InsertScalar(h!("At"), 0.0)?;
    Ok((root, position))
}

fn pill_clip(c: &Compositor, width: f32, height: f32) -> Result<CompositionClip> {
    let shape = c.CreateRoundedRectangleGeometry()?;
    shape.SetSize(Vector2::new(width, height))?;
    let radius = width.min(height) / 2.0;
    shape.SetCornerRadius(Vector2::new(radius, radius))?;
    Ok(c.CreateGeometricClipWithGeometry(&shape)?.cast()?)
}

/// Ties a property to the bar's position for good.
fn follow(
    c: &Compositor,
    target: &CompositionObject,
    property: &HSTRING,
    formula: &HSTRING,
    position: &CompositionPropertySet,
    edge: f32,
) -> Result<()> {
    let rule = c.CreateExpressionAnimationWithExpression(formula)?;
    rule.SetReferenceParameter(h!("bar"), position)?;
    rule.SetScalarParameter(h!("edge"), edge)?;
    target.StartAnimation(property, &rule)?;
    Ok(())
}

/// An animation through `stops`, pairs of moment (0 to 1) and value. Without a
/// stop at 0 it starts from the current value.
pub fn linear(c: &Compositor, stops: &[(f32, f32)], ms: u32) -> Result<ScalarKeyFrameAnimation> {
    let easing = c.CreateLinearEasingFunction()?;
    let animation = c.CreateScalarKeyFrameAnimation()?;
    animation.SetDuration(time_span(ms.max(1)))?;
    for &(at, value) in stops {
        animation.InsertKeyFrameWithEasingFunction(at, value, &easing)?;
    }
    Ok(animation)
}

fn draw_sine(
    dc: &ID2D1DeviceContext,
    width: f32,
    middle: f32,
    length: f32,
    amplitude: f32,
    stroke: f32,
    color: Color,
) -> Result<()> {
    let at = |x: f32| Vector2 {
        X: x,
        Y: middle + amplitude * (x / length * std::f32::consts::TAU).sin(),
    };
    // SAFETY: The path, its sink and the brush stay alive through the calls.
    unsafe {
        let path = dc.GetFactory()?.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.BeginFigure(at(0.0), D2D1_FIGURE_BEGIN_HOLLOW);
        for x in 1..=width.ceil() as u32 {
            sink.AddLine(at(x as f32));
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        let ink = dc.CreateSolidColorBrush(
            &D2D1_COLOR_F {
                r: f32::from(color.R) / 255.0,
                g: f32::from(color.G) / 255.0,
                b: f32::from(color.B) / 255.0,
                a: 1.0,
            },
            None,
        )?;
        dc.DrawGeometry(&path, &ink, stroke, None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::island::modules::music::tests::composition;

    const fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn times_read_like_a_player() {
        assert_eq!(clock(secs(0)), "0:00");
        assert_eq!(clock(secs(63)), "1:03");
        assert_eq!(clock(secs(3723)), "1:02:03");
        assert_eq!(remaining(secs(63), secs(240)), "-2:57");
        assert_eq!(remaining(secs(241), secs(240)), "-0:00");
        // Half a second in, both still add up to the duration shown.
        assert_eq!(
            remaining(
                Duration::from_millis(63_500),
                Duration::from_millis(240_900)
            ),
            "-2:57"
        );
    }

    #[test]
    fn a_track_without_duration_has_no_progress() {
        let mut track = Track::test_fixture();
        assert!(has_progress(&track));
        track.timeline = None;
        assert!(!has_progress(&track));
    }

    #[test]
    fn the_texts_wake_up_once_per_second_shown() {
        assert_eq!(next_tick_ms(secs(63)), 1015);
        assert_eq!(next_tick_ms(Duration::from_millis(63_400)), 615);
        assert_eq!(next_tick_ms(Duration::from_millis(63_999)), 16);
    }

    #[test]
    fn the_bar_glides_to_the_end_of_the_track() -> Result<()> {
        // 42 s into a track of 240 s.
        let Some(timeline) = Track::test_fixture().timeline else {
            anyhow::bail!("the fixture has a timeline");
        };
        let now = Instant::now();
        let start = glide(timeline, now);
        assert!((start.from - 42.0 / 240.0).abs() < 0.01);
        let Some((to, ms)) = start.to else {
            anyhow::bail!("the fixture is playing");
        };
        assert_eq!(to, 1.0);
        assert!((197_000..=198_100).contains(&ms), "{ms}");
        assert_eq!(
            glide(timeline, now + secs(600)),
            Glide {
                from: 1.0,
                to: None
            }
        );
        Ok(())
    }

    #[test]
    fn both_bars_move_and_stop() -> Result<()> {
        let (_queue, gfx) = composition()?;
        for mut bar in [
            Bar::simple(&gfx, 356.0, 1.0, ink())?,
            Bar::wave(&gfx, 356.0, 1.0, true, ink())?,
        ] {
            assert_eq!(bar.at()?, 0.0);
            bar.glide(Glide {
                from: 0.25,
                to: Some((1.0, 60_000)),
            })?;
            bar.set(0.5)?;
            assert!((bar.at()? - 0.5).abs() < 1e-4);
            bar.set(7.0)?;
            assert!((bar.at()? - 1.0).abs() < 1e-4);
            bar.spring(0.5, Spring::default())?;
            bar.play(false, 300)?;
            assert!(!bar.moving());
            bar.play(true, 0)?;
        }
        let mut wave = Bar::wave(&gfx, 356.0, 1.5, false, ink())?;
        assert!(!wave.moving());
        wave.play(true, 300)?;
        assert!(wave.moving());
        Ok(())
    }

    #[test]
    fn all_six_progress_bar_styles_build_move_and_stop() -> Result<()> {
        let (_queue, gfx) = composition()?;
        for style in [
            IslandProgress::Wave,
            IslandProgress::Simple,
            IslandProgress::Pixels,
            IslandProgress::Comet,
            IslandProgress::Waveform,
            IslandProgress::Hearts,
        ] {
            let mut bar = Bar::styled(&gfx, 356.0, 1.0, style, true, ink())?;
            assert_eq!(bar.at()?, 0.0);
            bar.set(0.5)?;
            assert!((bar.at()? - 0.5).abs() < 1e-3);
            bar.play(false, 0)?;
        }
        Ok(())
    }
}
