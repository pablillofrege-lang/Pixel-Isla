//! The open card. It is built once and then kept up to date in place: every
//! change below is an animation of the compositor or one small new surface.

use std::time::{Duration, Instant};

use anyhow::Result;
use pixel_config::IslandProgress;
use pixel_core::island::{
    Speed,
    geometry::TAB_BAR_HEIGHT,
    motion::{CARD_FADE_IN_MS, Motion, Spring, scaled_ms, spring},
};
use pixel_shell::icons::IconImage;
use windows::{
    UI::{
        Color,
        Composition::{CompositionBrush, ContainerVisual, SpriteVisual, VisualCollection},
    },
    core::{HSTRING, Interface, h},
};
use windows_numerics::{Vector2, Vector3};

use super::{
    another_song, art, art_changed, available, fade, ink,
    layout::{BUTTON, Feedback, Hit, Layout},
    paint_cover,
    progress::{self, Bar, has_progress, linear},
    spring_to, white,
};
use crate::{
    gfx::add_visual,
    gfx::{Canvas, Gfx, TextStyle},
    media::{Timeline, Track},
};

const COVER_RADIUS: f32 = 10.0;
/// Side of the cover while paused, over its side while playing.
const PAUSED_SCALE: f32 = 60.0 / 74.0;
const BADGE_RADIUS: f32 = 7.0;
const BADGE_INSET: f32 = 3.0;
/// The island's own black: any icon reads on it, whatever the cover.
const BADGE_FILL: Color = Color {
    A: 255,
    R: 12,
    G: 12,
    B: 12,
};
const BUTTON_RADIUS: f32 = 9.0;
const PRESSED: f32 = 0.12;
/// Secondary text and the speaker.
const SOFT: f32 = 0.6;
const DISABLED: f32 = 0.3;
const LABEL: (f32, f32) = (64.0, 16.0);
const SPEAKER: f32 = 16.0;

const FLIP_MS: u32 = 300;
const TITLE_MS: u32 = 200;
const GLYPH_MS: u32 = 300;
const PRESS_MS: u32 = 100;

/// The skip and pause drawings, in px of the design: two triangles that touch,
/// and two bars with square corners.
const SKIP: (f32, f32) = (8.0, 12.2);
const PAUSE_BAR: (f32, f32) = (7.6, 20.6);
const PAUSE_GAP: f32 = 2.3;
const PLAY: char = '\u{F5B0}';
const PALETTE_GLYPH: char = '\u{E790}';
/// Silent, low, middle and loud.
const SPEAKERS: [char; 4] = ['\u{E74F}', '\u{E993}', '\u{E994}', '\u{E995}'];

/// How the card is drawn and how fast it moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub scale: f32,
    pub speed: Speed,
    /// Windows has its animations turned off.
    pub reduced: bool,
    pub progress: IslandProgress,
    pub album_colors: bool,
    /// Of the played part: the colour of the cover.
    pub ink: Color,
    /// The lyric line sits on a soft tinted plate (`Cover`) instead of bare text (`Plain`).
    pub lyrics_plate: bool,
}

impl Look {
    fn ms(self, ms: u32) -> u32 {
        scaled_ms(ms, self.speed)
    }

    fn spring(self, motion: Motion) -> Spring {
        spring(motion, self.speed, self.reduced)
    }
}

pub struct Card {
    root: ContainerVisual,
    /// Everything, in the card's own coordinates: the root starts below the tabs.
    body: ContainerVisual,
    look: Look,
    layout: Layout,
    cover: Swap,
    badge: Option<SpriteVisual>,
    text: Swap,
    buttons: [Button; 3],
    play: SpriteVisual,
    pause: SpriteVisual,
    playing: bool,
    progress: Option<Progress>,
    /// Holds the progress row of a track without duration.
    empty: Option<Bar>,
    volume: Option<VolumeRow>,
    palette_btn: SpriteVisual,
    hover_tip: Option<HoverTip>,
    lyric_visual: Option<SpriteVisual>,
    lyric_text: String,
    feedback: Feedback,
}

struct HoverTip {
    visual: SpriteVisual,
    text: String,
    width: f32,
    height: f32,
}

impl Card {
    /// `width` and `height` are those of the content, below the tab bar.
    pub fn build(
        gfx: &Gfx,
        look: Look,
        (width, height): (f32, f32),
        track: &Track,
        volume: Option<u8>,
        now: Instant,
    ) -> Result<Self> {
        let c = &gfx.compositor;
        let layout = Layout::new(look.scale);
        let tabs = TAB_BAR_HEIGHT * look.scale;
        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(width, height))?;
        let body = c.CreateContainerVisual()?;
        body.SetSize(Vector2::new(width, height + tabs))?;
        // Whole pixels, as the scene places the content: half of one would blur it all.
        body.SetOffset(Vector3::new(0.0, -tabs.round(), 0.0))?;
        root.Children()?.InsertAtTop(&body)?;
        let layers = body.Children()?;

        let side = cover_side(&layout);
        let cover = Swap::new(
            gfx,
            &cover_brush(gfx, track, &layout)?,
            (layout.cover.x, layout.cover.y),
            (side, side),
            h!("Scale.X"),
        )?;
        let size = cover_scale(track.playing);
        cover.holder.SetScale(Vector3::new(size, size, 1.0))?;
        layers.InsertAtTop(&cover.holder)?;

        let text = Swap::new(
            gfx,
            &text_brush(gfx, track, &layout)?,
            (layout.text.x, layout.text.y),
            text_size(&layout),
            h!("Opacity"),
        )?;
        layers.InsertAtTop(&text.holder)?;
        start_title_marquee(gfx, &text, track, &layout, look.reduced)?;

        let pal_brush = palette_button_brush(gfx, &layout, look.album_colors)?;
        let palette_btn = add_visual(
            c,
            &layers,
            &pal_brush,
            layout.palette.x,
            layout.palette.y,
            layout.palette.width,
            layout.palette.height,
        )?;

