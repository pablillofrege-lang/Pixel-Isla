//! Extra widgets in the bar's right zone: timer, song, GitHub activity, device
//! batteries, GIF, microphone, storage and recycle bin.
//!
//! Each one is off by default and costs nothing while off: no watcher, no
//! timer, no process, no network. When on, every source is event-driven
//! (shell change notifications, audio endpoint callbacks, a file watch) or has
//! one long timer, and the 1-second ones run only while the thing they show is
//! actually moving (a running timer, a playing song, an animated GIF).

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Instant,
};

use pixel_config::{Config, Language};
use pixel_core::bar::MAX_EXTRAS;
use pixel_shell::{
    accessories::{BluetoothModel, Kind, Snapshot},
    bar_sources::{self, BinStats},
    icons::IconImage,
    mic::{self, MicWatch},
    privacy::PrivacyWatch,
    recycle_bin::{self, BinWatch},
    timer_share::{self, FileWatch, TimerSnapshot},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer, WM_APP},
};

use super::{
    github::{self, Summary},
    social::{self, Metric, Reading, Source},
};
use crate::{accessories::Monitor, media};

pub const MSG_BIN: u32 = WM_APP + 60;
pub const MSG_MIC: u32 = WM_APP + 61;
pub const MSG_PRIVACY: u32 = WM_APP + 62;
pub const MSG_DEVICES: u32 = WM_APP + 63;
pub const MSG_TIMER_FILE: u32 = WM_APP + 64;
pub const MSG_GITHUB: u32 = WM_APP + 65;
pub const MSG_FOLLOWERS: u32 = WM_APP + 66;
pub const MSG_VIEWS: u32 = WM_APP + 67;

pub const TIMER_SECOND: usize = 20;
pub const TIMER_STORAGE: usize = 21;
pub const TIMER_GIF: usize = 22;
pub const TIMER_GITHUB: usize = 23;
pub const TIMER_BIN: usize = 24;
pub const TIMER_FOLLOWERS: usize = 25;
pub const TIMER_VIEWS: usize = 26;

/// Free space changes slowly: one look a minute while the widget is on.
const STORAGE_EVERY_MS: u32 = 60_000;
/// The shell sends bursts of bin notifications; one count per burst.
const BIN_DEBOUNCE_MS: u32 = 400;
/// GitHub is asked at most every half hour, and again in five minutes after a failure.
const GITHUB_EVERY_MS: u32 = 30 * 60 * 1000;
const GITHUB_RETRY_MS: u32 = 5 * 60 * 1000;
const GIF_MAX_BYTES: u64 = 8 * 1024 * 1024;
const GIF_MAX_FRAMES: usize = 150;
const GIF_MAX_PIXELS: u64 = 1024 * 1024;
/// Frames are kept at this height (the bar is at most about 100 px tall).
const GIF_KEEP_HEIGHT: u32 = 96;
/// No GIF frame is shown for less than this, whatever the file asks.
const GIF_MIN_FRAME_MS: u32 = 50;

/// The widgets, in the order they appear in the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraKind {
    Timer,
    Song,
    Github,
    Devices,
    Gif,
    Followers,
    Views,
    Mic,
    Storage,
    Trash,
}

impl ExtraKind {
    pub const ALL: [Self; 10] = [
        Self::Timer,
        Self::Song,
        Self::Github,
        Self::Devices,
        Self::Gif,
        Self::Followers,
        Self::Views,
        Self::Mic,
        Self::Storage,
        Self::Trash,
    ];

    /// Index of the layout slot (`BarSpec::extras`).
    #[must_use]
    pub const fn slot(self) -> usize {
        self as usize
    }

    #[must_use]
    pub fn from_slot(slot: usize) -> Option<Self> {
        Self::ALL.get(slot).copied()
    }
}

/// A picture shared by pointer: equal only if it is the very same image, which
/// is what makes "did this widget change" cheap.
#[derive(Clone, Debug)]
pub struct Art(pub Arc<IconImage>);

