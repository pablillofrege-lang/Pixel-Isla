//! One-shot weather forecasts for the bottom bar, adapted from Muelle (`isla-mvp`).
//!
//! Privacy & cadence:
//! - Only queries the city explicitly entered by the user in Settings (never deduces
//!   location from IP or OS geolocation).
//! - At most one request every 30 minutes on success (5 minutes after a failure),
//!   keeping a recent reading for up to 2 hours.
//! - Runs HTTP/TLS in a short-lived `--weather-worker` child process so idle memory
//!   returns to zero after each fetch.

use std::{
    env,
    io::{Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Command, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use crate::strings::Strings;
use anyhow::{Context, Result, bail, ensure};
use chrono::NaiveDate;
use reqwest::{blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM},
    System::Threading::WaitForSingleObject,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const WORKER_FLAG: &str = "--weather-worker";
pub const MSG_WEATHER_READY: u32 = WM_APP + 28;

const VALID_FOR: Duration = Duration::from_secs(30 * 60);
const RETRY_AFTER: Duration = Duration::from_secs(5 * 60);
const KEEP_FOR: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_RESPONSE_BYTES: usize = 32 * 1024;
const MAX_ERROR_BYTES: usize = 1024;
const WORKER_DEADLINE: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Condition {
    Clear,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Thunderstorm,
}

impl Condition {
    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 | 1 => Self::Clear,
            2 | 3 => Self::Cloudy,
            45 | 48 => Self::Fog,
            51 | 53 | 55..=57 | 61 | 63 | 65..=67 | 80..=82 => Self::Rain,
            71 | 73 | 75 | 77 | 85 | 86 => Self::Snow,
            95..=97 | 99 => Self::Thunderstorm,
            _ => return None,
        })
    }

    pub fn label(self, text: &Strings) -> &'static str {
        match self {
            Self::Clear => text.weather_clear,
            Self::Cloudy => text.weather_cloudy,
            Self::Fog => text.weather_fog,
            Self::Rain => text.weather_rain,
            Self::Snow => text.weather_snow,
            Self::Thunderstorm => text.weather_thunderstorm,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DayForecast {
    /// ISO date (`YYYY-MM-DD`) returned by Open-Meteo.
    pub date: String,
    pub condition: Option<Condition>,
    pub max: i16,
    pub min: i16,
}

impl DayForecast {
    /// Short weekday label in the active UI language, or empty if unparseable.
    #[must_use]
    pub fn weekday_short(&self, text: &Strings) -> &'static str {
        use chrono::Datelike;
        let Ok(d) = NaiveDate::parse_from_str(&self.date, "%Y-%m-%d") else {
            return "";
        };
        text.weekdays_short[d.weekday().num_days_from_monday() as usize]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Forecast {
    pub city: String,
    pub temperature: i16,
    pub condition: Option<Condition>,
    pub is_day: bool,
    /// Up to 4 upcoming days for the detail card.
    pub days: Vec<DayForecast>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct CachedCoords {
    query: String,
    resolved_city: String,
    latitude: f64,
    longitude: f64,
}

#[derive(Serialize, Deserialize)]
struct WorkerQuery {
    city: String,
    cached: Option<CachedCoords>,
    #[serde(default)]
    language: pixel_config::Language,
}

#[derive(Serialize, Deserialize)]
struct WorkerResult {
    forecast: Option<Forecast>,
    cached: Option<CachedCoords>,
    error: Option<String>,
}

/// Backup check for a request whose completion message never arrived.
const PENDING_CHECK: Duration = Duration::from_secs(60);

/// Latest forecast shared with the top island so `Weather` and `ClockWeather`
/// idle modes reuse the bar's cached reading without duplicate network calls.
static SHARED_FORECAST: Mutex<Option<(Forecast, Instant)>> = Mutex::new(None);

/// Whether the weather is asked for and for which place: the taskbar widget, or
/// a weather widget of the island (in its tab or pinned to the desktop).
#[must_use]
pub fn inputs(config: &pixel_config::Config) -> (bool, String) {
    use pixel_config::WidgetKind::{SimpleWeather, Weather};
    let w = &config.island.widgets;
    let is_weather = |kind: &pixel_config::WidgetKind| matches!(kind, Weather | SimpleWeather);
    let island = w.enabled && w.chosen.iter().take(4).any(is_weather)
        || w.desktop.iter().any(|d| is_weather(&d.kind));
    (
        config.bar.widgets.weather || island,
        pixel_core::island::widgets::weather_place(
            &config.bar.widgets.weather_city,
            &w.weather_location,
            w.use_my_location,
        ),
    )
}

fn publish_shared(reading: Option<&(Forecast, Instant)>) {
    if let Ok(mut slot) = SHARED_FORECAST.lock() {
        *slot = reading.cloned();
    }
}

/// Returns the latest non-stale forecast cached by the bar, if available.
#[must_use]
pub fn latest_shared() -> Option<Forecast> {
    let guard = SHARED_FORECAST.lock().ok()?;
    let (forecast, at) = guard.as_ref()?;
    (Instant::now().saturating_duration_since(*at) < KEEP_FOR).then(|| forecast.clone())
}

fn wait_interval(retry_pending: bool) -> Duration {
    if retry_pending {
        RETRY_AFTER
    } else {
        VALID_FOR
    }
}

fn due(last_attempt: Option<Instant>, retry_pending: bool, now: Instant) -> bool {
    let wait = wait_interval(retry_pending);
    last_attempt.is_none_or(|last| now.saturating_duration_since(last) >= wait)
}

#[derive(Default)]
pub struct WeatherCache {
    notify: isize,
    enabled: bool,
    city: String,
    last_attempt: Option<Instant>,
    /// True only after the first failure in a row (schedules one 5-min retry, then
    /// returns to the normal 30-min cadence without looping).
    retry_pending: bool,
    retried_once: bool,
    reading: Option<(Forecast, Instant)>,
    pending: Option<Receiver<Option<WorkerResult>>>,
    discard_pending: bool,
    cached_coords: Option<CachedCoords>,
}

impl WeatherCache {
    pub fn new(notify: HWND) -> Self {
        Self {
            notify: notify.0 as isize,
            ..Self::default()
        }
    }

    /// Updates settings. Returns `true` if visible weather state or activation changed.
    pub fn configure(&mut self, enabled: bool, city: &str) -> bool {
        let city = city.trim();
        if self.enabled == enabled && self.city == city {
            return false;
        }
        let enabled_changed = self.enabled != enabled;
        let city_changed = self.city != city;
        self.enabled = enabled;
        self.city = city.to_owned();
        if city_changed {
            self.cached_coords = None;
        }
        self.last_attempt = None;
        self.retry_pending = false;
        self.retried_once = false;
        if self.pending.is_some() {
            self.discard_pending = true;
        }
        let cleared = self.reading.take().is_some();
        if cleared || !self.enabled || self.city.is_empty() {
            publish_shared(None);
        }
        cleared || enabled_changed || city_changed
    }

    /// Triggers a fetch if enabled, a city is set, none is in flight, and the
    /// 30-minute (or single 5-minute retry) interval has elapsed.
    pub fn request_if_due(&mut self) -> bool {
        self.request_if_due_at(Instant::now(), spawn_worker)
    }

    fn request_if_due_at(
        &mut self,
        now: Instant,
        spawn: impl FnOnce(WorkerQuery, isize) -> Receiver<Option<WorkerResult>>,
    ) -> bool {
        if !self.enabled || self.city.is_empty() || self.pending.is_some() {
            return false;
        }
        if !due(self.last_attempt, self.retry_pending, now) {
            return false;
        }
        self.last_attempt = Some(now);
        let query = WorkerQuery {
            city: self.city.clone(),
            cached: self
                .cached_coords
                .clone()
                .filter(|c| c.query.eq_ignore_ascii_case(&self.city)),
            language: crate::strings::language(),
        };
        self.pending = Some(spawn(query, self.notify));
        self.discard_pending = false;
        true
    }

    /// Milliseconds until the next scheduled weather check, or `None` when disabled
    /// or without a city. A request in flight gets a backup check, in case its
    /// completion message is lost.
    #[must_use]
    pub fn next_delay_ms(&self) -> Option<u32> {
        let delay = self.next_delay_at(Instant::now())?;
        let ms = delay.as_millis().saturating_add(50);
        Some(ms.clamp(100, u128::from(u32::MAX)) as u32)
    }

    fn next_delay_at(&self, now: Instant) -> Option<Duration> {
        if !self.enabled || self.city.is_empty() {
            return None;
        }
        if self.pending.is_some() {
            return Some(PENDING_CHECK);
        }
        let wait = wait_interval(self.retry_pending);
        Some(match self.last_attempt {
            Some(last) => wait.saturating_sub(now.saturating_duration_since(last)),
            None => Duration::ZERO,
        })
    }

    /// Whether a weather request is currently in flight (and not discarded).
    #[must_use]
    pub fn is_loading(&self) -> bool {
        self.enabled && !self.city.is_empty() && self.pending.is_some()
    }

    /// Drains a completed worker result. Returns `true` if the displayed forecast changed.
    pub fn poll(&mut self) -> bool {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let fetched = match rx.try_recv() {
            Ok(result) => {
                self.pending = None;
                result
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                None
            }
            Err(TryRecvError::Empty) => return false,
        };
        if self.discard_pending {
            self.discard_pending = false;
            return false;
        }
        let mut forecast = None;
        if let Some(res) = fetched {
            if let Some(coords) = res.cached {
                self.cached_coords = Some(coords);
            }
            if let Some(err) = res.error {
                pixel_shell::log::line(&format!("tiempo: {err}"));
            }
            forecast = res.forecast;
        }
        match forecast {
            Some(f) => {
                self.retry_pending = false;
                self.retried_once = false;
                self.reading = Some((f, now));
                publish_shared(self.reading.as_ref());
                true
            }
            None => {
                if !self.retried_once {
                    self.retry_pending = true;
                    self.retried_once = true;
                } else {
                    self.retry_pending = false;
                }
                let stale = self.reading.is_some() && self.forecast_at(now).is_none();
                if stale {
                    self.reading = None;
                    publish_shared(None);
                }
                stale
            }
        }
    }

    #[must_use]
    pub fn forecast(&self) -> Option<&Forecast> {
        self.forecast_at(Instant::now())
    }

    fn forecast_at(&self, now: Instant) -> Option<&Forecast> {
        if !self.enabled || self.city.is_empty() {
            return None;
        }
        self.reading
            .as_ref()
            .filter(|(_, at)| now.saturating_duration_since(*at) < KEEP_FOR)
            .map(|(f, _)| f)
    }

    #[must_use]
    pub fn city_configured(&self) -> bool {
        !self.city.is_empty()
    }
}

fn spawn_worker(query: WorkerQuery, notify: isize) -> Receiver<Option<WorkerResult>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = fetch_in_child(&query);
        let _ = tx.send(result);
        if notify != 0 {
            // SAFETY: Asynchronous notification to our live coordinator window.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(notify as *mut _)),
                    MSG_WEATHER_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });
    rx
}

fn fetch_in_child(query: &WorkerQuery) -> Option<WorkerResult> {
    run_child(query)
        .inspect_err(|error| pixel_shell::log::line(&format!("tiempo: {error:#}")))
        .ok()
}

fn run_child(query: &WorkerQuery) -> Result<WorkerResult> {
    let mut child = Command::new(env::current_exe()?)
        .arg(WORKER_FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .context("no se pudo lanzar el lector del tiempo")?;
    if let Some(mut stdin) = child.stdin.take() {
        serde_json::to_writer(&mut stdin, query)?;
    }
    let handle = HANDLE(child.as_raw_handle());
    // SAFETY: `handle` belongs to `child` and lives until `wait_with_output`.
    let waited = unsafe { WaitForSingleObject(handle, WORKER_DEADLINE.as_millis() as u32) };
    if waited != WAIT_OBJECT_0 {
        let _ = child.kill();
        let _ = child.wait();
        bail!("tiempo de espera agotado");
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!("{}", error_summary(&output.stderr));
    }
    serde_json::from_slice(&output.stdout).context("respuesta del tiempo no válida")
}

fn error_summary(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(&stderr[..stderr.len().min(MAX_ERROR_BYTES)]);
    let summary: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if summary.is_empty() {
        "sin detalles".to_owned()
    } else {
        summary
    }
}

pub fn worker_main() -> Result<()> {
    let query: WorkerQuery = serde_json::from_reader(std::io::stdin().lock().take(4096))
        .context("consulta del tiempo no válida")?;
    crate::strings::set_language(query.language);
    let client = Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(Policy::none())
        .build()
        .map_err(reqwest::Error::without_url)?;

    let coords_res = if query.city == pixel_core::island::widgets::HERE {
        // Where the PC is, asked to Windows every time (a laptop moves).
        pixel_shell::location::locate()
            .map(|(latitude, longitude)| CachedCoords {
                query: query.city.clone(),
                resolved_city: crate::strings::text().weather_my_location.to_owned(),
                latitude,
                longitude,
            })
            .context("Windows no da la ubicación (servicio apagado, sin permiso o sin respuesta)")
    } else if let Some(cached) = query.cached
        && cached.query.eq_ignore_ascii_case(&query.city)
    {
        Ok(cached)
    } else {
        geocode_city(&client, &query.city)
    };

    let (forecast, cached, error) = match coords_res {
        Ok(coords) => match fetch_forecast(&client, &coords) {
            Ok(f) => (Some(f), Some(coords), None),
            Err(err) => (None, Some(coords), Some(format!("{err:#}"))),
        },
        Err(err) => (None, None, Some(format!("{err:#}"))),
    };

    let mut out = std::io::stdout().lock();
    serde_json::to_writer(
        &mut out,
        &WorkerResult {
            forecast,
            cached,
            error,
        },
    )?;
    out.flush()?;
    Ok(())
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            b => {
                out.push('%');
                let hi = (b >> 4) & 0xF;
                let lo = b & 0xF;
                out.push(char::from_digit(u32::from(hi), 16).unwrap_or('0'));
                out.push(char::from_digit(u32::from(lo), 16).unwrap_or('0'));
            }
        }
    }
    out
}

