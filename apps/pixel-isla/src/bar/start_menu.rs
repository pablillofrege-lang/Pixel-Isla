//! Own Start Menu (`OwnStart`):
//! - Dark capsule rising from above the Start button (~40 ms) and morphing
//!   into a centered 660×720 DIP panel in ~240 ms; shrinks back on Esc / Win.
//! - Search bar («Buscar aplicaciones, configuración y archivos») indexing
//!   Start Menu apps, Windows Settings (`ms-settings:*`), and user files.
//! - «Anclados» grid + «Todas las aplicaciones» scrollable list + footer with
//!   user badge, folder, Windows Settings and power menu.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::Result;
use pixel_config::{BarPosition, StartPin};
use pixel_shell::{
    icons::{IconImage, resolve_bare_executable},
    launcher,
    tracker::normalize_id,
};
use windows::{
    UI::Composition::{
        CompositionDrawingSurface, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
    },
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Input::KeyboardAndMouse::{
                ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
                VK_BACK, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
                GetWindowRect, HWND_TOPMOST, IDC_ARROW, IsWindow, IsWindowVisible, KillTimer,
                LoadCursorW, PostMessageW, RegisterClassW, SW_HIDE, SW_SHOW, SWP_SHOWWINDOW,
                SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{HSTRING, Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::{bar::menu::MouseHook, gfx::Gfx};

mod paint;
mod state;
pub use paint::{StartScene, paint_start_menu};
use state::{NameEdit, Release, StartCallback, StartChanges, app_actions};

const START_CLASS: PCWSTR = w!("PixelIsla.OwnStart");
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;
const TIMER_CARET: usize = 1;
const TIMER_DRAG: usize = 2;
const CARET_MS: u32 = 530;
/// How long a tile waits on the side of another before taking its place.
const DRAG_HOLD_MS: u32 = 320;
/// More letters than headings the list of apps can have above a row.
const HEADINGS_MAX: usize = 40;

pub const MSG_START_CLOSE: u32 = WM_APP + 40;
pub const MSG_START_REPAINT: u32 = WM_APP + 41;
/// Something was pinned, unpinned or moved: see [`OwnStartPopup::take_changes`].
pub const MSG_START_PINS: u32 = WM_APP + 42;
pub const MSG_START_INDEX_READY: u32 = WM_APP + 43;

/// Final panel size in DIPs (825×900 px at 125% DPI).
pub const START_W: f32 = 660.0;
pub const START_H: f32 = 720.0;
pub const START_RADIUS: f32 = 12.0;
/// Sits flush above the bar (~2 DIP).
pub const START_GAP_ABOVE_BAR: f32 = 2.0;
pub const START_OPEN_MS: f32 = 240.0;
pub const START_CLOSE_MS: f32 = 180.0;
/// Where the opening animation starts (a sliver, so the first frame shows).
const START_OPEN_FROM: f32 = 0.02;

/// Where the own Start is between closed and open. Pure, so the toggle of the
/// Windows key (open, close, and both in a hurry) is tested without a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartPhase {
    #[default]
    Closed,
    /// Visible and growing.
    Opening,
    Open,
    /// Still visible, shrinking; it no longer counts as open.
    Closing,
}

/// What the window must do after a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartStep {
    /// Show it from nothing.
    Show,
    /// It was shrinking: grow again from where it is, without a jump.
    Reopen,
    /// Shrink from where it is.
    Shrink,
    /// Hide at once (no animation).
    Hide,
    /// Nothing to do.
    Nothing,
}

impl StartPhase {
    /// What the key and the Start button look at: shown and not on its way out.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Opening | Self::Open)
    }

    #[must_use]
    pub const fn is_visible(self) -> bool {
        !matches!(self, Self::Closed)
    }

    /// For a press of the Windows key that found the Start open when it went
    /// down: whether it has closed meanwhile, so there is nothing left to do.
    #[must_use]
    pub const fn closed_by_this_press(self) -> bool {
        !self.is_open()
    }

    /// A request to open. `animated` is the liquid opening.
    pub const fn open(&mut self, animated: bool) -> StartStep {
        let step = match *self {
            Self::Closed => StartStep::Show,
            Self::Closing => StartStep::Reopen,
            Self::Opening | Self::Open => StartStep::Nothing,
        };
        if !matches!(step, StartStep::Nothing) {
            *self = if animated { Self::Opening } else { Self::Open };
        }
        step
    }

    /// A request to close (the key, Esc, a click outside, the focus going away).
    /// Asking twice, or while already closed, does nothing.
    pub const fn close(&mut self, animated: bool) -> StartStep {
        if !self.is_open() {
            return StartStep::Nothing;
        }
        if animated {
            *self = Self::Closing;
            StartStep::Shrink
        } else {
            *self = Self::Closed;
            StartStep::Hide
        }
    }

    /// The Windows key or the Start button: open closes, anything else opens.
    /// The same two steps `Bar::toggle_own_start` takes (`is_open`, then
    /// `begin_close` or `show`), in one call for the tests.
    #[cfg(test)]
    pub const fn toggle(&mut self, animated: bool) -> StartStep {
        if self.is_open() {
            self.close(animated)
        } else {
            self.open(animated)
        }
    }

    /// The running animation reached its end.
    pub const fn animation_finished(&mut self) {
        *self = match *self {
            Self::Opening => Self::Open,
            Self::Closing => Self::Closed,
            other => other,
        };
    }
}

/// For this long after it shows, the Start does not close because the focus
/// left it: taking the focus from the desktop or another program can bounce for
/// a moment, and closing then would hide it before it was ever seen.
pub const START_FOCUS_GRACE_MS: u128 = 350;

/// Whether losing the focus `since_shown_ms` after showing closes the Start.
#[must_use]
pub const fn focus_loss_closes(since_shown_ms: Option<u128>) -> bool {
    match since_shown_ms {
        Some(ms) => ms >= START_FOCUS_GRACE_MS,
        None => true,
    }
}