impl PartialEq for Art {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceGlyph {
    Mouse,
    Headset,
    Gamepad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceChip {
    pub glyph: DeviceGlyph,
    pub percent: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicState {
    Muted,
    Live,
    /// Live, and some app is using it right now.
    InUse,
    Missing,
}

/// What one widget shows. Comparing two faces says whether it must be redrawn.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtraFace {
    Timer {
        label: String,
        progress_pct: u8,
        running: bool,
        focus: bool,
    },
    Song {
        title: String,
        artist: String,
        playing: bool,
        progress_pct: Option<u8>,
        cover: Option<Art>,
    },
    Github {
        summary: Option<Summary>,
    },
    Devices {
        items: Vec<DeviceChip>,
    },
    Gif {
        frame: Art,
        /// Width over height of the picture.
        aspect: f32,
        paused: bool,
    },
    /// Followers of the chosen account; `None` while the first answer is awaited.
    Followers {
        reading: Option<Reading>,
    },
    Views {
        reading: Option<Reading>,
    },
    Mic {
        state: MicState,
    },
    Storage {
        free: String,
        used_pct: u8,
    },
    Trash {
        items: u64,
    },
}

/// Base width in DIPs (at 100 % bar size) of a widget.
#[must_use]
pub fn face_width(face: &ExtraFace) -> f32 {
    match face {
        ExtraFace::Timer { .. } => 88.0,
        ExtraFace::Song { .. } => 214.0,
        ExtraFace::Github { .. } => 118.0,
        ExtraFace::Devices { items } => {
            if items.is_empty() {
                56.0
            } else {
                14.0 + 42.0 * items.len() as f32
            }
        }
        ExtraFace::Gif { aspect, .. } => 12.0 + (34.0 * aspect).clamp(24.0, 108.0),
        ExtraFace::Followers { .. } | ExtraFace::Views { .. } => 78.0,
        ExtraFace::Mic { .. } => 40.0,
        ExtraFace::Storage { .. } => 78.0,
        ExtraFace::Trash { .. } => 56.0,
    }
}

/// Widths for `BarSpec::extras`: `0.0` where a slot has no face.
#[must_use]
pub fn slot_widths(faces: &[Option<ExtraFace>]) -> [f32; MAX_EXTRAS] {
    let mut widths = [0.0; MAX_EXTRAS];
    for (width, face) in widths.iter_mut().zip(faces) {
        *width = face.as_ref().map_or(0.0, face_width);
    }
    widths
}

/// What a click on the song widget means.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SongZone {
    Previous,
    PlayPause,
    Next,
    /// A point on the progress bar, `0.0..=1.0`.
    Seek(f32),
    Body,
}

/// `x`, `y`, `w`, `h` are inside the widget, in the bar's pixels at `scale`.
#[must_use]
pub fn song_zone(x: f32, y: f32, w: f32, h: f32, scale: f32) -> SongZone {
    let (x, y, w, h) = (x / scale, y / scale, w / scale, h / scale);
    if x >= w - 76.0 {
        return if x < w - 52.0 {
            SongZone::Previous
        } else if x < w - 28.0 {
            SongZone::PlayPause
        } else {
            SongZone::Next
        };
    }
    let (bar_from, bar_to) = (42.0, w - 80.0);
    if y >= h - 9.0 && x >= bar_from && x <= bar_to {
        return SongZone::Seek(((x - bar_from) / (bar_to - bar_from)).clamp(0.0, 1.0));
    }
    if x < bar_from {
        SongZone::PlayPause
    } else {
        SongZone::Body
    }
}

/// `1.5 KB`, `52 MB`, `412 GB`: one decimal below 10 units, none from 10.
#[must_use]
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 10.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Shrinks a premultiplied BGRA picture to `target_h` rows by averaging (never
/// enlarges). Returns the pixels and their size.
#[must_use]
pub fn shrink_bgra(src: &[u8], w: u32, h: u32, target_h: u32) -> (Vec<u8>, u32, u32) {
    if h <= target_h || w == 0 || h == 0 {
        return (src.to_vec(), w, h);
    }
    let out_h = target_h.max(1);
    let out_w = ((u64::from(w) * u64::from(out_h)) / u64::from(h)).max(1) as u32;
    let mut out = vec![0u8; (out_w * out_h * 4) as usize];
    for oy in 0..out_h {
        let y0 = oy * h / out_h;
        let y1 = ((oy + 1) * h / out_h).max(y0 + 1).min(h);
        for ox in 0..out_w {
            let x0 = ox * w / out_w;
            let x1 = ((ox + 1) * w / out_w).max(x0 + 1).min(w);
            let mut sum = [0u32; 4];
            let mut n = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * w + x) * 4) as usize;
                    for (c, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(src[i + c]);
                    }
                    n += 1;
                }
            }
            let o = ((oy * out_w + ox) * 4) as usize;
            for (c, total) in sum.iter().enumerate() {
                out[o + c] = ((total + n / 2) / n.max(1)) as u8;
            }
        }
    }
    (out, out_w, out_h)
}

pub type Labels = crate::strings::ExtrasLabels;

#[must_use]
pub fn labels(lang: Language) -> &'static Labels {
    crate::strings::extras_in(lang)
}

/// Whole percent of `pos` in `len` seconds; `None` when the length is unknown.
#[must_use]
pub fn progress_pct(pos: f32, len: f32) -> Option<u8> {
    (len > 0.0).then(|| (pos / len * 100.0).round().clamp(0.0, 100.0) as u8)
}

#[must_use]
pub fn timer_face(snap: &TimerSnapshot, now_ms: u64) -> Option<ExtraFace> {
    snap.is_shown().then(|| ExtraFace::Timer {
        label: timer_share::clock_label(snap.remaining_at(now_ms)),
        progress_pct: (snap.progress_at(now_ms) * 100.0).round() as u8,
        running: snap.running,
        focus: snap.focus,
    })
}

#[must_use]
pub fn storage_face(free: u64, total: u64) -> ExtraFace {
    let used = total.saturating_sub(free);
    ExtraFace::Storage {
        free: format_size(free),
        used_pct: (used * 100).checked_div(total).unwrap_or(0) as u8,
    }
}

