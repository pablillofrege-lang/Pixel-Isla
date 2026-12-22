//! Windows media sessions are read on a dedicated MTA worker. Event callbacks
//! only mark the state dirty and wake the worker, even during bursts.

use pixel_shell::{icons::IconImage, imagery};
use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Storage::Streams::{DataReader, IRandomAccessStreamReference},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::RuntimeType,
};
use windows_future::IAsyncOperation;

use crate::media_site::{self, Ask, Known};

const SESSION: u8 = 1;
const TRACK: u8 = 2;
const PLAYBACK: u8 = 4;
const TIMELINE: u8 = 8;
/// The website of the track, or its logo, has been found.
const SITE: u8 = 16;
const TIMEOUT: Duration = Duration::from_secs(3);

/// A local monotonic anchor, advanced without querying the player on each tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    position: Duration,
    pub duration: Duration,
    recorded: Instant,
    rate: f64,
}

impl Timeline {
    fn new(start: i64, end: i64, position: i64, age: Duration, rate: f64) -> Option<Self> {
        let length = end.checked_sub(start).filter(|length| *length > 0)?;
        let duration = Duration::from_secs_f64(length as f64 / 10_000_000.0);
        let relative = position.clamp(start, end).checked_sub(start)?;
        let rate = if rate.is_finite() { rate } else { 1.0 };
        let seconds = (relative as f64 / 10_000_000.0 + age.as_secs_f64() * rate)
            .clamp(0.0, duration.as_secs_f64());
        Some(Self {
            position: Duration::from_secs_f64(seconds),
            duration,
            recorded: Instant::now(),
            rate,
        })
    }

    pub fn position_at(self, now: Instant) -> Duration {
        Duration::from_secs_f64(
            (self.position.as_secs_f64()
                + now.saturating_duration_since(self.recorded).as_secs_f64() * self.rate)
                .clamp(0.0, self.duration.as_secs_f64()),
        )
    }

    pub fn advancing(self, now: Instant) -> bool {
        let position = self.position_at(now);
        (self.rate > 0.0 && position < self.duration) || (self.rate < 0.0 && !position.is_zero())
    }
}

fn timeline_age(updated: i64, now: SystemTime) -> Duration {
    const UNIX_OFFSET: u128 = 116_444_736_000_000_000;
    if updated <= 0 {
        return Duration::ZERO;
    }
    let ticks = now
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() / 100 + UNIX_OFFSET)
        .unwrap_or(0)
        .saturating_sub(updated as u128);
    Duration::from_secs_f64(ticks as f64 / 10_000_000.0)
}

#[derive(Clone, Copy)]
pub enum Control {
    Previous,
    PlayPause,
    Next,
    Seek(Duration),
}

#[derive(Clone, Default, PartialEq)]
pub struct Track {
    generation: u64,
    pub title: String,
    pub artist: String,
    pub source: String,
    pub playing: bool,
    pub previous: bool,
    pub toggle: bool,
    pub next: bool,
    pub artwork: Option<Arc<IconImage>>,
    pub cover: Option<Arc<IconImage>>,
    /// The logo of the website, for the corner of a cover that is its own.
    pub site_badge: Option<Arc<IconImage>>,
    /// The colour of the website, when its logo is the cover.
    pub brand: Option<Arc<IconImage>>,
    pub timeline: Option<Timeline>,
}

impl Track {
    pub fn same_content(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.title == other.title
            && self.artist == other.artist
            && self.source == other.source
            && self.playing == other.playing
            && self.previous == other.previous
            && self.toggle == other.toggle
            && self.next == other.next
            && match (&self.artwork, &other.artwork) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && match (&self.cover, &other.cover) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.site_badge == other.site_badge
            && self.brand == other.brand
    }
}