/// Progress the opening animation starts from: the sliver when it comes from
/// nothing, the current size when it was shrinking (no jump back to the start).
#[must_use]
pub fn start_open_progress(step: StartStep, current: f32, animated: bool) -> f32 {
    if !animated {
        return 1.0;
    }
    match step {
        StartStep::Reopen => current.clamp(START_OPEN_FROM, 1.0),
        _ => START_OPEN_FROM,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    App,
    Setting,
    File,
}

impl EntryKind {
    #[must_use]
    pub fn subtitle(self) -> &'static str {
        let s = &crate::strings::text().start_menu;
        match self {
            Self::App => s.kind_app,
            Self::Setting => s.kind_setting,
            Self::File => s.kind_file,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StartEntry {
    pub name: String,
    pub target: String,
    pub kind: EntryKind,
    pub icon: Option<Arc<IconImage>>,
    /// What Start remembers it by: the program, or its shortcut when that one adds
    /// something to the program (a browser profile). Empty when it is not an app.
    pub pin_id: String,
    /// What the bar remembers it by, the same as its windows.
    pub bar_id: String,
}

impl StartEntry {
    #[must_use]
    pub fn new(name: String, target: String, kind: EntryKind) -> Self {
        let id = if kind == EntryKind::App {
            normalize_id(
                resolve_bare_executable(&target)
                    .as_deref()
                    .unwrap_or(&target),
            )
        } else {
            String::new()
        };
        Self {
            name,
            target,
            kind,
            icon: None,
            bar_id: id.clone(),
            pin_id: id,
        }
    }
}

/// A tile among the pinned ones.
#[derive(Clone, Debug)]
pub enum StartTile {
    App(StartEntry),
    Folder { name: String, apps: Vec<StartEntry> },
}

/// The open right-click menu, with its corner at the pointer.
#[derive(Clone, Debug)]
pub struct StartMenu {
    x: f32,
    y: f32,
    /// A row without action is dimmed.
    rows: Vec<(String, Option<StartClick>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartView {
    Pinned,
    AllApps,
    /// Inside the folder at this place among the pinned tiles.
    Folder(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PowerAction {
    Sleep,
    Lock,
    SignOut,
    Restart,
    Shutdown,
}

impl PowerAction {
    const ALL: [Self; 5] = [
        Self::Sleep,
        Self::Lock,
        Self::SignOut,
        Self::Restart,
        Self::Shutdown,
    ];

    fn label(self) -> &'static str {
        let s = &crate::strings::text().start_menu;
        match self {
            Self::Sleep => s.power_sleep,
            Self::Lock => s.power_lock,
            Self::SignOut => s.power_sign_out,
            Self::Restart => s.power_restart,
            Self::Shutdown => s.power_shut_down,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchResults {
    pub best: Option<StartEntry>,
    pub apps: Vec<StartEntry>,
    pub settings: Vec<StartEntry>,
    pub files: Vec<StartEntry>,
}

impl SearchResults {
    #[must_use]
    pub fn flat_items(&self) -> Vec<&StartEntry> {
        let mut out = Vec::new();
        if let Some(best) = &self.best {
            out.push(best);
        }
        out.extend(self.apps.iter());
        out.extend(self.settings.iter());
        out.extend(self.files.iter());
        out
    }
}

impl PartialEq for StartEntry {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.target == other.target && self.kind == other.kind
    }
}

/// Morph state for the OwnStart liquid birth / shrink animation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StartMorph {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub content_alpha: f32,
}

/// Evaluates the capsule-to-panel morph at linear progress `p` (`0.0..=1.0`).
/// `anchor_x_dip` is the Start button's center x relative to the panel's left edge.
#[cfg(test)]
#[must_use]
pub fn start_morph(progress: f32, anchor_x_dip: f32) -> StartMorph {
    start_morph_sized(progress, anchor_x_dip, START_W, START_H)
}

/// The morph for a Start panel beside a bar at `position`. Beside a column the capsule
/// is born against the bar and grows across the screen: the bottom bar's morph turned
/// a quarter, with `along_dip` the Start button's centre down the panel's height.
#[must_use]
pub fn start_morph_side(
    position: BarPosition,
    progress: f32,
    along_dip: f32,
    panel_w: f32,
    panel_h: f32,
) -> StartMorph {
    if position == BarPosition::Bottom {
        return start_morph_sized(progress, along_dip, panel_w, panel_h);
    }
    // Laid out as a panel `panel_h` wide and `panel_w` tall, then turned.
    let flat = start_morph_sized(progress, along_dip, panel_h, panel_w);
    let turned = pixel_core::bar::turn_rect(
        position,
        panel_w,
        pixel_core::layout::Rect {
            x: flat.x,
            y: flat.y,
            width: flat.width,
            height: flat.height,
        },
    );
    StartMorph {
        x: turned.x,
        y: turned.y,
        width: turned.width,
        height: turned.height,
        ..flat
    }
}

#[must_use]
pub fn start_morph_sized(
    progress: f32,
    anchor_x_dip: f32,
    panel_w: f32,
    panel_h: f32,
) -> StartMorph {
    let p = progress.clamp(0.0, 1.0);
    // The height rises FIRST (fast quartic ease-out),
    // while width stays a narrow tall capsule and expands later (delayed smoothstep).
    let inv = 1.0 - p;
    let h_ease = 1.0 - inv * inv * inv * inv;
    let wp = ((p - 0.12) / 0.52).clamp(0.0, 1.0);
    let w_ease = wp * wp * (3.0 - 2.0 * wp);

    let start_w = 285.0_f32.min(panel_w);
    let start_h = 260.0_f32.min(panel_h);
    let width = start_w + (panel_w - start_w) * w_ease;
    let height = start_h + (panel_h - start_h) * h_ease;

    // Emerges slightly to the right of the Start button and settles centered.
    let start_cx =
        (anchor_x_dip + 36.0).clamp(start_w * 0.5, (panel_w - start_w * 0.5).max(start_w * 0.5));
    let end_cx = panel_w * 0.5;
    let cx = start_cx + (end_cx - start_cx) * w_ease;
    let x = (cx - width * 0.5).clamp(0.0, (panel_w - width).max(0.0));
    let y = (panel_h - height).max(0.0);

    // At 40 ms (p ≈ 0.167): full tall capsule (radius ≈ width/2); settles to 12 DIP.
    let cap_r = (width * 0.5).min(height * 0.5);
    let radius = (START_RADIUS + (cap_r - START_RADIUS) * (1.0 - w_ease).powi(2))
        .min(width * 0.5)
        .min(height * 0.5);
    let content_alpha = ((p - 0.28) / 0.36).clamp(0.0, 1.0);

    StartMorph {
        x,
        y,
        width,
        height,
        radius,
        content_alpha,
    }
}

/// Computes the Start panel screen position `(x_px, y_px)` and clamped size
/// `(w_dip, h_dip)` so it fits inside `screen` without ever covering the bar
/// (including 1080p at 150% DPI, 1366×768 at 100%, and Left/Right side bars).
#[must_use]
pub fn compute_start_panel_rect(
    bar_pos: BarPosition,
    anchor_px: (i32, i32),
    bar_edge_px: i32,
    screen: RECT,
    dpi: f32,
) -> (i32, i32, f32, f32) {
    let margin_dip = 8.0_f32;
    let margin_px = (margin_dip * dpi).round() as i32;
    let gap_px = (START_GAP_ABOVE_BAR * dpi).round() as i32;
    let screen_w_dip = ((screen.right - screen.left) as f32 / dpi).max(360.0);
    let screen_h_dip = ((screen.bottom - screen.top) as f32 / dpi).max(320.0);

    match bar_pos {
        BarPosition::Bottom => {
            let avail_h_dip =
                ((bar_edge_px - screen.top) as f32 / dpi - START_GAP_ABOVE_BAR - margin_dip)
                    .max(280.0);
            let w_dip = START_W.min((screen_w_dip - margin_dip * 2.0).max(360.0));
            let h_dip = START_H.min(avail_h_dip);
            let w_px = (w_dip * dpi).ceil() as i32;
            let h_px = (h_dip * dpi).ceil() as i32;
            let x = screen.left + (((screen.right - screen.left) - w_px) / 2).max(margin_px);
            let y = (bar_edge_px - h_px - gap_px).max(screen.top + margin_px);
            (x, y, w_dip, h_dip)
        }
        BarPosition::Left => {
            let avail_w_dip =
                ((screen.right - bar_edge_px) as f32 / dpi - START_GAP_ABOVE_BAR - margin_dip)
                    .max(360.0);
            let w_dip = START_W.min(avail_w_dip);
            let h_dip = START_H.min((screen_h_dip - margin_dip * 2.0).max(280.0));
            let w_px = (w_dip * dpi).ceil() as i32;
            let h_px = (h_dip * dpi).ceil() as i32;
            let x = (bar_edge_px + gap_px)
                .min((screen.right - w_px - margin_px).max(screen.left + margin_px));
            let y = (anchor_px.1 - h_px / 2).clamp(
                screen.top + margin_px,
                (screen.bottom - h_px - margin_px).max(screen.top + margin_px),
            );
            (x, y, w_dip, h_dip)
        }
        BarPosition::Right => {
            let avail_w_dip =
                ((bar_edge_px - screen.left) as f32 / dpi - START_GAP_ABOVE_BAR - margin_dip)
                    .max(360.0);
            let w_dip = START_W.min(avail_w_dip);
            let h_dip = START_H.min((screen_h_dip - margin_dip * 2.0).max(280.0));
            let w_px = (w_dip * dpi).ceil() as i32;
            let h_px = (h_dip * dpi).ceil() as i32;
            let x = (bar_edge_px - w_px - gap_px).max(screen.left + margin_px);
            let y = (anchor_px.1 - h_px / 2).clamp(
                screen.top + margin_px,
                (screen.bottom - h_px - margin_px).max(screen.top + margin_px),
            );
            (x, y, w_dip, h_dip)
        }
    }
}

/// Percent-encodes a Google search query so `&`, `#`, `%`, `+`, and Unicode
/// characters are never truncated or misinterpreted.
#[must_use]
pub fn encode_search_query(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for byte in q.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

/// Accent-insensitive, case-insensitive fold for Spanish/English search.
#[must_use]
pub fn fold_search(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => ['a', '\0'],
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => ['e', '\0'],
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => ['i', '\0'],
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => ['o', '\0'],
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => ['u', '\0'],
            'ñ' | 'Ñ' => ['n', '\0'],
            other => [other.to_ascii_lowercase(), '\0'],
        })
        .filter(|&c| c != '\0')
        .collect()
}

fn match_score(name: &str, query_folded: &str) -> Option<u32> {
    if query_folded.is_empty() {
        return None;
    }
    let folded = fold_search(name);
    if folded == query_folded {
        Some(1000)
    } else if folded.starts_with(query_folded) {
        Some(800 - folded.len().min(300) as u32)
    } else if folded
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query_folded))
    {
        Some(600 - folded.len().min(300) as u32)
    } else if folded.contains(query_folded) {
        Some(400 - folded.len().min(300) as u32)
    } else {
        None
    }
}

/// Ranks apps, settings, and files for `query` into the search layout:
/// `Mejor coincidencia` + up to 3 apps + up to 3 settings + up to 4 files.
#[must_use]
pub fn search_entries(
    query: &str,
    apps: &[StartEntry],
    settings: &[StartEntry],
    files: &[StartEntry],
) -> SearchResults {
    let q = fold_search(query.trim());
    if q.is_empty() {
        return SearchResults {
            best: None,
            apps: Vec::new(),
            settings: Vec::new(),
            files: Vec::new(),
        };
    }

    let mut scored_apps: Vec<(u32, &StartEntry)> = apps
        .iter()
        .filter_map(|e| match_score(&e.name, &q).map(|s| (s + 40, e)))
        .collect();
    scored_apps.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));

    let mut scored_settings: Vec<(u32, &StartEntry)> = settings
        .iter()
        .filter_map(|e| match_score(&e.name, &q).map(|s| (s + 20, e)))
        .collect();
    scored_settings.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));

    let mut scored_files: Vec<(u32, &StartEntry)> = files
        .iter()
        .filter_map(|e| match_score(&e.name, &q).map(|s| (s, e)))
        .collect();
    scored_files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));

    // Pick overall best match.
    let best_candidate = [
        scored_apps.first().map(|(s, e)| (*s, *e, EntryKind::App)),
        scored_settings
            .first()
            .map(|(s, e)| (*s, *e, EntryKind::Setting)),
        scored_files.first().map(|(s, e)| (*s, *e, EntryKind::File)),
    ]
    .into_iter()
    .flatten()
    .max_by_key(|(s, _, _)| *s);

    let (best, skip_kind) = match best_candidate {
        Some((_, entry, kind)) => (Some(entry.clone()), Some(kind)),
        None => (None, None),
    };

    let skip_first = |kind: EntryKind| usize::from(skip_kind == Some(kind));
    SearchResults {
        best,
        apps: scored_apps
            .into_iter()
            .skip(skip_first(EntryKind::App))
            .take(3)
            .map(|(_, e)| e.clone())
            .collect(),
        settings: scored_settings
            .into_iter()
            .skip(skip_first(EntryKind::Setting))
            .take(3)
            .map(|(_, e)| e.clone())
            .collect(),
        files: scored_files
            .into_iter()
            .skip(skip_first(EntryKind::File))
            .take(4)
            .map(|(_, e)| e.clone())
            .collect(),
    }
}

const BUILTIN_SETTINGS_URIS: [&str; 24] = [
    "ms-settings:display",
    "ms-settings:sound",
    "ms-settings:notifications",
    "ms-settings:powersleep",
    "ms-settings:storagesense",
    "ms-settings:bluetooth",
    "ms-settings:network",
    "ms-settings:network-wifi",
    "ms-settings:personalization",
    "ms-settings:personalization-background",
    "ms-settings:colors",
    "ms-settings:taskbar",
    "ms-settings:appsfeatures",
    "ms-settings:defaultapps",
    "ms-settings:startupapps",
    "ms-settings:yourinfo",
    "ms-settings:dateandtime",
    "ms-settings:regionlanguage",
    "ms-settings:gaming-gamemode",
    "ms-settings:easeofaccess",
    "ms-settings:privacy",
    "ms-settings:windowsupdate",
    "ms-settings:about",
    "ms-settings:",
];

const BUILTIN_APP_EXES: [&str; 7] = [
    "notepad.exe",
    "calc.exe",
    "explorer.exe",
    "taskmgr.exe",
    "cmd.exe",
    "powershell.exe",
    "mspaint.exe",
];

/// Built-in Windows Settings catalog (`ms-settings:*`) in the active UI language.
#[must_use]
pub fn builtin_settings_catalog() -> Vec<StartEntry> {
    let names = crate::strings::text().start_menu.settings_names;
    names
        .into_iter()
        .zip(BUILTIN_SETTINGS_URIS)
        .map(|(name, uri)| StartEntry::new(name.to_owned(), uri.to_owned(), EntryKind::Setting))
        .collect()
}