/// Mouse, headset and gamepad batteries from the accessory reader, with the
/// Bluetooth headsets and pads it recognizes by model filling in their gaps.
#[must_use]
pub fn devices_face(snapshot: &Snapshot) -> ExtraFace {
    let glyph_of = |kind: Kind| match kind {
        Kind::Mouse => DeviceGlyph::Mouse,
        Kind::Headset => DeviceGlyph::Headset,
        Kind::Gamepad => DeviceGlyph::Gamepad,
    };
    let mut items: Vec<DeviceChip> = snapshot
        .devices
        .iter()
        .map(|d| DeviceChip {
            glyph: glyph_of(d.kind),
            percent: d.percent,
        })
        .collect();
    for model in BluetoothModel::ALL {
        let Some(status) = snapshot.bluetooth.status(model).filter(|s| s.connected) else {
            continue;
        };
        let glyph = if model == BluetoothModel::DualSense {
            DeviceGlyph::Gamepad
        } else {
            DeviceGlyph::Headset
        };
        if let Some(chip) = items
            .iter_mut()
            .find(|c| c.glyph == glyph && c.percent.is_none())
        {
            chip.percent = status.percent;
        } else if !items.iter().any(|c| c.glyph == glyph) {
            items.push(DeviceChip {
                glyph,
                percent: status.percent,
            });
        }
    }
    items.truncate(4);
    ExtraFace::Devices { items }
}

/// Text for the hover note of a widget.
#[must_use]
pub fn tooltip_for(face: &ExtraFace, lang: Language) -> String {
    let t = labels(lang);
    match face {
        ExtraFace::Timer {
            label,
            running,
            focus,
            ..
        } => {
            let phase = if *focus { t.timer_focus } else { t.timer_break };
            if *running {
                format!("{phase} {label}")
            } else {
                format!("{phase} {label} ({})", t.timer_paused)
            }
        }
        ExtraFace::Song { title, artist, .. } => {
            if artist.is_empty() {
                title.clone()
            } else {
                format!("{title} – {artist}")
            }
        }
        ExtraFace::Github { summary: None } => t.github_loading.to_owned(),
        ExtraFace::Github { summary: Some(s) } => format!(
            "GitHub: {} {} · {} {}",
            s.today, t.github_today, s.streak, t.github_streak
        ),
        ExtraFace::Devices { items } if items.is_empty() => t.devices_none.to_owned(),
        ExtraFace::Devices { items } => items
            .iter()
            .map(|c| match c.percent {
                Some(p) => format!("{p} %"),
                None => "—".to_owned(),
            })
            .collect::<Vec<_>>()
            .join(" · "),
        ExtraFace::Gif { .. } => t.gif_click.to_owned(),
        ExtraFace::Followers { reading } => social_tooltip(*reading, t.followers, t),
        ExtraFace::Views { reading } => social_tooltip(*reading, t.views, t),
        ExtraFace::Mic { state } => match state {
            MicState::Muted => t.mic_muted,
            MicState::Live => t.mic_live,
            MicState::InUse => t.mic_in_use,
            MicState::Missing => t.mic_missing,
        }
        .to_owned(),
        ExtraFace::Storage { free, used_pct } => {
            format!("{free} {} · {used_pct} %", t.storage_free)
        }
        ExtraFace::Trash { items: 0 } => t.trash_empty.to_owned(),
        ExtraFace::Trash { items } => format!("{items} {}", t.trash_items),
    }
}

fn social_tooltip(reading: Option<Reading>, word: &str, t: &Labels) -> String {
    match reading {
        None => t.social_loading.to_owned(),
        Some(r) => format!("{} {word} · {:+} {}", r.count, r.gain, t.social_today),
    }
}

/// What the app must do after a click that this module cannot do alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExtraAction {
    None,
    Media(MediaCommand),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaCommand {
    Previous,
    PlayPause,
    Next,
    Seek(f32),
}

struct GifPlayer {
    frames: Vec<(Art, u32)>,
    index: usize,
    paused: bool,
    aspect: f32,
}

type GithubSlot = Arc<Mutex<Option<Option<Summary>>>>;
type SocialSlot = Arc<Mutex<Option<Option<Reading>>>>;

/// One followers or views counter: what it follows, its last answer and its request.
struct Counter {
    source: Option<Source>,
    key: String,
    reading: Option<Reading>,
    slot: SocialSlot,
    asked: bool,
}

impl Counter {
    fn new() -> Self {
        Self {
            source: None,
            key: String::new(),
            reading: None,
            slot: Arc::new(Mutex::new(None)),
            asked: false,
        }
    }

    /// Follows `account` with `key`; a change of either asks again.
    fn follow(&mut self, account: &str, key: &str, metric: Metric) {
        let source = social::parse_account(account)
            .filter(|s| !(s.needs_key() && !social::valid_key(key)))
            .filter(|s| !(metric == Metric::Views && !s.needs_key()));
        if source != self.source || key != self.key {
            self.source = source;
            self.key = key.to_owned();
            self.reading = None;
            self.asked = false;
        }
    }

