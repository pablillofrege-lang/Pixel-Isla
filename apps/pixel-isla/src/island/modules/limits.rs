//! AI limits module for the island: the quota tab and the 95 % toast.

use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Local};
use pixel_core::island::toast::PRIORITY_ALERT;
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
    },
};

use super::notifications::{paint_message, scrolled};
use crate::{
    alerts::AlertTracker,
    gfx::{Canvas, Gfx, TextStyle},
    island::{
        face::painted,
        ids::{KEY_AI, MSG_USAGE, TIMER_USAGE},
        module::{
            Cx, Effect, Icon, Module, Part, Seen, Shared, TabId, TabInfo, Toast, ToastSize, Zone,
        },
    },
    strings::{self, Strings},
    usage::{
        self, ActiveProviders, Level, Monitor, Provider, ProviderUsage, Refresh, Snapshot, State,
    },
};

const GLYPH: char = '\u{E9D9}';
/// Height of the tab content, in DIP.
const CONTENT_HEIGHT: f32 = 199.0;
/// What the lines may take: the rest keeps the last one off the edge. It is
/// three clients with two quotas each.
const LINES_HEIGHT: f32 = CONTENT_HEIGHT - 7.0;
const HEADER_ROW: f32 = 24.0;
const WINDOW_ROW: f32 = 20.0;
/// The one of the music card, so that nothing jumps between tabs.
const MARGIN: f32 = 22.0;
/// Columns of a quota, after its title.
const TRACK_X: f32 = MARGIN + 48.0;
const PERCENT_X: f32 = MARGIN + 206.0;
const PERCENT_WIDTH: f32 = 40.0;
/// The reset time ends at the right margin and never starts before this.
const RESET_X: f32 = MARGIN + 252.0;
/// The scroll hint: a thin track at the right edge, clear of the reset times.
const HINT_RIGHT: f32 = 9.0;
const HINT_WIDTH: f32 = 3.0;
const THUMB_MIN: f32 = 16.0;
const ALERT_MS: u32 = 8_000;

fn white(alpha: u8) -> Color {
    crate::gfx::ui_text_alpha(alpha)
}

/// The providers to list and to watch: the bar's rule, so OpenCode and Z.ai
/// only count with real quota windows and not for having their process open.
fn rows(snapshot: &Snapshot, active: ActiveProviders) -> Vec<Provider> {
    let visible = snapshot.visible_providers(active);
    Provider::ALL
        .into_iter()
        .filter(|provider| visible.has(*provider))
        .collect()
}

/// White, amber from 80 % and red from 95 %.
fn bar_colour(percent: u8) -> (u8, u8, u8) {
    match usage::level(percent) {
        Level::Normal => (255, 255, 255),
        Level::Warn => (255, 159, 10),
        Level::Critical => (255, 69, 58),
    }
}

/// The providers that just crossed 95 % in this reading, once per climb.
fn alerts(
    tracker: &mut AlertTracker,
    snapshot: &Snapshot,
    active: ActiveProviders,
) -> Vec<Provider> {
    tracker.observe(snapshot, snapshot.visible_providers(active))
}

fn alert_icon(provider: Provider) -> Icon {
    match usage::logo(provider) {
        Some(logo) => Icon::Image(Arc::new(logo.clone())),
        None => Icon::Glyph(GLYPH),
    }
}

fn alert_toast(provider: Provider, usage: &ProviderUsage, now: DateTime<Local>) -> Toast {
    Toast {
        key: KEY_AI + provider as u32,
        priority: PRIORITY_ALERT,
        duration_ms: ALERT_MS,
        size: ToastSize::Notice,
        icon: alert_icon(provider),
        title: provider.name().to_owned(),
        body: usage::alert_text(provider, usage, now),
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Limits),
        log: true,
    }
}

/// One line of the tab.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    Header(Provider),
    Window {
        title: String,
        percent: u8,
        reset: Option<String>,
    },
    Note(&'static str),
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Self::Header(_) => HEADER_ROW,
            Self::Window { .. } | Self::Note(_) => WINDOW_ROW,
        }
    }
}

fn state_note(provider: Provider, state: State, text: &Strings) -> &'static str {
    match state {
        State::Loading => text.usage_loading,
        State::SignIn if provider == Provider::Claude => text.usage_claude_sign_in,
        State::SignIn => text.usage_sign_in,
        State::Ready | State::Unavailable => text.usage_unavailable,
    }
}