/// Deduplication key based on executable identity + command-line arguments.
/// Apps that share an executable with different arguments (e.g. Chrome/Edge PWAs)
/// get distinct keys so they are never collapsed together, while the same bare
/// executable under two localized names (e.g. «Bloc de notas» and «Notepad»)
/// shares one key and is not duplicated.
fn exe_dedup_key(target: &str, resolved_link: Option<(Option<String>, String)>) -> Option<String> {
    let lower = target.to_ascii_lowercase();
    if lower.ends_with(".lnk") {
        let (exe, args) = resolved_link?;
        let exe = exe?;
        let file = Path::new(&exe).file_name()?.to_str()?.to_ascii_lowercase();
        if !file.ends_with(".exe") {
            return None;
        }
        // Only built-in tools are matched by file name: unrelated programs often share
        // one («launcher.exe»), so everything else is told apart by its full path.
        let file = if BUILTIN_APP_EXES.contains(&file.as_str()) {
            file
        } else {
            exe.to_ascii_lowercase()
        };
        let args = args.trim().to_ascii_lowercase();
        if args.is_empty() {
            Some(format!("exe:{file}"))
        } else {
            Some(format!("exe:{file}\0{args}"))
        }
    } else if lower.ends_with(".exe") {
        let file = Path::new(target)
            .file_name()?
            .to_str()?
            .to_ascii_lowercase();
        Some(format!("exe:{file}"))
    } else if let Some(rest) = lower.strip_prefix("shell:appsfolder\\") {
        // Known Store replacements for built-in tools so they don't duplicate
        // the fallback built-in entry when Windows and Pixel Isla use different languages.
        if rest.starts_with("microsoft.windowsnotepad_") {
            Some("exe:notepad.exe".to_owned())
        } else if rest.starts_with("microsoft.windowscalculator_") {
            Some("exe:calc.exe".to_owned())
        } else if rest.starts_with("microsoft.paint_") {
            Some("exe:mspaint.exe".to_owned())
        } else {
            None
        }
    } else {
        None
    }
}

/// Inserts an app entry if neither its folded name nor its executable+arguments key
/// has been seen yet.
fn push_unique_app(
    apps: &mut Vec<StartEntry>,
    seen_names: &mut HashSet<String>,
    seen_exes: &mut HashSet<String>,
    name: String,
    target: String,
    resolved_link: Option<(Option<String>, String)>,
) -> bool {
    let name_key = fold_search(&name);
    if name_key.is_empty() || seen_names.contains(&name_key) {
        return false;
    }
    let exe_key = exe_dedup_key(&target, resolved_link);
    if let Some(ref ek) = exe_key
        && seen_exes.contains(ek)
    {
        return false;
    }
    seen_names.insert(name_key);
    if let Some(ek) = exe_key {
        seen_exes.insert(ek);
    }
    apps.push(StartEntry::new(name, target, EntryKind::App));
    true
}

/// Whether a shortcut with these arguments opens the same as its program alone:
/// browsers and some Windows tools only say in them where they were opened from.
fn add_nothing(arguments: &str) -> bool {
    arguments.split_whitespace().all(|argument| {
        argument == "/7"
            || argument.starts_with("/prefetch:")
            || argument.starts_with("--source-shortcut-location=")
    })
}

/// How Start and the bar remember the app a shortcut opens (see [`StartEntry`]).
/// Requires COM to be initialized on the calling thread.
fn shortcut_ids(link: &Path, arguments: &str) -> (String, String) {
    let own = normalize_id(&link.to_string_lossy());
    let bar_id = pixel_shell::pins::shortcut_id(link).unwrap_or_else(|| own.clone());
    let same = add_nothing(arguments) || bar_id.starts_with("shell:");
    (if same { bar_id.clone() } else { own }, bar_id)
}

/// What the background thread finds for the Start.
struct StartIndex {
    apps: Vec<StartEntry>,
    files: Vec<StartEntry>,
    names: HashMap<String, String>,
}

/// Scans Start Menu shortcuts (`.lnk`), Microsoft Store / UWP apps
/// (`shell:AppsFolder`), and user folders on a background thread. Also finds a name
/// for the `pinned` apps that are not among them.
fn scan_start_index(pinned: &[String]) -> StartIndex {
    // Initialize COM on this background thread so `pins::read_link` can resolve `.lnk` targets.
    let com_ok = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
        .is_ok()
    };
    let mut apps = Vec::new();
    let mut seen_apps = HashSet::new();
    let mut seen_exes = HashSet::new();

    for root in start_menu_program_roots() {
        collect_shortcuts(&root, 0, &mut apps, &mut seen_apps, &mut seen_exes);
    }
    // Include Microsoft Store / UWP / MSIX apps from shell:AppsFolder.
    for (name, target) in launcher::enumerate_apps_folder() {
        push_unique_app(
            &mut apps,
            &mut seen_apps,
            &mut seen_exes,
            name,
            target,
            None,
        );
    }
    let mut names = HashMap::new();
    // Always include common built-in tools if not found as shortcuts or Store apps.
    for (name, exe) in crate::strings::text()
        .start_menu
        .builtin_apps
        .into_iter()
        .zip(BUILTIN_APP_EXES)
    {
        if let Some(path) = resolve_bare_executable(exe) {
            names.insert(normalize_id(&path), name.to_owned());
        }
        push_unique_app(
            &mut apps,
            &mut seen_apps,
            &mut seen_exes,
            name.to_owned(),
            exe.to_owned(),
            None,
        );
    }
    for id in pinned {
        if !names.contains_key(id) && !apps.iter().any(|app| app.pin_id == *id) {
            names.insert(id.clone(), pixel_shell::names::display_name(id));
        }
    }
    if com_ok {
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
    apps.sort_by_key(|a| fold_search(&a.name));

    let mut files = Vec::new();
    let mut seen_files = HashSet::new();
    if let Some(home) = env::var_os("USERPROFILE") {
        let home = PathBuf::from(home);
        for sub in ["Desktop", "Documents", "Downloads"] {
            collect_user_files(&home.join(sub), 0, &mut files, &mut seen_files, 160);
        }
    }
    StartIndex { apps, files, names }
}

fn start_menu_program_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(pd) = env::var_os("ProgramData") {
        roots.push(
            PathBuf::from(pd)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(ad) = env::var_os("APPDATA") {
        roots.push(
            PathBuf::from(ad)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    roots
}

fn collect_shortcuts(
    dir: &Path,
    depth: usize,
    out: &mut Vec<StartEntry>,
    seen_names: &mut HashSet<String>,
    seen_exes: &mut HashSet<String>,
) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_shortcuts(&path, depth + 1, out, seen_names, seen_exes);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            let lower = stem.to_ascii_lowercase();
            if lower.contains("uninstall") || lower.contains("desinstalar") {
                continue;
            }
            let resolved = pixel_shell::pins::read_link(&path);
            let arguments = resolved
                .as_ref()
                .map(|(_, arguments)| arguments.clone())
                .unwrap_or_default();
            let added = push_unique_app(
                out,
                seen_names,
                seen_exes,
                pixel_shell::names::shell_name(&path.to_string_lossy())
                    .unwrap_or_else(|| stem.to_owned()),
                path.to_string_lossy().into_owned(),
                resolved,
            );
            if added && let Some(app) = out.last_mut() {
                (app.pin_id, app.bar_id) = shortcut_ids(&path, &arguments);
            }
        }
    }
}

