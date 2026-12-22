//! Widgets tab (2x2 configurable grid) + persistent Reminders panel + live Pomodoro pill.
//!
//! 0 ms CPU in idle: `TIMER_WIDGETS` (1 s) runs only while the Widgets tab is visible
//! or a Pomodoro is actively running; `TIMER_WIDGETS_NET` (30 s) runs only while the
//! Widgets tab is visible and a network widget (Ping/Currency/Sites/ICS) is chosen;
//! `TIMER_REMINDER` is armed once to the next upcoming reminder's exact due time.

#![cfg_attr(test, allow(dead_code))]

use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use pixel_config::{DeskTint, ReminderItem, TimeFormat, WidgetKind};
use pixel_core::island::widgets::sanitize_ics_url;
use pixel_core::island::{
    desktop,
    theme::notice_duration_ms,
    ticker::{self, Quote},
    widgets::{
        IcsEvent, PomodoroPhase, PomodoroState, countdown_days, day_of_year, days_in_month,
        days_in_year, eval_calc, format_rate, format_temp, is_safe_web_url, iso_week_number,
        moon_phase_index, next_event, next_timed_event, period_progress, sunrise_sunset_approx,
        week_days_mon_to_sun, world_clock_offset_minutes, world_clock_windows_tz,
    },
};
use pixel_shell::{battery, monitor, system};
#[cfg(not(test))]
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::SystemInformation::{GetLocalTime, GetSystemTime},
        UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
    },
};

use super::desktop_widgets::{self, DesktopLayer, Event, MenuChoice, MenuText};
use crate::{
    gfx::TextStyle,
    island::{
        face::painted,
        ids::{
            KEY_POMODORO, KEY_REMINDER, KEY_TODO_SAVE_FAILED, MSG_DESKTOP_MENU, MSG_DESKTOP_MOVED,
            MSG_DESKTOP_SHOWN, MSG_DESKTOP_WHEEL, MSG_TODO_SAVE_FAILED, MSG_WIDGETS_NET,
            TIMER_DESKTOP, TIMER_REMINDER, TIMER_RING, TIMER_WIDGETS, TIMER_WIDGETS_NET,
        },
        module::{
            Command, Cx, Effect, Icon, Module, Part, PillFace, PillTimer, Pointer, Seen, Shared,
            TabId, TabInfo, Toast, ToastSize,
        },
    },
};

/// Height with the tall widgets, and with only the ones that fit in less.
pub const CONTENT_HEIGHT: f32 = 228.0;
pub const COMPACT_HEIGHT: f32 = 163.0;
/// The tile the compact widgets are drawn for; a bigger one enlarges them.
const COMPACT_TILE: (f32, f32) = (180.0, 72.0);
/// Under the last row of tiles.
const BOTTOM: f32 = 11.0;
const GLYPH: char = '\u{F0E2}';
const MARGIN: f32 = 16.0;
const GAP: f32 = 8.0;
const TILE_RADIUS: f32 = 18.0;
const BELL_RADIUS: f32 = 20.0;
const NET_POLL_MS: u32 = 30_000;
const ICS_CACHE_SECS: u64 = 1_200;
const ICS_RETRY_SECS: u64 = 120;
const CURRENCY_CACHE_SECS: u64 = 1_800;
const QUOTES_CACHE_SECS: u64 = 120;

#[derive(Default)]
struct CalendarCache {
    url: String,
    generation: u64,
    events: Vec<IcsEvent>,
    last_attempt: Option<Instant>,
    last_failed: bool,
    in_flight: bool,
}

impl CalendarCache {
    fn sync_url(&mut self, raw_url: &str) -> Option<String> {
        let Some(safe_url) = sanitize_ics_url(raw_url) else {
            if !self.url.is_empty() || !self.events.is_empty() || self.in_flight {
                self.url.clear();
                self.events.clear();
                self.last_attempt = None;
                self.last_failed = false;
                self.in_flight = false;
                self.generation = self.generation.wrapping_add(1);
            }
            return None;
        };
        if safe_url != self.url {
            self.url.clone_from(&safe_url);
            self.events.clear();
            self.last_attempt = None;
            self.last_failed = false;
            self.in_flight = false;
            self.generation = self.generation.wrapping_add(1);
        }
        Some(safe_url)
    }

    fn begin_fetch(&mut self, raw_url: &str, now: Instant) -> Option<(String, u64)> {
        let safe_url = self.sync_url(raw_url)?;
        if self.in_flight {
            return None;
        }
        let cooldown = if self.last_failed {
            ICS_RETRY_SECS
        } else {
            ICS_CACHE_SECS
        };
        if self
            .last_attempt
            .is_some_and(|at| now.saturating_duration_since(at).as_secs() < cooldown)
        {
            return None;
        }
        self.in_flight = true;
        self.last_attempt = Some(now);
        Some((safe_url, self.generation))
    }

    fn finish_fetch(
        &mut self,
        generation: u64,
        result: Option<Vec<IcsEvent>>,
        now: Instant,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.in_flight = false;
        self.last_attempt = Some(now);
        if let Some(events) = result {
            self.events = events;
            self.last_failed = false;
            true
        } else {
            self.last_failed = true;
            false
        }
    }
}

static SHARED_CALENDAR: OnceLock<Mutex<CalendarCache>> = OnceLock::new();

fn calendar_cache() -> &'static Mutex<CalendarCache> {
    SHARED_CALENDAR.get_or_init(|| Mutex::new(CalendarCache::default()))
}

/// Keeps the shared calendar cache aligned with `url`: clears cached events
/// immediately when the URL is removed or changed.
pub fn sync_calendar_url(url: &str) {
    if let Ok(mut cache) = calendar_cache().lock() {
        let _ = cache.sync_url(url);
    }
}

/// Refreshes the shared calendar from the user's `.ics` feed (at most once per
/// 20 min on success, or retrying after 2 min on failure) and posts `message`
/// to `hwnd` when fresh events arrive.
#[cfg(not(test))]
pub fn refresh_calendar(url: &str, hwnd: isize, message: u32) {
    let fetch = {
        let Ok(mut cache) = calendar_cache().lock() else {
            return;
        };
        cache.begin_fetch(url, Instant::now())
    };
    let Some((safe_url, generation)) = fetch else {
        return;
    };
    let started = std::thread::Builder::new()
        .name("pixel-ics-meeting".into())
        .spawn(move || {
            let result = fetch_ics_events(&safe_url);
            let updated = if let Ok(mut cache) = calendar_cache().lock() {
                cache.finish_fetch(generation, result, Instant::now())
            } else {
                false
            };
            if updated && hwnd != 0 {
                // SAFETY: Posts a value-only message to the island window.
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), message, WPARAM(0), LPARAM(0));
                }
            }
        });
    if started.is_err()
        && let Ok(mut cache) = calendar_cache().lock()
    {
        cache.finish_fetch(generation, None, Instant::now());
    }
}

#[cfg(test)]
pub fn refresh_calendar(url: &str, _hwnd: isize, _message: u32) {
    sync_calendar_url(url);
}

/// Returns the next upcoming calendar event parsed from the user's `.ics` feed, if any.
/// Used by the Hoy widget and the idle pill.
pub fn next_calendar_event() -> Option<IcsEvent> {
    let now = unix_now();
    let guard = calendar_cache().lock().ok()?;
    next_event(&guard.events, now).cloned()
}

/// Returns the next upcoming timed (non-all-day) calendar event for the Calls countdown.
pub fn next_timed_calendar_event() -> Option<IcsEvent> {
    let now = unix_now();
    let guard = calendar_cache().lock().ok()?;
    next_timed_event(&guard.events, now).cloned()
}

fn ink() -> Color {
    crate::gfx::ui_text()
}

fn white(a: u8) -> Color {
    crate::gfx::ui_text_alpha(a)
}

fn tile_bg() -> Color {
    crate::gfx::ui_tile_bg()
}

const PURPLE: Color = Color {
    A: 255,
    R: 167,
    G: 139,
    B: 250,
};

const ORANGE: Color = Color {
    A: 255,
    R: 251,
    G: 146,
    B: 60,
};

const GREEN: Color = Color {
    A: 255,
    R: 74,
    G: 222,
    B: 128,
};

const RED: Color = Color {
    A: 255,
    R: 255,
    G: 69,
    B: 58,
};
const AMBER: Color = Color {
    A: 255,
    R: 251,
    G: 191,
    B: 36,
};

#[derive(Clone, Debug, Default)]
pub struct StatsHistory {
    pub cpu: Vec<u8>,
    pub gpu: Vec<u8>,
    pub has_gpu: bool,
    pub gpu_celsius: Option<i16>,
    pub ram: Vec<u8>,
    pub down_bps: u64,
    pub up_bps: u64,
}

/// The temperature of the graphics card, in whole degrees.
fn gpu_celsius() -> Option<i16> {
    pixel_shell::gpu::temperature().map(|celsius| celsius.round() as i16)
}

impl StatsHistory {
    pub fn push(&mut self, cpu: u8, gpu: Option<u8>, ram: u8) {
        const CAP: usize = 20;
        for (series, val) in [(&mut self.cpu, cpu), (&mut self.ram, ram)] {
            if series.len() >= CAP {
                series.remove(0);
            }
            series.push(val);
        }
        if let Some(g) = gpu {
            self.has_gpu = true;
            if self.gpu.len() >= CAP {
                self.gpu.remove(0);
            }
            self.gpu.push(g);
        }
        self.gpu_celsius = gpu_celsius();
    }
}

/// Releases an in-flight site-check flag on drop, including on thread panic.
struct AtomicFlagGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn should_retry_head_with_get(status_code: u16) -> bool {
    matches!(status_code, 405 | 501)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SiteCheck {
    label: String,
    ok: bool,
    status: String,
}

#[derive(Clone, Debug, Default)]
struct NetResults {
    ping_ms: Option<Result<u32, ()>>,
    currency_text: Option<String>,
    site_results: Vec<SiteCheck>,
    last_currency_at: Option<Instant>,
    quotes: Vec<Quote>,
    last_quotes_at: Option<Instant>,
}

enum NetUpdate {
    Ping(Option<u32>),
    Currency(Option<String>),
    Sites(Vec<SiteCheck>),
    Quotes(Vec<Quote>),
}

/// A tile held down on the card: if it is dragged out of the island it is
/// pinned to the desktop and the new window follows the pointer.
struct TileDrag {
    kind: WidgetKind,
    pinned: bool,
}

pub struct Widgets {
    desk: DesktopLayer,
    secondary: bool,
    tile_drag: Option<TileDrag>,
    hovered_tile: Option<usize>,
    /// Price alerts that already warned (they warn again after the price leaves the level).
    alerts_fired: std::collections::HashSet<String>,
    /// When the sound of a due reminder began (while it waits for an answer).
    ringing_since: Option<Instant>,
    hwnd: HWND,
    pomodoro: PomodoroState,
    pomodoro_end: Option<Instant>,
    reminders_open: bool,
    reminders: Vec<ReminderItem>,
    stats: StatsHistory,
    sampler: monitor::Sampler,
    seen: Seen,
    last_size: (f32, f32),
    last_scale: f32,
    calc_expr: String,
    calc_result: String,
    local_todos_done: Vec<bool>,
    todo_toggle_seq: u64,
    todo_last_seq: std::collections::HashMap<(usize, String), u64>,
    net: NetResults,
    checking_sites: std::sync::Arc<std::sync::atomic::AtomicBool>,
    net_tx: Sender<NetUpdate>,
    net_rx: Receiver<NetUpdate>,
    session_start: Instant,
}

impl Widgets {
    pub fn new() -> Self {
        let (net_tx, net_rx) = mpsc::channel();
        Self {
            desk: DesktopLayer::new(),
            secondary: false,
            tile_drag: None,
            hovered_tile: None,
            ringing_since: None,
            alerts_fired: std::collections::HashSet::new(),
            hwnd: HWND::default(),
            pomodoro: PomodoroState::new(25, 5),
            pomodoro_end: None,
            reminders_open: false,
            reminders: Vec::new(),
            stats: StatsHistory::default(),
            sampler: monitor::Sampler::default(),
            seen: Seen::default(),
            last_size: (400.0, CONTENT_HEIGHT),
            last_scale: 1.0,
            calc_expr: String::new(),
            calc_result: "0".into(),
            local_todos_done: Vec::new(),
            todo_toggle_seq: 0,
            todo_last_seq: std::collections::HashMap::new(),
            net: NetResults::default(),
            checking_sites: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            net_tx,
            net_rx,
            session_start: Instant::now(),
        }
    }

    #[cfg(test)]
    pub fn set_preview_data(&mut self, running: bool, remaining_secs: u32, cpu: &[u8], ram: &[u8]) {
        self.pomodoro.running = running;
        self.pomodoro.remaining_secs = remaining_secs;
        self.stats.cpu = cpu.to_vec();
        self.stats.gpu.clear();
        self.stats.has_gpu = false;
        self.stats.gpu_celsius = None;
        self.stats.ram = ram.to_vec();
        self.stats.down_bps = 148_000;
        self.stats.up_bps = 24_500;
    }

    /// Draws `kind` as a widget on the desktop would show it (previews).
    #[cfg(test)]
    pub fn paint_for_preview(
        &self,
        c: &crate::gfx::Canvas<'_>,
        kind: WidgetKind,
        size: (f32, f32),
        scale: f32,
        cfg: &pixel_config::IslandWidgets,
    ) -> Result<()> {
        paint_widget(
            c,
            kind,
            (0.0, 0.0, size.0, size.1),
            scale,
            cfg,
            &self.pomodoro,
            &self.stats,
            &self.net,
            &self.calc_result,
            &self.local_todos_done,
            4_000,
        )
    }

    #[cfg(test)]
    pub fn set_reminders_open(&mut self, open: bool) {
        self.reminders_open = open;
    }

    fn sync_timer(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        let need_tick = self.seen.card || self.pomodoro.running;
        // SAFETY: Island window on UI thread.
        unsafe {
            if need_tick {
                SetTimer(Some(self.hwnd), TIMER_WIDGETS, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_WIDGETS);
            }
        }
    }

