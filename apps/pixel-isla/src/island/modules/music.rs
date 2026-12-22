//! Music module for the island: the pill with the cover and the visualizer, and
//! the card with the controls of the player Windows reports as current.

mod card;
mod layout;
pub(crate) mod pill;
mod progress;

use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicIsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use pixel_config::{IslandConfig, IslandSpeed};
use pixel_core::island::{
    Speed,
    geometry::TAB_BAR_HEIGHT,
    motion::Spring,
    palette,
    spectrum::{self, BANDS},
};
use pixel_shell::{
    audio_loopback::Loopback,
    audio_session,
    icons::{IconImage, load_icon},
    launcher, log,
    status::AudioWatch,
    system::animations_enabled,
    tracker::WindowTracker,
};
use windows::{
    Foundation::{IReference, PropertyValue, TimeSpan},
    UI::{
        Color,
        Composition::{
            CompositionBitmapInterpolationMode, CompositionObject, CompositionStretch, Compositor,
            ContainerVisual, SpringScalarNaturalMotionAnimation, Visual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer, WM_TIMER},
    },
    core::{HSTRING, Interface, h},
};

use self::{
    card::{Card, Look},
    layout::Hit,
    pill::Pill,
};
use crate::{
    gfx::{Canvas, Gfx},
    island::{
        ids::{
            MSG_BADGE, MSG_LYRICS, MSG_MEDIA, MSG_PLAYER_AUDIO, MSG_SPECTRUM, TIMER_PROGRESS,
            TIMER_VOLUME_LABEL,
        },
        module::{
            Command, Cx, Effect, Module, Part, PillFace, Pointer, Seen, Shared, TabId, TabInfo,
            Zone,
        },
        scene::{Tint, dwm_period},
    },
    media::{Control, Track, Watch},
    media_site,
};

const GLYPH: char = '\u{E8D6}';
/// The whole card is 167, tab bar included.
const CONTENT_HEIGHT: f32 = 139.0;
const VOLUME_STEP: i32 = 5;
const VOLUME_LABEL_MS: u32 = 1200;
/// Fill of the square that stands in for a missing cover.
const NO_COVER: f32 = 0.12;
/// Enough for the badge on the largest island.
const BADGE_PIXELS: u32 = 64;
const APPS_FOLDER: &str = "shell:AppsFolder\\";

fn ink() -> Color {
    crate::gfx::ui_text()
}

/// What a new reading of the player means for what is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Nothing,
    Position,
    Content,
}

fn changes(old: &Track, new: &Track) -> Change {
    // `same_content` ignores the timeline, which only comes once the card asks
    // for it: gaining or losing it adds or removes a whole row.
    if !old.same_content(new) || old.timeline.is_some() != new.timeline.is_some() {
        Change::Content
    } else if old.timeline == new.timeline {
        Change::Nothing
    } else {
        Change::Position
    }
}

fn another_song(old: &Track, new: &Track) -> bool {
    old.title != new.title || old.artist != new.artist
}

/// Compares the pixels: players send the same cover again and again, and each
/// time it is decoded into a new image.
fn art_changed(old: &Track, new: &Track) -> bool {
    old.cover != new.cover
}

fn available(hit: Hit, track: &Track) -> bool {
    match hit {
        Hit::Previous => track.previous,
        Hit::PlayPause => track.toggle,
        Hit::Next => track.next,
        Hit::Progress => progress::has_progress(track),
        Hit::Volume | Hit::Speaker | Hit::Cover | Hit::Palette => true,
    }
}

fn stepped(percent: u8, notches: i32) -> u8 {
    i32::from(percent)
        .saturating_add(notches.saturating_mul(VOLUME_STEP))
        .clamp(0, 100) as u8
}

fn wants_capture(pill_seen: bool, playing: bool, visualizer: bool) -> bool {
    pill_seen && playing && visualizer
}

/// The frontmost window of the player. Trackers name apps by their executable
/// or by a prefixed app id, and players by whatever they told Windows.
fn player_window<T: AsRef<str>>(source: &str, windows: &[(isize, T)]) -> Option<isize> {
    windows
        .iter()
        .find(|(_, id)| {
            let id = id.as_ref();
            match id.strip_prefix(APPS_FOLDER) {
                Some(app_id) => audio_session::matches(source, "", Some(app_id)),
                None => audio_session::matches(source, id, None),
            }
        })
        .map(|&(hwnd, _)| hwnd)
}

fn open_windows() -> Vec<(isize, String)> {
    WindowTracker::default()
        .list()
        .into_iter()
        .map(|window| (window.hwnd, window.app_id))
        .collect()
}

fn badge_names(source: &str) -> Vec<String> {
    if source.is_empty() {
        Vec::new()
    } else {
        vec![format!("{APPS_FOLDER}{source}")]
    }
}

/// The middle square of a cover: videos bring wide ones.
fn square(image: &IconImage) -> Cow<'_, IconImage> {
    let side = image.width.min(image.height);
    if image.width == image.height {
        return Cow::Borrowed(image);
    }
    let (left, top) = ((image.width - side) / 2, (image.height - side) / 2);
    let row = image.width as usize * 4;
    let (from, length) = (left as usize * 4, side as usize * 4);
    let bgra = image
        .bgra
        .chunks_exact(row.max(1))
        .skip(top as usize)
        .take(side as usize)
        .filter_map(|row| row.get(from..from + length))
        .flatten()
        .copied()
        .collect();
    Cow::Owned(IconImage {
        width: side,
        height: side,
        bgra,
    })
}

/// Only the square cover: `artwork` is the round one of the menu bar.
fn art(track: &Track) -> Option<Cow<'_, IconImage>> {
    track.cover.as_deref().map(square)
}

/// The corner of the cover: the website, or else the player.
fn corner<'a>(track: Option<&'a Track>, badge: &'a Badge) -> Option<&'a IconImage> {
    track
        .and_then(|track| track.site_badge.as_deref())
        .or(badge.image.as_ref())
}

/// The cover over the whole canvas, or a plain square in its place.
fn paint_cover(
    canvas: &Canvas<'_>,
    cover: Option<&IconImage>,
    side: f32,
    radius: f32,
) -> Result<()> {
    match cover {
        Some(cover) => canvas.image(cover, 0.0, 0.0, side, side, radius),
        None => canvas.fill_rounded(0.0, 0.0, side, side, radius, white(NO_COVER)),
    }
}

/// The blurred cover over the whole shape, whatever its size, and the colours
/// it has at the top corners.
fn cover_tint(gfx: &Gfx, cover: &IconImage) -> Result<Option<Tint>> {
    let Some(bgra) = palette::backdrop(&cover.bgra, cover.width, cover.height) else {
        return Ok(None);
    };
    let (width, height) = palette::BACKDROP_SIZE;
    let corner = |x: usize| match bgra.get(x * 4..x * 4 + 3) {
        Some(&[b, g, r]) => Color {
            A: 255,
            R: r,
            G: g,
            B: b,
        },
        _ => Color::default(),
    };
    let corners = [corner(0), corner(width as usize - 1)];
    let image = IconImage {
        width,
        height,
        bgra,
    };
    let brush = gfx.canvas(width, height, |canvas| {
        canvas.image(&image, 0.0, 0.0, width as f32, height as f32, 0.0)
    })?;
    brush.SetStretch(CompositionStretch::Fill)?;
    brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
    Ok(Some(Tint {
        brush: brush.cast()?,
        corners,
    }))
}