impl Track {
    /// What the page did not tell: its logo instead of the missing cover, or
    /// else in the corner of the one it has. When a page tells nothing, Chrome
    /// may send its own icon as the cover, square and with clear corners: that
    /// one is not kept.
    fn dress(&mut self, Known { site, page_title }: &Known) {
        let stand_in = *page_title
            && self.artist.is_empty()
            && site.cover.is_some()
            && self
                .cover
                .as_ref()
                .is_some_and(|cover| cover.width == cover.height && cover.bgra.get(3) == Some(&0));
        if self.cover.is_some() && !stand_in {
            self.site_badge = Some(Arc::clone(&site.badge));
        } else if let Some(cover) = &site.cover {
            self.artwork = Some(Arc::new(imagery::circular((**cover).clone())));
            self.cover = Some(Arc::clone(cover));
            self.brand.clone_from(&site.brand);
        }
    }
}

#[cfg(test)]
impl Track {
    pub fn test_fixture() -> Self {
        Self {
            title: "A deliberately long track title for clipping".into(),
            artist: "Artist".into(),
            playing: true,
            previous: true,
            toggle: true,
            next: true,
            timeline: Timeline::new(0, 2_400_000_000, 420_000_000, Duration::ZERO, 1.0),
            ..Default::default()
        }
    }
}

/// What plays now, once its site has had time to arrive. For the previews.
#[cfg(test)]
pub fn playing_now() -> Option<Track> {
    // No window has this handle: posting to it fails without effect.
    let watch = Watch::start_with_cover(HWND(0x7fff_fff1 as *mut _), 0)?;
    watch.show_progress(true);
    thread::sleep(Duration::from_secs(6));
    watch.snapshot()
}

fn fallback_artwork() -> Option<&'static Arc<IconImage>> {
    static FALLBACK: OnceLock<Option<Arc<IconImage>>> = OnceLock::new();
    FALLBACK
        .get_or_init(|| {
            imagery::decode(
                include_bytes!("../../../assets/media-fallback.png"),
                128,
                1_000_000,
            )
            .map(imagery::circular)
            .map(Arc::new)
        })
        .as_ref()
}

/// The supplied fallback is bundled, so it works offline and after installation.
pub fn artwork_arc(track: &Track) -> Option<Arc<IconImage>> {
    track
        .artwork
        .clone()
        .or_else(|| fallback_artwork().cloned())
}