    fn sync_net_timer(&self, cfg: &pixel_config::IslandWidgets) {
        if self.hwnd.is_invalid() {
            return;
        }
        let tile_net = self.seen.card && cfg.chosen.iter().take(4).any(|&k| is_net_widget(k));
        let has_net_widget = tile_net || self.desk.kinds().any(is_net_widget);
        // SAFETY: Island window on UI thread.
        unsafe {
            if has_net_widget {
                SetTimer(Some(self.hwnd), TIMER_WIDGETS_NET, NET_POLL_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_WIDGETS_NET);
            }
        }
    }

    fn arm_next_reminder_timer(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        let now = unix_now();
        let next_due = self
            .reminders
            .iter()
            .filter(|r| !r.done)
            .map(|r| r.at_unix)
            .min();
        // SAFETY: Island window on UI thread.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_REMINDER);
            if let Some(due) = next_due {
                let wait_secs = due.saturating_sub(now);
                // Cap at 1 hour and re-arm if longer (Win32 USER_TIMER_MAXIMUM).
                let delay_ms = (wait_secs.min(3600) * 1000).max(500) as u32;
                SetTimer(Some(self.hwnd), TIMER_REMINDER, delay_ms, None);
            }
        }
    }

    fn persist_reminders(&self) {
        #[cfg(not(test))]
        save_reminders_to_disk(&self.reminders);
    }

    fn sync_pomodoro_config(&mut self, cfg: &pixel_config::IslandWidgets) {
        if !self.pomodoro.is_active()
            && (self.pomodoro.focus_minutes != cfg.focus_minutes
                || self.pomodoro.break_minutes != cfg.break_minutes)
        {
            self.pomodoro = PomodoroState::new(cfg.focus_minutes, cfg.break_minutes);
        }
    }

    /// Tells the bar the state of the timer (start, pause, resume, reset, phase end).
    fn publish_timer(&self) {
        #[cfg(not(test))]
        {
            let (focus, running, remaining, total) = self.pomodoro.share();
            pixel_shell::timer_share::publish_now(focus, running, remaining, total);
        }
    }

    fn start_or_toggle_pomodoro(&mut self) {
        self.pomodoro.toggle();
        if self.pomodoro.running {
            self.pomodoro_end =
                Some(Instant::now() + Duration::from_secs(u64::from(self.pomodoro.remaining_secs)));
        } else {
            self.pomodoro_end = None;
        }
        self.publish_timer();
    }

    fn refresh_net_widgets(&mut self, cfg: &pixel_config::IslandWidgets) {
        #[cfg(test)]
        {
            let _ = cfg;
        }
        #[cfg(not(test))]
        {
            let hwnd_raw = self.hwnd.0 as isize;
            let mut chosen: Vec<WidgetKind> = if self.seen.card {
                cfg.chosen.iter().take(4).copied().collect()
            } else {
                Vec::new()
            };
            chosen.extend(self.desk.kinds());
            if chosen.contains(&WidgetKind::Ping) && !cfg.ping_host.trim().is_empty() {
                let host = cfg.ping_host.trim().to_owned();
                let tx = self.net_tx.clone();
                let _ = std::thread::Builder::new()
                    .name("pixel-ping".into())
                    .spawn(move || {
                        let ms = system::icmp_ping_ms(&host, 2000);
                        let _ = tx.send(NetUpdate::Ping(ms));
                        post_net_update(hwnd_raw);
                    });
            }
            if chosen.contains(&WidgetKind::Sites) && !cfg.sites_watch.trim().is_empty() {
                let sites = parse_watch_sites(&cfg.sites_watch);
                // Several sites down take longer than the time between rounds.
                if !sites.is_empty()
                    && !self
                        .checking_sites
                        .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    let guard = AtomicFlagGuard(std::sync::Arc::clone(&self.checking_sites));
                    let tx = self.net_tx.clone();
                    let _ = std::thread::Builder::new()
                        .name("pixel-site-check".into())
                        .spawn(move || {
                            let _guard = guard;
                            let results = check_all_sites(&sites);
                            let _ = tx.send(NetUpdate::Sites(results));
                            post_net_update(hwnd_raw);
                        });
                }
            }
            let due_currency = self
                .net
                .last_currency_at
                .is_none_or(|t| t.elapsed().as_secs() >= CURRENCY_CACHE_SECS);
            if chosen.contains(&WidgetKind::Currency)
                && !cfg.currency_watch.trim().is_empty()
                && due_currency
            {
                self.net.last_currency_at = Some(Instant::now());
                let pair = cfg.currency_watch.trim().to_owned();
                let tx = self.net_tx.clone();
                let _ = std::thread::Builder::new()
                    .name("pixel-currency".into())
                    .spawn(move || {
                        let res = fetch_currency_rate(&pair);
                        let _ = tx.send(NetUpdate::Currency(res));
                        post_net_update(hwnd_raw);
                    });
            }
            let due_quotes = self
                .net
                .last_quotes_at
                .is_none_or(|t| t.elapsed().as_secs() >= QUOTES_CACHE_SECS);
            let entries = ticker::entries(&cfg.tickers);
            if chosen.contains(&WidgetKind::Ticker) && !entries.is_empty() && due_quotes {
                self.net.last_quotes_at = Some(Instant::now());
                let tx = self.net_tx.clone();
                let _ = std::thread::Builder::new()
                    .name("pixel-quotes".into())
                    .spawn(move || {
                        let quotes = fetch_quotes(&entries);
                        let _ = tx.send(NetUpdate::Quotes(quotes));
                        post_net_update(hwnd_raw);
                    });
            }
            if chosen.contains(&WidgetKind::Date) {
                refresh_calendar(&cfg.calendar_ics_url, hwnd_raw, MSG_WIDGETS_NET);
            }
        }
    }

    // ----------------------------------------------- widgets on the desktop

    /// Makes the windows match the settings (the first island only owns them).
    fn sync_desktop(&mut self, cx: &mut Cx) -> Result<()> {
        if self.secondary || self.hwnd.is_invalid() {
            return Ok(());
        }
        self.desk
            .sync(&cx.shared.gfx, self.hwnd, &cx.shared.config.widgets)?;
        self.redraw_desktop(cx)?;
        self.arm_desktop();
        self.sync_net_timer(&cx.shared.config.widgets);
        if !self.desk.is_empty() {
            self.refresh_net_widgets(&cx.shared.config.widgets);
        }
        Ok(())
    }

    fn redraw_desktop(&mut self, cx: &mut Cx) -> Result<()> {
        if self.desk.is_empty() {
            return Ok(());
        }
        let cfg = &cx.shared.config.widgets;
        let (pomodoro, stats, net) = (&self.pomodoro, &self.stats, &self.net);
        let (calc, todos) = (&self.calc_result, &self.local_todos_done);
        let secs = self.session_start.elapsed().as_secs();
        self.desk
            .redraw(&cx.shared.gfx, &mut |c, kind, (w, h), scale| {
                paint_widget(
                    c,
                    kind,
                    (0.0, 0.0, w, h),
                    scale,
                    cfg,
                    pomodoro,
                    stats,
                    net,
                    calc,
                    todos,
                    secs,
                )
            })
    }

    /// The desktop's own clock: once a second while something there moves (the
    /// system numbers or a running timer), twice a minute otherwise, and nothing
    /// at all with no widget pinned.
    fn arm_desktop(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        let every = desktop_tick_ms(
            self.desk.has(WidgetKind::Stats),
            self.desk.has(WidgetKind::Timer) && self.pomodoro.running,
        );
        // SAFETY: Island window on UI thread.
        unsafe {
            match every {
                Some(ms) if !self.desk.is_empty() => {
                    SetTimer(Some(self.hwnd), TIMER_DESKTOP, ms, None);
                }
                _ => {
                    let _ = KillTimer(Some(self.hwnd), TIMER_DESKTOP);
                }
            }
        }
    }

    /// Saves what is pinned (the layer's list, with the lock) in the settings.
    fn save_desktop(&self) {
        #[cfg(not(test))]
        save_desktop_to_disk(self.desk.specs(), None);
    }

    /// Pins `kind`; `at` is a pixel position (the pointer) or `None` for the next
    /// free spot. The window appears at once; the file follows.
    fn pin(&mut self, kind: WidgetKind, at: Option<(i32, i32)>, cx: &mut Cx) -> Result<()> {
        let area = desktop_widgets::screen_area();
        let mut list = if self.secondary {
            cx.shared.config.widgets.desktop.clone()
        } else {
            self.desk.specs()
        };
        let size = desktop::size_at(kind, 100);
        let (x, y) = match at {
            Some((px, py)) => {
                let primary = desktop_widgets::primary_scale();
                desktop::place(
                    px as f32 / primary - size.0 * 0.5,
                    py as f32 / primary - size.1 * 0.5,
                    size,
                    area,
                    false,
                )
            }
            None => desktop::next_slot(list.len(), area, size),
        };
        if !desktop::pin(&mut list, kind, x, y) {
            return Ok(());
        }
        if self.secondary {
            #[cfg(not(test))]
            save_desktop_to_disk(list, None);
            return Ok(());
        }
        let mut cfg = cx.shared.config.widgets.clone();
        cfg.desktop = list;
        self.desk.sync(&cx.shared.gfx, self.hwnd, &cfg)?;
        self.redraw_desktop(cx)?;
        self.arm_desktop();
        self.refresh_net_widgets(&cfg);
        self.sync_net_timer(&cfg);
        self.save_desktop();
        Ok(())
    }

    fn desktop_event(&mut self, event: Event, cx: &mut Cx) -> Result<()> {
        match event {
            Event::DesktopShown(shown) => self.desk.set_on_top(shown),
            Event::Moved { kind, .. } => {
                let snap = cx.shared.config.widgets.snap_desktop;
                if self
                    .desk
                    .moved(kind, snap, desktop_widgets::screen_area())
                    .is_some()
                {
                    self.save_desktop();
                    self.redraw_desktop(cx)?;
                }
            }
            Event::Wheel { kind, notches } => {
                if self.desk.edit(kind, |w| {
                    w.size_percent = desktop::step_percent(w.size_percent, notches);
                }) {
                    self.save_desktop();
                    self.redraw_desktop(cx)?;
                }
            }
            Event::Menu { kind } => {
                let t = crate::strings_h::text();
                let text = MenuText {
                    size: t.desk_size,
                    sizes: [
                        (t.desk_small, 80),
                        (t.desk_normal, 100),
                        (t.desk_large, 150),
                        (t.desk_huge, 200),
                    ],
                    color: t.desk_color,
                    tints: [
                        (t.tint_glass, DeskTint::Glass),
                        (t.tint_dark, DeskTint::Dark),
                        (t.tint_blue, DeskTint::Blue),
                        (t.tint_violet, DeskTint::Violet),
                        (t.tint_green, DeskTint::Green),
                        (t.tint_orange, DeskTint::Orange),
                        (t.tint_red, DeskTint::Red),
                        (t.tint_clear, DeskTint::Clear),
                    ],
                    lock: t.desk_lock,
                    remove: t.desk_remove,
                };
                let locked = cx.shared.config.widgets.lock_desktop;
                match self.desk.menu(kind, &text, locked) {
                    Some(MenuChoice::Size(percent)) => {
                        self.desk.edit(kind, |w| w.size_percent = percent);
                    }
                    Some(MenuChoice::Tint(tint)) => {
                        self.desk.edit(kind, |w| w.tint = tint);
                    }
                    Some(MenuChoice::ToggleLock) => {
                        #[cfg(not(test))]
                        save_desktop_to_disk(self.desk.specs(), Some(!locked));
                        return Ok(());
                    }
                    Some(MenuChoice::Remove) => {
                        let mut cfg = cx.shared.config.widgets.clone();
                        cfg.desktop = self.desk.specs();
                        cfg.desktop.retain(|w| w.kind != kind);
                        self.desk.sync(&cx.shared.gfx, self.hwnd, &cfg)?;
                    }
                    None => return Ok(()),
                }
                self.save_desktop();
                self.arm_desktop();
                self.redraw_desktop(cx)?;
            }
        }
        Ok(())
    }

    /// The pointer moved while a tile of the card is held down.
    fn drag_tile(&mut self, x: f32, y: f32, cx: &mut Cx) -> Result<bool> {
        let Some(drag) = &self.tile_drag else {
            return Ok(false);
        };
        let (kind, pinned) = (drag.kind, drag.pinned);
        let cursor = cursor_position();
        if !pinned {
            let margin = 24.0 * self.last_scale;
            if !desktop::dragged_out(x, y, self.last_size, margin) {
                return Ok(true);
            }
            self.pin(kind, Some(cursor), cx)?;
            if let Some(drag) = &mut self.tile_drag {
                drag.pinned = true;
            }
        } else if !self.secondary {
            let (w, h) = desktop::size_at(
                kind,
                self.desk.spec_of(kind).map_or(100, |s| s.size_percent),
            );
            self.desk.follow(kind, cursor, (w * 0.5, h * 0.5));
        }
        Ok(true)
    }

    /// A toast for each price that just passed the level of its alert.
    fn check_alerts(&mut self, quotes: &[Quote], cx: &mut Cx) {
        let entries = ticker::entries(&cx.shared.config.widgets.tickers);
        for entry in &entries {
            let Some(quote) = quotes.iter().find(|q| q.symbol == entry.symbol) else {
                continue;
            };
            if !ticker::alert_hit(entry, quote.price) {
                self.alerts_fired.remove(&entry.symbol);
            } else if self.alerts_fired.insert(entry.symbol.clone()) {
                let longer = cx.shared.config.accessibility.longer_notices;
                cx.effects.push(Effect::Toast(Toast {
                    key: alert_key(&entry.symbol),
                    priority: 70,
                    duration_ms: notice_duration_ms(7_000, longer),
                    size: ToastSize::Notice,
                    icon: Icon::Glyph('\u{E9D2}'),
                    title: entry.symbol.clone(),
                    body: ticker::format_price(quote.price),
                    meter: None,
                    indicator: None,
                    open_tab: Some(TabId::Widgets),
                    log: true,
                }));
            }
        }
    }

    /// A reminder fell due: a beep if the settings ask for one, and more of them
    /// until the user answers when they ask for that.
    fn start_ringing(&mut self, sound: pixel_config::ReminderSound) {
        if !pixel_core::island::widgets::rings_when_due(sound) || self.hwnd.is_invalid() {
            return;
        }
        ring();
        if sound == pixel_config::ReminderSound::UntilReply {
            self.ringing_since = Some(Instant::now());
            // SAFETY: Island window on UI thread.
            unsafe {
                SetTimer(
                    Some(self.hwnd),
                    TIMER_RING,
                    pixel_core::island::widgets::RING_EVERY_SECS * 1000,
                    None,
                );
            }
        }
    }

    fn stop_ringing(&mut self) {
        self.ringing_since = None;
        if !self.hwnd.is_invalid() {
            // SAFETY: Island window on UI thread.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_RING);
            }
        }
    }

    fn calc_press(&mut self, key: &str) {
        match key {
            "C" => {
                self.calc_expr.clear();
                self.calc_result = "0".into();
            }
            "=" => {
                if let Some(ans) = eval_calc(&self.calc_expr) {
                    self.calc_result = ans.clone();
                    self.calc_expr = ans;
                } else {
                    self.calc_result = crate::strings::text().widgets.error.to_owned();
                }
            }
            k => {
                if self.calc_expr.len() < 24 {
                    let mapped = match k {
                        "÷" => "/",
                        "×" => "*",
                        "−" => "-",
                        other => other,
                    };
                    self.calc_expr.push_str(mapped);
                    if let Some(ans) = eval_calc(&self.calc_expr) {
                        self.calc_result = ans;
                    } else {
                        self.calc_result = self.calc_expr.clone();
                    }
                }
            }
        }
    }

    /// The height of the tab: the tall widgets need more.
    fn content_height(chosen: &[WidgetKind]) -> f32 {
        if chosen.iter().take(4).all(|&kind| is_compact(kind)) {
            COMPACT_HEIGHT
        } else {
            CONTENT_HEIGHT
        }
    }

    fn tile_rect(index: usize, width: f32, height: f32, scale: f32) -> (f32, f32, f32, f32) {
        let m = MARGIN * scale;
        let g = GAP * scale;
        let tw = ((width - 2.0 * m - g) * 0.5).max(1.0);
        let th = ((height - BOTTOM * scale - g) * 0.5).max(1.0);
        let col = (index % 2) as f32;
        let row = (index / 2) as f32;
        (m + col * (tw + g), row * (th + g), tw, th)
    }

    /// Centre of the button that pins the widget of `tile` to the desktop.
    fn pin_center((x, y, w, _): (f32, f32, f32, f32), scale: f32) -> (f32, f32) {
        (x + w - 14.0 * scale, y + 14.0 * scale)
    }

    /// Follows the pointer from tile to tile.
    fn hover(&mut self, at: Option<(f32, f32)>, cx: &mut Cx) {
        let (width, height) = self.last_size;
        let count = cx.shared.config.widgets.chosen.len().min(4);
        let hovered = at.filter(|_| !self.reminders_open).and_then(|(px, py)| {
            (0..count).find(|&i| {
                let (x, y, w, h) = Self::tile_rect(i, width, height, self.last_scale);
                (x..=x + w).contains(&px) && (y..=y + h).contains(&py)
            })
        });
        if hovered != self.hovered_tile {
            self.hovered_tile = hovered;
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
        }
    }

    fn bell_center(width: f32, height: f32, scale: f32) -> (f32, f32) {
        let m = MARGIN * scale;
        let g = GAP * scale;
        let tw = ((width - 2.0 * m - g) * 0.5).max(1.0);
        let th = ((height - BOTTOM * scale - g) * 0.5).max(1.0);
        (m + tw + g * 0.5, th + g * 0.5)
    }
}