        let side = (BUTTON * look.scale).round();
        let light = gfx
            .canvas(side as u32, side as u32, |canvas| {
                let radius = BUTTON_RADIUS * look.scale;
                canvas.fill_rounded(0.0, 0.0, side, side, radius, white(PRESSED))
            })?
            .cast()?;
        let button = |hit, center| Button::new(gfx, &layers, hit, center, side, &light);
        let previous = button(Hit::Previous, layout.previous)?;
        previous.skip(gfx, look.scale, -1.0)?;
        let main = button(Hit::PlayPause, layout.play)?;
        let play = main.glyph(gfx, PLAY, 24.0 * look.scale)?;
        let pause = main.pause(gfx, look.scale)?;
        let next = button(Hit::Next, layout.next)?;
        next.skip(gfx, look.scale, 1.0)?;

        let mut card = Self {
            root,
            body,
            look,
            layout,
            cover,
            badge: None,
            text,
            buttons: [previous, main, next],
            play,
            pause,
            playing: track.playing,
            progress: None,
            empty: None,
            volume: None,
            palette_btn,
            hover_tip: None,
            lyric_visual: None,
            lyric_text: String::new(),
            feedback: Feedback::default(),
        };
        card.cross_glyphs(0)?;
        card.enable_buttons(track)?;
        if let Some(timeline) = track.timeline {
            card.progress = Some(Progress::build(gfx, &card, timeline, now)?);
        } else {
            card.empty = Some(card.empty_bar(gfx)?);
        }
        card.set_volume(gfx, volume, false)?;
        Ok(card)
    }

    pub fn root(&self) -> &ContainerVisual {
        &self.root
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Takes the card from one track to another, or to another state of it.
    pub fn update(&mut self, gfx: &Gfx, old: &Track, new: &Track, now: Instant) -> Result<()> {
        let another = another_song(old, new);
        if another || art_changed(old, new) {
            let brush = cover_brush(gfx, new, &self.layout)?;
            self.cover.replace(&brush, self.look.ms(FLIP_MS), now)?;
        }
        if another {
            let brush = text_brush(gfx, new, &self.layout)?;
            self.text.replace(&brush, self.look.ms(TITLE_MS), now)?;
            start_title_marquee(gfx, &self.text, new, &self.layout, self.look.reduced)?;
        }
        if old.source != new.source {
            self.set_badge(gfx, None)?;
            self.hide_volume_label()?;
        }
        self.enable_buttons(new)?;
        if self.playing != new.playing {
            self.playing = new.playing;
            self.cross_glyphs(self.look.ms(GLYPH_MS))?;
            let spring = self.look.spring(if new.playing {
                Motion::Open
            } else {
                Motion::Close
            });
            let holder = self.cover.holder.cast()?;
            for axis in [h!("Scale.X"), h!("Scale.Y")] {
                spring_to(&holder, axis, cover_scale(new.playing), spring)?;
            }
            if let Some(progress) = &mut self.progress {
                progress.bar.play(new.playing, self.look.ms(GLYPH_MS))?;
            }
        }
        if has_progress(new) != self.progress.is_some() {
            if let Some(gone) = self.progress.take() {
                self.body.Children()?.Remove(&gone.holder)?;
            }
            if let Some(gone) = self.empty.take() {
                self.body.Children()?.Remove(gone.root())?;
            }
            if let Some(timeline) = new.timeline {
                let progress = Progress::build(gfx, self, timeline, now)?;
                progress.holder.SetOpacity(0.0)?;
                let ms = self.look.ms(CARD_FADE_IN_MS);
                fade(&progress.holder.cast()?, 1.0, ms)?;
                self.progress = Some(progress);
            } else {
                self.empty = Some(self.empty_bar(gfx)?);
            }
        }
        Ok(())
    }

    /// Another cover brings another colour: the bar is built again with it.
    pub fn set_ink(&mut self, gfx: &Gfx, ink: Color, track: &Track, now: Instant) -> Result<()> {
        if self.look.ink == ink {
            return Ok(());
        }
        self.look.ink = ink;
        if let (Some(old), Some(timeline)) = (&self.progress, track.timeline) {
            let old = old.holder.clone();
            self.progress = Some(Progress::build(gfx, self, timeline, now)?);
            self.body.Children()?.Remove(&old)?;
        }
        Ok(())
    }

    /// Puts the bar and the times where the player says, and lets them run.
    pub fn sync(&mut self, gfx: &Gfx, timeline: Timeline, now: Instant) -> Result<()> {
        if let Some(progress) = &mut self.progress {
            progress.bar.glide(progress::glide(timeline, now))?;
            progress.show(gfx, timeline, timeline.position_at(now))?;
        }
        Ok(())
    }

    /// The two times only: the bar moves by itself.
    pub fn tick(&mut self, gfx: &Gfx, timeline: Timeline, now: Instant) -> Result<()> {
        if let Some(progress) = &mut self.progress {
            progress.show(gfx, timeline, timeline.position_at(now))?;
        }
        Ok(())
    }

    /// Where the track would go if the pointer let go here.
    pub fn preview(&mut self, gfx: &Gfx, timeline: Timeline, fraction: f32) -> Result<()> {
        if let Some(progress) = &mut self.progress {
            progress.bar.set(fraction)?;
            progress.show(gfx, timeline, timeline.duration.mul_f32(fraction))?;
        }
        Ok(())
    }

    /// Updates the palette button appearance after toggling album colors.
    pub fn set_album_colors(&mut self, gfx: &Gfx, active: bool) -> Result<()> {
        self.look.album_colors = active;
        let brush = palette_button_brush(gfx, &self.layout, active)?;
        self.palette_btn.SetBrush(&brush)?;
        Ok(())
    }

    /// Shows or hides the hover time bubble (`1:27`) above the progress bar.
    pub fn set_hover_time(&mut self, gfx: &Gfx, at: Option<(f32, Duration)>) -> Result<()> {
        let Some((x, duration)) = at else {
            if let Some(tip) = &self.hover_tip {
                tip.visual.SetOpacity(0.0)?;
            }
            return Ok(());
        };
        let label = progress::clock(duration);
        let scale = self.look.scale;
        let tip_w = (44.0 * scale).round().max(24.0);
        let tip_h = (18.0 * scale).round().max(12.0);
        let tip_x = (x - tip_w * 0.5).clamp(
            self.layout.progress_left,
            (self.layout.progress_right - tip_w).max(self.layout.progress_left),
        );
        let tip_y = (self.layout.progress_y - tip_h - 8.0 * scale).max(2.0);
        if self.hover_tip.is_none() {
            let brush = hover_tip_brush(gfx, &label, tip_w, tip_h, scale)?;
            let visual = add_visual(
                &gfx.compositor,
                &self.body.Children()?,
                &brush,
                tip_x,
                tip_y,
                tip_w,
                tip_h,
            )?;
            self.hover_tip = Some(HoverTip {
                visual,
                text: label,
                width: tip_w,
                height: tip_h,
            });
            return Ok(());
        }
        if let Some(tip) = &mut self.hover_tip {
            if tip.text != label {
                let brush = hover_tip_brush(gfx, &label, tip.width, tip.height, scale)?;
                tip.visual.SetBrush(&brush)?;
                tip.text = label;
            }
            tip.visual
                .SetOffset(Vector3::new(tip_x.round(), tip_y.round(), 0.0))?;
            tip.visual.SetOpacity(1.0)?;
        }
        Ok(())
    }

    /// Shows or clears the synced lyric line along the bottom edge of the card.
    pub fn set_lyric(&mut self, gfx: &Gfx, line: Option<&str>) -> Result<()> {
        let next = line.unwrap_or("").trim();
        if self.lyric_text == next {
            return Ok(());
        }
        self.lyric_text = next.to_owned();
        if next.is_empty() {
            if let Some(v) = &self.lyric_visual {
                v.SetOpacity(0.0)?;
            }
            return Ok(());
        }
        let scale = self.look.scale;
        let w = (self.layout.progress_right - self.layout.progress_left).max(1.0);
        let h = (14.0 * scale).round().max(10.0);
        let y = self.layout.times_y + 9.0 * scale;
        let plate = self.look.lyrics_plate;
        let brush = gfx.canvas(w.ceil() as u32, h as u32, |canvas| {
            let style = TextStyle {
                size: 10.5 * scale,
                bold: false,
                mono: false,
                color: crate::gfx::ui_accent_color(),
            };
            let (tw, th) = canvas.measure(next, style, w)?;
            if plate {
                let mut tint = crate::gfx::ui_accent_color();
                tint.A = 38;
                let pw = (tw + 18.0 * scale).min(w);
                canvas.fill_rounded((w - pw) * 0.5, 0.0, pw, h, h * 0.5, tint)?;
            }
            canvas.text(next, style, ((w - tw) * 0.5).max(0.0), (h - th) * 0.5, w)?;
            Ok(())
        })?;
        if let Some(v) = &self.lyric_visual {
            v.SetBrush(&brush)?;
            v.SetOpacity(0.9)?;
        } else {
            let v = add_visual(
                &gfx.compositor,
                &self.body.Children()?,
                &brush.cast()?,
                self.layout.progress_left,
                y,
                w,
                h,
            )?;
            v.SetOpacity(0.9)?;
            self.lyric_visual = Some(v);
        }
        Ok(())
    }

    pub fn set_badge(&mut self, gfx: &Gfx, icon: Option<&IconImage>) -> Result<()> {
        let layers = self.body.Children()?;
        if let Some(old) = self.badge.take() {
            layers.Remove(&old)?;
        }
        let Some(icon) = icon else {
            return Ok(());
        };
        let (place, scale) = (self.layout.badge, self.look.scale);
        let side = place.width.round().max(1.0);
        let brush = gfx.canvas(side as u32, side as u32, |canvas| {
            let inset = (BADGE_INSET * scale).round();
            let inner = side - 2.0 * inset;
            canvas.fill_rounded(0.0, 0.0, side, side, BADGE_RADIUS * scale, BADGE_FILL)?;
            canvas.image(icon, inset, inset, inner, inner, 0.0)
        })?;
        self.badge = Some(add_visual(
            &gfx.compositor,
            &layers,
            &brush.cast()?,
            place.x,
            place.y,
            side,
            side,
        )?);
        Ok(())
    }

    /// `None` hides the row: there is nothing to control.
    pub fn set_volume(&mut self, gfx: &Gfx, percent: Option<u8>, label: bool) -> Result<()> {
        let Some(percent) = percent else {
            if let Some(gone) = self.volume.take() {
                self.body.Children()?.Remove(&gone.holder)?;
            }
            return Ok(());
        };
        if let Some(row) = &mut self.volume {
            row.show(gfx, percent, self.look)?;
        } else {
            self.volume = Some(VolumeRow::build(gfx, self, percent)?);
        }
        if label && let Some(row) = &mut self.volume {
            row.label.set(gfx, &format!("{percent} %"))?;
            fade(&row.label.visual.cast()?, 1.0, self.look.ms(PRESS_MS))?;
        }
        Ok(())
    }

    pub fn hide_volume_label(&self) -> Result<()> {
        if let Some(row) = &self.volume {
            fade(&row.label.visual.cast()?, 0.0, self.look.ms(PRESS_MS))?;
        }
        Ok(())
    }

    pub fn feedback(&self) -> Feedback {
        self.feedback
    }

    pub fn set_feedback(&mut self, next: Feedback) -> Result<()> {
        let before = std::mem::replace(&mut self.feedback, next);
        if before.pressed != next.pressed {
            for button in &self.buttons {
                let hit = Some(button.hit);
                if hit == before.pressed || hit == next.pressed {
                    let on = if hit == next.pressed { 1.0 } else { 0.0 };
                    fade(&button.light.cast()?, on, self.look.ms(PRESS_MS))?;
                }
            }
        }
        if before.volume_hot != next.volume_hot
            && let Some(row) = &self.volume
        {
            let to = thickness(next.volume_hot);
            let spring = self.look.spring(Motion::Panel);
            spring_to(&row.bar.root().cast()?, h!("Scale.Y"), to, spring)?;
        }
        Ok(())
    }

    /// One glyph fades into the other.
    fn cross_glyphs(&self, ms: u32) -> Result<()> {
        let (play, pause) = if self.playing { (0.0, 1.0) } else { (1.0, 0.0) };
        fade(&self.play.cast()?, play, ms)?;
        fade(&self.pause.cast()?, pause, ms)
    }

    fn enable_buttons(&self, track: &Track) -> Result<()> {
        for button in &self.buttons {
            let on = available(button.hit, track);
            button.holder.SetOpacity(if on { 1.0 } else { DISABLED })?;
        }
        Ok(())
    }

    /// The empty bar of a live stream, in the progress row, under the rest.
    fn empty_bar(&self, gfx: &Gfx) -> Result<Bar> {
        let layout = &self.layout;
        let width = layout.progress_right - layout.progress_left;
        let bar = Bar::empty(gfx, width, self.look.scale, self.look.progress)?;
        let top = (layout.progress_y - bar.height() / 2.0).round();
        bar.root()
            .SetOffset(Vector3::new(layout.progress_left.round(), top, 0.0))?;
        self.body.Children()?.InsertAtBottom(bar.root())?;
        Ok(bar)
    }

    #[cfg(test)]
    pub fn has_empty_bar(&self) -> bool {
        self.empty.is_some()
    }

    #[cfg(test)]
    pub fn bar(&self) -> Option<&Bar> {
        self.progress.as_ref().map(|progress| &progress.bar)
    }

    #[cfg(test)]
    pub fn times(&self) -> Option<(&str, &str)> {
        let progress = self.progress.as_ref()?;
        Some((&progress.elapsed.text, &progress.remaining.text))
    }

    #[cfg(test)]
    pub fn volume_shown(&self) -> Option<(u8, &str)> {
        let row = self.volume.as_ref()?;
        Some((row.percent, &row.label.text))
    }

    #[cfg(test)]
    pub fn has_badge(&self) -> bool {
        self.badge.is_some()
    }
}