fn read_thumbnail_bytes(thumbnail: IRandomAccessStreamReference) -> Option<Vec<u8>> {
    let stream =
        complete_with_timeout(thumbnail.OpenReadAsync().ok()?, Duration::from_millis(400))?;
    let size = stream.Size().ok()?;
    // Reject oversized streams before allocating or asking Windows to decode.
    if size == 0 || size > 2 * 1024 * 1024 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    if complete_with_timeout(
        reader.LoadAsync(size as u32).ok()?,
        Duration::from_millis(400),
    )? != size as u32
    {
        return None;
    }
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

fn read_artwork_and_cover(
    thumbnail: IRandomAccessStreamReference,
    with_cover: bool,
) -> (Option<Arc<IconImage>>, Option<Arc<IconImage>>) {
    let Some(bytes) = read_thumbnail_bytes(thumbnail) else {
        return (None, None);
    };
    let artwork = imagery::decode(&bytes, 128, 16_000_000)
        .map(imagery::circular)
        .map(Arc::new);
    let cover = with_cover
        .then(|| imagery::decode(&bytes, 256, 16_000_000).map(Arc::new))
        .flatten();
    (artwork, cover)
}

fn seek_ticks(duration: Duration, target: Duration) -> i64 {
    let clamped = target.min(duration);
    (clamped.as_nanos() / 100).min(i64::MAX as u128) as i64
}

#[derive(Clone)]
struct Events {
    wake: SyncSender<()>,
    dirty: Arc<AtomicU8>,
}

impl Events {
    fn mark(&self, flags: u8) {
        self.dirty.fetch_or(flags, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

pub struct Watch {
    window: Arc<AtomicIsize>,
    state: Arc<Mutex<Option<Track>>>,
    events: Events,
    commands: SyncSender<(u64, Control)>,
    progress: Arc<AtomicBool>,
}

impl Watch {
    #[cfg(test)]
    pub fn test_snapshot(track: Track) -> Self {
        let (wake, _inbox) = mpsc::sync_channel(1);
        let (commands, _requests) = mpsc::sync_channel(4);
        Self {
            window: Arc::new(AtomicIsize::new(0)),
            state: Arc::new(Mutex::new(Some(track))),
            events: Events {
                wake,
                dirty: Arc::new(AtomicU8::new(0)),
            },
            commands,
            progress: Arc::new(AtomicBool::new(false)),
        }
    }

    // Kept for lightweight media watchers without cover decoding.
    #[allow(dead_code)]
    pub fn start(hwnd: HWND, message: u32) -> Option<Self> {
        Self::spawn(hwnd, message, false)
    }

    pub fn start_with_cover(hwnd: HWND, message: u32) -> Option<Self> {
        Self::spawn(hwnd, message, true)
    }

    fn spawn(hwnd: HWND, message: u32, with_cover: bool) -> Option<Self> {
        let window = Arc::new(AtomicIsize::new(hwnd.0 as isize));
        let state = Arc::new(Mutex::new(None));
        let progress = Arc::new(AtomicBool::new(false));
        let (wake, inbox) = mpsc::sync_channel(1);
        let (commands, requests) = mpsc::sync_channel(4);
        let events = Events {
            wake,
            dirty: Arc::new(AtomicU8::new(0)),
        };
        {
            let (window, state, events) = (window.clone(), state.clone(), events.clone());
            let progress = progress.clone();
            thread::Builder::new()
                .name("pixel-isla-media".into())
                .spawn(move || {
                    // SAFETY: This is a new thread. The apartment is kept alive
                    // until all of the worker's WinRT objects have been dropped.
                    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                        run(
                            &window, message, &state, &events, &inbox, &requests, &progress,
                            with_cover,
                        );
                        unsafe { RoUninitialize() };
                    }
                })
                .ok()?;
        }
        Some(Self {
            window,
            state,
            events,
            commands,
            progress,
        })
    }

    pub fn snapshot(&self) -> Option<Track> {
        self.state.lock().ok().and_then(|state| state.clone())
    }

    /// Subscribe only while the music popup is visible. Closing it also stops
    /// timeline reads, independently of the existing metadata/playback watch.
    pub fn show_progress(&self, visible: bool) {
        if self.progress.swap(visible, Ordering::AcqRel) != visible {
            self.events.mark(TIMELINE);
        }
    }

    /// Reads the track again, after a change in the settings.
    pub fn refresh(&self) {
        self.events.mark(TRACK);
    }

    pub fn send(&self, track: &Track, control: Control) {
        if self.commands.try_send((track.generation, control)).is_ok() {
            self.events.mark(0);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // The worker can be inside a media app's asynchronous operation.
        self.window.store(0, Ordering::Release);
        self.events.mark(0);
    }
}

fn complete<T: RuntimeType>(operation: IAsyncOperation<T>) -> Option<T> {
    complete_with_timeout(operation, TIMEOUT)
}

fn complete_with_timeout<T: RuntimeType>(
    operation: IAsyncOperation<T>,
    timeout: Duration,
) -> Option<T> {
    let (send, receive) = mpsc::channel();
    operation
        .SetCompleted(&windows_future::AsyncOperationCompletedHandler::<T>::new(
            move |_, _| {
                // Only a wake-up crosses threads. Non-agile streams and all other
                // WinRT results are retrieved on the worker's original apartment.
                let _ = send.send(());
                Ok(())
            },
        ))
        .ok()?;
    match receive.recv_timeout(timeout) {
        Ok(()) => operation.GetResults().ok(),
        Err(_) => {
            let _ = operation.Cancel();
            None
        }
    }
}

struct Current {
    session: Session,
    track_event: Option<i64>,
    playback_event: Option<i64>,
    timeline_event: Option<i64>,
    source: String,
    title: String,
    artist: String,
    artwork: Option<Arc<IconImage>>,
    cover: Option<Arc<IconImage>>,
    with_cover: bool,
    site: Option<Known>,
    playing: bool,
    /// The number of the last search for the site: the ones before give up.
    search: Arc<AtomicU64>,
}

impl Current {
    fn new(session: Session, events: &Events) -> Self {
        let track = events.clone();
        let playback = events.clone();
        let source = session
            .SourceAppUserModelId()
            .map(|value| value.to_string_lossy())
            .unwrap_or_default();
        let track_event = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                track.mark(TRACK);
                Ok(())
            }))
            .ok();
        let playback_event = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                playback.mark(PLAYBACK);
                Ok(())
            }))
            .ok();
        Self {
            session,
            track_event,
            playback_event,
            timeline_event: None,
            source,
            title: String::new(),
            artist: String::new(),
            artwork: None,
            cover: None,
            with_cover: false,
            site: None,
            playing: false,
            search: Arc::default(),
        }
    }

    fn with_cover(mut self, enabled: bool) -> Self {
        self.with_cover = enabled;
        self
    }

    fn update_track(&mut self) {
        // A failed read belongs to this metadata change, not to the previous
        // song. Never pair yesterday's title/artist with the current session.
        self.title.clear();
        self.artist.clear();
        self.artwork = None;
        self.cover = None;
        if let Some(properties) = self
            .session
            .TryGetMediaPropertiesAsync()
            .ok()
            .and_then(complete)
        {
            self.title = properties
                .Title()
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            self.artist = properties
                .Artist()
                .map(|value| value.to_string_lossy())
                .unwrap_or_default();
            if let Ok(thumbnail) = properties.Thumbnail() {
                let (artwork, cover) = read_artwork_and_cover(thumbnail, self.with_cover);
                self.artwork = artwork;
                self.cover = cover;
            }
        }
    }

    fn recall_site(&mut self) {
        self.site = media_site::known(&self.ask());
    }

    fn ask(&self) -> Ask {
        Ask {
            source: self.source.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
        }
    }

    /// `true` when it has just gone from anything else to playing.
    fn started(&mut self) -> bool {
        let info = self.session.GetPlaybackInfo();
        let playing = info
            .and_then(|info| info.PlaybackStatus())
            .is_ok_and(|status| status == Status::Playing);
        !std::mem::replace(&mut self.playing, playing) && playing
    }

    fn search_site(&self, events: &Events) {
        let mine = self.search.fetch_add(1, Ordering::AcqRel) + 1;
        let (search, events) = (Arc::clone(&self.search), events.clone());
        media_site::look_up(
            self.ask(),
            self.site.clone(),
            move || search.load(Ordering::Acquire) == mine,
            move || events.mark(SITE),
        );
    }

    fn watch_timeline(&mut self, enabled: bool, events: &Events) {
        if enabled && self.timeline_event.is_none() {
            let events = events.clone();
            self.timeline_event = self
                .session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    events.mark(TIMELINE);
                    Ok(())
                }))
                .ok();
        } else if !enabled && let Some(token) = self.timeline_event.take() {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }

    fn snapshot(&self, generation: u64, progress: bool) -> Option<Track> {
        let info = self.session.GetPlaybackInfo().ok()?;
        let status = info.PlaybackStatus().ok()?;
        if !matches!(status, Status::Playing | Status::Paused | Status::Changing) {
            return None;
        }
        let playing = matches!(status, Status::Playing | Status::Changing);
        let controls = info.Controls().ok()?;
        let timeline = progress
            .then(|| {
                let timeline = self.session.GetTimelineProperties().ok()?;
                let rate = if playing {
                    info.PlaybackRate()
                        .ok()
                        .and_then(|rate| rate.Value().ok())
                        .unwrap_or(1.0)
                } else {
                    0.0
                };
                Timeline::new(
                    timeline.StartTime().ok()?.Duration,
                    timeline.EndTime().ok()?.Duration,
                    timeline.Position().ok()?.Duration,
                    timeline
                        .LastUpdatedTime()
                        .map(|time| timeline_age(time.UniversalTime, SystemTime::now()))
                        .unwrap_or_default(),
                    rate,
                )
            })
            .flatten();
        let mut track = Track {
            generation,
            title: self.title.clone(),
            artist: self.artist.clone(),
            source: self.source.clone(),
            artwork: self.artwork.clone(),
            cover: self.cover.clone(),
            playing,
            timeline,
            previous: controls.IsPreviousEnabled().unwrap_or(false),
            next: controls.IsNextEnabled().unwrap_or(false),
            toggle: controls.IsPlayPauseToggleEnabled().unwrap_or(false)
                || if playing {
                    controls.IsPauseEnabled()
                } else {
                    controls.IsPlayEnabled()
                }
                .unwrap_or(false),
            ..Default::default()
        };
        if let Some(site) = &self.site {
            track.dress(site);
        }
        Some(track)
    }

    fn command(&self, control: Control) {
        let operation = match control {
            Control::Previous => self.session.TrySkipPreviousAsync(),
            Control::Next => self.session.TrySkipNextAsync(),
            Control::PlayPause => {
                let Ok(info) = self.session.GetPlaybackInfo() else {
                    return;
                };
                if info
                    .Controls()
                    .and_then(|c| c.IsPlayPauseToggleEnabled())
                    .unwrap_or(false)
                {
                    self.session.TryTogglePlayPauseAsync()
                } else if info
                    .PlaybackStatus()
                    .is_ok_and(|status| matches!(status, Status::Playing | Status::Changing))
                {
                    self.session.TryPauseAsync()
                } else {
                    self.session.TryPlayAsync()
                }
            }
            Control::Seek(target) => {
                let Ok(timeline) = self.session.GetTimelineProperties() else {
                    return;
                };
                let (Ok(start), Ok(end)) = (timeline.StartTime(), timeline.EndTime()) else {
                    return;
                };
                let Some(length) = end.Duration.checked_sub(start.Duration).filter(|&l| l > 0)
                else {
                    return;
                };
                let duration = Duration::from_secs_f64(length as f64 / 10_000_000.0);
                let position = start
                    .Duration
                    .saturating_add(seek_ticks(duration, target).min(length));
                self.session.TryChangePlaybackPositionAsync(position)
            }
        };
        if let Ok(operation) = operation {
            // Keep commands ordered even if the player acknowledges one slowly.
            let _ = complete(operation);
        }
    }
}

