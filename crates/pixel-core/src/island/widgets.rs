//! Pure state and calculations for island widgets (Pomodoro timer, ICS calendar,
//! calculator, countdown, progress bars, world clock, moon phase, formatting).

use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PomodoroPhase {
    Focus,
    Break,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PomodoroState {
    pub focus_minutes: u32,
    pub break_minutes: u32,
    pub phase: PomodoroPhase,
    pub remaining_secs: u32,
    pub running: bool,
}

impl PomodoroState {
    #[must_use]
    pub fn new(focus_minutes: u32, break_minutes: u32) -> Self {
        let focus = focus_minutes.clamp(1, 120);
        let brk = break_minutes.clamp(1, 60);
        Self {
            focus_minutes: focus,
            break_minutes: brk,
            phase: PomodoroPhase::Focus,
            remaining_secs: focus * 60,
            running: false,
        }
    }

    pub fn toggle(&mut self) {
        self.running = !self.running;
    }

    pub fn reset(&mut self) {
        self.running = false;
        self.phase = PomodoroPhase::Focus;
        self.remaining_secs = self.focus_minutes * 60;
    }

    pub fn adjust_minutes(&mut self, delta: i32) {
        if self.running {
            return;
        }
        let next = (i32::try_from(self.focus_minutes).unwrap_or(25) + delta).clamp(1, 120) as u32;
        self.focus_minutes = next;
        if self.phase == PomodoroPhase::Focus {
            self.remaining_secs = next * 60;
        }
    }

    /// Advances by `elapsed_secs`. Returns `true` if a phase just finished.
    pub fn tick(&mut self, elapsed_secs: u32) -> bool {
        if !self.running || elapsed_secs == 0 {
            return false;
        }
        if elapsed_secs < self.remaining_secs {
            self.remaining_secs -= elapsed_secs;
            return false;
        }
        self.phase = match self.phase {
            PomodoroPhase::Focus => PomodoroPhase::Break,
            PomodoroPhase::Break => PomodoroPhase::Focus,
        };
        self.remaining_secs = self.phase_total_secs();
        true
    }

    #[must_use]
    pub fn phase_total_secs(&self) -> u32 {
        match self.phase {
            PomodoroPhase::Focus => self.focus_minutes * 60,
            PomodoroPhase::Break => self.break_minutes * 60,
        }
    }

    /// Progress from 0.0 (start) to 1.0 (done).
    #[must_use]
    pub fn progress(&self) -> f32 {
        let total = self.phase_total_secs().max(1);
        let elapsed = total.saturating_sub(self.remaining_secs);
        (elapsed as f32 / total as f32).clamp(0.0, 1.0)
    }

    #[must_use]
    pub fn formatted(&self) -> String {
        let mins = self.remaining_secs / 60;
        let secs = self.remaining_secs % 60;
        format!("{mins:02}:{secs:02}")
    }

    /// What the bar needs to draw this timer: `(focus, running, remaining, total)`.
    #[must_use]
    pub fn share(&self) -> (bool, bool, u32, u32) {
        (
            self.phase == PomodoroPhase::Focus,
            self.running,
            self.remaining_secs,
            self.phase_total_secs(),
        )
    }

    /// Whether the timer has started (running or paused mid-session).
    #[must_use]
    pub fn is_pristine(&self) -> bool {
        !self.is_active()
    }

    #[must_use]
    pub fn is_active(&self) -> bool {
        self.running
            || self.phase != PomodoroPhase::Focus
            || self.remaining_secs != self.focus_minutes * 60
    }
}

/// The place that means «where this PC is» (the Windows location service).
pub const HERE: &str = "@here";

/// The place the weather is asked for: where the PC is if the user asked for
/// that, else the city of the taskbar widget, else the island's place; empty
/// when none is set (then nothing is asked).
#[must_use]
pub fn weather_place(bar_city: &str, island_place: &str, use_my_location: bool) -> String {
    if use_my_location {
        return HERE.to_owned();
    }
    let (bar, island) = (bar_city.trim(), island_place.trim());
    if bar.is_empty() { island } else { bar }.to_owned()
}

/// A due reminder rings every this many seconds until it is answered.
pub const RING_EVERY_SECS: u32 = 12;
/// ...and gives up after this long.
pub const RING_MAX_SECS: u64 = 300;

/// Whether a reminder that just fell due makes a sound at all.
#[must_use]
pub fn rings_when_due(sound: pixel_config::ReminderSound) -> bool {
    sound != pixel_config::ReminderSound::Off
}

/// Whether a reminder that has been ringing for `ringing_secs` rings again:
/// only «until reply», only while unanswered, and not forever.
#[must_use]
pub fn rings_again(sound: pixel_config::ReminderSound, ringing_secs: u64, answered: bool) -> bool {
    sound == pixel_config::ReminderSound::UntilReply && !answered && ringing_secs < RING_MAX_SECS
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IcsEvent {
    pub summary: String,
    pub start_unix: u64,
    pub end_unix: u64,
    pub all_day: bool,
}

/// Wall-clock civil date and time parsed from an `.ics` timestamp before
/// converting from a time zone to Unix UTC seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CivilDateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// Converts a UTC civil date/time directly to Unix seconds.
#[must_use]
pub fn civil_utc_unix(dt: CivilDateTime) -> Option<u64> {
    if dt.hour > 23 || dt.minute > 59 || dt.second > 60 {
        return None;
    }
    let days = days_from_civil(dt.year, dt.month, dt.day)?;
    let secs = days * 86_400
        + i64::from(dt.hour) * 3600
        + i64::from(dt.minute) * 60
        + i64::from(dt.second.min(59));
    u64::try_from(secs).ok()
}

/// Strips surrounding quotes/whitespace and vendor prefixes like
/// `"/mozilla.org/20050126_1/Europe/Madrid"` while preserving original casing
/// (needed by ICU's `ucal_getWindowsTimeZoneID`).
#[must_use]
pub fn canonical_iana_tzid(tzid: &str) -> &str {
    let trimmed = tzid.trim().trim_matches('"');
    let lower = trimmed.to_ascii_lowercase();
    let idx = lower
        .find("europe/")
        .or_else(|| lower.find("america/"))
        .or_else(|| lower.find("asia/"))
        .or_else(|| lower.find("africa/"))
        .or_else(|| lower.find("australia/"))
        .or_else(|| lower.find("pacific/"))
        .or_else(|| lower.find("atlantic/"))
        .or_else(|| lower.find("indian/"))
        .or_else(|| lower.find("antarctica/"))
        .or_else(|| lower.find("arctic/"))
        .or_else(|| lower.find("etc/"));
    match idx {
        Some(i) if i < trimmed.len() && trimmed.is_char_boundary(i) => &trimmed[i..],
        _ => trimmed,
    }
}

/// Maps common IANA time zone identifiers (and world-clock city names) to
/// Windows Time Zone registry keys. Windows TZ names themselves pass through
/// directly when looked up on Windows.
#[must_use]
pub fn ics_tzid_to_windows_tz(tzid: &str) -> Option<&'static str> {
    let trimmed = tzid.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let canonical = canonical_iana_tzid(trimmed).to_ascii_lowercase();
    match canonical.as_str() {
        "utc" | "gmt" | "etc/utc" | "etc/gmt" | "etc/uct" | "z" => Some("UTC"),
        "europe/london" | "europe/lisbon" | "europe/dublin" | "atlantic/canary" => {
            Some("GMT Standard Time")
        }
        "europe/madrid" | "europe/paris" | "europe/brussels" | "europe/copenhagen" => {
            Some("Romance Standard Time")
        }
        "europe/berlin" | "europe/rome" | "europe/amsterdam" | "europe/zurich"
        | "europe/stockholm" | "europe/vienna" | "europe/oslo" | "europe/luxembourg" => {
            Some("W. Europe Standard Time")
        }
        "europe/warsaw" | "europe/prague" | "europe/budapest" => {
            Some("Central European Standard Time")
        }
        "europe/athens" | "europe/bucharest" | "europe/helsinki" | "europe/sofia" => {
            Some("GTB Standard Time")
        }
        "europe/istanbul" => Some("Turkey Standard Time"),
        "europe/moscow" => Some("Russian Standard Time"),
        "africa/cairo" => Some("Egypt Standard Time"),
        "africa/johannesburg" => Some("South Africa Standard Time"),
        "asia/dubai" => Some("Arabian Standard Time"),
        "asia/riyadh" => Some("Arab Standard Time"),
        "asia/jerusalem" => Some("Israel Standard Time"),
        "asia/kolkata" | "asia/calcutta" => Some("India Standard Time"),
        "asia/bangkok" | "asia/jakarta" => Some("SE Asia Standard Time"),
        "asia/singapore" | "asia/kuala_lumpur" => Some("Singapore Standard Time"),
        "asia/shanghai" | "asia/hong_kong" | "asia/taipei" | "asia/beijing" => {
            Some("China Standard Time")
        }
        "asia/tokyo" => Some("Tokyo Standard Time"),
        "asia/seoul" => Some("Korea Standard Time"),
        "australia/sydney" | "australia/melbourne" => Some("AUS Eastern Standard Time"),
        "pacific/auckland" => Some("New Zealand Standard Time"),
        "pacific/honolulu" => Some("Hawaiian Standard Time"),
        "america/anchorage" => Some("Alaskan Standard Time"),
        "america/los_angeles" | "america/vancouver" | "america/tijuana" => {
            Some("Pacific Standard Time")
        }
        "america/phoenix" => Some("US Mountain Standard Time"),
        "america/denver" | "america/edmonton" => Some("Mountain Standard Time"),
        "america/chicago" | "america/winnipeg" => Some("Central Standard Time"),
        "america/mexico_city" => Some("Central Standard Time (Mexico)"),
        "america/new_york" | "america/toronto" | "america/detroit" | "america/miami" => {
            Some("Eastern Standard Time")
        }
        "america/bogota" | "america/lima" | "america/guayaquil" => Some("SA Pacific Standard Time"),
        "america/caracas" => Some("Venezuela Standard Time"),
        "america/santiago" => Some("Pacific SA Standard Time"),
        "america/argentina/buenos_aires" | "america/buenos_aires" => {
            Some("Argentina Standard Time")
        }
        "america/sao_paulo" => Some("E. South America Standard Time"),
        _ => world_clock_windows_tz(trimmed),
    }
}

/// Parses VEVENT blocks from an iCalendar (`.ics`) payload (RFC 5545) using
/// UTC for non-Z timestamps. Prefer [`parse_ics_with_tz`] when a system time
/// zone resolver is available.
#[must_use]
pub fn parse_ics(raw: &str) -> Vec<IcsEvent> {
    parse_ics_with_tz(raw, |dt, _tz| civil_utc_unix(dt))
}

/// Parses VEVENT blocks from an iCalendar (`.ics`) payload (RFC 5545) using
/// `resolve_to_utc(civil, tzid)` to convert `TZID` (`Some(tz)`) and local
/// floating / all-day (`None`) timestamps to Unix UTC seconds.
///
/// - `Z` timestamps are always converted as UTC directly.
/// - `TZID=...` timestamps call `resolve_to_utc(dt, Some(tzid))`; if the zone
///   is unrecognized (`None`), the event is skipped instead of showing a fake
///   local time or countdown.
/// - Floating timestamps (no `Z`, no `TZID`) and all-day dates (`VALUE=DATE`
///   or `YYYYMMDD`) call `resolve_to_utc(dt, None)` (local time).
#[must_use]
pub fn parse_ics_with_tz<F>(raw: &str, resolve_to_utc: F) -> Vec<IcsEvent>
where
    F: FnMut(CivilDateTime, Option<&str>) -> Option<u64>,
{
    parse_ics_upcoming_with_tz(raw, 0, resolve_to_utc)
}

/// Like [`parse_ics_with_tz`], but discards events that already ended before
/// `min_end_unix` **before** applying the 500-event cap, and stream-unfolds
/// lines without truncating at 2 MB so upcoming events at the end of large
/// calendars are preserved.
///
/// Repeating events (`RRULE`) give one event for each time until two months after
/// `min_end_unix`, without the ones taken out (`EXDATE`) or moved (`RECURRENCE-ID`).
#[must_use]
pub fn parse_ics_upcoming_with_tz<F>(
    raw: &str,
    min_end_unix: u64,
    mut resolve_to_utc: F,
) -> Vec<IcsEvent>
where
    F: FnMut(CivilDateTime, Option<&str>) -> Option<u64>,
{
    const MAX_EVENTS: usize = 500;
    const MAX_LINE_BYTES: usize = 4096;

    // The ones that come from a rule carry the identifier of their series.
    let mut events: Vec<(Option<String>, IcsEvent)> = Vec::new();
    // Times of a series that another event replaces.
    let mut moved: HashSet<(String, u64)> = HashSet::new();
    let mut in_event = false;
    let mut summary = String::new();
    let mut start: Option<(u64, bool, CivilDateTime)> = None;
    let mut end_unix: Option<u64> = None;
    let mut series = Series::default();

    let mut process_line = |raw_line: &str| {
        let line = raw_line.trim();
        if line == "BEGIN:VEVENT" {
            in_event = true;
            summary.clear();
            start = None;
            end_unix = None;
            series = Series::default();
        } else if line == "END:VEVENT" {
            if in_event && let Some((start_secs, all_day, start_dt)) = start {
                let end_secs = if all_day {
                    match end_unix {
                        Some(e) if e > start_secs => e,
                        _ => next_civil_day(start_dt)
                            .and_then(|next_dt| resolve_to_utc(next_dt, None))
                            .unwrap_or(start_secs + 86_400),
                    }
                } else {
                    end_unix.unwrap_or(start_secs + 3600).max(start_secs)
                };
                if let Some(instance) = series.instance {
                    moved.insert((series.uid.clone(), instance));
                }
                let mut keep = |start_unix: u64, end_unix: u64| {
                    if end_unix < min_end_unix {
                        return;
                    }
                    let candidate = IcsEvent {
                        summary: summary.clone(),
                        start_unix,
                        end_unix,
                        all_day,
                    };
                    let of_series = series.rule.is_some().then(|| series.uid.clone());
                    let candidate = (of_series, candidate);
                    if events.len() < MAX_EVENTS {
                        events.push(candidate);
                    } else if let Some((max_idx, (_, max_ev))) = events
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, (_, e))| (e.start_unix, e.all_day))
                        && (candidate.1.start_unix, candidate.1.all_day)
                            < (max_ev.start_unix, max_ev.all_day)
                    {
                        events[max_idx] = candidate;
                    }
                };
                if !summary.is_empty() && !series.cancelled {
                    let whole = (start_secs, end_secs, start_dt);
                    series.times(whole, all_day, min_end_unix, &mut resolve_to_utc, &mut keep);
                }
            }
            in_event = false;
        } else if in_event {
            if let Some((_, val)) = strip_ics_prop_params(line, "SUMMARY") {
                summary = val
                    .trim()
                    .replace("\\,", ",")
                    .replace("\\;", ";")
                    .replace("\\n", " ")
                    .replace("\\N", " ");
            } else if let Some((params, val)) = strip_ics_prop_params(line, "DTSTART") {
                start = parse_ics_prop_datetime(params, val, &mut resolve_to_utc);
                let utc = val.trim().ends_with(['Z', 'z']);
                series.zone = if utc {
                    Some("UTC".to_owned())
                } else {
                    ics_zone(params).map(str::to_owned)
                };
            } else if let Some((_, val)) = strip_ics_prop_params(line, "RRULE") {
                series.rule = super::repeat::Rule::parse(val);
            } else if let Some((_, val)) = strip_ics_prop_params(line, "UID") {
                series.uid = val.trim().to_owned();
            } else if let Some((_, val)) = strip_ics_prop_params(line, "STATUS") {
                series.cancelled = val.trim().eq_ignore_ascii_case("CANCELLED");
            } else if let Some((params, val)) = strip_ics_prop_params(line, "RECURRENCE-ID") {
                series.instance =
                    parse_ics_prop_datetime(params, val, &mut resolve_to_utc).map(|(u, _, _)| u);
            } else if let Some((params, val)) = strip_ics_prop_params(line, "EXDATE") {
                for date in val.split(',') {
                    let date = parse_ics_prop_datetime(params, date, &mut resolve_to_utc);
                    series.without.extend(date.map(|(u, _, _)| u));
                }
            } else if let Some((params, val)) = strip_ics_prop_params(line, "DTEND") {
                end_unix =
                    parse_ics_prop_datetime(params, val, &mut resolve_to_utc).map(|(u, _, _)| u);
            }
        }
    };

    // RFC 5545 §3.1: unfold lines starting with space or horizontal tab on the fly.
    let mut current = String::new();
    let mut has_current = false;
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if has_current && current.len() < MAX_LINE_BYTES {
                let remaining = MAX_LINE_BYTES - current.len();
                if cont.len() <= remaining {
                    current.push_str(cont);
                } else {
                    let mut end = remaining;
                    while end > 0 && !cont.is_char_boundary(end) {
                        end -= 1;
                    }
                    current.push_str(&cont[..end]);
                }
            }
        } else {
            if has_current {
                process_line(&current);
            }
            current.clear();
            if line.len() <= MAX_LINE_BYTES {
                current.push_str(line);
            } else {
                let mut end = MAX_LINE_BYTES;
                while end > 0 && !line.is_char_boundary(end) {
                    end -= 1;
                }
                current.push_str(&line[..end]);
            }
            has_current = true;
        }
    }
    if has_current {
        process_line(&current);
    }

    let mut events: Vec<_> = events
        .into_iter()
        .filter(|(series, event)| {
            series
                .as_ref()
                .is_none_or(|uid| !moved.contains(&(uid.clone(), event.start_unix)))
        })
        .map(|(_, event)| event)
        .collect();
    events.sort_by_key(|e| (e.start_unix, e.all_day));
    events
}