fn lines(snapshot: &Snapshot, providers: &[Provider], text: &Strings) -> Vec<Line> {
    let mut lines = Vec::new();
    for &provider in providers {
        let usage = snapshot.get(provider);
        lines.push(Line::Header(provider));
        if usage.state == State::Ready && !usage.windows.is_empty() {
            for window in &usage.windows {
                lines.push(Line::Window {
                    title: window.title(),
                    percent: window.used_percent,
                    reset: window.reset_text(),
                });
            }
        } else {
            lines.push(Line::Note(state_note(provider, usage.state, text)));
        }
    }
    lines
}

/// How many lines, from `first`, fit in `height` DIP.
fn fitting(lines: &[Line], first: usize, height: f32) -> usize {
    let mut used = 0.0;
    let mut count = 0;
    for line in lines.iter().skip(first) {
        used += line.height();
        if used > height {
            break;
        }
        count += 1;
    }
    count
}

/// The largest offset that still leaves no blank space under the last line.
fn last_offset(lines: &[Line], height: f32) -> usize {
    (0..lines.len())
        .find(|&first| first + fitting(lines, first, height) >= lines.len())
        .unwrap_or(0)
}

/// Where the scroll hint's thumb starts and how long it is, in DIP along a
/// track of `height`; `None` when every line fits and there is nothing to scroll.
fn thumb(lines: &[Line], offset: usize, height: f32) -> Option<(f32, f32)> {
    if last_offset(lines, height) == 0 {
        return None;
    }
    let total: f32 = lines.iter().map(Line::height).sum();
    let before: f32 = lines.iter().take(offset).map(Line::height).sum();
    let shown: f32 = lines
        .iter()
        .skip(offset)
        .take(fitting(lines, offset, height))
        .map(Line::height)
        .sum();
    let length = (height * shown / total).clamp(THUMB_MIN.min(height), height);
    let start = (height * before / total).min(height - length);
    Some((start, length))
}

fn colour((r, g, b): (u8, u8, u8)) -> Color {
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

/// Everything drawn on the tab, in px.
struct Page<'a> {
    width: f32,
    height: f32,
    scale: f32,
    lines: &'a [Line],
    offset: usize,
    text: &'a Strings,
}

/// The tab drawn at its exact size: stretching the surface to the visual would
/// blur the text at a fractional scale.
fn visual(gfx: &Gfx, page: &Page<'_>) -> Result<ContainerVisual> {
    painted(gfx, page.width, page.height, |c| paint(c, page))
}

fn paint(c: &Canvas<'_>, page: &Page<'_>) -> Result<()> {
    let Page {
        width,
        height,
        scale,
        ..
    } = *page;
    if page.lines.is_empty() {
        return paint_message(
            c,
            width,
            height,
            scale,
            false,
            page.text.island_limits_empty,
            "",
        );
    }
    let name_style = TextStyle {
        size: 13.0 * scale,
        bold: true,
        mono: false,
        color: white(255),
    };
    let title_style = TextStyle {
        size: 11.0 * scale,
        bold: false,
        mono: false,
        color: white(179),
    };
    let percent_style = TextStyle {
        size: 11.0 * scale,
        bold: true,
        mono: false,
        color: white(255),
    };
    let note_style = TextStyle {
        size: 12.0 * scale,
        bold: false,
        mono: false,
        color: white(153),
    };
    let reset_style = TextStyle {
        size: 11.0 * scale,
        bold: false,
        mono: false,
        color: white(128),
    };
    let count = fitting(page.lines, page.offset, LINES_HEIGHT);
    let mut y = 0.0;
    for line in page.lines.iter().skip(page.offset).take(count) {
        let top = y * scale;
        match line {
            Line::Header(provider) => {
                if let Some(logo) = usage::logo(*provider) {
                    c.image(
                        logo,
                        MARGIN * scale,
                        top + 5.0 * scale,
                        14.0 * scale,
                        14.0 * scale,
                        3.0 * scale,
                    )?;
                }
                c.text(
                    provider.name(),
                    name_style,
                    (MARGIN + 22.0) * scale,
                    top + 3.0 * scale,
                    (width - (2.0 * MARGIN + 22.0) * scale).max(1.0),
                )?;
            }
            Line::Window {
                title,
                percent,
                reset,
            } => {
                c.text(
                    title,
                    title_style,
                    MARGIN * scale,
                    top + 2.0 * scale,
                    44.0 * scale,
                )?;
                let (track_x, track_width, track_height) =
                    (TRACK_X * scale, 150.0 * scale, 4.0 * scale);
                let track_y = top + 8.0 * scale;
                c.fill_rounded(
                    track_x,
                    track_y,
                    track_width,
                    track_height,
                    track_height / 2.0,
                    white(46),
                )?;
                let filled = track_width * f32::from((*percent).min(100)) / 100.0;
                if filled > 0.0 {
                    c.fill_rounded(
                        track_x,
                        track_y,
                        filled,
                        track_height,
                        (track_height / 2.0).min(filled / 2.0),
                        colour(bar_colour(*percent)),
                    )?;
                }
                c.text(
                    &format!("{percent} %"),
                    percent_style,
                    PERCENT_X * scale,
                    top + 2.0 * scale,
                    PERCENT_WIDTH * scale,
                )?;
                if let Some(reset) = reset {
                    let room = width - (MARGIN + RESET_X) * scale;
                    let (reset_width, _) = c.measure(reset, reset_style, room.max(1.0))?;
                    c.text(
                        reset,
                        reset_style,
                        width - MARGIN * scale - reset_width,
                        top + 2.0 * scale,
                        room.max(1.0),
                    )?;
                }
            }
            Line::Note(note) => {
                c.text(
                    note,
                    note_style,
                    MARGIN * scale,
                    top + 2.0 * scale,
                    (width - 2.0 * MARGIN * scale).max(1.0),
                )?;
            }
        }
        y += line.height();
    }
    // With four or more clients the list scrolls: say so, and where it is.
    if let Some((start, length)) = thumb(page.lines, page.offset, LINES_HEIGHT) {
        let x = width - (HINT_RIGHT + HINT_WIDTH) * scale;
        let (bar, round) = (HINT_WIDTH * scale, HINT_WIDTH * scale / 2.0);
        c.fill_rounded(x, 0.0, bar, LINES_HEIGHT * scale, round, white(31))?;
        c.fill_rounded(x, start * scale, bar, length * scale, round, white(115))?;
    }
    Ok(())
}