fn cover_scale(playing: bool) -> f32 {
    if playing { 1.0 } else { PAUSED_SCALE }
}

/// Of the volume bar, over the one it has at rest.
fn thickness(hot: bool) -> f32 {
    if hot { 2.0 } else { 1.0 }
}

fn cover_side(layout: &Layout) -> f32 {
    layout.cover.width.round().max(1.0)
}

fn cover_brush(gfx: &Gfx, track: &Track, layout: &Layout) -> Result<CompositionBrush> {
    let image = art(track);
    let side = cover_side(layout);
    let radius = COVER_RADIUS * layout.scale;
    let brush = gfx.canvas(side as u32, side as u32, |canvas| {
        paint_cover(canvas, image.as_deref(), side, radius)
    })?;
    Ok(brush.cast()?)
}

fn text_size(layout: &Layout) -> (f32, f32) {
    (layout.text.width.ceil(), layout.text.height.ceil())
}

fn text_brush(gfx: &Gfx, track: &Track, layout: &Layout) -> Result<CompositionBrush> {
    let title = TextStyle {
        size: 16.0 * layout.scale,
        bold: true,
        mono: false,
        color: ink(),
    };
    let artist = TextStyle {
        size: 13.0 * layout.scale,
        bold: false,
        mono: false,
        color: white(SOFT),
    };
    let (width, height) = text_size(layout);
    let brush = gfx.canvas(width as u32, height as u32, |canvas| {
        canvas.text(&track.title, title, 0.0, 0.0, width)?;
        canvas.text(&track.artist, artist, 0.0, layout.artist_drop, width)?;
        Ok(())
    })?;
    Ok(brush.cast()?)
}

