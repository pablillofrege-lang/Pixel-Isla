//! Pure geometry and hit-testing for the bottom bar.
//!
//! All base measurements are in logical DIPs at 100% bar scale (measured
//! at 125% Windows DPI and divided by 1.25). They are multiplied by
//! `scale_percent / 100.0` (user bar scale, default 100%)
//! and then by the monitor's Windows DPI scale at render time.

use pixel_config::BarPosition;

use crate::layout::Rect;

/// Base bar height at 100% bar scale, in logical DIPs.
pub const BASE_HEIGHT: f32 = 47.0;
/// Base app / Start icon size at 100% bar scale, in logical DIPs.
pub const BASE_ICON: f32 = 24.0;
/// Base horizontal pitch between app icons at 100% bar scale, in logical DIPs.
pub const BASE_PITCH: f32 = 44.0;
/// Base clock primary line (`HH:mm`) font size at 100% bar scale, in logical DIPs.
pub const BASE_TIME_FONT: f32 = 13.5;
/// Base clock secondary line (`dd/MM/yyyy`) font size at 100% bar scale, in logical DIPs.
pub const BASE_DATE_FONT: f32 = 11.5;
/// Base corner radius for Notch mode at 100% bar scale, in logical DIPs.
/// Floating mode uses full capsule ends (`height * 0.5`).
pub const BASE_RADIUS: f32 = 15.0;
/// Base bottom margin for floating mode at 100% bar scale, in logical DIPs (9 px / 1.25).
pub const BASE_FLOAT_GAP: f32 = 7.2;
/// Base bulge peak height above the pill top edge at 100% bar scale (14 px / 1.25).
pub const BASE_BULGE_HEIGHT: f32 = 11.2;
/// Base bulge half-width along the pill top edge at 100% bar scale (±200 px / 1.25).
pub const BASE_BULGE_HALF_WIDTH: f32 = 160.0;
/// Base pressed / preview-selected icon box dimensions at 100% bar scale (50×42 px / 1.25).
pub const BASE_PRESSED_BOX_W: f32 = 40.0;
pub const BASE_PRESSED_BOX_H: f32 = 33.6;
pub const BASE_PRESSED_BOX_R: f32 = 7.5;