pub struct Limits {
    monitor: Option<Monitor>,
    /// The clients running at the last reading or opening: listing the
    /// processes takes a system snapshot, which a render must not do.
    active: ActiveProviders,
    tracker: AlertTracker,
    /// Window the usage timer belongs to.
    timer_window: Option<windows::Win32::Foundation::HWND>,
    /// Index of the first line shown.
    offset: usize,
    /// Number of lines of the last render, and how many show at once at the end.
    total: usize,
    visible: usize,
}

impl Limits {
    pub fn new() -> Self {
        Self {
            monitor: None,
            active: ActiveProviders::default(),
            tracker: AlertTracker::default(),
            timer_window: None,
            offset: 0,
            total: 0,
            visible: 0,
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Limits {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        let hwnd = cx.shared.hwnd;
        let mut monitor = Monitor::new(hwnd.0 as isize, MSG_USAGE);
        monitor.refresh(Refresh::Scheduled);
        let delay = monitor.next_scheduled_ms();
        self.monitor = Some(monitor);
        self.active = usage::active_providers();
        // SAFETY: Timer aligned to the shared monitor cadence; `Drop` kills it.
        if unsafe { SetTimer(Some(hwnd), TIMER_USAGE, delay, None) } != 0 {
            self.timer_window = Some(hwnd);
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        let Some(monitor) = self.monitor.as_mut() else {
            return Ok(());
        };
        if msg == WM_TIMER && w.0 == TIMER_USAGE {
            // Shared `Scheduled` cadence: island and bar share one 5-minute clock
            // in `usage::Monitor`, avoiding duplicate reads when both are enabled.
            monitor.refresh(Refresh::Scheduled);
            let delay = monitor.next_scheduled_ms();
            if let Some(hwnd) = self.timer_window {
                // SAFETY: Re-arms the island's own usage timer to the next shared deadline.
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_USAGE, delay, None);
                }
            }
        } else if msg == MSG_USAGE {
            let delay = monitor.next_scheduled_ms();
            if let Some(hwnd) = self.timer_window {
                // SAFETY: Aligns the timer after any manual/reveal refresh.
                unsafe {
                    let _ = SetTimer(Some(hwnd), TIMER_USAGE, delay, None);
                }
            }
            let snapshot = monitor.snapshot();
            let now = Local::now();
            self.active = usage::active_providers();
            for provider in alerts(&mut self.tracker, &snapshot, self.active) {
                cx.effects.push(Effect::Toast(alert_toast(
                    provider,
                    snapshot.get(provider),
                    now,
                )));
            }
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Limits)));
        }
        Ok(())
    }

    fn tab(&self, _shared: &Shared) -> Option<TabInfo> {
        Some(TabInfo {
            id: TabId::Limits,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let width = width.max(1.0);
        let height = height.max(1.0);
        let scale = cx.shared.scale.max(0.01);
        let snapshot = self
            .monitor
            .as_ref()
            .map(Monitor::snapshot)
            .unwrap_or_default();
        let text = strings::text();
        let lines = lines(&snapshot, &rows(&snapshot, self.active), text);
        let last = last_offset(&lines, LINES_HEIGHT);
        self.offset = self.offset.min(last);
        self.total = lines.len();
        self.visible = lines.len() - last;
        let page = Page {
            width,
            height,
            scale,
            lines: &lines,
            offset: self.offset,
            text,
        };
        visual(&cx.shared.gfx, &page).map(Some)
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        if seen.card {
            self.active = usage::active_providers();
            if let Some(monitor) = self.monitor.as_mut() {
                monitor.refresh(Refresh::Reveal);
            }
        } else {
            self.offset = 0;
        }
        Ok(())
    }

    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        if !matches!(zone, Zone::Card { .. }) {
            return Ok(false);
        }
        let next = scrolled(self.offset, notches, self.total, self.visible);
        if next == self.offset {
            return Ok(false);
        }
        self.offset = next;
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Limits)));
        Ok(true)
    }
}