/// A picture that gives way to another: the old one leaves in the first half
/// of the time and the new one enters in the second. `property` is what takes
/// them from 1 to 0 and back (`Scale.X` turns a card, `Opacity` fades a text).
struct Swap {
    holder: ContainerVisual,
    front: SpriteVisual,
    back: Option<SpriteVisual>,
    property: &'static HSTRING,
    /// Until then the front has not come into sight.
    hidden_until: Option<Instant>,
}

impl Swap {
    fn new(
        gfx: &Gfx,
        brush: &CompositionBrush,
        (x, y): (f32, f32),
        (width, height): (f32, f32),
        property: &'static HSTRING,
    ) -> Result<Self> {
        let holder = gfx.compositor.CreateContainerVisual()?;
        holder.SetSize(Vector2::new(width, height))?;
        holder.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        holder.SetCenterPoint(Vector3::new(width / 2.0, height / 2.0, 0.0))?;
        Ok(Self {
            front: Self::face(&holder, brush)?,
            holder,
            back: None,
            property,
            hidden_until: None,
        })
    }

    fn face(holder: &ContainerVisual, brush: &CompositionBrush) -> Result<SpriteVisual> {
        let size = holder.Size()?;
        let (c, layers) = (holder.Compositor()?, holder.Children()?);
        let face = add_visual(&c, &layers, brush, 0.0, 0.0, size.X, size.Y)?;
        face.SetCenterPoint(Vector3::new(size.X / 2.0, size.Y / 2.0, 0.0))?;
        Ok(face)
    }

