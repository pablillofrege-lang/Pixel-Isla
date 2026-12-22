//! Persistent Pixel Isla configuration stored in `%APPDATA%\PixelIsla\config.json`.

use std::{
    env,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CURRENT_VERSION: u32 = 1;

/// Error reading or saving the configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("no se pudo acceder a `{path}`")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{path}` no es una configuración válida")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("no se pudo serializar la configuración")]
    Serialize(#[from] serde_json::Error),
}

impl ConfigError {
    /// The file is there but its contents are damaged: trying again will not help.
    #[must_use]
    pub fn is_damaged_file(&self) -> bool {
        match self {
            Self::Parse { .. } => true,
            // Not even text.
            Self::Io { source, .. } => source.kind() == io::ErrorKind::InvalidData,
            Self::Serialize(_) => false,
        }
    }
}

/// User settings. Missing fields use their default values, so adding fields
/// does not break existing configuration files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub version: u32,
    pub language: Language,
    /// Render Direct2D/Direct3D on CPU (WARP) instead of hardware GPU.
    /// Enabled by default for stability on GPUs like RTX 50 series.
    pub software_rendering: bool,
    pub island: IslandConfig,
    pub bar: BarConfig,
    pub pinned: Vec<String>,
    pub taskbar_pins: Option<Vec<String>>,
    /// What the own Start has pinned. `None` until the user changes it there:
    /// meanwhile it shows the apps pinned to the bar.
    pub start_pins: Option<Vec<StartPin>>,
}