fn geocode_city(client: &Client, city: &str) -> Result<CachedCoords> {
    let trimmed = city.trim();
    ensure!(!trimmed.is_empty(), "ciudad vacía");
    // The service only searches names: «Cartagena, Murcia» is asked as «Cartagena» and the
    // rest picks among the results.
    let name = trimmed.split(',').next().unwrap_or(trimmed).trim();
    ensure!(!name.is_empty(), "ciudad vacía");
    let encoded = encode_query_component(name);
    let lang = crate::strings::language_code();
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={encoded}&count=20&language={lang}&format=json"
    );
    let mut body = Vec::new();
    client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)?;
    ensure!(
        body.len() <= MAX_RESPONSE_BYTES,
        "respuesta demasiado grande"
    );
    parse_geocode(&body, trimmed, &user_country()).context("ciudad no encontrada")
}

/// Two-letter country of the Windows region (`ES`), or empty if unknown.
fn user_country() -> String {
    let mut buf = [0_u16; 16];
    // SAFETY: `buf` is a valid output buffer for the whole call.
    let len = unsafe { windows::Win32::Globalization::GetUserDefaultGeoName(&mut buf) };
    let len = usize::try_from(len).unwrap_or(0).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
        .trim_end_matches('\0')
        .to_owned()
}