/// What an event says about its repetitions.
#[derive(Default)]
struct Series {
    uid: String,
    zone: Option<String>,
    rule: Option<super::repeat::Rule>,
    /// Times taken out of the series.
    without: Vec<u64>,
    /// The time of the series that this event replaces.
    instance: Option<u64>,
    cancelled: bool,
}

impl Series {
    /// How far ahead the repetitions are worked out.
    const AHEAD: u64 = 62 * 86_400;

    /// Gives `keep` the start and the end of every time of an event whose first one is
    /// `first`, as it is written: 10:00 stays 10:00 when the clocks change.
    fn times(
        &self,
        first: (u64, u64, CivilDateTime),
        all_day: bool,
        min_end_unix: u64,
        resolve_to_utc: &mut impl FnMut(CivilDateTime, Option<&str>) -> Option<u64>,
        keep: &mut impl FnMut(u64, u64),
    ) {
        let (start_unix, end_unix, start) = first;
        let first_day = days_from_civil(start.year, start.month, start.day);
        let (Some(rule), Some(first_day)) = (&self.rule, first_day) else {
            keep(start_unix, end_unix);
            return;
        };
        let zone = self.zone.as_deref();
        let mut at = |day: i64, from: CivilDateTime| {
            let (year, month, day) = civil_from_days(day);
            let time = CivilDateTime {
                year,
                month,
                day,
                ..from
            };
            if zone == Some("UTC") {
                civil_utc_unix(time)
            } else {
                resolve_to_utc(time, zone)
            }
        };
        let length = end_unix - start_unix;
        let whole_days = (length + 43_200) / 86_400;
        let until = match rule.until.as_deref().map(|until| {
            let (_, all_day, date) =
                parse_ics_prop_datetime("", until, &mut |dt, _| civil_utc_unix(dt))?;
            let day = days_from_civil(date.year, date.month, date.day)?;
            if all_day {
                // A date takes the whole day in.
                at(
                    day + 1,
                    CivilDateTime {
                        hour: 0,
                        minute: 0,
                        second: 0,
                        ..date
                    },
                )
                .map(|next| next.saturating_sub(1))
            } else if until.trim().ends_with(['Z', 'z']) {
                civil_utc_unix(date)
            } else {
                at(day, date)
            }
        }) {
            Some(Some(until)) => until,
            // An end that cannot be read: better one event than one that never ends.
            Some(None) => start_unix,
            None => u64::MAX,
        };
        let last = until.min(min_end_unix.max(start_unix) + Self::AHEAD);
        // Two days of margin for the time zone.
        let soonest = (min_end_unix.saturating_sub(length) / 86_400) as i64 - 2;
        rule.for_each_day(first_day, soonest, |day| {
            if day < soonest {
                return true;
            }
            let Some(from) = at(day, start) else {
                return true;
            };
            if from > last {
                return false;
            }
            if !self.without.contains(&from) {
                let to = if all_day {
                    at(day + whole_days as i64, start).unwrap_or(from + length)
                } else {
                    from + length
                };
                keep(from, to);
            }
            true
        });
    }
}