    fn replace(&mut self, brush: &CompositionBrush, ms: u32, now: Instant) -> Result<()> {
        if self.hidden_until.is_some_and(|until| now < until) {
            // Players often send the title first and the cover right after: the
            // second one goes on the face that has not come into sight yet.
            self.front.SetBrush(brush)?;
            return Ok(());
        }
        if let Some(old) = self.back.take() {
            self.holder.Children()?.Remove(&old)?;
        }
        let next = Self::face(&self.holder, brush)?;
        let c = self.holder.Compositor()?;
        // The old face leaves from wherever it was, even halfway through a turn.
        let leave = linear(&c, &[(0.5, 0.0), (1.0, 0.0)], ms)?;
        let enter = linear(&c, &[(0.0, 0.0), (0.5, 0.0), (1.0, 1.0)], ms)?;
        self.front.StartAnimation(self.property, &leave)?;
        next.StartAnimation(self.property, &enter)?;
        self.back = Some(std::mem::replace(&mut self.front, next));
        self.hidden_until = now.checked_add(Duration::from_millis(u64::from(ms / 2)));
        Ok(())
    }
}

struct Button {
    hit: Hit,
    holder: ContainerVisual,
    light: SpriteVisual,
}

impl Button {
    fn new(
        gfx: &Gfx,
        layers: &VisualCollection,
        hit: Hit,
        center: (f32, f32),
        side: f32,
        light: &CompositionBrush,
    ) -> Result<Self> {
        let c = &gfx.compositor;
        let holder = c.CreateContainerVisual()?;
        holder.SetSize(Vector2::new(side, side))?;
        let (x, y) = (center.0 - side / 2.0, center.1 - side / 2.0);
        holder.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        let light = add_visual(c, &holder.Children()?, light, 0.0, 0.0, side, side)?;
        light.SetOpacity(0.0)?;
        layers.InsertAtTop(&holder)?;
        Ok(Self { hit, holder, light })
    }

    fn glyph(&self, gfx: &Gfx, glyph: char, size: f32) -> Result<SpriteVisual> {
        self.draw(gfx, |canvas, middle| {
            canvas.glyph(glyph, size, ink(), middle, middle)
        })
    }

    /// Two triangles pointing left (`way` = -1) or right (1).
    fn skip(&self, gfx: &Gfx, scale: f32, way: f32) -> Result<SpriteVisual> {
        let (width, half) = (SKIP.0 * scale, SKIP.1 * scale / 2.0);
        self.draw(gfx, |canvas, middle| {
            for from in [-width, 0.0] {
                let x = |along: f32| middle + way * (from + along);
                canvas.fill_polygon(
                    &[
                        (x(0.0), middle - half),
                        (x(width), middle),
                        (x(0.0), middle + half),
                    ],
                    ink(),
                )?;
            }
            Ok(())
        })
    }

    fn pause(&self, gfx: &Gfx, scale: f32) -> Result<SpriteVisual> {
        // Whole pixels: the bars have straight edges.
        let (width, height) = ((PAUSE_BAR.0 * scale).round(), (PAUSE_BAR.1 * scale).round());
        let gap = (PAUSE_GAP * scale).round().max(1.0);
        self.draw(gfx, |canvas, middle| {
            let left = (middle - gap / 2.0 - width).round();
            let top = (middle - height / 2.0).round();
            for x in [left, left + width + gap] {
                canvas.fill_rounded(x, top, width, height, 0.0, ink())?;
            }
            Ok(())
        })
    }

    /// `paint` gets the middle of the square button.
    fn draw(
        &self,
        gfx: &Gfx,
        paint: impl Fn(&Canvas<'_>, f32) -> Result<()>,
    ) -> Result<SpriteVisual> {
        let side = self.holder.Size()?.X;
        let brush = gfx.canvas(side as u32, side as u32, |canvas| paint(canvas, side / 2.0))?;
        let layers = self.holder.Children()?;
        add_visual(
            &gfx.compositor,
            &layers,
            &brush.cast()?,
            0.0,
            0.0,
            side,
            side,
        )
    }
}

/// A short text that is only drawn again when it changes.
struct Label {
    visual: SpriteVisual,
    text: String,
    size: (f32, f32),
    style: TextStyle,
    from_right: bool,
}

impl Label {
    /// `x` is the left edge of the text, or the right one with `from_right`.
    fn new(
        gfx: &Gfx,
        layers: &VisualCollection,
        (x, center_y): (f32, f32),
        from_right: bool,
        scale: f32,
    ) -> Result<Self> {
        let size = ((LABEL.0 * scale).ceil(), (LABEL.1 * scale).ceil());
        let c = &gfx.compositor;
        let empty = c.CreateColorBrush()?.cast()?;
        let left = if from_right { x - size.0 } else { x };
        let top = center_y - size.1 / 2.0;
        Ok(Self {
            visual: add_visual(c, layers, &empty, left, top, size.0, size.1)?,
            text: String::new(),
            size,
            style: TextStyle {
                size: 11.0 * scale,
                bold: false,
                mono: true,
                color: white(SOFT),
            },
            from_right,
        })
    }

    fn set(&mut self, gfx: &Gfx, text: &str) -> Result<()> {
        if self.text == text {
            return Ok(());
        }
        let (width, height) = self.size;
        let brush = gfx.canvas(width as u32, height as u32, |canvas| {
            let used = canvas.measure(text, self.style, width)?;
            let x = if self.from_right { width - used.0 } else { 0.0 };
            let y = (height - used.1) / 2.0;
            canvas.text(text, self.style, x, y, width)?;
            Ok(())
        })?;
        self.visual.SetBrush(&brush)?;
        text.clone_into(&mut self.text);
        Ok(())
    }
}

struct Progress {
    holder: ContainerVisual,
    bar: Bar,
    elapsed: Label,
    remaining: Label,
}

impl Progress {
    fn build(gfx: &Gfx, card: &Card, timeline: Timeline, now: Instant) -> Result<Self> {
        let (look, layout) = (card.look, &card.layout);
        let width = layout.progress_right - layout.progress_left;
        let bar = Bar::styled(
            gfx,
            width,
            look.scale,
            look.progress,
            card.playing,
            look.ink,
        )?;
        let top = (layout.progress_y - bar.height() / 2.0).round();
        bar.root()
            .SetOffset(Vector3::new(layout.progress_left.round(), top, 0.0))?;
        let holder = gfx.compositor.CreateContainerVisual()?;
        holder.SetSize(card.body.Size()?)?;
        let layers = holder.Children()?;
        layers.InsertAtTop(bar.root())?;
        let label =
            |x, from_right| Label::new(gfx, &layers, (x, layout.times_y), from_right, look.scale);
        let mut progress = Self {
            elapsed: label(layout.progress_left, false)?,
            remaining: label(layout.progress_right, true)?,
            holder,
            bar,
        };
        progress.bar.glide(progress::glide(timeline, now))?;
        progress.show(gfx, timeline, timeline.position_at(now))?;
        card.body.Children()?.InsertAtBottom(&progress.holder)?;
        Ok(progress)
    }