/// Smallest town of the user's own country preferred over a bigger namesake
/// abroad, so that «Roma» never becomes a hamlet.
const HOME_MIN_POPULATION: u64 = 5_000;

/// Picks the place for `query`: the one matching what follows the comma
/// («Cartagena, Murcia»), else a namesake town in `home_country`, else the first.
fn parse_geocode(body: &[u8], query: &str, home_country: &str) -> Option<CachedCoords> {
    #[derive(Deserialize)]
    struct GeoResponse {
        results: Option<Vec<GeoItem>>,
    }
    #[derive(Deserialize)]
    struct GeoItem {
        name: String,
        latitude: f64,
        longitude: f64,
        #[serde(default)]
        country_code: String,
        #[serde(default)]
        country: String,
        #[serde(default)]
        admin1: String,
        #[serde(default)]
        admin2: String,
        #[serde(default)]
        population: u64,
    }
    let parsed: GeoResponse = serde_json::from_slice(body).ok()?;
    let results = parsed.results?;
    let (name, place) = query.split_once(',').unwrap_or((query, ""));
    let name = name.trim().to_lowercase();
    let place = place.trim().to_lowercase();
    let chosen = if place.is_empty() {
        results
            .iter()
            .position(|item| {
                item.name.to_lowercase() == name
                    && item.country_code.eq_ignore_ascii_case(home_country)
                    && item.population >= HOME_MIN_POPULATION
            })
            .unwrap_or(0)
    } else {
        // A place that matches nothing is an error, never another city.
        results.iter().position(|item| {
            item.country_code.eq_ignore_ascii_case(&place)
                || [&item.country, &item.admin1, &item.admin2]
                    .iter()
                    .any(|field| field.to_lowercase().contains(&place))
        })?
    };
    let first = results.into_iter().nth(chosen)?;
    if !(-90.0..=90.0).contains(&first.latitude) || !(-180.0..=180.0).contains(&first.longitude) {
        return None;
    }
    Some(CachedCoords {
        query: query.to_owned(),
        resolved_city: first.name,
        latitude: first.latitude,
        longitude: first.longitude,
    })
}