/// Timings.
pub const DOCK_ENTER_MS: f32 = 100.0;
pub const DOCK_EXIT_MS: f32 = 150.0;
pub const SHOW_SLIDE_MS: f32 = 200.0;
pub const HIDE_LEAVE_DELAY_MS: u32 = 700;
pub const HIDE_LEAVE_SLIDE_MS: f32 = 150.0;
pub const HIDE_MAXIMIZE_SLIDE_MS: f32 = 100.0;
pub const PREVIEW_OPEN_DELAY_MS: u32 = 420;
pub const PREVIEW_FADE_IN_MS: f32 = 120.0;
pub const PREVIEW_LEAVE_DELAY_MS: u32 = 300;
pub const PREVIEW_FADE_OUT_MS: f32 = 300.0;
pub const TOOLTIP_DELAY_MS: u32 = 300;
/// Menu liquid birth duration (~160 ms: teardrop blob at 30 ms, settled by 150 ms).
pub const MENU_GELATIN_MS: f32 = 160.0;
/// Horizontal screen margin reserved on both sides combined (16 DIP each side).
pub const SCREEN_MARGIN_DIP: f32 = 32.0;
/// Base horizontal padding inside the pill on left and right edges, in DIPs.
const BASE_PAD_X: f32 = 9.0;
/// Base separator width (including horizontal breathing room), in DIPs.
const BASE_SEPARATOR_W: f32 = 13.0;
/// Base album-art cover size in the music widget, in DIPs.
const BASE_MUSIC_COVER: f32 = 28.0;
/// Base music block width (8 DIP lead + 28 DIP cover + play/pause), in DIPs.
const BASE_MUSIC_W: f32 = 62.0;
/// Base AI-limits ring diameter at 100% bar scale, in DIPs (design: 30 DIP).
pub const BASE_LIMIT_RING: f32 = 30.0;
/// Base horizontal padding around the limits group (6 DIP each side).
const BASE_LIMITS_PAD_X: f32 = 6.0;
/// Base gap between limit items (Full / PercentOnly vs RingsOnly).
const BASE_LIMITS_GAP_FULL: f32 = 12.0;
const BASE_LIMITS_GAP_RINGS: f32 = 8.0;
/// Base per-item width of a limit entry in each detail level.
pub const BASE_LIMIT_ITEM_FULL_W: f32 = 76.0; // 30 ring + 6 gap + 40 text (percent + reset)
pub const BASE_LIMIT_ITEM_PERCENT_W: f32 = 68.0; // 30 ring + 6 gap + 32 text (percent)
pub const BASE_LIMIT_ITEM_RING_W: f32 = BASE_LIMIT_RING;
/// Base weather widget width (6 pad + 24 icon + 5 gap + 28 temp + 6 pad).
pub const BASE_WEATHER_W: f32 = 69.0;
/// Reserved tray icon size & horizontal pitch between music toggle and chevron (part 4).
pub const BASE_TRAY_ICON: f32 = 16.0;
pub const BASE_TRAY_ICON_PITCH: f32 = 27.7;
/// Base tray chevron slot width.
const BASE_TRAY_W: f32 = 28.0;
/// Base keyboard input language indicator (`ESP`/`ENG`) width.
const BASE_INPUT_LANG_W: f32 = 34.0;
/// Base quick-settings (network + volume) block width.
const BASE_STATUS_W: f32 = 64.0;
/// Base clock (time + date) block width.
const BASE_CLOCK_W: f32 = 86.0;
/// Base notification bell slot width.
const BASE_BELL_W: f32 = 34.0;
/// Trailing separator slot after the notification bell (line at +8 DIP).
const BASE_END_SEP_W: f32 = 14.0;
const BASE_END_SEP_OFFSET: f32 = 8.0;
/// Base indicator dot dimensions (inactive short pill, active wider pill).
pub const BASE_IND_SHORT_W: f32 = 6.0;
pub const BASE_IND_ACTIVE_W: f32 = 16.5;
pub const BASE_IND_H: f32 = 3.3;
/// Gaussian falloff standard deviation in icon slots (σ ≈ 1 slot = 44 DIP).
const GAUSSIAN_SIGMA_SLOTS: f32 = 1.0;
/// Cutoff distance in icon slots beyond which magnification is exactly 1.0.
const GAUSSIAN_CUTOFF_SLOTS: f32 = 3.2;
/// Calibration ratio so `magnify_percent = 146` peaks at 143% (43/46 of extra scale).
const MAGNIFY_PEAK_RATIO: f32 = 43.0 / 46.0;
/// Fraction of icon growth converted into extra slot width (+18.6 DIP at 100% bar scale).
const MAGNIFY_WIDTH_FACTOR: f32 = 0.72;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarShape {
    Floating,
    Notch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitsDetail {
    /// Ring + percentage + reset time below.
    Full,
    /// Ring + percentage only (reset time dropped when tight).
    PercentOnly,
    /// Ring only (all text dropped when tighter).
    RingsOnly,
    /// Not shown (disabled or 0 active providers).
    Hidden,
}

/// Most extra widgets (timer, song, GitHub, batteries, GIF, followers, views,
/// microphone, storage, trash) the right zone can hold, in bar order.
pub const MAX_EXTRAS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarSpec {
    pub shape: BarShape,
    /// Bar size in Settings (80..=200, default 100). It is applied on top
    /// of the monitor's Windows DPI scale, so at 125% bar scale and 125% Windows DPI everything is
    /// 1.5625x the base measurements in physical pixels.
    pub scale_percent: u32,
    /// Magnification percentage (100..=200, default 146).
    pub magnify_percent: u32,
    pub magnify_enabled: bool,
    /// Screen edge the bar sticks to. Anything but `Bottom` lays the bar out as a column.
    pub position: BarPosition,
    /// Length of the screen along the bar, in logical DIPs: the screen width for a
    /// bar at the bottom, the screen height for one at the left or right edge.
    pub screen_width: f32,
    /// Number of app icons (pinned + running, excluding Start).
    pub app_count: usize,
    /// Number of web shortcut icons (shown on primary display after apps).
    pub web_count: usize,
    /// Whether the right-side system zone is shown (primary display).
    pub show_right_zone: bool,
    /// Whether active media is playing/paused (when false, music takes 0 width).
    pub has_music: bool,
    /// Number of active AI limit rings to display (0..=3, primary display only).
    pub limits_count: usize,
    /// Whether the weather widget is enabled (primary display only).
    pub show_weather: bool,
    /// Number of visible system-tray icons reserved between widgets and chevron (part 4).
    pub tray_icon_count: usize,
    /// Whether the keyboard input language indicator (`ESP`/`ENG`) is shown.
    pub show_input_language: bool,
    /// Whether to show the Quick Settings (network + volume) button.
    pub show_quick: bool,
    /// Whether to show the clock & date block.
    pub show_clock: bool,
    /// Whether to show the notification bell icon.
    pub show_bell: bool,
    /// Whether to show the overflow chevron (`^`).
    pub show_tray_chevron: bool,
    /// Width in base DIPs of each extra widget slot, `0.0` = absent. Placed after
    /// the weather widget, in index order (primary display only).
    pub extras: [f32; MAX_EXTRAS],
}

impl Default for BarSpec {
    fn default() -> Self {
        Self {
            shape: BarShape::Floating,
            scale_percent: 125,
            magnify_percent: 146,
            magnify_enabled: true,
            position: BarPosition::Bottom,
            screen_width: 1920.0,
            app_count: 0,
            web_count: 0,
            show_right_zone: true,
            has_music: false,
            limits_count: 0,
            show_weather: false,
            tray_icon_count: 0,
            show_input_language: false,
            show_quick: true,
            show_clock: true,
            show_bell: true,
            show_tray_chevron: true,
            extras: [0.0; MAX_EXTRAS],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarMetrics {
    pub scale: f32,
    pub height: f32,
    pub radius: f32,
    pub float_gap: f32,
    pub icon_size: f32,
    pub pitch: f32,
    pub time_font: f32,
    pub date_font: f32,
    pub indicator_short_w: f32,
    pub indicator_active_w: f32,
    pub indicator_h: f32,
    /// Extra vertical room above the pill for magnified icons.
    pub top_headroom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconSlot {
    /// Icon bounding rectangle in window-local DIPs.
    pub icon: Rect,
    /// Full interactive hit column in window-local DIPs.
    pub hit: Rect,
    /// Magnified scale factor (1.0 at rest).
    pub magnification: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PillBulge {
    /// Horizontal center of the bulge in window-local DIPs.
    pub center_x: f32,
    /// Peak upward lift above `pill.y` in DIPs.
    pub height: f32,
    /// Half-width on either side of `center_x` in DIPs before returning to flat.
    pub half_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RightZone {
    pub separator_x: f32,
    pub separator_h: f32,
    pub music_rect: Option<Rect>,
    pub music_cover: Option<Rect>,
    pub music_toggle: Option<Rect>,
    pub limits_separator_x: Option<f32>,
    pub limits_rect: Option<Rect>,
    pub limits_detail: LimitsDetail,
    pub weather_separator_x: Option<f32>,
    pub weather_rect: Option<Rect>,
    pub extras_separator_x: Option<f32>,
    /// One rect per extra widget slot that is present (see `BarSpec::extras`).
    pub extras: [Option<Rect>; MAX_EXTRAS],
    /// Reserved region for visible system-tray icons (16 DIP icons at 27.7 DIP pitch).
    pub tray_icons: Option<Rect>,
    pub tray_chevron: Rect,
    pub input_language: Option<Rect>,
    pub quick_settings: Rect,
    pub clock: Rect,
    pub bell: Rect,
    pub end_separator_x: f32,
    /// Trailing "Show desktop" strip (from the end separator to the right edge of the pill).
    pub show_desktop: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarHit {
    Start,
    App(usize),
    /// The «…» button that holds the apps that do not fit.
    Overflow,
    Web(usize),
    MusicCover,
    MusicToggle,
    Limits,
    Weather,
    /// An extra widget slot (index into `BarSpec::extras`).
    Extra(usize),
    TrayIcon(usize),
    TrayChevron,
    InputLanguage,
    QuickSettings,
    Clock,
    Bell,
    ShowDesktop,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BarLayout {
    /// Edge the bar sticks to. For a column (`Left`/`Right`) every rectangle below is in
    /// the real window frame; `virt` keeps the same layout as a bottom bar.
    pub position: BarPosition,
    pub metrics: BarMetrics,
    /// Total window width in DIPs (centered horizontally on screen).
    pub window_width: f32,
    /// Total window height in DIPs (bottom-aligned on screen).
    pub window_height: f32,
    /// Pill rectangle in window-local DIPs.
    pub pill: Rect,
    /// Smooth upward bulge on the pill's top edge during dock magnification.
    pub bulge: Option<PillBulge>,
    /// Start button slot.
    pub start: IconSlot,
    /// Slots of the first apps, as many as fit; the rest are behind `overflow`.
    pub apps: Vec<IconSlot>,
    /// Slot of the «…» button, right after the apps, when some do not fit.
    pub overflow: Option<IconSlot>,
    /// Web shortcut icon slots, immediately after apps.
    pub webs: Vec<IconSlot>,
    /// Right-side system zone (None on secondary screens without tray/clock).
    pub right: Option<RightZone>,
    /// The horizontal layout this column was turned from (`None` for a bottom bar).
    /// Chrome that is pure geometry is painted from it through a rotation.
    pub virt: Option<Box<BarLayout>>,
}

/// Action to take on a left-click on an app icon in the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppClickAction {
    Launch,
    Activate,
    Minimize,
    None,
}

/// Action to take when pressing `Win+number` for an app slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinNumberAction {
    Launch,
    Minimize,
    Activate(isize),
}

/// Decides what `Win+number` should do for an app's windows (`windows` is
/// ordered front-to-back; this rule is separate from the mouse click rule):
/// - 0 windows → launch
/// - 1 window in foreground → minimize
/// - 1 window not in foreground → activate/restore it
/// - 2+ windows, one of them in foreground → cycle to the next window in a
///   stable order (by handle, so the front-to-back order changing after each
///   activation never makes the cycle bounce between two windows)
/// - 2+ windows, none in foreground → activate the frontmost one
#[must_use]
pub fn decide_app_win_number(windows: &[isize], foreground_hwnd: isize) -> WinNumberAction {
    match windows {
        [] => WinNumberAction::Launch,
        [only] if *only == foreground_hwnd => WinNumberAction::Minimize,
        [only] => WinNumberAction::Activate(*only),
        many => {
            if many.contains(&foreground_hwnd) {
                let mut stable = many.to_vec();
                stable.sort_unstable();
                let pos = stable
                    .iter()
                    .position(|&h| h == foreground_hwnd)
                    .unwrap_or(0);
                WinNumberAction::Activate(stable[(pos + 1) % stable.len()])
            } else {
                WinNumberAction::Activate(many[0])
            }
        }
    }
}

/// Conditions under which a hover preview must not open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewGuard {
    pub menu_open: bool,
    pub widget_card_open: bool,
    pub dragging: bool,
    pub pressed: bool,
}

/// Pending (armed, not yet shown) hover preview: `(surface, app)`.
///
/// Any click, right click or drag start must `cancel` it; `take_if_allowed`
/// refuses to open it while a menu is open or a press/drag is in progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewTrigger {
    pending: Option<(usize, usize)>,
}

impl PreviewTrigger {
    pub fn arm(&mut self, surface: usize, app: usize) {
        self.pending = Some((surface, app));
    }

    /// Drops the pending preview. Returns whether one was pending (so the
    /// caller knows to kill its timer).
    pub fn cancel(&mut self) -> bool {
        self.pending.take().is_some()
    }

    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Consumes the pending preview, returning it only when `guard` allows it.
    pub fn take_if_allowed(&mut self, guard: PreviewGuard) -> Option<(usize, usize)> {
        let pending = self.pending.take()?;
        (!guard.menu_open && !guard.widget_card_open && !guard.dragging && !guard.pressed)
            .then_some(pending)
    }
}

/// Remaining auto-hide delay in ms when `elapsed_since_leave_ms` have already
/// passed since the pointer left the bar (or its preview).
#[must_use]
pub fn hide_remaining_ms(elapsed_since_leave_ms: u32, delay_ms: u32) -> u32 {
    delay_ms.saturating_sub(elapsed_since_leave_ms)
}

/// Decides what left-clicking an app icon should do:
/// - 0 windows (pinned & closed) → launch (no bounce)
/// - 1 window in foreground → minimize
/// - 1 window in background or minimized → activate/restore
/// - 2+ windows → do nothing (user picks from preview)
#[must_use]
pub fn decide_app_left_click(window_count: usize, is_foreground: bool) -> AppClickAction {
    match window_count {
        0 => AppClickAction::Launch,
        1 if is_foreground => AppClickAction::Minimize,
        1 => AppClickAction::Activate,
        _ => AppClickAction::None,
    }
}

/// Delay before opening a window preview: 420 ms from rest, 0 ms when switching
/// directly from another open preview.
#[must_use]
pub fn preview_open_delay_ms(already_visible: bool) -> u32 {
    if already_visible {
        0
    } else {
        PREVIEW_OPEN_DELAY_MS
    }
}

/// Gaussian dock magnification factor for an icon at `dist_slots` pitches from
/// the pointer. With `magnify_max = 1.46` and `hover = 1.0`, yields ~1.43 at
/// `dist = 0`, ~1.26 at `dist = 1`, and ~1.06 at `dist = 2`.
#[must_use]
pub fn gaussian_magnification(dist_slots: f32, magnify_max: f32, hover: f32) -> f32 {
    let hover = hover.clamp(0.0, 1.0);
    if magnify_max <= 1.001 || hover <= 0.001 || dist_slots.abs() >= GAUSSIAN_CUTOFF_SLOTS {
        return 1.0;
    }
    let peak_extra = (magnify_max - 1.0) * MAGNIFY_PEAK_RATIO;
    let u = dist_slots / GAUSSIAN_SIGMA_SLOTS;
    let weight = (-0.5 * u * u).exp();
    1.0 + peak_extra * weight * hover
}

/// Time-based cubic ease-out animation that settles cleanly at `target` in
/// exactly `duration_ms` so callers can stop their animation timer at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EaseAnim {
    pub value: f32,
    start: f32,
    pub target: f32,
    elapsed_ms: f32,
    duration_ms: f32,
}

impl EaseAnim {
    #[must_use]
    pub fn at(value: f32) -> Self {
        Self {
            value,
            start: value,
            target: value,
            elapsed_ms: 0.0,
            duration_ms: 0.0,
        }
    }

    pub fn set_immediate(&mut self, value: f32) {
        self.value = value;
        self.start = value;
        self.target = value;
        self.elapsed_ms = 0.0;
        self.duration_ms = 0.0;
    }

    pub fn animate_to(&mut self, target: f32, duration_ms: f32) {
        if (self.target - target).abs() < 1e-4 {
            return;
        }
        if duration_ms <= 0.0 || (self.value - target).abs() < 1e-4 {
            self.set_immediate(target);
            return;
        }
        self.start = self.value;
        self.target = target;
        self.elapsed_ms = 0.0;
        self.duration_ms = duration_ms;
    }

    #[must_use]
    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 1e-4 && self.elapsed_ms >= self.duration_ms
    }

    /// Advances by `dt_ms` milliseconds. Returns `true` if `value` changed.
    pub fn step_ms(&mut self, dt_ms: f32) -> bool {
        if self.is_settled() {
            return false;
        }
        let prev = self.value;
        self.elapsed_ms += dt_ms.max(0.0);
        if self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms {
            self.value = self.target;
            self.elapsed_ms = self.duration_ms;
        } else {
            let t = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
            let inv = 1.0 - t;
            let eased = 1.0 - inv * inv * inv;
            self.value = self.start + (self.target - self.start) * eased;
        }
        (self.value - prev).abs() > 1e-5
    }
}

/// Length along the bar of each fixed-size piece of the right-hand zone, in base DIPs.
/// A column is only as thick as the pill is tall, so its pieces are shorter than the
/// widths they have on a bottom bar (the clock keeps one line of time and one of date).
#[derive(Clone, Copy)]
struct ZoneSizes {
    music: f32,
    weather: f32,
    chevron: f32,
    input_language: f32,
    status: f32,
    clock: f32,
    bell: f32,
}

impl ZoneSizes {
    fn of(position: BarPosition) -> Self {
        if position == BarPosition::Bottom {
            Self {
                music: BASE_MUSIC_W,
                weather: BASE_WEATHER_W,
                chevron: BASE_TRAY_W,
                input_language: BASE_INPUT_LANG_W,
                status: BASE_STATUS_W,
                clock: BASE_CLOCK_W,
                bell: BASE_BELL_W,
            }
        } else {
            Self {
                music: BASE_MUSIC_W,
                weather: 46.0,
                chevron: 26.0,
                input_language: 26.0,
                status: 34.0,
                clock: 44.0,
                bell: 30.0,
            }
        }
    }
}

fn limits_block_width(count: usize, detail: LimitsDetail, scale: f32) -> f32 {
    if count == 0 || detail == LimitsDetail::Hidden {
        return 0.0;
    }
    let (item_w, gap) = match detail {
        LimitsDetail::Full => (BASE_LIMIT_ITEM_FULL_W, BASE_LIMITS_GAP_FULL),
        LimitsDetail::PercentOnly => (BASE_LIMIT_ITEM_PERCENT_W, BASE_LIMITS_GAP_FULL),
        LimitsDetail::RingsOnly => (BASE_LIMIT_ITEM_RING_W, BASE_LIMITS_GAP_RINGS),
        LimitsDetail::Hidden => return 0.0,
    };
    let n = count as f32;
    (BASE_LIMITS_PAD_X * 2.0 + n * item_w + (n - 1.0) * gap) * scale
}

/// Sum of the extra widget slot widths in base DIPs (absent slots are `0.0`).
fn extras_total_width(extras: &[f32; MAX_EXTRAS]) -> f32 {
    extras.iter().copied().filter(|w| *w > 0.0).sum()
}

fn right_zone_width(
    spec: BarSpec,
    scale: f32,
    limits_detail: LimitsDetail,
    weather_visible: bool,
) -> f32 {
    if !spec.show_right_zone {
        return 0.0;
    }
    let sep_w = BASE_SEPARATOR_W * scale;
    let sizes = ZoneSizes::of(spec.position);
    let music = if spec.has_music {
        sizes.music * scale
    } else {
        0.0
    };
    let limits_count = spec.limits_count.min(3);
    let limits_w = limits_block_width(limits_count, limits_detail, scale);
    let has_limits = limits_w > 0.0;
    let weather_w = if weather_visible {
        sizes.weather * scale
    } else {
        0.0
    };
    let sep_after_music = if spec.has_music && (has_limits || weather_visible) {
        sep_w
    } else {
        0.0
    };
    let sep_after_limits = if has_limits && weather_visible {
        sep_w
    } else {
        0.0
    };
    let extras_w = extras_total_width(&spec.extras) * scale;
    let sep_before_extras = if extras_w > 0.0 && (spec.has_music || has_limits || weather_visible) {
        sep_w
    } else {
        0.0
    };
    let tray_icons = (spec.tray_icon_count as f32) * BASE_TRAY_ICON_PITCH * scale;
    let chevron_w = if spec.show_tray_chevron {
        sizes.chevron * scale
    } else {
        0.0
    };
    let lang_w = if spec.show_input_language {
        sizes.input_language * scale
    } else {
        0.0
    };
    let quick_w = if spec.show_quick {
        sizes.status * scale
    } else {
        0.0
    };
    let clock_w = if spec.show_clock {
        sizes.clock * scale
    } else {
        0.0
    };
    let bell_w = if spec.show_bell {
        sizes.bell * scale
    } else {
        0.0
    };
    sep_w
        + music
        + sep_after_music
        + limits_w
        + sep_after_limits
        + weather_w
        + sep_before_extras
        + extras_w
        + tray_icons
        + chevron_w
        + lang_w
        + quick_w
        + clock_w
        + bell_w
        + BASE_END_SEP_W * scale
}

/// Computes the complete bar geometry in window-local DIPs.
///
/// `pointer_x` is the pointer's position along the bar in window-local DIPs (from the
/// window's left edge for a bottom bar, from its top edge for a column), and
/// `hover_strength` is in `0.0..=1.0` (animated smoothly on hover enter/leave).
///
/// A bar at the left or right edge is laid out as a bottom bar first and then turned:
/// the icons go down the column, the dock grows toward the screen centre and the
/// float gap stays against the screen edge. The horizontal layout is kept in `virt`.
#[must_use]
pub fn layout_bar(spec: BarSpec, pointer_x: Option<f32>, hover_strength: f32) -> BarLayout {
    let position = spec.position;
    let virt = layout_horizontal(spec, pointer_x, hover_strength);
    if position == BarPosition::Bottom {
        return virt;
    }
    turn_into_column(virt, position)
}

fn layout_horizontal(mut spec: BarSpec, pointer_x: Option<f32>, hover_strength: f32) -> BarLayout {
    let column = spec.position != BarPosition::Bottom;
    let sizes = ZoneSizes::of(spec.position);
    if column {
        // Wide widgets do not fit in a column: they are left out of it.
        spec.extras = [0.0; MAX_EXTRAS];
    }
    let scale = (spec.scale_percent.clamp(80, 200) as f32) / 100.0;
    let magnify_max = if spec.magnify_enabled {
        (spec.magnify_percent.clamp(100, 200) as f32) / 100.0
    } else {
        1.0
    };
    let hover = hover_strength.clamp(0.0, 1.0);

    let height = BASE_HEIGHT * scale;
    let radius = match spec.shape {
        BarShape::Floating => height * 0.5,
        BarShape::Notch => BASE_RADIUS * scale,
    };
    let float_gap = match spec.shape {
        BarShape::Floating => BASE_FLOAT_GAP * scale,
        BarShape::Notch => 0.0,
    };
    let pad_x = BASE_PAD_X * scale;

    // Widgets only appear on the primary screen (`show_right_zone`).
    let web_count = if spec.show_right_zone {
        spec.web_count
    } else {
        0
    };
    let limits_count = if spec.show_right_zone {
        spec.limits_count.min(3)
    } else {
        0
    };
    let mut limits_detail = if limits_count > 0 {
        if column {
            LimitsDetail::RingsOnly
        } else {
            LimitsDetail::Full
        }
    } else {
        LimitsDetail::Hidden
    };
    let mut weather_visible = spec.show_right_zone && spec.show_weather;

    let max_pill_w = (spec.screen_width - SCREEN_MARGIN_DIP).max(160.0);
    let mut total_left_slots = 1 + spec.app_count + web_count; // Start + apps + webs
    let ideal_pitch = BASE_PITCH * scale;
    let ideal_icon = BASE_ICON * scale;
    let ideal_left = (total_left_slots as f32) * ideal_pitch;

    // Drop order when the bar does not fit within `screen_width - 32 DIP`:
    // 1. reset time -> 2. percentage text -> 3. weather -> 4. the last apps go behind
    // a «…» button, all icons keeping their size -> 5. shrink, on a tiny screen.
    let mut right_base_w = right_zone_width(spec, scale, limits_detail, weather_visible);
    if 2.0 * pad_x + ideal_left + right_base_w > max_pill_w && limits_detail == LimitsDetail::Full {
        limits_detail = LimitsDetail::PercentOnly;
        right_base_w = right_zone_width(spec, scale, limits_detail, weather_visible);
    }
    if 2.0 * pad_x + ideal_left + right_base_w > max_pill_w
        && limits_detail == LimitsDetail::PercentOnly
    {
        limits_detail = LimitsDetail::RingsOnly;
        right_base_w = right_zone_width(spec, scale, limits_detail, weather_visible);
    }
    if !spec.show_right_zone {
        spec.extras = [0.0; MAX_EXTRAS];
    }
    // Extra widgets go next, the last one first, before the weather.
    while 2.0 * pad_x + ideal_left + right_base_w > max_pill_w
        && let Some(last) = spec.extras.iter().rposition(|w| *w > 0.0)
    {
        spec.extras[last] = 0.0;
        right_base_w = right_zone_width(spec, scale, limits_detail, weather_visible);
    }
    if 2.0 * pad_x + ideal_left + right_base_w > max_pill_w && weather_visible {
        weather_visible = false;
        right_base_w = right_zone_width(spec, scale, limits_detail, weather_visible);
    }

    // Reserve room for right zone + padding; shrink app/web pitch & icons if needed.
    let available_left = (max_pill_w - 2.0 * pad_x - right_base_w).max(40.0);
    let mut visible_apps = spec.app_count;
    if ideal_left > available_left {
        let fitting = (available_left / ideal_pitch) as usize;
        // Start, the «…» button and the webs keep their place; one app always shows.
        visible_apps = fitting
            .saturating_sub(2 + web_count)
            .clamp(1, spec.app_count.max(1))
            .min(spec.app_count);
    }
    let has_overflow = visible_apps < spec.app_count;
    if has_overflow {
        total_left_slots = 2 + visible_apps + web_count;
    }
    let ideal_left = (total_left_slots as f32) * ideal_pitch;
    let shrink = if ideal_left > available_left {
        (available_left / ideal_left).clamp(0.25, 1.0)
    } else {
        1.0
    };
    let pitch = ideal_pitch * shrink;
    let icon_size = ideal_icon * shrink;

    // Extra vertical headroom above the pill so magnified icons and the top bulge never clip.
    let peak_extra = (magnify_max - 1.0) * MAGNIFY_PEAK_RATIO;
    let max_bulge = if magnify_max > 1.001 {
        BASE_BULGE_HEIGHT * scale * (peak_extra / 0.43).clamp(0.0, 1.6)
    } else {
        0.0
    };
    let max_lift = (icon_size * peak_extra).max(max_bulge) + 12.0 * scale;
    let top_headroom = max_lift.ceil();

    // Compute per-slot magnification weights for Start + apps.
    let base_left_w = (total_left_slots as f32) * pitch;
    let unmag_pill_w = (2.0 * pad_x + base_left_w + right_base_w).min(max_pill_w);
    // Reserve enough horizontal margin for up to 200% dock magnification (~40 DIP total).
    let window_margin_x = (28.0 * scale).ceil();
    let window_width = (unmag_pill_w + 2.0 * window_margin_x).min(spec.screen_width);
    let window_height = (top_headroom + height + float_gap).ceil();

    // Base centers of the left slots before magnification.
    let base_pill_left = (window_width - unmag_pill_w) * 0.5;
    let slots_origin_x = base_pill_left + pad_x;

    let mut slot_mags = vec![1.0_f32; total_left_slots];
    let mut total_extra_w = 0.0_f32;
    let mut max_slot_mag = 1.0_f32;
    if let Some(px) = pointer_x
        && magnify_max > 1.001
        && hover > 0.001
    {
        for (i, mag) in slot_mags.iter_mut().enumerate() {
            let center = slots_origin_x + (i as f32 + 0.5) * pitch;
            let dist = (px - center) / pitch.max(1.0);
            let m = gaussian_magnification(dist, magnify_max, hover);
            *mag = m;
            if m > max_slot_mag {
                max_slot_mag = m;
            }
            if m > 1.0 {
                total_extra_w += (m - 1.0) * icon_size * MAGNIFY_WIDTH_FACTOR;
            }
        }
    }

    // Clamp extra width so the magnified pill stays within both max_pill_w and window_width.
    let pill_limit_w = max_pill_w.min(window_width);
    let allowed_extra = (pill_limit_w - unmag_pill_w).max(0.0);
    let extra_scale = if total_extra_w > allowed_extra && total_extra_w > 0.0 {
        allowed_extra / total_extra_w
    } else {
        1.0
    };
    let effective_extra = total_extra_w * extra_scale;

    let pill_w = (unmag_pill_w + effective_extra).min(pill_limit_w);
    let pill_x = ((window_width - pill_w) * 0.5).max(0.0);
    let pill_y = top_headroom;
    let pill = Rect {
        x: pill_x,
        y: pill_y,
        width: pill_w,
        height,
    };

    // Smooth upper-edge bulge centered under the pointer when over the icon zone.
    // Driven by `hover` across the icon span (rather than `max_slot_mag`) so the
    // bulge height stays steady when gliding across the gaps between icons.
    let bulge = if let Some(px) = pointer_x
        && peak_extra > 0.001
        && hover > 0.001
        && max_slot_mag > 1.005
    {
        let zone_left = slots_origin_x + 0.5 * pitch;
        let zone_right = slots_origin_x + (total_left_slots as f32 - 0.5) * pitch;
        let zone_dist = if px < zone_left {
            (zone_left - px) / pitch.max(1.0)
        } else if px > zone_right {
            (px - zone_right) / pitch.max(1.0)
        } else {
            0.0
        };
        let zone_weight = if zone_dist >= GAUSSIAN_CUTOFF_SLOTS {
            0.0
        } else {
            let u = zone_dist / GAUSSIAN_SIGMA_SLOTS;
            (-0.5 * u * u).exp()
        };
        let strength = (hover * zone_weight).clamp(0.0, 1.0);
        let bulge_h = max_bulge * strength;
        if bulge_h > 0.25 {
            let clamped_cx = px.clamp(pill_x + radius, (pill_x + pill_w - radius).max(pill_x));
            Some(PillBulge {
                center_x: clamped_cx,
                height: bulge_h,
                half_width: BASE_BULGE_HALF_WIDTH * scale,
            })
        } else {
            None
        }
    } else {
        None
    };

    // Indicator baseline sits near the bottom of the pill; icon sits centered above it.
    let indicator_h = (BASE_IND_H * scale).max(2.0);
    let base_icon_y = pill_y + (height - icon_size) * 0.5 - 1.6 * scale;
    let icon_bottom = base_icon_y + icon_size;

    let mut cursor_x = pill_x + pad_x;
    let mut slots = Vec::with_capacity(total_left_slots);
    for (idx, &mag) in slot_mags.iter().enumerate() {
        let slot_w = pitch + (mag - 1.0) * icon_size * MAGNIFY_WIDTH_FACTOR * extra_scale;
        let drawn_icon = icon_size * mag;
        let icon_x = cursor_x + (slot_w - drawn_icon) * 0.5;
        let icon_y = icon_bottom - drawn_icon;
        // Left margin of the pill counts as the Start button.
        let (hit_x, hit_w) = if idx == 0 {
            (pill_x, slot_w + pad_x)
        } else {
            (cursor_x, slot_w)
        };
        slots.push(IconSlot {
            icon: Rect {
                x: icon_x,
                y: icon_y,
                width: drawn_icon,
                height: drawn_icon,
            },
            hit: Rect {
                x: hit_x,
                y: icon_y.min(pill_y),
                width: hit_w,
                height: (pill_y + height) - icon_y.min(pill_y),
            },
            magnification: mag,
        });
        cursor_x += slot_w;
    }

    let start = slots[0];
    let mut rest = slots.into_iter().skip(1);
    let apps: Vec<IconSlot> = rest.by_ref().take(visible_apps).collect();
    let overflow = if has_overflow { rest.next() } else { None };
    let webs: Vec<IconSlot> = rest.collect();

    let right = if spec.show_right_zone {
        let sep_w = BASE_SEPARATOR_W * scale;
        let separator_x = cursor_x + sep_w * 0.5;
        let separator_h = (22.0 * scale).min(height - 14.0 * scale);
        let mut rx = cursor_x + sep_w;

        let (music_rect, music_cover, music_toggle) = if spec.has_music {
            let block_w = sizes.music * scale;
            let block = Rect {
                x: rx,
                y: pill_y,
                width: block_w,
                height,
            };
            let cover_size = BASE_MUSIC_COVER * scale;
            let cover_y = pill_y + (height - cover_size) * 0.5;
            let cover = Rect {
                x: rx + 8.0 * scale,
                y: cover_y,
                width: cover_size,
                height: cover_size,
            };
            let toggle = Rect {
                x: cover.x + cover.width,
                y: pill_y + 4.0 * scale,
                width: 22.0 * scale,
                height: height - 8.0 * scale,
            };
            rx += block_w;
            (Some(block), Some(cover), Some(toggle))
        } else {
            (None, None, None)
        };

        let limits_w = limits_block_width(limits_count, limits_detail, scale);
        let has_limits = limits_w > 0.0;

        let limits_separator_x = if spec.has_music && (has_limits || weather_visible) {
            let sx = rx + sep_w * 0.5;
            rx += sep_w;
            Some(sx)
        } else {
            None
        };

        let limits_rect = if has_limits {
            let rect = Rect {
                x: rx,
                y: pill_y,
                width: limits_w,
                height,
            };
            rx += limits_w;
            Some(rect)
        } else {
            None
        };

        let weather_separator_x = if has_limits && weather_visible {
            let sx = rx + sep_w * 0.5;
            rx += sep_w;
            Some(sx)
        } else {
            None
        };

        let weather_rect = if weather_visible {
            let w = sizes.weather * scale;
            let rect = Rect {
                x: rx,
                y: pill_y,
                width: w,
                height,
            };
            rx += w;
            Some(rect)
        } else {
            None
        };

        let extras_present = spec.extras.iter().any(|w| *w > 0.0);
        let extras_separator_x =
            if extras_present && (spec.has_music || has_limits || weather_visible) {
                let sx = rx + sep_w * 0.5;
                rx += sep_w;
                Some(sx)
            } else {
                None
            };
        let mut extras = [None; MAX_EXTRAS];
        for (slot, base_w) in extras.iter_mut().zip(spec.extras) {
            if base_w > 0.0 {
                let width = base_w * scale;
                *slot = Some(Rect {
                    x: rx,
                    y: pill_y,
                    width,
                    height,
                });
                rx += width;
            }
        }

        let tray_icons = if spec.tray_icon_count > 0 {
            let width = (spec.tray_icon_count as f32) * BASE_TRAY_ICON_PITCH * scale;
            let rect = Rect {
                x: rx,
                y: pill_y,
                width,
                height,
            };
            rx += width;
            Some(rect)
        } else {
            None
        };

        let tray_chevron = Rect {
            x: rx,
            y: pill_y,
            width: if spec.show_tray_chevron {
                sizes.chevron * scale
            } else {
                0.0
            },
            height,
        };
        rx += tray_chevron.width;

        let input_language = if spec.show_input_language {
            let rect = Rect {
                x: rx,
                y: pill_y,
                width: sizes.input_language * scale,
                height,
            };
            rx += rect.width;
            Some(rect)
        } else {
            None
        };

        let quick_settings = Rect {
            x: rx,
            y: pill_y,
            width: if spec.show_quick {
                sizes.status * scale
            } else {
                0.0
            },
            height,
        };
        rx += quick_settings.width;

        let clock = Rect {
            x: rx,
            y: pill_y,
            width: if spec.show_clock {
                sizes.clock * scale
            } else {
                0.0
            },
            height,
        };
        rx += clock.width;

        let bell = Rect {
            x: rx,
            y: pill_y,
            width: if spec.show_bell {
                sizes.bell * scale
            } else {
                0.0
            },
            height,
        };
        rx += bell.width;
        let end_separator_x = rx + BASE_END_SEP_OFFSET * scale;
        let show_desktop = Rect {
            x: rx,
            y: pill_y,
            width: ((pill_x + pill_w) - rx).max(BASE_END_SEP_W * scale),
            height,
        };

        Some(RightZone {
            separator_x,
            separator_h,
            music_rect,
            music_cover,
            music_toggle,
            limits_separator_x,
            limits_rect,
            limits_detail,
            weather_separator_x,
            weather_rect,
            extras_separator_x,
            extras,
            tray_icons,
            tray_chevron,
            input_language,
            quick_settings,
            clock,
            bell,
            end_separator_x,
            show_desktop,
        })
    } else {
        None
    };

    BarLayout {
        position: BarPosition::Bottom,
        virt: None,
        metrics: BarMetrics {
            scale,
            height,
            radius,
            float_gap,
            icon_size,
            pitch,
            time_font: BASE_TIME_FONT * scale,
            date_font: BASE_DATE_FONT * scale,
            indicator_short_w: BASE_IND_SHORT_W * scale,
            indicator_active_w: BASE_IND_ACTIVE_W * scale,
            indicator_h,
            top_headroom,
        },
        window_width,
        window_height,
        pill,
        bulge,
        start,
        apps,
        overflow,
        webs,
        right,
    }
}

/// Turns a horizontal layout into the real-window layout of a column at the left or
/// right screen edge. A point `(x, y)` of the horizontal layout (x along the bar,
/// y across it, the screen edge at the largest y) becomes `(y, x)` on the right edge
/// and `(across - y, x)` on the left edge, so the column's dock headroom always faces
/// the centre of the screen and its float gap the edge.
fn turn_into_column(virt: BarLayout, position: BarPosition) -> BarLayout {
    let across = virt.window_height;
    let turn = |r: Rect| turn_rect(position, across, r);
    let turn_slot = |slot: IconSlot| IconSlot {
        icon: turn(slot.icon),
        hit: turn(slot.hit),
        magnification: slot.magnification,
    };
    let right = virt.right.map(|zone| RightZone {
        music_rect: zone.music_rect.map(turn),
        music_cover: zone.music_cover.map(turn),
        music_toggle: zone.music_toggle.map(turn),
        limits_rect: zone.limits_rect.map(turn),
        weather_rect: zone.weather_rect.map(turn),
        extras: zone.extras.map(|rect| rect.map(turn)),
        tray_icons: zone.tray_icons.map(turn),
        tray_chevron: turn(zone.tray_chevron),
        input_language: zone.input_language.map(turn),
        quick_settings: turn(zone.quick_settings),
        clock: turn(zone.clock),
        bell: turn(zone.bell),
        show_desktop: turn(zone.show_desktop),
        ..zone
    });
    BarLayout {
        position,
        metrics: virt.metrics,
        window_width: virt.window_height,
        window_height: virt.window_width,
        pill: turn(virt.pill),
        bulge: virt.bulge,
        start: turn_slot(virt.start),
        apps: virt.apps.iter().copied().map(turn_slot).collect(),
        overflow: virt.overflow.map(turn_slot),
        webs: virt.webs.iter().copied().map(turn_slot).collect(),
        right,
        virt: Some(Box::new(virt)),
    }
}

/// A rectangle of the horizontal layout in the window of a column (see `turn_into_column`);
/// `across` is the horizontal layout's window height, in the same units as `r`.
#[must_use]
pub fn turn_rect(position: BarPosition, across: f32, r: Rect) -> Rect {
    let x = if position == BarPosition::Left {
        across - (r.y + r.height)
    } else {
        r.y
    };
    Rect {
        x,
        y: r.x,
        width: r.height,
        height: r.width,
    }
}

impl BarLayout {
    /// Whether the bar is a column at the left or right screen edge.
    #[must_use]
    pub fn is_column(&self) -> bool {
        self.position != BarPosition::Bottom
    }

    /// Where `(x, y)` of this layout's window is in the horizontal layout the bar was
    /// turned from (the point itself for a bottom bar).
    #[must_use]
    pub fn to_virtual(&self, x: f32, y: f32) -> (f32, f32) {
        match self.position {
            BarPosition::Bottom => (x, y),
            BarPosition::Right => (y, x),
            BarPosition::Left => (y, self.window_width - x),
        }
    }

    /// Replaces the dock bulge (`center_x` is the position along the bar), keeping a
    /// column's horizontal layout in step.
    pub fn set_bulge(&mut self, bulge: Option<PillBulge>) {
        self.bulge = bulge;
        if let Some(virt) = &mut self.virt {
            virt.bulge = bulge;
        }
    }

    /// The horizontal layout this bar was turned from (the layout itself for a bottom bar).
    #[must_use]
    pub fn horizontal(&self) -> &BarLayout {
        self.virt.as_deref().unwrap_or(self)
    }

    /// Position along the bar of a window-local point: `x` for a bottom bar, `y` for a column.
    #[must_use]
    pub fn along(&self, x: f32, y: f32) -> f32 {
        if self.is_column() { y } else { x }
    }

    /// The bar's edge facing the screen centre, in window-local DIPs: the top of the
    /// pill for a bottom bar, its inner side for a column.
    #[must_use]
    pub fn inner_edge(&self) -> f32 {
        match self.position {
            BarPosition::Bottom => self.pill.y,
            BarPosition::Left => self.pill.x + self.pill.width,
            BarPosition::Right => self.pill.x,
        }
    }

    /// Returns the interactive element under window-local DIP coordinates `(x, y)`.
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<BarHit> {
        if let Some(virt) = &self.virt {
            let (vx, vy) = self.to_virtual(x, y);
            return virt.hit_test(vx, vy);
        }
        if contains(self.start.hit, x, y) {
            return Some(BarHit::Start);
        }
        for (index, slot) in self.apps.iter().enumerate() {
            if contains(slot.hit, x, y) {
                return Some(BarHit::App(index));
            }
        }
        if self.overflow.is_some_and(|slot| contains(slot.hit, x, y)) {
            return Some(BarHit::Overflow);
        }
        for (index, slot) in self.webs.iter().enumerate() {
            if contains(slot.hit, x, y) {
                return Some(BarHit::Web(index));
            }
        }
        if let Some(right) = self.right {
            if let Some(cover) = right.music_cover
                && contains(
                    Rect {
                        x: cover.x,
                        y: self.pill.y,
                        width: cover.width,
                        height: self.pill.height,
                    },
                    x,
                    y,
                )
            {
                return Some(BarHit::MusicCover);
            }
            if let Some(toggle) = right.music_toggle
                && contains(toggle, x, y)
            {
                return Some(BarHit::MusicToggle);
            }
            if let Some(limits) = right.limits_rect
                && contains(limits, x, y)
            {
                return Some(BarHit::Limits);
            }
            if let Some(weather) = right.weather_rect
                && contains(weather, x, y)
            {
                return Some(BarHit::Weather);
            }
            for (index, rect) in right.extras.iter().enumerate() {
                if let Some(rect) = rect
                    && contains(*rect, x, y)
                {
                    return Some(BarHit::Extra(index));
                }
            }
            if let Some(tray) = right.tray_icons
                && contains(tray, x, y)
            {
                let pitch = BASE_TRAY_ICON_PITCH * self.metrics.scale;
                let idx = ((x - tray.x) / pitch.max(1.0)).floor().max(0.0) as usize;
                return Some(BarHit::TrayIcon(idx));
            }
            if right.tray_chevron.width > 0.0 && contains(right.tray_chevron, x, y) {
                return Some(BarHit::TrayChevron);
            }
            if let Some(lang) = right.input_language
                && contains(lang, x, y)
            {
                return Some(BarHit::InputLanguage);
            }
            if right.quick_settings.width > 0.0 && contains(right.quick_settings, x, y) {
                return Some(BarHit::QuickSettings);
            }
            if right.clock.width > 0.0 && contains(right.clock, x, y) {
                return Some(BarHit::Clock);
            }
            if right.bell.width > 0.0 && contains(right.bell, x, y) {
                return Some(BarHit::Bell);
            }
            if contains(right.show_desktop, x, y) {
                return Some(BarHit::ShowDesktop);
            }
        }
        None
    }

    /// Upward lift of the pill's top edge at window-local `x_dip` due to the
    /// smooth dock bulge (0.0 outside the bulge span or when resting).
    /// Over a rounded end the value is the lift where the straight top edge ends:
    /// the whole end cap rises with the hump (the renderer blends the corner into
    /// it), so the hump reaches the very end of the pill instead of being cut off.
    #[must_use]
    pub fn bulge_lift_at(&self, x_dip: f32) -> f32 {
        if let Some(virt) = &self.virt {
            return virt.bulge_lift_at(x_dip);
        }
        let Some(bulge) = self.bulge else {
            return 0.0;
        };
        if bulge.half_width <= 0.0 || bulge.height <= 0.0 {
            return 0.0;
        }
        let r = self.metrics.radius.min(self.pill.height * 0.5);
        let top_left = self.pill.x + r;
        let top_right = (self.pill.x + self.pill.width - r).max(top_left);
        let dx = (x_dip.clamp(top_left, top_right) - bulge.center_x).abs();
        if dx >= bulge.half_width {
            return 0.0;
        }
        let t = dx / bulge.half_width;
        bulge.height * 0.5 * (1.0 + (std::f32::consts::PI * t).cos())
    }

    /// Bounding rectangle of the `#282829` highlight box drawn behind an app
    /// icon while pressed or while its preview popup is hovered.
    ///
    /// At rest (preview hovered, dock retracted): 40×33.6 DIP centered on the
    /// pill height, enclosing both the icon and its indicator dot.
    /// When pressed with a magnified icon: expands upward/horizontally so the
    /// magnified icon never covers the highlight box.
    #[must_use]
    pub fn pressed_box_for_app(&self, app_idx: usize) -> Option<Rect> {
        if let Some(virt) = &self.virt {
            let boxed = virt.pressed_box_for_app(app_idx)?;
            return Some(turn_rect(self.position, self.window_width, boxed));
        }
        let slot = self.apps.get(app_idx)?;
        let scale = self.metrics.scale;
        let base_w = BASE_PRESSED_BOX_W * scale;
        let base_h = BASE_PRESSED_BOX_H * scale;
        let cx = slot.icon.x + slot.icon.width * 0.5;
        let pill_cy = self.pill.y + self.pill.height * 0.5;
        let base_top = pill_cy - base_h * 0.5;
        let base_bottom = pill_cy + base_h * 0.5;

        let (w, top, bottom) = if slot.magnification > 1.02 {
            let pad = 4.0 * scale;
            let w = base_w.max(slot.icon.width + pad * 2.5);
            let top = base_top.min(slot.icon.y - pad);
            let bottom = base_bottom.max(slot.icon.y + slot.icon.height + pad);
            (w, top, bottom)
        } else {
            (base_w, base_top, base_bottom)
        };
        Some(Rect {
            x: cx - w * 0.5,
            y: top,
            width: w,
            height: bottom - top,
        })
    }

    /// Total reserved bottom strip height in DIPs (for AppBar reservation).
    #[must_use]
    pub fn reserved_height(&self) -> f32 {
        self.metrics.height + self.metrics.float_gap
    }
}

fn contains(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(scale_percent: u32, app_count: usize) -> BarSpec {
        BarSpec {
            shape: BarShape::Floating,
            scale_percent,
            magnify_percent: 146,
            magnify_enabled: true,
            screen_width: 2560.0,
            app_count,
            web_count: 0,
            show_right_zone: true,
            has_music: false,
            limits_count: 0,
            show_weather: false,
            tray_icon_count: 0,
            ..BarSpec::default()
        }
    }

    fn extras_spec(widths: &[f32]) -> BarSpec {
        let mut extras = [0.0; MAX_EXTRAS];
        extras[..widths.len()].copy_from_slice(widths);
        BarSpec {
            show_weather: true,
            extras,
            ..spec(100, 4)
        }
    }

    #[test]
    fn extras_sit_after_weather_in_order_and_widen_the_pill() {
        let without = layout_bar(spec(100, 4), None, 0.0);
        let with = layout_bar(extras_spec(&[60.0, 0.0, 80.0]), None, 0.0);
        let Some(right) = with.right else {
            panic!("primary display has a right zone")
        };
        let Some(first) = right.extras[0] else {
            panic!("slot 0 is present")
        };
        assert!(right.extras[1].is_none(), "zero width means absent");
        let Some(third) = right.extras[2] else {
            panic!("slot 2 is present")
        };
        let Some(weather) = right.weather_rect else {
            panic!("weather on")
        };
        assert!(first.x >= weather.x + weather.width - 0.01);
        assert!(third.x >= first.x + first.width - 0.01);
        assert!((first.width - 60.0).abs() < 0.01 && (third.width - 80.0).abs() < 0.01);
        assert!(third.x + third.width <= right.tray_chevron.x + 0.01);
        assert!(with.pill.width > without.pill.width + 139.0);
    }

    #[test]
    fn extras_are_hit_testable_and_absent_on_secondary_screens() {
        let layout = layout_bar(extras_spec(&[60.0, 80.0]), None, 0.0);
        let Some(right) = layout.right else {
            panic!("right zone")
        };
        let Some(r1) = right.extras[1] else {
            panic!("slot 1")
        };
        let y = layout.pill.y + layout.pill.height * 0.5;
        assert_eq!(
            layout.hit_test(r1.x + r1.width * 0.5, y),
            Some(BarHit::Extra(1))
        );
        let secondary = layout_bar(
            BarSpec {
                show_right_zone: false,
                ..extras_spec(&[60.0, 80.0])
            },
            None,
            0.0,
        );
        assert!(secondary.right.is_none());
    }

    #[test]
    fn extras_are_dropped_from_the_end_before_the_weather_when_the_bar_is_too_narrow() {
        let wide = [200.0; MAX_EXTRAS];
        let layout = layout_bar(
            BarSpec {
                screen_width: 900.0,
                ..extras_spec(&wide)
            },
            None,
            0.0,
        );
        let Some(right) = layout.right else {
            panic!("right zone")
        };
        let kept = right.extras.iter().flatten().count();
        assert!(kept < MAX_EXTRAS, "some extras had to go");
        // They go from the end, so the survivors are the first slots.
        assert!(right.extras.iter().take(kept).all(Option::is_some));
        assert!(right.weather_rect.is_some());
        assert!(layout.pill.width <= 900.0 - SCREEN_MARGIN_DIP + 0.01);
    }

    #[test]
    fn scales_linearly_from_80_to_200_and_125_is_larger_than_100() {
        let l80 = layout_bar(spec(80, 6), None, 0.0);
        let l100 = layout_bar(spec(100, 6), None, 0.0);
        let l125 = layout_bar(spec(125, 6), None, 0.0);
        let l200 = layout_bar(spec(200, 6), None, 0.0);

        assert!((l100.metrics.height - BASE_HEIGHT).abs() < 0.01);
        assert!((l100.metrics.icon_size - BASE_ICON).abs() < 0.01);
        assert!((l100.metrics.pitch - BASE_PITCH).abs() < 0.01);
        assert!((l100.metrics.time_font - BASE_TIME_FONT).abs() < 0.01);
        assert!((l100.metrics.date_font - BASE_DATE_FONT).abs() < 0.01);

        assert!(l80.metrics.height < l100.metrics.height);
        assert!(l125.metrics.height > l100.metrics.height * 1.24);
        assert!(l125.pill.width > l100.pill.width * 1.24);
        assert!((l200.metrics.height - BASE_HEIGHT * 2.0).abs() < 0.01);
    }

    #[test]
    fn fits_screen_minus_32_dip_for_0_1_12_and_40_apps_across_scales() {
        for scale in [80, 100, 125, 160, 200] {
            for apps in [0, 1, 12, 40] {
                for screen_width in [1280.0, 1920.0, 2560.0] {
                    let mut s = spec(scale, apps);
                    s.screen_width = screen_width;
                    s.has_music = apps % 2 == 0;
                    let layout = layout_bar(s, None, 0.0);
                    assert!(
                        layout.pill.width <= screen_width - SCREEN_MARGIN_DIP + 0.1,
                        "scale={scale} apps={apps} screen={screen_width}: width={} > max={}",
                        layout.pill.width,
                        screen_width - SCREEN_MARGIN_DIP
                    );
                    assert!(layout.apps.len() <= apps);
                    assert_eq!(layout.overflow.is_some(), layout.apps.len() < apps);
                    // Icons stay strictly ordered left to right.
                    let mut prev_x = layout.start.icon.x;
                    for slot in &layout.apps {
                        assert!(slot.icon.x > prev_x);
                        prev_x = slot.icon.x;
                    }
                }
            }
        }
    }

    #[test]
    fn forty_apps_leave_the_last_ones_behind_a_button_and_keep_their_size() {
        let mut s = spec(125, 40);
        s.screen_width = 1920.0;
        let layout = layout_bar(s, None, 0.0);
        assert!(layout.pill.width <= 1920.0 - SCREEN_MARGIN_DIP + 0.1);
        assert!((layout.metrics.icon_size - BASE_ICON * 1.25).abs() < 0.01);
        assert!(!layout.apps.is_empty() && layout.apps.len() < 40);
        let Some(button) = layout.overflow else {
            panic!("the rest are behind a button")
        };
        let last = layout.apps[layout.apps.len() - 1];
        assert!((button.hit.x - (last.hit.x + last.hit.width)).abs() < 0.01);
        assert_eq!(
            layout.hit_test(button.hit.x + 5.0, button.hit.y + button.hit.height - 5.0),
            Some(BarHit::Overflow)
        );
        // One more would not have fitted: no room is wasted.
        let free = 1920.0 - SCREEN_MARGIN_DIP - layout.pill.width;
        assert!(free < layout.metrics.pitch, "free: {free}");
    }

    #[test]
    fn the_button_only_shows_when_an_app_does_not_fit() {
        let mut s = spec(100, 10);
        let all = layout_bar(s, None, 0.0);
        assert!(all.overflow.is_none());
        s.screen_width = all.pill.width + SCREEN_MARGIN_DIP;
        assert!(layout_bar(s, None, 0.0).overflow.is_none());
        s.screen_width -= 1.0;
        let tight = layout_bar(s, None, 0.0);
        // Its own slot costs one app more.
        assert_eq!(tight.apps.len(), 8);
        assert!(tight.overflow.is_some());
        assert!((tight.metrics.icon_size - BASE_ICON).abs() < 0.01);
    }

    #[test]
    fn floating_leaves_bottom_gap_and_notch_attaches_to_bottom() {
        // 7.2 DIP base gap (9 px at 125% Windows DPI) x 1.25 bar scale.
        let floating = layout_bar(spec(125, 5), None, 0.0);
        assert!((floating.metrics.float_gap - 9.0).abs() < 0.01);
        assert!(floating.reserved_height() > floating.metrics.height);

        let mut notch_spec = spec(125, 5);
        notch_spec.shape = BarShape::Notch;
        let notch = layout_bar(notch_spec, None, 0.0);
        assert_eq!(notch.metrics.float_gap, 0.0);
        assert!((notch.reserved_height() - notch.metrics.height).abs() < 0.01);
    }

    #[test]
    fn music_takes_no_space_when_inactive() {
        let without = layout_bar(spec(125, 5), None, 0.0);
        let mut with_spec = spec(125, 5);
        with_spec.has_music = true;
        let with = layout_bar(with_spec, None, 0.0);

        assert!(without.right.and_then(|r| r.music_cover).is_none());
        assert!(with.right.and_then(|r| r.music_cover).is_some());
        assert!(with.pill.width > without.pill.width + 50.0);
    }

    #[test]
    fn magnification_grows_hovered_icon_and_hit_testing_matches_every_zone() {
        let mut s = spec(125, 4);
        s.has_music = true;
        let rest = layout_bar(s, None, 0.0);
        let target_x = rest.apps[1].icon.x + rest.apps[1].icon.width * 0.5;
        let hovered = layout_bar(s, Some(target_x), 1.0);

        assert!(hovered.apps[1].magnification > 1.40);
        assert!(hovered.apps[1].icon.width > rest.apps[1].icon.width * 1.40);
        // Magnified icon grows upward, keeping bottom baseline anchored.
        let rest_bottom = rest.apps[1].icon.y + rest.apps[1].icon.height;
        let hover_bottom = hovered.apps[1].icon.y + hovered.apps[1].icon.height;
        assert!((rest_bottom - hover_bottom).abs() < 0.5);

        let mid = |r: Rect| (r.x + r.width * 0.5, r.y + r.height * 0.5);
        let (x, y) = mid(rest.start.icon);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::Start));
        let (x, y) = mid(rest.apps[2].icon);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::App(2)));
        let Some(right) = rest.right else {
            panic!("primary screen has right zone");
        };
        let Some(cover) = right.music_cover else {
            panic!("music cover");
        };
        let (x, y) = mid(cover);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::MusicCover));
        let Some(toggle) = right.music_toggle else {
            panic!("music toggle");
        };
        let (x, y) = mid(toggle);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::MusicToggle));
        let (x, y) = mid(right.tray_chevron);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::TrayChevron));
        let (x, y) = mid(right.quick_settings);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::QuickSettings));
        let (x, y) = mid(right.clock);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::Clock));
        let (x, y) = mid(right.bell);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::Bell));
        let (x, y) = mid(right.show_desktop);
        assert_eq!(rest.hit_test(x, y), Some(BarHit::ShowDesktop));
        assert!(right.end_separator_x > right.bell.x + right.bell.width);
        // Left margin of the pill counts as Start.
        assert_eq!(
            rest.hit_test(rest.pill.x + 1.0, rest.pill.y + rest.pill.height * 0.5),
            Some(BarHit::Start)
        );
    }

    #[test]
    fn gaussian_dock_uses_curve_and_bulge() {
        let s = spec(100, 7);
        let rest = layout_bar(s, None, 0.0);
        let center_3 = rest.apps[3].icon.x + rest.apps[3].icon.width * 0.5;
        let hovered = layout_bar(s, Some(center_3), 1.0);

        // 143% under pointer, ~126-127% neighbour, ~105-106% second neighbour.
        assert!((hovered.apps[3].magnification - 1.43).abs() < 0.01);
        assert!((hovered.apps[2].magnification - 1.261).abs() < 0.015);
        assert!((hovered.apps[4].magnification - 1.261).abs() < 0.015);
        assert!((hovered.apps[1].magnification - 1.058).abs() < 0.015);
        assert!((hovered.apps[5].magnification - 1.058).abs() < 0.015);

        // Continuous tracking: midpoint between two icons grows both equally.
        let mid_2_3 = 0.5
            * ((rest.apps[2].icon.x + rest.apps[2].icon.width * 0.5)
                + (rest.apps[3].icon.x + rest.apps[3].icon.width * 0.5));
        let between = layout_bar(s, Some(mid_2_3), 1.0);
        assert!((between.apps[2].magnification - between.apps[3].magnification).abs() < 0.005);
        assert!(between.apps[2].magnification > 1.35);

        // Pill widens centered on both sides (+16..21 DIP at 100% bar scale).
        let growth = hovered.pill.width - rest.pill.width;
        assert!((15.0..=22.0).contains(&growth), "growth={growth}");
        let rest_cx = rest.pill.x + rest.pill.width * 0.5;
        let hover_cx = hovered.pill.x + hovered.pill.width * 0.5;
        assert!((rest_cx - hover_cx).abs() < 0.05);

        // Upper edge bulge: 11.2 DIP peak at center, ±160 DIP span, 0 outside,
        // and stays steady when gliding across the gap between adjacent icons.
        let Some(bulge) = hovered.bulge else {
            panic!("bulge present over app");
        };
        assert!((bulge.height - BASE_BULGE_HEIGHT).abs() < 0.2);
        let Some(between_bulge) = between.bulge else {
            panic!("bulge present between adjacent apps");
        };
        assert!(
            (between_bulge.height - bulge.height).abs() < 0.05,
            "bulge should not dip between icons: over={} between={}",
            bulge.height,
            between_bulge.height
        );
        assert!((bulge.half_width - BASE_BULGE_HALF_WIDTH).abs() < 0.1);
        assert!((hovered.bulge_lift_at(bulge.center_x) - bulge.height).abs() < 0.01);
        assert_eq!(
            hovered.bulge_lift_at(bulge.center_x + bulge.half_width),
            0.0
        );
        assert_eq!(
            hovered.bulge_lift_at(bulge.center_x - bulge.half_width),
            0.0
        );
    }

    #[test]
    fn ease_anim_follows_enter_and_exit_durations_and_settles() {
        let mut anim = EaseAnim::at(0.0);
        assert!(anim.is_settled());
        anim.animate_to(1.0, DOCK_ENTER_MS);
        assert!(!anim.is_settled());
        // At 30 ms of 100 ms ease-out cubic: 1 - 0.7^3 = 0.657.
        assert!(anim.step_ms(30.0));
        assert!((anim.value - 0.657).abs() < 0.01);
        // At 100 ms: settled at 1.0.
        assert!(anim.step_ms(70.0));
        assert!(anim.is_settled());
        assert_eq!(anim.value, 1.0);
        assert!(!anim.step_ms(16.0));

        // Exit in 150 ms.
        anim.animate_to(0.0, DOCK_EXIT_MS);
        assert!(anim.step_ms(30.0));
        assert!((anim.value - 0.512).abs() < 0.01);
        assert!(anim.step_ms(120.0));
        assert!(anim.is_settled());
        assert_eq!(anim.value, 0.0);
    }

    #[test]
    fn app_left_click_decisions() {
        assert_eq!(decide_app_left_click(0, false), AppClickAction::Launch);
        assert_eq!(decide_app_left_click(1, false), AppClickAction::Activate);
        assert_eq!(decide_app_left_click(1, true), AppClickAction::Minimize);
        assert_eq!(decide_app_left_click(2, false), AppClickAction::None);
        assert_eq!(decide_app_left_click(2, true), AppClickAction::None);
        assert_eq!(decide_app_left_click(5, true), AppClickAction::None);
        assert_eq!(preview_open_delay_ms(false), 420);
        assert_eq!(preview_open_delay_ms(true), 0);
    }

    #[test]
    fn win_number_launches_minimizes_activates_and_cycles_all_windows() {
        assert_eq!(decide_app_win_number(&[], 0), WinNumberAction::Launch);
        assert_eq!(decide_app_win_number(&[7], 7), WinNumberAction::Minimize);
        assert_eq!(decide_app_win_number(&[7], 1), WinNumberAction::Activate(7));
        // Two windows: front one is foreground -> the other.
        assert_eq!(
            decide_app_win_number(&[20, 10], 20),
            WinNumberAction::Activate(10)
        );
        // No window of the app in foreground -> frontmost.
        assert_eq!(
            decide_app_win_number(&[30, 10, 20], 99),
            WinNumberAction::Activate(30)
        );
        // Three windows: repeated presses visit every window, even though the
        // front-to-back order changes after each activation.
        let mut order = vec![30_isize, 10, 20];
        let mut fg = 30;
        let mut seen = vec![fg];
        for _ in 0..3 {
            let WinNumberAction::Activate(next) = decide_app_win_number(&order, fg) else {
                panic!("expected activation");
            };
            fg = next;
            seen.push(fg);
            order.retain(|&h| h != fg);
            order.insert(0, fg);
        }
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen, vec![10, 20, 30]);
        // Mouse click on the same app does nothing with several windows.
        assert_eq!(decide_app_left_click(3, true), AppClickAction::None);
    }

    #[test]
    fn preview_trigger_is_cancelled_by_click_right_click_and_drag() {
        let free = PreviewGuard::default();
        let mut trigger = PreviewTrigger::default();
        trigger.arm(0, 2);
        assert!(trigger.is_pending());
        // A click / right click / drag start cancels the armed preview.
        assert!(trigger.cancel());
        assert!(!trigger.cancel());
        assert_eq!(trigger.take_if_allowed(free), None);

        trigger.arm(0, 2);
        assert_eq!(trigger.take_if_allowed(free), Some((0, 2)));
        assert_eq!(trigger.take_if_allowed(free), None);
    }

    #[test]
    fn preview_trigger_does_not_open_during_menu_drag_or_press() {
        for guard in [
            PreviewGuard {
                menu_open: true,
                ..PreviewGuard::default()
            },
            PreviewGuard {
                dragging: true,
                ..PreviewGuard::default()
            },
            PreviewGuard {
                pressed: true,
                ..PreviewGuard::default()
            },
        ] {
            let mut trigger = PreviewTrigger::default();
            trigger.arm(1, 3);
            assert_eq!(trigger.take_if_allowed(guard), None);
            assert!(!trigger.is_pending(), "a blocked preview is dropped");
        }
    }

    #[test]
    fn pressed_box_is_40_by_33_6_centered_on_the_pill_and_never_hidden_by_the_icon() {
        let mut s = spec(100, 5);
        s.magnify_percent = 146;
        let rest = layout_bar(s, None, 0.0);
        let Some(boxed) = rest.pressed_box_for_app(2) else {
            panic!("slot 2 exists");
        };
        assert!((boxed.width - 40.0).abs() < 0.01);
        assert!((boxed.height - 33.6).abs() < 0.01);
        let cy = rest.pill.y + rest.pill.height * 0.5;
        assert!((boxed.y + boxed.height * 0.5 - cy).abs() < 0.01);
        assert!(boxed.y >= rest.pill.y && boxed.y + boxed.height <= rest.pill.y + rest.pill.height);

        let slot = rest.apps[2].icon;
        let hovered = layout_bar(s, Some(slot.x + slot.width * 0.5), 1.0);
        let big = hovered.apps[2].icon;
        let Some(boxed) = hovered.pressed_box_for_app(2) else {
            panic!("slot 2 exists");
        };
        assert!(big.width > slot.width);
        // The magnified icon sits inside the box with a margin on every side.
        assert!(boxed.x < big.x && boxed.x + boxed.width > big.x + big.width);
        assert!(boxed.y < big.y && boxed.y + boxed.height > big.y + big.height);
    }

    #[test]
    fn tray_icons_reserve_space_between_music_and_chevron() {
        let mut s = spec(100, 4);
        s.has_music = true;
        s.tray_icon_count = 3;
        let layout = layout_bar(s, None, 0.0);
        let Some(right) = layout.right else {
            panic!("primary screen has right zone");
        };
        let Some(tray) = right.tray_icons else {
            panic!("tray icons reserved");
        };
        let Some(toggle) = right.music_toggle else {
            panic!("music toggle");
        };
        assert!(tray.x >= toggle.x + toggle.width - 0.5);
        assert!((tray.width - 3.0 * BASE_TRAY_ICON_PITCH).abs() < 0.01);
        assert!((right.tray_chevron.x - (tray.x + tray.width)).abs() < 0.01);
    }

    #[test]
    fn widgets_fit_within_screen_minus_32_for_0_7_12_and_40_apps() {
        for apps in [0, 7, 12, 40] {
            for screen_width in [1280.0, 1920.0, 2560.0] {
                let mut s = spec(100, apps);
                s.screen_width = screen_width;
                s.web_count = 2;
                s.has_music = true;
                s.limits_count = 3;
                s.show_weather = true;
                let layout = layout_bar(s, None, 0.0);
                assert!(
                    layout.pill.width <= screen_width - SCREEN_MARGIN_DIP + 0.1,
                    "apps={apps} screen={screen_width}: width={} > max={}",
                    layout.pill.width,
                    screen_width - SCREEN_MARGIN_DIP
                );
                assert_eq!(layout.overflow.is_some(), layout.apps.len() < apps);
                assert_eq!(layout.webs.len(), 2);
            }
        }
    }

    #[test]
    fn drop_order_removes_reset_then_percent_then_weather_then_the_last_apps() {
        let mut s = spec(100, 10);
        s.web_count = 1;
        s.has_music = true;
        s.limits_count = 3;
        s.show_weather = true;

        // Plenty of room: full limits + weather + full icon size.
        s.screen_width = 1920.0;
        let full = layout_bar(s, None, 0.0);
        let Some(r_full) = full.right else {
            panic!("primary");
        };
        assert_eq!(r_full.limits_detail, LimitsDetail::Full);
        assert!(r_full.weather_rect.is_some());
        assert!((full.metrics.icon_size - BASE_ICON).abs() < 0.01);

        // Tighter by 10 DIP from ideal: drops reset time first (PercentOnly), weather stays, icons unshrunk.
        s.screen_width = full.pill.width + SCREEN_MARGIN_DIP - 10.0;
        let pct_only = layout_bar(s, None, 0.0);
        let Some(r_pct) = pct_only.right else {
            panic!("primary");
        };
        assert_eq!(r_pct.limits_detail, LimitsDetail::PercentOnly);
        assert!(r_pct.weather_rect.is_some());
        assert!((pct_only.metrics.icon_size - BASE_ICON).abs() < 0.01);

        // Tighter than PercentOnly: drops percentage text (RingsOnly), weather stays, icons unshrunk.
        s.screen_width = pct_only.pill.width + SCREEN_MARGIN_DIP - 10.0;
        let rings = layout_bar(s, None, 0.0);
        let Some(r_rings) = rings.right else {
            panic!("primary");
        };
        assert_eq!(r_rings.limits_detail, LimitsDetail::RingsOnly);
        assert!(r_rings.weather_rect.is_some());
        assert!((rings.metrics.icon_size - BASE_ICON).abs() < 0.01);

        // Tighter than RingsOnly + weather: drops weather, icons still unshrunk.
        s.screen_width = rings.pill.width + SCREEN_MARGIN_DIP - 10.0;
        let no_wx = layout_bar(s, None, 0.0);
        let Some(r_no_wx) = no_wx.right else {
            panic!("primary");
        };
        assert_eq!(r_no_wx.limits_detail, LimitsDetail::RingsOnly);
        assert!(r_no_wx.weather_rect.is_none());
        assert!((no_wx.metrics.icon_size - BASE_ICON).abs() < 0.01);

        // Even tighter: the last apps go behind the button.
        s.screen_width = no_wx.pill.width + SCREEN_MARGIN_DIP - 80.0;
        let shrunk = layout_bar(s, None, 0.0);
        let Some(r_shrunk) = shrunk.right else {
            panic!("primary");
        };
        assert_eq!(r_shrunk.limits_detail, LimitsDetail::RingsOnly);
        assert!(r_shrunk.weather_rect.is_none());
        assert!((shrunk.metrics.icon_size - BASE_ICON).abs() < 0.01);
        assert!(shrunk.overflow.is_some() && shrunk.apps.len() < 10);
    }

    #[test]
    fn hit_test_covers_webs_limits_and_weather_and_secondary_hides_widgets() {
        let mut s = spec(100, 3);
        s.web_count = 2;
        s.has_music = true;
        s.limits_count = 3;
        s.show_weather = true;
        let layout = layout_bar(s, None, 0.0);
        let mid = |r: Rect| (r.x + r.width * 0.5, r.y + r.height * 0.5);

        let (x, y) = mid(layout.webs[0].icon);
        assert_eq!(layout.hit_test(x, y), Some(BarHit::Web(0)));
        let (x, y) = mid(layout.webs[1].icon);
        assert_eq!(layout.hit_test(x, y), Some(BarHit::Web(1)));
        let Some(right) = layout.right else {
            panic!("primary");
        };
        let Some(limits_rect) = right.limits_rect else {
            panic!("limits");
        };
        let (x, y) = mid(limits_rect);
        assert_eq!(layout.hit_test(x, y), Some(BarHit::Limits));
        let Some(weather_rect) = right.weather_rect else {
            panic!("weather");
        };
        let (x, y) = mid(weather_rect);
        assert_eq!(layout.hit_test(x, y), Some(BarHit::Weather));

        // Secondary screen hides all widgets (webs, limits, weather).
        s.show_right_zone = false;
        let secondary = layout_bar(s, None, 0.0);
        assert!(secondary.webs.is_empty());
        assert!(secondary.right.is_none());
    }

    #[test]
    fn widget_card_blocks_preview_and_hide_remaining_counts_from_leave() {
        let mut trigger = PreviewTrigger::default();
        trigger.arm(0, 1);
        let guard = PreviewGuard {
            widget_card_open: true,
            ..PreviewGuard::default()
        };
        assert_eq!(trigger.take_if_allowed(guard), None);

        // Pointer left the bar 300 ms ago while preview was fading: only 400 ms remain.
        assert_eq!(hide_remaining_ms(0, HIDE_LEAVE_DELAY_MS), 700);
        assert_eq!(hide_remaining_ms(300, HIDE_LEAVE_DELAY_MS), 400);
        assert_eq!(hide_remaining_ms(700, HIDE_LEAVE_DELAY_MS), 0);
        assert_eq!(hide_remaining_ms(950, HIDE_LEAVE_DELAY_MS), 0);
    }

    fn side_spec(position: BarPosition, app_count: usize) -> BarSpec {
        BarSpec {
            position,
            screen_width: 1080.0,
            ..spec(100, app_count)
        }
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.x + r.width * 0.5, r.y + r.height * 0.5)
    }

    #[test]
    fn a_right_bar_is_a_column_against_the_right_edge() {
        let bottom = layout_bar(spec(100, 5), None, 0.0);
        let side = layout_bar(side_spec(BarPosition::Right, 5), None, 0.0);
        assert_eq!(side.position, BarPosition::Right);
        // The pill is as thick as the bottom pill is tall and as long as it was wide.
        assert!((side.pill.width - bottom.pill.height).abs() < 0.01);
        assert!(side.pill.height > side.pill.width);
        // The float gap sits against the screen edge; the dock headroom faces the centre.
        let gap = side.metrics.float_gap;
        // The window height is rounded up to whole DIPs, which can add a fraction to the gap.
        assert!((side.pill.x + side.pill.width + gap - side.window_width).abs() < 1.0);
        assert!(side.pill.x >= side.metrics.top_headroom - 0.01);
        assert!(side.window_height <= 1080.0);
        // Start first, then the apps, all going down the column and centred across it.
        let mut previous = center(side.start.icon).1;
        let pill_cx = side.pill.x + side.pill.width * 0.5;
        for slot in &side.apps {
            let (cx, cy) = center(slot.icon);
            assert!(cy > previous, "apps go down the column");
            assert!((slot.icon.width - slot.icon.height).abs() < 0.01);
            assert!((cx - pill_cx).abs() < side.metrics.scale * 3.0);
            previous = cy;
        }
    }

    #[test]
    fn a_left_bar_mirrors_the_right_one() {
        let right = layout_bar(side_spec(BarPosition::Right, 5), None, 0.0);
        let left = layout_bar(side_spec(BarPosition::Left, 5), None, 0.0);
        assert!((left.window_width - right.window_width).abs() < 0.01);
        assert!((left.pill.x - right.metrics.float_gap).abs() < 1.0);
        assert!(
            (left.pill.x + left.pill.width + left.metrics.top_headroom - left.window_width).abs()
                < 1.0
        );
        for (l, r) in left.apps.iter().zip(&right.apps) {
            assert!((l.icon.y - r.icon.y).abs() < 0.01);
            let mirrored = left.window_width - (r.icon.x + r.icon.width);
            assert!((l.icon.x - mirrored).abs() < 0.01);
        }
    }

    #[test]
    fn clicks_on_a_column_hit_the_icons_where_they_are_drawn() {
        for position in [BarPosition::Left, BarPosition::Right] {
            let layout = layout_bar(side_spec(position, 4), None, 0.0);
            let (sx, sy) = center(layout.start.icon);
            assert_eq!(layout.hit_test(sx, sy), Some(BarHit::Start), "{position:?}");
            for (index, slot) in layout.apps.iter().enumerate() {
                let (x, y) = center(slot.icon);
                assert_eq!(
                    layout.hit_test(x, y),
                    Some(BarHit::App(index)),
                    "{position:?}"
                );
            }
            let Some(right) = layout.right else {
                panic!("primary screen has a right zone")
            };
            let (x, y) = center(right.clock);
            assert_eq!(layout.hit_test(x, y), Some(BarHit::Clock), "{position:?}");
            let (x, y) = center(right.bell);
            assert_eq!(layout.hit_test(x, y), Some(BarHit::Bell), "{position:?}");
            let (x, y) = center(right.show_desktop);
            assert_eq!(
                layout.hit_test(x, y),
                Some(BarHit::ShowDesktop),
                "{position:?}"
            );
            // Far from the pill nothing is hit.
            assert_eq!(layout.hit_test(0.0, 0.0), None, "{position:?}");
        }
    }

    #[test]
    fn the_dock_effect_of_a_column_grows_toward_the_screen_centre() {
        for position in [BarPosition::Left, BarPosition::Right] {
            let rest = layout_bar(side_spec(position, 6), None, 0.0);
            let (_, pointer_y) = center(rest.apps[2].icon);
            let hovered = layout_bar(side_spec(position, 6), Some(pointer_y), 1.0);
            let before = rest.apps[2].icon;
            let after = hovered.apps[2].icon;
            assert!(after.width > before.width + 1.0, "{position:?} grows");
            if position == BarPosition::Right {
                assert!(after.x < before.x, "right column grows leftwards");
                assert!((after.x + after.width - (before.x + before.width)).abs() < 0.01);
            } else {
                assert!(
                    after.x + after.width > before.x + before.width,
                    "left column grows rightwards"
                );
                assert!((after.x - before.x).abs() < 0.01);
            }
            assert!(
                hovered.pill.height > rest.pill.height,
                "the column swells along its length"
            );
            assert!(hovered.bulge.is_some());
        }
    }

    #[test]
    fn a_column_right_zone_stacks_inside_the_pill_and_drops_the_wide_widgets() {
        let mut extras = [0.0; MAX_EXTRAS];
        extras[0] = 70.0;
        let layout = layout_bar(
            BarSpec {
                show_weather: true,
                has_music: true,
                limits_count: 2,
                tray_icon_count: 2,
                extras,
                ..side_spec(BarPosition::Right, 5)
            },
            None,
            0.0,
        );
        let Some(right) = layout.right else {
            panic!("primary screen has a right zone")
        };
        let pill = layout.pill;
        let inside = |r: Rect| {
            r.x >= pill.x - 0.01
                && r.x + r.width <= pill.x + pill.width + 0.01
                && r.y >= pill.y - 0.01
                && r.y + r.height <= pill.y + pill.height + 0.01
        };
        assert!(
            right.extras.iter().all(Option::is_none),
            "wide extras are left out"
        );
        for rect in [
            right.music_rect,
            right.limits_rect,
            right.weather_rect,
            right.tray_icons,
            Some(right.tray_chevron),
            Some(right.quick_settings),
            Some(right.clock),
            Some(right.bell),
        ]
        .into_iter()
        .flatten()
        {
            assert!(inside(rect), "{rect:?} fits the column {pill:?}");
        }
        assert_eq!(right.limits_detail, LimitsDetail::RingsOnly);
        let order = [
            right.music_rect.map(|r| r.y),
            right.limits_rect.map(|r| r.y),
            right.weather_rect.map(|r| r.y),
            right.tray_icons.map(|r| r.y),
            Some(right.tray_chevron.y),
            Some(right.quick_settings.y),
            Some(right.clock.y),
            Some(right.bell.y),
            Some(right.show_desktop.y),
        ];
        let ys: Vec<f32> = order.into_iter().flatten().collect();
        assert!(ys.windows(2).all(|w| w[0] < w[1]), "top to bottom: {ys:?}");
        assert!(right.show_desktop.y + right.show_desktop.height <= pill.y + pill.height + 0.01);
    }

    #[test]
    fn a_column_leaves_the_last_apps_behind_the_button_on_a_short_screen() {
        let layout = layout_bar(
            BarSpec {
                screen_width: 500.0,
                ..side_spec(BarPosition::Left, 12)
            },
            None,
            0.0,
        );
        assert!(layout.window_height <= 500.0 + 0.01);
        assert!(layout.pill.height <= 500.0 - SCREEN_MARGIN_DIP + 0.01);
        let Some(button) = layout.overflow else {
            panic!("twelve apps do not fit")
        };
        let last = layout.apps[layout.apps.len() - 1];
        assert!(button.icon.y > last.icon.y);
        assert_eq!(
            layout.hit_test(button.icon.x + 2.0, button.icon.y + 2.0),
            Some(BarHit::Overflow)
        );
    }

    #[test]
    fn the_pressed_box_of_a_column_wraps_the_icon() {
        let layout = layout_bar(side_spec(BarPosition::Right, 4), None, 0.0);
        let Some(boxed) = layout.pressed_box_for_app(1) else {
            panic!("app 1 exists")
        };
        let icon = layout.apps[1].icon;
        assert!(boxed.x <= icon.x && boxed.x + boxed.width >= icon.x + icon.width);
        assert!(boxed.y <= icon.y && boxed.y + boxed.height >= icon.y + icon.height);
    }
}