impl Drop for Limits {
    fn drop(&mut self) {
        if let Some(hwnd) = self.timer_window.take() {
            // SAFETY: Kills the timer this module set on the same window.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_USAGE) };
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use pixel_config::{IslandConfig, Language};
    use pixel_core::island::history::History;
    use windows::{
        System::DispatcherQueueController,
        UI::Composition::{CompositionStretch, CompositionSurfaceBrush, SpriteVisual},
        Win32::{
            Foundation::HWND,
            System::WinRT::{
                CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
            },
        },
        core::Interface,
    };

    use super::*;
    use crate::{strings::text_in, usage::Window};

    fn window(minutes: i64, percent: u8) -> Window {
        Window {
            label: None,
            minutes,
            used_percent: percent,
            resets_at: None,
        }
    }

    fn reading(state: State, windows: Vec<Window>) -> ProviderUsage {
        ProviderUsage {
            state,
            windows,
            fetched_at: None,
        }
    }

    fn snapshot_of(readings: &[(Provider, ProviderUsage)]) -> Snapshot {
        let mut snapshot = Snapshot::default();
        for (provider, usage) in readings {
            snapshot.providers[*provider as usize] = usage.clone();
        }
        snapshot
    }

    fn active(providers: &[Provider]) -> ActiveProviders {
        let mut active = ActiveProviders::default();
        for provider in providers {
            active.0[*provider as usize] = true;
        }
        active
    }

    #[test]
    fn rows_list_only_active_providers() {
        let ready = || reading(State::Ready, vec![window(300, 10)]);
        let snapshot = snapshot_of(&[
            (Provider::Claude, ready()),
            (Provider::Codex, ready()),
            (Provider::Gemini, ready()),
        ]);
        assert_eq!(
            rows(&snapshot, active(&[Provider::Codex, Provider::Claude])),
            [Provider::Claude, Provider::Codex]
        );
        assert!(rows(&snapshot, ActiveProviders::default()).is_empty());
    }

    #[test]
    fn a_running_client_without_quotas_has_no_row() {
        let both = active(&[Provider::OpenCode, Provider::Zai]);
        assert!(rows(&Snapshot::default(), both).is_empty());
        let with_quota = snapshot_of(&[(
            Provider::OpenCode,
            reading(State::Ready, vec![window(300, 40)]),
        )]);
        assert_eq!(rows(&with_quota, both), [Provider::OpenCode]);
    }

    #[test]
    fn the_bar_colour_follows_the_level() {
        assert_eq!(bar_colour(0), (255, 255, 255));
        assert_eq!(bar_colour(79), (255, 255, 255));
        assert_eq!(bar_colour(80), (255, 159, 10));
        assert_eq!(bar_colour(94), (255, 159, 10));
        assert_eq!(bar_colour(95), (255, 69, 58));
        assert_eq!(bar_colour(255), (255, 69, 58));
    }

    #[test]
    fn an_alert_is_announced_once_per_climb() {
        let mut tracker = AlertTracker::default();
        let both = active(&[Provider::Claude]);
        let at = |percent| {
            snapshot_of(&[(
                Provider::Claude,
                reading(State::Ready, vec![window(300, percent)]),
            )])
        };
        assert_eq!(alerts(&mut tracker, &at(96), both), [Provider::Claude]);
        assert!(alerts(&mut tracker, &at(97), both).is_empty());
        assert!(alerts(&mut tracker, &at(50), both).is_empty());
        assert_eq!(alerts(&mut tracker, &at(95), both), [Provider::Claude]);
    }

    #[test]
    fn a_provider_without_quotas_never_alerts() {
        let mut tracker = AlertTracker::default();
        let snapshot = snapshot_of(&[(Provider::Zai, reading(State::Ready, Vec::new()))]);
        assert!(alerts(&mut tracker, &snapshot, active(&[Provider::Zai])).is_empty());
    }

    #[test]
    fn an_alert_toast_carries_the_provider_and_opens_its_tab() -> Result<()> {
        let usage = reading(State::Ready, vec![window(300, 97)]);
        let now = Local
            .with_ymd_and_hms(2026, 12, 17, 12, 0, 0)
            .single()
            .ok_or_else(|| anyhow::anyhow!("fecha inválida"))?;
        let toast = alert_toast(Provider::Codex, &usage, now);
        assert_eq!(toast.key, KEY_AI + Provider::Codex as u32);
        assert_eq!(
            (toast.priority, toast.duration_ms, toast.log),
            (PRIORITY_ALERT, 8000, true)
        );
        assert!(matches!(toast.size, ToastSize::Notice));
        assert_eq!(toast.title, Provider::Codex.name());
        assert_eq!(toast.open_tab, Some(TabId::Limits));
        assert!(toast.body.contains("Codex"));
        Ok(())
    }

    #[test]
    fn alert_keys_differ_per_provider_and_stay_below_the_notice_keys() {
        let keys: Vec<u32> = Provider::ALL.iter().map(|p| KEY_AI + *p as u32).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len());
        assert!(keys.iter().all(|key| *key < 0x1000_0000));
    }

    #[test]
    fn lines_follow_the_state_of_each_provider() {
        let es = text_in(Language::Es);
        let snapshot = snapshot_of(&[
            (
                Provider::Claude,
                reading(State::Ready, vec![window(300, 10), window(10_080, 60)]),
            ),
            (Provider::Codex, reading(State::SignIn, Vec::new())),
        ]);
        let all = lines(&snapshot, &[Provider::Claude, Provider::Codex], es);
        assert_eq!(all.len(), 5);
        assert_eq!(all[0], Line::Header(Provider::Claude));
        assert!(matches!(&all[1], Line::Window { title, percent: 10, .. } if title == "5 h"));
        assert_eq!(all[3], Line::Header(Provider::Codex));
        assert_eq!(all[4], Line::Note(es.usage_sign_in));
        assert!(lines(&snapshot, &[], es).is_empty());
    }

    #[test]
    fn the_scroll_range_leaves_no_blank_space() {
        let mut many = Vec::new();
        for provider in [
            Provider::Claude,
            Provider::Codex,
            Provider::Gemini,
            Provider::Zai,
        ] {
            many.push(Line::Header(provider));
            many.push(Line::Note("a"));
            many.push(Line::Note("b"));
        }
        // Three clients, 3 × (24 + 20 + 20) = 192 DIP, fit whole; four do not.
        assert_eq!(fitting(&many[..9], 0, LINES_HEIGHT), 9);
        assert_eq!(last_offset(&many[..9], LINES_HEIGHT), 0);
        assert_eq!(fitting(&many, 0, LINES_HEIGHT), 9);
        let last = last_offset(&many, LINES_HEIGHT);
        assert_eq!(last, 3);
        assert_eq!(fitting(&many, last, LINES_HEIGHT), many.len() - last);
        assert_eq!(last_offset(&[], LINES_HEIGHT), 0);
    }

    #[test]
    fn the_scroll_hint_only_shows_when_the_list_scrolls() {
        let mut many = Vec::new();
        for provider in [
            Provider::Claude,
            Provider::Codex,
            Provider::Gemini,
            Provider::Zai,
        ] {
            many.push(Line::Header(provider));
            many.push(Line::Note("a"));
            many.push(Line::Note("b"));
        }
        // Three clients fit whole: no hint.
        assert_eq!(thumb(&many[..9], 0, LINES_HEIGHT), None);
        assert_eq!(thumb(&[], 0, LINES_HEIGHT), None);
        // Four: 9 of 12 lines (192 of 256 DIP) show, so the thumb takes 3/4.
        let (start, length) = thumb(&many, 0, LINES_HEIGHT).unwrap_or_default();
        assert_eq!(start, 0.0);
        assert!((length - LINES_HEIGHT * 0.75).abs() < 0.01);
        // At the end of the list the thumb touches the end of the track.
        let last = last_offset(&many, LINES_HEIGHT);
        let (start, length) = thumb(&many, last, LINES_HEIGHT).unwrap_or_default();
        assert!(length > 0.0);
        assert!((start + length - LINES_HEIGHT).abs() < 0.01);
    }

    fn queue_and_gfx() -> Result<(DispatcherQueueController, Gfx)> {
        // SAFETY: The options are initialized and only read during the call.
        let queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        Ok((queue, Gfx::new()?))
    }

    fn draw(lines: &[Line], offset: usize) -> Result<()> {
        let (_queue, gfx) = queue_and_gfx()?;
        draw_at(&gfx, lines, offset, 1.0)
    }

    /// Draws the tab at `scale` and checks the visual keeps its exact fractional
    /// size and does not stretch its surface (stretching blurs the text).
    fn draw_at(gfx: &Gfx, lines: &[Line], offset: usize, scale: f32) -> Result<()> {
        let (width, height) = (400.0 * scale, CONTENT_HEIGHT * scale);
        let page = Page {
            width,
            height,
            scale,
            lines,
            offset,
            text: text_in(Language::Es),
        };
        let visual = visual(gfx, &page)?;
        let size = visual.Size()?;
        assert_eq!((size.X, size.Y), (width, height));
        let sprite: SpriteVisual = visual.cast()?;
        let brush: CompositionSurfaceBrush = sprite.Brush()?.cast()?;
        assert_eq!(brush.Stretch()?, CompositionStretch::None);
        Ok(())
    }

    #[test]
    fn a_fractional_scale_draws_at_its_exact_size() -> Result<()> {
        let (_queue, gfx) = queue_and_gfx()?;
        let lines = [Line::Header(Provider::Claude), Line::Note("x")];
        draw_at(&gfx, &lines, 0, 1.59)?;
        draw_at(&gfx, &lines, 0, 1.25)
    }

    #[test]
    fn a_render_uses_the_stored_clients_and_does_not_list_processes() -> Result<()> {
        // No Claude process runs in the tests: the row can only come from the
        // value the module keeps, so a render that listed processes again
        // (on every wheel notch) would draw nothing.
        let (_queue, gfx) = queue_and_gfx()?;
        let mut shared = Shared {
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
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let mut limits = Limits::new();
        limits.active = active(&[Provider::Claude]);
        assert!(limits.render(400.0, CONTENT_HEIGHT, &mut cx)?.is_some());
        assert_eq!(limits.total, 2);
        limits.active = ActiveProviders::default();
        limits.render(400.0, CONTENT_HEIGHT, &mut cx)?;
        assert_eq!(limits.total, 0);
        Ok(())
    }

    #[test]
    fn the_limits_rows_render() -> Result<()> {
        let es = text_in(Language::Es);
        let ready = |percents: [u8; 2]| {
            reading(
                State::Ready,
                vec![window(300, percents[0]), window(10_080, percents[1])],
            )
        };
        let snapshot = snapshot_of(&[
            (Provider::Claude, ready([42, 96])),
            (Provider::Codex, ready([0, 130])),
        ]);
        let two = lines(&snapshot, &[Provider::Claude, Provider::Codex], es);
        draw(&two, 0)?;
        draw(&two, 3)?;
        // Four clients: the list scrolls and the hint is drawn.
        let four = lines(
            &snapshot_of(&[
                (Provider::Claude, ready([42, 96])),
                (Provider::Codex, ready([0, 130])),
                (Provider::Gemini, ready([10, 20])),
                (Provider::Zai, ready([30, 40])),
            ]),
            &[
                Provider::Claude,
                Provider::Codex,
                Provider::Gemini,
                Provider::Zai,
            ],
            es,
        );
        assert!(thumb(&four, 0, LINES_HEIGHT).is_some());
        draw(&four, 0)?;
        draw(&four, last_offset(&four, LINES_HEIGHT))?;
        draw(&[], 0)?;
        draw(
            &[
                Line::Header(Provider::Zai),
                Line::Note("x"),
                Line::Window {
                    title: "t".repeat(500),
                    percent: 100,
                    reset: Some("r".repeat(500)),
                },
            ],
            0,
        )
    }
}