fn fetch_forecast(client: &Client, coords: &CachedCoords) -> Result<Forecast> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.2}&longitude={:.2}\
         &current=temperature_2m,weather_code,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min\
         &temperature_unit=celsius&timezone=auto&forecast_days=5",
        coords.latitude, coords.longitude
    );
    let mut body = Vec::new();
    client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(reqwest::Error::without_url)?
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut body)?;
    ensure!(
        body.len() <= MAX_RESPONSE_BYTES,
        "pronóstico demasiado grande"
    );
    parse_forecast(&body, &coords.resolved_city).context("pronóstico no válido")
}

pub fn parse_forecast(body: &[u8], city: &str) -> Option<Forecast> {
    #[derive(Deserialize)]
    struct RawForecast {
        current: RawCurrent,
        daily: Option<RawDaily>,
    }
    #[derive(Deserialize)]
    struct RawCurrent {
        temperature_2m: f64,
        weather_code: u8,
        #[serde(default = "default_is_day")]
        is_day: u8,
    }
    #[derive(Deserialize)]
    struct RawDaily {
        time: Vec<String>,
        weather_code: Vec<Option<u8>>,
        temperature_2m_max: Vec<Option<f64>>,
        temperature_2m_min: Vec<Option<f64>>,
    }
    fn default_is_day() -> u8 {
        1
    }
    fn degrees(value: f64) -> Option<i16> {
        (-150.0..=150.0)
            .contains(&value)
            .then_some(value.round() as i16)
    }

    let raw: RawForecast = serde_json::from_slice(body).ok()?;
    let temperature = degrees(raw.current.temperature_2m)?;
    let condition = Condition::from_code(raw.current.weather_code);
    let is_day = raw.current.is_day != 0;

    let mut days = Vec::new();
    if let Some(daily) = raw.daily {
        // Skip today (index 0) when 5 days are returned so the card shows the next 4 days.
        let start = usize::from(daily.time.len() >= 5);
        for i in start..daily.time.len() {
            if days.len() >= 4 {
                break;
            }
            let Some(max) = daily
                .temperature_2m_max
                .get(i)
                .and_then(|v| *v)
                .and_then(degrees)
            else {
                continue;
            };
            let Some(min) = daily
                .temperature_2m_min
                .get(i)
                .and_then(|v| *v)
                .and_then(degrees)
            else {
                continue;
            };
            let code = daily.weather_code.get(i).and_then(|v| *v);
            days.push(DayForecast {
                date: daily.time[i].clone(),
                condition: code.and_then(Condition::from_code),
                max: max.max(min),
                min: min.min(max),
            });
        }
    }

    Some(Forecast {
        city: city.to_owned(),
        temperature,
        condition,
        is_day,
        days,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_island_asks_for_the_weather_even_without_the_taskbar_widget() {
        let mut config = pixel_config::Config::default();
        config.bar.widgets.weather = false;
        config.island.widgets.chosen = vec![pixel_config::WidgetKind::Date];
        config.island.widgets.weather_location = "Cartagena".into();
        assert_eq!(inputs(&config), (false, "Cartagena".to_owned()));
        config.island.widgets.chosen = vec![pixel_config::WidgetKind::SimpleWeather];
        assert_eq!(inputs(&config), (true, "Cartagena".to_owned()));
        config.island.widgets.chosen = vec![pixel_config::WidgetKind::Date];
        config.island.widgets.desktop = vec![pixel_config::DesktopWidget {
            kind: pixel_config::WidgetKind::Weather,
            ..Default::default()
        }];
        assert!(inputs(&config).0);
        config.island.widgets.use_my_location = true;
        assert_eq!(inputs(&config).1, "@here");
    }

    #[test]
    fn parses_open_meteo_forecast_with_four_upcoming_days() {
        let body = br#"{
            "current": {"temperature_2m": 9.2, "weather_code": 2, "is_day": 0},
            "daily": {
                "time": ["2026-12-18","2026-12-19","2026-12-20","2026-12-21","2026-12-22"],
                "weather_code": [2, 0, 2, 61, 3],
                "temperature_2m_max": [14.1, 15.0, 14.2, 11.4, 13.0],
                "temperature_2m_min": [5.8, 6.1, 7.0, 8.2, 5.1]
            }
        }"#;
        let Some(f) = parse_forecast(body, "Sevilla") else {
            panic!("valid forecast");
        };
        assert_eq!(f.city, "Sevilla");
        assert_eq!(f.temperature, 9);
        assert_eq!(f.condition, Some(Condition::Cloudy));
        assert!(!f.is_day);
        assert_eq!(f.days.len(), 4);
        let es = crate::strings::text_in(pixel_config::Language::Es);
        assert_eq!(f.days[0].weekday_short(es), "sáb.");
        assert_eq!(f.days[0].max, 15);
        assert_eq!(f.days[0].min, 6);
        assert_eq!(f.days[2].condition, Some(Condition::Rain));
    }

    #[test]
    fn namesake_cities_prefer_the_users_country_or_the_place_after_the_comma() {
        let body = r#"{"results":[
            {"name":"Cartagena","latitude":10.4,"longitude":-75.5,"country_code":"CO",
             "country":"Colombia","admin1":"Bolívar","population":914552},
            {"name":"Cartagena","latitude":37.6,"longitude":-0.98,"country_code":"ES",
             "country":"España","admin1":"Región de Murcia","admin2":"Provincia de Murcia",
             "population":218943}]}"#
            .as_bytes();
        let lat = |query, home| parse_geocode(body, query, home).map(|c| c.latitude);
        assert_eq!(lat("Cartagena", "ES"), Some(37.6));
        assert_eq!(lat("cartagena", "FR"), Some(10.4));
        assert_eq!(lat("Cartagena, Murcia", "FR"), Some(37.6));
        assert_eq!(lat("Cartagena, Colombia", "ES"), Some(10.4));
        assert_eq!(lat("Cartagena, Japón", "ES"), None);

        // A hamlet at home never beats the well-known city abroad.
        let body = r#"{"results":[
            {"name":"Roma","latitude":41.9,"longitude":12.5,"country_code":"IT","population":2318895},
            {"name":"Roma","latitude":40.0,"longitude":-3.0,"country_code":"ES"}]}"#
            .as_bytes();
        assert_eq!(
            parse_geocode(body, "Roma", "ES").map(|c| c.latitude),
            Some(41.9)
        );
    }

    #[test]
    fn city_change_while_in_flight_discards_old_and_requests_new_city() {
        let t0 = Instant::now();
        let mut cache = WeatherCache::default();
        assert!(cache.configure(true, "Ja"));
        let mut queries = Vec::new();
        assert!(cache.request_if_due_at(t0, |q, _| {
            queries.push(q.city);
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(WorkerResult {
                forecast: Some(Forecast {
                    city: "Ja".into(),
                    temperature: 20,
                    condition: Some(Condition::Clear),
                    is_day: true,
                    days: Vec::new(),
                }),
                cached: None,
                error: None,
            }));
            rx
        }));
        assert!(cache.is_loading());
        assert_eq!(cache.next_delay_at(t0), Some(PENDING_CHECK));
        // City changes while first request is in flight.
        assert!(cache.configure(true, "Sevilla"));
        // Old response arrives and is discarded.
        assert!(!cache.poll_at(t0 + Duration::from_secs(1)));
        assert!(cache.forecast_at(t0 + Duration::from_secs(1)).is_none());
        // Immediately requesting after poll fetches the new city.
        assert!(
            cache.request_if_due_at(t0 + Duration::from_secs(1), |q, _| {
                queries.push(q.city);
                mpsc::channel().1
            })
        );
        assert_eq!(queries, vec!["Ja".to_owned(), "Sevilla".to_owned()]);
    }

    #[test]
    fn re_enabling_weather_marks_change_and_requests_data() {
        let t0 = Instant::now();
        let mut cache = WeatherCache::default();
        assert!(cache.configure(true, "Sevilla"));
        assert!(cache.configure(false, "Sevilla"));
        // Re-enabling with same city and no reading must still report changed and fetch.
        assert!(cache.configure(true, "Sevilla"));
        assert!(cache.request_if_due_at(t0, |_, _| mpsc::channel().1));
    }

    #[test]
    fn failure_retries_once_after_five_minutes_then_returns_to_normal_cadence() {
        let t0 = Instant::now();
        let mut cache = WeatherCache::default();
        cache.configure(true, "Sevilla");

        let fail_spawn = |_, _| {
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(None);
            rx
        };
        // Attempt 1 fails -> schedules single 5-min retry.
        assert!(cache.request_if_due_at(t0, fail_spawn));
        assert!(!cache.poll_at(t0));
        assert_eq!(cache.next_delay_at(t0), Some(RETRY_AFTER));
        assert!(!cache.request_if_due_at(t0 + Duration::from_secs(4 * 60), fail_spawn));

        // Attempt 2 at +5 min fails -> returns to normal 30-min cadence (no 5-min loop).
        let t1 = t0 + RETRY_AFTER;
        assert!(cache.request_if_due_at(t1, fail_spawn));
        assert!(!cache.poll_at(t1));
        assert_eq!(cache.next_delay_at(t1), Some(VALID_FOR));
        assert!(!cache.request_if_due_at(t1 + RETRY_AFTER, fail_spawn));
        assert!(cache.request_if_due_at(t1 + VALID_FOR, fail_spawn));
    }

    #[test]
    fn empty_city_never_queries_and_returns_none() {
        let mut cache = WeatherCache::default();
        cache.configure(true, "   ");
        let mut called = false;
        let started = cache.request_if_due_at(Instant::now(), |_, _| {
            called = true;
            mpsc::channel().1
        });
        assert!(!started);
        assert!(!called);
        assert!(cache.forecast().is_none());
    }

    #[test]
    fn rate_limits_to_thirty_minutes_after_success() {
        let t0 = Instant::now();
        let mut cache = WeatherCache::default();
        cache.configure(true, "Sevilla");

        let mut count = 0;
        let sample = Forecast {
            city: "Sevilla".into(),
            temperature: 9,
            condition: Some(Condition::Cloudy),
            is_day: false,
            days: Vec::new(),
        };
        let s1 = sample.clone();
        assert!(cache.request_if_due_at(t0, |_, _| {
            count += 1;
            let (tx, rx) = mpsc::channel();
            let _ = tx.send(Some(WorkerResult {
                forecast: Some(s1),
                cached: None,
                error: None,
            }));
            rx
        }));
        assert!(cache.poll_at(t0));
        assert_eq!(cache.forecast_at(t0).map(|f| f.temperature), Some(9));

        // 29 minutes later: still not due.
        assert!(
            !cache.request_if_due_at(t0 + Duration::from_secs(29 * 60), |_, _| {
                count += 1;
                mpsc::channel().1
            })
        );
        // 30 minutes later: due again.
        assert!(
            cache.request_if_due_at(t0 + Duration::from_secs(30 * 60), |_, _| {
                count += 1;
                mpsc::channel().1
            })
        );
        assert_eq!(count, 2);
    }

    #[test]
    fn worker_query_roundtrips_chosen_language() -> Result<()> {
        let query = WorkerQuery {
            city: pixel_core::island::widgets::HERE.to_owned(),
            cached: None,
            language: pixel_config::Language::Fr,
        };
        let json = serde_json::to_string(&query)?;
        let parsed: WorkerQuery = serde_json::from_str(&json)?;
        assert_eq!(parsed.language, pixel_config::Language::Fr);
        assert_eq!(
            crate::strings::text_in(parsed.language).weather_my_location,
            "Ma position"
        );
        Ok(())
    }
}