fn white(alpha: f32) -> Color {
    crate::gfx::ui_text_alpha((alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn time_span(ms: u32) -> TimeSpan {
    TimeSpan {
        Duration: i64::from(ms) * 10_000,
    }
}

/// Takes the opacity from wherever it is to `to`.
fn fade(visual: &Visual, to: f32, ms: u32) -> Result<()> {
    if ms == 0 {
        visual.StopAnimation(h!("Opacity"))?;
        visual.SetOpacity(to)?;
        return Ok(());
    }
    let fade = progress::linear(&visual.Compositor()?, &[(1.0, to)], ms)?;
    visual.StartAnimation(h!("Opacity"), &fade)?;
    Ok(())
}

fn spring_to(
    target: &CompositionObject,
    property: &HSTRING,
    to: f32,
    spring: Spring,
) -> Result<()> {
    let motion = spring_animation(&target.Compositor()?, to, spring)?;
    target.StartAnimation(property, &motion)?;
    Ok(())
}

fn spring_animation(
    c: &Compositor,
    to: f32,
    spring: Spring,
) -> Result<SpringScalarNaturalMotionAnimation> {
    let motion = c.CreateSpringScalarAnimation()?;
    motion.SetPeriod(dwm_period(spring))?;
    motion.SetDampingRatio(spring.damping)?;
    let end: IReference<f32> = PropertyValue::CreateSingle(to)?.cast()?;
    motion.SetFinalValue(&end)?;
    Ok(motion)
}

fn look(shared: &Shared) -> Look {
    Look {
        scale: shared.scale,
        speed: match shared.config.speed {
            IslandSpeed::Relaxed => Speed::Relaxed,
            IslandSpeed::Fast => Speed::Fast,
            IslandSpeed::Normal => Speed::Normal,
        },
        reduced: pixel_core::island::theme::resolve_reduced_motion(
            shared.config.accessibility.reduce_motion,
            animations_enabled(),
        ),
        progress: shared.config.music.progress,
        album_colors: shared.config.music.album_colors,
        ink: crate::gfx::ui_accent_color(),
        lyrics_plate: shared.config.music.lyrics_drawer_look
            == pixel_config::LyricsDrawerLook::Cover,
    }
}

/// What the pointer is dragging.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Seek(f32),
    Volume,
}

/// A jump the player has not confirmed yet. Until it does, its readings still
/// carry the old position and would send the bar back.
#[derive(Clone, Copy, Debug)]
struct Jump {
    target: Duration,
    asked: Instant,
}

impl Jump {
    const PATIENCE: Duration = Duration::from_millis(1500);
    const CLOSE: Duration = Duration::from_secs(2);

    fn expired(self, now: Instant) -> bool {
        now.saturating_duration_since(self.asked) >= Self::PATIENCE
    }

    fn over(self, position: Duration, now: Instant) -> bool {
        self.expired(now) || position.abs_diff(self.target) <= Self::CLOSE
    }
}

/// An icon as its loader leaves it: the app it was asked for, and the result.
type Loaded = (String, Option<IconImage>);

/// Icon of the player, loaded on a short thread: the shell may take its time.
struct Badge {
    image: Option<IconImage>,
    /// All that has arrived since the last `take`: loads may end out of order.
    arrived: Arc<Mutex<Vec<Loaded>>>,
    /// 0 once the module is gone.
    window: Arc<AtomicIsize>,
    failed: Vec<String>,
}

impl Badge {
    fn new() -> Self {
        Self {
            image: None,
            arrived: Arc::default(),
            window: Arc::default(),
            failed: Vec::new(),
        }
    }

    fn request(&mut self, source: &str) {
        self.image = None;
        if source.is_empty() || self.window.load(Ordering::Acquire) == 0 {
            return;
        }
        let (arrived, window) = (Arc::clone(&self.arrived), Arc::clone(&self.window));
        let source = source.to_owned();
        let started = thread::Builder::new()
            .name("pixel-isla-badge".into())
            .spawn(move || {
                let image = load_badge(&source);
                arrived
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((source, image));
                let hwnd = window.load(Ordering::Acquire);
                if hwnd != 0 {
                    // SAFETY: The message carries no pointer, and a window that
                    // is gone makes it fail without effect.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd as *mut _)),
                            MSG_BADGE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
        if let Err(error) = started {
            log::line(&format!(
                "isla: no se pudo cargar el icono del reproductor: {error}"
            ));
        }
    }

    /// `true` if the icon of `source` has just arrived.
    fn take(&mut self, source: &str) -> bool {
        let arrived =
            std::mem::take(&mut *self.arrived.lock().unwrap_or_else(PoisonError::into_inner));
        let mut found = false;
        for (asked, image) in arrived {
            if image.is_none() && !self.failed.contains(&asked) {
                log::line(&format!("isla: el reproductor «{asked}» no tiene icono"));
                self.failed.push(asked.clone());
            }
            // Another player may have taken over while it loaded.
            if asked == source && image.is_some() {
                self.image = image;
                found = true;
            }
        }
        found
    }
}

impl Drop for Badge {
    fn drop(&mut self) {
        self.window.store(0, Ordering::Release);
    }
}

fn load_badge(source: &str) -> Option<IconImage> {
    // SAFETY: This thread owns its apartment; every shell interface is released
    // inside `find_badge`, before the matching call below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com.is_err() {
        return None;
    }
    let image = find_badge(source);
    // SAFETY: Balances the successful initialization above.
    unsafe { CoUninitialize() };
    image
}

fn find_badge(source: &str) -> Option<IconImage> {
    if let Some(icon) = badge_names(source)
        .iter()
        .find_map(|name| load_icon(name, BADGE_PIXELS).ok())
    {
        return Some(icon);
    }
    let windows = open_windows();
    let player = player_window(source, &windows)?;
    let (_, app_id) = windows.iter().find(|(hwnd, _)| *hwnd == player)?;
    load_icon(app_id, BADGE_PIXELS).ok()
}

pub struct Music {
    hwnd: HWND,
    watch: Option<Watch>,
    loopback: Option<Loopback>,
    track: Option<Track>,
    seen: Seen,
    card: Option<Card>,
    pill: Option<Pill>,
    /// Computed once per cover.
    backdrop: Option<Tint>,
    capturing: bool,
    levels: [u8; BANDS],
    drag: Option<Drag>,
    jump: Option<Jump>,
    /// Last volume read or set.
    volume: Option<u8>,
    /// Saved non-zero volume for speaker mute toggle.
    unmuted_volume: Option<u8>,
    /// Session override toggled by the palette button on the card.
    album_colors_override: Option<bool>,
    /// Optional synchronized lyrics for the current track.
    lyrics: Option<pixel_core::island::lyrics::LyricsTrack>,
    lyrics_key: String,
    #[cfg_attr(test, allow(dead_code))]
    lyrics_tx: std::sync::mpsc::Sender<(String, Option<pixel_core::island::lyrics::LyricsTrack>)>,
    lyrics_rx: std::sync::mpsc::Receiver<(String, Option<pixel_core::island::lyrics::LyricsTrack>)>,
    /// The percentage is on show: the wheel is still turning.
    volume_label: bool,
    /// Output device, for players without an audio session of their own.
    device: Option<AudioWatch>,
    badge: Badge,
}

impl Music {
    pub fn new() -> Self {
        let (lyrics_tx, lyrics_rx) = std::sync::mpsc::channel();
        Self {
            hwnd: HWND::default(),
            watch: None,
            loopback: None,
            track: None,
            seen: Seen::default(),
            card: None,
            pill: None,
            backdrop: None,
            capturing: false,
            levels: [0; BANDS],
            drag: None,
            jump: None,
            volume: None,
            unmuted_volume: None,
            album_colors_override: None,
            lyrics: None,
            lyrics_key: String::new(),
            lyrics_tx,
            lyrics_rx,
            volume_label: false,
            device: None,
            badge: Badge::new(),
        }
    }

    fn maybe_fetch_lyrics(&mut self, track: &Track, enabled: bool) {
        if !enabled || track.title.trim().is_empty() {
            return;
        }
        let key = format!("{}|{}", track.artist.trim(), track.title.trim());
        if key == self.lyrics_key {
            return;
        }
        self.lyrics_key = key.clone();
        #[cfg(not(test))]
        {
            let title = track.title.trim().to_owned();
            let artist = track.artist.trim().to_owned();
            let duration_s = track.timeline.map(|t| t.duration.as_secs()).unwrap_or(0);
            let tx = self.lyrics_tx.clone();
            let hwnd_raw = self.hwnd.0 as isize;
            let _ = std::thread::Builder::new()
                .name("pixel-lrclib".into())
                .spawn(move || {
                    let parsed = fetch_lrclib(&artist, &title, duration_s);
                    let _ = tx.send((key, parsed));
                    if hwnd_raw != 0 {
                        // SAFETY: Posting MSG_LYRICS to our own live island window.
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                Some(HWND(hwnd_raw as *mut _)),
                                MSG_LYRICS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                });
        }
    }

    fn arm(&self, timer: usize, ms: u32) {
        if !self.hwnd.is_invalid() {
            // SAFETY: The island's window belongs to this thread, and the timer
            // has no callback.
            unsafe { SetTimer(Some(self.hwnd), timer, ms, None) };
        }
    }

    fn disarm(&self, timer: usize) {
        if !self.hwnd.is_invalid() {
            // SAFETY: As above; a timer that is not armed makes it fail harmlessly.
            let _ = unsafe { KillTimer(Some(self.hwnd), timer) };
        }
    }

    fn playing(&self) -> bool {
        self.track.as_ref().is_some_and(|track| track.playing)
    }

    /// Runs after everything that may turn the visualizer on or off.
    fn update_capture(&mut self, config: &IslandConfig) -> Result<()> {
        let wanted = wants_capture(self.seen.pill, self.playing(), config.music.visualizer);
        if wanted != self.capturing {
            self.capturing = wanted;
            self.levels = [0; BANDS];
            if let Some(loopback) = &self.loopback {
                loopback.set_active(wanted);
            }
        }
        let playing = self.playing();
        match &mut self.pill {
            Some(pill) => pill.show(self.levels, playing),
            None => Ok(()),
        }
    }

    /// One more second of the two times, only while they are seen and change.
    fn update_timer(&self, now: Instant) {
        let next = self
            .card
            .as_ref()
            .filter(|_| self.seen.card)
            .and_then(|_| self.track.as_ref()?.timeline)
            .filter(|timeline| timeline.advancing(now) || self.jump.is_some())
            .map(|timeline| progress::next_tick_ms(timeline.position_at(now)));
        match next {
            Some(ms) => self.arm(TIMER_PROGRESS, ms),
            None => self.disarm(TIMER_PROGRESS),
        }
    }

    /// Puts the bar where the player says, unless the pointer holds it or it
    /// has been sent somewhere the player has not reached yet.
    fn sync_position(&mut self, gfx: &Gfx, now: Instant) -> Result<()> {
        let timeline = self.track.as_ref().and_then(|track| track.timeline);
        if let Some(timeline) = timeline {
            let position = timeline.position_at(now);
            if self.jump.is_some_and(|jump| jump.over(position, now)) {
                self.jump = None;
            }
            if self.jump.is_none()
                && !matches!(self.drag, Some(Drag::Seek(_)))
                && let Some(card) = &mut self.card
            {
                card.sync(gfx, timeline, now)?;
            }
        }
        self.update_timer(now);
        Ok(())
    }

    fn tick(&mut self, gfx: &Gfx, now: Instant) -> Result<()> {
        if self.jump.is_some() {
            return self.sync_position(gfx, now);
        }
        let timeline = self.track.as_ref().and_then(|track| track.timeline);
        if !matches!(self.drag, Some(Drag::Seek(_)))
            && let (Some(timeline), Some(card)) = (timeline, &mut self.card)
        {
            card.tick(gfx, timeline, now)?;
            if let Some(lyrics) = &self.lyrics {
                let pos_ms = timeline.position_at(now).as_millis() as u64;
                card.set_lyric(gfx, lyrics.line_at(pos_ms))?;
            }
        }
        self.update_timer(now);
        Ok(())
    }

    /// The player has something new to tell.
    fn take(&mut self, latest: Option<Track>, now: Instant, cx: &mut Cx) -> Result<()> {
        let latest = latest.filter(|track| {
            pixel_core::island::theme::media_source_allowed(
                cx.shared.config.music.media_source_mode,
                &cx.shared.config.music.media_source_apps,
                &track.source,
            )
        });
        let old = std::mem::replace(&mut self.track, latest);
        let Some(new) = self.track.clone() else {
            if old.is_some() {
                self.release();
                self.jump = None;
                self.badge.image = None;
                announce(cx);
            }
            return self.update_capture(&cx.shared.config);
        };
        let Some(old) = old else {
            self.badge.request(&new.source);
            self.maybe_fetch_lyrics(&new, cx.shared.config.music.show_lyrics);
            announce(cx);
            return self.update_capture(&cx.shared.config);
        };
        match changes(&old, &new) {
            Change::Nothing => return Ok(()),
            Change::Position => return self.sync_position(&cx.shared.gfx, now),
            Change::Content => {}
        }
        if art_changed(&old, &new) {
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        if old.cover != new.cover || old.brand != new.brand {
            self.backdrop = None;
            cx.effects.push(Effect::Invalidate(Part::Backdrop));
        }
        if another_song(&old, &new) {
            self.jump = None;
            self.lyrics = None;
            self.lyrics_key.clear();
            self.maybe_fetch_lyrics(&new, cx.shared.config.music.show_lyrics);
            self.drag = self.drag.filter(|drag| *drag == Drag::Volume);
        }
        if old.source != new.source {
            self.badge.request(&new.source);
            // The wheel must not go on from the volume of the player before.
            self.forget_volume();
        }
        self.update_capture(&cx.shared.config)?;
        let ink = self.cover_ink().unwrap_or_else(crate::gfx::ui_accent_color);
        if let Some(card) = &mut self.card {
            // In place: asking for a new card would cut short every animation.
            let gfx = &cx.shared.gfx;
            let updated = card
                .update(gfx, &old, &new, now)
                .and_then(|()| card.set_ink(gfx, ink, &new, now));
            if let Err(error) = updated {
                self.card = None;
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Music)));
                return Err(error);
            }
            if old.source != new.source || old.site_badge != new.site_badge {
                card.set_badge(gfx, corner(self.track.as_ref(), &self.badge))?;
            }
            if old.source != new.source || old.playing != new.playing {
                // A player opens its audio session when it starts to play.
                self.refresh_volume(&cx.shared.gfx)?;
            }
        } else if self.seen.card {
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Music)));
        }
        self.sync_position(&cx.shared.gfx, now)
    }

    /// Drops everything drawn and all that only serves what is on screen.
    fn release(&mut self) {
        self.close_card();
        self.pill = None;
        self.backdrop = None;
        self.device = None;
        self.forget_volume();
    }

    fn forget_volume(&mut self) {
        self.volume = None;
        self.volume_label = false;
        self.disarm(TIMER_VOLUME_LABEL);
    }

    fn close_card(&mut self) {
        self.card = None;
        self.drag = None;
        self.disarm(TIMER_PROGRESS);
    }

    /// The player's own volume, or else that of the output device.
    fn read_volume(&mut self) -> Option<u8> {
        let source = &self.track.as_ref()?.source;
        if let Some(percent) = audio_session::volume(source) {
            self.device = None;
            return Some(percent);
        }
        self.device()?.volume().map(|volume| volume.percent)
    }

    fn device(&mut self) -> Option<&mut AudioWatch> {
        if self.device.is_none() && !self.hwnd.is_invalid() {
            // Not MSG_AUDIO: the volume module would hear every change twice.
            self.device = AudioWatch::new(self.hwnd.0 as isize, MSG_PLAYER_AUDIO);
        }
        self.device.as_mut()
    }

    fn refresh_volume(&mut self, gfx: &Gfx) -> Result<()> {
        self.volume = self.read_volume();
        self.show_volume(gfx)
    }

    /// The percentage, while it is on show, says the same as the bar.
    fn show_volume(&mut self, gfx: &Gfx) -> Result<()> {
        match &mut self.card {
            Some(card) => card.set_volume(gfx, self.volume, self.volume_label),
            None => Ok(()),
        }
    }

    fn write_volume(&mut self, percent: u8, gfx: &Gfx) -> Result<()> {
        let Some(track) = &self.track else {
            return Ok(());
        };
        if self.volume != Some(percent) {
            if !audio_session::set_volume(&track.source, percent) {
                match self.device() {
                    Some(device) => device.set_percent(percent)?,
                    None => return Ok(()),
                }
            }
            self.volume = Some(percent);
        }
        self.show_volume(gfx)
    }

    fn press(&mut self, hit: Option<Hit>, x: f32, cx: &mut Cx) -> Result<bool> {
        let gfx = cx.shared.gfx.clone();
        let (Some(track), Some(card)) = (&self.track, &mut self.card) else {
            return Ok(false);
        };
        let send = |control| {
            if let Some(watch) = &self.watch {
                watch.send(track, control);
            }
        };
        match hit {
            None => return Ok(false),
            Some(Hit::Previous) => send(Control::Previous),
            Some(Hit::PlayPause) => send(Control::PlayPause),
            Some(Hit::Next) => send(Control::Next),
            Some(Hit::Palette) => {
                let current = self
                    .album_colors_override
                    .unwrap_or(cx.shared.config.music.album_colors);
                let next = !current;
                self.album_colors_override = Some(next);
                card.set_album_colors(&gfx, next)?;
                cx.effects.push(Effect::Invalidate(Part::Backdrop));
                // Its dots take their colour from the album too.
                cx.effects.push(Effect::Invalidate(Part::Pill));
            }
            Some(Hit::Speaker) => {
                if let Some(muted) = audio_session::toggle_mute(&track.source) {
                    let shown = if muted {
                        0
                    } else {
                        audio_session::volume(&track.source).unwrap_or(50)
                    };
                    self.volume = Some(shown);
                    card.set_volume(&gfx, Some(shown), false)?;
                } else {
                    let current = self.volume.or_else(|| self.read_volume()).unwrap_or(50);
                    let next = if current > 0 {
                        self.unmuted_volume = Some(current);
                        0
                    } else {
                        self.unmuted_volume.unwrap_or(50)
                    };
                    self.write_volume(next, &gfx)?;
                }
            }
            Some(Hit::Progress) => {
                let fraction = card.layout().progress_fraction(x);
                self.drag = Some(Drag::Seek(fraction));
                if let Some(timeline) = track.timeline {
                    card.preview(&gfx, timeline, fraction)?;
                }
            }
            Some(Hit::Volume) => {
                let percent = card.layout().volume_percent(x);
                // What was read before may be old: a click always counts.
                self.volume = None;
                self.drag = Some(Drag::Volume);
                self.write_volume(percent, &gfx)?;
            }
            Some(Hit::Cover) => {
                if let Some(window) = player_window(&track.source, &open_windows()) {
                    launcher::activate(&[window]);
                }
            }
        }
        Ok(true)
    }

    fn drag_to(&mut self, x: f32, gfx: &Gfx) -> Result<bool> {
        let Some(card) = &mut self.card else {
            return Ok(false);
        };
        match self.drag {
            None => return Ok(false),
            Some(Drag::Seek(_)) => {
                let fraction = card.layout().progress_fraction(x);
                self.drag = Some(Drag::Seek(fraction));
                if let Some(timeline) = self.track.as_ref().and_then(|track| track.timeline) {
                    card.preview(gfx, timeline, fraction)?;
                }
            }
            Some(Drag::Volume) => {
                let percent = card.layout().volume_percent(x);
                self.write_volume(percent, gfx)?;
            }
        }
        Ok(true)
    }

    fn let_go(&mut self, now: Instant) -> bool {
        let drag = self.drag.take();
        if let (Some(Drag::Seek(fraction)), Some(track)) = (drag, &self.track)
            && let Some(timeline) = track.timeline
        {
            let target = timeline.duration.mul_f32(fraction);
            if let Some(watch) = &self.watch {
                watch.send(track, Control::Seek(target));
            }
            // The bar stays there until the player answers, or gives up soon.
            self.jump = Some(Jump { target, asked: now });
            self.update_timer(now);
        }
        drag.is_some()
    }
}