impl Default for Widgets {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Widgets {
    fn drop(&mut self) {
        #[cfg(not(test))]
        if self.pomodoro.is_active() {
            pixel_shell::timer_share::publish(None);
        }
        if !self.hwnd.is_invalid() {
            // SAFETY: Island window on UI thread.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_WIDGETS);
                let _ = KillTimer(Some(self.hwnd), TIMER_WIDGETS_NET);
                let _ = KillTimer(Some(self.hwnd), TIMER_REMINDER);
                let _ = KillTimer(Some(self.hwnd), TIMER_DESKTOP);
                let _ = KillTimer(Some(self.hwnd), TIMER_RING);
            }
        }
    }
}

impl Module for Widgets {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        self.pomodoro = PomodoroState::new(
            cx.shared.config.widgets.focus_minutes,
            cx.shared.config.widgets.break_minutes,
        );
        self.calc_expr = cx.shared.config.widgets.calc_line.clone();
        self.calc_result = if cx.shared.config.widgets.calc_answer.is_empty() {
            "0".into()
        } else {
            cx.shared.config.widgets.calc_answer.clone()
        };
        self.local_todos_done = cx
            .shared
            .config
            .widgets
            .todos
            .iter()
            .map(|t| t.done)
            .collect();
        #[cfg(not(test))]
        {
            self.reminders = load_reminders_from_disk();
        }
        // Merge any reminders configured in settings.json.
        for item in &cx.shared.config.widgets.reminders {
            if !self
                .reminders
                .iter()
                .any(|r| r.title == item.title && r.at_unix == item.at_unix)
            {
                self.reminders.push(item.clone());
            }
        }
        self.arm_next_reminder_timer();
        self.sync_desktop(cx)?;
        Ok(())
    }

    fn set_secondary(&mut self, secondary: bool) {
        self.secondary = secondary;
    }

    fn config_changed(&mut self, cx: &mut Cx) -> Result<()> {
        self.local_todos_done = cx
            .shared
            .config
            .widgets
            .todos
            .iter()
            .map(|t| t.done)
            .collect();
        if self.seen.card {
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
        }
        self.sync_desktop(cx)
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if matches!(
            msg,
            MSG_DESKTOP_MOVED | MSG_DESKTOP_WHEEL | MSG_DESKTOP_MENU | MSG_DESKTOP_SHOWN
        ) {
            if !self.secondary
                && let Some(event) = self.desk.event(msg, w, _l)
            {
                self.desktop_event(event, cx)?;
            }
            return Ok(());
        }
        if msg == MSG_TODO_SAVE_FAILED {
            let failures = crate::island::persist::take_todo_save_failures(self.hwnd.0 as isize);
            for failure in failures {
                self.apply_todo_save_failure(failure, cx);
            }
            return Ok(());
        }
        if msg == MSG_WIDGETS_NET {
            let mut changed = false;
            while let Ok(upd) = self.net_rx.try_recv() {
                match upd {
                    NetUpdate::Ping(ms) => self.net.ping_ms = Some(ms.ok_or(())),
                    NetUpdate::Currency(txt) => self.net.currency_text = txt,
                    NetUpdate::Sites(results) => self.net.site_results = results,
                    NetUpdate::Quotes(quotes) => {
                        self.check_alerts(&quotes, cx);
                        self.net.quotes = quotes;
                    }
                }
                changed = true;
            }
            if changed && self.seen.card {
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
            }
            if changed {
                self.redraw_desktop(cx)?;
            }
            return Ok(());
        }
        if msg != WM_TIMER {
            return Ok(());
        }
        if w.0 == TIMER_REMINDER {
            let now = unix_now();
            let longer = cx.shared.config.accessibility.longer_notices;
            let mut fired = false;
            let mut rang = false;
            for rem in &mut self.reminders {
                if !rem.done && rem.at_unix <= now + 1 {
                    rem.done = true;
                    fired = true;
                    rang = true;
                    cx.effects.push(Effect::Toast(Toast {
                        key: KEY_REMINDER,
                        priority: 80,
                        duration_ms: notice_duration_ms(7_000, longer),
                        size: ToastSize::Notice,
                        icon: Icon::Glyph('\u{EA8F}'),
                        title: crate::strings::text().widgets.reminder.to_owned(),
                        body: rem.title.clone(),
                        meter: None,
                        indicator: None,
                        open_tab: Some(TabId::Widgets),
                        log: true,
                    }));
                }
            }
            if rang {
                self.start_ringing(cx.shared.config.widgets.reminder_sound);
            }
            if fired {
                self.persist_reminders();
                if self.seen.card {
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                }
            }
            self.arm_next_reminder_timer();
            return Ok(());
        }
        if w.0 == TIMER_RING {
            let sound = cx.shared.config.widgets.reminder_sound;
            let secs = self
                .ringing_since
                .map_or(u64::MAX, |t| t.elapsed().as_secs());
            if pixel_core::island::widgets::rings_again(sound, secs, self.seen.card) {
                ring();
            } else {
                self.stop_ringing();
            }
            return Ok(());
        }
        if w.0 == TIMER_WIDGETS_NET {
            self.refresh_net_widgets(&cx.shared.config.widgets);
            return Ok(());
        }
        if w.0 == TIMER_DESKTOP {
            if !self.seen.card && self.desk.has(WidgetKind::Stats) {
                let sample = self.sampler.sample();
                self.stats.push(
                    sample.cpu.unwrap_or(0),
                    sample.gpu,
                    sample.memory.unwrap_or(0),
                );
                self.stats.down_bps = sample.down.unwrap_or(0);
                self.stats.up_bps = sample.up.unwrap_or(0);
            }
            self.redraw_desktop(cx)?;
            self.arm_desktop();
            return Ok(());
        }
        if w.0 != TIMER_WIDGETS {
            return Ok(());
        }
        if self.pomodoro.running {
            let now = Instant::now();
            let finished = if let Some(end) = self.pomodoro_end {
                if now >= end {
                    let rem = self.pomodoro.remaining_secs.max(1);
                    self.pomodoro.tick(rem)
                } else {
                    let left = end.duration_since(now).as_secs().min(u64::from(u32::MAX)) as u32;
                    let delta = self.pomodoro.remaining_secs.saturating_sub(left);
                    if delta > 0 {
                        self.pomodoro.tick(delta)
                    } else {
                        false
                    }
                }
            } else {
                self.pomodoro.tick(1)
            };
            if finished {
                self.publish_timer();
                self.pomodoro_end = Some(
                    Instant::now() + Duration::from_secs(u64::from(self.pomodoro.remaining_secs)),
                );
                let longer = cx.shared.config.accessibility.longer_notices;
                let ws = &crate::strings::text().widgets;
                let (title, body) = match self.pomodoro.phase {
                    PomodoroPhase::Break => (
                        ws.focus_done,
                        ws.break_starts
                            .replace("{m}", &self.pomodoro.break_minutes.to_string()),
                    ),
                    PomodoroPhase::Focus => (
                        ws.break_done,
                        ws.back_to_focus
                            .replace("{m}", &self.pomodoro.focus_minutes.to_string()),
                    ),
                };
                cx.effects.push(Effect::Toast(Toast {
                    key: KEY_POMODORO,
                    priority: 75,
                    duration_ms: notice_duration_ms(6_000, longer),
                    size: ToastSize::Notice,
                    icon: Icon::Glyph('\u{E916}'),
                    title: title.into(),
                    body,
                    meter: None,
                    indicator: None,
                    open_tab: Some(TabId::Widgets),
                    log: true,
                }));
            }
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        if self.seen.card {
            let sample = self.sampler.sample();
            self.stats.push(
                sample.cpu.unwrap_or(0),
                sample.gpu,
                sample.memory.unwrap_or(0),
            );
            self.stats.down_bps = sample.down.unwrap_or(0);
            self.stats.up_bps = sample.up.unwrap_or(0);
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
        }
        self.sync_timer();
        Ok(())
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        match command {
            Command::ToggleTimer if cx.shared.config.widgets.enabled => {
                self.sync_pomodoro_config(&cx.shared.config.widgets);
                self.start_or_toggle_pomodoro();
                self.sync_timer();
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                cx.effects.push(Effect::Invalidate(Part::Pill));
                Ok(true)
            }
            Command::NewReminder if cx.shared.config.widgets.enabled => {
                self.reminders_open = true;
                cx.effects.push(Effect::OpenTab(TabId::Widgets));
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        shared.config.widgets.enabled.then_some(TabInfo {
            id: TabId::Widgets,
            glyph: GLYPH,
            height: Self::content_height(&shared.config.widgets.chosen),
        })
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        let was_open = self.seen.card;
        self.seen = seen;
        if seen.card && self.ringing_since.is_some() {
            // Opening the tab is the answer.
            self.stop_ringing();
        }
        self.sync_pomodoro_config(&cx.shared.config.widgets);
        if seen.card {
            if self.stats.cpu.is_empty() {
                let sample = self.sampler.sample();
                self.stats.push(
                    sample.cpu.unwrap_or(0),
                    sample.gpu,
                    sample.memory.unwrap_or(0),
                );
                self.stats.down_bps = sample.down.unwrap_or(0);
                self.stats.up_bps = sample.up.unwrap_or(0);
            }
            if !was_open {
                self.refresh_net_widgets(&cx.shared.config.widgets);
            }
        }
        self.sync_timer();
        self.sync_net_timer(&cx.shared.config.widgets);
        Ok(())
    }

    fn timer(&self) -> Option<PillTimer> {
        self.pomodoro.is_active().then(|| PillTimer {
            label: self.pomodoro.formatted(),
            progress: self.pomodoro.progress(),
        })
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        if !self.pomodoro.is_active() {
            return Ok(None);
        }
        let scale = cx.shared.scale;
        let width_dip = 152.0;
        let w = width_dip * scale;
        let label = self.pomodoro.formatted();
        let prog = self.pomodoro.progress();
        let accent = crate::gfx::ui_accent_color();
        let running = self.pomodoro.running;
        let visual = painted(&cx.shared.gfx, w, height, |c| {
            let r = 8.5 * scale;
            let cx_ring = 22.0 * scale;
            let cy = height * 0.5;
            c.stroke_circle(cx_ring, cy, r, 2.0 * scale, white(60))?;
            paint_progress_arc(c, cx_ring, cy, r, prog, 2.2 * scale, accent)?;
            if !running {
                c.fill_circle(cx_ring, cy, 2.5 * scale, white(160))?;
            }
            let style = TextStyle {
                size: 13.0 * scale,
                bold: true,
                mono: true,
                color: ink(),
            };
            let (tw, th) = c.measure(&label, style, w)?;
            c.text(
                &label,
                style,
                w - 16.0 * scale - tw,
                (height - th) * 0.5,
                tw + 2.0,
            )?;
            Ok(())
        })?;
        Ok(Some(PillFace {
            visual,
            width: width_dip,
        }))
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        self.last_size = (width, height);
        self.last_scale = cx.shared.scale;
        self.sync_pomodoro_config(&cx.shared.config.widgets);
        let scale = cx.shared.scale;
        let cfg = &cx.shared.config.widgets;
        if self.local_todos_done.len() != cfg.todos.len() {
            self.local_todos_done = cfg.todos.iter().map(|t| t.done).collect();
        }
        let chosen: Vec<WidgetKind> = cfg.chosen.iter().copied().take(4).collect();
        let active_reminders: Vec<(usize, &ReminderItem)> = self
            .reminders
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.done)
            .collect();
        let pinned: Vec<WidgetKind> = cx
            .shared
            .config
            .widgets
            .desktop
            .iter()
            .map(|w| w.kind)
            .collect();
        let hovered = self.hovered_tile;
        let visual = painted(&cx.shared.gfx, width, height, |c| {
            if self.reminders_open {
                return paint_reminders(c, width, height, scale, &active_reminders);
            }
            for (i, &kind) in chosen.iter().enumerate() {
                let (x, y, w, h) = Self::tile_rect(i, width, height, scale);
                c.fill_rounded(x, y, w, h, TILE_RADIUS * scale, tile_bg())?;
                paint_widget(
                    c,
                    kind,
                    (x, y, w, h),
                    scale,
                    cfg,
                    &self.pomodoro,
                    &self.stats,
                    &self.net,
                    &self.calc_result,
                    &self.local_todos_done,
                    self.session_start.elapsed().as_secs(),
                )?;
                // The button that pins it to the desktop only shows under the pointer.
                if hovered == Some(i) {
                    let (bx, by) = Self::pin_center((x, y, w, h), scale);
                    c.fill_circle(bx, by, PIN_RADIUS * scale, tile_bg())?;
                    c.fill_circle(bx, by, PIN_RADIUS * scale, white(38))?;
                    c.glyph(
                        '\u{E7F4}',
                        10.0 * scale,
                        white(if pinned.contains(&kind) { 255 } else { 190 }),
                        bx,
                        by,
                    )?;
                }
            }
            // Center floating bell button for Reminders (badge if pending).
            let (bx, by) = Self::bell_center(width, height, scale);
            let br = BELL_RADIUS * scale;
            // A thin rim of the island around it, over the tiles.
            c.fill_circle(bx, by, br + 1.5 * scale, crate::gfx::ui_surface_body())?;
            c.fill_circle(bx, by, br, tile_bg())?;
            c.fill_circle(bx, by, br, white(12))?;
            c.stroke_circle(bx, by, br - 0.5, 1.0, white(40))?;
            c.glyph('\u{EA8F}', 14.0 * scale, white(215), bx, by)?;
            if !active_reminders.is_empty() {
                c.fill_circle(
                    bx + br * 0.58,
                    by - br * 0.58,
                    3.2 * scale,
                    crate::gfx::ui_accent_color(),
                )?;
            }
            Ok(())
        })?;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        let (x, y) = match event {
            Pointer::Down { x, y } => (x, y),
            Pointer::Move { x, y } => {
                self.hover(Some((x, y)), cx);
                return self.drag_tile(x, y, cx);
            }
            Pointer::Up { .. } => {
                if let Some(drag) = self.tile_drag.take()
                    && drag.pinned
                    && !self.secondary
                {
                    self.desktop_event(
                        Event::Moved {
                            kind: drag.kind,
                            rect: (0, 0, 0, 0),
                        },
                        cx,
                    )?;
                }
                return Ok(false);
            }
            Pointer::Leave => {
                self.hover(None, cx);
                return Ok(false);
            }
        };
        self.tile_drag = None;
        let (width, height) = self.last_size;
        let scale = self.last_scale;
        if self.reminders_open {
            // Check per-row Snooze (+10m) and Done (✓) buttons.
            let m = MARGIN * scale;
            let active_indices: Vec<usize> = self
                .reminders
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.done)
                .map(|(idx, _)| idx)
                .take(4)
                .collect();
            for (row, &orig_idx) in active_indices.iter().enumerate() {
                let ry = (36.0 + row as f32 * 26.0) * scale;
                if (ry - 4.0 * scale..=ry + 20.0 * scale).contains(&y) {
                    if x >= width - m - 26.0 * scale {
                        // Done / delete.
                        self.reminders[orig_idx].done = true;
                        self.persist_reminders();
                        self.arm_next_reminder_timer();
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                        return Ok(true);
                    } else if x >= width - m - 74.0 * scale {
                        // Snooze +10 min.
                        let base = self.reminders[orig_idx].at_unix.max(unix_now());
                        self.reminders[orig_idx].at_unix = base + 600;
                        self.persist_reminders();
                        self.arm_next_reminder_timer();
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                        return Ok(true);
                    }
                }
            }
            // Quick buttons row in reminders panel.
            let btn_y = height - 40.0 * scale;
            if y >= btn_y {
                let now = unix_now();
                let ws = &crate::strings::text().widgets;
                if x > width - 86.0 * scale {
                    self.reminders_open = false;
                } else if x < width * 0.30 {
                    self.reminders.push(ReminderItem {
                        title: ws.reminder_in_15m.to_owned(),
                        at_unix: now + 900,
                        done: false,
                    });
                } else if x < width * 0.55 {
                    self.reminders.push(ReminderItem {
                        title: ws.reminder_in_1h.to_owned(),
                        at_unix: now + 3600,
                        done: false,
                    });
                } else {
                    self.reminders.push(ReminderItem {
                        title: ws.reminder_tomorrow.to_owned(),
                        at_unix: now + 86_400,
                        done: false,
                    });
                }
                self.persist_reminders();
                self.arm_next_reminder_timer();
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                return Ok(true);
            }
            return Ok(false);
        }
        // The monitor button of a tile pins it to the desktop.
        for (i, &kind) in cx
            .shared
            .config
            .widgets
            .chosen
            .clone()
            .iter()
            .take(4)
            .enumerate()
        {
            let (bx, by) = Self::pin_center(Self::tile_rect(i, width, height, scale), scale);
            if (x - bx).hypot(y - by) <= (PIN_RADIUS + 2.0) * scale {
                self.pin(kind, None, cx)?;
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                return Ok(true);
            }
        }
        // Center bell button.
        let (bx, by) = Self::bell_center(width, height, scale);
        let br = BELL_RADIUS * scale;
        if (x - bx).hypot(y - by) <= br + 4.0 * scale {
            self.reminders_open = true;
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
            return Ok(true);
        }
        let chosen: Vec<WidgetKind> = cx
            .shared
            .config
            .widgets
            .chosen
            .iter()
            .copied()
            .take(4)
            .collect();
        // Check Timer tile (- / + / play / reset).
        if let Some(idx) = chosen.iter().position(|&k| k == WidgetKind::Timer) {
            let (tx, ty, tw, th) = Self::tile_rect(idx, width, height, scale);
            if (tx..=tx + tw).contains(&x) && (ty..=ty + th).contains(&y) {
                let (left, top, unit) = compact_origin((tx, ty, tw, th), scale);
                let at = ((x - left) / unit, (y - top) / unit);
                match timer_button(at, self.pomodoro.is_pristine()) {
                    Some(TimerButton::Less) => self.pomodoro.adjust_minutes(-5),
                    Some(TimerButton::More) => self.pomodoro.adjust_minutes(5),
                    Some(TimerButton::Reset) => {
                        self.pomodoro.reset();
                        self.pomodoro_end = None;
                    }
                    None => self.start_or_toggle_pomodoro(),
                }
                self.publish_timer();
                self.sync_timer();
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                cx.effects.push(Effect::Invalidate(Part::Pill));
                return Ok(true);
            }
        }
        // Check Calculator tile keypad.
        if let Some(idx) = chosen.iter().position(|&k| k == WidgetKind::Calculator) {
            let (tx, ty, tw, th) = Self::tile_rect(idx, width, height, scale);
            if (tx..=tx + tw).contains(&x) && (ty..=ty + th).contains(&y) {
                let pad = 8.0 * scale;
                let kx = tx + pad;
                let ky = ty + 28.0 * scale;
                let kw = (tw - 2.0 * pad).max(1.0);
                let kh = (th - 34.0 * scale).max(1.0);
                if x >= kx && x <= kx + kw && y >= ky && y <= ky + kh {
                    let col = (((x - kx) / kw) * 4.0).floor().clamp(0.0, 3.0) as usize;
                    let row = (((y - ky) / kh) * 4.0).floor().clamp(0.0, 3.0) as usize;
                    const KEYS: [[&str; 4]; 4] = [
                        ["7", "8", "9", "÷"],
                        ["4", "5", "6", "×"],
                        ["1", "2", "3", "−"],
                        ["C", "0", "=", "+"],
                    ];
                    let key = KEYS[row][col];
                    self.calc_press(key);
                    cx.shared.config.widgets.calc_line = self.calc_expr.clone();
                    cx.shared.config.widgets.calc_answer = self.calc_result.clone();
                    // Only a finished sum is saved: writing at every key would
                    // reload the settings in the middle of typing.
                    #[cfg(not(test))]
                    if matches!(key, "=" | "C") {
                        crate::island::persist::enqueue(
                            crate::island::persist::SaveOp::CalcState {
                                line: self.calc_expr.clone(),
                                answer: self.calc_result.clone(),
                            },
                        );
                    }
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                    return Ok(true);
                }
            }
        }
        // Check Todos tile checkbox toggle.
        if let Some(idx) = chosen.iter().position(|&k| k == WidgetKind::Todos) {
            let (tx, ty, tw, th) = Self::tile_rect(idx, width, height, scale);
            if (tx..=tx + tw).contains(&x) && (ty..=ty + th).contains(&y) {
                let row = ((y - (ty + 24.0 * scale)) / (15.0 * scale)).floor();
                if row >= 0.0 && (row as usize) < self.local_todos_done.len().min(3) {
                    let r = row as usize;
                    self.local_todos_done[r] = !self.local_todos_done[r];
                    if let Some(item) = cx.shared.config.widgets.todos.get_mut(r) {
                        item.done = self.local_todos_done[r];
                        self.todo_toggle_seq = self.todo_toggle_seq.wrapping_add(1);
                        let seq = self.todo_toggle_seq;
                        self.todo_last_seq.insert((r, item.text.clone()), seq);
                        #[cfg(not(test))]
                        crate::island::persist::enqueue(
                            crate::island::persist::SaveOp::TodoToggle {
                                index: r,
                                text: item.text.clone(),
                                done: item.done,
                                origin_hwnd: self.hwnd.0 as isize,
                                seq,
                            },
                        );
                    }
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
                    return Ok(true);
                }
            }
        }
        // A tile held down can be dragged out of the island onto the desktop.
        for (i, &kind) in chosen.iter().enumerate() {
            let (tx, ty, tw, th) = Self::tile_rect(i, width, height, scale);
            if (tx..=tx + tw).contains(&x) && (ty..=ty + th).contains(&y) {
                self.tile_drag = Some(TileDrag {
                    kind,
                    pinned: false,
                });
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Widgets {
    /// Reverts a task checkmark whose background save failed, unless a later
    /// click on the same task superseded it, and shows a brief toast notice.
    fn apply_todo_save_failure(
        &mut self,
        failure: crate::island::persist::TodoSaveFailure,
        cx: &mut Cx,
    ) {
        let key = (failure.index, failure.text.clone());
        if self.todo_last_seq.get(&key).copied() != Some(failure.seq) {
            return;
        }
        if let Some(item) = cx.shared.config.widgets.todos.get_mut(failure.index)
            && item.text == failure.text
            && item.done == failure.failed_done
        {
            let reverted = failure.saved_done;
            item.done = reverted;
            if let Some(local) = self.local_todos_done.get_mut(failure.index) {
                *local = reverted;
            }
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Widgets)));
            let _ = self.redraw_desktop(cx);
            let longer = cx.shared.config.accessibility.longer_notices;
            let ws = &crate::strings::text().widgets;
            cx.effects.push(Effect::Toast(Toast {
                key: KEY_TODO_SAVE_FAILED,
                priority: 75,
                duration_ms: notice_duration_ms(3_500, longer),
                size: ToastSize::Notice,
                icon: Icon::Glyph('\u{E783}'),
                title: ws.todos_title.into(),
                body: ws.todos_save_failed.into(),
                meter: None,
                indicator: None,
                open_tab: Some(TabId::Widgets),
                log: false,
            }));
        }
    }
}

pub(super) fn paint_progress_arc(
    c: &crate::gfx::Canvas<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    progress: f32,
    stroke: f32,
    color: Color,
) -> Result<()> {
    let frac = progress.clamp(0.0, 1.0);
    if frac <= 0.005 {
        let a = -std::f32::consts::FRAC_PI_2;
        c.fill_circle(cx + r * a.cos(), cy + r * a.sin(), stroke * 0.85, color)?;
        return Ok(());
    }
    let steps = ((frac * 36.0).ceil() as usize).max(2);
    let mut prev_x = cx;
    let mut prev_y = cy - r;
    for i in 1..=steps {
        let t = (i as f32 / steps as f32) * frac;
        let angle = -std::f32::consts::FRAC_PI_2 + t * std::f32::consts::TAU;
        let nx = cx + r * angle.cos();
        let ny = cy + r * angle.sin();
        c.line(prev_x, prev_y, nx, ny, stroke, color)?;
        prev_x = nx;
        prev_y = ny;
    }
    Ok(())
}

fn paint_reminders(
    c: &crate::gfx::Canvas<'_>,
    width: f32,
    height: f32,
    scale: f32,
    items: &[(usize, &ReminderItem)],
) -> Result<()> {
    let m = MARGIN * scale;
    let title_style = TextStyle {
        size: 14.0 * scale,
        bold: true,
        mono: false,
        color: ink(),
    };
    let sub_style = TextStyle {
        size: 11.0 * scale,
        bold: false,
        mono: false,
        color: white(170),
    };
    let pill_style = TextStyle {
        size: 9.5 * scale,
        bold: true,
        mono: true,
        color: ink(),
    };
    let ws = &crate::strings::text().widgets;
    c.text(
        ws.reminders_title,
        title_style,
        m,
        8.0 * scale,
        width - 2.0 * m,
    )?;
    if items.is_empty() {
        c.text(
            ws.reminders_empty,
            sub_style,
            m,
            48.0 * scale,
            width - 2.0 * m,
        )?;
    } else {
        let now = unix_now();
        for (i, (_, item)) in items.iter().take(4).enumerate() {
            let y = (36.0 + i as f32 * 26.0) * scale;
            c.fill_circle(
                m + 4.0 * scale,
                y + 7.0 * scale,
                3.0 * scale,
                crate::gfx::ui_accent_color(),
            )?;
            let left_min = item.at_unix.saturating_sub(now) / 60;
            let label = if left_min >= 60 {
                format!("{} ({}h)", item.title, left_min / 60)
            } else {
                format!("{} ({left_min}m)", item.title)
            };
            c.text(
                &label,
                sub_style,
                m + 14.0 * scale,
                y,
                width - 2.0 * m - 92.0 * scale,
            )?;
            // Snooze +10m chip.
            let sx = width - m - 72.0 * scale;
            c.fill_rounded(
                sx,
                y - 1.0 * scale,
                42.0 * scale,
                18.0 * scale,
                9.0 * scale,
                white(26),
            )?;
            c.text(
                "+10m",
                pill_style,
                sx + 6.0 * scale,
                y + 2.0 * scale,
                34.0 * scale,
            )?;
            // Done ✓ chip.
            let dx = width - m - 24.0 * scale;
            c.fill_rounded(
                dx,
                y - 1.0 * scale,
                22.0 * scale,
                18.0 * scale,
                9.0 * scale,
                white(26),
            )?;
            c.text(
                "✓",
                pill_style,
                dx + 6.0 * scale,
                y + 2.0 * scale,
                14.0 * scale,
            )?;
        }
    }
    let btn_y = height - 34.0 * scale;
    let btn_h = 24.0 * scale;
    let labels = [ws.btn_15m, ws.btn_1h, ws.btn_tomorrow, ws.btn_close];
    let mut bx = m;
    for (i, label) in labels.iter().enumerate() {
        let bw = if i == 3 { 68.0 * scale } else { 72.0 * scale };
        let fill = if i == 3 { white(230) } else { white(26) };
        let txt_color = if i == 3 {
            let pal = pixel_core::island::theme::surface_palette(crate::gfx::ui_surface());
            Color {
                A: 255,
                R: pal.body[0],
                G: pal.body[1],
                B: pal.body[2],
            }
        } else {
            ink()
        };
        c.fill_rounded(bx, btn_y, bw, btn_h, btn_h * 0.5, fill)?;
        let st = TextStyle {
            size: 11.0 * scale,
            bold: true,
            mono: false,
            color: txt_color,
        };
        let (tw, th) = c.measure(label, st, bw)?;
        c.text(
            label,
            st,
            bx + (bw - tw) * 0.5,
            btn_y + (btn_h - th) * 0.5,
            bw,
        )?;
        bx += bw + 8.0 * scale;
    }
    Ok(())
}

fn use_12h_with(fmt: TimeFormat, system_12h: bool) -> bool {
    match fmt {
        TimeFormat::H12 => true,
        TimeFormat::H24 => false,
        TimeFormat::System => system_12h,
    }
}

fn use_12h(fmt: TimeFormat) -> bool {
    use_12h_with(fmt, system::uses_12h_clock())
}

/// Radius of the button that pins a widget to the desktop.
const PIN_RADIUS: f32 = 10.0;

/// The widgets that fit in the low tiles.
fn is_compact(kind: WidgetKind) -> bool {
    matches!(
        kind,
        WidgetKind::Date
            | WidgetKind::Timer
            | WidgetKind::Weather
            | WidgetKind::SimpleWeather
            | WidgetKind::Stats
    )
}

/// Left, top and size of a DIP of a compact widget centred in `tile`.
fn compact_origin((x, y, w, h): (f32, f32, f32, f32), scale: f32) -> (f32, f32, f32) {
    let unit = (w / COMPACT_TILE.0)
        .min(h / COMPACT_TILE.1)
        .max(0.1 * scale);
    (
        x + (w - COMPACT_TILE.0 * unit) * 0.5,
        y + (h - COMPACT_TILE.1 * unit) * 0.5,
        unit,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimerButton {
    Less,
    More,
    Reset,
}

/// Centre of the buttons of the timer in its tile.
const PLAY: (f32, f32) = (83.5, 54.0);
const SECOND_BUTTON: (f32, f32) = (111.5, 54.0);
const THIRD_BUTTON: (f32, f32) = (135.5, 54.0);
const TIMER_BUTTON: f32 = 22.0;

/// What is at `at` in the tile of the timer; anywhere else starts or pauses it.
fn timer_button((x, y): (f32, f32), pristine: bool) -> Option<TimerButton> {
    let on = |(cx, cy): (f32, f32)| {
        (x - cx).abs() <= TIMER_BUTTON * 0.5 + 1.0 && (y - cy).abs() <= TIMER_BUTTON * 0.5 + 1.0
    };
    if on(SECOND_BUTTON) {
        Some(if pristine {
            TimerButton::Less
        } else {
            TimerButton::Reset
        })
    } else if pristine && on(THIRD_BUTTON) {
        Some(TimerButton::More)
    } else {
        None
    }
}

fn styled(size: f32, bold: bool, mono: bool, color: Color) -> TextStyle {
    TextStyle {
        size,
        bold,
        mono,
        color,
    }
}

/// The accent of the text: pure white on the dark themes.
fn bright() -> Color {
    let pal = pixel_core::island::theme::surface_palette(crate::gfx::ui_surface());
    if pal.is_light {
        ink()
    } else {
        Color {
            A: 255,
            R: 255,
            G: 255,
            B: 255,
        }
    }
}

fn paint_date(
    c: &crate::gfx::Canvas<'_>,
    tile: (f32, f32, f32, f32),
    scale: f32,
    now: windows::Win32::Foundation::SYSTEMTIME,
) -> Result<()> {
    let (left, top, u) = compact_origin(tile, scale);
    let at = |x: f32, y: f32| (left + x * u, top + y * u);
    let t = crate::strings::text();
    let ws = &t.widgets;
    let (year, month, day) = (
        i64::from(now.wYear),
        u32::from(now.wMonth),
        u32::from(now.wDay),
    );
    let weekday = t.weekdays_short[(usize::from(now.wDayOfWeek) + 6) % 7]
        .trim_end_matches('.')
        .to_uppercase();
    let month_name = t
        .months_short
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or(t.months_short[11])
        .trim_end_matches('.')
        .to_uppercase();
    let number = c.text_at(
        &day.to_string(),
        styled(26.5 * u, true, false, ink()),
        at(12.5, 21.5),
        0.0,
        44.0 * u,
    )?;
    let beside = 12.5 + number / u + 7.0;
    let weekday_width = c.text_at(
        &weekday,
        styled(11.5 * u, true, false, bright()),
        at(beside, 15.2),
        0.0,
        46.0 * u,
    )?;
    let month_width = c.text_at(
        &month_name,
        styled(11.5 * u, false, false, white(158)),
        at(beside, 27.4),
        0.0,
        46.0 * u,
    )?;
    let week;
    // The next event takes the place of the week.
    let event = next_calendar_event();
    let aside = match &event {
        Some(event) => event.summary.as_str(),
        None => {
            week = ws
                .week_num
                .replace("{n}", &iso_week_number(year, month, day).to_string());
            &week
        }
    };
    let used = beside + weekday_width.max(month_width) / u + 6.0;
    c.text_at(
        aside,
        styled(11.0 * u, true, false, white(125)),
        at(168.0, 15.2),
        1.0,
        ((168.0 - used) * u).max(1.0),
    )?;

    const STEP: f32 = 22.3;
    let days = ws
        .weekday_initials
        .iter()
        .zip(week_days_mon_to_sun(year, month, day));
    for (i, (letter, (number, is_today))) in days.enumerate() {
        let x = 23.1 + STEP * i as f32;
        let color = if is_today {
            let (px, py) = at(x - 10.5, 37.0);
            let (pw, ph, radius) = (21.0 * u, 29.0 * u, 8.5 * u);
            c.fill_rounded(px, py, pw, ph, radius, white(50))?;
            // The part of the day that has gone by, from the bottom.
            let gone = (f32::from(now.wHour) * 60.0 + f32::from(now.wMinute)) / (24.0 * 60.0) * ph;
            let clip = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                left: px,
                top: py + ph - gone,
                right: px + pw,
                bottom: py + ph,
            };
            // SAFETY: The clip is popped right after the one shape it is for.
            unsafe {
                c.dc().PushAxisAlignedClip(
                    &clip,
                    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
            }
            let filled = c.fill_rounded(px, py, pw, ph, radius, white(76));
            // SAFETY: Paired with the push above.
            unsafe { c.dc().PopAxisAlignedClip() };
            filled?;
            None
        } else {
            Some(if i >= 5 { 105 } else { 158 })
        };
        let letter_style = match color {
            None => styled(11.5 * u, true, false, bright()),
            Some(alpha) => styled(11.0 * u, false, false, white(alpha)),
        };
        c.text_at(letter, letter_style, at(x, 44.4), 0.5, STEP * u)?;
        let number_style = match color {
            None => styled(13.0 * u, false, false, ink()),
            Some(alpha) => styled(11.5 * u, false, false, white((alpha + 35).min(200))),
        };
        c.text_at(
            &number.to_string(),
            number_style,
            at(x, 58.2),
            0.5,
            STEP * u,
        )?;
    }
    Ok(())
}

fn paint_timer(
    c: &crate::gfx::Canvas<'_>,
    tile: (f32, f32, f32, f32),
    scale: f32,
    pomodoro: &PomodoroState,
) -> Result<()> {
    let (left, top, u) = compact_origin(tile, scale);
    let at = |(x, y): (f32, f32)| (left + x * u, top + y * u);
    let ws = &crate::strings::text().widgets;
    let pristine = pomodoro.is_pristine();
    let (rx, ry) = at((36.0, 36.0));
    c.stroke_circle(rx, ry, 24.0 * u, 4.0 * u, white(28))?;
    if !pristine {
        paint_progress_arc(
            c,
            rx,
            ry,
            24.0 * u,
            pomodoro.progress(),
            4.0 * u,
            crate::gfx::ui_accent_color(),
        )?;
    }
    c.text_at(
        &pomodoro.formatted(),
        styled(11.0 * u, true, true, ink()),
        (rx, ry),
        0.5,
        44.0 * u,
    )?;
    let title = match (pomodoro.phase, pomodoro.running) {
        _ if pristine => ws.focus_timer,
        (PomodoroPhase::Focus, true) => ws.focus,
        (PomodoroPhase::Focus, false) => ws.focus_paused,
        (PomodoroPhase::Break, _) => ws.break_label,
    };
    let room = 96.0 * u;
    c.text_at(
        title,
        styled(13.0 * u, false, false, ink()),
        at((72.0, 16.3)),
        0.0,
        room,
    )?;
    c.text_at(
        &format!(
            "{} + {} min",
            pomodoro.focus_minutes, pomodoro.break_minutes
        ),
        styled(11.5 * u, false, false, white(158)),
        at((72.0, 31.2)),
        0.0,
        room,
    )?;

    let (px, py) = at(PLAY);
    c.fill_circle(px, py, TIMER_BUTTON * 0.5 * u, ink())?;
    c.glyph(
        if pomodoro.running {
            '\u{F8AE}'
        } else {
            '\u{F5B0}'
        },
        10.0 * u,
        crate::gfx::ui_surface_body(),
        px,
        py,
    )?;
    let side = |center: (f32, f32), glyph: char| -> Result<()> {
        let (x, y) = at(center);
        let size = TIMER_BUTTON * u;
        c.fill_rounded(
            x - size * 0.5,
            y - size * 0.5,
            size,
            size,
            8.0 * u,
            white(16),
        )?;
        c.glyph(glyph, 10.0 * u, white(170), x, y)
    };
    if pristine {
        side(SECOND_BUTTON, '\u{E738}')?;
        side(THIRD_BUTTON, '\u{E710}')
    } else {
        side(SECOND_BUTTON, '\u{E72C}')
    }
}

fn paint_weather(
    c: &crate::gfx::Canvas<'_>,
    tile: (f32, f32, f32, f32),
    scale: f32,
    cfg: &pixel_config::IslandWidgets,
) -> Result<()> {
    let (left, top, u) = compact_origin(tile, scale);
    let at = |x: f32, y: f32| (left + x * u, top + y * u);
    let text = crate::strings::text();
    let forecast = crate::bar::weather::latest_shared();
    let (condition, is_day) = forecast
        .as_ref()
        .map_or((None, true), |f| (f.condition, f.is_day));
    let colorful = cfg.weather_look == pixel_config::WeatherLook::Colorful;
    if colorful && let Some((r, g, b, a)) = weather_wash(condition, is_day) {
        let (x, y, w, h) = tile;
        let wash = Color {
            A: a,
            R: r,
            G: g,
            B: b,
        };
        c.fill_rounded(x, y, w, h, TILE_RADIUS * scale, wash)?;
    }
    let degrees = |value: i16| format_temp(f32::from(value), cfg.weather_fahrenheit);
    let temperature = forecast
        .as_ref()
        .map_or_else(|| "–".to_owned(), |f| degrees(f.temperature));
    c.text_at(
        &temperature,
        styled(26.5 * u, true, false, ink()),
        at(12.5, 23.0),
        0.0,
        100.0 * u,
    )?;
    let (ix, iy) = at(156.5, 22.5);
    if colorful {
        let size = 28.0 * u;
        crate::bar::widget_card::paint_weather_icon(
            c,
            condition,
            is_day,
            ix - size * 0.5,
            iy - size * 0.5,
            size,
        )?;
    } else {
        crate::gfx::line_icons::weather(c, condition, is_day, 22.0 * u, white(230), ix, iy)?;
    }
    let ((x1, y1), (x2, _)) = (at(12.0, 43.5), at(168.0, 43.5));
    c.line(x1, y1, x2, y1, u.max(1.0), white(24))?;
    let soft = styled(11.5 * u, false, false, white(158));
    let range = forecast
        .as_ref()
        .and_then(|f| f.days.first())
        .map_or_else(String::new, |day| {
            text.widgets
                .high_low
                .replace("{h}", &degrees(day.max))
                .replace("{l}", &degrees(day.min))
        });
    let used = c.text_at(&range, soft, at(168.0, 58.4), 1.0, 100.0 * u)?;
    let label = match (&forecast, condition) {
        (Some(_), Some(condition)) => condition.label(text),
        (Some(forecast), None) => forecast.city.as_str(),
        (None, _) if cfg.weather_location.is_empty() => text.widgets.no_data,
        (None, _) => cfg.weather_location.as_str(),
    };
    c.text_at(
        label,
        soft,
        at(12.5, 58.4),
        0.0,
        (150.0 * u - used).max(1.0),
    )?;
    Ok(())
}

fn paint_stats(
    c: &crate::gfx::Canvas<'_>,
    tile: (f32, f32, f32, f32),
    scale: f32,
    cfg: &pixel_config::IslandWidgets,
    stats: &StatsHistory,
) -> Result<()> {
    const HIGH: u8 = 90;
    let (left, top, u) = compact_origin(tile, scale);
    let at = |x: f32, y: f32| (left + x * u, top + y * u);
    let rows = [
        ("CPU", &stats.cpu, true, bright()),
        ("GPU", &stats.gpu, stats.has_gpu, PURPLE),
        ("RAM", &stats.ram, true, ORANGE),
    ];
    for (i, (label, series, known, color)) in rows.into_iter().enumerate() {
        let y = 14.5 + 15.4 * i as f32;
        let last = series.last().copied().unwrap_or(0);
        let high = known && last >= HIGH;
        let color = if high { RED } else { color };
        c.text_at(
            label,
            styled(11.0 * u, false, false, white(158)),
            at(12.0, y),
            0.0,
            30.0 * u,
        )?;
        const GRAPH: (f32, f32, f32) = (41.2, 107.5, 11.0);
        let height = |value: u8| y + 5.4 - f32::from(value) / 100.0 * GRAPH.2;
        if known && series.len() >= 2 {
            let step = (GRAPH.1 - GRAPH.0) / (series.len() - 1) as f32;
            let points: Vec<_> = series
                .iter()
                .enumerate()
                .map(|(j, &value)| at(GRAPH.0 + step * j as f32, height(value)))
                .collect();
            c.stroke_path(&points, false, 1.6 * u, color)?;
            let (x, y) = at(GRAPH.1, height(last));
            c.fill_circle(x, y, 2.1 * u, color)?;
        } else {
            let ((x1, y1), (x2, _)) = (at(GRAPH.0, y + 5.4), at(GRAPH.1, y));
            c.line(x1, y1, x2, y1, u.max(1.0), white(28))?;
        }
        let value = if known {
            format!("{last}%")
        } else {
            "–".to_owned()
        };
        c.text_at(
            &value,
            styled(11.0 * u, true, true, if high { RED } else { ink() }),
            at(140.0, y),
            1.0,
            34.0 * u,
        )?;
        if i == 1
            && let Some(degrees) = stats.gpu_celsius
        {
            c.text_at(
                &format_temp(f32::from(degrees), cfg.stats_fahrenheit),
                styled(11.0 * u, true, true, ink()),
                at(168.0, y),
                1.0,
                30.0 * u,
            )?;
        }
    }
    let soft = styled(11.0 * u, false, true, white(158));
    let down = format!("↓ {}", format_rate(stats.down_bps, cfg.network_in_bits));
    let up = format!("↑ {}", format_rate(stats.up_bps, cfg.network_in_bits));
    c.text_at(&down, soft, at(12.0, 60.9), 0.0, 78.0 * u)?;
    c.text_at(&up, soft, at(168.0, 60.9), 1.0, 78.0 * u)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paint_widget(
    c: &crate::gfx::Canvas<'_>,
    kind: WidgetKind,
    (x, y, w, h): (f32, f32, f32, f32),
    scale: f32,
    cfg: &pixel_config::IslandWidgets,
    pomodoro: &PomodoroState,
    stats: &StatsHistory,
    net: &NetResults,
    calc_result: &str,
    todos_done: &[bool],
    session_secs: u64,
) -> Result<()> {
    let pad = 10.0 * scale;
    let ix = x + pad;
    let iy = y + 8.0 * scale;
    let iw = (w - 2.0 * pad).max(1.0);
    let accent = crate::gfx::ui_accent_color();
    let hour_12 = use_12h(cfg.time_format);
    let bold_s = |sz: f32, mono: bool, color: Color| TextStyle {
        size: sz * scale,
        bold: true,
        mono,
        color,
    };
    let soft_s = |sz: f32, mono: bool| TextStyle {
        size: sz * scale,
        bold: false,
        mono,
        color: white(150),
    };

    // SAFETY: Read-only local time query.
    let now_st = unsafe { GetLocalTime() };
    let year = i64::from(now_st.wYear);
    let month = u32::from(now_st.wMonth);
    let day = u32::from(now_st.wDay);

    let t = crate::strings::text();
    let ws = &t.widgets;
    match kind {
        WidgetKind::Date => paint_date(c, (x, y, w, h), scale, now_st)?,
        WidgetKind::Timer => paint_timer(c, (x, y, w, h), scale, pomodoro)?,
        WidgetKind::Weather | WidgetKind::SimpleWeather => {
            paint_weather(c, (x, y, w, h), scale, cfg)?;
        }
        WidgetKind::Stats => paint_stats(c, (x, y, w, h), scale, cfg, stats)?,
        WidgetKind::WorldClock => {
            let local = system::format_hhmm(now_st.wHour, now_st.wMinute, hour_12);
            c.text(&local, bold_s(18.0, true, ink()), ix, iy, iw)?;
            let city = cfg
                .world_clock_cities
                .iter()
                .find(|s| !s.trim().is_empty())
                .map_or("New York", String::as_str);
            let city_time = world_clock_windows_tz(city)
                .and_then(|tz| system::city_time_hhmm(tz, hour_12))
                .unwrap_or_else(|| {
                    // Fallback using real UTC GetSystemTime() + static offset.
                    // SAFETY: Read-only Win32 UTC time query.
                    let utc = unsafe { GetSystemTime() };
                    let off = world_clock_offset_minutes(city).unwrap_or(0);
                    let m =
                        (i32::from(utc.wHour) * 60 + i32::from(utc.wMinute) + off).rem_euclid(1440);
                    system::format_hhmm((m / 60) as u16, (m % 60) as u16, hour_12)
                });
            let line = format!("{city} {city_time}");
            c.text(&line, soft_s(10.5, true), ix, y + h - 24.0 * scale, iw)?;
        }
        WidgetKind::Todos => {
            c.text(ws.todos_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            if cfg.todos.is_empty() {
                c.text(
                    ws.todos_empty,
                    soft_s(10.0, false),
                    ix,
                    iy + 22.0 * scale,
                    iw,
                )?;
            } else {
                for (i, item) in cfg.todos.iter().take(3).enumerate() {
                    let done = todos_done.get(i).copied().unwrap_or(item.done);
                    let prefix = if done { "✓ " } else { "○ " };
                    c.text(
                        &format!("{prefix}{}", item.text),
                        soft_s(10.0, false),
                        ix,
                        iy + (18.0 + i as f32 * 15.0) * scale,
                        iw,
                    )?;
                }
            }
        }
        WidgetKind::Note => {
            c.text(ws.note_title, bold_s(11.0, false, accent), ix, iy, iw)?;
            let body = if cfg.note_text.trim().is_empty() {
                ws.note_empty
            } else {
                cfg.note_text.trim()
            };
            c.text(body, soft_s(10.5, false), ix, iy + 18.0 * scale, iw)?;
        }
        WidgetKind::Countdown => {
            let title = if cfg.countdown_title.trim().is_empty() {
                ws.countdown_title
            } else {
                cfg.countdown_title.trim()
            };
            c.text(title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            let days = countdown_days(&cfg.countdown_date, (year, month, day));
            let val = match days {
                Some(d) if d >= 0 => ws.countdown_days.replace("{d}", &d.to_string()),
                Some(d) => ws.countdown_ago.replace("{d}", &(-d).to_string()),
                None => ws.countdown_pick_date.to_owned(),
            };
            c.text(&val, bold_s(16.0, true, accent), ix, iy + 22.0 * scale, iw)?;
        }
        WidgetKind::Calculator => {
            let disp = calc_result;
            c.text(disp, bold_s(13.0, true, accent), ix, iy, iw)?;
            let kx = x + 8.0 * scale;
            let ky = y + 28.0 * scale;
            let kw = (w - 16.0 * scale).max(1.0);
            let kh = (h - 34.0 * scale).max(1.0);
            let cw = kw / 4.0;
            let ch = kh / 4.0;
            const KEYS: [[&str; 4]; 4] = [
                ["7", "8", "9", "÷"],
                ["4", "5", "6", "×"],
                ["1", "2", "3", "−"],
                ["C", "0", "=", "+"],
            ];
            for (r, row) in KEYS.iter().enumerate() {
                for (col, key) in row.iter().enumerate() {
                    let bx = kx + col as f32 * cw + 1.5 * scale;
                    let by = ky + r as f32 * ch + 1.0 * scale;
                    let bw = (cw - 3.0 * scale).max(1.0);
                    let bh = (ch - 2.0 * scale).max(1.0);
                    let bg = if *key == "=" { accent } else { white(22) };
                    c.fill_rounded(bx, by, bw, bh, 4.0 * scale, bg)?;
                    let st = bold_s(9.0, true, ink());
                    let (tw, th) = c.measure(key, st, bw)?;
                    c.text(key, st, bx + (bw - tw) * 0.5, by + (bh - th) * 0.5, bw)?;
                }
            }
        }
        WidgetKind::Progress => {
            let dim = days_in_month(year, month);
            let doy = day_of_year(year, month, day);
            let diy = days_in_year(year);
            let (d, wk, mo, yr) = period_progress(
                u32::from(now_st.wHour),
                u32::from(now_st.wMinute),
                (u32::from(now_st.wDayOfWeek) + 6) % 7,
                day,
                dim,
                doy,
                diy,
            );
            for (i, (name, frac)) in [
                (ws.period_day, d),
                (ws.period_week, wk),
                (ws.period_month, mo),
                (ws.period_year, yr),
            ]
            .iter()
            .enumerate()
            {
                let ry = iy + i as f32 * 15.0 * scale;
                c.text(name, soft_s(9.0, false), ix, ry, 28.0 * scale)?;
                let bx = ix + 30.0 * scale;
                let bw = (iw - 62.0 * scale).max(10.0);
                c.fill_rounded(
                    bx,
                    ry + 4.0 * scale,
                    bw,
                    4.0 * scale,
                    2.0 * scale,
                    white(35),
                )?;
                c.fill_rounded(
                    bx,
                    ry + 4.0 * scale,
                    (bw * frac).max(2.0),
                    4.0 * scale,
                    2.0 * scale,
                    accent,
                )?;
                let pct = format!("{}%", (frac * 100.0).round() as u32);
                let (pw, _) = c.measure(&pct, bold_s(9.0, true, ink()), 30.0 * scale)?;
                c.text(
                    &pct,
                    bold_s(9.0, true, ink()),
                    x + w - pad - pw,
                    ry,
                    pw + 2.0,
                )?;
            }
        }
        WidgetKind::Batteries => {
            c.text(ws.batteries_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            let status = battery::read_battery();
            let txt = if status.has_battery {
                format!("PC {}%", status.percent)
            } else {
                ws.battery_ac.to_owned()
            };
            c.text(&txt, bold_s(15.0, true, GREEN), ix, iy + 22.0 * scale, iw)?;
        }
        WidgetKind::Ping => {
            c.text(ws.ping_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            let host = if cfg.ping_host.trim().is_empty() {
                ws.ping_no_host
            } else {
                cfg.ping_host.trim()
            };
            c.text(host, soft_s(10.0, true), ix, iy + 18.0 * scale, iw)?;
            let (val, col) = match net.ping_ms {
                Some(Ok(ms)) => (format!("{ms} ms"), GREEN),
                Some(Err(())) => (ws.ping_no_reply.to_owned(), AMBER),
                None => ("–".into(), white(150)),
            };
            c.text(&val, bold_s(13.0, true, col), ix, y + h - 22.0 * scale, iw)?;
        }
        WidgetKind::Ticker => {
            c.text(ws.prices_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            if net.quotes.is_empty() {
                let empty = if cfg.tickers.is_empty() {
                    ws.prices_no_symbols
                } else {
                    "–"
                };
                c.text(empty, soft_s(10.0, false), ix, iy + 20.0 * scale, iw)?;
            }
            let row = 17.0 * scale;
            let rows = (((h - 30.0 * scale) / row).floor().max(1.0)) as usize;
            for (i, q) in net.quotes.iter().take(rows).enumerate() {
                let ry = iy + 18.0 * scale + i as f32 * row;
                c.text(&q.symbol, bold_s(10.5, false, ink()), ix, ry, iw * 0.3)?;
                c.text(
                    &ticker::format_price(q.price),
                    bold_s(10.5, true, ink()),
                    ix + iw * 0.32,
                    ry,
                    iw * 0.38,
                )?;
                if let Some(change) = q.change_pct {
                    let color = if change >= 0.0 { GREEN } else { AMBER };
                    c.text(
                        &ticker::format_change(change),
                        bold_s(10.0, true, color),
                        ix + iw * 0.7,
                        ry,
                        iw * 0.3,
                    )?;
                }
            }
        }
        WidgetKind::Currency => {
            c.text(ws.currency_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            let pair = if cfg.currency_watch.trim().is_empty() {
                ws.currency_no_pairs
            } else {
                cfg.currency_watch.trim()
            };
            c.text(pair, soft_s(10.0, true), ix, iy + 18.0 * scale, iw)?;
            let rate = net.currency_text.as_deref().unwrap_or("–");
            c.text(
                rate,
                bold_s(12.5, true, accent),
                ix,
                y + h - 22.0 * scale,
                iw,
            )?;
        }
        WidgetKind::Sites => {
            c.text(ws.sites_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            let label = if cfg.sites_watch.trim().is_empty() {
                ws.sites_no_sites
            } else {
                cfg.sites_watch.trim()
            };
            c.text(label, soft_s(10.0, false), ix, iy + 18.0 * scale, iw)?;
            let (st, all_ok) = summarize_site_checks(&net.site_results);
            let col = if st == "–" {
                white(150)
            } else if all_ok {
                GREEN
            } else {
                AMBER
            };
            c.text(&st, bold_s(11.5, true, col), ix, y + h - 22.0 * scale, iw)?;
        }
        WidgetKind::SunMoon => {
            c.text(ws.sun_moon_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            c.text(
                t.moon_phases[moon_phase_index(unix_now())],
                bold_s(11.5, false, accent),
                ix,
                iy + 18.0 * scale,
                iw,
            )?;
            let doy = day_of_year(year, month, day);
            let (rise, set) = sunrise_sunset_approx(doy, 40.4);
            c.text(
                &format!("↑ {rise}  ↓ {set}"),
                soft_s(10.0, true),
                ix,
                y + h - 22.0 * scale,
                iw,
            )?;
        }
        WidgetKind::AnalogClock => {
            let r = 24.0 * scale;
            let cx = ix + r + 4.0 * scale;
            let cy = y + h * 0.5;
            c.stroke_circle(cx, cy, r, 1.5 * scale, white(80))?;
            let min_a = (f32::from(now_st.wMinute) / 60.0) * std::f32::consts::TAU
                - std::f32::consts::FRAC_PI_2;
            let hr_a = ((f32::from(now_st.wHour % 12) + f32::from(now_st.wMinute) / 60.0) / 12.0)
                * std::f32::consts::TAU
                - std::f32::consts::FRAC_PI_2;
            c.line(
                cx,
                cy,
                cx + r * 0.52 * hr_a.cos(),
                cy + r * 0.52 * hr_a.sin(),
                2.0 * scale,
                ink(),
            )?;
            c.line(
                cx,
                cy,
                cx + r * 0.78 * min_a.cos(),
                cy + r * 0.78 * min_a.sin(),
                1.4 * scale,
                accent,
            )?;
            let t_lbl = system::format_hhmm(now_st.wHour, now_st.wMinute, hour_12);
            c.text(
                &t_lbl,
                bold_s(13.0, true, ink()),
                cx + r + 10.0 * scale,
                cy - 8.0 * scale,
                iw * 0.5,
            )?;
        }
        WidgetKind::Text => {
            let txt = if cfg.text_widget.trim().is_empty() {
                "Pixel Isla"
            } else {
                cfg.text_widget.trim()
            };
            c.text(
                txt,
                bold_s(17.0, false, ink()),
                ix,
                y + h * 0.5 - 10.0 * scale,
                iw,
            )?;
        }
        WidgetKind::Photos => {
            c.text(ws.photos_title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            let msg = if cfg.photos_folder.trim().is_empty() {
                ws.photos_pick_folder.to_owned()
            } else {
                let count = std::fs::read_dir(cfg.photos_folder.trim())
                    .ok()
                    .map(|rd| {
                        rd.filter_map(Result::ok)
                            .filter(|e| {
                                e.path()
                                    .extension()
                                    .and_then(|s| s.to_str())
                                    .is_some_and(|ext| {
                                        matches!(
                                            ext.to_ascii_lowercase().as_str(),
                                            "jpg" | "jpeg" | "png" | "webp" | "bmp"
                                        )
                                    })
                            })
                            .count()
                    })
                    .unwrap_or(0);
                if count == 0 {
                    ws.photos_empty.to_owned()
                } else {
                    ws.photos_count.replace("{n}", &count.to_string())
                }
            };
            c.text(&msg, soft_s(10.5, false), ix, iy + 22.0 * scale, iw)?;
        }
        WidgetKind::ScreenTime => {
            c.text(ws.screen_time_title, bold_s(10.5, false, ink()), ix, iy, iw)?;
            let hrs = session_secs / 3600;
            let mins = (session_secs % 3600) / 60;
            let lbl = if hrs > 0 {
                format!("{hrs}h {mins:02}m")
            } else {
                format!("{mins} min")
            };
            c.text(&lbl, bold_s(16.0, true, accent), ix, iy + 22.0 * scale, iw)?;
        }
        WidgetKind::GameTime
        | WidgetKind::AirQuality
        | WidgetKind::MusicCover
        | WidgetKind::Vinyl => {
            let title = match kind {
                WidgetKind::GameTime => ws.game_time_title,
                WidgetKind::AirQuality => ws.air_quality_title,
                WidgetKind::MusicCover => ws.music_cover_title,
                WidgetKind::Vinyl => ws.vinyl_title,
                _ => ws.widget_fallback,
            };
            c.text(title, bold_s(11.0, false, ink()), ix, iy, iw)?;
            c.text("–", soft_s(13.0, true), ix, iy + 22.0 * scale, iw)?;
        }
    }
    Ok(())
}

/// The colour laid behind the weather widget in its «Colorful» look: warm for
/// a clear day, indigo for a clear night, blue for rain, and so on.
#[must_use]
fn weather_wash(
    condition: Option<crate::bar::weather::Condition>,
    is_day: bool,
) -> Option<(u8, u8, u8, u8)> {
    use crate::bar::weather::Condition;
    Some(match (condition?, is_day) {
        (Condition::Clear, true) => (230, 150, 40, 70),
        (Condition::Clear, false) => (60, 70, 160, 80),
        (Condition::Cloudy, _) => (110, 130, 160, 60),
        (Condition::Fog, _) => (150, 155, 165, 55),
        (Condition::Rain, _) => (50, 110, 200, 75),
        (Condition::Snow, _) => (170, 200, 235, 60),
        (Condition::Thunderstorm, _) => (110, 60, 170, 80),
    })
}

/// How often the widgets on the desktop are redrawn: every second while the
/// system numbers or a running timer are there, twice a minute otherwise.
#[must_use]
fn desktop_tick_ms(stats: bool, timer_running: bool) -> Option<u32> {
    Some(if stats || timer_running {
        1_000
    } else {
        30_000
    })
}

/// The system's notification sound. Never called in tests.
fn ring() {
    #[cfg(not(test))]
    // SAFETY: Plays a system sound; no pointers are involved.
    unsafe {
        let _ = windows::Win32::System::Diagnostics::Debug::MessageBeep(
            windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK,
        );
    }
}

fn cursor_position() -> (i32, i32) {
    let mut at = windows::Win32::Foundation::POINT::default();
    // SAFETY: Read-only query of the pointer.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
    (at.x, at.y)
}

/// Writes the pinned widgets (and, if given, the lock) into the settings file.
#[cfg(not(test))]
fn save_desktop_to_disk(list: Vec<pixel_config::DesktopWidget>, lock: Option<bool>) {
    let _ = pixel_config::update(&pixel_config::default_path(), |saved| {
        let mut config = saved.unwrap_or_default();
        config.island.widgets.desktop = list;
        if let Some(lock) = lock {
            config.island.widgets.lock_desktop = lock;
        }
        Ok(config)
    });
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn reminders_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("PixelIsla").join("reminders.json"))
}

#[cfg(not(test))]
fn load_reminders_from_disk() -> Vec<ReminderItem> {
    let Some(path) = reminders_path() else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<ReminderItem>>(&raw).unwrap_or_default()
}

#[cfg(not(test))]
fn save_reminders_to_disk(items: &[ReminderItem]) {
    let Some(path) = reminders_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let active: Vec<&ReminderItem> = items.iter().filter(|r| !r.done).collect();
    if let Ok(json) = serde_json::to_string_pretty(&active) {
        let _ = std::fs::write(path, json);
    }
}

#[cfg(not(test))]
fn post_net_update(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        // SAFETY: Posts a notification message to our island window.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                MSG_WIDGETS_NET,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[cfg(test)]
fn persist_todo_toggle(
    path: &std::path::Path,
    index: usize,
    text: &str,
    done: bool,
) -> Result<(), pixel_config::ConfigError> {
    crate::island::persist::persist_todo_toggle(path, index, text, done)
}

#[cfg(test)]
fn persist_calc_state(
    path: &std::path::Path,
    line: &str,
    answer: &str,
) -> Result<(), pixel_config::ConfigError> {
    crate::island::persist::persist_calc_state(path, line, answer)
}

/// Parses `sites_watch` into up to 8 unique `(display_label, safe_url)` entries.
fn parse_watch_sites(raw: &str) -> Vec<(String, String)> {
    const MAX_SITES: usize = 8;
    let mut out: Vec<(String, String)> = Vec::new();
    for token in raw.split([',', '\n', ';', ' ']) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let url = if trimmed.contains("://")
            || (trimmed.contains(':')
                && trimmed.split_once(':').is_some_and(|(_, after)| {
                    !after.chars().next().is_some_and(|c| c.is_ascii_digit())
                })) {
            trimmed.to_owned()
        } else {
            format!("https://{trimmed}")
        };
        if !is_safe_web_url(&url) {
            continue;
        }
        if out
            .iter()
            .any(|(_, existing)| existing.eq_ignore_ascii_case(&url))
        {
            continue;
        }
        let label = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .unwrap_or(trimmed)
            .trim_end_matches('/')
            .to_owned();
        out.push((label, url));
        if out.len() >= MAX_SITES {
            break;
        }
    }
    out
}

/// Summarizes checked sites for the compact Sites tile: returns `(text, all_ok)`.
fn summarize_site_checks(checks: &[SiteCheck]) -> (String, bool) {
    if checks.is_empty() {
        return ("–".into(), true);
    }
    if checks.len() == 1 {
        return (checks[0].status.clone(), checks[0].ok);
    }
    let ok_count = checks.iter().filter(|c| c.ok).count();
    if ok_count == checks.len() {
        (format!("{ok_count}/{} OK", checks.len()), true)
    } else {
        let failed: Vec<&str> = checks
            .iter()
            .filter(|c| !c.ok)
            .map(|c| c.label.as_str())
            .collect();
        (
            format!("{ok_count}/{} · {}", checks.len(), failed.join(", ")),
            false,
        )
    }
}

#[cfg(not(test))]
fn check_all_sites(sites: &[(String, String)]) -> Vec<SiteCheck> {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return Vec::new();
    };
    sites
        .iter()
        .map(|(label, url)| {
            let start = Instant::now();
            let first = client.head(url).send();
            let final_resp = match first {
                Ok(resp) if should_retry_head_with_get(resp.status().as_u16()) => {
                    drop(resp);
                    // Only inspect headers/status; dropping the response avoids downloading the body.
                    client.get(url).send()
                }
                other => other,
            };
            match final_resp {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let ms = start.elapsed().as_millis();
                    SiteCheck {
                        label: label.clone(),
                        ok: resp.status().is_success() || resp.status().is_redirection(),
                        status: format!("{code} · {ms} ms"),
                    }
                }
                Err(_) => SiteCheck {
                    label: label.clone(),
                    ok: false,
                    status: crate::strings::text().widgets.offline.to_owned(),
                },
            }
        })
        .collect()
}

#[cfg(not(test))]
/// One request per symbol, each to the service that knows it. A symbol that
/// does not answer is left out.
#[cfg(not(test))]
fn fetch_quotes(entries: &[ticker::Entry]) -> Vec<Quote> {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(6))
        .user_agent("PixelIsla")
        .build()
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let (price, change_pct) = match ticker::source_for(&entry.symbol) {
                ticker::Source::Crypto(id) => {
                    let url = format!(
                        "https://api.coingecko.com/api/v3/simple/price?ids={id}&vs_currencies=usd&include_24hr_change=true"
                    );
                    ticker::parse_coingecko(&client.get(url).send().ok()?.text().ok()?, id)?
                }
                ticker::Source::Yahoo(symbol) => {
                    let url = format!(
                        "https://query1.finance.yahoo.com/v8/finance/chart/{}?range=1d&interval=1d",
                        symbol.replace('^', "%5E")
                    );
                    ticker::parse_yahoo(&client.get(url).send().ok()?.text().ok()?)?
                }
            };
            Some(Quote {
                symbol: entry.symbol.clone(),
                price,
                change_pct,
            })
        })
        .collect()
}

fn fetch_currency_rate(pair: &str) -> Option<String> {
    let first = pair.split([',', '\n']).next()?.trim();
    let (from, to) = first.split_once('/')?;
    let from = from.trim().to_ascii_uppercase();
    let to = to.trim().to_ascii_uppercase();
    if from.len() != 3 || to.len() != 3 {
        return None;
    }
    let url = format!("https://api.frankfurter.app/latest?from={from}&to={to}");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let text = client.get(&url).send().ok()?.text().ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let rate = json.get("rates")?.get(&to)?.as_f64()?;
    Some(format!("1 {from} = {rate:.3} {to}"))
}

/// Maximum `.ics` download size (5 MB). Larger responses are rejected instead of
/// truncating so previously cached good events stay intact.
const MAX_ICS_DOWNLOAD_BYTES: usize = 5 * 1024 * 1024;
/// Maximum HTTP redirect hops allowed while fetching a calendar `.ics` feed.
const MAX_ICS_REDIRECTS: usize = 5;

/// Validates a redirect hop for `.ics` downloads: checks hop limit and runs `sanitize_ics_url`.
fn validate_ics_redirect(next_url: &str, hops_so_far: usize) -> bool {
    hops_so_far < MAX_ICS_REDIRECTS && sanitize_ics_url(next_url).is_some()
}

/// Reads up to `max_bytes` from `reader`. Returns `None` if the stream exceeds `max_bytes`
/// or is not valid UTF-8, without buffering unbounded data in memory.
fn read_bounded_utf8<R: std::io::Read>(reader: R, max_bytes: usize) -> Option<String> {
    use std::io::Read as _;
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    reader.take(limit).read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

#[cfg(not(test))]
fn fetch_ics_events(url: &str) -> Option<Vec<IcsEvent>> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if !validate_ics_redirect(attempt.url().as_str(), attempt.previous().len()) {
            attempt.error("redirección de calendario no permitida")
        } else {
            attempt.follow()
        }
    });
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(policy)
        .build()
        .ok()?;
    let resp = client.get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let text = read_bounded_utf8(resp, MAX_ICS_DOWNLOAD_BYTES)?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut tz_cache = system::TzCache::new();
    Some(pixel_core::island::widgets::parse_ics_upcoming_with_tz(
        &text,
        now_unix,
        |dt, tz| tz_cache.civil_to_unix(dt, tz),
    ))
}

/// Whether a widget asks the network now and then (and so needs the 30 s timer).
fn is_net_widget(kind: WidgetKind) -> bool {
    matches!(
        kind,
        WidgetKind::Ping
            | WidgetKind::Currency
            | WidgetKind::Sites
            | WidgetKind::Date
            | WidgetKind::Ticker
    )
}

/// The toast key of a price alert: one per symbol, so two alerts of different
/// symbols in a row do not replace each other and one symbol's repeat does.
fn alert_key(symbol: &str) -> u32 {
    let hash = symbol.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    KEY_POMODORO + 0x1000 + hash % 0x800
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;

    #[test]
    fn a_prices_widget_keeps_the_net_timer_running_and_alerts_have_a_key_per_symbol() {
        assert!(
            is_net_widget(WidgetKind::Ticker),
            "sin esto los precios no se actualizan"
        );
        assert!(!is_net_widget(WidgetKind::Timer) && !is_net_widget(WidgetKind::Calculator));
        let (btc, eth) = (alert_key("BTC-USD"), alert_key("ETH-USD"));
        assert_ne!(btc, eth);
        assert_eq!(btc, alert_key("BTC-USD"));
        assert!((KEY_POMODORO + 0x1000..KEY_POMODORO + 0x1800).contains(&btc));
    }

    use pixel_config::IslandConfig;
    use pixel_core::island::{
        agents::AgentStore, clipboard::ClipboardStore, history::History, shelf::ShelfStore,
        tiles::TileStore,
    };
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    #[test]
    fn the_colorful_weather_has_a_colour_for_every_condition_and_none_without_data() {
        use crate::bar::weather::Condition;
        assert_eq!(weather_wash(None, true), None);
        let all = [
            Condition::Clear,
            Condition::Cloudy,
            Condition::Fog,
            Condition::Rain,
            Condition::Snow,
            Condition::Thunderstorm,
        ];
        for condition in all {
            assert!(weather_wash(Some(condition), true).is_some());
        }
        // The same sky looks different by day and by night.
        assert_ne!(
            weather_wash(Some(Condition::Clear), true),
            weather_wash(Some(Condition::Clear), false)
        );
    }

    #[test]
    fn the_desktop_clock_ticks_fast_only_for_what_moves() {
        assert_eq!(desktop_tick_ms(false, false), Some(30_000));
        assert_eq!(desktop_tick_ms(true, false), Some(1_000));
        assert_eq!(desktop_tick_ms(false, true), Some(1_000));
    }

    #[test]
    fn widgets_tab_renders_grid_reminders_and_active_timer_pill() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut shared = Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new()?,
            config: IslandConfig::default(),
            scale: 1.25,
            cover: Default::default(),
            history: History::new(),
            shelf: ShelfStore::default(),
            clipboard: ClipboardStore::default(),
            agents: AgentStore::default(),
            tiles: TileStore::default(),
            timer: None,
        };
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let mut widgets = Widgets::new();
        widgets.set_preview_data(true, 1497, &[4, 8, 6, 12, 9], &[52, 53, 54, 54, 55]);
        assert!(widgets.tab(cx.shared).is_some());
        assert!(
            widgets
                .render(400.0 * 1.25, CONTENT_HEIGHT * 1.25, &mut cx)?
                .is_some()
        );
        assert!(widgets.pill(40.0 * 1.25, &mut cx)?.is_some());

        widgets.set_reminders_open(true);
        assert!(
            widgets
                .render(400.0 * 1.25, CONTENT_HEIGHT * 1.25, &mut cx)?
                .is_some()
        );
        // Calculator interactive evaluation.
        widgets.calc_press("7");
        widgets.calc_press("×");
        widgets.calc_press("6");
        widgets.calc_press("=");
        assert_eq!(widgets.calc_result, "42");
        widgets.calc_press("C");
        assert_eq!(widgets.calc_result, "0");
        Ok(())
    }

    #[test]
    fn time_format_system_follows_windows_12h_clock_setting() {
        assert!(use_12h_with(TimeFormat::H12, false));
        assert!(!use_12h_with(TimeFormat::H24, true));
        assert!(use_12h_with(TimeFormat::System, true));
        assert!(!use_12h_with(TimeFormat::System, false));
    }

    #[test]
    fn sites_widget_parses_all_urls_and_reports_which_one_failed() {
        let sites = parse_watch_sites(
            "example.com, https://rust-lang.org\njavascript:alert(1) example.com api.test.dev",
        );
        assert_eq!(
            sites,
            vec![
                ("example.com".into(), "https://example.com".into()),
                ("rust-lang.org".into(), "https://rust-lang.org".into()),
                ("api.test.dev".into(), "https://api.test.dev".into()),
            ]
        );

        assert_eq!(summarize_site_checks(&[]), ("–".into(), true));
        assert_eq!(
            summarize_site_checks(&[SiteCheck {
                label: "example.com".into(),
                ok: true,
                status: "200 · 32 ms".into(),
            }]),
            ("200 · 32 ms".into(), true)
        );
        assert_eq!(
            summarize_site_checks(&[
                SiteCheck {
                    label: "a.com".into(),
                    ok: true,
                    status: "200 · 20 ms".into(),
                },
                SiteCheck {
                    label: "b.com".into(),
                    ok: true,
                    status: "200 · 40 ms".into(),
                },
            ]),
            ("2/2 OK".into(), true)
        );
        assert_eq!(
            summarize_site_checks(&[
                SiteCheck {
                    label: "ok.com".into(),
                    ok: true,
                    status: "200 · 20 ms".into(),
                },
                SiteCheck {
                    label: "caida.test".into(),
                    ok: false,
                    status: "Sin conexión".into(),
                },
            ]),
            ("1/2 · caida.test".into(), false)
        );
    }

    #[test]
    fn todos_done_and_calc_state_persist_and_restore_without_touching_other_settings() -> Result<()>
    {
        let dir = std::env::temp_dir().join(format!("pixel-widgets-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let mut cfg = pixel_config::Config::default();
        cfg.island.widgets.focus_minutes = 40;
        cfg.island.widgets.todos = vec![
            pixel_config::TodoItem {
                text: "Tarea 1".into(),
                done: false,
            },
            pixel_config::TodoItem {
                text: "Tarea 2".into(),
                done: false,
            },
        ];
        pixel_config::save(&path, &cfg)?;

        persist_todo_toggle(&path, 0, "Tarea 1", true)?;
        persist_calc_state(&path, "7*6", "42")?;

        let loaded = pixel_config::load(&path)?.ok_or_else(|| anyhow::anyhow!("config missing"))?;
        assert_eq!(loaded.island.widgets.focus_minutes, 40);
        assert!(loaded.island.widgets.todos[0].done);
        assert!(!loaded.island.widgets.todos[1].done);
        assert_eq!(loaded.island.widgets.calc_line, "7*6");
        assert_eq!(loaded.island.widgets.calc_answer, "42");

        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut shared = Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new()?,
            config: loaded.island,
            scale: 1.0,
            cover: Default::default(),
            history: History::new(),
            shelf: ShelfStore::default(),
            clipboard: ClipboardStore::default(),
            agents: AgentStore::default(),
            tiles: TileStore::default(),
            timer: None,
        };
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let mut restored = Widgets::new();
        restored.start(&mut cx)?;
        assert_eq!(restored.calc_expr, "7*6");
        assert_eq!(restored.calc_result, "42");
        assert_eq!(restored.local_todos_done, vec![true, false]);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn calendar_cache_preserves_events_on_error_retries_and_invalidates_url() {
        let mut cache = CalendarCache::default();
        let t0 = Instant::now();
        let ev1 = vec![IcsEvent {
            summary: "Daily".into(),
            start_unix: 100,
            end_unix: 200,
            all_day: false,
        }];

        // First fetch starts and succeeds.
        let Some((u1, g1)) = cache.begin_fetch("https://example.com/a.ics", t0) else {
            panic!("first fetch should start");
        };
        assert_eq!(u1, "https://example.com/a.ics");
        assert!(cache.begin_fetch("https://example.com/a.ics", t0).is_none());
        assert!(cache.finish_fetch(g1, Some(ev1.clone()), t0 + Duration::from_secs(1)));
        assert_eq!(cache.events, ev1);

        // Within 20 min cooldown, no new fetch starts.
        assert!(
            cache
                .begin_fetch("https://example.com/a.ics", t0 + Duration::from_secs(1_199))
                .is_none()
        );

        // After 20 min, fetch starts; if it fails, good events stay and retry is allowed in 2 min.
        let Some((_, g2)) =
            cache.begin_fetch("https://example.com/a.ics", t0 + Duration::from_secs(1_201))
        else {
            panic!("should refresh after 20 min");
        };
        let t_fail = t0 + Duration::from_secs(1_202);
        assert!(!cache.finish_fetch(g2, None, t_fail));
        assert_eq!(cache.events, ev1, "good events must be preserved on error");
        assert!(
            cache
                .begin_fetch(
                    "https://example.com/a.ics",
                    t_fail + Duration::from_secs(119)
                )
                .is_none()
        );
        let Some((_, g3)) = cache.begin_fetch(
            "https://example.com/a.ics",
            t_fail + Duration::from_secs(120),
        ) else {
            panic!("should retry after 2 min on failure");
        };

        // Changing URL immediately clears events and bumps generation.
        let Some((u_new, g4)) = cache.begin_fetch(
            "https://example.com/b.ics",
            t_fail + Duration::from_secs(121),
        ) else {
            panic!("changing URL must fetch immediately");
        };
        assert_eq!(u_new, "https://example.com/b.ics");
        assert!(cache.events.is_empty());

        // Late response from old URL (g3) is discarded.
        assert!(!cache.finish_fetch(g3, Some(ev1.clone()), t_fail + Duration::from_secs(122)));
        assert!(cache.events.is_empty());

        // Fresh response from new URL (g4) is accepted.
        let ev2 = vec![IcsEvent {
            summary: "Nueva".into(),
            start_unix: 300,
            end_unix: 400,
            all_day: false,
        }];
        assert!(cache.finish_fetch(g4, Some(ev2.clone()), t_fail + Duration::from_secs(123)));
        assert_eq!(cache.events, ev2);

        // Clearing URL empties cached events.
        assert!(cache.sync_url("").is_none());
        assert!(cache.events.is_empty());
    }

    #[test]
    fn site_check_flag_is_per_module_and_releases_on_panic() {
        use std::sync::atomic::Ordering;
        let a = Widgets::new();
        let b = Widgets::new();
        assert!(!a.checking_sites.swap(true, Ordering::AcqRel));
        // Module B is not blocked by module A.
        assert!(!b.checking_sites.swap(true, Ordering::AcqRel));

        let flag = std::sync::Arc::clone(&a.checking_sites);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = AtomicFlagGuard(flag);
            panic!("simulated worker panic");
        }));
        assert!(panicked.is_err());
        assert!(!a.checking_sites.load(Ordering::Acquire));

        assert!(should_retry_head_with_get(405));
        assert!(should_retry_head_with_get(501));
        assert!(!should_retry_head_with_get(200));
        assert!(!should_retry_head_with_get(404));
        assert!(!should_retry_head_with_get(500));
    }

    #[test]
    fn todo_save_failure_reverts_and_toasts_unless_superseded_by_newer_click() -> Result<()> {
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        };
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut config = IslandConfig::default();
        config.widgets.todos = vec![pixel_config::TodoItem {
            text: "Comprar pan".into(),
            done: true,
        }];
        let mut shared = Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new()?,
            config,
            scale: 1.0,
            cover: Default::default(),
            history: History::new(),
            shelf: ShelfStore::default(),
            clipboard: ClipboardStore::default(),
            agents: AgentStore::default(),
            tiles: TileStore::default(),
            timer: None,
        };
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let mut widgets = Widgets::new();
        widgets.local_todos_done = vec![true];
        widgets.todo_toggle_seq = 1;
        widgets.todo_last_seq.insert((0, "Comprar pan".into()), 1);

        // Stale failure (seq 0) when latest click is seq 1 -> ignored, mark stays true.
        widgets.apply_todo_save_failure(
            crate::island::persist::TodoSaveFailure {
                index: 0,
                text: "Comprar pan".into(),
                failed_done: true,
                saved_done: false,
                seq: 0,
            },
            &mut cx,
        );
        assert!(widgets.local_todos_done[0]);
        assert!(cx.shared.config.widgets.todos[0].done);
        assert!(cx.effects.is_empty());

        // Matching failure (seq 1) -> mark reverts to false and a brief toast is emitted.
        widgets.apply_todo_save_failure(
            crate::island::persist::TodoSaveFailure {
                index: 0,
                text: "Comprar pan".into(),
                failed_done: true,
                saved_done: false,
                seq: 1,
            },
            &mut cx,
        );
        assert!(!widgets.local_todos_done[0]);
        assert!(!cx.shared.config.widgets.todos[0].done);
        assert!(
            cx.effects
                .iter()
                .any(|e| matches!(e, Effect::Toast(t) if t.key == KEY_TODO_SAVE_FAILED)),
            "expected brief failure toast"
        );
        Ok(())
    }

    #[test]
    fn ics_download_enforces_size_limit_and_validates_redirects() {
        // Bounded reader accepts payloads up to the limit and rejects oversized ones.
        let ok = read_bounded_utf8(std::io::Cursor::new(b"BEGIN:VCALENDAR"), 64);
        assert_eq!(ok.as_deref(), Some("BEGIN:VCALENDAR"));
        let exact = read_bounded_utf8(std::io::Cursor::new(vec![b'a'; 32]), 32);
        assert_eq!(exact.as_deref().map(str::len), Some(32));
        let too_big = read_bounded_utf8(std::io::Cursor::new(vec![b'a'; 33]), 32);
        assert!(too_big.is_none(), "oversized stream must return None");

        // Redirect validation checks both hop count and sanitize_ics_url.
        assert!(validate_ics_redirect(
            "https://calendar.example.com/feed.ics",
            0
        ));
        assert!(validate_ics_redirect(
            "https://calendar.example.com/feed.ics",
            MAX_ICS_REDIRECTS - 1
        ));
        assert!(!validate_ics_redirect(
            "https://calendar.example.com/feed.ics",
            MAX_ICS_REDIRECTS
        ));
        assert!(!validate_ics_redirect("http://127.0.0.1/secret.ics", 0));
        assert!(!validate_ics_redirect("http://192.168.1.10/local.ics", 1));
        assert!(!validate_ics_redirect("file:///C:/Windows/win.ini", 0));
    }
}