/// The time zone among the parameters of a property.
fn ics_zone(params: &str) -> Option<&str> {
    params.split(';').find_map(|part| {
        let (name, value) = part.split_once('=')?;
        let value = value.trim().trim_matches('"');
        (name.eq_ignore_ascii_case("TZID") && !value.is_empty()).then_some(value)
    })
}

fn next_civil_day(dt: CivilDateTime) -> Option<CivilDateTime> {
    let days = days_from_civil(dt.year, dt.month, dt.day)?;
    let (year, month, day) = civil_from_days(days + 1);
    Some(CivilDateTime {
        year,
        month,
        day,
        hour: 0,
        minute: 0,
        second: 0,
    })
}

fn parse_ics_prop_datetime<F>(
    params: &str,
    val: &str,
    resolve_to_utc: &mut F,
) -> Option<(u64, bool, CivilDateTime)>
where
    F: FnMut(CivilDateTime, Option<&str>) -> Option<u64>,
{
    let raw = val.trim();
    let is_utc = raw.ends_with('Z') || raw.ends_with('z');
    let clean = raw.trim_end_matches(['Z', 'z']);
    if clean.len() < 8 {
        return None;
    }
    let year: i64 = clean.get(0..4)?.parse().ok()?;
    let month: u32 = clean.get(4..6)?.parse().ok()?;
    let day: u32 = clean.get(6..8)?.parse().ok()?;
    days_from_civil(year, month, day)?;

    let mut tzid: Option<&str> = None;
    let mut value_date = false;
    for part in params.split(';').filter(|p| !p.is_empty()) {
        if let Some((k, v)) = part.split_once('=') {
            if k.eq_ignore_ascii_case("TZID") {
                let cleaned = v.trim().trim_matches('"');
                if !cleaned.is_empty() {
                    tzid = Some(cleaned);
                }
            } else if k.eq_ignore_ascii_case("VALUE") && v.trim().eq_ignore_ascii_case("DATE") {
                value_date = true;
            }
        }
    }

    let has_time = clean.len() >= 15 && clean.as_bytes().get(8) == Some(&b'T');
    let all_day = value_date || !has_time;
    let (hour, minute, second) = if !all_day && has_time {
        (
            clean.get(9..11)?.parse::<u32>().ok()?,
            clean.get(11..13)?.parse::<u32>().ok()?,
            clean.get(13..15)?.parse::<u32>().ok()?,
        )
    } else {
        (0, 0, 0)
    };
    let dt = CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    };
    let unix = if all_day {
        resolve_to_utc(dt, None)?
    } else if is_utc {
        civil_utc_unix(dt)?
    } else if let Some(tz) = tzid {
        resolve_to_utc(dt, Some(tz))?
    } else {
        resolve_to_utc(dt, None)?
    };
    Some((unix, all_day, dt))
}