    fn show(&mut self, gfx: &Gfx, timeline: Timeline, at: Duration) -> Result<()> {
        self.elapsed.set(gfx, &progress::clock(at))?;
        self.remaining
            .set(gfx, &progress::remaining(at, timeline.duration))
    }
}

struct VolumeRow {
    holder: ContainerVisual,
    bar: Bar,
    speaker: SpriteVisual,
    glyph: char,
    label: Label,
    percent: u8,
}

impl VolumeRow {
    fn build(gfx: &Gfx, card: &Card, percent: u8) -> Result<Self> {
        let (look, layout) = (card.look, &card.layout);
        let c = &gfx.compositor;
        let holder = c.CreateContainerVisual()?;
        holder.SetSize(card.body.Size()?)?;
        let layers = holder.Children()?;

        let bar = Bar::rounded(gfx, layout.volume.width, layout.volume.height, ink())?;
        let top = (layout.times_y - bar.height() / 2.0).round();
        bar.root()
            .SetOffset(Vector3::new(layout.volume.x.round(), top, 0.0))?;
        // It thickens towards both sides.
        bar.root()
            .SetCenterPoint(Vector3::new(0.0, bar.height() / 2.0, 0.0))?;
        bar.set(f32::from(percent) / 100.0)?;
        layers.InsertAtTop(bar.root())?;

        let glyph = speaker(percent);
        let side = (SPEAKER * look.scale).round();
        let speaker = add_visual(
            c,
            &layers,
            &speaker_brush(gfx, glyph, side, look.scale)?,
            layout.speaker.0 - side / 2.0,
            layout.speaker.1 - side / 2.0,
            side,
            side,
        )?;
        let place = (layout.volume_label_x, layout.times_y);
        let label = Label::new(gfx, &layers, place, false, look.scale)?;
        label.visual.SetOpacity(0.0)?;
        card.body.Children()?.InsertAtTop(&holder)?;
        Ok(Self {
            holder,
            bar,
            speaker,
            glyph,
            label,
            percent,
        })
    }