/// A tile of the own Start: an app, or a folder with several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StartPin {
    App(String),
    Folder { name: String, apps: Vec<String> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarStyle {
    Notch,
    #[default]
    #[serde(other)]
    Floating,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarBackground {
    Transparent,
    Black,
    #[default]
    #[serde(other)]
    Glass,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebShortcut {
    pub name: String,
    pub url: String,
}

/// Validates that a web shortcut URL uses `http://` or `https://` with a non-empty host
/// and no whitespace or control characters.
#[must_use]
pub fn is_valid_web_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if trimmed
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else if trimmed
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        &trimmed[7..]
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    !host.is_empty() && !host.starts_with('.') && !host.ends_with('.')
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BarWidgets {
    pub limits: bool,
    pub weather: bool,
    pub weather_city: String,
    pub webs: Vec<WebShortcut>,
    pub song: bool,
    pub github: bool,
    pub devices_battery: bool,
    pub gif: bool,
    pub followers: bool,
    pub views: bool,
    pub microphone: bool,
    pub storage: bool,
    pub trash: bool,
    /// GitHub user shown by the activity widget; empty = the one signed in to the
    /// GitHub CLI on this PC.
    pub github_name: String,
    /// GIF shown by the GIF widget; empty = `%APPDATA%\PixelIsla\bar.gif`.
    pub gif_file: String,
    /// Account of the followers widget: `github:user` or `youtube:@channel`.
    pub followers_account: String,
    /// Channel of the views widget: `youtube:@channel`.
    pub views_account: String,
    /// YouTube Data API key; only the YouTube accounts need it.
    pub youtube_api_key: String,
}

impl Default for BarWidgets {
    fn default() -> Self {
        Self {
            limits: true,
            weather: true,
            weather_city: String::new(),
            webs: vec![WebShortcut {
                name: "GitHub".into(),
                url: "https://github.com".into(),
            }],
            song: false,
            github: false,
            devices_battery: false,
            gif: false,
            followers: false,
            views: false,
            microphone: false,
            storage: false,
            trash: false,
            github_name: String::new(),
            gif_file: String::new(),
            followers_account: String::new(),
            views_account: String::new(),
            youtube_api_key: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarPosition {
    Left,
    Right,
    #[default]
    #[serde(other)]
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarAppsMode {
    Windows,
    All,
    #[default]
    #[serde(other)]
    OwnScreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarSlideSpeed {
    Slow,
    Fast,
    Off,
    #[default]
    #[serde(other)]
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AltTabStyle {
    Ring,
    Flip3d,
    #[default]
    #[serde(other)]
    Fan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BarConfig {
    pub enabled: bool,
    pub style: BarStyle,
    pub position: BarPosition,
    pub scale: u32,
    pub magnify: u32,
    pub magnify_enabled: bool,
    pub background: BarBackground,
    pub hide_when_idle: bool,
    pub hide_over_maximized: bool,
    pub slide_speed: BarSlideSpeed,
    pub battery_percent: bool,
    pub liquid_open: bool,
    pub minimal: bool,
    pub show_music: bool,
    pub show_timer: bool,
    pub show_quick: bool,
    pub show_clock: bool,
    pub show_bell: bool,
    pub all_screens: bool,
    pub apps_per_screen: bool,
    pub apps_mode: BarAppsMode,
    pub previews: bool,
    pub own_start: bool,
    pub win_number: bool,
    pub input_language: bool,
    pub all_tray_icons: bool,
    pub hide_windows_taskbar: bool,
    pub auto_hide_on_side: bool,
    pub alt_tab_animation: bool,
    pub alt_tab_style: AltTabStyle,
    pub widgets: BarWidgets,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            style: BarStyle::Floating,
            position: BarPosition::Bottom,
            // Default size.
            scale: 100,
            magnify: 146,
            magnify_enabled: true,
            background: BarBackground::Glass,
            hide_when_idle: false,
            hide_over_maximized: true,
            slide_speed: BarSlideSpeed::Normal,
            battery_percent: false,
            liquid_open: true,
            minimal: false,
            show_music: true,
            show_timer: true,
            show_quick: true,
            show_clock: true,
            show_bell: true,
            all_screens: true,
            apps_per_screen: true,
            apps_mode: BarAppsMode::OwnScreen,
            previews: true,
            own_start: true,
            win_number: true,
            input_language: true,
            all_tray_icons: false,
            hide_windows_taskbar: false,
            auto_hide_on_side: false,
            alt_tab_animation: false,
            alt_tab_style: AltTabStyle::Fan,
            widgets: BarWidgets::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Es,
    En,
    Fr,
    Zh,
    Hi,
    Ar,
    Bn,
    Pt,
    /// Follow the Windows display language. Also what a language added by a
    /// newer version reads as, so the file stays valid for older versions
    /// (serde requires this fallback to be the last variant).
    #[default]
    #[serde(other)]
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandShape {
    Island,
    #[default]
    #[serde(other)]
    Notch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandSpeed {
    Relaxed,
    Fast,
    #[default]
    #[serde(other)]
    Normal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandIdle {
    Nothing,
    Date,
    Weather,
    ClockWeather,
    Battery,
    System,
    NextEvent,
    #[default]
    #[serde(other)]
    Clock,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandOpenOn {
    Music,
    #[default]
    #[serde(other)]
    Last,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandProgress {
    Simple,
    Pixels,
    Comet,
    Waveform,
    Hearts,
    #[default]
    #[serde(other)]
    Wave,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisualizerStyle {
    Bars,
    #[default]
    #[serde(other)]
    Pixels,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaSourceMode {
    Only,
    Except,
    #[default]
    #[serde(other)]
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsDrawerLook {
    Plain,
    #[default]
    #[serde(other)]
    Cover,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandMusic {
    pub enabled: bool,
    pub visualizer: bool,
    pub visualizer_style: VisualizerStyle,
    pub album_colors: bool,
    /// The logo and the colour of the website a browser plays from.
    pub site_logo: bool,
    pub title_in_pill: bool,
    pub progress: IslandProgress,
    pub media_source_mode: MediaSourceMode,
    pub media_source_apps: Vec<String>,
    pub show_lyrics: bool,
    pub lyrics_drawer_look: LyricsDrawerLook,
}

impl Default for IslandMusic {
    fn default() -> Self {
        Self {
            enabled: true,
            visualizer: true,
            visualizer_style: VisualizerStyle::Pixels,
            album_colors: true,
            site_logo: true,
            title_in_pill: true,
            progress: IslandProgress::Wave,
            media_source_mode: MediaSourceMode::All,
            media_source_apps: Vec::new(),
            show_lyrics: false,
            lyrics_drawer_look: LyricsDrawerLook::Cover,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandHud {
    pub volume: bool,
    pub replace_volume_flyout: bool,
    pub brightness: bool,
    pub battery: bool,
    pub battery_estimate: bool,
    pub lock_keys: bool,
    pub bluetooth: bool,
    pub microphone: bool,
    pub copied: bool,
    pub downloads: bool,
    pub privacy_indicator: bool,
}

impl Default for IslandHud {
    fn default() -> Self {
        Self {
            volume: true,
            replace_volume_flyout: true,
            brightness: true,
            battery: true,
            battery_estimate: true,
            lock_keys: true,
            bluetooth: true,
            microphone: true,
            copied: false,
            downloads: true,
            privacy_indicator: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandNotifications {
    pub enabled: bool,
    pub panel: bool,
    pub seconds: u32,
    pub clock_time: bool,
}

impl Default for IslandNotifications {
    fn default() -> Self {
        Self {
            enabled: true,
            panel: true,
            seconds: 5,
            clock_time: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandHotkeys {
    pub toggle: String,
    pub play_pause: String,
    pub hide: String,
    pub screenshot: String,
    pub mic_mute: String,
    pub color_pick: String,
    pub screen_record: String,
    pub next_output: String,
    pub timer: String,
    pub obs_record: String,
    pub obs_stream: String,
    pub power_modes: String,
    pub new_reminder: String,
    pub chat: String,
    pub launcher_slots: [String; 6],
}

impl Default for IslandHotkeys {
    fn default() -> Self {
        Self {
            toggle: "Ctrl+Alt+I".into(),
            play_pause: "Ctrl+Alt+K".into(),
            hide: "Ctrl+Alt+U".into(),
            screenshot: "Ctrl+Alt+S".into(),
            mic_mute: "Ctrl+Alt+M".into(),
            color_pick: "Ctrl+Alt+C".into(),
            screen_record: "Ctrl+Alt+Shift+R".into(),
            next_output: "Ctrl+Alt+O".into(),
            timer: "Ctrl+Alt+T".into(),
            obs_record: "Ctrl+Alt+R".into(),
            obs_stream: String::new(),
            power_modes: String::new(),
            new_reminder: String::new(),
            chat: "Ctrl+Alt+Shift+C".into(),
            launcher_slots: std::array::from_fn(|_| String::new()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandShelf {
    pub enabled: bool,
    pub captures_to_shelf: bool,
    pub media_info_on_drop: bool,
    /// Show a QR code to send files to the phone over the same Wi-Fi.
    pub send_to_phone: bool,
    /// The phone's page also shows the last text copied on the PC.
    pub phone_clipboard: bool,
}

impl Default for IslandShelf {
    fn default() -> Self {
        Self {
            enabled: true,
            captures_to_shelf: true,
            media_info_on_drop: true,
            send_to_phone: true,
            phone_clipboard: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandClipboard {
    pub enabled: bool,
    pub history_size: u32,
    pub keep_hours: u32,
    pub list_view: bool,
    pub snippets: Vec<String>,
}

impl Default for IslandClipboard {
    fn default() -> Self {
        Self {
            enabled: true,
            history_size: 12,
            keep_hours: 10,
            list_view: false,
            snippets: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerRowMode {
    Modes,
    Plans,
    #[default]
    #[serde(other)]
    Auto,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandControls {
    pub enabled: bool,
    pub power_row: PowerRowMode,
}

impl Default for IslandControls {
    fn default() -> Self {
        Self {
            enabled: true,
            power_row: PowerRowMode::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandLauncher {
    pub enabled: bool,
    pub record_microphone: bool,
    pub record_pc_sound: bool,
    pub apps: [String; 6],
}

impl Default for IslandLauncher {
    fn default() -> Self {
        Self {
            enabled: true,
            record_microphone: true,
            record_pc_sound: true,
            apps: std::array::from_fn(|_| String::new()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandApi {
    pub enabled: bool,
    #[serde(deserialize_with = "island_port")]
    pub port: u16,
}

const ISLAND_PORT: u16 = 47824;

/// A port that does not fit falls back to the default: an error here would
/// discard the whole file.
fn island_port<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(ISLAND_PORT))
}

impl Default for IslandApi {
    fn default() -> Self {
        Self {
            enabled: true,
            port: ISLAND_PORT,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandAgents {
    pub enabled: bool,
    pub notify_done: bool,
    pub custom_agents: Vec<String>,
}

impl Default for IslandAgents {
    fn default() -> Self {
        Self {
            // Off until the user turns it on.
            enabled: false,
            notify_done: true,
            custom_agents: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceTheme {
    PureBlack,
    PureWhite,
    Graphite,
    Glass,
    Acrylic,
    Chroma,
    ChromaBlack,
    Rose,
    Lavender,
    Peach,
    Sakura,
    CandyGlass,
    Christmas,
    #[default]
    #[serde(other)]
    Black,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccentColor {
    WinBlue,
    Blue,
    Violet,
    Crimson,
    Orange,
    Green,
    Cyan,
    Pink,
    Lavender,
    Peach,
    LightPink,
    Red,
    #[default]
    #[serde(other)]
    White,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FontFamily {
    Inter,
    Roboto,
    NotoSans,
    Manrope,
    Nunito,
    #[default]
    #[serde(other)]
    Geist,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MotionMode {
    Fluid,
    BatterySaver,
    #[default]
    #[serde(other)]
    Balanced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IslandPosition {
    Left,
    Right,
    LeftEdge,
    RightEdge,
    #[default]
    #[serde(other)]
    Center,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TriState {
    On,
    Off,
    #[default]
    #[serde(other)]
    System,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AccessibilityConfig {
    pub text_size: i32,
    /// "Same as Windows": follow the system text size instead of `text_size`.
    pub text_size_auto: bool,
    pub higher_contrast: TriState,
    pub reduce_motion: TriState,
    pub longer_notices: bool,
}

impl Default for AccessibilityConfig {
    fn default() -> Self {
        Self {
            text_size: 0,
            text_size_auto: true,
            higher_contrast: TriState::System,
            reduce_motion: TriState::System,
            longer_notices: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppRuleAction {
    Strip,
    Hidden,
    #[default]
    #[serde(other)]
    Normal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRule {
    pub app: String,
    pub action: AppRuleAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameStripBackground {
    Glass,
    None,
    #[default]
    #[serde(other)]
    Black,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandGames {
    pub gamer_overlay: bool,
    pub everywhere: bool,
    pub any_fullscreen: bool,
    pub show_fps: bool,
    pub show_frametime: bool,
    pub show_cpu: bool,
    pub show_gpu: bool,
    pub show_ram: bool,
    pub show_network: bool,
    pub show_upload: bool,
    pub show_clock: bool,
    pub show_bars: bool,
    pub background: GameStripBackground,
    pub app_rules: Vec<AppRule>,
}

impl Default for IslandGames {
    fn default() -> Self {
        Self {
            gamer_overlay: false,
            everywhere: false,
            any_fullscreen: false,
            show_fps: true,
            show_frametime: false,
            show_cpu: true,
            show_gpu: true,
            show_ram: true,
            show_network: true,
            show_upload: true,
            show_clock: true,
            show_bars: false,
            background: GameStripBackground::Black,
            app_rules: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WidgetKind {
    Timer,
    Weather,
    Stats,
    WorldClock,
    Todos,
    Photos,
    Batteries,
    AnalogClock,
    SimpleWeather,
    Text,
    Note,
    Countdown,
    Calculator,
    Currency,
    Sites,
    Ping,
    GameTime,
    ScreenTime,
    AirQuality,
    SunMoon,
    Progress,
    MusicCover,
    Vinyl,
    Ticker,
    #[default]
    #[serde(other)]
    Date,
}

/// How long a reminder keeps ringing.
/// Smallest and largest size of a widget on the desktop, in percent.
pub const DESKTOP_WIDGET_MIN_PERCENT: u32 = 60;
pub const DESKTOP_WIDGET_MAX_PERCENT: u32 = 250;
/// Most widgets pinned to the desktop at once (one per kind).
pub const DESKTOP_WIDGET_LIMIT: usize = 12;

/// The colour of the glass of a widget on the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeskTint {
    Dark,
    Blue,
    Violet,
    Green,
    Orange,
    Red,
    /// No glass at all: only the widget's own drawing.
    Clear,
    #[default]
    #[serde(other)]
    Glass,
}

/// A widget fixed to the desktop, under the windows. `x` and `y` are the top
/// left corner in screen DIPs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DesktopWidget {
    pub kind: WidgetKind,
    pub x: i32,
    pub y: i32,
    pub size_percent: u32,
    pub tint: DeskTint,
}

impl Default for DesktopWidget {
    fn default() -> Self {
        Self {
            kind: WidgetKind::Date,
            x: 80,
            y: 80,
            size_percent: 100,
            tint: DeskTint::Glass,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReminderSound {
    Once,
    Off,
    #[default]
    #[serde(other)]
    UntilReply,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeatherLook {
    Colorful,
    #[default]
    #[serde(other)]
    Minimal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeFormat {
    H12,
    H24,
    #[default]
    #[serde(other)]
    System,
}

pub const MAX_TODOS: usize = 20;
pub const MAX_TODO_LENGTH: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub text: String,
    pub done: bool,
}

/// Incremental operation on `island.widgets.todos`, applied against disk state
/// inside [`update`] so concurrent changes in the island are never overwritten.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TodoOp {
    Add {
        text: String,
    },
    Toggle {
        index: usize,
        expected_text: String,
    },
    Edit {
        index: usize,
        expected_text: String,
        new_text: String,
    },
    Move {
        index: usize,
        expected_text: String,
        delta: i8,
    },
    Remove {
        index: usize,
        expected_text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderItem {
    pub title: String,
    pub at_unix: u64,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandWidgets {
    pub enabled: bool,
    pub chosen: Vec<WidgetKind>,
    pub time_format: TimeFormat,
    pub calendar_ics_url: String,
    pub weather_location: String,
    /// Ask Windows where this PC is instead of using a typed place.
    pub use_my_location: bool,
    pub weather_fahrenheit: bool,
    pub stats_fahrenheit: bool,
    pub network_in_bits: bool,
    pub focus_minutes: u32,
    pub break_minutes: u32,
    pub world_clock_cities: [String; 3],
    pub note_text: String,
    pub text_widget: String,
    pub countdown_title: String,
    pub countdown_date: String,
    pub currency_watch: String,
    pub sites_watch: String,
    pub ping_host: String,
    pub todos: Vec<TodoItem>,
    pub calc_line: String,
    pub calc_answer: String,
    pub photos_folder: String,
    pub reminders: Vec<ReminderItem>,
    pub reminder_sound: ReminderSound,
    pub weather_look: WeatherLook,
    /// Symbols of the price widget, optionally with an alert (`BTC>70000`).
    pub tickers: Vec<String>,
    /// Widgets fixed to the desktop (one per kind).
    pub desktop: Vec<DesktopWidget>,
    /// The desktop widgets cannot be moved.
    pub lock_desktop: bool,
    /// The desktop widgets snap to a grid and to the screen edges.
    pub snap_desktop: bool,
}

impl Default for IslandWidgets {
    fn default() -> Self {
        Self {
            enabled: true,
            chosen: vec![
                WidgetKind::Date,
                WidgetKind::Timer,
                WidgetKind::Weather,
                WidgetKind::Stats,
            ],
            time_format: TimeFormat::System,
            calendar_ics_url: String::new(),
            weather_location: String::new(),
            use_my_location: false,
            weather_fahrenheit: false,
            stats_fahrenheit: false,
            network_in_bits: false,
            focus_minutes: 25,
            break_minutes: 5,
            world_clock_cities: [String::new(), String::new(), String::new()],
            note_text: String::new(),
            text_widget: "Pixel Isla".into(),
            countdown_title: String::new(),
            countdown_date: String::new(),
            currency_watch: "USD: EUR, GBP".into(),
            sites_watch: String::new(),
            ping_host: "1.1.1.1".into(),
            todos: Vec::new(),
            calc_line: String::new(),
            calc_answer: "0".into(),
            photos_folder: String::new(),
            reminders: Vec::new(),
            // Silent by default: the user does not want noises on the PC.
            reminder_sound: ReminderSound::Off,
            weather_look: WeatherLook::Minimal,
            tickers: Vec::new(),
            desktop: Vec::new(),
            lock_desktop: false,
            snap_desktop: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPin {
    pub name: String,
    pub url: String,
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandWeb {
    pub enabled: bool,
    pub pins: Vec<WebPin>,
    /// Chrome Web Store links of the extensions to load.
    pub extensions: Vec<String>,
    /// Unpacked extension folders (with a `manifest.json`).
    pub extension_folders: Vec<String>,
}

impl Default for IslandWeb {
    fn default() -> Self {
        Self {
            enabled: false,
            extensions: Vec::new(),
            extension_folders: Vec::new(),
            pins: vec![
                WebPin {
                    name: "YT Music".into(),
                    url: "https://music.youtube.com".into(),
                    color: "#7A1616".into(),
                },
                WebPin {
                    name: "YouTube".into(),
                    url: "https://www.youtube.com".into(),
                    color: "#7A1616".into(),
                },
                WebPin {
                    name: "Spotify".into(),
                    url: "https://open.spotify.com".into(),
                    color: "#14532D".into(),
                },
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandCalls {
    pub enabled: bool,
    pub call_timer: bool,
    pub meeting_countdown: bool,
    pub camera_enabled: bool,
}

impl Default for IslandCalls {
    fn default() -> Self {
        Self {
            enabled: true,
            call_timer: true,
            meeting_countdown: true,
            camera_enabled: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenVideo {
    pub monitor: String,
    pub file: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LiveWallpaperConfig {
    pub enabled: bool,
    pub file: String,
    /// A video for one screen only; the others use `file`.
    pub screens: Vec<ScreenVideo>,
    pub hue: i32,
    pub saturation: u32,
    pub brightness: i32,
    pub contrast: u32,
}

impl Default for LiveWallpaperConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            file: String::new(),
            screens: Vec::new(),
            hue: 0,
            saturation: 100,
            brightness: 0,
            contrast: 100,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandStreaming {
    pub obs_enabled: bool,
    pub obs_auto: bool,
    #[serde(deserialize_with = "obs_port")]
    pub obs_port: u16,
    pub obs_password: String,
    pub chat_overlay: bool,
    pub chat_twitch: String,
    pub chat_youtube: String,
    pub chat_popups: bool,
    pub chat_background: String,
    pub chat_opacity: u32,
    pub chat_text_color: String,
    pub chat_text_size: u32,
    /// Where the chat sits on its screen, in device-independent pixels.
    /// A zero size means «not placed yet»: the chat opens in a default spot.
    pub chat_bounds: ChatBounds,
    /// Folder where recordings and captures are exported; empty = the user's Videos folder.
    pub export_folder: String,
}

/// A window rectangle in device-independent pixels, relative to the primary screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

const OBS_PORT: u16 = 4455;

fn obs_port<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(OBS_PORT))
}

impl Default for IslandStreaming {
    fn default() -> Self {
        Self {
            obs_enabled: false,
            obs_auto: true,
            obs_port: OBS_PORT,
            obs_password: String::new(),
            chat_overlay: false,
            chat_twitch: String::new(),
            chat_youtube: String::new(),
            chat_popups: false,
            chat_background: "#0B0B0C".into(),
            chat_opacity: 92,
            chat_text_color: "#F5F5F7".into(),
            chat_text_size: 14,
            chat_bounds: ChatBounds::default(),
            export_folder: String::new(),
        }
    }
}

/// The phone as a trackpad, remote and launcher.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandDeck {
    pub enabled: bool,
}

/// Video, photo and script helpers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandTools {
    /// Render folders watched for growing files, separated by `;`.
    pub export_folders: String,
    pub night_light_warning: bool,
}

impl Default for IslandTools {
    fn default() -> Self {
        Self {
            export_folders: String::new(),
            night_light_warning: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IslandConfig {
    pub shape: IslandShape,
    pub size_percent: u32,
    pub open_size_percent: u32,
    pub top_gap: u32,
    pub corner_roundness: u32,
    pub surface: SurfaceTheme,
    pub glass_blur: u32,
    pub desktop_snow: bool,
    pub accent: AccentColor,
    pub font: FontFamily,
    pub motion: MotionMode,
    pub position: IslandPosition,
    pub edge_margin: u32,
    pub side_position_percent: u32,
    pub monitor: String,
    pub all_monitors: bool,
    pub hidden_until_hover: bool,
    pub reverse_scroll: bool,
    pub last_panel: String,
    pub hide_from_captures: bool,
    pub glass_in_recordings: bool,
    pub hover_delay_ms: u32,
    pub speed: IslandSpeed,
    pub slim_when_covered: bool,
    pub hide_in_fullscreen: bool,
    pub idle: IslandIdle,
    pub open_on: IslandOpenOn,
    pub accessibility: AccessibilityConfig,
    pub music: IslandMusic,
    pub hud: IslandHud,
    pub notifications: IslandNotifications,
    pub shelf: IslandShelf,
    pub clipboard: IslandClipboard,
    pub controls: IslandControls,
    pub launcher: IslandLauncher,
    pub widgets: IslandWidgets,
    pub games: IslandGames,
    pub web: IslandWeb,
    pub calls: IslandCalls,
    pub live_wallpaper: LiveWallpaperConfig,
    pub streaming: IslandStreaming,
    pub agents: IslandAgents,
    pub ai_limits: bool,
    pub hotkeys: IslandHotkeys,
    pub api: IslandApi,
    /// Apps that never light the microphone/camera/screen dot.
    pub ignore_sensor_apps: Vec<String>,
    pub deck: IslandDeck,
    pub tools: IslandTools,
}

impl Default for IslandConfig {
    fn default() -> Self {
        Self {
            shape: IslandShape::Notch,
            size_percent: 106,
            open_size_percent: 100,
            top_gap: 6,
            corner_roundness: 100,
            surface: SurfaceTheme::Black,
            glass_blur: 50,
            desktop_snow: true,
            accent: AccentColor::White,
            font: FontFamily::Geist,
            motion: MotionMode::Balanced,
            position: IslandPosition::Center,
            edge_margin: 24,
            side_position_percent: 50,
            monitor: String::new(),
            all_monitors: false,
            hidden_until_hover: false,
            reverse_scroll: false,
            last_panel: String::new(),
            hide_from_captures: false,
            glass_in_recordings: false,
            hover_delay_ms: 150,
            speed: IslandSpeed::Normal,
            slim_when_covered: true,
            hide_in_fullscreen: true,
            idle: IslandIdle::Clock,
            open_on: IslandOpenOn::Last,
            accessibility: AccessibilityConfig::default(),
            music: IslandMusic::default(),
            hud: IslandHud::default(),
            notifications: IslandNotifications::default(),
            shelf: IslandShelf::default(),
            clipboard: IslandClipboard::default(),
            controls: IslandControls::default(),
            launcher: IslandLauncher::default(),
            widgets: IslandWidgets::default(),
            games: IslandGames::default(),
            web: IslandWeb::default(),
            calls: IslandCalls::default(),
            live_wallpaper: LiveWallpaperConfig::default(),
            streaming: IslandStreaming::default(),
            agents: IslandAgents::default(),
            ai_limits: true,
            hotkeys: IslandHotkeys::default(),
            api: IslandApi::default(),
            ignore_sensor_apps: Vec::new(),
            deck: IslandDeck::default(),
            tools: IslandTools::default(),
        }
    }
}

impl Config {
    /// Brings out-of-range values (a hand-edited file) back into range.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.island.size_percent = self.island.size_percent.clamp(70, 150);
        self.island.open_size_percent = self.island.open_size_percent.clamp(70, 150);
        self.island.top_gap = self.island.top_gap.clamp(0, 40);
        self.island.corner_roundness = self.island.corner_roundness.min(100);
        self.island.glass_blur = self.island.glass_blur.min(100);
        self.island.edge_margin = self.island.edge_margin.min(200);
        self.island.side_position_percent = self.island.side_position_percent.clamp(10, 90);
        self.island.hover_delay_ms = self.island.hover_delay_ms.clamp(0, 1000);
        self.island.accessibility.text_size = self.island.accessibility.text_size.clamp(-2, 4);
        self.island.notifications.seconds = self.island.notifications.seconds.clamp(1, 30);
        self.island
            .music
            .media_source_apps
            .retain(|a| !a.trim().is_empty());
        for app in &mut self.island.music.media_source_apps {
            *app = app.trim().to_owned();
        }
        self.island.widgets.focus_minutes = self.island.widgets.focus_minutes.clamp(1, 120);
        self.island.widgets.break_minutes = self.island.widgets.break_minutes.clamp(1, 60);
        let mut chosen = Vec::new();
        for kind in self.island.widgets.chosen.drain(..) {
            if !chosen.contains(&kind) && chosen.len() < 4 {
                chosen.push(kind);
            }
        }
        if chosen.is_empty() {
            chosen = IslandWidgets::default().chosen;
        }
        self.island.widgets.chosen = chosen;
        let mut desktop: Vec<DesktopWidget> = Vec::new();
        for mut widget in self.island.widgets.desktop.drain(..) {
            if desktop.iter().all(|other| other.kind != widget.kind)
                && desktop.len() < DESKTOP_WIDGET_LIMIT
            {
                widget.size_percent = widget
                    .size_percent
                    .clamp(DESKTOP_WIDGET_MIN_PERCENT, DESKTOP_WIDGET_MAX_PERCENT);
                desktop.push(widget);
            }
        }
        self.island.widgets.desktop = desktop;
        self.island
            .games
            .app_rules
            .retain(|r| !r.app.trim().is_empty());
        for rule in &mut self.island.games.app_rules {
            rule.app = rule.app.trim().to_owned();
        }
        self.island.web.pins.retain(|p| is_valid_web_url(&p.url));
        for pin in &mut self.island.web.pins {
            pin.name = pin.name.trim().to_owned();
            pin.url = pin.url.trim().to_owned();
        }
        self.island.live_wallpaper.hue = self.island.live_wallpaper.hue.clamp(-180, 180);
        self.island.live_wallpaper.saturation = self.island.live_wallpaper.saturation.min(200);
        self.island.live_wallpaper.brightness =
            self.island.live_wallpaper.brightness.clamp(-100, 100);
        self.island.live_wallpaper.contrast = self.island.live_wallpaper.contrast.min(200);
        self.island.live_wallpaper.screens.truncate(16);
        if self.island.streaming.obs_port < 1024 {
            self.island.streaming.obs_port = OBS_PORT;
        }
        self.island.streaming.chat_opacity = self.island.streaming.chat_opacity.min(100);
        let bounds = &mut self.island.streaming.chat_bounds;
        bounds.width = bounds.width.min(4000);
        bounds.height = bounds.height.min(4000);
        self.island.streaming.chat_text_size = self.island.streaming.chat_text_size.clamp(10, 24);
        self.island.clipboard.history_size = self.island.clipboard.history_size.clamp(5, 100);
        self.island.clipboard.keep_hours = self.island.clipboard.keep_hours.min(720);
        let mut seen_snippets = Vec::new();
        for snippet in self.island.clipboard.snippets.drain(..) {
            let trimmed = snippet.trim().to_owned();
            if !trimmed.is_empty() && !seen_snippets.contains(&trimmed) {
                seen_snippets.push(trimmed);
            }
        }
        self.island.clipboard.snippets = seen_snippets;
        for app in &mut self.island.launcher.apps {
            *app = app.trim().to_owned();
        }
        for slot in &mut self.island.hotkeys.launcher_slots {
            *slot = slot.trim().to_owned();
        }
        if self.island.api.port < 1024 {
            self.island.api.port = ISLAND_PORT;
        }
        let mut seen_agents = Vec::new();
        for name in self.island.agents.custom_agents.drain(..) {
            let clean: String = name
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(32)
                .collect();
            if !clean.is_empty()
                && !seen_agents
                    .iter()
                    .any(|e: &String| e.eq_ignore_ascii_case(&clean))
            {
                seen_agents.push(clean);
            }
        }
        self.island.agents.custom_agents = seen_agents;
        trim_list(&mut self.island.ignore_sensor_apps);
        trim_list(&mut self.island.web.extensions);
        trim_list(&mut self.island.web.extension_folders);
        trim_list(&mut self.island.widgets.tickers);
        self.island.widgets.calc_line = self
            .island
            .widgets
            .calc_line
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        self.island.widgets.calc_answer = self
            .island
            .widgets
            .calc_answer
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        if self.island.widgets.calc_answer.is_empty() {
            self.island.widgets.calc_answer = "0".into();
        }
        self.island.tools.export_folders = self.island.tools.export_folders.trim().to_owned();
        self.island
            .live_wallpaper
            .screens
            .retain(|s| !s.monitor.trim().is_empty() && !s.file.trim().is_empty());
        self.bar.scale = self.bar.scale.clamp(80, 200);
        self.bar.magnify = self.bar.magnify.clamp(100, 200);
        self.bar.widgets.weather_city = self.bar.widgets.weather_city.trim().to_owned();
        self.bar.widgets.github_name = self.bar.widgets.github_name.trim().to_owned();
        self.bar.widgets.gif_file = self.bar.widgets.gif_file.trim().to_owned();
        self.bar.widgets.webs.retain(|w| is_valid_web_url(&w.url));
        for web in &mut self.bar.widgets.webs {
            web.name = web.name.trim().to_owned();
            web.url = web.url.trim().to_owned();
        }
        self
    }
}

/// Trims every entry and drops the empty and repeated ones, keeping the order.
fn trim_list(list: &mut Vec<String>) {
    let mut seen: Vec<String> = Vec::new();
    for item in list.drain(..) {
        let item = item.trim().to_owned();
        if !item.is_empty() && !seen.iter().any(|s| s.eq_ignore_ascii_case(&item)) {
            seen.push(item);
        }
    }
    *list = seen;
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            language: Language::Auto,
            software_rendering: true,
            island: IslandConfig::default(),
            bar: BarConfig::default(),
            pinned: Vec::new(),
            taskbar_pins: None,
            start_pins: None,
        }
    }
}

/// Default configuration used by Settings' Reset action.
#[must_use]
pub fn reset_defaults() -> Config {
    Config::default()
}

#[must_use]
pub fn default_path() -> PathBuf {
    PathBuf::from(env::var_os("APPDATA").unwrap_or_default())
        .join("PixelIsla")
        .join("config.json")
}

/// Reads the configuration. Returns `Ok(None)` if the file does not exist yet.
pub fn load(path: &Path) -> Result<Option<Config>, ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    serde_json::from_str(&text)
        .map(|config: Config| Some(config.sanitized()))
        .map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
}

/// Starts again from the defaults when the file is damaged, after copying it next to
/// itself as `config.danado-N.json`. A file that can be read is left as it is.
pub fn replace_damaged(path: &Path) -> Result<Config, ConfigError> {
    let _lock = lock_for_write(path)?;
    match load(path) {
        Ok(Some(config)) => return Ok(config),
        Ok(None) => {}
        Err(error) if error.is_damaged_file() => {
            let copy = (1u32..)
                .map(|n| path.with_extension(format!("danado-{n}.json")))
                .find(|copy| !copy.exists())
                .unwrap_or_else(|| path.with_extension("danado.json"));
            fs::copy(path, copy).map_err(|source| ConfigError::Io {
                path: path.to_owned(),
                source,
            })?;
        }
        Err(error) => return Err(error),
    }
    let config = reset_defaults();
    write_config(path, &config)?;
    Ok(config)
}

/// Replaces the configuration under the same lock used by incremental edits.
pub fn save(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let _lock = lock_for_write(path)?;
    write_config(path, config)
}

/// Reads, changes and publishes one version while other writers wait. Readers
/// can still load the last complete version without acquiring the lock.
pub fn update(
    path: &Path,
    edit: impl FnOnce(Option<Config>) -> Result<Config, ConfigError>,
) -> Result<Config, ConfigError> {
    let _lock = lock_for_write(path)?;
    let config = edit(load(path)?)?.sanitized();
    write_config(path, &config)?;
    Ok(config)
}

/// Resolves a task by `(index, expected_text)`, falling back to a unique text
/// match if indices shifted. Returns `None` if missing or ambiguous.
#[must_use]
pub fn resolve_todo_index(todos: &[TodoItem], index: usize, expected_text: &str) -> Option<usize> {
    if todos
        .get(index)
        .is_some_and(|item| item.text == expected_text)
    {
        return Some(index);
    }
    let mut matches = todos
        .iter()
        .enumerate()
        .filter_map(|(i, item)| (item.text == expected_text).then_some(i));
    let only = matches.next()?;
    matches.next().is_none().then_some(only)
}

fn clean_todo_text(raw: &str) -> String {
    raw.trim().chars().take(MAX_TODO_LENGTH).collect()
}

/// Applies one incremental [`TodoOp`] to the on-disk configuration under the
/// write lock and returns the resulting list of tasks.
pub fn apply_todo_op(path: &Path, op: TodoOp) -> Result<Vec<TodoItem>, ConfigError> {
    let config = update(path, |saved| {
        let mut config = saved.unwrap_or_default();
        let todos = &mut config.island.widgets.todos;
        match op {
            TodoOp::Add { text } => {
                let clean = clean_todo_text(&text);
                if !clean.is_empty() && todos.len() < MAX_TODOS {
                    todos.push(TodoItem {
                        text: clean,
                        done: false,
                    });
                }
            }
            TodoOp::Toggle {
                index,
                expected_text,
            } => {
                if let Some(i) = resolve_todo_index(todos, index, &expected_text) {
                    todos[i].done = !todos[i].done;
                }
            }
            TodoOp::Edit {
                index,
                expected_text,
                new_text,
            } => {
                let clean = clean_todo_text(&new_text);
                if !clean.is_empty()
                    && let Some(i) = resolve_todo_index(todos, index, &expected_text)
                {
                    todos[i].text = clean;
                }
            }
            TodoOp::Move {
                index,
                expected_text,
                delta,
            } => {
                if matches!(delta, -1 | 1)
                    && let Some(i) = resolve_todo_index(todos, index, &expected_text)
                {
                    let target = if delta < 0 {
                        i.checked_sub(1)
                    } else {
                        (i + 1 < todos.len()).then_some(i + 1)
                    };
                    if let Some(t) = target {
                        let item = todos.remove(i);
                        todos.insert(t, item);
                    }
                }
            }
            TodoOp::Remove {
                index,
                expected_text,
            } => {
                if let Some(i) = resolve_todo_index(todos, index, &expected_text) {
                    todos.remove(i);
                }
            }
        }
        Ok(config)
    })?;
    Ok(config.island.widgets.todos)
}

/// Updates only preferences explicitly changed in Settings.
pub fn update_preferences(
    path: &Path,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<Config, ConfigError> {
    update(path, |saved| {
        let mut fields = serde_json::to_value(saved.unwrap_or_default())?;
        if let Some(fields) = fields.as_object_mut() {
            for (key, value) in patch {
                if fields.contains_key(&key)
                    && !matches!(
                        key.as_str(),
                        "version" | "pinned" | "taskbarPins" | "startPins"
                    )
                {
                    if matches!(key.as_str(), "island" | "bar")
                        && let Some(current) = fields
                            .get_mut(&key)
                            .and_then(serde_json::Value::as_object_mut)
                        && let serde_json::Value::Object(changes) = value
                    {
                        merge_json_object(current, changes);
                    } else {
                        fields.insert(key, value);
                    }
                }
            }
        }
        serde_json::from_value(fields).map_err(|source| ConfigError::Parse {
            path: path.to_owned(),
            source,
        })
    })
}

fn merge_json_object(
    current: &mut serde_json::Map<String, serde_json::Value>,
    changes: serde_json::Map<String, serde_json::Value>,
) {
    for (key, value) in changes {
        if let Some(existing) = current
            .get_mut(&key)
            .and_then(serde_json::Value::as_object_mut)
            && let serde_json::Value::Object(nested) = value
        {
            merge_json_object(existing, nested);
        } else {
            current.insert(key, value);
        }
    }
}

fn lock_for_write(path: &Path) -> Result<File, ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(io_error)?;
    }
    // Lock a separate file so the atomic rename cannot replace the lock.
    // Closing the handle releases it, including when a process exits.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("json.lock"))
        .map_err(io_error)?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_millis(80) => {
                thread::sleep(Duration::from_millis(4));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io_error(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Ajustes y Pixel Isla están guardando la configuración",
                )));
            }
            Err(TryLockError::Error(error)) => return Err(io_error(error)),
        }
    }
}

fn write_config(path: &Path, config: &Config) -> Result<(), ConfigError> {
    let io_error = |source| ConfigError::Io {
        path: path.to_owned(),
        source,
    };
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, serde_json::to_string_pretty(config)?).map_err(io_error)?;
    fs::rename(&temporary, path).map_err(io_error)
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_widgets_are_cleaned_when_the_config_loads() {
        let mut cfg = Config::default();
        assert!(cfg.island.widgets.desktop.is_empty());
        assert!(!cfg.island.widgets.lock_desktop);
        let spot = |kind, size| DesktopWidget {
            kind,
            x: 40,
            y: -20,
            size_percent: size,
            tint: DeskTint::Glass,
        };
        cfg.island.widgets.desktop = vec![
            spot(WidgetKind::Stats, 5000),
            spot(WidgetKind::Stats, 100), // one per kind: the second is dropped
            spot(WidgetKind::Date, 1),
        ];
        let cfg = cfg.sanitized();
        let sizes: Vec<u32> = cfg
            .island
            .widgets
            .desktop
            .iter()
            .map(|w| w.size_percent)
            .collect();
        assert_eq!(
            sizes,
            [DESKTOP_WIDGET_MAX_PERCENT, DESKTOP_WIDGET_MIN_PERCENT]
        );
        let json = serde_json::to_string(&cfg.island.widgets).unwrap_or_default();
        assert!(
            json.contains("\"desktop\"") && json.contains("\"lockDesktop\""),
            "{json}"
        );
    }

    #[test]
    fn no_more_than_the_limit_of_desktop_widgets_are_kept() {
        let mut cfg = Config::default();
        cfg.island.widgets.desktop = [
            WidgetKind::Date,
            WidgetKind::Timer,
            WidgetKind::Weather,
            WidgetKind::Stats,
            WidgetKind::WorldClock,
            WidgetKind::Todos,
            WidgetKind::Photos,
            WidgetKind::Batteries,
            WidgetKind::AnalogClock,
            WidgetKind::SimpleWeather,
            WidgetKind::Text,
            WidgetKind::Note,
            WidgetKind::Countdown,
            WidgetKind::Calculator,
        ]
        .into_iter()
        .map(|kind| DesktopWidget {
            kind,
            ..DesktopWidget::default()
        })
        .collect();
        assert_eq!(
            cfg.sanitized().island.widgets.desktop.len(),
            DESKTOP_WIDGET_LIMIT
        );
    }

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("pixel-isla-config-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("config.json")
    }

    #[test]
    fn load_should_return_none_when_file_is_missing() {
        assert_eq!(load(&scratch("missing")).ok(), Some(None));
    }

    #[test]
    fn save_then_load_should_round_trip() {
        let path = scratch("roundtrip");
        let mut config = Config {
            language: Language::Es,
            ..Config::default()
        };
        config.island.size_percent = 120;
        save(&path, &config).ok();
        assert_eq!(load(&path).ok().flatten(), Some(config));
    }

    #[test]
    fn a_busy_writer_keeps_the_last_complete_configuration() -> Result<(), ConfigError> {
        let path = scratch("busy");
        let saved = Config::default();
        save(&path, &saved)?;
        let held = lock_for_write(&path)?;
        let err = update_preferences(
            &path,
            serde_json::Map::from_iter([("language".into(), serde_json::json!("en"))]),
        );
        assert!(matches!(err, Err(ConfigError::Io { .. })));
        drop(held);
        assert_eq!(load(&path)?, Some(saved));
        Ok(())
    }

    #[test]
    fn supported_languages_round_trip_without_changing_other_settings()
    -> Result<(), serde_json::Error> {
        for (raw, lang) in [
            ("auto", Language::Auto),
            ("es", Language::Es),
            ("en", Language::En),
            ("fr", Language::Fr),
            ("zh", Language::Zh),
            ("hi", Language::Hi),
            ("ar", Language::Ar),
            ("bn", Language::Bn),
            ("pt", Language::Pt),
        ] {
            let config: Config = serde_json::from_str(&format!(r#"{{"language":"{raw}"}}"#))?;
            assert_eq!(config.language, lang);
            let serialized = serde_json::to_value(&config)?;
            assert_eq!(serialized["language"], raw);
        }
        Ok(())
    }

    #[test]
    fn load_should_read_an_unknown_language_as_auto() {
        let config: Config = serde_json::from_str(r#"{"language":"xx"}"#).unwrap_or_default();
        assert_eq!(config.language, Language::Auto);
    }

    #[test]
    fn load_should_fail_on_invalid_json() {
        let path = scratch("invalid");
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&path, "{bad json");
        assert!(matches!(load(&path), Err(ConfigError::Parse { .. })));
    }

    #[test]
    fn island_uses_the_users_choices_by_default() {
        let island = Config::default().island;
        assert_eq!(
            (island.shape, island.size_percent, island.idle),
            (IslandShape::Notch, 106, IslandIdle::Clock)
        );
        assert_eq!(
            (
                island.top_gap,
                island.hover_delay_ms,
                island.notifications.seconds
            ),
            (6, 150, 5)
        );
        assert_eq!((island.api.enabled, island.api.port), (true, 47824));
        assert_eq!(
            island.hotkeys,
            IslandHotkeys {
                toggle: "Ctrl+Alt+I".into(),
                play_pause: "Ctrl+Alt+K".into(),
                hide: "Ctrl+Alt+U".into(),
                screenshot: "Ctrl+Alt+S".into(),
                mic_mute: "Ctrl+Alt+M".into(),
                color_pick: "Ctrl+Alt+C".into(),
                screen_record: "Ctrl+Alt+Shift+R".into(),
                next_output: "Ctrl+Alt+O".into(),
                timer: "Ctrl+Alt+T".into(),
                obs_record: "Ctrl+Alt+R".into(),
                obs_stream: String::new(),
                power_modes: String::new(),
                new_reminder: String::new(),
                chat: "Ctrl+Alt+Shift+C".into(),
                launcher_slots: std::array::from_fn(|_| String::new()),
            }
        );
    }

    #[test]
    fn the_new_settings_survive_a_round_trip_and_old_files_still_load() -> serde_json::Result<()> {
        let mut config = Config::default();
        config.island.ignore_sensor_apps =
            vec!["  zoom.exe ".into(), "ZOOM.exe".into(), String::new()];
        config.island.accessibility.text_size_auto = false;
        config.island.hotkeys.new_reminder = "Ctrl+Alt+Y".into();
        config.island.shelf.send_to_phone = false;
        config.island.widgets.reminder_sound = ReminderSound::Once;
        config.island.widgets.tickers = vec!["BTC>70000".into()];
        config.island.deck.enabled = true;
        config.island.tools.export_folders = " C:\\renders ".into();
        config.island.live_wallpaper.screens = vec![ScreenVideo {
            monitor: "m1".into(),
            file: "a.mp4".into(),
        }];
        config.bar.widgets.storage = true;
        let config = config.sanitized();
        assert_eq!(config.island.ignore_sensor_apps, vec!["zoom.exe"]);
        assert_eq!(config.island.tools.export_folders, "C:\\renders");
        let again: Config = serde_json::from_str(&serde_json::to_string(&config)?)?;
        assert_eq!(again, config);
        let old: Config =
            serde_json::from_str(r#"{"island":{"hotkeys":{"toggle":"Ctrl+Alt+I"}}}"#)?;
        assert!(old.island.accessibility.text_size_auto);
        assert_eq!(old.island.hotkeys.timer, "Ctrl+Alt+T");
        assert_eq!(
            old.island.widgets.reminder_sound,
            ReminderSound::Off,
            "silent by default"
        );
        Ok(())
    }

    #[test]
    fn a_file_without_island_loads_with_defaults() -> serde_json::Result<()> {
        let config: Config = serde_json::from_str("{}")?;
        assert_eq!(config.island, IslandConfig::default());
        Ok(())
    }

    #[test]
    fn island_keys_are_camel_case_and_nested() -> serde_json::Result<()> {
        let json = serde_json::to_value(Config::default())?;
        assert_eq!(json["island"]["sizePercent"], 106);
        assert_eq!(
            json["island"]["music"],
            serde_json::json!({
                "enabled": true,
                "visualizer": true,
                "visualizerStyle": "pixels",
                "albumColors": true,
                "siteLogo": true,
                "titleInPill": true,
                "progress": "wave",
                "mediaSourceMode": "all",
                "mediaSourceApps": [],
                "showLyrics": false,
                "lyricsDrawerLook": "cover"
            })
        );
        assert_eq!(json["island"]["hud"]["lockKeys"], true);
        assert_eq!(json["island"]["hud"]["replaceVolumeFlyout"], true);
        assert_eq!(json["island"]["hud"]["copied"], false);
        assert_eq!(json["island"]["hotkeys"]["playPause"], "Ctrl+Alt+K");
        assert_eq!(json["island"]["hotkeys"]["screenshot"], "Ctrl+Alt+S");
        assert_eq!(json["island"]["hotkeys"]["micMute"], "Ctrl+Alt+M");
        assert!(json["island"].get("enabled").is_none());
        Ok(())
    }

    #[test]
    fn unknown_island_choices_fall_back() -> serde_json::Result<()> {
        let config: Config = serde_json::from_str(
            r#"{"island":{"shape":"x","speed":"x","idle":"x","openOn":"x","music":{"progress":"x"}}}"#,
        )?;
        assert_eq!(config.island.shape, IslandShape::Notch);
        assert_eq!(config.island.speed, IslandSpeed::Normal);
        assert_eq!(config.island.idle, IslandIdle::Clock);
        assert_eq!(config.island.open_on, IslandOpenOn::Last);
        assert_eq!(config.island.music.progress, IslandProgress::Wave);
        Ok(())
    }

    #[test]
    fn out_of_range_island_numbers_are_clamped() {
        let mut low = Config::default();
        low.island.size_percent = 5;
        low.island.notifications.seconds = 0;
        low.island.api.port = 80;
        let low = low.sanitized();
        assert_eq!(low.island.size_percent, 70);
        assert_eq!(low.island.notifications.seconds, 1);
        assert_eq!(low.island.api.port, 47824);

        let mut high = Config::default();
        high.island.size_percent = 900;
        high.island.hover_delay_ms = 99999;
        high.island.top_gap = 500;
        high.island.notifications.seconds = 99;
        let high = high.sanitized();
        assert_eq!(high.island.size_percent, 150);
        assert_eq!(high.island.hover_delay_ms, 1000);
        assert_eq!(high.island.top_gap, 40);
        assert_eq!(high.island.notifications.seconds, 30);
    }

    #[test]
    fn an_impossible_island_port_keeps_the_rest_of_the_file() -> Result<(), serde_json::Error> {
        for port in ["70000", "-1", "\"x\"", "null"] {
            let json = format!(r#"{{"language":"es","island":{{"api":{{"port":{port}}}}}}}"#);
            let config: Config = serde_json::from_str(&json)?;
            assert_eq!(
                (config.language, config.island.api.port),
                (Language::Es, 47824)
            );
        }
        Ok(())
    }

    #[test]
    fn settings_patch_merges_island_in_depth() -> Result<(), ConfigError> {
        let path = scratch("island-deep-merge");
        let mut initial = Config::default();
        initial.island.size_percent = 120;
        save(&path, &initial)?;
        let patch = serde_json::Map::from_iter([(
            "island".into(),
            serde_json::json!({"music": {"progress": "simple"}}),
        )]);
        let saved = update_preferences(&path, patch)?;
        assert_eq!(saved.island.music.progress, IslandProgress::Simple);
        assert!(saved.island.music.visualizer);
        assert_eq!(saved.island.size_percent, 120);
        Ok(())
    }

    #[test]
    fn bar_uses_its_defaults_and_clamps_ranges() {
        let bar = Config::default().bar;
        assert!(bar.enabled);
        assert_eq!(bar.style, BarStyle::Floating);
        assert_eq!(bar.scale, 100);
        assert_eq!(bar.magnify, 146);
        assert!(bar.magnify_enabled);
        assert_eq!(bar.background, BarBackground::Glass);
        assert!(bar.hide_over_maximized);
        assert!(bar.all_screens);
        assert!(bar.apps_per_screen);
        assert!(bar.previews);
        assert!(bar.win_number);

        let mut low = Config::default();
        low.bar.scale = 10;
        low.bar.magnify = 50;
        let low = low.sanitized();
        assert_eq!((low.bar.scale, low.bar.magnify), (80, 100));

        let mut high = Config::default();
        high.bar.scale = 500;
        high.bar.magnify = 400;
        let high = high.sanitized();
        assert_eq!((high.bar.scale, high.bar.magnify), (200, 200));
    }

    #[test]
    fn unknown_bar_choices_fall_back_and_patch_merges_bar_preserving_pins()
    -> Result<(), ConfigError> {
        let parsed: Config = serde_json::from_str(r#"{"bar":{"style":"bogus","background":"x"}}"#)
            .map_err(|source| ConfigError::Parse {
                path: PathBuf::from("memory"),
                source,
            })?;
        assert_eq!(parsed.bar.style, BarStyle::Floating);
        assert_eq!(parsed.bar.background, BarBackground::Glass);

        let path = scratch("bar-deep-merge");
        let mut initial = Config {
            pinned: vec!["notepad.exe".into()],
            ..Config::default()
        };
        initial.bar.scale = 140;
        save(&path, &initial)?;
        let patch = serde_json::Map::from_iter([
            (
                "bar".into(),
                serde_json::json!({"style": "notch", "background": "black"}),
            ),
            ("pinned".into(), serde_json::json!([])),
            ("startPins".into(), serde_json::json!([])),
        ]);
        let saved = update_preferences(&path, patch)?;
        assert_eq!(saved.bar.style, BarStyle::Notch);
        assert_eq!(saved.bar.background, BarBackground::Black);
        assert_eq!(saved.bar.scale, 140);
        assert_eq!(saved.pinned, vec!["notepad.exe".to_string()]);
        assert_eq!(saved.start_pins, None);
        Ok(())
    }

    #[test]
    fn bar_widgets_defaults_and_web_url_validation() -> Result<(), ConfigError> {
        let widgets = Config::default().bar.widgets;
        assert!(widgets.limits);
        assert!(widgets.weather);
        assert!(widgets.weather_city.is_empty());
        assert_eq!(widgets.webs.len(), 1);
        assert_eq!(widgets.webs[0].name, "GitHub");
        assert_eq!(widgets.webs[0].url, "https://github.com");

        assert!(is_valid_web_url("https://github.com"));
        assert!(is_valid_web_url("http://localhost:3000/test"));
        assert!(is_valid_web_url("HTTPS://Example.org/path?a=1#top"));
        assert!(!is_valid_web_url(""));
        assert!(!is_valid_web_url("javascript:alert(1)"));
        assert!(!is_valid_web_url("file:///C:/Windows/cmd.exe"));
        assert!(!is_valid_web_url("cmd.exe"));
        assert!(!is_valid_web_url("https://"));
        assert!(!is_valid_web_url("https://bad host.com"));
        assert!(!is_valid_web_url("https://user@evil.com"));
        assert!(!is_valid_web_url("ftp://example.com"));

        let path = scratch("bar-widgets-patch");
        save(&path, &Config::default())?;
        let patch = serde_json::Map::from_iter([(
            "bar".into(),
            serde_json::json!({
                "widgets": {
                    "weatherCity": "  Sevilla  ",
                    "limits": false
                }
            }),
        )]);
        let saved = update_preferences(&path, patch)?;
        assert!(!saved.bar.widgets.limits);
        assert!(saved.bar.widgets.weather);
        assert_eq!(saved.bar.widgets.weather_city, "Sevilla");
        assert_eq!(saved.bar.widgets.webs.len(), 1);
        Ok(())
    }

    #[test]
    fn github_name_and_gif_file_of_the_bar_default_to_empty_and_are_trimmed()
    -> Result<(), ConfigError> {
        let defaults = Config::default();
        assert!(defaults.bar.widgets.github_name.is_empty());
        assert!(defaults.bar.widgets.gif_file.is_empty());
        let path = scratch("bar-github-gif");
        save(&path, &Config::default())?;
        let patch = serde_json::Map::from_iter([(
            "bar".into(),
            serde_json::json!({ "widgets": { "githubName": "  octocat ", "gifFile": " C:\\a\\b.gif " } }),
        )]);
        let saved = update_preferences(&path, patch)?;
        assert_eq!(saved.bar.widgets.github_name, "octocat");
        assert_eq!(saved.bar.widgets.gif_file, "C:\\a\\b.gif");
        Ok(())
    }

    #[test]
    fn accented_or_multibyte_web_urls_do_not_panic_and_sanitized_drops_invalid_webs() {
        assert!(!is_valid_web_url("áááááááá"));
        assert!(!is_valid_web_url("ñoñería.es"));
        assert!(!is_valid_web_url("éééé://example.com"));
        assert!(is_valid_web_url("HTTPS://github.com"));

        let mut cfg = Config::default();
        cfg.bar.widgets.webs = vec![
            WebShortcut {
                name: "Good".into(),
                url: "https://github.com".into(),
            },
            WebShortcut {
                name: "Bad".into(),
                url: "javascript:alert(1)".into(),
            },
            WebShortcut {
                name: "Accented".into(),
                url: "áááááááá".into(),
            },
        ];
        let clean = cfg.sanitized();
        assert_eq!(clean.bar.widgets.webs.len(), 1);
        assert_eq!(clean.bar.widgets.webs[0].url, "https://github.com");
    }

    #[test]
    fn tanda_a_idle_modes_and_hud_flags_round_trip() -> Result<(), serde_json::Error> {
        for (raw, mode) in [
            ("nothing", IslandIdle::Nothing),
            ("clock", IslandIdle::Clock),
            ("date", IslandIdle::Date),
            ("weather", IslandIdle::Weather),
            ("clockweather", IslandIdle::ClockWeather),
            ("battery", IslandIdle::Battery),
            ("system", IslandIdle::System),
            ("nextevent", IslandIdle::NextEvent),
        ] {
            let parsed: Config =
                serde_json::from_str(&format!(r#"{{"island":{{"idle":"{raw}"}}}}"#))?;
            assert_eq!(parsed.island.idle, mode);
            let serialized = serde_json::to_value(&parsed)?;
            assert_eq!(serialized["island"]["idle"], raw);
        }
        let hud = Config::default().island.hud;
        assert!(
            hud.volume
                && hud.replace_volume_flyout
                && hud.brightness
                && hud.battery
                && hud.battery_estimate
                && hud.lock_keys
                && hud.bluetooth
                && hud.microphone
                && !hud.copied
                && hud.downloads
                && hud.privacy_indicator
        );
        Ok(())
    }

    #[test]
    fn tanda_c_alttab_and_agents_round_trip_and_sanitize() -> Result<(), serde_json::Error> {
        for (raw, style) in [
            ("fan", AltTabStyle::Fan),
            ("ring", AltTabStyle::Ring),
            ("flip3d", AltTabStyle::Flip3d),
        ] {
            let parsed: Config = serde_json::from_str(&format!(
                r#"{{"bar":{{"altTabAnimation":true,"altTabStyle":"{raw}"}}}}"#
            ))?;
            assert!(parsed.bar.alt_tab_animation);
            assert_eq!(parsed.bar.alt_tab_style, style);
            let serialized = serde_json::to_value(&parsed)?;
            assert_eq!(serialized["bar"]["altTabStyle"], raw);
        }

        let mut cfg = Config::default();
        assert!(!cfg.bar.alt_tab_animation);
        assert_eq!(cfg.bar.alt_tab_style, AltTabStyle::Fan);
        assert!(!cfg.island.agents.enabled);
        assert!(cfg.island.agents.notify_done);
        assert!(cfg.island.agents.custom_agents.is_empty());

        cfg.island.agents.custom_agents = vec![
            "  MiAgente ".into(),
            "".into(),
            "miagente".into(),
            "Otro\nAgente".into(),
        ];
        let clean = cfg.sanitized();
        assert_eq!(
            clean.island.agents.custom_agents,
            vec!["MiAgente".to_string(), "OtroAgente".to_string()]
        );
        Ok(())
    }

    #[test]
    fn tanda_d_config_defaults_clamping_and_round_trip() -> Result<(), serde_json::Error> {
        let mut cfg = Config::default();
        assert!(cfg.island.shelf.enabled);
        assert!(cfg.island.shelf.captures_to_shelf);
        assert!(cfg.island.shelf.media_info_on_drop);
        assert!(cfg.island.clipboard.enabled);
        assert_eq!(cfg.island.clipboard.history_size, 12);
        assert_eq!(cfg.island.clipboard.keep_hours, 10);
        assert!(!cfg.island.clipboard.list_view);
        assert!(cfg.island.controls.enabled);
        assert_eq!(cfg.island.controls.power_row, PowerRowMode::Auto);
        assert!(cfg.island.launcher.enabled);
        assert!(cfg.island.launcher.record_microphone);
        assert!(cfg.island.launcher.record_pc_sound);
        assert_eq!(cfg.island.launcher.apps.len(), 6);
        assert_eq!(cfg.island.hotkeys.color_pick, "Ctrl+Alt+C");
        assert_eq!(cfg.island.hotkeys.screen_record, "Ctrl+Alt+Shift+R");
        assert_eq!(cfg.island.hotkeys.next_output, "Ctrl+Alt+O");

        cfg.island.clipboard.history_size = 2;
        cfg.island.clipboard.keep_hours = 9999;
        cfg.island.clipboard.snippets = vec!["  hola  ".into(), "".into(), "hola".into()];
        let clean = cfg.sanitized();
        assert_eq!(clean.island.clipboard.history_size, 5);
        assert_eq!(clean.island.clipboard.keep_hours, 720);
        assert_eq!(clean.island.clipboard.snippets, vec!["hola".to_string()]);

        let json = serde_json::to_string(&clean)?;
        let back: Config = serde_json::from_str(&json)?;
        assert_eq!(back, clean);
        Ok(())
    }

    #[test]
    fn tanda_e_config_defaults_sanitization_and_round_trip() -> Result<(), serde_json::Error> {
        let mut cfg = Config::default();
        assert_eq!(cfg.island.surface, SurfaceTheme::Black);
        assert_eq!(cfg.island.accent, AccentColor::White);
        assert_eq!(cfg.island.font, FontFamily::Geist);
        assert_eq!(cfg.island.corner_roundness, 100);
        assert_eq!(cfg.island.open_size_percent, 100);
        assert_eq!(cfg.island.position, IslandPosition::Center);
        assert_eq!(cfg.island.edge_margin, 24);
        assert_eq!(cfg.island.side_position_percent, 50);
        assert!(!cfg.island.hidden_until_hover);
        assert!(!cfg.island.reverse_scroll);
        assert_eq!(cfg.island.music.visualizer_style, VisualizerStyle::Pixels);
        assert_eq!(cfg.island.music.media_source_mode, MediaSourceMode::All);
        assert!(!cfg.island.music.show_lyrics);
        assert!(cfg.island.notifications.panel);
        assert!(!cfg.island.notifications.clock_time);
        assert_eq!(cfg.island.widgets.chosen.len(), 4);
        assert_eq!(cfg.island.widgets.focus_minutes, 25);
        assert_eq!(cfg.island.widgets.break_minutes, 5);
        assert_eq!(cfg.island.streaming.obs_port, 4455);

        cfg.island.open_size_percent = 999;
        cfg.island.corner_roundness = 250;
        cfg.island.side_position_percent = 2;
        cfg.island.widgets.focus_minutes = 0;
        cfg.island.widgets.chosen = vec![
            WidgetKind::Date,
            WidgetKind::Date,
            WidgetKind::Timer,
            WidgetKind::Weather,
            WidgetKind::Stats,
            WidgetKind::Ping,
        ];
        cfg.island.streaming.obs_port = 80;
        cfg.island.live_wallpaper.hue = 500;
        cfg.island.web.pins.push(WebPin {
            name: "Bad".into(),
            url: "javascript:alert(1)".into(),
            color: "#000".into(),
        });
        let clean = cfg.sanitized();
        assert_eq!(clean.island.open_size_percent, 150);
        assert_eq!(clean.island.corner_roundness, 100);
        assert_eq!(clean.island.side_position_percent, 10);
        assert_eq!(clean.island.widgets.focus_minutes, 1);
        assert_eq!(clean.island.widgets.chosen.len(), 4);
        assert_eq!(clean.island.streaming.obs_port, 4455);
        assert_eq!(clean.island.live_wallpaper.hue, 180);
        assert_eq!(clean.island.web.pins.len(), 3);

        let json = serde_json::to_string(&clean)?;
        let back: Config = serde_json::from_str(&json)?;
        assert_eq!(back, clean);
        Ok(())
    }

    #[test]
    fn calc_state_and_todos_done_round_trip_and_old_files_default() -> Result<(), serde_json::Error>
    {
        // Legacy config without calcLine/calcAnswer loads with safe defaults.
        let old: Config = serde_json::from_str(
            r#"{"island":{"deck":{"enabled":true},"widgets":{"todos":[{"text":"Comprar pan","done":true}]}}}"#,
        )?;
        assert!(old.island.deck.enabled);
        assert_eq!(old.island.widgets.calc_line, "");
        assert_eq!(old.island.widgets.calc_answer, "0");
        assert_eq!(old.island.widgets.todos.len(), 1);
        assert!(old.island.widgets.todos[0].done);

        let mut cfg = Config::default();
        cfg.island.widgets.calc_line = "7*6\n".into();
        cfg.island.widgets.calc_answer = "42".into();
        cfg.island.widgets.todos = vec![
            TodoItem {
                text: "A".into(),
                done: true,
            },
            TodoItem {
                text: "B".into(),
                done: false,
            },
        ];
        let clean = cfg.sanitized();
        assert_eq!(clean.island.widgets.calc_line, "7*6");
        assert_eq!(clean.island.widgets.calc_answer, "42");

        let val = serde_json::to_value(&clean)?;
        assert_eq!(val["island"]["widgets"]["calcLine"], "7*6");
        assert_eq!(val["island"]["widgets"]["calcAnswer"], "42");
        let back: Config = serde_json::from_value(val)?;
        assert_eq!(back, clean);
        Ok(())
    }

    #[test]
    fn apply_todo_op_preserves_island_toggle_and_handles_shifts_and_ambiguity()
    -> Result<(), ConfigError> {
        let dir = std::env::temp_dir().join(format!(
            "pixel-config-todo-op-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|source| ConfigError::Io {
            path: dir.clone(),
            source,
        })?;
        let path = dir.join("config.json");

        // Initial list on disk: "Comprar pan" (done: true, as if toggled in the island).
        let mut cfg = Config::default();
        cfg.island.widgets.todos = vec![TodoItem {
            text: "Comprar pan".into(),
            done: true,
        }];
        save(&path, &cfg)?;

        // Settings adds a new task while holding an older copy: the island's checkmark survives.
        let list = apply_todo_op(
            &path,
            TodoOp::Add {
                text: "Llamar".into(),
            },
        )?;
        assert_eq!(
            list,
            vec![
                TodoItem {
                    text: "Comprar pan".into(),
                    done: true,
                },
                TodoItem {
                    text: "Llamar".into(),
                    done: false,
                },
            ]
        );

        // Move "Llamar" up (index 1 -> 0).
        let list = apply_todo_op(
            &path,
            TodoOp::Move {
                index: 1,
                expected_text: "Llamar".into(),
                delta: -1,
            },
        )?;
        assert_eq!(list[0].text, "Llamar");
        assert_eq!(list[1].text, "Comprar pan");
        assert!(list[1].done);

        // Stale index (0 instead of 1) for unique text "Comprar pan" still finds it and edits it.
        let list = apply_todo_op(
            &path,
            TodoOp::Edit {
                index: 0,
                expected_text: "Comprar pan".into(),
                new_text: "Comprar leche".into(),
            },
        )?;
        assert_eq!(list[1].text, "Comprar leche");
        assert!(list[1].done);

        // Add duplicate "Llamar", then attempt stale-index remove on "Llamar" -> ambiguous, no-op.
        let _ = apply_todo_op(
            &path,
            TodoOp::Add {
                text: "Llamar".into(),
            },
        )?;
        let before = load(&path)?.unwrap_or_default().island.widgets.todos;
        let after = apply_todo_op(
            &path,
            TodoOp::Remove {
                index: 1,
                expected_text: "Llamar".into(),
            },
        )?;
        assert_eq!(after, before);

        // Exact index match on duplicate removes only that row.
        let after = apply_todo_op(
            &path,
            TodoOp::Remove {
                index: 2,
                expected_text: "Llamar".into(),
            },
        )?;
        assert_eq!(after.len(), 2);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_damaged_file_is_copied_before_starting_again() -> Result<(), Box<dyn std::error::Error>> {
        let dir = env::temp_dir().join(format!("pixel-isla-danado-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        let path = dir.join("config.json");
        for (n, broken) in [
            (1, &b"{ \"version\": 1, "[..]),
            (2, &[0xff, 0xfe, 0x00][..]),
        ] {
            fs::write(&path, broken)?;
            assert!(load(&path).is_err_and(|error| error.is_damaged_file()));
            assert_eq!(replace_damaged(&path)?, reset_defaults());
            assert_eq!(
                fs::read(dir.join(format!("config.danado-{n}.json")))?,
                broken
            );
        }
        // A good file is never replaced.
        let mut mine = Config::default();
        mine.bar.scale = 130;
        save(&path, &mine)?;
        assert_eq!(replace_damaged(&path)?.bar.scale, 130);
        assert!(!dir.join("config.danado-3.json").exists());
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn start_pins_are_apps_or_folders_in_the_file() -> Result<(), serde_json::Error> {
        let json = serde_json::json!({
            "startPins": ["a.exe", { "name": "Juegos", "apps": ["b.exe", "c.exe"] }]
        });
        let config: Config = serde_json::from_value(json.clone())?;
        assert_eq!(
            config.start_pins,
            Some(vec![
                StartPin::App("a.exe".into()),
                StartPin::Folder {
                    name: "Juegos".into(),
                    apps: vec!["b.exe".into(), "c.exe".into()],
                },
            ])
        );
        let back = serde_json::to_value(&config)?;
        assert_eq!(back["startPins"], json["startPins"]);
        assert_eq!(Config::default().start_pins, None);
        Ok(())
    }
}