/// Validates an external `.ics` URL: only `https://` or `webcal://` (converted
/// to `https://`), rejecting local/private hosts to prevent SSRF.
#[must_use]
pub fn sanitize_ics_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let https = if let Some(rest) = trimmed.strip_prefix("webcal://") {
        format!("https://{rest}")
    } else if trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        return None;
    };
    let host_port = https.strip_prefix("https://")?.split('/').next()?;
    let host = host_port
        .split('@')
        .next_back()?
        .trim_start_matches('[')
        .split(']')
        .next()?
        .split(':')
        .next()?
        .to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host == "::1"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.starts_with("127.")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.starts_with("169.254.")
        || host.starts_with("0.")
        || is_rfc1918_172(&host)
    {
        return None;
    }
    Some(https)
}

fn is_rfc1918_172(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("172.") else {
        return false;
    };
    let Some(second) = rest.split('.').next().and_then(|s| s.parse::<u8>().ok()) else {
        return false;
    };
    (16..=31).contains(&second)
}

/// Validates a user-clicked web pin URL: only `http://` or `https://`.
#[must_use]
pub fn is_safe_web_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

fn strip_ics_prop_params<'a>(line: &'a str, prop: &str) -> Option<(&'a str, &'a str)> {
    let rest = line.strip_prefix(prop)?;
    if let Some(v) = rest.strip_prefix(':') {
        return Some(("", v.trim()));
    }
    if let Some(after_semi) = rest.strip_prefix(';') {
        return after_semi.split_once(':').map(|(p, v)| (p, v.trim()));
    }
    None
}

/// Parses `YYYYMMDDTHHMMSSZ` or `YYYYMMDD` into approximate UTC Unix seconds.
#[must_use]
pub fn parse_ics_datetime(raw: &str) -> Option<u64> {
    let clean = raw.trim().trim_end_matches('Z');
    if clean.len() < 8 {
        return None;
    }
    let year: i64 = clean.get(0..4)?.parse().ok()?;
    let month: u32 = clean.get(4..6)?.parse().ok()?;
    let day: u32 = clean.get(6..8)?.parse().ok()?;
    let (hour, min, sec) = if clean.len() >= 15 && clean.as_bytes().get(8) == Some(&b'T') {
        (
            clean.get(9..11)?.parse::<u64>().ok()?,
            clean.get(11..13)?.parse::<u64>().ok()?,
            clean.get(13..15)?.parse::<u64>().ok()?,
        )
    } else {
        (0, 0, 0)
    };
    let days = days_from_civil(year, month, day)?;
    let secs = days * 86_400 + (hour * 3600 + min * 60 + sec) as i64;
    u64::try_from(secs).ok()
}

#[must_use]
pub const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

#[must_use]
pub const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[must_use]
pub const fn days_in_year(year: i64) -> u32 {
    if is_leap_year(year) { 366 } else { 365 }
}

/// 1-based day of year (`1..=366`).
#[must_use]
pub fn day_of_year(year: i64, month: u32, day: u32) -> u32 {
    let mut sum = 0u32;
    for m in 1..month.clamp(1, 12) {
        sum += days_in_month(year, m);
    }
    sum + day.clamp(1, days_in_month(year, month).max(1))
}

/// Civil date (Y, M, D) to days since 1970-01-01 (Howard Hinnant algorithm).
#[must_use]
pub fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let max_d = days_in_month(year, month);
    if max_d == 0 || day == 0 || day > max_d {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Inverse of `days_from_civil`: days since 1970-01-01 to `(year, month, day)`.
#[must_use]
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + i64::from(m <= 2), m, d)
}

/// Weekday where Monday = 0 .. Sunday = 6.
#[must_use]
pub fn weekday_mon0(year: i64, month: u32, day: u32) -> u32 {
    let Some(days) = days_from_civil(year, month, day) else {
        return 0;
    };
    // 1970-01-01 was Thursday (3 in Mon=0..Sun=6).
    ((days + 3).rem_euclid(7)) as u32
}

/// Exact ISO-8601 week number (`1..=53`).
#[must_use]
pub fn iso_week_number(year: i64, month: u32, day: u32) -> u32 {
    let Some(days) = days_from_civil(year, month, day) else {
        return 1;
    };
    let dow = (days + 3).rem_euclid(7); // Mon=0..Sun=6
    // Thursday of the same ISO week determines the ISO week-year.
    let thursday = days + (3 - dow);
    let (iso_year, _, _) = civil_from_days(thursday);
    let jan4 = days_from_civil(iso_year, 1, 4).unwrap_or(thursday);
    let jan4_dow = (jan4 + 3).rem_euclid(7);
    let week1_mon = jan4 - jan4_dow;
    (((days - week1_mon) / 7) + 1).clamp(1, 53) as u32
}

/// Returns the 7 day-of-month numbers for the Monday..Sunday week containing `(year, month, day)`,
/// paired with `is_today`. Correctly crosses month and year boundaries.
#[must_use]
pub fn week_days_mon_to_sun(year: i64, month: u32, day: u32) -> [(u32, bool); 7] {
    let Some(today_days) = days_from_civil(year, month, day) else {
        return [(1, false); 7];
    };
    let dow = (today_days + 3).rem_euclid(7);
    let mon = today_days - dow;
    let mut out = [(1, false); 7];
    for (i, slot) in out.iter_mut().enumerate() {
        let d = mon + i as i64;
        let (_, _, dom) = civil_from_days(d);
        *slot = (dom, d == today_days);
    }
    out
}