    fn show(&mut self, gfx: &Gfx, percent: u8, look: Look) -> Result<()> {
        if self.percent == percent {
            return Ok(());
        }
        self.percent = percent;
        self.bar
            .spring(f32::from(percent) / 100.0, look.spring(Motion::Panel))?;
        let glyph = speaker(percent);
        if self.glyph != glyph {
            self.glyph = glyph;
            let side = self.speaker.Size()?.X;
            self.speaker
                .SetBrush(&speaker_brush(gfx, glyph, side, look.scale)?)?;
        }
        Ok(())
    }
}

fn speaker(percent: u8) -> char {
    let [silent, low, middle, loud] = SPEAKERS;
    match percent {
        0 => silent,
        1..=33 => low,
        34..=66 => middle,
        _ => loud,
    }
}

fn speaker_brush(gfx: &Gfx, glyph: char, side: f32, scale: f32) -> Result<CompositionBrush> {
    let brush = gfx.canvas(side as u32, side as u32, |canvas| {
        let middle = side / 2.0;
        canvas.glyph(glyph, 14.0 * scale, white(SOFT), middle, middle)
    })?;
    Ok(brush.cast()?)
}

fn palette_button_brush(gfx: &Gfx, layout: &Layout, active: bool) -> Result<CompositionBrush> {
    let w = layout.palette.width.round().max(1.0);
    let h = layout.palette.height.round().max(1.0);
    let scale = layout.scale;
    let fill = if active {
        crate::gfx::ui_text_alpha(56)
    } else {
        crate::gfx::ui_text_alpha(24)
    };
    let ink = if active { ink() } else { white(SOFT) };
    let brush = gfx.canvas(w as u32, h as u32, |canvas| {
        canvas.fill_rounded(0.0, 0.0, w, h, 6.0 * scale, fill)?;
        canvas.glyph(PALETTE_GLYPH, 12.0 * scale, ink, w * 0.5, h * 0.5)
    })?;
    Ok(brush.cast()?)
}

fn hover_tip_brush(
    gfx: &Gfx,
    label: &str,
    width: f32,
    height: f32,
    scale: f32,
) -> Result<CompositionBrush> {
    let brush = gfx.canvas(width as u32, height as u32, |canvas| {
        canvas.fill_rounded(
            0.0,
            0.0,
            width,
            height,
            height * 0.5,
            Color {
                A: 235,
                R: 26,
                G: 26,
                B: 30,
            },
        )?;
        canvas.stroke_rounded(
            0.5,
            0.5,
            width - 1.0,
            height - 1.0,
            height * 0.5,
            1.0,
            white(0.22),
        )?;
        let style = TextStyle {
            size: 10.5 * scale,
            bold: true,
            mono: true,
            color: ink(),
        };
        let (tw, th) = canvas.measure(label, style, width)?;
        canvas.text(
            label,
            style,
            ((width - tw) * 0.5).max(0.0),
            (height - th) * 0.5,
            width,
        )?;
        Ok(())
    })?;
    Ok(brush.cast()?)
}

/// If the title overflows `layout.text.width`, animates a gentle compositor
/// marquee (3 s pause, scroll, pause, return) with zero CPU cost.
fn start_title_marquee(
    gfx: &Gfx,
    text: &Swap,
    track: &Track,
    layout: &Layout,
    reduced: bool,
) -> Result<()> {
    text.front.StopAnimation(h!("Offset.X"))?;
    text.front.SetOffset(Vector3::zero())?;
    if reduced || track.title.trim().is_empty() {
        return Ok(());
    }
    let title_style = TextStyle {
        size: 16.0 * layout.scale,
        bold: true,
        mono: false,
        color: ink(),
    };
    let (needed, _) = gfx.measure_text(&track.title, title_style, 4096.0)?;
    let avail = layout.text.width;
    let overflow = needed - avail;
    if overflow <= 4.0 * layout.scale {
        return Ok(());
    }
    let c = &gfx.compositor;
    let clip = c.CreateInsetClip()?;
    text.holder.SetClip(&clip)?;
    let shift = -(overflow.min(avail * 0.65));
    let travel_ms = ((shift.abs() / (30.0 * layout.scale)) * 1000.0).clamp(1500.0, 8000.0) as u32;
    let total_ms = 3000 + travel_ms + 1500 + 800;
    let t1 = 3000.0 / total_ms as f32;
    let t2 = (3000 + travel_ms) as f32 / total_ms as f32;
    let t3 = (3000 + travel_ms + 1500) as f32 / total_ms as f32;
    let anim = linear(
        c,
        &[(0.0, 0.0), (t1, 0.0), (t2, shift), (t3, shift), (1.0, 0.0)],
        total_ms,
    )?;
    anim.SetIterationBehavior(windows::UI::Composition::AnimationIterationBehavior::Forever)?;
    text.front.StartAnimation(h!("Offset.X"), &anim)?;
    Ok(())
}

#[cfg(test)]
fn look_test_helper(progress: IslandProgress, scale: f32) -> Look {
    Look {
        scale,
        speed: Speed::Normal,
        reduced: false,
        progress,
        album_colors: true,
        ink: ink(),
        lyrics_plate: true,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::island::modules::music::tests::{composition, plain_image};

    const CONTENT: (f32, f32) = (400.0, 139.0);

    fn look(progress: IslandProgress, scale: f32) -> Look {
        look_test_helper(progress, scale)
    }

    #[test]
    fn the_card_builds_for_any_track() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let now = Instant::now();
        let playing = Track::test_fixture();
        let mut paused = playing.clone();
        paused.playing = false;
        let mut live = playing.clone();
        live.timeline = None;
        let mut long = playing.clone();
        long.title = "título ".repeat(72);
        long.artist = "uno\ndos\tالعربية 🎵".into();
        long.cover = Some(Arc::new(plain_image(16, 9)));
        for style in [IslandProgress::Wave, IslandProgress::Simple] {
            for track in [&playing, &paused, &live, &long, &Track::default()] {
                for scale in [1.0, 1.59] {
                    let size = (CONTENT.0 * scale, CONTENT.1 * scale);
                    let card = Card::build(&gfx, look(style, scale), size, track, Some(50), now)?;
                    assert_eq!(card.root().Size()?, Vector2::new(size.0, size.1));
                    assert_eq!(card.bar().is_some(), track.timeline.is_some());
                }
            }
        }
        let wave = look(IslandProgress::Wave, 1.0);
        let card = Card::build(&gfx, wave, CONTENT, &playing, None, now)?;
        assert_eq!(card.volume_shown(), None);
        Ok(())
    }

    /// The content starts below the tabs, but the design measures from the
    /// card's corner.
    #[test]
    fn the_pieces_sit_where_the_design_puts_them() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let wave = look(IslandProgress::Wave, 1.0);
        let track = Track::test_fixture();
        let card = Card::build(&gfx, wave, CONTENT, &track, Some(50), Instant::now())?;
        assert_eq!(card.body.Offset()?.Y, -28.0);
        let cover = card.cover.holder.Offset()?;
        assert_eq!((cover.X, cover.Y), (22.0, 33.0));
        let centers = card.buttons.each_ref().map(|button| {
            let at = button.holder.Offset()?;
            Ok::<_, windows::core::Error>((at.X + BUTTON / 2.0, at.Y + BUTTON / 2.0))
        });
        assert_eq!(
            centers.into_iter().collect::<Result<Vec<_>, _>>()?,
            [(271.0, 69.0), (317.0, 69.0), (364.0, 69.0)]
        );
        let Some(bar) = card.bar() else {
            anyhow::bail!("the fixture has a timeline");
        };
        let (at, size) = (bar.root().Offset()?, bar.root().Size()?);
        assert_eq!((at.X, at.Y + size.Y / 2.0, size.X), (22.0, 125.0, 356.0));

        // At the user's 150 % and 106 %, everything still starts on a whole pixel.
        let scale = 1.59;
        let size = (CONTENT.0 * scale, CONTENT.1 * scale);
        let wave = look(IslandProgress::Wave, scale);
        let card = Card::build(&gfx, wave, size, &track, Some(50), Instant::now())?;
        let mut places = vec![card.body.Offset()?, card.cover.holder.Offset()?];
        places.push(card.text.holder.Offset()?);
        for button in &card.buttons {
            places.push(button.holder.Offset()?);
        }
        if let Some(bar) = card.bar() {
            places.push(bar.root().Offset()?);
        }
        for at in places {
            assert_eq!((at.X.fract(), at.Y.fract()), (0.0, 0.0));
        }
        Ok(())
    }

    #[test]
    fn a_pause_shrinks_the_cover_and_crosses_the_glyphs() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let now = Instant::now();
        let playing = Track::test_fixture();
        let mut paused = playing.clone();
        paused.playing = false;
        let look = look(IslandProgress::Wave, 1.0);
        let card = Card::build(&gfx, look, CONTENT, &paused, None, now)?;
        assert!((card.cover.holder.Scale()?.X * 74.0 - 60.0).abs() < 1e-3);
        assert_eq!((card.play.Opacity()?, card.pause.Opacity()?), (1.0, 0.0));