fn collect_user_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<StartEntry>,
    seen: &mut HashSet<String>,
    limit: usize,
) {
    if depth > 1 || out.len() >= limit {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= limit {
            break;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        if path.is_dir() {
            collect_user_files(&path, depth + 1, out, seen, limit);
        } else {
            let key = path.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                out.push(StartEntry::new(
                    name.to_owned(),
                    path.to_string_lossy().into_owned(),
                    EntryKind::File,
                ));
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClickZone {
    rect: [f32; 4],
    action: StartClick,
}

impl ClickZone {
    fn contains(&self, x: f32, y: f32) -> bool {
        let [left, top, right, bottom] = self.rect;
        x >= left && x < right && y >= top && y < bottom
    }
}

#[derive(Clone, Debug)]
enum StartClick {
    /// Between the pinned tiles and every app; from a folder, back.
    ToggleAllApps,
    /// A pinned tile: opens its app or its folder.
    Tile(usize),
    LaunchEntry(StartEntry),
    SelectSearchIndex(usize),
    RunAsAdmin(String),
    PinStart(String),
    UnpinStart(String),
    NewFolder(String),
    RemoveFromFolder(String),
    OpenFolder(usize),
    RenameFolder(usize),
    /// The name at the top of an open folder.
    EditName(usize),
    Ungroup(usize),
    PinBar(String),
    OpenLocation(String),
    Uninstall,
    SearchWeb(String),
    SearchFiles,
    OpenUserFolder,
    OpenWinSettings,
    TogglePowerMenu,
    Power(PowerAction),
    CloseMenu,
    Nothing,
}

/// Arguments passed to `shutdown.exe` for Windows Fast Startup (hybrid shutdown).
#[must_use]
pub const fn shutdown_args() -> &'static [&'static str] {
    &["/s", "/hybrid", "/t", "0"]
}

fn execute_power_action(action: PowerAction) {
    match action {
        PowerAction::Sleep => {
            // Direct Win32 SetSuspendState(false, false, false): suspends without hibernating.
            let _ = thread::spawn(|| {
                let _ = launcher::suspend_pc();
            });
        }
        PowerAction::Lock => {
            let _ = Command::new("rundll32.exe")
                .args(["user32.dll,LockWorkStation"])
                .spawn();
        }
        PowerAction::SignOut => {
            let _ = Command::new("shutdown.exe").arg("/l").spawn();
        }
        PowerAction::Restart => {
            let _ = Command::new("shutdown.exe").args(["/r", "/t", "0"]).spawn();
        }
        PowerAction::Shutdown => {
            let _ = Command::new("shutdown.exe").args(shutdown_args()).spawn();
        }
    }
}

/// Watches the Start Menu `Programs` directories via `FindFirstChangeNotificationW`
/// (0 ms idle CPU) and marks the index dirty when apps are installed or uninstalled.
struct StartIndexWatch {
    stop_event: isize,
    handle: Option<JoinHandle<()>>,
}

impl StartIndexWatch {
    fn start(dirty: Arc<AtomicBool>) -> Option<Self> {
        let roots: Vec<PathBuf> = start_menu_program_roots()
            .into_iter()
            .filter(|p| p.exists())
            .collect();
        if roots.is_empty() {
            return None;
        }
        // SAFETY: Manual-reset stop event closed in Drop after joining worker.
        let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok()? };
        let stop_raw = stop_event.0 as isize;
        let handle = thread::Builder::new()
            .name("pixel-isla-start-watch".into())
            .spawn(move || {
                let mut watch_handles: Vec<HANDLE> = Vec::new();
                for root in &roots {
                    let hpath = HSTRING::from(root.as_os_str());
                    // SAFETY: Read-only directory change notification handle.
                    if let Ok(h) = unsafe {
                        FindFirstChangeNotificationW(
                            &hpath,
                            true,
                            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                        )
                    } {
                        watch_handles.push(h);
                    }
                }
                if watch_handles.is_empty() {
                    return;
                }
                let stop_h = HANDLE(stop_raw as *mut _);
                let mut all = Vec::with_capacity(1 + watch_handles.len());
                all.push(stop_h);
                all.extend(watch_handles.iter().copied());
                loop {
                    let wait = unsafe { WaitForMultipleObjects(&all, false, INFINITE) };
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    let idx = wait.0.saturating_sub(WAIT_OBJECT_0.0) as usize;
                    if idx >= 1 && idx < all.len() {
                        dirty.store(true, Ordering::Release);
                        if unsafe { FindNextChangeNotification(all[idx]) }.is_err() {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                for h in watch_handles {
                    unsafe {
                        let _ = FindCloseChangeNotification(h);
                    }
                }
            })
            .ok()?;
        Some(Self {
            stop_event: stop_raw,
            handle: Some(handle),
        })
    }
}

impl Drop for StartIndexWatch {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.stop_event as *mut _));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        unsafe {
            let _ = CloseHandle(HANDLE(self.stop_event as *mut _));
        }
    }
}

const INDEX_MAX_AGE: Duration = Duration::from_secs(300);

struct CachedSurface {
    width: u32,
    height: u32,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
}

const START_ICON_CACHE_CAP: usize = 256;
const START_ICON_SIZE_PX: u32 = 64;
const START_ICON_BATCH_NOTIFY: usize = 6;

/// Bounded LRU cache of Start menu entry icons keyed by `target` string
/// (`.lnk` path, `shell:AppsFolder\...` AUMID, or system `.exe`).
struct StartIconCache {
    capacity: usize,
    map: std::collections::HashMap<String, Option<Arc<IconImage>>>,
    order: std::collections::VecDeque<String>,
    pending: HashSet<String>,
}

impl StartIconCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            map: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
            pending: HashSet::new(),
        }
    }

    fn get(&mut self, target: &str) -> Option<Option<Arc<IconImage>>> {
        let val = self.map.get(target)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == target)
            && let Some(key) = self.order.remove(pos)
        {
            self.order.push_back(key);
        }
        Some(val)
    }

    fn insert(&mut self, target: String, icon: Option<Arc<IconImage>>) {
        self.pending.remove(&target);
        if self.map.contains_key(&target) {
            if let Some(pos) = self.order.iter().position(|k| k == &target) {
                self.order.remove(pos);
            }
        } else {
            while self.map.len() >= self.capacity {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.order.push_back(target.clone());
        self.map.insert(target, icon);
    }

    fn needs_fetch(&self, target: &str) -> bool {
        !target.is_empty()
            && !target.starts_with("ms-settings:")
            && !self.map.contains_key(target)
            && !self.pending.contains(target)
    }

    fn mark_pending(&mut self, target: String) {
        self.pending.insert(target);
    }
}

/// Single lazy background worker that extracts icons via
/// `pixel_shell::icons::load_icon` (with COM STA initialized) and sleeps on
/// `recv()` when idle (0% idle CPU, no polling).
struct StartIconWorker {
    requests: mpsc::Sender<Vec<String>>,
    arrivals: mpsc::Receiver<(String, Option<Arc<IconImage>>)>,
}

impl StartIconWorker {
    fn new(host_hwnd: HWND) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<Vec<String>>();
        let (res_tx, res_rx) = mpsc::channel::<(String, Option<Arc<IconImage>>)>();
        let host_raw = host_hwnd.0 as isize;
        let _ = thread::Builder::new()
            .name("pixel-isla-start-icons".into())
            .spawn(move || {
                use windows::Win32::System::Com::{
                    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
                };
                // SAFETY: Initializes COM STA for `SHCreateItemFromParsingName` /
                // `IShellItemImageFactory` on this worker thread, balanced below.
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                while let Ok(batch) = req_rx.recv() {
                    let mut since_notify = 0usize;
                    for target in batch {
                        let icon = pixel_shell::icons::load_icon(&target, START_ICON_SIZE_PX)
                            .ok()
                            .map(Arc::new);
                        if res_tx.send((target, icon)).is_err() {
                            if com.is_ok() {
                                // SAFETY: Balances `CoInitializeEx` above.
                                unsafe { CoUninitialize() };
                            }
                            return;
                        }
                        since_notify += 1;
                        if since_notify >= START_ICON_BATCH_NOTIFY {
                            since_notify = 0;
                            post_host(HWND(host_raw as *mut _), MSG_START_INDEX_READY);
                        }
                    }
                    if since_notify > 0 {
                        post_host(HWND(host_raw as *mut _), MSG_START_INDEX_READY);
                    }
                }
                if com.is_ok() {
                    // SAFETY: Balances `CoInitializeEx` above.
                    unsafe { CoUninitialize() };
                }
            });
        Self {
            requests: req_tx,
            arrivals: res_rx,
        }
    }

    fn submit(&self, targets: Vec<String>) {
        if !targets.is_empty() {
            let _ = self.requests.send(targets);
        }
    }
}

/// Own Start Menu popup window with liquid birth/shrink animation and instant search.
pub struct OwnStartPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    cached: Option<CachedSurface>,
    state: Box<RefCell<StartCallback>>,
    mouse_hook: Option<MouseHook>,
    phase: StartPhase,
    /// The window that had the focus before the Start took it, to give it back.
    prev_foreground: Option<isize>,
    anim_progress: f32,
    liquid: bool,
    anchor_x_dip: f32,
    position: BarPosition,
    panel_w_dip: f32,
    panel_h_dip: f32,
    index_rx: Option<mpsc::Receiver<StartIndex>>,
    index_dirty: Arc<AtomicBool>,
    last_indexed: Option<Instant>,
    indexed_language: Option<pixel_config::Language>,
    index_watch: Option<StartIndexWatch>,
    icon_cache: StartIconCache,
    icon_worker: Option<StartIconWorker>,
}

impl OwnStartPopup {
    pub fn new(gfx: &Gfx, host_hwnd: HWND) -> Result<Self> {
        register_class();
        // SAFETY: Lightweight popup window owned by this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                START_CLASS,
                w!("Pixel Isla Inicio"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )?
        };
        // SAFETY: `hwnd` lives on this compositor thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;