/// Approximate local sunrise & sunset times (`("HH:MM", "HH:MM")`) for a given
/// day of year and latitude (defaults to ~40°N when unknown).
#[must_use]
pub fn sunrise_sunset_approx(doy: u32, lat_deg: f64) -> (String, String) {
    let lat = lat_deg.clamp(-65.0, 65.0).to_radians();
    let decl = (-23.44_f64).to_radians()
        * (2.0 * std::f64::consts::PI / 365.0 * (f64::from(doy) + 10.0)).cos();
    let cos_ha = (-lat.tan() * decl.tan()).clamp(-1.0, 1.0);
    let half_day_hours = cos_ha.acos().to_degrees() / 15.0;
    let rise = (12.0 - half_day_hours).clamp(0.0, 23.99);
    let set = (12.0 + half_day_hours).clamp(0.0, 23.99);
    let fmt = |h: f64| {
        let total_min = (h * 60.0).round() as u32;
        format!("{:02}:{:02}", (total_min / 60) % 24, total_min % 60)
    };
    (fmt(rise), fmt(set))
}

#[must_use]
pub fn next_event(events: &[IcsEvent], now_unix: u64) -> Option<&IcsEvent> {
    let first = events.iter().find(|e| e.end_unix > now_unix)?;
    // An ongoing all-day event must not mask a timed appointment happening today.
    if first.all_day
        && first.start_unix <= now_unix
        && let Some(timed) = events
            .iter()
            .find(|e| !e.all_day && e.end_unix > now_unix && e.start_unix < first.end_unix)
    {
        return Some(timed);
    }
    Some(first)
}

/// Returns the next upcoming timed (non-all-day) calendar event.
/// Used by the Calls tab so full-day holidays never appear as live meetings.
#[must_use]
pub fn next_timed_event(events: &[IcsEvent], now_unix: u64) -> Option<&IcsEvent> {
    events.iter().find(|e| !e.all_day && e.end_unix > now_unix)
}

/// Evaluates simple arithmetic expressions (`+`, `-`, `*`, `/`, `%`, parentheses).
#[must_use]
pub fn eval_calc(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tokens = tokenize_calc(trimmed)?;
    let mut pos = 0;
    let value = parse_expr(&tokens, &mut pos)?;
    if pos != tokens.len() || !value.is_finite() {
        return None;
    }
    if (value - value.round()).abs() < 1e-9 && value.abs() < 1e12 {
        Some(format!("{}", value.round() as i64))
    } else {
        let s = format!("{value:.4}");
        Some(s.trim_end_matches('0').trim_end_matches('.').to_owned())
    }
}

#[derive(Clone, Copy, Debug)]
enum Tok {
    Num(f64),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    LParen,
    RParen,
}