    fn stop(&mut self) {
        *self = Self::new();
    }
}

/// Sources and state of every widget. Owned by the bar; all methods run on its
/// UI thread.
pub struct Extras {
    hwnd: HWND,
    bin: Option<BinWatch>,
    bin_stats: Option<BinStats>,
    mic: Option<MicWatch>,
    privacy: Option<PrivacyWatch>,
    devices: Option<Monitor>,
    timer_watch: Option<FileWatch>,
    timer: Option<TimerSnapshot>,
    storage: Option<(u64, u64)>,
    github_name: Option<String>,
    github: Option<Summary>,
    github_slot: GithubSlot,
    github_asked: bool,
    followers: Counter,
    views: Counter,
    gif: Option<GifPlayer>,
    gif_file: String,
    song_playing: bool,
}

impl Extras {
    #[must_use]
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            bin: None,
            bin_stats: None,
            mic: None,
            privacy: None,
            devices: None,
            timer_watch: None,
            timer: None,
            storage: None,
            github_name: None,
            github: None,
            github_slot: Arc::new(Mutex::new(None)),
            github_asked: false,
            followers: Counter::new(),
            views: Counter::new(),
            gif: None,
            gif_file: String::new(),
            song_playing: false,
        }
    }

    fn set_timer(&self, id: usize, ms: u32) {
        // SAFETY: A timer on the bar's own window.
        unsafe {
            let _ = SetTimer(Some(self.hwnd), id, ms, None);
        }
    }

    fn kill_timer(&self, id: usize) {
        // SAFETY: Kills a timer this module set on the bar's own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }

    /// Starts what the settings turn on and stops what they turn off. Cheap to
    /// call after every settings change.
    pub fn sync(&mut self, cfg: &Config, bar_on: bool) {
        let w = &cfg.bar.widgets;
        let want = |on: bool| bar_on && on;
        let hwnd = self.hwnd.0 as isize;

        if want(cfg.bar.show_timer) {
            if self.timer_watch.is_none() {
                self.timer_watch = FileWatch::start(hwnd, MSG_TIMER_FILE);
                self.timer = timer_share::read();
            }
        } else {
            self.timer_watch = None;
            self.timer = None;
        }
        self.sync_second_timer();

        if want(w.trash) {
            if self.bin.is_none() {
                self.bin = BinWatch::register(self.hwnd, MSG_BIN);
                self.bin_stats = bar_sources::recycle_bin_stats();
            }
        } else {
            self.bin = None;
            self.bin_stats = None;
            self.kill_timer(TIMER_BIN);
        }

        if want(w.microphone) {
            if self.mic.is_none() {
                self.mic = MicWatch::new(hwnd, MSG_MIC);
                self.privacy = PrivacyWatch::start(hwnd, MSG_PRIVACY);
            }
        } else {
            self.mic = None;
            self.privacy = None;
        }

        if want(w.devices_battery) {
            if self.devices.is_none() {
                self.devices = Monitor::new(hwnd, MSG_DEVICES, true, true, true).ok();
            }
        } else {
            self.devices = None;
        }

        if want(w.storage) {
            if self.storage.is_none() {
                self.storage = bar_sources::system_drive_space();
                self.set_timer(TIMER_STORAGE, STORAGE_EVERY_MS);
            }
        } else {
            self.storage = None;
            self.kill_timer(TIMER_STORAGE);
        }

        if want(w.github) {
            let name = github::resolve_name(&w.github_name);
            if name != self.github_name {
                self.github_name = name;
                self.github = None;
                self.github_asked = false;
            }
            if !self.github_asked {
                self.ask_github();
            }
        } else {
            self.github_name = None;
            self.github = None;
            self.github_asked = false;
            self.kill_timer(TIMER_GITHUB);
        }

        if want(w.followers) {
            self.followers
                .follow(&w.followers_account, &w.youtube_api_key, Metric::Followers);
            if !self.followers.asked {
                self.ask_social(Metric::Followers);
            }
        } else {
            self.followers.stop();
            self.kill_timer(TIMER_FOLLOWERS);
        }
        if want(w.views) {
            self.views
                .follow(&w.views_account, &w.youtube_api_key, Metric::Views);
            if !self.views.asked {
                self.ask_social(Metric::Views);
            }
        } else {
            self.views.stop();
            self.kill_timer(TIMER_VIEWS);
        }

        if want(w.gif) {
            let file = gif_path(&w.gif_file);
            if file != self.gif_file || self.gif.is_none() {
                self.gif_file = file;
                let reduced = pixel_core::island::theme::resolve_reduced_motion(
                    cfg.island.accessibility.reduce_motion,
                    pixel_shell::system::animations_enabled(),
                );
                self.load_gif(reduced);
            }
        } else {
            self.gif = None;
            self.gif_file.clear();
            self.kill_timer(TIMER_GIF);
        }
    }

    /// The 1-second tick exists only while something it shows is moving: a
    /// running timer or a playing song.
    fn sync_second_timer(&self) {
        let timer_runs = self.timer.is_some_and(|t| t.running && t.is_shown());
        if timer_runs || self.song_playing {
            self.set_timer(TIMER_SECOND, 1000);
        } else {
            self.kill_timer(TIMER_SECOND);
        }
    }

    /// The song widget is on and the player is playing.
    pub fn set_song_playing(&mut self, playing: bool) {
        if self.song_playing != playing {
            self.song_playing = playing;
            self.sync_second_timer();
        }
    }

    fn ask_github(&mut self) {
        let Some(name) = self.github_name.clone() else {
            return;
        };
        self.github_asked = true;
        let (slot, hwnd) = (Arc::clone(&self.github_slot), self.hwnd.0 as isize);
        let spawned = thread::Builder::new()
            .name("pixel-isla-github".into())
            .spawn(move || {
                let result = github::fetch(&name);
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(result);
                }
                // SAFETY: Posting to the bar's window; if it is gone the message is lost.
                unsafe {
                    let _ =
                        PostMessageW(Some(HWND(hwnd as *mut _)), MSG_GITHUB, WPARAM(0), LPARAM(0));
                }
            });
        if spawned.is_err() {
            self.set_timer(TIMER_GITHUB, GITHUB_RETRY_MS);
        }
    }

    fn counter(&mut self, metric: Metric) -> &mut Counter {
        match metric {
            Metric::Followers => &mut self.followers,
            Metric::Views => &mut self.views,
        }
    }

    /// Asks for a number in a short-lived thread; the answer comes as a message.
    fn ask_social(&mut self, metric: Metric) {
        let (timer, msg) = match metric {
            Metric::Followers => (TIMER_FOLLOWERS, MSG_FOLLOWERS),
            Metric::Views => (TIMER_VIEWS, MSG_VIEWS),
        };
        let hwnd = self.hwnd.0 as isize;
        let counter = self.counter(metric);
        let Some(source) = counter.source.clone() else {
            return;
        };
        counter.asked = true;
        let (slot, key) = (Arc::clone(&counter.slot), counter.key.clone());
        let spawned = thread::Builder::new()
            .name("pixel-isla-social".into())
            .spawn(move || {
                let result = social::fetch(&source, metric, &key);
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(result);
                }
                // SAFETY: Posting to the bar's window; if it is gone the message is lost.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
                }
            });
        if spawned.is_err() {
            self.set_timer(timer, GITHUB_RETRY_MS);
        }
    }

    fn social_answer(&mut self, metric: Metric) {
        let timer = match metric {
            Metric::Followers => TIMER_FOLLOWERS,
            Metric::Views => TIMER_VIEWS,
        };
        let result = {
            let counter = self.counter(metric);
            counter.slot.lock().ok().and_then(|mut g| g.take())
        };
        match result {
            Some(Some(reading)) => {
                self.counter(metric).reading = Some(reading);
                self.set_timer(timer, GITHUB_EVERY_MS);
            }
            Some(None) => self.set_timer(timer, GITHUB_RETRY_MS),
            None => {}
        }
    }

    fn load_gif(&mut self, start_paused: bool) {
        self.kill_timer(TIMER_GIF);
        self.gif = read_gif(&self.gif_file).map(|(frames, aspect)| GifPlayer {
            frames,
            index: 0,
            paused: start_paused,
            aspect,
        });
        self.arm_gif();
    }

    fn arm_gif(&self) {
        if let Some(g) = &self.gif
            && !g.paused
            && g.frames.len() > 1
        {
            self.set_timer(TIMER_GIF, g.frames[g.index].1);
        } else {
            self.kill_timer(TIMER_GIF);
        }
    }

    /// A message from one of the sources. `true` = redraw the widgets.
    pub fn on_message(&mut self, msg: u32) -> bool {
        match msg {
            MSG_BIN => {
                // Count once the burst is over.
                self.set_timer(TIMER_BIN, BIN_DEBOUNCE_MS);
                false
            }
            MSG_MIC => {
                if let Some(mic) = &mut self.mic {
                    let _ = mic.take_device_changed();
                }
                true
            }
            MSG_PRIVACY | MSG_DEVICES => true,
            MSG_TIMER_FILE => {
                self.timer = timer_share::read();
                self.sync_second_timer();
                true
            }
            MSG_GITHUB => {
                let result = self.github_slot.lock().ok().and_then(|mut g| g.take());
                match result {
                    Some(Some(summary)) => {
                        self.github = Some(summary);
                        self.set_timer(TIMER_GITHUB, GITHUB_EVERY_MS);
                    }
                    Some(None) => self.set_timer(TIMER_GITHUB, GITHUB_RETRY_MS),
                    None => {}
                }
                true
            }
            MSG_FOLLOWERS => {
                self.social_answer(Metric::Followers);
                true
            }
            MSG_VIEWS => {
                self.social_answer(Metric::Views);
                true
            }
            _ => false,
        }
    }

    /// A timer of this module. `true` = redraw the widgets.
    pub fn on_timer(&mut self, id: usize) -> bool {
        match id {
            TIMER_SECOND => true,
            TIMER_STORAGE => {
                self.storage = bar_sources::system_drive_space();
                true
            }
            TIMER_BIN => {
                self.kill_timer(TIMER_BIN);
                self.bin_stats = bar_sources::recycle_bin_stats();
                true
            }
            TIMER_GIF => {
                if let Some(g) = &mut self.gif {
                    g.index = (g.index + 1) % g.frames.len();
                }
                self.arm_gif();
                true
            }
            TIMER_FOLLOWERS => {
                self.kill_timer(TIMER_FOLLOWERS);
                self.ask_social(Metric::Followers);
                false
            }
            TIMER_VIEWS => {
                self.kill_timer(TIMER_VIEWS);
                self.ask_social(Metric::Views);
                false
            }
            TIMER_GITHUB => {
                self.kill_timer(TIMER_GITHUB);
                self.ask_github();
                false
            }
            _ => false,
        }
    }

    /// `true` for the timer ids this module owns.
    #[must_use]
    pub fn owns_timer(id: usize) -> bool {
        (TIMER_SECOND..=TIMER_VIEWS).contains(&id)
    }

    /// The face of every slot, in layout order.
    #[must_use]
    pub fn faces(&self, cfg: &Config, track: Option<&media::Track>) -> Vec<Option<ExtraFace>> {
        let mut faces: Vec<Option<ExtraFace>> = vec![None; MAX_EXTRAS];
        let w = &cfg.bar.widgets;
        if cfg.bar.show_timer
            && let Some(snap) = &self.timer
        {
            faces[ExtraKind::Timer.slot()] = timer_face(snap, timer_share::now_ms());
        }
        if w.song
            && let Some(track) = track
        {
            let progress = track.timeline.and_then(|t| {
                progress_pct(
                    t.position_at(Instant::now()).as_secs_f32(),
                    t.duration.as_secs_f32(),
                )
            });
            faces[ExtraKind::Song.slot()] = Some(ExtraFace::Song {
                title: track.title.clone(),
                artist: track.artist.clone(),
                playing: track.playing,
                progress_pct: progress,
                cover: media::artwork_arc(track).map(Art),
            });
        }
        if w.github {
            faces[ExtraKind::Github.slot()] = Some(ExtraFace::Github {
                summary: self.github.clone(),
            });
        }
        if w.followers && self.followers.source.is_some() {
            faces[ExtraKind::Followers.slot()] = Some(ExtraFace::Followers {
                reading: self.followers.reading,
            });
        }
        if w.views && self.views.source.is_some() {
            faces[ExtraKind::Views.slot()] = Some(ExtraFace::Views {
                reading: self.views.reading,
            });
        }
        if w.devices_battery {
            faces[ExtraKind::Devices.slot()] = Some(
                self.devices
                    .as_ref()
                    .map_or(ExtraFace::Devices { items: Vec::new() }, |m| {
                        devices_face(&m.snapshot())
                    }),
            );
        }
        if w.gif
            && let Some(g) = &self.gif
        {
            faces[ExtraKind::Gif.slot()] = Some(ExtraFace::Gif {
                frame: g.frames[g.index].0.clone(),
                aspect: g.aspect,
                paused: g.paused,
            });
        }
        if w.microphone {
            let in_use = self
                .privacy
                .as_ref()
                .is_some_and(|p| p.state().mic_app.is_some());
            let state = match self.mic.as_ref().and_then(MicWatch::muted) {
                None => MicState::Missing,
                Some(true) => MicState::Muted,
                Some(false) if in_use => MicState::InUse,
                Some(false) => MicState::Live,
            };
            faces[ExtraKind::Mic.slot()] = Some(ExtraFace::Mic { state });
        }
        if w.storage
            && let Some((free, total)) = self.storage
        {
            faces[ExtraKind::Storage.slot()] = Some(storage_face(free, total));
        }
        if w.trash
            && let Some(stats) = self.bin_stats
        {
            faces[ExtraKind::Trash.slot()] = Some(ExtraFace::Trash { items: stats.items });
        }
        faces
    }

    /// A left click on `slot`; `at` is inside the widget and `size` is its
    /// size, all in the bar's pixels at `scale`.
    pub fn click(
        &mut self,
        slot: usize,
        at: (f32, f32),
        size: (f32, f32),
        scale: f32,
    ) -> ExtraAction {
        match ExtraKind::from_slot(slot) {
            Some(ExtraKind::Song) => match song_zone(at.0, at.1, size.0, size.1, scale) {
                SongZone::Previous => ExtraAction::Media(MediaCommand::Previous),
                SongZone::PlayPause => ExtraAction::Media(MediaCommand::PlayPause),
                SongZone::Next => ExtraAction::Media(MediaCommand::Next),
                SongZone::Seek(f) => ExtraAction::Media(MediaCommand::Seek(f)),
                SongZone::Body => ExtraAction::None,
            },
            Some(ExtraKind::Mic) => {
                let _ = mic::toggle_all_mics();
                ExtraAction::None
            }
            Some(ExtraKind::Storage) => {
                bar_sources::open_shell_location("shell:MyComputerFolder");
                ExtraAction::None
            }
            Some(ExtraKind::Trash) => {
                bar_sources::open_shell_location("shell:RecycleBinFolder");
                ExtraAction::None
            }
            Some(ExtraKind::Gif) => {
                if let Some(g) = &mut self.gif {
                    g.paused = !g.paused;
                }
                self.arm_gif();
                ExtraAction::None
            }
            Some(ExtraKind::Github) => {
                if let Some(name) = &self.github_name {
                    let _ = super::webs::open_web_url(&format!("https://github.com/{name}"));
                }
                ExtraAction::None
            }
            _ => ExtraAction::None,
        }
    }

    /// Right click on the recycle bin empties it, with Windows' own confirmation.
    pub fn secondary_click(&mut self, slot: usize) {
        if ExtraKind::from_slot(slot) == Some(ExtraKind::Trash) {
            recycle_bin::empty(self.hwnd);
        }
    }
}