        let username = env::var("USERNAME")
            .unwrap_or_else(|_| crate::strings::text().start_menu.default_user.to_owned());
        let state = Box::new(RefCell::new(StartCallback::new(
            host_hwnd,
            username,
            builtin_settings_catalog(),
        )));
        // SAFETY: Pointer cleared in Drop before DestroyWindow.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *state) as isize);
        }

        // Do NOT scan disk at startup (own_start may be disabled); scanning starts
        // lazily when OwnStart is opened and refreshes via directory notifications.
        Ok(Self {
            hwnd,
            _target: target,
            root,
            cached: None,
            state,
            mouse_hook: None,
            phase: StartPhase::Closed,
            prev_foreground: None,
            anim_progress: 0.0,
            liquid: true,
            anchor_x_dip: START_W * 0.25,
            position: BarPosition::Bottom,
            panel_w_dip: START_W,
            panel_h_dip: START_H,
            index_rx: None,
            index_dirty: Arc::new(AtomicBool::new(true)),
            last_indexed: None,
            indexed_language: None,
            index_watch: None,
            icon_cache: StartIconCache::new(START_ICON_CACHE_CAP),
            icon_worker: None,
        })
    }

    /// Marks the Start index stale so built-in app names and settings are rebuilt
    /// (for example after the UI language changes in Settings).
    pub fn invalidate_index(&mut self) {
        self.index_dirty.store(true, Ordering::Release);
        self.last_indexed = None;
        self.indexed_language = None;
    }

    /// Looks for the apps before the first opening, so it shows their names at once.
    pub fn warm_up(&mut self, start_pins: Vec<StartPin>) {
        if self.last_indexed.is_none() && !self.phase.is_visible() {
            self.state.borrow_mut().start_pins = start_pins;
            self.ensure_index_fresh();
        }
    }

    fn ensure_index_fresh(&mut self) {
        if self.index_watch.is_none() {
            self.index_watch = StartIndexWatch::start(Arc::clone(&self.index_dirty));
        }
        if self.index_rx.is_some() {
            return;
        }
        let current_lang = crate::strings::language();
        let lang_changed = self.indexed_language != Some(current_lang);
        let stale = self
            .last_indexed
            .is_none_or(|t| t.elapsed() >= INDEX_MAX_AGE);
        let unnamed = self.state.borrow().unnamed_pins();
        if !stale
            && !lang_changed
            && unnamed.is_empty()
            && !self.index_dirty.load(Ordering::Acquire)
        {
            return;
        }
        self.index_dirty.store(false, Ordering::Release);
        self.indexed_language = Some(current_lang);
        let (tx, rx) = mpsc::channel();
        let host_raw = self.state.borrow().host_hwnd.0 as isize;
        let _ = thread::Builder::new()
            .name("pixel-isla-start-index".into())
            .spawn(move || {
                let indexed = scan_start_index(&unnamed);
                if tx.send(indexed).is_ok() {
                    // SAFETY: Lightweight notification to coordinator window.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(host_raw as *mut _)),
                            MSG_START_INDEX_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
        self.index_rx = Some(rx);
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.phase.is_open()
    }

    /// What the user changed since the last time, to save it.
    pub fn take_changes(&self) -> StartChanges {
        std::mem::take(&mut self.state.borrow_mut().changes)
    }

    /// Shows what is pinned now, after the bar saved a change.
    pub fn set_pins(&mut self, gfx: &Gfx, start_pins: Vec<StartPin>, bar_pins: Vec<String>) {
        {
            let mut st = self.state.borrow_mut();
            st.start_pins = start_pins;
            st.bar_pins = bar_pins;
            st.rebuild_tiles();
        }
        let _ = self.repaint(gfx);
    }

    pub fn poll_index(&mut self, gfx: &Gfx) {
        let mut changed = false;
        if let Some(rx) = &self.index_rx
            && let Ok(index) = rx.try_recv()
        {
            {
                let mut st = self.state.borrow_mut();
                st.all_apps = index.apps;
                st.files = index.files;
                // Only the names that were missing were looked up.
                st.names.extend(index.names);
                st.rebuild_tiles();
                if !st.query.trim().is_empty() {
                    let selected = st.selected_search;
                    st.update_search();
                    st.selected_search = selected;
                }
            }
            self.index_rx = None;
            self.last_indexed = Some(Instant::now());
            changed = true;
        }
        if let Some(worker) = &self.icon_worker {
            while let Ok((target, icon)) = worker.arrivals.try_recv() {
                self.icon_cache.insert(target, icon);
                changed = true;
            }
        }
        if changed && self.phase.is_visible() {
            let _ = self.repaint(gfx);
        }
    }

    /// Hydrates visible Start menu entries from the LRU icon cache and queues
    /// background extraction for any visible entries not yet cached.
    fn hydrate_and_request_icons(&mut self) {
        let mut to_fetch = Vec::new();
        let host_hwnd = {
            let mut st = self.state.borrow_mut();
            let mut apply_entry = |entry: &mut StartEntry, request: bool| {
                if entry.icon.is_some() || entry.kind == EntryKind::Setting {
                    return;
                }
                if let Some(cached) = self.icon_cache.get(&entry.target) {
                    entry.icon = cached;
                } else if request && self.icon_cache.needs_fetch(&entry.target) {
                    self.icon_cache.mark_pending(entry.target.clone());
                    to_fetch.push(entry.target.clone());
                }
            };

            if !st.query.trim().is_empty() {
                if let Some(best) = &mut st.search.best {
                    apply_entry(best, true);
                }
                for app in &mut st.search.apps {
                    apply_entry(app, true);
                }
                for file in &mut st.search.files {
                    apply_entry(file, true);
                }
            } else if st.view == StartView::AllApps {
                let first = ((st.scroll / paint::LIST_ROW_H).floor() as isize - 8).max(0) as usize;
                // The headings only move the rows down, so this always covers them.
                let first = first.saturating_sub(HEADINGS_MAX);
                let last = (first + HEADINGS_MAX + 34).min(st.all_apps.len());
                for (i, app) in st.all_apps.iter_mut().enumerate() {
                    let visible = i >= first && i < last;
                    apply_entry(app, visible);
                }
            } else {
                for tile in &mut st.tiles {
                    match tile {
                        StartTile::App(app) => apply_entry(app, true),
                        StartTile::Folder { apps, .. } => {
                            for app in apps {
                                apply_entry(app, true);
                            }
                        }
                    }
                }
            }
            st.host_hwnd
        };
        if !to_fetch.is_empty() {
            self.icon_worker
                .get_or_insert_with(|| StartIconWorker::new(host_hwnd))
                .submit(to_fetch);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        gfx: &Gfx,
        start_pins: Vec<StartPin>,
        bar_pins: Vec<String>,
        icons: Vec<(String, Arc<IconImage>)>,
        bar_pos: BarPosition,
        anchor_px: (i32, i32),
        bar_edge_px: i32,
        screen: RECT,
        dpi: f32,
        liquid: bool,
    ) -> Result<()> {
        // Those the bar already has: they show at once.
        for (id, icon) in icons {
            self.icon_cache.insert(id, Some(icon));
        }
        {
            let mut st = self.state.borrow_mut();
            st.reset();
            st.start_pins = start_pins;
            st.bar_pins = bar_pins;
            st.rebuild_tiles();
        }
        self.ensure_index_fresh();
        let (x, y, w_dip, h_dip) =
            compute_start_panel_rect(bar_pos, anchor_px, bar_edge_px, screen, dpi);
        let w_px = (w_dip * dpi).ceil() as i32;
        let h_px = (h_dip * dpi).ceil() as i32;
        self.panel_w_dip = w_dip;
        self.panel_h_dip = h_dip;
        // The Start button's centre along the bar, from the panel's left (bottom bar)
        // or top (column) edge.
        let along_px = match bar_pos {
            BarPosition::Bottom => anchor_px.0 - x,
            BarPosition::Left | BarPosition::Right => anchor_px.1 - y,
        };
        let along_len = match bar_pos {
            BarPosition::Bottom => w_dip,
            BarPosition::Left | BarPosition::Right => h_dip,
        };
        self.anchor_x_dip = (along_px as f32 / dpi).clamp(40.0, (along_len - 40.0).max(40.0));
        self.position = bar_pos;
        self.liquid = liquid;

        // Remember who had the focus, unless it is this window (a reopen). With
        // the Windows key that is the window in front when the key went down:
        // by now Windows' search host has taken the foreground.
        let at_win_down = super::key_hook::take_front_before_win();
        let before = if at_win_down != 0 {
            at_win_down
        } else {
            pixel_shell::tracker::foreground_window()
        };
        if before != 0 && before != self.hwnd.0 as isize {
            self.prev_foreground = Some(before);
        }
        {
            let mut st = self.state.borrow_mut();
            st.closing_window = false;
            st.launched = false;
            st.shown_at = Some(Instant::now());
            st.dpi = dpi;
            st.panel = (w_dip, h_dip);
            st.settings = builtin_settings_catalog();
        }
        // Pressed again while it was shrinking: it grows back from where it is.
        let step = self.phase.open(liquid);
        super::key_hook::note_start_open(true);
        self.anim_progress = start_open_progress(step, self.anim_progress, liquid);

        if let Err(error) = self.repaint(gfx) {
            // Nothing was shown: it must not count as open for the next press.
            self.phase = StartPhase::Closed;
            self.anim_progress = 0.0;
            super::key_hook::note_start_open(false);
            pixel_shell::log::line(&format!("Inicio propio: no se pudo dibujar: {error:#}"));
            return Err(error);
        }

        // SAFETY: Positions and activates our own popup window, using AttachThreadInput
        // fallback so typing immediately goes into the search box even when opened via Win.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w_px,
                h_px,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            SetTimer(Some(self.hwnd), TIMER_CARET, CARET_MS, None);
            let how = self.take_focus();
            if super::diag::enabled() {
                pixel_shell::log::line(&format!(
                    "Inicio propio: ventana en ({x}, {y}) de {w_px}×{h_px} px, pantalla ({}, {})-({}, {}), escala {dpi}",
                    screen.left, screen.top, screen.right, screen.bottom
                ));
                pixel_shell::log::line(&format!(
                    "Inicio propio: mostrado ({step:?}, fase {:?}); delante al bajar Win {at_win_down:#x}, se devolverá el foco a {before:#x}; foco: {how}; delante ahora {:#x} (la nuestra es {:#x})",
                    self.phase,
                    pixel_shell::tracker::foreground_window(),
                    self.hwnd.0 as isize,
                ));
            }
        }
        let host = self.state.borrow().host_hwnd;
        self.mouse_hook = None;
        self.mouse_hook = MouseHook::install(host, [x, y, x + w_px, y + h_px], MSG_START_CLOSE);
        Ok(())
    }

    /// Where it is between closed and open (for the diagnostic lines).
    #[must_use]
    pub const fn phase(&self) -> StartPhase {
        self.phase
    }

    pub fn begin_close(&mut self) {
        self.mouse_hook = None;
        self.keep_unfinished();
        let before = self.phase;
        let step = self.phase.close(self.liquid);
        super::key_hook::note_start_open(self.phase.is_open());
        if super::diag::enabled() {
            pixel_shell::log::line(&format!(
                "Inicio propio: cierre pedido en fase {before:?} -> {step:?}, fase {:?}",
                self.phase
            ));
        }
        match step {
            StartStep::Hide => self.hide_window(),
            // The keyboard goes back to the previous window at once, as with
            // Windows' own Start, not when the shrinking ends.
            StartStep::Shrink => self.give_focus_back(),
            StartStep::Show | StartStep::Reopen | StartStep::Nothing => {}
        }
    }

    /// It closes with a name half written or a tile being dragged: what there is stays.
    fn keep_unfinished(&self) {
        let mut st = self.state.borrow_mut();
        st.end_drag(false);
        st.commit_name();
        notify_changes(&st);
    }

    /// Hands the focus back to the window that had it, when the Start still has
    /// it and nothing was launched. Without this, hiding the focused Start lets
    /// Windows pick any window, and the keyboard is left in the wrong place.
    fn give_focus_back(&mut self) {
        let Some(previous) = self.prev_foreground.take() else {
            return;
        };
        let ours = self.hwnd.0 as isize;
        if self.state.borrow().launched || pixel_shell::tracker::foreground_window() != ours {
            return;
        }
        let previous = HWND(previous as *mut _);
        self.state.borrow_mut().closing_window = true;
        // SAFETY: Activates another top-level window while ours has the focus;
        // a window closed meanwhile is rejected by the checks or by the call.
        unsafe {
            if IsWindow(Some(previous)).as_bool() && IsWindowVisible(previous).as_bool() {
                let _ = SetForegroundWindow(previous);
            }
        }
        self.state.borrow_mut().closing_window = false;
    }

    pub fn hide_now(&mut self) {
        self.mouse_hook = None;
        if !self.phase.is_visible() {
            return;
        }
        if super::diag::enabled() {
            pixel_shell::log::line(&format!(
                "Inicio propio: oculto (estaba en fase {:?})",
                self.phase
            ));
        }
        self.keep_unfinished();
        self.phase = StartPhase::Closed;
        super::key_hook::note_start_open(false);
        self.hide_window();
    }

    /// Brings the Start to the front with the keyboard on it, so typing
    /// searches. Says how it went, for the diagnostic line.
    ///
    /// After the Windows key, Windows' own search host is in front and refuses
    /// to let go, and it cannot be joined either (it runs in a sandbox). Windows
    /// does allow any program to come forward once Alt is pressed, so when the
    /// plain request fails a masked Alt of ours is sent and it is asked again.
    fn take_focus(&self) -> &'static str {
        let ours = self.hwnd.0 as isize;
        let in_front = || pixel_shell::tracker::foreground_window() == ours;
        let mut how = "tomado a la primera";
        if !(launcher::force_focus_window(ours) && in_front()) {
            super::key_hook::unlock_foreground_with_alt();
            // SAFETY: Asks to bring our own window to the front.
            let asked = unsafe { SetForegroundWindow(self.hwnd) }.as_bool();
            how = if asked && in_front() {
                "tomado tras la tecla Alt nuestra"
            } else if launcher::force_focus_window(ours) && in_front() {
                "tomado al tercer intento"
            } else {
                "NO tomado (Windows lo niega)"
            };
        }
        // SAFETY: Gives the keyboard focus to our own window.
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
        }
        how
    }

    /// Diagnostic line when the opening ends: where the window really is and
    /// whether Windows shows it.
    fn report_open_end(&self) {
        if !super::diag::enabled() {
            return;
        }
        let mut rect = RECT::default();
        // SAFETY: Read-only queries on our own window.
        let (placed, visible) = unsafe {
            (
                GetWindowRect(self.hwnd, &mut rect).is_ok(),
                IsWindowVisible(self.hwnd).as_bool(),
            )
        };
        let opacity = self.root.Opacity().unwrap_or(-1.0);
        let size = self.root.Size().map(|s| (s.X, s.Y)).unwrap_or((-1.0, -1.0));
        pixel_shell::log::line(&format!(
            "Inicio propio: apertura terminada (fase {:?}, avance {:.2}); ventana visible: {visible}, rectángulo {:?}; visual raíz opacidad {opacity}, tamaño {size:?}, dibujo en caché: {}",
            self.phase,
            self.anim_progress,
            placed.then_some((rect.left, rect.top, rect.right, rect.bottom)),
            self.cached.is_some(),
        ));
    }

    /// Once the opening ends: if the focus is not on the Start (taking it failed
    /// or bounced), asks for it once more so typing searches at once.
    fn settle_focus(&self) {
        let front = pixel_shell::tracker::foreground_window();
        if front == self.hwnd.0 as isize {
            return;
        }
        let how = self.take_focus();
        if super::diag::enabled() {
            pixel_shell::log::line(&format!(
                "Inicio propio: al acabar de abrir delante estaba {front:#x}, no el Inicio; foco pedido otra vez: {how}"
            ));
        }
    }

    fn hide_window(&mut self) {
        self.give_focus_back();
        self.prev_foreground = None;
        self.state.borrow_mut().closing_window = true;
        self.anim_progress = 0.0;
        // SAFETY: Hides our own popup window (kept warm for instant reopen).
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
            let _ = KillTimer(Some(self.hwnd), TIMER_DRAG);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.state.borrow_mut().closing_window = false;
    }

    pub fn step_anim(&mut self, gfx: &Gfx, dt_ms: f32) -> bool {
        if !self.phase.is_visible() {
            return false;
        }
        let step = dt_ms.clamp(0.0, 32.0);
        if self.phase == StartPhase::Closing {
            self.anim_progress = (self.anim_progress - step / START_CLOSE_MS).max(0.0);
            if self.anim_progress <= 0.001 {
                self.hide_now();
                return false;
            }
            let _ = self.repaint(gfx);
            return true;
        }
        if self.anim_progress >= 1.0 {
            self.phase.animation_finished();
            return false;
        }
        self.anim_progress = (self.anim_progress + step / START_OPEN_MS).min(1.0);
        let _ = self.repaint(gfx);
        if self.anim_progress >= 1.0 {
            self.phase.animation_finished();
            self.settle_focus();
            self.report_open_end();
        }
        self.anim_progress < 1.0
    }

    pub fn repaint(&mut self, gfx: &Gfx) -> Result<()> {
        if !self.phase.is_visible() {
            return Ok(());
        }
        self.hydrate_and_request_icons();
        let dpi = self.state.borrow().dpi;
        let panel_w = self.panel_w_dip;
        let panel_h = self.panel_h_dip;
        let w_px = (panel_w * dpi).ceil().max(1.0) as u32;
        let h_px = (panel_h * dpi).ceil().max(1.0) as u32;
        let size = Vector2::new(w_px as f32, h_px as f32);
        self.root.SetSize(size)?;
        let need_new = self
            .cached
            .as_ref()
            .is_none_or(|c| c.width != w_px || c.height != h_px);
        if need_new {
            let (surface, brush) = gfx.create_drawing_surface(w_px, h_px)?;
            let visual = gfx.compositor.CreateSpriteVisual()?;
            visual.SetBrush(&brush)?;
            visual.SetSize(size)?;
            let children = self.root.Children()?;
            children.RemoveAll()?;
            children.InsertAtTop(&visual)?;
            self.cached = Some(CachedSurface {
                width: w_px,
                height: h_px,
                surface,
                visual,
            });
        }
        if let Some(cached) = &self.cached {
            cached.visual.SetSize(size)?;
            let mut st = self.state.borrow_mut();
            let mut zones = std::mem::take(&mut st.zones);
            let scene = StartScene {
                anchor_dip: self.anchor_x_dip,
                position: self.position,
                progress: self.anim_progress,
                ..st.scene()
            };
            let painted = gfx.redraw_canvas(&cached.surface, |canvas| {
                paint_start_menu(canvas, &scene, &mut zones)
            });
            st.zones = zones;
            painted?;
        }
        Ok(())
    }
}