fn tokenize_calc(s: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' => i += 1,
            b'+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                out.push(Tok::Minus);
                i += 1;
            }
            b'*' | b'x' | b'X' => {
                out.push(Tok::Star);
                i += 1;
            }
            b'/' => {
                out.push(Tok::Slash);
                i += 1;
            }
            b'%' => {
                out.push(Tok::Percent);
                i += 1;
            }
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let n: f64 = s[start..i].parse().ok()?;
                out.push(Tok::Num(n));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_expr(toks: &[Tok], pos: &mut usize) -> Option<f64> {
    let mut left = parse_term(toks, pos)?;
    while let Some(&tok) = toks.get(*pos) {
        match tok {
            Tok::Plus => {
                *pos += 1;
                left += parse_term(toks, pos)?;
            }
            Tok::Minus => {
                *pos += 1;
                left -= parse_term(toks, pos)?;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_term(toks: &[Tok], pos: &mut usize) -> Option<f64> {
    let mut left = parse_factor(toks, pos)?;
    while let Some(&tok) = toks.get(*pos) {
        match tok {
            Tok::Star => {
                *pos += 1;
                left *= parse_factor(toks, pos)?;
            }
            Tok::Slash => {
                *pos += 1;
                let right = parse_factor(toks, pos)?;
                if right == 0.0 {
                    return None;
                }
                left /= right;
            }
            _ => break,
        }
    }
    Some(left)
}

fn parse_factor(toks: &[Tok], pos: &mut usize) -> Option<f64> {
    let mut val = match toks.get(*pos)? {
        Tok::Num(n) => {
            *pos += 1;
            *n
        }
        Tok::Minus => {
            *pos += 1;
            -parse_factor(toks, pos)?
        }
        Tok::Plus => {
            *pos += 1;
            parse_factor(toks, pos)?
        }
        Tok::LParen => {
            *pos += 1;
            let inner = parse_expr(toks, pos)?;
            if !matches!(toks.get(*pos), Some(Tok::RParen)) {
                return None;
            }
            *pos += 1;
            inner
        }
        _ => return None,
    };
    if matches!(toks.get(*pos), Some(Tok::Percent)) {
        *pos += 1;
        val /= 100.0;
    }
    Some(val)
}

/// Days remaining until `date_yyyy_mm_dd` from `today_ymd`.
#[must_use]
pub fn countdown_days(date_yyyy_mm_dd: &str, today_ymd: (i64, u32, u32)) -> Option<i64> {
    let mut parts = date_yyyy_mm_dd.trim().split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    let target = days_from_civil(y, m, d)?;
    let today = days_from_civil(today_ymd.0, today_ymd.1, today_ymd.2)?;
    Some(target - today)
}

/// Returns `(day, week, month, year)` elapsed fractions in `0.0..=1.0`.
#[must_use]
pub fn period_progress(
    hour: u32,
    minute: u32,
    weekday_mon0: u32,
    day_of_month: u32,
    days_in_month: u32,
    day_of_year: u32,
    days_in_year: u32,
) -> (f32, f32, f32, f32) {
    let day = ((hour * 60 + minute) as f32 / 1440.0).clamp(0.0, 1.0);
    let week = ((weekday_mon0 as f32 + day) / 7.0).clamp(0.0, 1.0);
    let month = ((day_of_month.saturating_sub(1) as f32 + day) / days_in_month.max(1) as f32)
        .clamp(0.0, 1.0);
    let year =
        ((day_of_year.saturating_sub(1) as f32 + day) / days_in_year.max(1) as f32).clamp(0.0, 1.0);
    (day, week, month, year)
}

/// Approximate lunar phase index (`0..8`, starting at new moon) from a Unix timestamp.
#[must_use]
pub fn moon_phase_index(unix_secs: u64) -> usize {
    // Known new moon: 2000-01-06 18:14 UTC (947_182_440).
    const NEW_MOON_2000: f64 = 947_182_440.0;
    const SYNODIC_DAYS: f64 = 29.530_588_67;
    let days = (unix_secs as f64 - NEW_MOON_2000) / 86_400.0;
    let cycle = ((days % SYNODIC_DAYS) + SYNODIC_DAYS) % SYNODIC_DAYS;
    let frac = cycle / SYNODIC_DAYS;
    ((frac * 8.0).floor() as u8 % 8) as usize
}

/// Approximate lunar phase name in Spanish from a Unix timestamp.
#[must_use]
pub fn moon_phase_es(unix_secs: u64) -> &'static str {
    match moon_phase_index(unix_secs) {
        0 => "Luna nueva",
        1 => "Creciente",
        2 => "Cuarto creciente",
        3 => "Gibosa creciente",
        4 => "Luna llena",
        5 => "Gibosa menguante",
        6 => "Cuarto menguante",
        _ => "Menguante",
    }
}

/// Formats a network transfer rate in bytes/s or bits/s.
#[must_use]
pub fn format_rate(bytes_per_sec: u64, in_bits: bool) -> String {
    if in_bits {
        let bits = bytes_per_sec.saturating_mul(8);
        if bits >= 1_000_000_000 {
            format!("{:.1} Gb/s", bits as f64 / 1e9)
        } else if bits >= 1_000_000 {
            format!("{:.1} Mb/s", bits as f64 / 1e6)
        } else if bits >= 1_000 {
            format!("{} kb/s", bits / 1_000)
        } else {
            format!("{bits} b/s")
        }
    } else if bytes_per_sec >= 1_000_000_000 {
        format!("{:.1} GB/s", bytes_per_sec as f64 / 1e9)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1} MB/s", bytes_per_sec as f64 / 1e6)
    } else if bytes_per_sec >= 1_000 {
        format!("{} KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

#[must_use]
pub fn format_temp(celsius: f32, fahrenheit: bool) -> String {
    if fahrenheit {
        let f = (celsius * 9.0 / 5.0 + 32.0).round() as i32;
        format!("{f}°F")
    } else {
        format!("{}°", celsius.round() as i32)
    }
}

/// Windows Time Zone registry name for common world clock cities (supports DST).
#[must_use]
pub fn world_clock_windows_tz(city: &str) -> Option<&'static str> {
    let key = city.trim().to_ascii_lowercase();
    match key.as_str() {
        "utc" | "gmt" => Some("UTC"),
        "london" | "londres" | "lisbon" | "lisboa" | "dublin" | "dublín" => {
            Some("GMT Standard Time")
        }
        "madrid" | "paris" | "parís" | "brussels" | "bruselas" => Some("Romance Standard Time"),
        "berlin" | "berlín" | "rome" | "roma" | "amsterdam" | "zurich" | "zúrich" => {
            Some("W. Europe Standard Time")
        }
        "athens" | "atenas" | "bucharest" | "helsinki" => Some("GTB Standard Time"),
        "cairo" | "el cairo" => Some("Egypt Standard Time"),
        "dubai" | "dubái" => Some("Arabian Standard Time"),
        "mumbai" | "delhi" | "india" => Some("India Standard Time"),
        "bangkok" => Some("SE Asia Standard Time"),
        "singapore" | "singapur" | "hong kong" => Some("Singapore Standard Time"),
        "beijing" | "shanghai" | "pekín" => Some("China Standard Time"),
        "tokyo" | "tokio" => Some("Tokyo Standard Time"),
        "seoul" | "seúl" => Some("Korea Standard Time"),
        "sydney" | "sídney" | "melbourne" => Some("AUS Eastern Standard Time"),
        "new york" | "nueva york" | "miami" | "toronto" | "boston" => Some("Eastern Standard Time"),
        "chicago" | "dallas" => Some("Central Standard Time"),
        "mexico" | "méxico" | "cdmx" => Some("Central Standard Time (Mexico)"),
        "los angeles" | "san francisco" | "seattle" => Some("Pacific Standard Time"),
        "buenos aires" => Some("Argentina Standard Time"),
        "sao paulo" | "são paulo" | "rio" => Some("E. South America Standard Time"),
        "bogota" | "bogotá" | "lima" => Some("SA Pacific Standard Time"),
        "santiago" => Some("Pacific SA Standard Time"),
        _ => None,
    }
}

/// Standard UTC offset in minutes for common world clock cities (fallback when Windows TZ lookup fails).
#[must_use]
pub fn world_clock_offset_minutes(city: &str) -> Option<i32> {
    let key = city.trim().to_ascii_lowercase();
    match key.as_str() {
        "london" | "londres" | "lisbon" | "lisboa" | "utc" => Some(0),
        "madrid" | "paris" | "parís" | "berlin" | "berlín" | "rome" | "roma" => Some(60),
        "cairo" | "athens" | "atenas" => Some(120),
        "dubai" | "dubái" => Some(240),
        "mumbai" | "delhi" | "india" => Some(330),
        "bangkok" => Some(420),
        "singapore" | "beijing" | "shanghai" | "hong kong" => Some(480),
        "tokyo" | "tokio" | "seoul" | "seúl" => Some(540),
        "sydney" | "sídney" => Some(600),
        "new york" | "nueva york" | "miami" | "toronto" => Some(-300),
        "chicago" | "mexico" | "méxico" => Some(-360),
        "los angeles" | "san francisco" => Some(-480),
        "buenos aires" | "sao paulo" | "são paulo" => Some(-180),
        "bogota" | "bogotá" | "lima" => Some(-300),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weather_place_follows_location_then_taskbar_then_island() {
        assert_eq!(weather_place("Madrid", "Cartagena", true), HERE);
        assert_eq!(weather_place(" Madrid ", "Cartagena", false), "Madrid");
        assert_eq!(weather_place("", " Cartagena ", false), "Cartagena");
        assert_eq!(weather_place("", "", false), "");
    }

    #[test]
    fn reminders_are_silent_unless_asked_and_ring_again_only_until_reply() {
        use pixel_config::ReminderSound::{Off, Once, UntilReply};
        assert_eq!(
            pixel_config::IslandWidgets::default().reminder_sound,
            Off,
            "the PC stays quiet by default"
        );
        assert!(!rings_when_due(Off));
        assert!(rings_when_due(Once) && rings_when_due(UntilReply));
        assert!(!rings_again(Off, 0, false));
        assert!(!rings_again(Once, 0, false));
        assert!(rings_again(UntilReply, 12, false));
        assert!(!rings_again(UntilReply, 12, true));
        assert!(!rings_again(UntilReply, RING_MAX_SECS, false));
    }

    #[test]
    fn the_bar_gets_phase_state_and_lengths_of_the_timer() {
        let mut p = PomodoroState::new(25, 5);
        assert_eq!(p.share(), (true, false, 25 * 60, 25 * 60));
        p.toggle();
        p.tick(60);
        assert_eq!(p.share(), (true, true, 24 * 60, 25 * 60));
        p.tick(24 * 60);
        assert_eq!(p.share(), (false, true, 5 * 60, 5 * 60));
    }

    #[test]
    fn pomodoro_ticks_switches_phase_and_resets() {
        let mut p = PomodoroState::new(25, 5);
        assert_eq!(p.formatted(), "25:00");
        assert!(!p.is_active());
        p.adjust_minutes(5);
        assert_eq!(p.formatted(), "30:00");
        p.toggle();
        assert!(p.is_active());
        assert!(!p.tick(60));
        assert_eq!(p.formatted(), "29:00");
        assert!(p.tick(29 * 60));
        assert_eq!(p.phase, PomodoroPhase::Break);
        assert_eq!(p.formatted(), "05:00");
        p.reset();
        assert_eq!(p.phase, PomodoroPhase::Focus);
        assert!(!p.running);
        assert_eq!(p.formatted(), "30:00");
    }

    #[test]
    fn parses_ics_and_selects_next_event() {
        let ics = "\
BEGIN:VCALENDAR
BEGIN:VEVENT
SUMMARY:Reunión equipo
DTSTART:20261221T110000Z
DTEND:20261221T120000Z
END:VEVENT
BEGIN:VEVENT
SUMMARY:Entrega final
DTSTART;TZID=Europe/Madrid:20261221T160000
DTEND;TZID=Europe/Madrid:20261221T170000
END:VEVENT
END:VCALENDAR
";
        let events = parse_ics(ics);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].summary, "Reunión equipo");
        let after_first = events[0].end_unix + 1;
        assert_eq!(
            next_event(&events, after_first).map(|e| e.summary.as_str()),
            Some("Entrega final")
        );
    }

    #[test]
    fn calculator_handles_arithmetic_parentheses_and_percentages() {
        assert_eq!(eval_calc("2 + 3 * 4").as_deref(), Some("14"));
        assert_eq!(eval_calc("(10 - 2) / 4").as_deref(), Some("2"));
        assert_eq!(eval_calc("200 * 15%").as_deref(), Some("30"));
        assert_eq!(eval_calc("1 / 0"), None);
        assert_eq!(eval_calc(""), None);
    }

    #[test]
    fn countdown_progress_rate_and_temp_format_cleanly() {
        assert_eq!(countdown_days("2026-12-25", (2026, 12, 21)), Some(4));
        let (d, w, m, y) = period_progress(12, 0, 0, 15, 30, 180, 365);
        assert!((d - 0.5).abs() < 0.01);
        assert!(w > 0.0 && m > 0.4 && y > 0.4);
        assert_eq!(format_rate(495, false), "495 B/s");
        assert_eq!(format_rate(1_500_000, false), "1.5 MB/s");
        assert_eq!(format_rate(1_250_000, true), "10.0 Mb/s");
        assert_eq!(format_temp(20.0, false), "20°");
        assert_eq!(format_temp(20.0, true), "68°F");
        assert_eq!(world_clock_offset_minutes("Tokyo"), Some(540));
        assert!(!moon_phase_es(1_766_300_000).is_empty());
    }

    #[test]
    fn iso_week_week_row_leap_years_and_ics_hardening() {
        // 2026-12-21 is Monday of ISO week 52.
        assert_eq!(iso_week_number(2026, 12, 21), 52);
        assert_eq!(iso_week_number(2026, 1, 1), 1);
        assert_eq!(iso_week_number(2023, 1, 1), 52);

        // Wed 2026-12-30 crosses into January 2027 without clamping to 31.
        let dec30: Vec<u32> = week_days_mon_to_sun(2026, 12, 30)
            .into_iter()
            .map(|(d, _)| d)
            .collect();
        assert_eq!(dec30, vec![28, 29, 30, 31, 1, 2, 3]);

        // Thu 2026-01-01 crosses back into December 2025.
        let jan1: Vec<u32> = week_days_mon_to_sun(2026, 1, 1)
            .into_iter()
            .map(|(d, _)| d)
            .collect();
        assert_eq!(jan1, vec![29, 30, 31, 1, 2, 3, 4]);

        // Invalid dates rejected.
        assert_eq!(days_from_civil(2026, 2, 31), None);
        assert_eq!(days_from_civil(2026, 2, 29), None);
        assert!(days_from_civil(2024, 2, 29).is_some());
        assert_eq!(days_in_year(2024), 366);
        assert_eq!(days_in_year(2026), 365);

        // Folded lines + parameterized SUMMARY.
        let folded = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY;LANGUAGE=es:Reunión \r\n importante\r\nDTSTART:20261221T110000Z\r\nDTEND:20261221T120000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let evs = parse_ics(folded);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].summary, "Reunión importante");

        // SSRF & scheme checks.
        assert_eq!(
            sanitize_ics_url("webcal://calendar.google.com/a.ics").as_deref(),
            Some("https://calendar.google.com/a.ics")
        );
        assert!(sanitize_ics_url("file:///C:/secret.ics").is_none());
        assert!(sanitize_ics_url("http://example.com/a.ics").is_none());
        assert!(sanitize_ics_url("https://192.168.1.1/a.ics").is_none());
        assert!(sanitize_ics_url("https://127.0.0.1/a.ics").is_none());
        assert!(sanitize_ics_url("https://localhost/a.ics").is_none());
        assert!(sanitize_ics_url("https://172.16.0.5/a.ics").is_none());
        assert!(is_safe_web_url("https://youtube.com"));
        assert!(!is_safe_web_url("file:///C:/Windows/calc.exe"));

        let (rise, set) = sunrise_sunset_approx(172, 40.4);
        assert!(rise < set);
    }

    #[test]
    fn ics_respects_utc_tzid_unknown_tz_and_all_day_priority() {
        // Deterministic resolver independent of the PC's local time zone:
        // - Local PC is simulated as UTC-5 (-18000 s)
        // - Europe/Madrid is UTC+1 in Jan (+3600 s) and UTC+2 in Jul (+7200 s)
        // - Unknown zones return None so the parser falls back to local (UTC-5)
        let resolver = |dt: CivilDateTime, tz: Option<&str>| -> Option<u64> {
            let utc_as_if = civil_utc_unix(dt)? as i64;
            let offset_secs: i64 = match tz {
                None => -5 * 3600,
                Some(z) => match ics_tzid_to_windows_tz(z) {
                    Some("UTC") => 0,
                    Some("Romance Standard Time") => {
                        if (4..=10).contains(&dt.month) {
                            2 * 3600
                        } else {
                            3600
                        }
                    }
                    _ => return None,
                },
            };
            u64::try_from(utc_as_if - offset_secs).ok()
        };

        let ics = "\
BEGIN:VCALENDAR
BEGIN:VEVENT
SUMMARY:Invierno Madrid
DTSTART;TZID=Europe/Madrid:20260115T100000
DTEND;TZID=Europe/Madrid:20260115T110000
END:VEVENT
BEGIN:VEVENT
SUMMARY:Verano Madrid
DTSTART;TZID=Europe/Madrid:20260715T100000
DTEND;TZID=Europe/Madrid:20260715T110000
END:VEVENT
BEGIN:VEVENT
SUMMARY:Cita UTC
DTSTART:20260115T100000Z
DTEND:20260115T110000Z
END:VEVENT
BEGIN:VEVENT
SUMMARY:Zona rara
DTSTART;TZID=Mars/Olympus:20260115T100000
DTEND;TZID=Mars/Olympus:20260115T110000
END:VEVENT
BEGIN:VEVENT
SUMMARY:Festivo
DTSTART;VALUE=DATE:20260115
END:VEVENT
END:VCALENDAR
";
        let events = parse_ics_with_tz(ics, resolver);
        let find = |name: &str| -> &IcsEvent {
            let Some(ev) = events.iter().find(|e| e.summary == name) else {
                panic!("missing event {name}");
            };
            ev
        };

        let Some(jan15_10_utc) = civil_utc_unix(CivilDateTime {
            year: 2026,
            month: 1,
            day: 15,
            hour: 10,
            minute: 0,
            second: 0,
        }) else {
            panic!("valid winter datetime");
        };
        let Some(jul15_10_utc) = civil_utc_unix(CivilDateTime {
            year: 2026,
            month: 7,
            day: 15,
            hour: 10,
            minute: 0,
            second: 0,
        }) else {
            panic!("valid summer datetime");
        };
        let Some(jan15_00_utc) = civil_utc_unix(CivilDateTime {
            year: 2026,
            month: 1,
            day: 15,
            hour: 0,
            minute: 0,
            second: 0,
        }) else {
            panic!("valid midnight datetime");
        };

        // Madrid winter: 10:00 CET = 09:00 UTC
        assert_eq!(find("Invierno Madrid").start_unix, jan15_10_utc - 3600);
        // Madrid summer: 10:00 CEST = 08:00 UTC
        assert_eq!(find("Verano Madrid").start_unix, jul15_10_utc - 7200);
        // UTC Z: 10:00 UTC
        assert_eq!(find("Cita UTC").start_unix, jan15_10_utc);
        // Unknown TZ must NOT fall back to local time (no bogus countdown/hour).
        assert!(events.iter().all(|e| e.summary != "Zona rara"));
        // All-day event: midnight-to-midnight local (05:00 UTC to next day 05:00 UTC)
        let festivo = find("Festivo");
        assert!(festivo.all_day);
        assert_eq!(festivo.start_unix, jan15_00_utc + 5 * 3600);
        assert_eq!(festivo.end_unix, jan15_00_utc + 5 * 3600 + 86_400);

        // At 09:30 UTC (during Festivo and during Invierno Madrid 09:00-10:00 UTC):
        // timed appointment wins over ongoing all-day event.
        assert_eq!(
            next_event(&events, jan15_10_utc - 1800).map(|e| e.summary.as_str()),
            Some("Invierno Madrid")
        );
        // At 08:30 UTC (during Festivo, 30 min before Invierno Madrid):
        // upcoming timed appointment today still wins over ongoing all-day event.
        assert_eq!(
            next_event(&events, jan15_10_utc - 5400).map(|e| e.summary.as_str()),
            Some("Invierno Madrid")
        );
        // After all timed appointments of Jan 15 have ended (16:30 UTC), Festivo is shown.
        assert_eq!(
            next_event(&events, jan15_10_utc + 6 * 3600 + 1800).map(|e| e.summary.as_str()),
            Some("Festivo")
        );
    }

    /// Madrid, with the clocks changing on the last Sunday of March and October 2027.
    fn madrid(dt: CivilDateTime, _zone: Option<&str>) -> Option<u64> {
        let day = days_from_civil(dt.year, dt.month, dt.day)?;
        let summer = days_from_civil(2027, 3, 28)?..days_from_civil(2027, 10, 31)?;
        let ahead = if summer.contains(&day) { 7_200 } else { 3_600 };
        civil_utc_unix(dt).map(|utc| utc - ahead)
    }

    fn upcoming(lines: &str, from: (i64, u32, u32)) -> Vec<(u64, u64)> {
        let now = days_from_civil(from.0, from.1, from.2).unwrap_or_default() as u64 * 86_400;
        let ics = lines.replace("|", "\r\n");
        parse_ics_upcoming_with_tz(&ics, now, madrid)
            .into_iter()
            .map(|event| (event.start_unix, event.end_unix))
            .collect()
    }

    fn utc(day: (i64, u32, u32), hour: u64) -> u64 {
        days_from_civil(day.0, day.1, day.2).unwrap_or_default() as u64 * 86_400 + hour * 3_600
    }

    #[test]
    fn a_weekly_meeting_from_months_ago_keeps_its_hour_when_the_clocks_change() {
        let weekly = "BEGIN:VEVENT|UID:a|SUMMARY:Reunión|DTSTART;TZID=Europe/Madrid:20260907T100000|\
             DTEND;TZID=Europe/Madrid:20260907T110000|RRULE:FREQ=WEEKLY;BYDAY=MO|\
             EXDATE;TZID=Europe/Madrid:20270329T100000|END:VEVENT|\
             BEGIN:VEVENT|UID:a|SUMMARY:Reunión|RECURRENCE-ID;TZID=Europe/Madrid:20270405T100000|\
             DTSTART;TZID=Europe/Madrid:20270406T120000|DTEND;TZID=Europe/Madrid:20270406T130000|\
             END:VEVENT|BEGIN:VEVENT|UID:a|SUMMARY:Reunión|STATUS:CANCELLED|\
             RECURRENCE-ID;TZID=Europe/Madrid:20270412T100000|\
             DTSTART;TZID=Europe/Madrid:20270412T100000|END:VEVENT|";
        let found = upcoming(weekly, (2027, 3, 21));
        assert_eq!(
            &found[..3],
            [
                (utc((2027, 3, 22), 9), utc((2027, 3, 22), 10)),
                // The 29th is out, the 5th moved to the 6th, and the 12th cancelled.
                (utc((2027, 4, 6), 10), utc((2027, 4, 6), 11)),
                (utc((2027, 4, 19), 8), utc((2027, 4, 19), 9)),
            ]
        );
        assert!(found.len() < 12, "only two months ahead");
    }

    #[test]
    fn a_series_ends_where_it_says() {
        let daily = |rule: &str, start: &str| {
            let lines = format!("BEGIN:VEVENT|SUMMARY:x|DTSTART{start}|RRULE:{rule}|END:VEVENT|");
            upcoming(&lines, (2026, 12, 20)).len()
        };
        let ten = ":20261220T090000Z";
        assert_eq!(daily("FREQ=DAILY;COUNT=3", ten), 3);
        assert_eq!(daily("FREQ=DAILY;UNTIL=20261222T090000Z", ten), 3);
        assert_eq!(daily("FREQ=DAILY;UNTIL=20261222T085959Z", ten), 2);
        assert_eq!(daily("FREQ=DAILY;UNTIL=20261222", ten), 3);
        assert_eq!(daily("FREQ=DAILY;UNTIL=nunca", ten), 1);
        assert_eq!(daily("FREQ=SECONDLY", ten), 1);
        assert_eq!(daily("FREQ=YEARLY", ";VALUE=DATE:19900105"), 1);
        assert_eq!(
            daily("FREQ=YEARLY;UNTIL=20200101", ";VALUE=DATE:19900105"),
            0
        );
    }

    #[test]
    fn parse_ics_upcoming_drops_past_events_before_500_limit_and_survives_over_2mb() {
        let mut ics = String::from("BEGIN:VCALENDAR\r\n");
        // 600 past events (year 2020) plus padding so the payload exceeds 2 MB.
        let pad = "X".repeat(3800);
        for i in 0..600 {
            ics.push_str("BEGIN:VEVENT\r\n");
            ics.push_str(&format!("SUMMARY:Pasado {i}\r\n"));
            ics.push_str(&format!("DESCRIPTION:{pad}\r\n"));
            ics.push_str("DTSTART:20200101T090000Z\r\n");
            ics.push_str("DTEND:20200101T100000Z\r\n");
            ics.push_str("END:VEVENT\r\n");
        }
        // Upcoming event placed AFTER both the 500th event and the 2 MB mark.
        assert!(ics.len() > 2 * 1024 * 1024, "payload should exceed 2 MB");
        ics.push_str(
            "BEGIN:VEVENT\r\nSUMMARY:Reunión futura\r\nDTSTART:20270501T100000Z\r\nDTEND:20270501T110000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );

        let now = civil_utc_unix(CivilDateTime {
            year: 2026,
            month: 12,
            day: 21,
            hour: 0,
            minute: 0,
            second: 0,
        })
        .unwrap_or(0);
        let events = parse_ics_upcoming_with_tz(&ics, now, |dt, _| civil_utc_unix(dt));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].summary, "Reunión futura");
    }

    #[test]
    fn next_timed_event_ignores_all_day_holidays() {
        let events = vec![
            IcsEvent {
                summary: "Festivo".into(),
                start_unix: 1_000,
                end_unix: 87_400,
                all_day: true,
            },
            IcsEvent {
                summary: "Reunión".into(),
                start_unix: 10_000,
                end_unix: 13_600,
                all_day: false,
            },
        ];
        // During the holiday, before the timed meeting: returns the timed meeting.
        assert_eq!(
            next_timed_event(&events, 5_000).map(|e| e.summary.as_str()),
            Some("Reunión")
        );
        // After the timed meeting ends, only the all-day holiday remains -> None.
        assert_eq!(next_timed_event(&events, 20_000), None);
    }
}