/// The GIF to play: the one named in settings, else `%APPDATA%\PixelIsla\bar.gif`.
fn gif_path(configured: &str) -> String {
    if !configured.is_empty() {
        return configured.to_owned();
    }
    std::env::var_os("APPDATA")
        .map(|a| {
            std::path::PathBuf::from(a)
                .join("PixelIsla")
                .join("bar.gif")
        })
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Reads and decodes the GIF, keeping every frame at bar size.
fn read_gif(path: &str) -> Option<(Vec<(Art, u32)>, f32)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > GIF_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let gif = pixel_shell::gif::decode(&bytes, GIF_MAX_FRAMES, GIF_MAX_PIXELS)?;
    let aspect = gif.width as f32 / gif.height as f32;
    let frames = gif
        .frames
        .iter()
        .map(|f| {
            let (bgra, w, h) = shrink_bgra(&f.bgra, gif.width, gif.height, GIF_KEEP_HEIGHT);
            let art = Art(Arc::new(IconImage {
                width: w,
                height: h,
                bgra,
            }));
            (art, f.delay_ms.max(GIF_MIN_FRAME_MS))
        })
        .collect();
    Some((frames, aspect))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn art() -> Art {
        Art(Arc::new(IconImage {
            width: 2,
            height: 2,
            bgra: vec![0; 16],
        }))
    }

    #[test]
    fn every_kind_has_its_own_slot_and_the_slots_fit_the_layout() {
        let slots: Vec<usize> = ExtraKind::ALL.iter().map(|k| k.slot()).collect();
        let mut sorted = slots.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ExtraKind::ALL.len());
        assert!(slots.iter().all(|s| *s < pixel_core::bar::MAX_EXTRAS));
    }

    #[test]
    fn widths_follow_the_faces_and_absent_ones_take_no_room() {
        let mut faces: Vec<Option<ExtraFace>> = vec![None; pixel_core::bar::MAX_EXTRAS];
        assert!(slot_widths(&faces).iter().all(|w| *w == 0.0));
        faces[ExtraKind::Mic.slot()] = Some(ExtraFace::Mic {
            state: MicState::Live,
        });
        faces[ExtraKind::Devices.slot()] = Some(ExtraFace::Devices {
            items: vec![
                DeviceChip {
                    glyph: DeviceGlyph::Mouse,
                    percent: Some(80),
                },
                DeviceChip {
                    glyph: DeviceGlyph::Headset,
                    percent: None,
                },
            ],
        });
        let widths = slot_widths(&faces);
        assert!(widths[ExtraKind::Mic.slot()] > 20.0);
        let two = widths[ExtraKind::Devices.slot()];
        faces[ExtraKind::Devices.slot()] = Some(ExtraFace::Devices {
            items: vec![DeviceChip {
                glyph: DeviceGlyph::Mouse,
                percent: Some(80),
            }],
        });
        assert!(two > slot_widths(&faces)[ExtraKind::Devices.slot()]);
        assert!(widths[ExtraKind::Timer.slot()] == 0.0);
    }

    #[test]
    fn a_gif_slot_is_as_wide_as_its_picture_within_limits() {
        let wide = ExtraFace::Gif {
            frame: art(),
            aspect: 4.0,
            paused: false,
        };
        let tall = ExtraFace::Gif {
            frame: art(),
            aspect: 0.2,
            paused: false,
        };
        let (w, t) = (face_width(&wide), face_width(&tall));
        assert!(w > t);
        assert!(t >= 24.0 && w <= 120.0);
    }

    #[test]
    fn a_click_on_the_song_picks_the_button_the_progress_or_the_body() {
        let (w, h) = (214.0, 47.0);
        let at = |x: f32, y: f32| song_zone(x, y, w, h, 1.0);
        assert_eq!(at(w - 64.0, 20.0), SongZone::Previous);
        assert_eq!(at(w - 40.0, 20.0), SongZone::PlayPause);
        assert_eq!(at(w - 16.0, 20.0), SongZone::Next);
        assert_eq!(
            at(20.0, 20.0),
            SongZone::PlayPause,
            "the cover plays and pauses"
        );
        assert_eq!(at(100.0, 20.0), SongZone::Body);
        // The strip along the bottom is the progress bar: 42..w-80 maps to 0..1.
        match at(42.0 + (w - 122.0) * 0.5, h - 4.0) {
            SongZone::Seek(f) => assert!((f - 0.5).abs() < 0.01, "{f}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            at(10.0, h - 4.0),
            SongZone::PlayPause,
            "left of the bar is the cover"
        );
    }

    #[test]
    fn song_zones_scale_with_the_bar() {
        let z = song_zone((214.0 - 40.0) * 1.5, 30.0, 214.0 * 1.5, 47.0 * 1.5, 1.5);
        assert_eq!(z, SongZone::PlayPause);
    }

    #[test]
    fn sizes_read_short_and_human() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(900), "900 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(52 * 1024 * 1024), "52 MB");
        assert_eq!(
            format_size(3 * 1024 * 1024 * 1024 + 300 * 1024 * 1024),
            "3.3 GB"
        );
        assert_eq!(format_size(412 * 1024 * 1024 * 1024), "412 GB");
        assert_eq!(format_size(2 * 1024u64.pow(4)), "2.0 TB");
    }

    #[test]
    fn a_picture_is_shrunk_to_the_bar_by_averaging_and_never_enlarged() {
        // 4x4: left half white, right half black, shrunk to 2 rows -> 2x2.
        let mut src = Vec::new();
        for _ in 0..4 {
            for x in 0..4 {
                let v = if x < 2 { 255 } else { 0 };
                src.extend([v, v, v, 255]);
            }
        }
        let (px, w, h) = shrink_bgra(&src, 4, 4, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&px[0..4], &[255, 255, 255, 255]);
        assert_eq!(&px[4..8], &[0, 0, 0, 255]);
        let (same, w2, h2) = shrink_bgra(&src, 4, 4, 10);
        assert_eq!((w2, h2, same.len()), (4, 4, src.len()));
    }

    #[test]
    fn averaging_transparent_pixels_halves_alpha_and_keeps_premultiplied_color() {
        // Two rows, each an opaque white pixel next to a fully transparent one:
        // premultiplied, half of the area is white, so every channel is half.
        let src = [
            255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0,
        ];
        let (px, w, h) = shrink_bgra(&src, 2, 2, 1);
        assert_eq!((w, h), (1, 1));
        assert_eq!(px, vec![128, 128, 128, 128]);
    }

    #[test]
    fn labels_exist_in_all_eight_languages() {
        assert_eq!(labels(Language::Es).mic_muted, "Micrófono silenciado");
        assert_eq!(labels(Language::En).mic_muted, "Microphone muted");
        assert_eq!(labels(Language::Fr).mic_muted, "Micro coupé");
        assert_eq!(labels(Language::Pt).mic_muted, "Microfone silenciado");
        assert_ne!(
            labels(Language::Zh).mic_muted,
            labels(Language::En).mic_muted
        );
        assert_ne!(
            labels(Language::Hi).mic_muted,
            labels(Language::En).mic_muted
        );
        assert_ne!(
            labels(Language::Ar).mic_muted,
            labels(Language::En).mic_muted
        );
        assert_ne!(
            labels(Language::Bn).mic_muted,
            labels(Language::En).mic_muted
        );
    }

    #[test]
    fn the_timer_face_shows_the_phase_and_the_clock_and_hides_when_idle() {
        use pixel_shell::timer_share::TimerSnapshot;
        let snap = |running, remaining, focus| TimerSnapshot {
            focus,
            running,
            remaining_secs: remaining,
            total_secs: 1500,
            saved_at_ms: 0,
        };
        assert!(timer_face(&snap(false, 1500, true), 0).is_none());
        match timer_face(&snap(true, 1495, true), 2_000) {
            Some(ExtraFace::Timer {
                label,
                running,
                focus,
                ..
            }) => {
                assert_eq!(label, "24:53");
                assert!(running && focus);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_storage_face_reports_free_space_and_used_share() {
        match storage_face(100 * 1024 * 1024 * 1024, 400 * 1024 * 1024 * 1024) {
            ExtraFace::Storage { free, used_pct } => {
                assert_eq!(free, "100 GB");
                assert_eq!(used_pct, 75);
            }
            other => panic!("{other:?}"),
        }
        match storage_face(0, 0) {
            ExtraFace::Storage { used_pct, .. } => assert_eq!(used_pct, 0),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_song_progress_is_a_whole_percent_and_missing_without_a_length() {
        assert_eq!(progress_pct(30.0, 120.0), Some(25));
        assert_eq!(progress_pct(500.0, 120.0), Some(100));
        assert_eq!(progress_pct(1.0, 0.0), None);
    }
}