impl Drop for OwnStartPopup {
    fn drop(&mut self) {
        self.mouse_hook = None;
        self.index_watch = None;
        // SAFETY: Clear pointer before destroying our own window.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with valid wndproc.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(start_wndproc),
                hInstance: module.into(),
                lpszClassName: START_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe fn callback<'a>(hwnd: HWND) -> Option<&'a RefCell<StartCallback>> {
    // SAFETY: `GWLP_USERDATA` holds our `RefCell<StartCallback>` while alive.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<StartCallback>;
    // SAFETY: Cleared before drop.
    unsafe { ptr.as_ref() }
}

/// Closes the Start after something was chosen in it (an app, a folder, the
/// power menu): whatever opens takes the focus, so it is not handed back.
fn close_after_action(st: &mut StartCallback, host: HWND) {
    st.launched = true;
    post_host(host, MSG_START_CLOSE);
}

fn post_host(host: HWND, msg: u32) {
    // SAFETY: Lightweight notification to coordinator window.
    unsafe {
        let _ = PostMessageW(Some(host), msg, WPARAM(0), LPARAM(0));
    }
}

/// Tells the bar to save what changed, if anything did.
fn notify_changes(st: &StartCallback) {
    if st.changes.start_pins.is_some() || st.changes.bar_pin.is_some() {
        post_host(st.host_hwnd, MSG_START_PINS);
    }
}

/// The pointer of a mouse message, in DIPs from the window's corner.
fn pointer_dip(lparam: LPARAM, dpi: f32) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16;
    (f32::from(x) / dpi, f32::from(y) / dpi)
}

/// Gives the pointer back after a drag. Windows answers at once with
/// `WM_CAPTURECHANGED`, so the state must not be borrowed here.
fn release_drag(hwnd: HWND) {
    // SAFETY: Our own window and timer, on their thread.
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_DRAG);
        let _ = ReleaseCapture();
    }
}

/// Does what a click asks outside the Start, which closes afterwards.
fn run_outside(action: StartClick) {
    let open = |target: String| launcher::on_own_thread(move || launcher::open(&target));
    match action {
        StartClick::LaunchEntry(entry) => open(entry.target),
        StartClick::RunAsAdmin(target) => {
            launcher::on_own_thread(move || launcher::open_as_admin(&target));
        }
        StartClick::OpenLocation(target) => {
            launcher::on_own_thread(move || launcher::reveal(&target));
        }
        // Windows' own list, where each app has its way to be removed.
        StartClick::Uninstall => open("ms-settings:appsfeatures".into()),
        StartClick::SearchWeb(q) => open(format!(
            "https://www.google.com/search?q={}",
            encode_search_query(&q)
        )),
        StartClick::SearchFiles => launcher::open_search(),
        StartClick::OpenUserFolder => {
            if let Some(home) = env::var_os("USERPROFILE") {
                open(home.to_string_lossy().into_owned());
            }
        }
        StartClick::OpenWinSettings => open("ms-settings:".into()),
        StartClick::Power(action) => execute_power_action(action),
        // The rest never leaves the Start (see `StartCallback::click`).
        _ => {}
    }
}