/// A session has come or gone: everything this module shows changes.
fn announce(cx: &mut Cx) {
    cx.effects.extend(
        [
            Part::Tabs,
            Part::Card(TabId::Music),
            Part::Pill,
            Part::Backdrop,
        ]
        .map(Effect::Invalidate),
    );
}

impl Module for Music {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        let window = self.hwnd.0 as isize;
        self.badge.window.store(window, Ordering::Release);
        media_site::set_enabled(cx.shared.config.music.site_logo);
        self.watch = Some(
            Watch::start_with_cover(self.hwnd, MSG_MEDIA)
                .context("no se pudo crear el hilo de la música")?,
        );
        if cx.shared.config.music.visualizer {
            self.loopback = Loopback::start(window, MSG_SPECTRUM);
            if self.loopback.is_none() {
                log::line("isla: no se pudo crear el hilo del visualizador");
            }
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        match msg {
            MSG_MEDIA => {
                let latest = self.watch.as_ref().and_then(Watch::snapshot);
                self.take(latest, Instant::now(), cx)
            }
            // Levels already in the queue when the capture stopped are late.
            MSG_SPECTRUM if self.capturing => {
                self.levels = spectrum::unpack(w.0);
                match &mut self.pill {
                    Some(pill) => pill.show(self.levels, true),
                    None => Ok(()),
                }
            }
            MSG_BADGE => {
                let source = self.track.as_ref().map(|track| track.source.as_str());
                if self.badge.take(source.unwrap_or_default())
                    && let Some(card) = &mut self.card
                {
                    card.set_badge(&cx.shared.gfx, corner(self.track.as_ref(), &self.badge))?;
                }
                Ok(())
            }
            MSG_PLAYER_AUDIO if self.device.is_some() => self.refresh_volume(&cx.shared.gfx),
            WM_TIMER if w.0 == TIMER_PROGRESS => self.tick(&cx.shared.gfx, Instant::now()),
            WM_TIMER if w.0 == TIMER_VOLUME_LABEL => {
                self.disarm(TIMER_VOLUME_LABEL);
                self.volume_label = false;
                match &self.card {
                    Some(card) => card.hide_volume_label(),
                    None => Ok(()),
                }
            }
            MSG_LYRICS => {
                while let Ok((key, parsed)) = self.lyrics_rx.try_recv() {
                    if key == self.lyrics_key {
                        self.lyrics = parsed;
                        if cx.shared.config.music.show_lyrics
                            && let (Some(card), Some(track), Some(lyrics)) =
                                (&mut self.card, &self.track, &self.lyrics)
                            && let Some(timeline) = track.timeline
                        {
                            let pos_ms = timeline.position_at(Instant::now()).as_millis() as u64;
                            let _ = card.set_lyric(&cx.shared.gfx, lyrics.line_at(pos_ms));
                        }
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn command(&mut self, command: Command, _cx: &mut Cx) -> Result<bool> {
        if command != Command::PlayPause {
            return Ok(false);
        }
        let (Some(watch), Some(track)) = (&self.watch, &self.track) else {
            return Ok(false);
        };
        watch.send(track, Control::PlayPause);
        Ok(true)
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        (self.track.is_some() && shared.config.music.enabled).then_some(TabInfo {
            id: TabId::Music,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        self.close_card();
        self.volume = self.read_volume();
        let Some(track) = &self.track else {
            return Ok(None);
        };
        let (gfx, now) = (&cx.shared.gfx, Instant::now());
        let size = (width, height);
        let mut card_look = look(cx.shared);
        if let Some(override_album) = self.album_colors_override {
            card_look.album_colors = override_album;
        }
        card_look.ink = self.cover_ink().unwrap_or(card_look.ink);
        let mut card = Card::build(gfx, card_look, size, track, self.volume, now)?;
        card.set_badge(gfx, corner(self.track.as_ref(), &self.badge))?;
        if cx.shared.config.music.show_lyrics
            && let (Some(lyrics), Some(timeline)) = (&self.lyrics, track.timeline)
        {
            let pos_ms = timeline.position_at(now).as_millis() as u64;
            card.set_lyric(gfx, lyrics.line_at(pos_ms))?;
        }
        let root = card.root().clone();
        self.card = Some(card);
        self.update_timer(now);
        Ok(Some(root))
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        let before = std::mem::replace(&mut self.seen, seen);
        if let Some(watch) = &self.watch {
            watch.show_progress(seen.card);
        }
        if seen == Seen::default() {
            self.release();
        } else if !seen.card {
            self.close_card();
        }
        if seen.pill && !before.pill && self.pill.is_none() && self.track.is_some() {
            // Its dots were let go while nobody saw them.
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        self.update_timer(Instant::now());
        self.update_capture(&cx.shared.config)
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        let (Some(track), Some(card)) = (&self.track, &mut self.card) else {
            return Ok(false);
        };
        let gfx = &cx.shared.gfx;
        // The layout counts from the card's corner, the event from the content's.
        let tabs = TAB_BAR_HEIGHT * cx.shared.scale;
        let at = match event {
            Pointer::Down { x, y } | Pointer::Move { x, y } | Pointer::Up { x, y } => {
                Some((x, y + tabs))
            }
            Pointer::Leave => None,
        };
        let hit = at
            .and_then(|(x, y)| card.layout().hit(x, y))
            .filter(|hit| available(*hit, track));
        let mut feedback = card.feedback().on(event, hit);
        let dragging_volume = self.drag == Some(Drag::Volume);
        feedback.volume_hot |= dragging_volume && matches!(event, Pointer::Move { .. });
        card.set_feedback(feedback)?;
        match event {
            Pointer::Down { x, .. } => {
                self.drag = None;
                self.press(hit, x, cx)
            }
            Pointer::Move { x, .. } => {
                if hit == Some(Hit::Progress)
                    && let Some(timeline) = track.timeline
                {
                    let frac = card.layout().progress_fraction(x);
                    let at_dur = timeline.duration.mul_f32(frac);
                    card.set_hover_time(gfx, Some((x, at_dur)))?;
                } else {
                    card.set_hover_time(gfx, None)?;
                }
                self.drag_to(x, gfx)
            }
            Pointer::Up { .. } => Ok(self.let_go(Instant::now())),
            Pointer::Leave => {
                card.set_hover_time(gfx, None)?;
                // During a drag it only comes when the release never will.
                if self.drag.take().is_some() {
                    self.sync_position(gfx, Instant::now())?;
                }
                Ok(false)
            }
        }
    }

    fn wheel(&mut self, notches: i32, _zone: Zone, cx: &mut Cx) -> Result<bool> {
        if self.track.is_none() {
            return Ok(false);
        }
        // Reading it walks every audio session: once per turn of the wheel.
        let current = if self.volume_label {
            self.volume
        } else {
            self.read_volume()
        };
        let Some(current) = current else {
            return Ok(true);
        };
        self.volume = Some(current);
        self.volume_label = true;
        self.arm(TIMER_VOLUME_LABEL, VOLUME_LABEL_MS);
        self.write_volume(stepped(current, notches), &cx.shared.gfx)?;
        Ok(true)
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        self.pill = None;
        let Some(track) = &self.track else {
            return Ok(None);
        };
        if !cx.shared.config.music.enabled {
            return Ok(None);
        }
        let label = cx
            .shared
            .config
            .music
            .title_in_pill
            .then_some((track.title.as_str(), track.artist.as_str()));
        let mut pill = Pill::build_styled(
            &cx.shared.gfx,
            art(track).as_deref(),
            label,
            match cx.shared.config.shape {
                pixel_config::IslandShape::Island => pixel_core::island::Shape::Island,
                pixel_config::IslandShape::Notch => pixel_core::island::Shape::Notch,
            },
            height,
            cx.shared.scale,
            cx.shared.config.music.visualizer,
            cx.shared.config.music.visualizer_style,
            self.cover_ink(),
            cx.shared.timer.as_ref(),
        )?;
        pill.show(self.levels, track.playing)?;
        let width = pill.width_dip();
        let visual = pill.root().clone();
        self.pill = Some(pill);
        Ok(Some(PillFace { visual, width }))
    }

    fn backdrop(&mut self, cx: &mut Cx) -> Result<Option<Tint>> {
        if !self.album_colors(cx.shared) {
            return Ok(None);
        }
        if self.backdrop.is_none()
            && let Some(track) = &self.track
            && let Some(cover) = track
                .brand
                .as_deref()
                .map(Cow::Borrowed)
                .or_else(|| art(track))
        {
            self.backdrop = cover_tint(&cx.shared.gfx, &cover)?;
        }
        Ok(self.backdrop.clone())
    }
}

impl Music {
    fn album_colors(&self, shared: &Shared) -> bool {
        self.album_colors_override
            .unwrap_or(shared.config.music.album_colors)
    }

    /// The colour of the cover for the dots of the pill and the progress of the
    /// card. Neither the accent nor a plain background change it.
    fn cover_ink(&self) -> Option<Color> {
        let cover = self.track.as_ref()?.cover.as_deref()?;
        let [r, g, b] = palette::cover_colour(&cover.bgra, cover.width, cover.height)?;
        Some(Color {
            A: 255,
            R: r,
            G: g,
            B: b,
        })
    }
}

#[cfg(test)]
impl Music {
    /// The module as it is while `track` plays, without window or threads:
    /// what the off-screen previews draw.
    pub(crate) fn with_track(track: Track, levels: [u8; BANDS]) -> Self {
        let mut music = Self::new();
        music.track = Some(track);
        music.levels = levels;
        music
    }
}

impl Drop for Music {
    fn drop(&mut self) {
        self.disarm(TIMER_PROGRESS);
        self.disarm(TIMER_VOLUME_LABEL);
    }
}

#[cfg(not(test))]
fn fetch_lrclib(
    artist: &str,
    title: &str,
    duration_s: u64,
) -> Option<pixel_core::island::lyrics::LyricsTrack> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent("PixelIsla/0.1 (Windows)")
        .build()
        .ok()?;
    let url = pixel_core::island::lyrics::lrclib_url(title, artist, Some(duration_s));
    let resp = client.get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(&resp.text().ok()?).ok()?;
    let synced = json.get("syncedLyrics").and_then(|v| v.as_str())?;
    let parsed = pixel_core::island::lyrics::LyricsTrack::parse_lrc(synced);
    (!parsed.synced.is_empty()).then_some(parsed)
}

#[cfg(test)]
mod tests {
    use pixel_core::island::{
        history::History,
        motion::{Motion, spring},
    };
    use windows::{
        System::DispatcherQueueController,
        UI::Composition::CompositionSurfaceBrush,
        Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    };

    use super::*;

    /// A compositor on this thread, without a window. Keep the queue alive.
    pub(super) fn composition() -> Result<(DispatcherQueueController, Gfx)> {
        let options = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        // SAFETY: The options are initialized and only read during the call.
        let queue = unsafe { CreateDispatcherQueueController(options)? };
        Ok((queue, Gfx::new()?))
    }

    /// An opaque blue image.
    pub(super) fn plain_image(width: u32, height: u32) -> IconImage {
        IconImage {
            width,
            height,
            bgra: [200, 60, 20, 255].repeat((width * height) as usize),
        }
    }

    /// The module with a track but without window, threads or audio.
    fn module(gfx: Gfx, track: Option<Track>) -> (Music, Shared) {
        let mut music = Music::new();
        music.watch = track.clone().map(Watch::test_snapshot);
        music.track = track;
        let shared = Shared {
            hwnd: HWND::default(),
            gfx,
            config: IslandConfig::default(),
            scale: 1.0,
            cover: Default::default(),
            history: History::new(),
            shelf: Default::default(),
            clipboard: Default::default(),
            agents: Default::default(),
            tiles: Default::default(),
            timer: None,
        };
        (music, shared)
    }

    fn parts(effects: &[Effect]) -> Vec<Part> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Invalidate(part) => Some(*part),
                Effect::Toast(_)
                | Effect::Dismiss(_)
                | Effect::OpenTab(_)
                | Effect::FileDrag(_) => None,
            })
            .collect()
    }

    const PILL: Seen = Seen {
        pill: true,
        card: false,
    };
    const CARD: Seen = Seen {
        pill: false,
        card: true,
    };

    #[test]
    fn the_wheel_changes_volume_in_steps_of_five() {
        assert_eq!(stepped(50, 1), 55);
        assert_eq!(stepped(98, 1), 100);
        assert_eq!(stepped(3, -1), 0);
        assert_eq!(stepped(50, -2), 40);
        assert_eq!(stepped(50, i32::MAX), 100);
    }

    #[test]
    fn the_springs_get_the_period_the_dwm_expects() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let period = |spring| -> Result<i64> {
            let motion = spring_animation(&gfx.compositor, 1.0, spring)?;
            Ok(motion.Period()?.Duration)
        };
        // 450 ms an oscillation, over 2π: 71.6 ms.
        let close = period(spring(Motion::Close, Speed::Normal, false))?;
        assert!((close - 716_000).abs() < 1_000, "{close}");
        assert_eq!(period(Spring::default())?, 10_000);
        Ok(())
    }

    #[test]
    fn a_timeline_that_arrives_rebuilds_the_card() {
        let full = Track::test_fixture();
        let mut live = full.clone();
        live.timeline = None;
        assert_eq!(changes(&live, &full), Change::Content);
        assert_eq!(changes(&full, &live), Change::Content);
        assert_eq!(changes(&full, &full.clone()), Change::Nothing);
        // A second reading is anchored at another instant.
        thread::sleep(Duration::from_millis(1));
        let mut moved = full.clone();
        moved.timeline = Track::test_fixture().timeline;
        assert_ne!(moved.timeline, full.timeline);
        assert_eq!(changes(&full, &moved), Change::Position);
        let mut other = full.clone();
        other.title = "Otra".into();
        assert_eq!(changes(&full, &other), Change::Content);
    }

    #[test]
    fn the_same_cover_decoded_again_is_not_another_one() {
        let mut old = Track::test_fixture();
        old.cover = Some(Arc::new(plain_image(8, 8)));
        let mut new = old.clone();
        new.cover = Some(Arc::new(plain_image(8, 8)));
        assert_eq!(changes(&old, &new), Change::Content);
        assert!(!art_changed(&old, &new));
        new.cover = None;
        assert!(art_changed(&old, &new));
    }

    #[test]
    fn the_cover_click_finds_the_players_window() {
        assert_eq!(
            player_window("Chrome", &[(1, r"C:\Apps\chrome.exe")]),
            Some(1)
        );
        assert_eq!(
            player_window(
                "Spotify.exe",
                &[(1, r"C:\Apps\Code.exe"), (2, r"C:\Apps\Spotify.exe")]
            ),
            Some(2)
        );
        assert_eq!(
            player_window(
                "Contoso.Player_abc!App",
                &[(3, r"shell:AppsFolder\Contoso.Player_abc!App")]
            ),
            Some(3)
        );
        assert_eq!(player_window("", &[(1, r"C:\Apps\chrome.exe")]), None);
    }

    #[test]
    fn capture_runs_only_while_the_pill_shows_playing_music() {
        for seen in [false, true] {
            for playing in [false, true] {
                for visualizer in [false, true] {
                    assert_eq!(
                        wants_capture(seen, playing, visualizer),
                        seen && playing && visualizer
                    );
                }
            }
        }
    }

    #[test]
    fn the_badge_is_looked_up_by_the_source_app() {
        assert_eq!(
            badge_names("Contoso.Player_abc!App"),
            ["shell:AppsFolder\\Contoso.Player_abc!App"]
        );
        assert!(badge_names("").is_empty());
    }

    #[test]
    fn a_late_icon_of_another_player_is_dropped() {
        let mut badge = Badge::new();
        let put = |badge: &Badge, source: &str, image| {
            badge
                .arrived
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((source.to_owned(), image));
        };
        put(&badge, "A.exe", Some(plain_image(2, 2)));
        assert!(!badge.take("B.exe") && badge.image.is_none());
        put(&badge, "B.exe", Some(plain_image(2, 2)));
        assert!(badge.take("B.exe") && badge.image.is_some());
        assert!(!badge.take("B.exe"), "nothing new arrived");
        // Both before the first message is handled, the old one last.
        badge.image = None;
        put(&badge, "B.exe", Some(plain_image(2, 2)));
        put(&badge, "A.exe", Some(plain_image(4, 4)));
        assert!(badge.take("B.exe"));
        assert_eq!(badge.image.as_ref().map(|image| image.width), Some(2));
    }

    #[test]
    fn wide_covers_are_cropped_to_their_middle() {
        let mut wide = plain_image(4, 2);
        // First pixel of the second column, where the square starts.
        wide.bgra[4..8].copy_from_slice(&[1, 2, 3, 4]);
        let cropped = square(&wide);
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(cropped.bgra.len(), 16);
        assert_eq!(cropped.bgra[..4], [1, 2, 3, 4]);
        let tall = square(&plain_image(2, 5)).into_owned();
        assert_eq!((tall.width, tall.height, tall.bgra.len()), (2, 2, 16));
        assert!(matches!(square(&plain_image(3, 3)), Cow::Borrowed(_)));
    }

    #[test]
    fn the_round_artwork_never_stands_in_for_the_cover() {
        let mut track = Track::test_fixture();
        track.artwork = Some(Arc::new(plain_image(8, 8)));
        assert!(art(&track).is_none());
        track.cover = Some(Arc::new(plain_image(4, 4)));
        assert_eq!(art(&track).map(|cover| cover.width), Some(4));
    }

    #[test]
    fn a_jump_waits_for_the_player_but_not_forever() {
        let asked = Instant::now();
        let jump = Jump {
            target: Duration::from_secs(120),
            asked,
        };
        let soon = asked + Duration::from_millis(200);
        assert!(!jump.over(Duration::from_secs(42), soon));
        assert!(jump.over(Duration::from_secs(121), soon));
        assert!(jump.over(Duration::from_secs(42), asked + Duration::from_millis(1500)));
    }

    #[test]
    fn the_tab_and_the_pill_need_a_session() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let (mut silent, mut shared) = module(gfx.clone(), None);
        assert_eq!(silent.tab(&shared), None);
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        assert!(silent.pill(36.0, &mut cx)?.is_none());
        assert!(silent.render(400.0, 139.0, &mut cx)?.is_none());
        assert!(!silent.wheel(1, Zone::Pill, &mut cx)?);
        assert!(!silent.command(Command::PlayPause, &mut cx)?);

        let (mut music, mut shared) = module(gfx, Some(Track::test_fixture()));
        let tab = music.tab(&shared);
        assert_eq!(
            tab.map(|tab| (tab.id, tab.height)),
            Some((TabId::Music, 139.0))
        );
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let Some(face) = music.pill(36.0, &mut cx)? else {
            anyhow::bail!("there is a session");
        };
        // The default shape is the notch, whose title pill is the wide one.
        assert_eq!(cx.shared.config.shape, pixel_config::IslandShape::Notch);
        let expected_w = if cx.shared.config.music.title_in_pill {
            pixel_core::island::geometry::NOTCH_TITLE_PILL_WIDTH
        } else {
            pixel_core::island::geometry::PILL_WIDTH
        };
        assert_eq!(face.width, expected_w);
        assert_eq!(
            face.visual.Size()?,
            windows_numerics::Vector2::new(expected_w, 36.0)
        );
        cx.shared.config.music.title_in_pill = false;
        let Some(compact) = music.pill(36.0, &mut cx)? else {
            anyhow::bail!("there is a session");
        };
        assert_eq!(compact.width, pixel_core::island::geometry::PILL_WIDTH);
        shared.config.music.enabled = false;
        assert_eq!(music.tab(&shared), None);
        Ok(())
    }

    #[test]
    fn the_backdrop_is_the_cover_itself() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let mut track = Track::test_fixture();
        let (mut plain, mut shared) = module(gfx.clone(), Some(track.clone()));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        assert!(plain.backdrop(&mut cx)?.is_none());
        track.cover = Some(Arc::new(plain_image(8, 8)));
        let (mut music, mut shared) = module(gfx, Some(track));
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let Some(brush) = music.backdrop(&mut cx)? else {
            anyhow::bail!("the cover has colours");
        };
        assert!(brush.brush.cast::<CompositionSurfaceBrush>().is_ok());
        assert!(brush.corners.iter().all(|corner| corner.A == 255));
        assert_eq!(music.backdrop(&mut cx)?, Some(brush), "once per cover");
        cx.shared.config.music.album_colors = false;
        assert!(music.backdrop(&mut cx)?.is_none());
        Ok(())
    }

    #[test]
    fn a_session_that_comes_or_goes_redraws_everything() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let (mut music, mut shared) = module(gfx, None);
        let mut effects = Vec::new();
        let now = Instant::now();
        let everything = [
            Part::Tabs,
            Part::Card(TabId::Music),
            Part::Pill,
            Part::Backdrop,
        ];
        for latest in [Some(Track::test_fixture()), None] {
            effects.clear();
            let mut cx = Cx {
                shared: &mut shared,
                effects: &mut effects,
            };
            music.take(latest, now, &mut cx)?;
            assert_eq!(parts(&effects), everything);
        }
        Ok(())
    }