impl Drop for Current {
    fn drop(&mut self) {
        self.search.fetch_add(1, Ordering::AcqRel);
        if let Some(token) = self.track_event {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback_event {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
        if let Some(token) = self.timeline_event {
            let _ = self.session.RemoveTimelinePropertiesChanged(token);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    window: &AtomicIsize,
    message: u32,
    state: &Mutex<Option<Track>>,
    events: &Events,
    inbox: &Receiver<()>,
    requests: &Receiver<(u64, Control)>,
    progress: &AtomicBool,
    with_cover: bool,
) {
    let Some(manager) = Manager::RequestAsync().ok().and_then(complete) else {
        return;
    };
    let sessions = events.clone();
    let current_session = events.clone();
    let sessions_event = manager
        .SessionsChanged(&TypedEventHandler::new(move |_, _| {
            sessions.mark(SESSION);
            Ok(())
        }))
        .ok();
    let current_event = manager
        .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            current_session.mark(SESSION);
            Ok(())
        }))
        .ok();
    let mut current: Option<Current> = None;
    let mut generation: u64 = 0;
    events.mark(SESSION);
    while inbox.recv().is_ok() && window.load(Ordering::Acquire) != 0 {
        let mut dirty = events.dirty.swap(0, Ordering::AcqRel);
        if dirty & SESSION != 0 {
            let session = manager.GetCurrentSession().ok();
            if session.as_ref() != current.as_ref().map(|active| &active.session) {
                generation = generation.wrapping_add(1);
                current =
                    session.map(|session| Current::new(session, events).with_cover(with_cover));
                dirty |= TRACK;
            }
        }
        let progress = progress.load(Ordering::Acquire);
        if let Some(active) = &mut current {
            active.watch_timeline(progress, events);
        }
        if dirty != 0 {
            if dirty & TRACK != 0
                && let Some(current) = &mut current
            {
                current.update_track();
                current.started();
                current.recall_site();
                current.search_site(events);
            } else if let Some(current) = &mut current {
                if dirty & SITE != 0 {
                    current.recall_site();
                }
                // Playing again, maybe now with its tab in front.
                if dirty & PLAYBACK != 0 && current.started() && current.site.is_none() {
                    current.search_site(events);
                }
            }
            let latest = current
                .as_ref()
                .and_then(|current| current.snapshot(generation, progress));
            if let Ok(mut snapshot) = state.lock()
                && *snapshot != latest
            {
                *snapshot = latest;
                drop(snapshot);
                let hwnd = window.load(Ordering::Acquire);
                if hwnd != 0 {
                    // SAFETY: Posts a notification by value to the bar. The
                    // message holds no reference to the worker or its data.
                    unsafe {
                        let _ =
                            PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
        for (target, control) in requests.try_iter().take(4) {
            if window.load(Ordering::Acquire) == 0 {
                break;
            }
            if target == generation
                && let Some(active) = &current
                && manager.GetCurrentSession().ok().as_ref() == Some(&active.session)
            {
                active.command(control);
            }
        }
    }
    if let Some(token) = sessions_event {
        let _ = manager.RemoveSessionsChanged(token);
    }
    if let Some(token) = current_event {
        let _ = manager.RemoveCurrentSessionChanged(token);
    }
}

#[cfg(test)]
mod native_probe {
    use super::*;
    use anyhow::Context;

    #[test]
    fn progress_uses_source_age_and_playback_rate_then_clamps_at_both_ends() -> anyhow::Result<()> {
        let mut timeline = Timeline::new(
            300_000_000,
            1_500_000_000,
            450_000_000,
            Duration::from_secs(5),
            2.0,
        )
        .context("finite playing timeline")?;
        let anchor = Instant::now();
        timeline.recorded = anchor;
        assert_eq!(timeline.position_at(anchor), Duration::from_secs(25));
        assert_eq!(
            timeline.position_at(anchor + Duration::from_secs(10)),
            Duration::from_secs(45)
        );
        assert!(timeline.advancing(anchor));
        assert_eq!(
            timeline.position_at(anchor + Duration::from_secs(100)),
            Duration::from_secs(120)
        );
        assert!(!timeline.advancing(anchor + Duration::from_secs(100)));
        timeline.rate = -2.0;
        assert_eq!(
            timeline.position_at(anchor + Duration::from_secs(100)),
            Duration::ZERO
        );
        assert!(!timeline.advancing(anchor + Duration::from_secs(100)));
        Ok(())
    }

    #[test]
    fn paused_live_and_invalid_timelines_do_not_invent_progress() -> anyhow::Result<()> {
        let paused = Timeline::new(0, 900_000_000, 150_000_000, Duration::from_secs(300), 0.0)
            .context("finite paused timeline")?;
        assert_eq!(
            paused.position_at(paused.recorded + Duration::from_secs(60)),
            Duration::from_secs(15)
        );
        assert!(!paused.advancing(paused.recorded));
        for (start, end) in [(0, 0), (100, 20), (i64::MIN, i64::MAX)] {
            assert!(Timeline::new(start, end, 0, Duration::ZERO, 1.0).is_none());
        }
        let normalized = Timeline::new(0, 900_000_000, -1, Duration::ZERO, f64::NAN)
            .context("normalized timeline")?;
        assert_eq!(normalized.position_at(normalized.recorded), Duration::ZERO);
        Ok(())
    }

    #[test]
    fn timeline_utc_age_ignores_missing_or_future_timestamps() {
        const UNIX_OFFSET: i64 = 116_444_736_000_000_000;
        let now = UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(
            timeline_age(UNIX_OFFSET + 970_000_000, now),
            Duration::from_secs(3)
        );
        assert_eq!(
            timeline_age(UNIX_OFFSET + 1_010_000_000, now),
            Duration::ZERO
        );
        assert_eq!(timeline_age(0, now), Duration::ZERO);
    }

    #[test]
    fn progress_visibility_wakes_the_worker_only_when_it_changes() {
        let (wake, inbox) = mpsc::sync_channel(1);
        let (commands, _requests) = mpsc::sync_channel(4);
        let watch = Watch {
            window: Arc::new(AtomicIsize::new(0)),
            state: Arc::new(Mutex::new(None)),
            events: Events {
                wake,
                dirty: Arc::new(AtomicU8::new(0)),
            },
            commands,
            progress: Arc::new(AtomicBool::new(false)),
        };
        watch.show_progress(false);
        assert!(inbox.try_recv().is_err());
        watch.show_progress(true);
        assert!(inbox.try_recv().is_ok());
        watch.show_progress(true);
        assert!(inbox.try_recv().is_err());
        watch.show_progress(false);
        assert!(inbox.try_recv().is_ok());
    }

    #[test]
    fn a_position_update_does_not_invalidate_track_content_but_transport_changes_do() {
        let old = Track::test_fixture();
        let mut new = old.clone();
        new.timeline = Timeline::new(0, 2_400_000_000, 840_000_000, Duration::ZERO, 1.0);
        assert!(old.same_content(&new));
        new.playing = false;
        assert!(!old.same_content(&new));
    }

    #[test]
    fn the_source_and_the_cover_are_part_of_the_content() {
        let base = Track::test_fixture();
        let mut with_source = base.clone();
        with_source.source = "Spotify.exe".into();
        assert!(!base.same_content(&with_source));

        let mut with_cover = base.clone();
        with_cover.cover = Some(Arc::new(IconImage {
            width: 1,
            height: 1,
            bgra: vec![0, 0, 0, 255],
        }));
        assert!(!base.same_content(&with_cover));
    }

    #[test]
    fn a_site_fills_the_missing_cover_or_only_signs_the_one_there_is() {
        let picture = |side: u32| {
            Arc::new(IconImage {
                width: side,
                height: side,
                bgra: vec![255; (side * side * 4) as usize],
            })
        };
        let site = media_site::Site {
            cover: Some(picture(4)),
            badge: picture(2),
            brand: Some(picture(3)),
        };
        let known = |site: &media_site::Site, page_title| Known {
            site: Arc::new(media_site::Site {
                cover: site.cover.clone(),
                badge: site.badge.clone(),
                brand: site.brand.clone(),
            }),
            page_title,
        };
        let mut bare = Track::default();
        bare.dress(&known(&site, true));
        assert!(bare.cover == site.cover && bare.brand == site.brand);
        assert!(bare.artwork.is_some() && bare.site_badge.is_none());

        let own = Some(picture(8));
        let mut covered = Track {
            cover: own.clone(),
            ..Default::default()
        };
        assert!(!covered.same_content(&bare));
        // With nothing told by the page, one with clear corners is Chrome's icon.
        let mut icon = (*picture(8)).clone();
        icon.bgra[..4].fill(0);
        let mut stand_in = covered.clone();
        stand_in.cover = Some(Arc::new(icon));
        stand_in.dress(&known(&site, true));
        assert!(stand_in.cover == site.cover && stand_in.site_badge.is_none());
        let mut radio = covered.clone();
        radio.dress(&known(&site, true));
        assert!(radio.cover == own);

        covered.dress(&known(&site, false));
        assert!(covered.cover == own && covered.brand.is_none());
        assert_eq!(covered.site_badge.as_ref(), Some(&site.badge));

        // A logo too small for the card changes nothing.
        let small = media_site::Site {
            cover: None,
            ..site
        };
        let mut bare = Track::default();
        bare.dress(&known(&small, true));
        assert!(bare == Track::default());
    }

    #[test]
    fn seeking_is_clamped_to_the_track() {
        let duration = Duration::from_secs(240);
        assert_eq!(seek_ticks(duration, Duration::from_secs(10)), 100_000_000);
        assert_eq!(
            seek_ticks(duration, Duration::from_secs(300)),
            2_400_000_000
        );
        assert_eq!(seek_ticks(duration, Duration::ZERO), 0);
    }

    #[test]
    #[ignore = "Read-only artwork probe of the current Windows media session"]
    fn native_artwork_stream_stays_on_its_apartment_and_fallback_decodes()
    -> windows::core::Result<()> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let result = (|| {
            use windows::{
                Storage::Streams::{
                    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
                },
                core::Interface,
            };
            let check_stream = || -> Option<()> {
                let stream = InMemoryRandomAccessStream::new().ok()?;
                let writer =
                    DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0).ok()?).ok()?;
                writer
                    .WriteBytes(include_bytes!("../../../assets/media-fallback.png"))
                    .ok()?;
                complete(writer.StoreAsync().ok()?)?;
                let reference = RandomAccessStreamReference::CreateFromStream(&stream).ok()?;
                let (image, cover) = read_artwork_and_cover(reference.cast().ok()?, true);
                assert!(cover.is_some_and(|cover| cover.width > 0 && cover.width <= 256));
                let image = image?;
                assert!(image.width > 0 && image.width <= 128 && image.width == image.height);
                Some(())
            };
            assert!(
                check_stream().is_some(),
                "Known local thumbnail stream did not decode"
            );
            let fallback = artwork_arc(&Track::default())
                .is_some_and(|image| image.width > 0 && image.width <= 128);
            let Some(manager) = Manager::RequestAsync().ok().and_then(complete) else {
                return fallback;
            };
            if let Ok(session) = manager.GetCurrentSession() {
                let (wake, _inbox) = mpsc::sync_channel(1);
                let events = Events {
                    wake,
                    dirty: Arc::new(AtomicU8::new(0)),
                };
                let mut current = Current::new(session, &events);
                current.update_track();
                current.watch_timeline(true, &events);
                assert!(current.timeline_event.is_some());
                if let Some(track) = current.snapshot(1, true) {
                    if let Some(timeline) = track.timeline {
                        eprintln!(
                            "Native timeline: {} / {} seconds",
                            timeline.position_at(Instant::now()).as_secs(),
                            timeline.duration.as_secs()
                        );
                    } else {
                        eprintln!("Current session does not publish a finite timeline");
                    }
                }
                current.watch_timeline(false, &events);
                assert!(current.timeline_event.is_none());
                if let Some(image) = &current.artwork {
                    assert!(image.width <= 128 && image.height <= 128);
                    eprintln!("Windows media artwork: {}x{}", image.width, image.height);
                } else {
                    eprintln!(
                        "Current session provides no readable artwork; bundled fallback is available"
                    );
                }
            } else {
                eprintln!("No active media session; bundled fallback is available");
            }
            fallback
        })();
        unsafe {
            RoUninitialize();
        }
        assert!(result);
        Ok(())
    }

    #[test]
    #[ignore = "Requires the Windows media session service"]
    fn windows_media_manager_responds_in_mta() -> windows::core::Result<()> {
        // SAFETY: Initialize this test thread's apartment and release it
        // after the manager has been dropped.
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let manager = Manager::RequestAsync().ok().and_then(complete);
        let connected = manager
            .as_ref()
            .is_some_and(|manager| manager.GetSessions().is_ok());
        drop(manager);
        // SAFETY: Balances this thread's successful initialization.
        unsafe {
            RoUninitialize();
        }
        assert!(connected);
        Ok(())
    }
}