unsafe extern "system" fn start_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE
                && let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(st) = cell.try_borrow()
                && !st.closing_window
            {
                let since = st.shown_at.map(|at| at.elapsed().as_millis());
                let closes = focus_loss_closes(since);
                if super::diag::enabled() {
                    pixel_shell::log::line(&format!(
                        "Inicio propio: pierde el foco {since:?} ms después de mostrarse (pasa a {:#x}) -> {}",
                        lparam.0,
                        if closes {
                            "se cierra"
                        } else {
                            "se ignora (recién abierto)"
                        }
                    ));
                }
                if closes {
                    post_host(st.host_hwnd, MSG_START_CLOSE);
                }
            }
            LRESULT(0)
        }
        // Alt+F4 hides it like Esc; destroying the window would leave no Start.
        WM_CLOSE => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(st) = cell.try_borrow()
            {
                post_host(st.host_hwnd, MSG_START_CLOSE);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let mut let_go = false;
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                let host = st.host_hwnd;
                if vk == VK_ESCAPE.0 {
                    let_go = st.dragged().is_some();
                    let handled = st.escape();
                    notify_changes(&st);
                    let message = if handled {
                        MSG_START_REPAINT
                    } else {
                        MSG_START_CLOSE
                    };
                    post_host(host, message);
                } else if vk == VK_BACK.0 {
                    st.backspace();
                    post_host(host, MSG_START_REPAINT);
                } else if vk == VK_RETURN.0 && st.name_edit.is_some() {
                    st.commit_name();
                    notify_changes(&st);
                    post_host(host, MSG_START_REPAINT);
                } else if vk == VK_UP.0 {
                    if st.selected_search > 0 {
                        st.selected_search -= 1;
                        post_host(host, MSG_START_REPAINT);
                    }
                } else if vk == VK_DOWN.0 {
                    let count = st.search.flat_items().len();
                    if count > 0 && st.selected_search + 1 < count {
                        st.selected_search += 1;
                        post_host(host, MSG_START_REPAINT);
                    }
                } else if vk == VK_RETURN.0 {
                    let target = st
                        .search
                        .flat_items()
                        .get(st.selected_search)
                        .map(|e| e.target.clone());
                    if let Some(t) = target {
                        launcher::on_own_thread(move || launcher::open(&t));
                        close_after_action(&mut st, host);
                    }
                }
            }
            if let_go {
                release_drag(hwnd);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32)
                && !ch.is_control()
                && let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                st.type_char(ch);
                post_host(st.host_hwnd, MSG_START_REPAINT);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
                && st.query.trim().is_empty()
            {
                let before = st.scroll;
                st.scroll -= (f32::from(delta) / 120.0) * 72.0;
                st.clamp_scroll();
                let had_menu = st.menu.take().is_some();
                if had_menu || (st.scroll - before).abs() > 0.01 {
                    post_host(st.host_hwnd, MSG_START_REPAINT);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                if !st.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    st.tracking_leave = true;
                }
                let (x, y) = pointer_dip(lparam, st.dpi);
                let step = st.drag_to(x, y);
                if step.started {
                    // SAFETY: Our own window, on its thread; it takes the pointer
                    // until the button goes up.
                    unsafe { SetCapture(hwnd) };
                }
                if step.hold {
                    // SAFETY: One-shot wait on our own window, replaced if it runs.
                    unsafe { SetTimer(Some(hwnd), TIMER_DRAG, DRAG_HOLD_MS, None) };
                }
                if step.repaint {
                    post_host(st.host_hwnd, MSG_START_REPAINT);
                }
                let hit = st.zone_at(x, y);
                if hit != st.hovered_zone {
                    st.hovered_zone = hit;
                    post_host(st.host_hwnd, MSG_START_REPAINT);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                st.tracking_leave = false;
                if st.hovered_zone.take().is_some() {
                    post_host(st.host_hwnd, MSG_START_REPAINT);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                let (x, y) = pointer_dip(lparam, st.dpi);
                st.press(x, y);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mut dragged = false;
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                let (x, y) = pointer_dip(lparam, st.dpi);
                let release = st.release();
                dragged = release == Release::Dropped;
                if release == Release::Click
                    && let Some(action) = st.action_at(x, y)
                {
                    let host = st.host_hwnd;
                    if let Some(outside) = st.click(action) {
                        run_outside(outside);
                        close_after_action(&mut st, host);
                    }
                }
                notify_changes(&st);
                post_host(st.host_hwnd, MSG_START_REPAINT);
            }
            if dragged {
                release_drag(hwnd);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
                && st.dragged().is_none()
            {
                let (x, y) = pointer_dip(lparam, st.dpi);
                st.open_menu(x, y);
                notify_changes(&st);
                post_host(st.host_hwnd, MSG_START_REPAINT);
            }
            LRESULT(0)
        }
        // Something took the pointer in the middle of a drag.
        WM_CAPTURECHANGED => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
                && st.lose_pointer()
            {
                notify_changes(&st);
                post_host(st.host_hwnd, MSG_START_REPAINT);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut st) = cell.try_borrow_mut()
            {
                let repaint = if wparam.0 == TIMER_DRAG {
                    // SAFETY: Stops our own one-shot timer.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_DRAG);
                    }
                    st.drag_settle()
                } else {
                    st.caret = !st.caret;
                    true
                };
                if repaint {
                    post_host(st.host_hwnd, MSG_START_REPAINT);
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// The Start of this PC in its main states.
#[cfg(test)]
pub(in crate::bar) fn paint_samples(
    mut paint: impl FnMut(&str, &StartScene<'_>, &mut Vec<ClickZone>) -> Result<()>,
) -> Result<()> {
    let index = scan_start_index(&[]);
    let mut st = StartCallback::new(HWND::default(), "Ana".into(), builtin_settings_catalog());
    st.dpi = 1.25;
    st.all_apps = index.apps;
    st.files = index.files;
    let id = |name: &str| {
        let found = st.all_apps.iter().find(|app| app.name.starts_with(name));
        found.map_or_else(|| name.to_owned(), |app| app.pin_id.clone())
    };
    let pins = [
        "Google Chrome",
        "Notas",
        "Calculadora",
        "Administrador de t",
    ]
    .map(id);
    let bar_pins = pins[..2].to_vec();
    st.start_pins = pins.iter().cloned().map(StartPin::App).collect();
    st.bar_pins = bar_pins;
    let (cell_w, cell_h) = paint::tile_size(START_W);
    let mut show = |st: &mut StartCallback, name: &str| -> Result<()> {
        let mut icons = |app: &mut StartEntry| {
            let icon = || pixel_shell::icons::load_icon(&app.target, START_ICON_SIZE_PX).ok();
            app.icon = icon().map(Arc::new);
        };
        for tile in &mut st.tiles {
            match tile {
                StartTile::App(app) => icons(app),
                StartTile::Folder { apps, .. } => apps.iter_mut().for_each(&mut icons),
            }
        }
        st.all_apps.iter_mut().take(14).for_each(&mut icons);
        st.search.best.iter_mut().for_each(&mut icons);
        st.caret = false;
        let mut zones = Vec::new();
        paint(name, &st.scene(), &mut zones)?;
        st.zones = zones;
        Ok(())
    };
    st.rebuild_tiles();
    show(&mut st, "0_anclados")?;
    st.open_menu(24.0 + cell_w * 0.5, 137.0);
    show(&mut st, "1_menu")?;
    st.click(StartClick::NewFolder(pins[0].clone()));
    show(&mut st, "2_carpeta_nueva")?;
    st.click(StartClick::ToggleAllApps);
    st.press(24.0 + cell_w * 1.5, 130.0);
    st.click(StartClick::Nothing);
    show(&mut st, "3_tesela_carpeta")?;
    st.press(24.0 + cell_w * 3.5, 117.0 + cell_h * 0.5);
    st.drag_to(24.0 + cell_w * 0.5, 117.0 + cell_h * 0.5);
    show(&mut st, "4_arrastre")?;
    st.end_drag(true);
    show(&mut st, "5_dos_en_carpeta")?;
    st.open_menu(24.0 + cell_w * 0.5, 158.0);
    show(&mut st, "6_menu_carpeta")?;
    st.click(StartClick::ToggleAllApps);
    show(&mut st, "7_todas")?;
    st.click(StartClick::ToggleAllApps);
    "bloc".chars().for_each(|ch| st.type_char(ch));
    show(&mut st, "8_busca")
}

#[cfg(test)]
mod tests {
    use super::{paint::clamp_list_row_zone, *};

    #[test]
    fn the_windows_key_opens_then_closes() {
        let mut p = StartPhase::default();
        assert_eq!(p.toggle(true), StartStep::Show);
        assert!(p.is_open() && p == StartPhase::Opening);
        p.animation_finished();
        assert_eq!(p, StartPhase::Open);
        assert_eq!(p.toggle(true), StartStep::Shrink);
        assert!(!p.is_open() && p.is_visible());
        p.animation_finished();
        assert_eq!(p, StartPhase::Closed);
        // Without the liquid animation there is nothing in between.
        assert_eq!(p.toggle(false), StartStep::Show);
        assert_eq!(p, StartPhase::Open);
        assert_eq!(p.toggle(false), StartStep::Hide);
        assert_eq!(p, StartPhase::Closed);
    }

    #[test]
    fn two_quick_presses_end_closed_and_three_end_open() {
        // The second press arrives while it is still growing: it shrinks back.
        let mut p = StartPhase::default();
        assert_eq!(p.toggle(true), StartStep::Show);
        assert_eq!(p.toggle(true), StartStep::Shrink);
        p.animation_finished();
        assert_eq!(p, StartPhase::Closed);
        // A third press while it shrinks grows it again from where it is.
        let mut p = StartPhase::default();
        let _ = p.toggle(true);
        let _ = p.toggle(true);
        assert_eq!(p.toggle(true), StartStep::Reopen);
        assert_eq!(p, StartPhase::Opening);
        p.animation_finished();
        assert_eq!(p, StartPhase::Open);
        // Any number of presses: odd ends open, even ends closed.
        for presses in 1..=9 {
            let mut p = StartPhase::default();
            for _ in 0..presses {
                let _ = p.toggle(true);
            }
            p.animation_finished();
            assert_eq!(p.is_open(), presses % 2 == 1, "{presses} presses");
        }
    }

    #[test]
    fn a_start_that_closed_while_the_key_was_down_does_not_open_again() {
        // Win goes down with the Start open, and it loses the focus and closes.
        let mut p = StartPhase::Open;
        assert_eq!(p.close(true), StartStep::Shrink);
        assert!(p.closed_by_this_press(), "still shrinking when Win goes up");
        p.animation_finished();
        assert!(p.closed_by_this_press(), "gone when Win goes up");
        // The focus stayed (or the grace period ignored it): the key closes it.
        assert!(!StartPhase::Open.closed_by_this_press());
        assert!(!StartPhase::Opening.closed_by_this_press());
    }

    #[test]
    fn a_late_close_request_never_undoes_or_repeats_anything() {
        // The focus going away while it already shrinks (or once closed) is a
        // no-op: it cannot restart the animation nor mark it closed too early.
        let mut p = StartPhase::Open;
        assert_eq!(p.close(true), StartStep::Shrink);
        assert_eq!(p.close(true), StartStep::Nothing);
        assert_eq!(p, StartPhase::Closing);
        p.animation_finished();
        assert_eq!(p.close(true), StartStep::Nothing);
        assert_eq!(p, StartPhase::Closed);
        // And a stale end-of-animation does not close an open Start.
        let mut p = StartPhase::Open;
        p.animation_finished();
        assert_eq!(p, StartPhase::Open);
        // Opening twice does not restart it.
        let mut p = StartPhase::Opening;
        assert_eq!(p.open(true), StartStep::Nothing);
        assert_eq!(p, StartPhase::Opening);
    }

    #[test]
    fn a_focus_bounce_right_after_showing_does_not_close_it() {
        assert!(!focus_loss_closes(Some(0)));
        assert!(!focus_loss_closes(Some(120)));
        assert!(!focus_loss_closes(Some(START_FOCUS_GRACE_MS - 1)));
        // Later, clicking another window closes it as always.
        assert!(focus_loss_closes(Some(START_FOCUS_GRACE_MS)));
        assert!(focus_loss_closes(Some(5_000)));
        assert!(focus_loss_closes(None));
    }

    #[test]
    fn reopening_while_it_shrinks_continues_from_the_current_size() {
        assert_eq!(
            start_open_progress(StartStep::Show, 0.0, true),
            START_OPEN_FROM
        );
        assert_eq!(
            start_open_progress(StartStep::Show, 0.7, true),
            START_OPEN_FROM
        );
        assert_eq!(start_open_progress(StartStep::Reopen, 0.6, true), 0.6);
        assert_eq!(
            start_open_progress(StartStep::Reopen, 0.0, true),
            START_OPEN_FROM
        );
        assert_eq!(start_open_progress(StartStep::Show, 0.3, false), 1.0);
        assert_eq!(start_open_progress(StartStep::Reopen, 0.3, false), 1.0);
    }

    #[test]
    fn start_morph_begins_as_capsule_above_start_and_settles_centered() {
        let t0 = start_morph(0.0, 120.0);
        let t40 = start_morph(40.0 / START_OPEN_MS, 120.0);
        let t240 = start_morph(1.0, 120.0);

        // Tall narrow capsule at 40 ms (height grows faster than width).
        assert!(t0.radius > 80.0);
        assert_eq!(t0.content_alpha, 0.0);
        assert!(
            t40.height > t40.width * 1.4,
            "at 40 ms Start must be a tall narrow capsule, got {}x{}",
            t40.width,
            t40.height
        );
        assert!(t40.radius >= t40.width * 0.4);

        // Final settled panel: full 660×720 centered, 12 DIP radius, full alpha.
        assert!((t240.x).abs() < 1e-3);
        assert!((t240.y).abs() < 1e-3);
        assert!((t240.width - START_W).abs() < 1e-3);
        assert!((t240.height - START_H).abs() < 1e-3);
        assert!((t240.radius - START_RADIUS).abs() < 1e-3);
        assert!((t240.content_alpha - 1.0).abs() < 1e-3);
    }

    #[test]
    fn start_morph_beside_a_column_is_born_against_the_bar() {
        let (w, h) = (START_W, START_H);
        for ms in [0.0_f32, 40.0, 120.0, 240.0] {
            let p = (ms / START_OPEN_MS).clamp(0.0, 1.0);
            let left = start_morph_side(BarPosition::Left, p, 200.0, w, h);
            assert!(left.x.abs() < 1e-3, "left capsule hugs the bar at {ms} ms");
            let right = start_morph_side(BarPosition::Right, p, 200.0, w, h);
            assert!(
                (right.x + right.width - w).abs() < 1e-3,
                "right capsule hugs the bar at {ms} ms"
            );
        }
        // Across the screen it grows first (a short wide-to-be capsule), along the bar later.
        let early = start_morph_side(BarPosition::Left, 40.0 / START_OPEN_MS, 200.0, w, h);
        assert!(early.width > early.height * 0.0 && early.width < w * 0.9);
        let done = start_morph_side(BarPosition::Right, 1.0, 200.0, w, h);
        assert!((done.width - w).abs() < 1e-3 && (done.height - h).abs() < 1e-3);
        assert!(done.x.abs() < 1e-3 && done.y.abs() < 1e-3);
        // The bottom bar keeps its morph exactly.
        assert_eq!(
            start_morph_side(BarPosition::Bottom, 0.3, 120.0, w, h).y,
            start_morph(0.3, 120.0).y
        );
    }

    #[test]
    fn search_ranks_best_match_and_is_accent_insensitive() {
        let apps = vec![
            StartEntry::new("Bloc de notas".into(), "notepad.exe".into(), EntryKind::App),
            StartEntry::new("Google Chrome".into(), "chrome.exe".into(), EntryKind::App),
        ];
        // Fixed name: the built-in catalog follows the Windows language.
        let settings = vec![StartEntry::new(
            "Configuración".into(),
            "ms-settings:".into(),
            EntryKind::Setting,
        )];
        let files = vec![
            StartEntry::new(
                "block.rs".into(),
                r"C:\tmp\block.rs".into(),
                EntryKind::File,
            ),
            StartEntry::new(
                "blocking.txt".into(),
                r"C:\tmp\blocking.txt".into(),
                EntryKind::File,
            ),
        ];

        let res = search_entries("bloc", &apps, &settings, &files);
        assert_eq!(
            res.best.as_ref().map(|e| e.name.as_str()),
            Some("Bloc de notas")
        );
        assert_eq!(res.files.len(), 2);

        // Accent-insensitive settings search: "configuracion" matches "Configuración".
        let res_cfg = search_entries("configuracion", &apps, &settings, &files);
        assert_eq!(
            res_cfg.best.as_ref().map(|e| e.name.as_str()),
            Some("Configuración")
        );
    }

    #[test]
    fn shutdown_uses_windows_fast_hybrid_shutdown() {
        let args = shutdown_args();
        assert!(args.contains(&"/s"));
        assert!(args.contains(&"/hybrid"));
    }

    #[test]
    fn start_panel_fits_1080p_at_150_percent_and_laptop_768p_without_covering_bar() {
        // 1920x1080 at 150% DPI, bottom bar top at y=1008.
        let screen_1080 = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let (x, y, w, h) =
            compute_start_panel_rect(BarPosition::Bottom, (600, 1040), 1008, screen_1080, 1.5);
        let h_px = (h * 1.5).ceil() as i32;
        assert!(y >= 0, "must not clip top: y={y}");
        assert!(
            y + h_px <= 1008,
            "must not cover bar at y=1008: bottom={}",
            y + h_px
        );
        assert!(x >= 0 && x + (w * 1.5).ceil() as i32 <= 1920);

        // 1366x768 at 100% DPI, bottom bar top at y=712.
        let screen_768 = RECT {
            left: 0,
            top: 0,
            right: 1366,
            bottom: 768,
        };
        let (_, y2, _, h2) =
            compute_start_panel_rect(BarPosition::Bottom, (400, 740), 712, screen_768, 1.0);
        assert!(y2 >= 0);
        assert!(y2 + h2.ceil() as i32 <= 712);
    }

    #[test]
    fn start_panel_places_beside_left_and_right_side_bars() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        // Left bar: right edge at x=72
        let (xl, yl, wl, _) =
            compute_start_panel_rect(BarPosition::Left, (36, 400), 72, screen, 1.0);
        assert!(xl >= 72, "left bar Start must open to the right: xl={xl}");
        assert!(yl >= 0 && xl + wl.ceil() as i32 <= 2560);

        // Right bar: left edge at x=2488
        let (xr, yr, wr, _) =
            compute_start_panel_rect(BarPosition::Right, (2524, 400), 2488, screen, 1.0);
        assert!(
            xr + wr.ceil() as i32 <= 2488,
            "right bar Start must open to the left: right={}",
            xr + wr.ceil() as i32
        );
        assert!(yr >= 0 && xr >= 0);
    }

    #[test]
    fn a_shortcut_that_adds_nothing_is_its_program() {
        assert!(add_nothing(""));
        assert!(add_nothing(" --source-shortcut-location=start-menu"));
        assert!(add_nothing("/7"));
        assert!(!add_nothing("--profile-directory=Default --app-id=x"));
        assert!(!add_nothing("--launch-product=league_of_legends"));
    }

    #[test]
    fn web_search_query_percent_encodes_reserved_characters() {
        assert_eq!(
            encode_search_query("C++ & Rust #1 100%"),
            "C%2B%2B+%26+Rust+%231+100%25"
        );
    }

    #[test]
    fn all_apps_row_zone_is_clipped_above_footer() {
        // Row completely inside [100, 500]
        assert_eq!(
            clamp_list_row_zone(200.0, 34.0, 100.0, 500.0),
            Some((200.0, 234.0))
        );
        // Row partially overlapping footer at y=500 is clamped to 500
        assert_eq!(
            clamp_list_row_zone(480.0, 34.0, 100.0, 500.0),
            Some((480.0, 500.0))
        );
        // Row starting at/below footer is excluded
        assert_eq!(clamp_list_row_zone(500.0, 34.0, 100.0, 500.0), None);
        assert_eq!(clamp_list_row_zone(510.0, 34.0, 100.0, 500.0), None);
        // Row partially above list_top is clamped to list_top
        assert_eq!(
            clamp_list_row_zone(80.0, 34.0, 100.0, 500.0),
            Some((100.0, 114.0))
        );
        // Row completely above list_top is excluded
        assert_eq!(clamp_list_row_zone(60.0, 34.0, 100.0, 500.0), None);
    }

    #[test]
    fn start_icon_cache_is_lru_bounded_and_skips_settings_uris() {
        let mut cache = StartIconCache::new(2);
        assert!(!cache.needs_fetch("ms-settings:display"));
        assert!(!cache.needs_fetch(""));
        assert!(cache.needs_fetch("notepad.exe"));
        cache.mark_pending("notepad.exe".into());
        assert!(!cache.needs_fetch("notepad.exe"));

        let icon = |v: u8| {
            Some(Arc::new(IconImage {
                width: 1,
                height: 1,
                bgra: vec![v, v, v, 255],
            }))
        };
        cache.insert("a".into(), icon(1));
        cache.insert("b".into(), icon(2));
        // Touch "a" so "b" is evicted when "c" arrives.
        assert_eq!(cache.get("a").flatten().map(|i| i.bgra[0]), Some(1));
        cache.insert("c".into(), icon(3));
        assert!(cache.get("b").is_none());
        assert_eq!(cache.get("a").flatten().map(|i| i.bgra[0]), Some(1));
        assert_eq!(cache.get("c").flatten().map(|i| i.bgra[0]), Some(3));
    }

    #[test]
    fn start_index_deduplicates_same_exe_without_merging_distinct_pwa_args() {
        let mut apps = Vec::new();
        let mut seen_names = HashSet::new();
        let mut seen_exes = HashSet::new();

        // Windows shortcut in Spanish for Notepad, then built-in fallback in English.
        assert!(push_unique_app(
            &mut apps,
            &mut seen_names,
            &mut seen_exes,
            "Bloc de notas".into(),
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Bloc de notas.lnk".into(),
            Some((
                Some(r"C:\Windows\System32\notepad.exe".into()),
                String::new()
            )),
        ));
        assert!(!push_unique_app(
            &mut apps,
            &mut seen_names,
            &mut seen_exes,
            "Notepad".into(),
            "notepad.exe".into(),
            None,
        ));

        // Chrome plus two installed PWAs sharing chrome.exe with different arguments:
        // all three must stay separate.
        assert!(push_unique_app(
            &mut apps,
            &mut seen_names,
            &mut seen_exes,
            "Google Chrome".into(),
            r"C:\Start\Google Chrome.lnk".into(),
            Some((
                Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
                String::new(),
            )),
        ));
        assert!(push_unique_app(
            &mut apps,
            &mut seen_names,
            &mut seen_exes,
            "YouTube".into(),
            r"C:\Start\YouTube.lnk".into(),
            Some((
                Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
                "--profile-directory=Default --app-id=yt123".into(),
            )),
        ));
        assert!(push_unique_app(
            &mut apps,
            &mut seen_names,
            &mut seen_exes,
            "Gmail".into(),
            r"C:\Start\Gmail.lnk".into(),
            Some((
                Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
                "--profile-directory=Default --app-id=gm456".into(),
            )),
        ));
        // Duplicate shortcut to the exact same PWA (same exe + same args) is filtered out.
        assert!(!push_unique_app(
            &mut apps,
            &mut seen_names,
            &mut seen_exes,
            "YouTube Web".into(),
            r"C:\Start\YouTube Web.lnk".into(),
            Some((
                Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
                "--profile-directory=Default --app-id=yt123".into(),
            )),
        ));

        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Bloc de notas", "Google Chrome", "YouTube", "Gmail"]
        );
    }
}