    #[test]
    fn the_open_card_is_updated_without_asking_for_another() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let full = Track::test_fixture();
        let mut first = full.clone();
        first.timeline = None;
        let (mut music, mut shared) = module(gfx, Some(first));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        music.seen(CARD, &mut cx)?;
        assert!(music.render(400.0, 139.0, &mut cx)?.is_some());
        let bar = |music: &Music| music.card.as_ref().is_some_and(|card| card.bar().is_some());
        assert!(!bar(&music));
        // The position arrives a moment after opening.
        let now = Instant::now();
        music.take(Some(full.clone()), now, &mut cx)?;
        assert!(bar(&music));
        let mut paused = full.clone();
        paused.playing = false;
        music.take(Some(paused), now, &mut cx)?;
        assert!(cx.effects.is_empty(), "{:?}", parts(cx.effects));
        // Only another cover changes the pill and the colours.
        let mut other = full;
        other.title = "Otra".into();
        other.cover = Some(Arc::new(plain_image(8, 8)));
        music.take(Some(other), now, &mut cx)?;
        assert_eq!(parts(&effects), [Part::Pill, Part::Backdrop]);
        Ok(())
    }

    #[test]
    fn another_player_does_not_inherit_the_volume() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let first = Track::test_fixture();
        let mut second = first.clone();
        second.source = "Otra.exe".into();
        let (mut music, mut shared) = module(gfx, Some(first));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        // The wheel has just turned over the pill.
        music.volume = Some(80);
        music.volume_label = true;
        music.take(Some(second), Instant::now(), &mut cx)?;
        assert_eq!((music.volume, music.volume_label), (None, false));
        Ok(())
    }

    #[test]
    fn the_percentage_on_show_follows_the_bar() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let (mut music, mut shared) = module(gfx.clone(), Some(Track::test_fixture()));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        music.render(400.0, 139.0, &mut cx)?;
        // Already at each volume, so that nothing reaches the real audio.
        let mut turn = |percent, label| -> Result<Option<(u8, String)>> {
            music.volume = Some(percent);
            music.volume_label = label;
            music.write_volume(percent, &gfx)?;
            let shown = music.card.as_ref().and_then(Card::volume_shown);
            Ok(shown.map(|(percent, text)| (percent, text.to_owned())))
        };
        assert_eq!(turn(100, true)?, Some((100, "100 %".into())));
        assert_eq!(turn(20, true)?, Some((20, "20 %".into())));
        // Hidden: it is not drawn again for nothing.
        assert_eq!(turn(50, false)?, Some((50, "20 %".into())));
        Ok(())
    }

    #[test]
    fn the_levels_reach_the_pill_only_while_it_is_seen() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let (mut music, mut shared) = module(gfx, Some(Track::test_fixture()));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let all = WPARAM(spectrum::pack([4; BANDS]));
        let quiet = Some([[1.0, 0.0, 0.0, 0.0]; BANDS]);
        let shown = |music: &Music| match &music.pill {
            Some(pill) => pill.opacities(),
            None => Ok(None),
        };
        music.pill(36.0, &mut cx)?;
        music.message(MSG_SPECTRUM, all, LPARAM(0), &mut cx)?;
        assert_eq!(shown(&music)?, quiet);
        music.seen(PILL, &mut cx)?;
        assert!(music.capturing);
        music.message(MSG_SPECTRUM, all, LPARAM(0), &mut cx)?;
        assert_eq!(shown(&music)?, Some([[1.0; 4]; BANDS]));
        // Paused: the capture stops and the bars do not stay up.
        let mut paused = Track::test_fixture();
        paused.playing = false;
        music.take(Some(paused), Instant::now(), &mut cx)?;
        assert!(!music.capturing);
        music.message(MSG_SPECTRUM, all, LPARAM(0), &mut cx)?;
        assert_eq!(shown(&music)?, quiet);
        assert!(cx.effects.is_empty());
        Ok(())
    }

    #[test]
    fn nothing_is_kept_when_nothing_is_seen() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let mut track = Track::test_fixture();
        track.cover = Some(Arc::new(plain_image(8, 8)));
        let (mut music, mut shared) = module(gfx, Some(track));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        music.seen(CARD, &mut cx)?;
        music.render(400.0, 139.0, &mut cx)?;
        music.pill(36.0, &mut cx)?;
        music.backdrop(&mut cx)?;
        music.seen(PILL, &mut cx)?;
        assert!(music.card.is_none() && music.pill.is_some() && music.capturing);
        music.seen(Seen::default(), &mut cx)?;
        assert!(music.pill.is_none() && music.backdrop.is_none() && !music.capturing);
        assert!(cx.effects.is_empty());
        // Back in sight, the pill has to be made again, and asked for once.
        music.seen(PILL, &mut cx)?;
        music.seen(PILL, &mut cx)?;
        assert_eq!(parts(&effects), [Part::Pill]);
        Ok(())
    }

    #[test]
    fn dragging_the_bar_jumps_on_release() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let (mut music, mut shared) = module(gfx, Some(Track::test_fixture()));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        music.seen(CARD, &mut cx)?;
        music.render(400.0, 139.0, &mut cx)?;
        let times = |music: &Music| {
            let (elapsed, _) = music.card.as_ref()?.times()?;
            Some(elapsed.to_owned())
        };
        // The progress line is at 125 in the card, so at 97 in the content.
        assert!(music.pointer(Pointer::Down { x: 200.0, y: 97.0 }, &mut cx)?);
        assert_eq!(times(&music).as_deref(), Some("2:00"));
        // A reading meanwhile does not take the bar from the pointer.
        music.take(Some(Track::test_fixture()), Instant::now(), &mut cx)?;
        assert_eq!(times(&music).as_deref(), Some("2:00"));
        assert!(music.pointer(Pointer::Move { x: 289.0, y: 60.0 }, &mut cx)?);
        assert_eq!(times(&music).as_deref(), Some("3:00"));
        assert!(music.pointer(Pointer::Up { x: 289.0, y: 60.0 }, &mut cx)?);
        assert_eq!(music.drag, None);
        let target = music.jump.map(|jump| jump.target.as_secs());
        assert_eq!(target, Some(180));
        // The player never answers: the bar returns to where the track is.
        let later = Instant::now() + Duration::from_secs(2);
        music.tick(&cx.shared.gfx, later)?;
        assert!(music.jump.is_none());
        assert_eq!(times(&music).as_deref(), Some("0:44"));
        // A drag that loses the button jumps nowhere.
        music.pointer(Pointer::Down { x: 200.0, y: 97.0 }, &mut cx)?;
        music.pointer(Pointer::Leave, &mut cx)?;
        assert!(music.drag.is_none() && music.jump.is_none());
        assert_eq!(times(&music).as_deref(), Some("0:42"));
        Ok(())
    }

    #[test]
    fn buttons_the_player_does_not_offer_do_nothing() -> Result<()> {
        let (_queue, gfx) = composition()?;
        let mut track = Track::test_fixture();
        track.next = false;
        let (mut music, mut shared) = module(gfx, Some(track));
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        music.render(400.0, 139.0, &mut cx)?;
        let pressed = |music: &Music| music.card.as_ref().and_then(|card| card.feedback().pressed);
        assert!(!music.pointer(Pointer::Down { x: 364.0, y: 41.0 }, &mut cx)?);
        assert_eq!(pressed(&music), None);
        assert!(music.pointer(Pointer::Down { x: 271.0, y: 41.0 }, &mut cx)?);
        assert_eq!(pressed(&music), Some(Hit::Previous));
        music.pointer(Pointer::Leave, &mut cx)?;
        assert_eq!(pressed(&music), None);
        assert!(!music.pointer(Pointer::Down { x: 150.0, y: 72.0 }, &mut cx)?);
        Ok(())
    }
}