        let mut card = Card::build(&gfx, look, CONTENT, &playing, None, now)?;
        assert_eq!((card.play.Opacity()?, card.pause.Opacity()?), (0.0, 1.0));
        assert!(card.bar().is_some_and(Bar::moving));
        card.update(&gfx, &playing, &paused, now)?;
        assert!(!card.playing);
        assert!(card.bar().is_some_and(|bar| !bar.moving()));
        card.update(&gfx, &paused, &playing, now)?;
        assert!(card.playing);
        // Still the same song: the cover does not turn nor the title fade.
        assert!(card.cover.back.is_none() && card.text.back.is_none());
        Ok(())
    }

    #[test]
    fn another_song_turns_the_cover_once() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let now = Instant::now();
        let first = Track::test_fixture();
        let mut titled = first.clone();
        titled.title = "Otra".into();
        let mut complete = titled.clone();
        complete.cover = Some(Arc::new(plain_image(8, 8)));
        let wave = look(IslandProgress::Wave, 1.0);
        let mut card = Card::build(&gfx, wave, CONTENT, &first, None, now)?;
        card.update(&gfx, &first, &titled, now)?;
        assert!(card.cover.back.is_some() && card.text.back.is_some());
        let turning = card.cover.front.clone();
        // The cover arrives a moment later, while its face is still hidden.
        let soon = now + Duration::from_millis(60);
        card.update(&gfx, &titled, &complete, soon)?;
        assert_eq!(card.cover.front, turning);
        // Much later it is a new turn, and only two faces are ever kept.
        let later = now + Duration::from_secs(5);
        card.update(&gfx, &complete, &first, later)?;
        assert_ne!(card.cover.front, turning);
        assert_eq!(card.cover.holder.Children()?.Count()?, 2);
        assert_eq!(card.text.holder.Children()?.Count()?, 2);
        Ok(())
    }

    #[test]
    fn the_progress_comes_and_goes_with_the_timeline() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let full = Track::test_fixture();
        // After the fixture, whose position counts from its creation.
        let now = Instant::now();
        let Some(timeline) = full.timeline else {
            anyhow::bail!("the fixture has a timeline");
        };
        let mut live = full.clone();
        live.timeline = None;
        let simple = look(IslandProgress::Simple, 1.0);
        let mut card = Card::build(&gfx, simple, CONTENT, &live, None, now)?;
        let pieces = card.body.Children()?.Count()?;
        assert_eq!(card.times(), None);
        // A live stream keeps an empty bar in the row, so there is no hole.
        assert!(card.has_empty_bar());
        card.update(&gfx, &live, &full, now)?;
        assert!(!card.has_empty_bar());
        assert_eq!(card.times(), Some(("0:42", "-3:18")));
        card.preview(&gfx, timeline, 0.5)?;
        assert_eq!(card.times(), Some(("2:00", "-2:00")));
        let Some(bar) = card.bar() else {
            anyhow::bail!("the progress was just added");
        };
        assert!((bar.at()? - 0.5).abs() < 1e-4);
        card.tick(&gfx, timeline, now + Duration::from_secs(1))?;
        assert_eq!(card.times(), Some(("0:43", "-3:17")));
        card.sync(&gfx, timeline, now)?;
        assert_eq!(card.times(), Some(("0:42", "-3:18")));
        card.update(&gfx, &full, &live, now)?;
        assert_eq!(card.times(), None);
        assert!(card.has_empty_bar());
        assert_eq!(card.body.Children()?.Count()?, pieces);
        // Nothing is filled: only the part not reached yet shows.
        let wave = Card::build(
            &gfx,
            look(IslandProgress::Wave, 1.5),
            CONTENT,
            &live,
            None,
            now,
        )?;
        assert!(wave.has_empty_bar() && wave.bar().is_none());
        Ok(())
    }

    #[test]
    fn the_volume_row_and_the_badge_follow_their_sources() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let track = Track::test_fixture();
        let (wave, size) = (look(IslandProgress::Wave, 1.5), (600.0, 208.5));
        let mut card = Card::build(&gfx, wave, size, &track, Some(95), Instant::now())?;
        assert_eq!(card.volume_shown(), Some((95, "")));
        card.set_volume(&gfx, Some(100), true)?;
        assert_eq!(card.volume_shown(), Some((100, "100 %")));
        card.hide_volume_label()?;
        card.set_volume(&gfx, Some(0), false)?;
        assert_eq!(card.volume_shown(), Some((0, "100 %")));
        card.set_volume(&gfx, None, false)?;
        assert_eq!(card.volume_shown(), None);

        card.set_badge(&gfx, Some(&plain_image(64, 64)))?;
        assert!(card.has_badge());
        let mut other = track.clone();
        other.source = "Otra.exe".into();
        card.update(&gfx, &track, &other, Instant::now())?;
        assert!(!card.has_badge());
        Ok(())
    }

    #[test]
    fn the_pointer_lights_a_button_and_thickens_the_volume() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let wave = look(IslandProgress::Wave, 1.0);
        let track = Track::test_fixture();
        let mut card = Card::build(&gfx, wave, CONTENT, &track, Some(50), Instant::now())?;
        let lights = card.buttons.each_ref().map(|button| button.light.clone());
        // What the pointer does, and the lights that fade in or out with it.
        for (pressed, volume_hot, fading) in [
            (Some(Hit::Next), false, [false, false, true]),
            (None, true, [false, false, true]),
            (None, false, [false, false, false]),
        ] {
            let next = Feedback {
                pressed,
                volume_hot,
            };
            card.set_feedback(next)?;
            assert_eq!(card.feedback(), next);
            let animated = lights
                .each_ref()
                .map(|light| light.TryGetAnimationController(h!("Opacity")).is_ok());
            assert_eq!(animated, fading);
            for light in &lights {
                light.StopAnimation(h!("Opacity"))?;
            }
        }
        // Springs have no controller to ask for: only their target is checked.
        assert_eq!([false, true].map(thickness), [1.0, 2.0]);
        Ok(())
    }

    #[test]
    fn the_speaker_shows_how_loud_it_is() {
        assert_eq!([0, 1, 50, 100].map(speaker), SPEAKERS);
    }
}
