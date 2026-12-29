//! Bottom taskbar coordinator: single-process host for both the bottom bar(s)
//! and the top island on the same UI thread.

pub mod anchor;
pub mod drag;
pub mod drop_target;
pub mod edge_watch;
pub mod extras;
pub mod extras_paint;
pub mod github;
pub mod key_hook;
pub mod menu;
#[cfg(test)]
mod preview_render;
pub mod scene;
pub mod social;
pub mod start_menu;
pub mod thumbnails;
pub mod tooltip;
pub mod tray_popup;
pub mod weather;
pub mod webs;
pub mod widget_card;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    env,
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicIsize, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use pixel_config::{BarAppsMode, BarPosition, BarSlideSpeed, BarStyle, Config, StartPin};
use pixel_core::{
    attention::Attention,
    bar::{
        AppClickAction, BASE_BULGE_HEIGHT, BarHit, BarLayout, BarShape, BarSpec, DOCK_ENTER_MS,
        DOCK_EXIT_MS, EaseAnim, HIDE_LEAVE_DELAY_MS, HIDE_LEAVE_SLIDE_MS, HIDE_MAXIMIZE_SLIDE_MS,
        PREVIEW_LEAVE_DELAY_MS, PreviewGuard, PreviewTrigger, SHOW_SLIDE_MS, TOOLTIP_DELAY_MS,
        WinNumberAction, decide_app_left_click, decide_app_win_number, hide_remaining_ms,
        layout_bar, preview_open_delay_ms,
    },
    island::hotkey::parse as parse_chord,
    roster::Roster,
    task_progress::ProgressBook,
};
use pixel_shell::{
    appbar::{AppBar, Edge},
    hotkeys,
    icons::{self, IconImage},
    island_link::{BAR_WINDOW_CLASS, CONFIG_CHANGED},
    keyboard, launcher,
    pins::taskbar_pins,
    status::{self, AudioWatch, Network, NetworkWatch, Volume},
    system::{self, Monitor},
    taskband, taskbar,
    tracker::{TrackedWindow, WindowTracker},
    tray::{self, TrayIcon},
};
use windows::{
    UI::Composition::Desktop::DesktopWindowTarget,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::{
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Threading::GetCurrentProcessId,
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VK_MENU,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                EVENT_OBJECT_CLOAKED, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_UNCLOAKED,
                EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART,
                EVENT_SYSTEM_MOVESIZEEND, FindWindowW, GWLP_USERDATA, GetCursorPos, GetMessageW,
                GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
                HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, IsWindow, KillTimer, LoadCursorW,
                MSG, OBJID_WINDOW, PostMessageW, PostQuitMessage, RegisterClassW,
                RegisterShellHookWindow, RegisterWindowMessageW, SM_CXDRAG, SW_HIDE,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer,
                SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
                WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_CAPTURECHANGED,
                WM_CLOSE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONDOWN, WM_RBUTTONUP,
                WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
                WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
            },
        },
    },
    core::{BOOL, Interface, PCWSTR, w},
};

use crate::{
    gfx::Gfx,
    island::{Island, Placement},
    media, media_site, recovery, strings,
    usage::{self, ActiveProviders, Provider, Refresh, State as UsageState},
};

use self::{
    menu::{
        CMD_CLOSE_ALL, CMD_CLOSE_WINDOW, CMD_DISABLE_BAR, CMD_OPEN, CMD_OPEN_LOCATION, CMD_QUIT,
        CMD_RUN_AS_ADMIN, CMD_SETTINGS, CMD_SHOW_DESKTOP, CMD_TASK_MANAGER, CMD_TOGGLE_PIN,
        ContextMenuPopup, app_menu_entries, bar_menu_entries, clock_menu_entries,
    },
    scene::{BarRenderApp, BarRenderMedia, BarRenderState, BarRenderWeb, BarScene},
    start_menu::OwnStartPopup,
    thumbnails::PreviewPopup,
    tooltip::TooltipPopup,
    tray_popup::{GridContent, TrayOverflowPopup},
    weather::WeatherCache,
    webs::WebIconCache,
    widget_card::{
        BarLimitItem, BarLimitRow, BarLimitsData, BarWeatherData, WidgetCardKind, WidgetCardPopup,
    },
};

/// Watchdog health ping (handled on the UI thread; also checks D3D device health).
pub(crate) const HEALTH_CHECK: u32 = WM_APP + 9;

const BAR_SURFACE_CLASS: PCWSTR = w!("PixelIsla.BarSurface");
const WM_MOUSELEAVE: u32 = 0x02A3;
const MSG_APPBAR: u32 = WM_APP + 1;
const MSG_MEDIA: u32 = WM_APP + 2;
const MSG_STATUS: u32 = WM_APP + 3;
const MSG_SYNC_NOW: u32 = WM_APP + 4;
const MSG_FOREGROUND: u32 = WM_APP + 5;
const MSG_TASKBAR_TAKEN: u32 = WM_APP + 6;
const MSG_LEAVE_HIDDEN_TASKBAR: u32 = WM_APP + 7;
const MSG_TASK_SWITCHER: u32 = WM_APP + 8;
const MSG_ICON_READY: u32 = WM_APP + 10;
const MSG_USAGE_BAR: u32 = WM_APP + 31;
const MSG_TRAY_UPDATED: u32 = WM_APP + 52;
const MSG_DROP_REJECTED: u32 = WM_APP + 53;

const ICON_RETRY_DELAY: Duration = Duration::from_secs(30);

const TIMER_SYNC: usize = 1;
const TIMER_CLOCK: usize = 2;
const TIMER_ANIM: usize = 3;
const TIMER_PREVIEW: usize = 4;
const TIMER_PREVIEW_HIDE: usize = 5;
const TIMER_TOOLTIP: usize = 6;
const TIMER_FULLSCREEN: usize = 7;
/// About one frame: coalesces refresh requests (pointer moves, status, media...).
const TIMER_FRAME: usize = 8;
const TIMER_HIDE: usize = 9;
const TIMER_TASKBAR_RETRY: usize = 10;
const TIMER_SWITCHER: usize = 11;
const TIMER_DIAG: usize = 12;
const TIMER_USAGE_BAR: usize = 13;
const TIMER_WEATHER: usize = 14;
/// Runs only while a bar believes the pointer is on it: checks that it still is,
/// in case `WM_MOUSELEAVE` was lost (see `BarApp::on_hover_watch`).
const TIMER_HOVER_WATCH: usize = 15;
const HOVER_WATCH_MS: u32 = 200;

const LIMITS_STALE_AFTER: Duration = Duration::from_secs(15 * 60);

const TASKBAR_RETRY_MS: u32 = 300;
const TASKBAR_MAX_ATTEMPTS: u32 = 50;
const HIDE_DELAY_MS: u32 = HIDE_LEAVE_DELAY_MS;
const SWITCHER_POLL_MS: u32 = 120;
const FRAME_MS: u32 = 16;
/// A second notification for the same foreground window within this time is the
/// same change (the WinEvent and the shell hook both report it).
const FOREGROUND_DEDUPE: Duration = Duration::from_millis(150);
const DIAG_INTERVAL_MS: u32 = 30_000;

/// How many times a Windows-key request is retried on a timer while the
/// interface is busy before giving up (~600 ms total).
const START_TOGGLE_RETRIES: usize = 40;
const TIMER_START_RETRY: usize = 16;
const START_TOGGLE_RETRY_MS: u32 = 15;
const TIMER_DROP_REJECTED_HIDE: usize = 17;
const TIMER_PROGRESS: usize = 18;
/// Next picture of the liquid metal (Chroma themes).
const TIMER_METAL: usize = 19;
/// The metal of the bar is a calm shine: half the pictures of the island's are enough,
/// and it is painted all day long.
const METAL_MS: u32 = 110;
/// Progress calls that arrived while the bar was busy.
const TIMER_PROGRESS_RETRY: usize = 20;
/// The screens changed: the bars are made again once they stop changing.
const TIMER_SCREENS: usize = 40;
/// A game entering full screen changes the screens two or three times in half a
/// second, and only afterwards does its window fill them.
const SCREENS_SETTLE_MS: u32 = 700;
const PROGRESS_REPAINT_MS: u32 = 100;
const DROP_REJECTED_HIDE_MS: u32 = 1_800;

/// Opt-in idle CPU diagnostic counters (`PIXEL_ISLA_DIAG=1`). Zero overhead when off.
///
/// Counts everything that wakes the UI thread: timers, messages, WinEvents,
/// refreshes, and the edge strips (`edge_mv` = mouse moves over a trigger strip,
/// `edge` = the reveal requests that reached the coordinator).
mod diag {
    use super::*;

    static ENABLED: OnceLock<bool> = OnceLock::new();

    #[inline]
    pub fn enabled() -> bool {
        *ENABLED.get_or_init(|| env::var("PIXEL_ISLA_DIAG").is_ok_and(|v| v == "1"))
    }

    // Timers (indices 0..13)
    static TIMERS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];
    // Messages
    pub const MSG_IDX_APPBAR: usize = 0;
    pub const MSG_IDX_MEDIA: usize = 1;
    pub const MSG_IDX_STATUS: usize = 2;
    pub const MSG_IDX_SYNC_NOW: usize = 3;
    pub const MSG_IDX_FOREGROUND: usize = 4;
    pub const MSG_IDX_TASKBAR_TAKEN: usize = 5;
    pub const MSG_IDX_LEAVE_HIDDEN: usize = 6;
    pub const MSG_IDX_SWITCHER: usize = 7;
    pub const MSG_IDX_ICON_READY: usize = 8;
    pub const MSG_IDX_EDGE_CHANGED: usize = 9;
    pub const MSG_IDX_PREVIEW_DISMISS: usize = 10;
    pub const MSG_IDX_PREVIEW_LEAVE: usize = 11;
    pub const MSG_IDX_PREVIEW_ENTER: usize = 12;
    pub const MSG_IDX_PREVIEW_HOVER: usize = 13;
    pub const MSG_IDX_MENU_CMD: usize = 14;
    pub const MSG_IDX_MENU_CLOSE: usize = 15;
    pub const MSG_IDX_SHELL: usize = 16;
    pub const MSG_IDX_CONFIG: usize = 17;
    pub const MSG_IDX_HOTKEY: usize = 18;
    pub const MSG_IDX_TASKBAND: usize = 19;
    pub const MSG_IDX_MENU_HOVER: usize = 20;
    static MSGS: [AtomicU64; 21] = [const { AtomicU64::new(0) }; 21];

    // WinEvent hook types
    pub const WE_IGNORED: usize = 0;
    pub const WE_MINIMIZE_START: usize = 1;
    pub const WE_MINIMIZE_END: usize = 2;
    pub const WE_FOREGROUND: usize = 3;
    pub const WE_LOCATION: usize = 4;
    pub const WE_MOVESIZE: usize = 5;
    pub const WE_CLOAK: usize = 6;
    static WINEVENTS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

    // refresh_surface calls
    static REFRESH_FULL: AtomicU64 = AtomicU64::new(0);
    static REFRESH_FAST: AtomicU64 = AtomicU64::new(0);
    // Mouse moves received by the edge trigger strips.
    static EDGE_MOVES: AtomicU64 = AtomicU64::new(0);

    #[inline]
    pub fn timer(id: usize) {
        if enabled() && id < TIMERS.len() {
            TIMERS[id].fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn msg(idx: usize) {
        if enabled() && idx < MSGS.len() {
            MSGS[idx].fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn win_event(idx: usize) {
        if enabled() && idx < WINEVENTS.len() {
            WINEVENTS[idx].fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn refresh(full_sync: bool) {
        if enabled() {
            if full_sync {
                REFRESH_FULL.fetch_add(1, Ordering::Relaxed);
            } else {
                REFRESH_FAST.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// A `WM_MOUSEMOVE` reached an edge trigger strip.
    #[inline]
    pub fn edge_event() {
        if enabled() {
            EDGE_MOVES.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn flush_report() {
        if !enabled() {
            return;
        }
        let t: [u64; 13] = std::array::from_fn(|i| TIMERS[i].swap(0, Ordering::Relaxed));
        let m: [u64; 21] = std::array::from_fn(|i| MSGS[i].swap(0, Ordering::Relaxed));
        let w: [u64; 7] = std::array::from_fn(|i| WINEVENTS[i].swap(0, Ordering::Relaxed));
        let rf = REFRESH_FULL.swap(0, Ordering::Relaxed);
        let rs = REFRESH_FAST.swap(0, Ordering::Relaxed);
        let em = EDGE_MOVES.swap(0, Ordering::Relaxed);
        pixel_shell::log::line(&format!(
            "[DIAG 30s] timers(sync={},clk={},anim={},prev={},prev_hide={},tip={},fs={},frame={},hide={},tb_retry={},sw={}) \
             msgs(appbar={},media={},status={},sync_now={},fg={},tb_taken={},leave_hid={},sw={},icon={},edge={},p_dis={},p_lv={},p_en={},p_hv={},m_cmd={},m_cls={},shell={},cfg={},hotkey={},taskband={},m_hov={}) \
             winevent(ign={},min_s={},min_e={},fg={},loc={},mvsz={},cloak={}) \
             edge_mv={} refresh_surface(full={},fast={})",
            t[TIMER_SYNC],
            t[TIMER_CLOCK],
            t[TIMER_ANIM],
            t[TIMER_PREVIEW],
            t[TIMER_PREVIEW_HIDE],
            t[TIMER_TOOLTIP],
            t[TIMER_FULLSCREEN],
            t[TIMER_FRAME],
            t[TIMER_HIDE],
            t[TIMER_TASKBAR_RETRY],
            t[TIMER_SWITCHER],
            m[MSG_IDX_APPBAR],
            m[MSG_IDX_MEDIA],
            m[MSG_IDX_STATUS],
            m[MSG_IDX_SYNC_NOW],
            m[MSG_IDX_FOREGROUND],
            m[MSG_IDX_TASKBAR_TAKEN],
            m[MSG_IDX_LEAVE_HIDDEN],
            m[MSG_IDX_SWITCHER],
            m[MSG_IDX_ICON_READY],
            m[MSG_IDX_EDGE_CHANGED],
            m[MSG_IDX_PREVIEW_DISMISS],
            m[MSG_IDX_PREVIEW_LEAVE],
            m[MSG_IDX_PREVIEW_ENTER],
            m[MSG_IDX_PREVIEW_HOVER],
            m[MSG_IDX_MENU_CMD],
            m[MSG_IDX_MENU_CLOSE],
            m[MSG_IDX_SHELL],
            m[MSG_IDX_CONFIG],
            m[MSG_IDX_HOTKEY],
            m[MSG_IDX_TASKBAND],
            m[MSG_IDX_MENU_HOVER],
            w[WE_IGNORED],
            w[WE_MINIMIZE_START],
            w[WE_MINIMIZE_END],
            w[WE_FOREGROUND],
            w[WE_LOCATION],
            w[WE_MOVESIZE],
            w[WE_CLOAK],
            em,
            rf,
            rs,
        ));
    }
}

const HOTKEY_EMERGENCY: i32 = 0x5200;
const HOTKEY_WIN_BASE: i32 = 0x5210; // 0x5210..=0x5219 for Win+1..0

const HSHELL_WINDOWCREATED: usize = 1;
const HSHELL_WINDOWDESTROYED: usize = 2;
const HSHELL_WINDOWACTIVATED: usize = 4;
const HSHELL_REDRAW: usize = 6;
const HSHELL_LANGUAGE: usize = 8;
const HSHELL_RUDEAPPACTIVATED: usize = 0x8004;
const HSHELL_FLASH: usize = 0x8006;
const SPI_SETDESKWALLPAPER: usize = 0x0014;

static HOST_HWND: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static STATE: RefCell<Option<BarApp>> = const { RefCell::new(None) };
    static WAITING_PROGRESS: RefCell<std::collections::VecDeque<(u32, isize, isize)>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
    static MSG_CONFIG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static MSG_SHELL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static MSG_TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Posts `WM_CLOSE` to a running Pixel Isla coordinator window.
pub fn request_quit() {
    // SAFETY: Read-only window lookup and posting WM_CLOSE with no payload.
    unsafe {
        if let Ok(hwnd) = FindWindowW(BAR_WINDOW_CLASS, None) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Runs Pixel Isla's unified UI loop (hosted Island + bottom bar windows).
pub fn run() -> Result<()> {
    let config = load_or_seed_config();
    let gfx =
        Gfx::new_with_mode(config.software_rendering)?.with_error_handler(recovery::graphics_error);
    strings::set_language(config.language);

    register_classes();
    let host_hwnd = create_host_window()?;
    HOST_HWND.store(host_hwnd.0 as isize, Ordering::Release);

    // SAFETY: Static null-terminated names registered on the UI thread.
    unsafe {
        MSG_CONFIG.set(RegisterWindowMessageW(CONFIG_CHANGED));
        MSG_SHELL.set(RegisterWindowMessageW(w!("SHELLHOOK")));
        MSG_TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let _ = RegisterShellHookWindow(host_hwnd);
        let _ = WTSRegisterSessionNotification(host_hwnd, NOTIFY_FOR_THIS_SESSION);
    }

    let island = match Island::create(
        &gfx,
        &config.island,
        Placement {
            offset_x: 0,
            offset_y: 0,
            standalone: false,
            secondary: false,
        },
    ) {
        Ok(island) => Some(island),
        Err(error) => {
            pixel_shell::log::line(&format!("no se pudo crear la isla alojada: {error:#}"));
            None
        }
    };

    let mut app = BarApp::new(gfx, host_hwnd, config, island)?;
    app.start()?;
    app.services.apply(&app.config);
    app.services.apply_snow(&app.gfx, &app.config.island);

    STATE.with(|slot| *slot.borrow_mut() = Some(app));

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message loop for the UI thread.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Teardown in deterministic order: restore taskbar & taskband before exiting.
    STATE.with(|slot| {
        if let Some(mut app) = slot.borrow_mut().take() {
            app.shutdown();
        }
    });
    HOST_HWND.store(0, Ordering::Release);
    // SAFETY: Destroys our own hidden coordinator window.
    unsafe {
        let _ = WTSUnRegisterSessionNotification(host_hwnd);
        let _ = DestroyWindow(host_hwnd);
    }
    Ok(())
}

/// Neither the address bar is read nor the site asked when nothing would show it.
fn wants_site_logo(config: &Config) -> bool {
    config.island.music.site_logo
        && (config.island.music.enabled || (config.bar.enabled && config.bar.show_music))
}

fn load_or_seed_config() -> Config {
    let path = pixel_config::default_path();
    match pixel_config::load(&path) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let pins = taskbar_pins();
            let config = Config {
                pinned: pins.clone(),
                taskbar_pins: Some(pins),
                ..Config::default()
            };
            let _ = pixel_config::save(&path, &config);
            config
        }
        Err(error) => {
            pixel_shell::log::line(&format!(
                "configuración ilegible, usando valores por defecto: {error}"
            ));
            Config::default()
        }
    }
}

struct BarSurface {
    monitor: Monitor,
    primary: bool,
    hwnd: HWND,
    _target: DesktopWindowTarget,
    scene: BarScene,
    appbar: Option<AppBar>,
    layout: BarLayout,
    apps: Vec<BarRenderApp>,
    win_origin: POINT,
    pointer_x: Option<f32>,
    pointer_target_x: Option<f32>,
    hovered: Option<BarHit>,
    pressed_app: Option<usize>,
    preview_selected_app: Option<usize>,
    hover_anim: EaseAnim,
    /// 1.0 = fully visible, 0.0 = slid below screen bottom edge.
    slide_anim: EaseAnim,
    hidden_by_maximized: bool,
    /// A game or player fills this screen: the edge must not bring the bar back.
    under_fullscreen: bool,
    revealed_from_edge: bool,
    tracking_leave: bool,
    /// When the pointer left the bar (or its preview) so auto-hide's 700 ms
    /// counts from pointer leave rather than from when the preview finishes closing.
    left_bar_at: Option<Instant>,
    /// What the next frame must redraw (see `BarApp::request_frame`).
    dirty: Dirty,
    /// Last window rectangle given to `SetWindowPos` (skipped when unchanged).
    placed: Option<(i32, i32, i32, i32)>,
    /// Whether the window is currently shown.
    shown: bool,
}

/// How much of a surface must be refreshed on the next frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Dirty {
    #[default]
    Clean,
    /// Layout and repaint only (pointer moves, dock/slide frames).
    Fast,
    /// Also rebuild the app list and re-check maximized windows.
    Full,
}

impl Drop for BarSurface {
    fn drop(&mut self) {
        self.appbar = None;
        // SAFETY: Clears user pointer and destroys our own bar surface window.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct BarApp {
    gfx: Gfx,
    host_hwnd: HWND,
    config: Config,
    island: Option<Island>,
    /// Wallpaper and the islands of the other screens; empty while their settings are off.
    services: crate::services::Services,
    surfaces: Vec<BarSurface>,
    /// The screens are changing and the bars wait for `TIMER_SCREENS`.
    screens_settling: bool,
    roster: Roster,
    tracker: WindowTracker,
    windows: Vec<TrackedWindow>,
    attention: Attention,
    progress: ProgressBook,
    /// `TIMER_PROGRESS` is counting: a burst of reports is one repaint.
    progress_armed: bool,
    icons: HashMap<String, Arc<IconImage>>,
    icon_loading: HashSet<String>,
    icon_failed_at: HashMap<String, Instant>,
    icon_tx: Option<mpsc::Sender<String>>,
    icon_rx: mpsc::Receiver<(String, Option<IconImage>)>,
    icon_worker: Option<thread::JoinHandle<()>>,
    media_watch: Option<media::Watch>,
    _network_watch: Option<NetworkWatch>,
    audio_watch: Option<AudioWatch>,
    network: Network,
    volume: Volume,
    time_text: String,
    date_text: String,
    preview: Option<PreviewPopup>,
    preview_trigger: PreviewTrigger, // armed (surface_idx, app_idx), not yet shown
    preview_surface: Option<usize>,
    context_menu: Option<ContextMenuPopup>,
    /// Surface whose bar opened the open menu (only that one is kept raised).
    menu_surface: Option<usize>,
    /// The bar the Start or a panel of icons was opened from.
    panel_surface: Option<usize>,
    /// Window-local DIP x of the open context menu so the bar pill bulges right beneath it.
    menu_anchor_x_dip: Option<f32>,
    active_menu_target: Option<PendingMenuTarget>,
    start_popup: Option<OwnStartPopup>,
    tray_popup: Option<TrayOverflowPopup>,
    /// The apps that do not fit in the bar, and the screen it is open on.
    overflow_popup: Option<TrayOverflowPopup>,
    overflow_surface: usize,
    tray_watch: Option<tray::TrayWatch>,
    tray_on_bar: Vec<TrayIcon>,
    tray_overflow: Vec<TrayIcon>,
    input_language_code: Option<String>,
    key_hook: Option<key_hook::KeyboardHook>,
    other_island_hook_suppressed: bool,
    /// Last time the process list was read to see whether another island came or went.
    other_island_checked: Option<std::time::Instant>,
    alt_tab: Option<crate::alt_tab::AltTab>,
    wheel_accum: i32,
    tooltip: Option<TooltipPopup>,
    tooltip_pending: Option<(usize, BarHit)>,
    drop_rejected_active: bool,
    drop_rejected_queue: std::sync::Arc<std::sync::Mutex<Vec<(usize, String)>>>,
    last_anim_tick: Instant,
    anim_timer_active: bool,
    hover_watch_active: bool,
    event_hooks: Vec<HWINEVENTHOOK>,
    /// `EVENT_OBJECT_LOCATIONCHANGE` hook, only for the foreground window's process.
    location_hook: Option<HWINEVENTHOOK>,
    location_pid: u32,
    /// Invisible 2 px strips on the bottom edge of screens with a hidden bar.
    edge_triggers: edge_watch::EdgeTriggers,
    frame_timer_active: bool,
    last_foreground: Option<(isize, Instant)>,
    taskbar_worker: Option<thread::JoinHandle<()>>,
    taskbar_retry: bool,
    taskbar_attempts: u32,
    taskbar_taken: bool,
    win_hotkeys_registered: bool,
    switching: bool,
    /// `TIMER_HIDE` is counting (see `rescue_lost_hide`).
    hide_armed: bool,
    menu_open: bool,
    drag: Option<drag::DragState>,
    usage_monitor: usage::Monitor,
    usage_active: ActiveProviders,
    weather: WeatherCache,
    web_icons: WebIconCache,
    widget_card: Option<WidgetCardPopup>,
    widget_card_surface: Option<usize>,
    /// Prevents a click on the same widget that closed its card via the mouse hook
    /// from immediately reopening it on WM_LBUTTONUP.
    just_closed_card: Option<(WidgetCardKind, Instant)>,
    /// When the own Start was last asked to close by a click outside or the focus.
    start_closed_at: Option<Instant>,
    /// The press on the bar in progress found the own Start open.
    start_open_at_press: bool,
    /// Card kind that was open (or just closed by the mouse hook) when the left button
    /// went down, so holding the button >250 ms before release never reopens it.
    card_suppressed_kind: Option<WidgetCardKind>,
    /// Cached primary-surface widget payloads reused across 60 fps hover/slide frames.
    cached_webs: Vec<BarRenderWeb>,
    cached_limits: BarLimitsData,
    cached_weather: Option<BarWeatherData>,
    widgets_cache_valid: bool,
    /// Timer, song, GitHub, batteries, GIF, mic, storage and bin widgets.
    extras: extras::Extras,
    cached_extras: Vec<Option<extras::ExtraFace>>,
    /// An app just started from a bar, to be moved to that bar's screen once its
    /// window appears («Apps en cada barra de tareas: Su pantalla»).
    pending_launch: Option<PendingLaunch>,
    /// Windows' auto-hide was turned on by «Ocultarla automáticamente cuando la
    /// isla está en un lateral» (and must be given back).
    side_autohide: bool,
}

struct PendingLaunch {
    app_id: String,
    screen: RECT,
    work: RECT,
    /// Windows that already existed, so only the new one is moved.
    existing: Vec<isize>,
    at: Instant,
}

/// How long after a click a new window of the app is still moved to its screen.
const LAUNCH_MOVE_WINDOW: Duration = Duration::from_secs(20);

enum PendingMenuTarget {
    App {
        app_id: String,
        pinned: bool,
        windows: Vec<isize>,
    },
    Bar,
}

impl BarApp {
    fn new(gfx: Gfx, host_hwnd: HWND, config: Config, island: Option<Island>) -> Result<Self> {
        let roster = Roster::new(config.pinned.clone(), Vec::new());
        media_site::set_enabled(wants_site_logo(&config));
        let media_watch = media::Watch::start_with_cover(host_hwnd, MSG_MEDIA);
        let network_watch = NetworkWatch::new(host_hwnd.0 as isize, MSG_STATUS);
        let mut audio_watch = AudioWatch::new(host_hwnd.0 as isize, MSG_STATUS);
        let network = status::network();
        let volume = audio_watch
            .as_mut()
            .and_then(AudioWatch::volume)
            .unwrap_or(Volume {
                muted: false,
                level: 2,
                percent: 50,
            });
        let preview = PreviewPopup::new(&gfx, host_hwnd).ok();
        let context_menu = ContextMenuPopup::new(&gfx, host_hwnd).ok();
        let start_popup = OwnStartPopup::new(&gfx, host_hwnd).ok();
        let tray_popup = TrayOverflowPopup::new(&gfx, host_hwnd).ok();
        let overflow_popup = TrayOverflowPopup::new(&gfx, host_hwnd).ok();
        let tray_watch = tray::TrayWatch::start(host_hwnd.0 as isize, MSG_TRAY_UPDATED);
        let tray_on_bar = Vec::new();
        let tray_overflow = Vec::new();
        let input_language_code = if config.bar.input_language {
            keyboard::active_indicator_code()
        } else {
            None
        };
        let alt_tab = crate::alt_tab::AltTab::new(&gfx, host_hwnd).ok();
        let tooltip = TooltipPopup::new(&gfx).ok();
        let widget_card = WidgetCardPopup::new(&gfx, host_hwnd).ok();
        let usage_monitor = usage::Monitor::new(host_hwnd.0 as isize, MSG_USAGE_BAR);
        let usage_active = usage::active_providers();
        let mut weather = WeatherCache::new(host_hwnd);
        let (weather_on, weather_place) = weather::inputs(&config);
        weather.configure(weather_on, &weather_place);
        let web_icons = WebIconCache::new(host_hwnd);
        let (time_text, date_text) = current_clock(config.bar.position);
        let (icon_tx, worker_rx) = mpsc::channel::<String>();
        let (worker_tx, icon_rx) = mpsc::channel::<(String, Option<IconImage>)>();
        let host_raw = host_hwnd.0 as isize;
        let icon_worker = thread::Builder::new()
            .name("pixel-isla-icons".into())
            .spawn(move || {
                while let Ok(id) = worker_rx.recv() {
                    let loaded = icons::load_icon(&id, 64).ok();
                    if worker_tx.send((id, loaded)).is_err() {
                        break;
                    }
                    // SAFETY: Posts a scalar notification to our live coordinator window.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(host_raw as *mut _)),
                            MSG_ICON_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            })
            .ok();

        Ok(Self {
            gfx,
            host_hwnd,
            config,
            island,
            services: crate::services::Services::default(),
            surfaces: Vec::new(),
            screens_settling: false,
            roster,
            tracker: WindowTracker::default(),
            windows: Vec::new(),
            attention: Attention::default(),
            progress: ProgressBook::default(),
            progress_armed: false,
            icons: HashMap::new(),
            icon_loading: HashSet::new(),
            icon_failed_at: HashMap::new(),
            icon_tx: Some(icon_tx),
            icon_rx,
            icon_worker,
            media_watch,
            _network_watch: network_watch,
            audio_watch,
            network,
            volume,
            time_text,
            date_text,
            preview,
            preview_trigger: PreviewTrigger::default(),
            preview_surface: None,
            context_menu,
            menu_surface: None,
            panel_surface: None,
            menu_anchor_x_dip: None,
            active_menu_target: None,
            start_popup,
            tray_popup,
            overflow_popup,
            overflow_surface: 0,
            tray_watch,
            tray_on_bar,
            tray_overflow,
            input_language_code,
            key_hook: None,
            other_island_hook_suppressed: false,
            other_island_checked: None,
            alt_tab,
            wheel_accum: 0,
            tooltip,
            tooltip_pending: None,
            drop_rejected_active: false,
            drop_rejected_queue: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            last_anim_tick: Instant::now(),
            anim_timer_active: false,
            hover_watch_active: false,
            event_hooks: Vec::new(),
            location_hook: None,
            location_pid: 0,
            edge_triggers: edge_watch::EdgeTriggers::new(host_hwnd),
            frame_timer_active: false,
            last_foreground: None,
            taskbar_worker: None,
            taskbar_retry: false,
            taskbar_attempts: 0,
            taskbar_taken: false,
            win_hotkeys_registered: false,
            switching: false,
            hide_armed: false,
            menu_open: false,
            drag: None,
            usage_monitor,
            usage_active,
            weather,
            web_icons,
            widget_card,
            widget_card_surface: None,
            just_closed_card: None,
            start_closed_at: None,
            start_open_at_press: false,
            card_suppressed_kind: None,
            cached_webs: Vec::new(),
            cached_limits: BarLimitsData::default(),
            cached_weather: None,
            widgets_cache_valid: false,
            extras: extras::Extras::new(host_hwnd),
            cached_extras: vec![None; pixel_core::bar::MAX_EXTRAS],
            pending_launch: None,
            side_autohide: false,
        })
    }

    fn start(&mut self) -> Result<()> {
        self.register_emergency_hotkey();
        self.install_event_hooks();
        self.schedule_clock_timer();
        self.sync_extras();
        self.sync_side_autohide();
        if self.config.bar.enabled && self.config.bar.widgets.limits {
            self.usage_monitor.refresh(Refresh::Scheduled);
        }
        if self.config.bar.enabled && self.config.bar.widgets.weather {
            self.weather.request_if_due();
        }
        if diag::enabled() {
            // SAFETY: Opt-in 30 s diagnostic timer only when PIXEL_ISLA_DIAG=1.
            unsafe {
                let _ = SetTimer(Some(self.host_hwnd), TIMER_DIAG, DIAG_INTERVAL_MS, None);
            }
        }
        self.sync_windows();
        self.rehook_location(0);
        self.apply_bar_enabled()?;
        Ok(())
    }

    fn shutdown(&mut self) {
        // The wallpaper goes first: the original comes back even if something below hangs.
        self.services = crate::services::Services::default();
        self.unregister_all_hotkeys();
        self.uninstall_event_hooks();
        self.edge_triggers.sync(&[]);
        self.icon_tx = None;
        if let Some(worker) = self.icon_worker.take() {
            let _ = worker.join();
        }
        if let Some(worker) = self.taskbar_worker.take() {
            let _ = worker.join();
        }
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
        if let Some(menu) = &mut self.context_menu {
            menu.hide();
        }
        if let Some(start) = &mut self.start_popup {
            start.hide_now();
        }
        self.hide_grid_popups();
        self.tray_watch = None;
        self.key_hook = None;
        if let Some(tooltip) = &mut self.tooltip {
            tooltip.hide();
        }
        if let Some(card) = &mut self.widget_card {
            card.hide();
        }
        self.widget_card_surface = None;
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_USAGE_BAR);
            let _ = KillTimer(Some(self.host_hwnd), TIMER_WEATHER);
        }
        self.surfaces.clear();
        if should_restore_taskbar(TaskbarRestoreMode::GiveBackOnExit, self.taskbar_taken) {
            taskband::restore_after_exit();
            taskbar::give_back_on_exit();
        }
        self.taskbar_taken = false;
        self.island = None;
    }

    fn register_emergency_hotkey(&self) {
        if let Some(chord) = parse_chord("Ctrl+Alt+Shift+B")
            && let Err(error) =
                hotkeys::register(self.host_hwnd.0 as isize, HOTKEY_EMERGENCY, chord)
        {
            pixel_shell::log::line(&format!(
                "no se pudo registrar el atajo de emergencia Ctrl+Alt+Mayús+B: {error}"
            ));
        }
    }

    /// Another island may open or close while we run. Windows already tells us about
    /// every window event (the shell hook), so ride on it: at most one read of
    /// the process list every 10 s, and only while a hook is wanted.
    fn recheck_other_island(&mut self) {
        let now = std::time::Instant::now();
        if !recheck_due(self.other_island_checked, now, OTHER_ISLAND_RECHECK) {
            return;
        }
        self.other_island_checked = Some(now);
        let want_hook = (self.config.bar.enabled
            && (self.config.bar.win_number || self.config.bar.own_start))
            || self.config.bar.alt_tab_animation;
        if want_hook
            && pixel_shell::island_link::other_island_is_running()
                != self.other_island_hook_suppressed
        {
            self.sync_win_number_hotkeys();
        }
    }

    fn sync_win_number_hotkeys(&mut self) {
        let want_win_num = self.config.bar.enabled && self.config.bar.win_number;
        let want_own_start =
            self.config.bar.enabled && self.config.bar.own_start && self.start_popup.is_some();
        if want_own_start {
            let pins = self.start_pins();
            if let Some(start) = &mut self.start_popup {
                start.warm_up(pins);
            }
        }
        let want_alt_tab = self.config.bar.alt_tab_animation && self.alt_tab.is_some();
        let want_hook = want_win_num || want_own_start || want_alt_tab;
        if want_hook && pixel_shell::island_link::other_island_is_running() {
            if !self.other_island_hook_suppressed {
                pixel_shell::log::line(
                    "barra: hay otra isla abierta; no se instala el gancho de teclas (tecla Win, Win+número y Alt+Tab propio) para evitar conflictos",
                );
                self.other_island_hook_suppressed = true;
            }
            self.key_hook = None;
            self.win_hotkeys_registered = false;
            return;
        }
        self.other_island_hook_suppressed = false;
        if want_hook {
            if let Some(hook) = &self.key_hook {
                hook.update_flags(want_own_start, want_win_num, want_alt_tab);
            } else {
                self.key_hook = key_hook::KeyboardHook::install(
                    self.host_hwnd,
                    want_own_start,
                    want_win_num,
                    want_alt_tab,
                );
            }
        } else {
            self.key_hook = None;
        }
        self.win_hotkeys_registered = want_win_num;
    }

    /// What the keyboard hook asks of the own Alt+Tab.
    fn alt_tab_command(&mut self, command: pixel_core::alt_tab_keys::AltTabCommand) {
        use pixel_core::alt_tab_keys::AltTabCommand as Cmd;
        let Some(overlay) = self.alt_tab.as_mut() else {
            key_hook::alt_tab_fall_back_to_windows();
            return;
        };
        match command {
            Cmd::Open { backwards } => {
                let windows = pixel_shell::switcher::list();
                let monitor = pixel_shell::switcher::monitor();
                let style = match self.config.bar.alt_tab_style {
                    pixel_config::AltTabStyle::Ring => pixel_core::alt_tab::AltTabStyle::Ring,
                    pixel_config::AltTabStyle::Flip3d => pixel_core::alt_tab::AltTabStyle::Flip3d,
                    pixel_config::AltTabStyle::Fan => pixel_core::alt_tab::AltTabStyle::Fan,
                };
                let front =
                    pixel_shell::switcher::card_of(pixel_shell::tracker::foreground_window());
                // Asked by the switcher right before showing, and not in the keyboard
                // hook: the game may have taken the screen since the key was
                // pressed, and the shell, which answers, may be slow.
                let settling = self.screens_settling;
                let game_owns_screen = || {
                    if settling {
                        pixel_shell::tracker::foreground_is_fullscreen_app()
                    } else {
                        pixel_shell::tracker::foreground_is_exclusive_fullscreen()
                    }
                };
                let shown = monitor.is_some_and(|monitor| {
                    overlay.open(windows, style, monitor, front, backwards, game_owns_screen)
                });
                if !shown {
                    // Whatever fails, the user still gets an Alt+Tab. Ours goes
                    // away whole: a queued Commit must find nothing to choose.
                    overlay.hide();
                    key_hook::alt_tab_fall_back_to_windows();
                }
            }
            Cmd::Step(delta) => overlay.step(isize::from(delta)),
            Cmd::Cancel => overlay.cancel(),
            Cmd::Commit => {
                if let Some(hwnd) = overlay.commit() {
                    launcher::activate(&[hwnd]);
                }
            }
            Cmd::CloseSelected => {
                overlay.close_selected();
            }
        }
    }

    /// Clicks, hovering, the wheel and the animation timer of the switcher window.
    fn alt_tab_window_event(&mut self, msg: u32, value: usize) {
        let Some(overlay) = self.alt_tab.as_mut() else {
            return;
        };
        match msg {
            crate::alt_tab::MSG_TICK => {
                if let Some(hwnd) = overlay.tick() {
                    launcher::activate(&[hwnd]);
                    key_hook::alt_tab_session_ended();
                }
            }
            crate::alt_tab::MSG_HOVER => overlay.select(value),
            crate::alt_tab::MSG_WHEEL => overlay.step(if value == 0 { -1 } else { 1 }),
            crate::alt_tab::MSG_CLICK => {
                if value == usize::MAX {
                    overlay.cancel();
                } else {
                    overlay.select(value);
                    if let Some(hwnd) = overlay.commit() {
                        launcher::activate(&[hwnd]);
                    }
                }
                // Alt may still be down: its release is masked, nothing else commits.
                key_hook::alt_tab_session_ended();
            }
            _ => {}
        }
    }

    fn refresh_input_language(&mut self) -> bool {
        let next = if self.config.bar.enabled && self.config.bar.input_language {
            keyboard::active_indicator_code()
        } else {
            None
        };
        if next != self.input_language_code {
            self.input_language_code = next;
            true
        } else {
            false
        }
    }

    /// The bar the keyboard acts on (the Windows key, Win+number): the one on
    /// the screen of the window in front, else the one under the pointer, else
    /// the main one.
    fn active_surface_index(&self) -> Option<usize> {
        let fg = pixel_shell::tracker::foreground_window();
        // The desktop is one window across every screen: it is on none of them.
        let front = (fg != 0 && !pixel_shell::tracker::is_desktop(HWND(fg as *mut _)))
            .then(|| pixel_shell::tracker::screen_rect(fg))
            .flatten()
            .map(|(rect, _)| ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2));
        let mut cursor = POINT::default();
        // SAFETY: `cursor` is a valid output.
        let pointer = unsafe { GetCursorPos(&mut cursor) }
            .is_ok()
            .then_some((cursor.x, cursor.y));
        let screens: Vec<(RECT, bool)> = self
            .surfaces
            .iter()
            .map(|s| (s.monitor.screen, s.primary))
            .collect();
        keyboard_surface_index(front, pointer, &screens)
    }

    fn bar_edge_px_for_surface(surface: &BarSurface, pos: BarPosition) -> i32 {
        let dpi = surface.monitor.scale;
        match pos {
            BarPosition::Bottom => {
                surface.win_origin.y + (surface.layout.pill.y * dpi).round() as i32
            }
            BarPosition::Left => {
                surface.win_origin.x
                    + ((surface.layout.pill.x + surface.layout.pill.width) * dpi).round() as i32
            }
            BarPosition::Right => {
                surface.win_origin.x + (surface.layout.pill.x * dpi).round() as i32
            }
        }
    }

    fn unregister_all_hotkeys(&mut self) {
        hotkeys::unregister(self.host_hwnd.0 as isize, HOTKEY_EMERGENCY);
        for digit in 0..10 {
            hotkeys::unregister(self.host_hwnd.0 as isize, HOTKEY_WIN_BASE + digit);
        }
        self.key_hook = None;
        self.win_hotkeys_registered = false;
    }

    fn install_event_hooks(&mut self) {
        // No global NAMECHANGE, DESTROY or LOCATIONCHANGE hooks: idle CPU stays
        // at 0 ms. Maximize/restore/move of the foreground window is covered by
        // MINIMIZE*, MOVESIZEEND and a LOCATIONCHANGE hook limited to the
        // foreground window's process (`rehook_location`).
        let ranges = [
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
        ];
        for (min, max) in ranges {
            // SAFETY: Out-of-context WinEvent hook on this UI thread.
            let hook = unsafe {
                SetWinEventHook(
                    min,
                    max,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.0.is_null() {
                self.event_hooks.push(hook);
            }
        }
    }

    fn uninstall_event_hooks(&mut self) {
        for hook in self.event_hooks.drain(..) {
            // SAFETY: Unhooks handles created by `SetWinEventHook`.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        self.unhook_location();
    }

    fn unhook_location(&mut self) {
        if let Some(hook) = self.location_hook.take() {
            // SAFETY: Unhooks a handle created by `SetWinEventHook`.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        self.location_pid = 0;
    }

    /// Points the `LOCATIONCHANGE` hook at the process of the foreground window
    /// (`hwnd_raw`, or the current foreground when 0). Only that process can
    /// wake us up with location events; every foreground change re-hooks.
    fn rehook_location(&mut self, hwnd_raw: isize) {
        let fg = if hwnd_raw != 0 {
            hwnd_raw
        } else {
            pixel_shell::tracker::foreground_window()
        };
        let mut pid = 0u32;
        if fg != 0 {
            // SAFETY: Read-only query on a window handle (may be stale: pid stays 0).
            unsafe {
                GetWindowThreadProcessId(HWND(fg as *mut _), Some(&mut pid));
            }
        }
        // SAFETY: Plain process-id query.
        let own = unsafe { GetCurrentProcessId() };
        let target = location_hook_target(pid, own);
        if target.unwrap_or(0) == self.location_pid {
            return;
        }
        self.unhook_location();
        if let Some(pid) = target {
            // SAFETY: Out-of-context hook limited to one process on this UI thread.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    Some(win_event_proc),
                    pid,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.0.is_null() {
                self.location_hook = Some(hook);
                self.location_pid = pid;
            }
        }
    }

    fn apply_bar_enabled(&mut self) -> Result<()> {
        self.sync_win_number_hotkeys();
        let want_hide_win = self.config.bar.enabled || self.config.bar.hide_windows_taskbar;
        if self.config.bar.enabled {
            self.taskbar_attempts = 0;
            if !self.taskbar_taken {
                self.request_taskbar(false)?;
                let _ = taskband::claim(self.host_hwnd);
            }
            self.rebuild_or_give_back();
        } else {
            unsafe {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_FRAME);
                let _ = KillTimer(Some(self.host_hwnd), TIMER_TASKBAR_RETRY);
                let _ = KillTimer(Some(self.host_hwnd), TIMER_SWITCHER);
                let _ = KillTimer(Some(self.host_hwnd), TIMER_HOVER_WATCH);
            }
            self.hover_watch_active = false;
            self.frame_timer_active = false;
            self.switching = false;
            self.reset_interaction();
            self.surfaces.clear();
            self.edge_triggers.sync(&[]);
            if want_hide_win {
                self.taskbar_attempts = 0;
                if !self.taskbar_taken {
                    self.request_taskbar(false)?;
                }
            } else {
                if should_restore_taskbar(TaskbarRestoreMode::GiveBack, self.taskbar_taken) {
                    taskband::restore_after_exit();
                    taskbar::give_back();
                }
                self.taskbar_taken = false;
            }
        }
        self.sync_widget_timers();
        self.sync_extras();
        self.sync_side_autohide();
        Ok(())
    }

    /// With the island on a side and the option on, Windows' own taskbar retreats
    /// until the pointer touches the edge. Only while neither Pixel Isla's bar nor
    /// «Ocultar la barra de tareas» already owns the taskbar.
    fn sync_side_autohide(&mut self) {
        let island_on_a_side = matches!(
            self.config.island.position,
            pixel_config::IslandPosition::Left
                | pixel_config::IslandPosition::Right
                | pixel_config::IslandPosition::LeftEdge
                | pixel_config::IslandPosition::RightEdge
        );
        let owned = self.config.bar.enabled || self.config.bar.hide_windows_taskbar;
        let want = self.config.bar.auto_hide_on_side && island_on_a_side && !owned;
        if want && !self.side_autohide {
            self.side_autohide = pixel_shell::taskbar_side::engage();
        } else if !want && self.side_autohide {
            self.side_autohide = false;
            // When the bar or the hide option took the taskbar over, its own
            // take-over keeps the saved original; only give back otherwise.
            if !owned {
                taskbar::give_back();
            }
        }
    }

    /// Starts or stops the extra widgets' sources to match the settings.
    fn sync_extras(&mut self) {
        let on = self.config.bar.enabled;
        self.extras.sync(&self.config, on);
        self.update_song_timer();
        self.widgets_cache_valid = false;
    }

    fn current_track(&self) -> Option<media::Track> {
        self.media_watch.as_ref()?.snapshot()
    }

    /// The 1-second song tick runs only while the song widget is on and playing.
    fn update_song_timer(&mut self) {
        let playing = self.config.bar.enabled
            && self.config.bar.widgets.song
            && self.current_track().is_some_and(|t| t.playing);
        self.extras.set_song_playing(playing);
    }

    /// A source of the extra widgets reported a change.
    fn on_extras_message(&mut self, msg: u32) {
        if self.extras.on_message(msg) {
            self.widgets_cache_valid = false;
            let _ = self.refresh_all_surfaces();
        }
    }

    fn on_extras_timer(&mut self, id: usize) {
        if self.extras.on_timer(id) {
            self.widgets_cache_valid = false;
            let _ = self.refresh_all_surfaces();
        }
    }

    /// Runs what a click on the song widget asks of the player.
    fn run_media_command(&self, command: extras::MediaCommand) {
        let (Some(watch), Some(track)) = (&self.media_watch, self.current_track()) else {
            return;
        };
        let control = match command {
            extras::MediaCommand::Previous => media::Control::Previous,
            extras::MediaCommand::PlayPause => media::Control::PlayPause,
            extras::MediaCommand::Next => media::Control::Next,
            extras::MediaCommand::Seek(fraction) => {
                let Some(timeline) = track.timeline else {
                    return;
                };
                media::Control::Seek(timeline.duration.mul_f32(fraction.clamp(0.0, 1.0)))
            }
        };
        watch.send(&track, control);
    }

    /// Creates or removes the limits and weather timers according to current settings,
    /// surviving `reset_interaction()` and leaving zero timers when disabled.
    fn sync_widget_timers(&self) {
        self.sync_metal_timer();
        let (want_limits, want_weather) = desired_widget_timers(
            self.config.bar.enabled,
            self.config.bar.widgets.limits,
            self.config.bar.widgets.weather,
        );
        // SAFETY: Manages timers owned by our coordinator window.
        unsafe {
            if want_limits {
                let ms = self.usage_monitor.next_scheduled_ms();
                let _ = SetTimer(Some(self.host_hwnd), TIMER_USAGE_BAR, ms, None);
            } else {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_USAGE_BAR);
            }
            if want_weather && let Some(ms) = self.weather.next_delay_ms() {
                let _ = SetTimer(Some(self.host_hwnd), TIMER_WEATHER, ms, None);
            } else {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_WEATHER);
            }
        }
    }

    /// Explorer can block on taking over the taskbar, especially after it
    /// restarts. Coalesce notifications while the worker owns that request
    /// (adapted from Muelle `lifecycle.rs:554-607`).
    fn request_taskbar(&mut self, rebuild: bool) -> Result<()> {
        if self.taskbar_worker.is_some() {
            self.taskbar_retry |= rebuild;
            return Ok(());
        }
        let window = self.host_hwnd.0 as isize;
        self.taskbar_attempts = self.taskbar_attempts.saturating_add(1);
        self.taskbar_worker = Some(
            thread::Builder::new()
                .name("pixel-isla-taskbar".into())
                .spawn(move || {
                    let hidden = taskbar::take_over();
                    // SAFETY: Only a message with scalar data is sent to our UI.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(window as *mut _)),
                            MSG_TASKBAR_TAKEN,
                            WPARAM(usize::from(rebuild)),
                            LPARAM(isize::from(hidden)),
                        );
                    }
                })?,
        );
        Ok(())
    }

    fn on_taskbar_taken(&mut self, rebuild: bool, hidden: bool) -> Result<()> {
        self.taskbar_worker = None;
        self.taskbar_taken = merge_taskbar_taken(self.taskbar_taken, hidden);
        let want_hidden = self.config.bar.enabled || self.config.bar.hide_windows_taskbar;
        if !want_hidden || (self.config.bar.enabled && self.surfaces.is_empty()) {
            // The bar was turned off (Settings or Ctrl+Alt+Shift+B), or could
            // not be rebuilt, while the worker was still taking the taskbar over: that late take-over
            // must not leave the Windows taskbar hidden.
            self.taskbar_retry = false;
            if should_restore_taskbar(TaskbarRestoreMode::GiveBack, self.taskbar_taken) {
                taskband::restore_after_exit();
                taskbar::give_back();
            }
            self.taskbar_taken = false;
            return Ok(());
        }
        if std::mem::take(&mut self.taskbar_retry) {
            return self.request_taskbar(true);
        }
        if !hidden {
            if self.taskbar_attempts < TASKBAR_MAX_ATTEMPTS {
                // SAFETY: Retry timer on our own coordinator window.
                unsafe {
                    let _ = SetTimer(
                        Some(self.host_hwnd),
                        TIMER_TASKBAR_RETRY,
                        TASKBAR_RETRY_MS,
                        None,
                    );
                }
            } else {
                pixel_shell::log::line(
                    "barra de Windows pendiente tras 50 intentos; se reintentará al reiniciarse Explorer",
                );
            }
            return Ok(());
        }
        self.taskbar_attempts = 0;
        if rebuild {
            for surface in &mut self.surfaces {
                surface.appbar = None;
                surface.appbar = AppBar::register(surface.hwnd, MSG_APPBAR);
            }
        }
        self.refresh_all_surfaces()
    }

    fn disable_bar_emergency(&mut self) {
        pixel_shell::log::line(
            "atajo de emergencia Ctrl+Alt+Mayús+B: se devuelve la barra de Windows",
        );
        self.config.bar.enabled = false;
        self.config.bar.hide_windows_taskbar = false;
        let patch = serde_json::Map::from_iter([(
            "bar".into(),
            serde_json::json!({ "enabled": false, "hideWindowsTaskbar": false }),
        )]);
        let _ = pixel_config::update_preferences(&pixel_config::default_path(), patch);
        let _ = self.apply_bar_enabled();
    }

    /// Drops every transient interaction (previews, tooltip, menu, drag) so
    /// nothing stays on screen or captured when the surfaces go away.
    fn reset_interaction(&mut self) {
        // SAFETY: Kills timers owned by our coordinator window.
        unsafe {
            for timer in [TIMER_PREVIEW, TIMER_PREVIEW_HIDE, TIMER_TOOLTIP] {
                let _ = KillTimer(Some(self.host_hwnd), timer);
            }
        }
        self.cancel_hide();
        self.preview_trigger.cancel();
        self.tooltip_pending = None;
        if let Some(tooltip) = &mut self.tooltip {
            tooltip.hide();
        }
        if let Some(card) = &mut self.widget_card {
            card.hide();
        }
        self.widget_card_surface = None;
        self.just_closed_card = None;
        self.card_suppressed_kind = None;
        if let Some(menu) = &mut self.context_menu {
            menu.hide();
        }
        if let Some(start) = &mut self.start_popup {
            start.hide_now();
        }
        self.hide_grid_popups();
        self.menu_open = false;
        self.menu_surface = None;
        self.active_menu_target = None;
        if self.drag.take().is_some() {
            // SAFETY: Releases a mouse capture we may hold.
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
        self.preview_surface = None;
    }

    /// Rebuilds the bar; if it fails twice, the Windows taskbar comes back, so
    /// the user is never left without any bar.
    fn rebuild_or_give_back(&mut self) {
        for _ in 0..2 {
            let Err(error) = self.rebuild_surfaces() else {
                if self.config.bar.enabled && !self.taskbar_taken && self.taskbar_worker.is_none() {
                    // A previous failure had given the Windows taskbar back.
                    self.taskbar_attempts = 0;
                    let _ = self.request_taskbar(false);
                }
                return;
            };
            pixel_shell::log::line(&format!("no se pudo rehacer la barra: {error:#}"));
            recovery::graphics_error(&error);
        }
        self.surfaces.clear();
        self.edge_triggers.sync(&[]);
        taskband::restore_after_exit();
        taskbar::give_back();
        self.taskbar_taken = false;
    }

    /// Closes what the bar of `idx` had open when a game takes its screen.
    fn drop_popups_over_game(&mut self, idx: usize) {
        let surface = &mut self.surfaces[idx];
        surface.tracking_leave = false;
        surface.left_bar_at = None;
        // One still waiting to open has no screen of its own yet.
        self.cancel_pending_preview();
        if self.preview_surface == Some(idx) {
            self.hide_preview_now();
        }
        self.hide_tooltip();
        if self.overflow_surface == idx {
            self.hide_grid_popups();
        }
        if self.widget_card_surface == Some(idx) {
            self.close_widget_card();
        }
        if self.menu_surface == Some(idx) {
            if let Some(menu) = &mut self.context_menu {
                menu.hide();
            }
            self.menu_open = false;
            self.menu_surface = None;
            self.active_menu_target = None;
        }
    }

    /// The screens that get a bar, and which one is the main one.
    fn bar_screens(&self) -> Result<Vec<(Monitor, bool)>> {
        let primary = system::primary_monitor().context("no se pudo leer el monitor principal")?;
        Ok(if self.config.bar.all_screens {
            let rects = system::monitor_rects();
            let mut list: Vec<(Monitor, bool)> = Vec::new();
            for rect in rects {
                let center = POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                };
                if let Some(mon) = system::monitor_at(center) {
                    let is_primary = mon.screen == primary.screen;
                    list.push((mon, is_primary));
                }
            }
            if list.is_empty() {
                list.push((primary, true));
            }
            list
        } else {
            vec![(primary, true)]
        })
    }

    /// Windows announces a change of screens several times when a game starts,
    /// often without any change at all: then the bars stay as they are.
    fn on_display_changed(&mut self) {
        let same = self.bar_screens().is_ok_and(|now| {
            same_screens(self.surfaces.iter().map(|s| (&s.monitor, s.primary)), &now)
        });
        if same && !self.screens_settling {
            let _ = self.refresh_all_surfaces();
            self.services_follow_screens();
            return;
        }
        // Previews and menus go with their bar: one waiting to open would come
        // up over the game that is entering.
        self.reset_interaction();
        self.edge_triggers.sync(&[]);
        for surface in &mut self.surfaces {
            // SAFETY: Hides our own bar, now out of place, until it is made again.
            unsafe {
                let _ = ShowWindow(surface.hwnd, SW_HIDE);
            }
            surface.shown = false;
        }
        // SAFETY: One-shot timer on our own coordinator window; it starts over
        // with each change.
        if unsafe { SetTimer(Some(self.host_hwnd), TIMER_SCREENS, SCREENS_SETTLE_MS, None) } == 0 {
            self.rebuild_or_give_back();
            self.services_follow_screens();
        } else {
            self.screens_settling = true;
        }
    }

    /// Screens may have come or gone: the islands and the wallpaper follow.
    fn services_follow_screens(&mut self) {
        self.services.apply(&self.config);
        self.services.apply_snow(&self.gfx, &self.config.island);
    }

    fn on_screens_settled(&mut self) {
        // SAFETY: Kills our own one-shot timer.
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_SCREENS);
        }
        // Settings may have made the bars again meanwhile; the services still wait.
        if std::mem::take(&mut self.screens_settling) {
            self.rebuild_or_give_back();
        }
        self.services_follow_screens();
    }

    fn rebuild_surfaces(&mut self) -> Result<()> {
        self.screens_settling = false;
        self.reset_interaction();
        self.surfaces.clear();
        if !self.config.bar.enabled {
            self.edge_triggers.sync(&[]);
            return Ok(());
        }

        let monitors = self.bar_screens()?;
        for (index, (monitor, is_primary)) in monitors.into_iter().enumerate() {
            let surface = self.create_surface(index, monitor, is_primary)?;
            self.surfaces.push(surface);
        }
        self.refresh_all_surfaces_now()
    }

    fn create_surface(
        &mut self,
        index: usize,
        monitor: Monitor,
        primary: bool,
    ) -> Result<BarSurface> {
        // SAFETY: Creates our own borderless, click-receiving bar surface window.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                BAR_SURFACE_CLASS,
                w!("Pixel Isla Bar"),
                WS_POPUP,
                monitor.screen.left,
                monitor.screen.bottom - 100,
                100,
                100,
                None,
                None,
                Some(module.into()),
                None,
            )?
        };
        // Enable host backdrop brush for frosted glass on Windows 11.
        let use_backdrop = BOOL::from(true);
        // SAFETY: Standard DWM attribute on our own window.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const use_backdrop).cast(),
                size_of::<BOOL>() as u32,
            );
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (index + 1) as isize);
        }
        drop_target::enable_drop_files(hwnd);
        // SAFETY: `hwnd` lives on the compositor's UI thread.
        let target = unsafe {
            self.gfx
                .compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let scene = BarScene::new(&self.gfx)?;
        target.SetRoot(scene.root())?;

        let appbar = AppBar::register(hwnd, MSG_APPBAR);
        let screen_w = (monitor.screen.right - monitor.screen.left) as f32 / monitor.scale;
        let layout = layout_bar(self.bar_spec(screen_w, 0, primary, false), None, 0.0);

        Ok(BarSurface {
            monitor,
            primary,
            hwnd,
            _target: target,
            scene,
            appbar,
            layout,
            apps: Vec::new(),
            win_origin: POINT {
                x: monitor.screen.left,
                y: monitor.screen.bottom - 100,
            },
            pointer_x: None,
            pointer_target_x: None,
            hovered: None,
            pressed_app: None,
            preview_selected_app: None,
            hover_anim: EaseAnim::at(0.0),
            slide_anim: EaseAnim::at(1.0),
            hidden_by_maximized: false,
            under_fullscreen: false,
            revealed_from_edge: false,
            tracking_leave: false,
            left_bar_at: None,
            dirty: Dirty::Clean,
            placed: None,
            shown: false,
        })
    }

    fn bar_limits_count(&self) -> usize {
        if !self.config.bar.widgets.limits {
            return 0;
        }
        BAR_LIMIT_PROVIDERS
            .iter()
            .filter(|&&p| self.usage_active.has(p))
            .count()
    }

    fn build_limits_data(&self) -> BarLimitsData {
        let snap = self.usage_monitor.snapshot();
        build_bar_limits_data(&snap, self.usage_active, chrono::Local::now())
    }

    fn build_weather_data(&self) -> Option<BarWeatherData> {
        self.config.bar.widgets.weather.then(|| BarWeatherData {
            forecast: self.weather.forecast().cloned(),
            city_configured: self.weather.city_configured(),
            loading: self.weather.is_loading(),
            fahrenheit: self.config.island.widgets.weather_fahrenheit,
        })
    }

    fn build_render_webs(&mut self) -> Vec<BarRenderWeb> {
        self.config
            .bar
            .widgets
            .webs
            .iter()
            .map(|w| BarRenderWeb {
                name: w.name.clone(),
                url: w.url.clone(),
                icon: self.web_icons.get_or_fetch(&w.url),
            })
            .collect()
    }

    fn bar_spec(
        &self,
        screen_width: f32,
        app_count: usize,
        _primary: bool,
        has_music: bool,
    ) -> BarSpec {
        let minimal = self.config.bar.minimal;
        let show_right = !minimal;
        BarSpec {
            shape: match self.config.bar.style {
                BarStyle::Floating => BarShape::Floating,
                BarStyle::Notch => BarShape::Notch,
            },
            scale_percent: self.config.bar.scale,
            magnify_percent: self.config.bar.magnify,
            magnify_enabled: self.config.bar.magnify_enabled,
            position: self.config.bar.position,
            screen_width,
            app_count,
            web_count: if show_right {
                self.config.bar.widgets.webs.len()
            } else {
                0
            },
            show_right_zone: show_right,
            has_music: show_right
                && self.config.bar.show_music
                && !self.config.bar.widgets.song
                && has_music,
            limits_count: if show_right {
                self.bar_limits_count()
            } else {
                0
            },
            show_weather: show_right && self.config.bar.widgets.weather,
            tray_icon_count: if show_right {
                self.tray_on_bar.len()
            } else {
                0
            },
            show_input_language: show_right
                && self.config.bar.input_language
                && self.input_language_code.is_some(),
            show_quick: show_right && self.config.bar.show_quick,
            show_clock: show_right && self.config.bar.show_clock,
            show_bell: show_right && self.config.bar.show_bell,
            show_tray_chevron: show_right
                && (!self.config.bar.all_tray_icons || !self.tray_overflow.is_empty()),
            extras: if show_right {
                extras::slot_widths(&self.cached_extras)
            } else {
                [0.0; pixel_core::bar::MAX_EXTRAS]
            },
        }
    }

    fn slide_ms(&self, base_ms: f32) -> f32 {
        match self.config.bar.slide_speed {
            BarSlideSpeed::Slow => base_ms * 1.5,
            BarSlideSpeed::Normal => base_ms,
            BarSlideSpeed::Fast => base_ms * 0.6,
            BarSlideSpeed::Off => 0.0,
        }
    }

    fn current_media(&self) -> Option<BarRenderMedia> {
        let track = self.media_watch.as_ref()?.snapshot()?;
        Some(BarRenderMedia {
            cover: media::artwork_arc(&track),
            playing: track.playing,
        })
    }

    fn sync_windows(&mut self) {
        let prev_count = self.windows.len();
        self.windows = self.tracker.list();
        self.roster
            .sync(self.windows.iter().map(|w| w.app_id.as_str()));
        if self.windows.len() != prev_count
            && let Some(watch) = &self.tray_watch
        {
            watch.request_refresh();
        }
        self.move_launched_window();
        let live_hwnds: Vec<isize> = self.windows.iter().map(|w| w.hwnd).collect();
        self.attention.retain(|hwnd| live_hwnds.contains(&hwnd));
        // By handle and not by the list: an app may report before it is listed.
        // SAFETY: Read-only check of a window handle.
        self.progress
            .retain(|hwnd| unsafe { IsWindow(Some(HWND(hwnd as *mut _))) }.as_bool());
        let fg = pixel_shell::tracker::foreground_window();
        if fg != 0 {
            self.attention.acknowledge(fg);
        }
    }

    /// Remembers that `app_id` was started from the bar on `surface_idx`, so its
    /// first new window can be moved onto that bar's screen.
    fn note_launch(&mut self, surface_idx: usize, app_id: &str) {
        if self.surfaces.len() < 2 {
            return;
        }
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        self.pending_launch = Some(PendingLaunch {
            app_id: app_id.to_owned(),
            screen: surface.monitor.screen,
            work: monitor_work_rect(&surface.monitor),
            existing: self.windows.iter().map(|w| w.hwnd).collect(),
            at: Instant::now(),
        });
    }

    /// Moves the first new window of a just-launched app onto the screen of the
    /// bar it was started from.
    fn move_launched_window(&mut self) {
        let Some(pending) = &self.pending_launch else {
            return;
        };
        if pending.at.elapsed() > LAUNCH_MOVE_WINDOW {
            self.pending_launch = None;
            return;
        }
        let new_window = self
            .windows
            .iter()
            .find(|w| w.app_id == pending.app_id && !pending.existing.contains(&w.hwnd))
            .map(|w| w.hwnd);
        if let Some(hwnd) = new_window {
            pixel_shell::window_move::move_to_screen_work(
                hwnd,
                pending.screen,
                pending.work,
                false,
            );
            self.pending_launch = None;
        }
    }

    fn on_tray_updated(&mut self) {
        let Some(watch) = &self.tray_watch else {
            return;
        };
        let all = watch.snapshot();
        let (on_bar, overflow) = tray::partition_tray_icons(&all, self.config.bar.all_tray_icons);
        self.tray_on_bar = on_bar;
        self.tray_overflow = overflow;
        if let Some(popup) = &mut self.tray_popup
            && popup.is_open()
        {
            popup.update_icons(&self.gfx, self.tray_overflow.clone());
        }
        let _ = self.refresh_all_surfaces();
    }

    fn filters_apps_for_monitor(&self, monitor: &Monitor) -> bool {
        self.surfaces.len() > 1
            && match self.config.bar.apps_mode {
                BarAppsMode::OwnScreen => self.config.bar.apps_per_screen,
                // Follows Windows' own «Show taskbar apps on» setting.
                BarAppsMode::Windows => {
                    let is_main = self
                        .surfaces
                        .iter()
                        .find(|s| s.monitor.screen == monitor.screen)
                        .is_none_or(|s| s.primary);
                    pixel_shell::taskbar_mode::read().filters_by_screen(is_main)
                }
                BarAppsMode::All => false,
            }
    }

    fn apps_for_monitor(&mut self, monitor: &Monitor) -> Vec<BarRenderApp> {
        let mut fg = pixel_shell::tracker::foreground_window();
        if !self.windows.iter().any(|w| w.hwnd == fg) {
            // With a dialog in front, its app is the active one.
            fg = pixel_shell::tracker::root_owner(fg);
        }
        let filter_screen = self.filters_apps_for_monitor(monitor);
        let active_app: Option<String> =
            active_app_for_monitor(&self.windows, fg, filter_screen, |hwnd| {
                window_on_monitor(hwnd, monitor.screen)
            })
            .map(str::to_owned);
        let items: Vec<(String, bool)> = self
            .roster
            .apps()
            .into_iter()
            .filter_map(|item| {
                let id = item.id;
                if filter_screen && !self.roster.is_pinned(&id) {
                    let on_screen = self
                        .windows
                        .iter()
                        .any(|w| w.app_id == id && window_on_monitor(w.hwnd, monitor.screen));
                    if !on_screen {
                        return None;
                    }
                }
                let running = if filter_screen {
                    self.windows
                        .iter()
                        .any(|w| w.app_id == id && window_on_monitor(w.hwnd, monitor.screen))
                } else {
                    item.running
                };
                Some((id, running))
            })
            .collect();

        items
            .into_iter()
            .map(|(id, running)| {
                let icon = self.cached_icon(&id);
                let label = app_label(&id);
                let active = active_app.as_deref() == Some(id.as_str());
                let attention = self
                    .windows
                    .iter()
                    .any(|w| w.app_id == id && self.attention.contains(w.hwnd));
                let progress = self.progress.of(self
                    .windows
                    .iter()
                    .filter(|w| w.app_id == id)
                    .map(|w| w.hwnd));
                BarRenderApp {
                    id,
                    label,
                    icon,
                    running,
                    active,
                    attention,
                    progress,
                }
            })
            .collect()
    }

    fn cached_icon(&mut self, id: &str) -> Option<Arc<IconImage>> {
        if let Some(cached) = self.icons.get(id) {
            return Some(Arc::clone(cached));
        }
        // Do not block the UI thread; queue background loading and allow retry
        // after `ICON_RETRY_DELAY` instead of caching `None` forever (M3).
        let can_try = !self.icon_loading.contains(id)
            && self
                .icon_failed_at
                .get(id)
                .is_none_or(|t| t.elapsed() >= ICON_RETRY_DELAY);
        if can_try && let Some(tx) = &self.icon_tx {
            self.icon_loading.insert(id.to_owned());
            let _ = tx.send(id.to_owned());
        }
        None
    }

    fn drain_loaded_icons(&mut self) {
        let mut any_loaded = false;
        while let Ok((id, loaded)) = self.icon_rx.try_recv() {
            self.icon_loading.remove(&id);
            match loaded {
                Some(image) => {
                    self.icon_failed_at.remove(&id);
                    self.icons.insert(id, Arc::new(image));
                    any_loaded = true;
                }
                None => {
                    self.icon_failed_at.insert(id, Instant::now());
                }
            }
        }
        if any_loaded {
            let _ = self.refresh_all_surfaces();
        }
    }

    /// Asks for a full refresh of every surface on the next frame. Bursts of
    /// events (foreground, status, media, icons...) collapse into one refresh.
    fn refresh_all_surfaces(&mut self) -> Result<()> {
        for surface in &mut self.surfaces {
            surface.dirty = surface.dirty.max(Dirty::Full);
        }
        self.request_frame();
        Ok(())
    }

    /// Full refresh of every surface right now (surface creation).
    fn refresh_all_surfaces_now(&mut self) -> Result<()> {
        self.widgets_cache_valid = false;
        let count = self.surfaces.len();
        for idx in 0..count {
            self.surfaces[idx].dirty = Dirty::Clean;
            self.refresh_surface(idx, true)?;
        }
        self.sync_edge_triggers();
        Ok(())
    }

    fn mark_dirty(&mut self, idx: usize, kind: Dirty) {
        if let Some(surface) = self.surfaces.get_mut(idx) {
            surface.dirty = surface.dirty.max(kind);
        }
    }

    /// Schedules the refresh of dirty surfaces on the next frame. While the
    /// animation timer runs, its tick does it instead.
    fn request_frame(&mut self) {
        if self.anim_timer_active || self.frame_timer_active {
            return;
        }
        self.frame_timer_active = true;
        // SAFETY: One-shot ~frame timer on our own coordinator window.
        unsafe {
            let _ = SetTimer(Some(self.host_hwnd), TIMER_FRAME, FRAME_MS, None);
        }
    }

    fn on_frame_timer(&mut self) {
        // SAFETY: Kills our own one-shot timer.
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_FRAME);
        }
        self.frame_timer_active = false;
        self.flush_dirty();
    }

    /// Refreshes every surface marked dirty, once.
    fn flush_dirty(&mut self) {
        if self.screens_settling {
            // The bars are made again, and refreshed, once the screens settle.
            return;
        }
        let mut any_full = false;
        for idx in 0..self.surfaces.len() {
            match std::mem::take(&mut self.surfaces[idx].dirty) {
                Dirty::Clean => {}
                Dirty::Fast => {
                    let _ = self.refresh_surface(idx, false);
                }
                Dirty::Full => {
                    any_full = true;
                    let _ = self.refresh_surface(idx, true);
                }
            }
        }
        if any_full {
            self.sync_edge_triggers();
            self.rescue_lost_hide();
        }
    }

    /// Keeps one invisible edge strip per screen whose bar is hidden and not
    /// currently revealed (see `edge_watch`); none otherwise. Never over a game:
    /// its camera pans at the edge, and a right click there would open our menu.
    fn sync_edge_triggers(&mut self) {
        if self.screens_settling {
            // An animation frame gets here too: no strips until the bars are back.
            self.edge_triggers.sync(&[]);
            return;
        }
        let wanted: Vec<(RECT, BarPosition)> = self
            .surfaces
            .iter()
            .filter(|s| {
                wants_edge_strip(
                    s.hidden_by_maximized,
                    s.revealed_from_edge,
                    s.under_fullscreen,
                )
            })
            .map(|s| (s.monitor.screen, self.config.bar.position))
            .collect();
        self.edge_triggers.sync(&wanted);
    }

    /// Whether `idx` comes up, or stays up, even though it would hide: Alt+Tab, or
    /// the menu / active preview / widget card that this very surface opened.
    fn surface_brought_up(&self, idx: usize) -> bool {
        let preview_active = self
            .preview
            .as_ref()
            .is_some_and(|p| p.is_visible() && !p.is_fading_out());
        let card_open = self
            .widget_card
            .as_ref()
            .is_some_and(WidgetCardPopup::is_open);
        surface_pinned_up(
            idx,
            self.switching,
            self.menu_open,
            self.menu_surface,
            preview_active,
            self.preview_surface,
            card_open,
            self.widget_card_surface,
        )
    }

    /// Whether `idx`, already up, must not hide yet. Start and the tray panels hold
    /// the bar they opened from, but do not bring a hidden one back.
    fn surface_kept_up(&self, idx: usize) -> bool {
        let panel_open = self
            .start_popup
            .as_ref()
            .is_some_and(OwnStartPopup::is_open)
            || [&self.tray_popup, &self.overflow_popup]
                .into_iter()
                .flatten()
                .any(TrayOverflowPopup::is_open);
        (panel_open && self.panel_surface == Some(idx)) || self.surface_brought_up(idx)
    }

    fn ensure_anim_timer(&mut self) {
        if !self.anim_timer_active {
            self.last_anim_tick = Instant::now();
            self.anim_timer_active = true;
            // SAFETY: ~60 fps animation timer on our own coordinator window; killed when settled.
            // 10 ms avoids Windows' 15.6 ms timer quantization rounding 16 ms up to 31.25 ms (~32 fps).
            unsafe {
                let _ = SetTimer(Some(self.host_hwnd), TIMER_ANIM, 10, None);
            }
        }
    }

    /// Recomputes layout and repaints a surface. When `full_sync` is `false`
    /// (pointer move and 16 ms dock/slide animation frames), skips `EnumWindows`
    /// maximized checks and reuses the already-built app list for 0-churn hover.
    fn refresh_surface(&mut self, idx: usize, full_sync: bool) -> Result<()> {
        if self.screens_settling {
            // These bars belong to screens that are no longer like that.
            return Ok(());
        }
        diag::refresh(full_sync);
        let monitor = self.surfaces[idx].monitor;
        let primary = self.surfaces[idx].primary;
        let apps = if full_sync {
            self.apps_for_monitor(&monitor)
        } else {
            self.surfaces[idx].apps.clone()
        };
        // One snapshot of the media per refresh (the cover is an `Arc`), shared
        // across every bar surface (primary and secondary).
        let media = self.current_media();
        if !self.widgets_cache_valid {
            let track = if self.config.bar.widgets.song {
                self.current_track()
            } else {
                None
            };
            self.cached_extras = self.extras.faces(&self.config, track.as_ref());
            self.cached_webs = self.build_render_webs();
            self.cached_limits = if self.config.bar.widgets.limits {
                self.build_limits_data()
            } else {
                BarLimitsData::default()
            };
            self.cached_weather = self.build_weather_data();
            self.widgets_cache_valid = true;
        }
        // Length of the screen along the bar: its width, or its height for a column.
        let screen_len = match self.config.bar.position {
            BarPosition::Bottom => monitor.screen.right - monitor.screen.left,
            BarPosition::Left | BarPosition::Right => monitor.screen.bottom - monitor.screen.top,
        } as f32
            / monitor.scale;
        let spec = self.bar_spec(screen_len, apps.len(), primary, media.is_some());
        let pointer_x = self.surfaces[idx].pointer_x;
        let hover_strength = self.surfaces[idx].hover_anim.value;
        let mut layout = layout_bar(spec, pointer_x, hover_strength);
        // When a context menu is open on this surface, swell the bar pill right
        // beneath it so the menu is visually born out of the bar.
        if self.menu_open
            && self.menu_surface == Some(idx)
            && let Some(anchor_x) = self.menu_anchor_x_dip
        {
            // `anchor_x` is the menu's position along the bar; a column is judged on
            // the horizontal layout it was turned from.
            let along_pill = layout.horizontal().pill;
            let clamped_cx = anchor_x.clamp(
                along_pill.x + layout.metrics.radius,
                (along_pill.x + along_pill.width - layout.metrics.radius).max(along_pill.x),
            );
            layout.set_bulge(Some(pixel_core::bar::PillBulge {
                center_x: clamped_cx,
                height: BASE_BULGE_HEIGHT * layout.metrics.scale,
                half_width: 110.0 * layout.metrics.scale,
            }));
        }

        if full_sync {
            let was_hidden = self.surfaces[idx].hidden_by_maximized;
            let under_fullscreen =
                pixel_shell::tracker::screen_is_covered_by_fullscreen(monitor.screen);
            let was_under =
                std::mem::replace(&mut self.surfaces[idx].under_fullscreen, under_fullscreen);
            // A game hides the bar whatever the settings say.
            let now_hidden = under_fullscreen
                || self.config.bar.hide_when_idle
                || (self.config.bar.hide_over_maximized
                    && pixel_shell::cover::front_window_fills_height(monitor.screen));
            // A bar just made has nothing to slide away: it is born hidden.
            let newborn = self.surfaces[idx].placed.is_none();
            self.surfaces[idx].hidden_by_maximized = now_hidden;
            if under_fullscreen {
                // Gone at once, without the slide: a window of ours moving over a
                // game in exclusive full screen makes Windows throw the game out.
                let surface = &mut self.surfaces[idx];
                surface.revealed_from_edge = false;
                surface.slide_anim.set_immediate(0.0);
                if !was_under {
                    self.drop_popups_over_game(idx);
                }
            } else if !now_hidden {
                self.surfaces[idx].revealed_from_edge = false;
                if was_hidden {
                    let ms = self.slide_ms(SHOW_SLIDE_MS);
                    self.surfaces[idx].slide_anim.animate_to(1.0, ms);
                    self.ensure_anim_timer();
                } else {
                    self.surfaces[idx].slide_anim.set_immediate(1.0);
                }
            } else if !was_hidden {
                let keep_visible = self.surfaces[idx].tracking_leave || self.surface_kept_up(idx);
                if keep_visible {
                    self.surfaces[idx].revealed_from_edge = true;
                } else if newborn {
                    self.surfaces[idx].slide_anim.set_immediate(0.0);
                } else {
                    // Active window maximized: slide down immediately in ~100 ms.
                    let ms = self.slide_ms(HIDE_MAXIMIZE_SLIDE_MS);
                    self.surfaces[idx].slide_anim.animate_to(0.0, ms);
                    self.ensure_anim_timer();
                }
            }
        }
        // Only this surface's own menu / preview (or Alt+Tab) keep it raised:
        // a menu on another screen never lifts this one. Over a game, nothing does.
        let want_visible = bar_wanted(
            self.surfaces[idx].under_fullscreen,
            self.surfaces[idx].hidden_by_maximized,
            self.surfaces[idx].revealed_from_edge || self.surface_brought_up(idx),
        );
        if want_visible && self.surfaces[idx].hidden_by_maximized {
            // Only a revealed bar is hidden again once nothing holds it up.
            self.surfaces[idx].revealed_from_edge = true;
        }
        if want_visible && self.surfaces[idx].slide_anim.target < 0.5 {
            let ms = self.slide_ms(SHOW_SLIDE_MS);
            self.surfaces[idx].slide_anim.animate_to(1.0, ms);
            self.ensure_anim_timer();
        }
        let slide_progress = self.surfaces[idx].slide_anim.value.clamp(0.0, 1.0);
        let should_hide =
            !want_visible && slide_progress <= 0.001 && self.surfaces[idx].slide_anim.is_settled();

        let selected_app = self.surfaces[idx]
            .pressed_app
            .or(self.surfaces[idx].preview_selected_app);
        let webs = self.cached_webs.clone();
        let limits = self.cached_limits.clone();
        let weather = self.cached_weather.clone();
        let battery_percent = if self.config.bar.battery_percent {
            let b = pixel_shell::battery::read_battery();
            b.has_battery.then_some(b.percent)
        } else {
            None
        };
        let state = BarRenderState {
            pointer: pointer_x,
            style: self.config.bar.style,
            background: self.config.bar.background,
            apps,
            webs,
            media,
            limits,
            weather,
            extras: self.cached_extras.clone(),
            network: self.network,
            volume: self.volume,
            tray_icons: self.tray_on_bar.clone(),
            input_language: if self.config.bar.input_language {
                self.input_language_code.clone()
            } else {
                None
            },
            battery_percent,
            time_text: self.time_text.clone(),
            date_text: self.date_text.clone(),
            selected_app,
        };

        let w_px = (layout.window_width * monitor.scale).ceil() as i32;
        let h_px = (layout.window_height * monitor.scale).ceil() as i32;
        let slide_drop_px =
            ((1.0 - slide_progress) * (layout.reserved_height() + 4.0) * monitor.scale).round()
                as i32;
        let (x_px, y_px) =
            bar_window_origin(layout.position, monitor.screen, (w_px, h_px), slide_drop_px);

        let surface = &mut self.surfaces[idx];
        if full_sync {
            surface.apps.clone_from(&state.apps);
            if idx == self.overflow_surface
                && let Some(panel) = &mut self.overflow_popup
            {
                let hidden = state.apps.get(layout.apps.len()..).unwrap_or_default();
                panel.update_apps(&self.gfx, hidden);
            }
        }
        surface.layout = layout.clone();
        surface.win_origin = POINT { x: x_px, y: y_px };
        surface
            .scene
            .render(&self.gfx, &layout, &state, monitor.scale, true)?;

        // Update AppBar reservation only during full syncs.
        if full_sync && let Some(appbar) = &mut surface.appbar {
            if self.config.bar.hide_over_maximized {
                appbar.clear_reservation(MSG_APPBAR);
            } else if !surface.under_fullscreen {
                // Never with a game in front: Windows would rearrange its screen.
                let reserve = (layout.reserved_height() * monitor.scale).ceil() as i32;
                if reserve > 0 {
                    let edge = match layout.position {
                        BarPosition::Bottom => Edge::Bottom,
                        BarPosition::Left => Edge::Left,
                        BarPosition::Right => Edge::Right,
                    };
                    appbar.reserve(edge, monitor.screen, reserve);
                }
            }
        }

        // Reposition only when the rectangle changed; a full refresh just
        // re-asserts the topmost order without moving anything. A bar that is
        // going away, or already gone, is never placed: that would raise it.
        let rect = (x_px, y_px, w_px, h_px);
        let show = !should_hide;
        // SAFETY: Positions and shows our own bar surface window.
        unsafe {
            if show && surface.placed != Some(rect) {
                let _ = SetWindowPos(
                    surface.hwnd,
                    Some(HWND_TOPMOST),
                    x_px,
                    y_px,
                    w_px,
                    h_px,
                    SWP_NOACTIVATE,
                );
                surface.placed = Some(rect);
            } else if full_sync && show {
                let _ = SetWindowPos(
                    surface.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            if surface.shown != show {
                let _ = ShowWindow(surface.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                surface.shown = show;
                // A hidden window gets no leave: it comes back (or went away) at
                // rest, never with a stale magnification or hover.
                surface.hover_anim.set_immediate(0.0);
                surface.pointer_x = None;
                surface.pointer_target_x = None;
                surface.hovered = None;
                surface.tracking_leave = false;
            }
        }
        Ok(())
    }

    fn reload_config(&mut self) -> Result<()> {
        let Ok(Some(saved)) = pixel_config::load(&pixel_config::default_path()) else {
            return Ok(());
        };
        let mut merged = saved;
        merged.pinned = self.roster.pinned().to_vec();
        merged.taskbar_pins.clone_from(&self.config.taskbar_pins);

        if merged.language != self.config.language {
            strings::set_language(merged.language);
            if let Some(start) = &mut self.start_popup {
                start.invalidate_index();
            }
        }
        if let Some(island) = &self.island
            && merged.island != self.config.island
        {
            let _ = island.apply(&merged.island);
        }

        let bar_changed = merged.bar != self.config.bar;
        let theme_changed = merged.island.surface != self.config.island.surface
            || merged.island.accent != self.config.island.accent;
        let screens_changed = merged.bar.all_screens != self.config.bar.all_screens
            || merged.bar.enabled != self.config.bar.enabled;
        let (weather_on, weather_place) = weather::inputs(&merged);
        let weather_changed = self.weather.configure(weather_on, &weather_place);
        let site_logo = wants_site_logo(&merged);
        let site_logo_changed = site_logo != wants_site_logo(&self.config);
        self.config = merged;
        if site_logo_changed {
            media_site::set_enabled(site_logo);
            if let Some(watch) = &self.media_watch {
                watch.refresh();
            }
        }
        (self.time_text, self.date_text) = current_clock(self.config.bar.position);
        self.services.apply(&self.config);
        self.services.apply_snow(&self.gfx, &self.config.island);
        self.widgets_cache_valid = false;
        self.sync_extras();
        self.sync_side_autohide();
        let lang_changed = self.refresh_input_language();
        if self.config.bar.enabled && self.config.bar.widgets.weather {
            self.weather.request_if_due();
        }
        if self.config.bar.enabled && self.config.bar.widgets.limits {
            self.usage_active = usage::active_providers();
            self.usage_monitor.refresh(Refresh::Reveal);
        }

        if screens_changed {
            self.apply_bar_enabled()?;
        } else {
            self.sync_widget_timers();
            if bar_changed || theme_changed || weather_changed || lang_changed {
                self.sync_win_number_hotkeys();
                self.refresh_all_surfaces()?;
                self.refresh_open_widget_card();
            }
        }
        Ok(())
    }

    /// Runs the timer of the liquid metal, or of the Christmas lights, only while the
    /// theme has it.
    fn sync_metal_timer(&self) {
        // SAFETY: Arms or stops a timer of our own window.
        unsafe {
            let twinkles = crate::gfx::is_christmas();
            if crate::gfx::metal_flows() || twinkles {
                let ms = if twinkles {
                    crate::gfx::TWINKLE_MS
                } else {
                    METAL_MS
                };
                let _ = SetTimer(Some(self.host_hwnd), TIMER_METAL, ms, None);
            } else {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_METAL);
            }
        }
    }

    /// The metal moved: repaint what shows it, and nothing that is out of sight.
    fn on_metal_tick(&mut self) {
        let twinkles = crate::gfx::is_christmas();
        if !crate::gfx::metal_flows() && !twinkles {
            self.sync_metal_timer();
            return;
        }
        for idx in 0..self.surfaces.len() {
            if self.surfaces[idx].slide_anim.value > 0.0 && !self.surfaces[idx].under_fullscreen {
                let _ = self.refresh_surface(idx, false);
            }
        }
        if twinkles {
            // Only the bar has lights.
            return;
        }
        let gfx = &self.gfx;
        if let Some(start) = &mut self.start_popup {
            let _ = start.repaint(gfx);
        }
        if let Some(menu) = &mut self.context_menu {
            let _ = menu.repaint(gfx);
        }
        if let Some(preview) = &mut self.preview
            && preview.is_visible()
        {
            let _ = preview.repaint_chrome(gfx);
        }
        for tray in [&mut self.tray_popup, &mut self.overflow_popup] {
            if let Some(tray) = tray
                && tray.is_open()
            {
                let _ = tray.repaint(gfx);
            }
        }
    }

    fn schedule_clock_timer(&self) {
        let ms = ms_until_next_minute();
        // SAFETY: Sets a one-shot timer aligned to the next minute boundary.
        unsafe {
            let _ = SetTimer(Some(self.host_hwnd), TIMER_CLOCK, ms, None);
        }
    }

    fn on_clock_tick(&mut self) {
        let (t, d) = current_clock(self.config.bar.position);
        let changed = t != self.time_text || d != self.date_text;
        self.time_text = t;
        self.date_text = d;
        self.schedule_clock_timer();
        if changed {
            let _ = self.refresh_all_surfaces();
        }
    }

    fn on_status_changed(&mut self) {
        let (network, volume) = (self.network, self.volume);
        self.network = status::network();
        if let Some(audio) = &mut self.audio_watch
            && let Some(vol) = audio.volume()
        {
            self.volume = vol;
        }
        // Network notifications are frequent: repaint only when something shown changed.
        if self.network != network || self.volume != volume {
            let _ = self.refresh_all_surfaces();
        }
    }

    fn on_left_down(&mut self, surface_idx: usize, x_px: i32, y_px: i32) {
        self.cancel_pending_preview();
        self.hide_tooltip();
        // Record on button-down if a card was open (or just closed by the mouse hook
        // on this same press) so holding >250 ms before release never reopens it.
        let open_card = self
            .widget_card
            .as_ref()
            .and_then(WidgetCardPopup::open_kind);
        let recent_closed = self
            .just_closed_card
            .take()
            .filter(|(_, at)| at.elapsed() < Duration::from_millis(250))
            .map(|(k, _)| k);
        self.card_suppressed_kind = open_card.or(recent_closed);
        // Same for the own Start: the mouse hook closes it on this very press, so
        // the click on its button must not open it again.
        self.start_open_at_press = press_found_start_open(
            self.start_popup
                .as_ref()
                .is_some_and(OwnStartPopup::is_open),
            self.start_closed_at.take().map(|at| at.elapsed()),
        );
        let Some(surface) = self.surfaces.get_mut(surface_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let hit = surface
            .layout
            .hit_test(x_px as f32 / dpi, y_px as f32 / dpi);
        if let Some(BarHit::App(app_idx)) = hit
            && let Some(app) = surface.apps.get(app_idx)
        {
            // Freeze dock while pressed and draw the `#282829` highlight box.
            surface.pressed_app = Some(app_idx);
            let hwnd = surface.hwnd;
            let app_id = app.id.clone();
            self.drag = Some(drag::DragState {
                surface_idx,
                app_id,
                press_at: POINT { x: x_px, y: y_px },
                active: false,
                changed: false,
                outside_to_unpin: false,
            });
            // SAFETY: Captures mouse for our own bar surface window during drag.
            unsafe {
                SetCapture(hwnd);
            }
            let _ = self.refresh_surface(surface_idx, false);
        }
    }

    fn on_pointer_move(&mut self, surface_idx: usize, x_px: i32, y_px: i32) {
        if let Some(drag) = &mut self.drag
            && drag.surface_idx == surface_idx
        {
            if !drag.active {
                // SAFETY: Read-only system metric query.
                let threshold = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(4);
                if (x_px - drag.press_at.x).abs() > threshold
                    || (y_px - drag.press_at.y).abs() > threshold
                {
                    drag.active = true;
                    // A drag never opens (or keeps) a preview.
                    if self.preview_trigger.cancel() {
                        // SAFETY: Kills our own timer.
                        unsafe {
                            let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW);
                        }
                    }
                    if let Some(preview) = &mut self.preview {
                        preview.hide();
                    }
                }
            }
            if drag.active {
                let dragged_id = drag.app_id.clone();
                if let Some(surface) = self.surfaces.get(surface_idx) {
                    let dpi = surface.monitor.scale;
                    let inner_edge_px = (surface.layout.inner_edge() * dpi).round() as i32;
                    let in_unpin = self.roster.is_pinned(&dragged_id)
                        && drag::is_drag_unpin_zone(
                            surface.layout.position,
                            (x_px, y_px),
                            inner_edge_px,
                            dpi,
                        );
                    drag.outside_to_unpin = in_unpin;
                    if in_unpin {
                        return;
                    }
                    let along_dip = surface.layout.along(x_px as f32, y_px as f32) / dpi;
                    let ids: Vec<String> = surface.apps.iter().map(|a| a.id.clone()).collect();
                    let action = drag::plan_drag_move(
                        &self.roster,
                        &surface.layout,
                        &ids,
                        &dragged_id,
                        along_dip,
                    );
                    let mutated = match action {
                        drag::DragAction::None => false,
                        drag::DragAction::PinBefore(before) => {
                            self.roster.pin_before(&dragged_id, before.as_deref());
                            true
                        }
                        drag::DragAction::MoveRunningBefore(before) => self
                            .roster
                            .move_running_before(&dragged_id, before.as_deref()),
                    };
                    if mutated {
                        if let Some(d) = &mut self.drag {
                            d.changed = true;
                        }
                        let _ = self.refresh_all_surfaces();
                    }
                }
                return;
            }
            // While an icon is held down (before drag threshold), keep the dock frozen.
            return;
        }
        // Cancel any pending auto-hide while the pointer is on the bar.
        self.cancel_hide();
        self.ensure_hover_watch();
        let Some(surface) = self.surfaces.get_mut(surface_idx) else {
            return;
        };
        if !surface.tracking_leave {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: surface.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: Valid TRACKMOUSEEVENT struct for our own window.
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            surface.tracking_leave = true;
        }
        surface.left_bar_at = None;
        let x_dip = x_px as f32 / surface.monitor.scale;
        let y_dip = y_px as f32 / surface.monitor.scale;
        let hit = surface.layout.hit_test(x_dip, y_dip);
        let prev_hit = surface.hovered;
        // Position along the bar: x for a bottom bar, y for a column.
        let along_dip = surface.layout.along(x_dip, y_dip);
        let in_icon_zone = surface
            .layout
            .right
            .is_none_or(|r| along_dip < r.separator_x);
        surface.hovered = hit;
        if surface.preview_selected_app.is_some() {
            surface.preview_selected_app = None;
        }
        let mut need_anim = false;
        let mut pointer_moved = false;
        if self.config.bar.magnify_enabled {
            if in_icon_zone {
                let prev_target = surface.pointer_target_x;
                surface.pointer_target_x = Some(along_dip);
                if surface.pointer_x.is_none() {
                    // First entry from rest: rise right under the pointer without sliding in.
                    surface.pointer_x = Some(along_dip);
                    pointer_moved = true;
                } else if surface
                    .pointer_x
                    .is_some_and(|cur| (cur - along_dip).abs() > 0.25)
                {
                    need_anim = true;
                }
                if prev_target.is_none_or(|px| (px - along_dip).abs() > 0.25) {
                    pointer_moved = true;
                }
                surface.hover_anim.animate_to(1.0, DOCK_ENTER_MS);
            } else {
                // Keep the last icon-zone x while retracting so the bulge never slides
                // into the right-side widgets as it shrinks.
                surface.hover_anim.animate_to(0.0, DOCK_EXIT_MS);
            }
            if !surface.hover_anim.is_settled() {
                need_anim = true;
            }
        } else {
            let prev_x = surface.pointer_x;
            surface.pointer_x = Some(along_dip);
            surface.pointer_target_x = Some(along_dip);
            pointer_moved = prev_x.is_none_or(|px| (px - along_dip).abs() > 0.25);
        }
        if need_anim {
            self.ensure_anim_timer();
        }
        if prev_hit != hit {
            self.update_preview_hover(surface_idx, hit);
            self.update_tooltip_hover(surface_idx, hit);
        }
        if prev_hit != hit || (pointer_moved && !need_anim && !self.config.bar.magnify_enabled) {
            self.mark_dirty(surface_idx, Dirty::Fast);
            self.request_frame();
        }
    }

    /// Starts the hover watchdog (idempotent). It stops itself as soon as no bar
    /// believes the pointer is on it, so nothing ticks while the bar is idle.
    fn ensure_hover_watch(&mut self) {
        if !self.hover_watch_active {
            self.hover_watch_active = true;
            // SAFETY: Timer on our own coordinator window; killed in `on_hover_watch`.
            unsafe {
                let _ = SetTimer(
                    Some(self.host_hwnd),
                    TIMER_HOVER_WATCH,
                    HOVER_WATCH_MS,
                    None,
                );
            }
        }
    }

    /// `WM_MOUSELEAVE` is the normal way out, but it can be lost (the message is
    /// dropped when it arrives while the app state is borrowed, or Windows cancels
    /// the tracking when the window hides). While any bar believes the pointer is
    /// on it, compare with the real cursor position and deliver the missing leave,
    /// so the dock never stays magnified with the pointer elsewhere.
    fn on_hover_watch(&mut self) {
        let mut pt = POINT::default();
        // SAFETY: Read-only cursor query.
        let have_pt = unsafe { GetCursorPos(&mut pt) }.is_ok();
        let held = self.drag.is_some();
        let mut keep = false;
        let mut need_anim = false;
        for idx in 0..self.surfaces.len() {
            let surface = &self.surfaces[idx];
            let believes = surface.tracking_leave || surface.hover_anim.target > 0.0;
            let held_here = held || surface.pressed_app.is_some();
            let over = have_pt && self.point_over_surface(idx, pt);
            match hover_watch_verdict(believes, held_here, over) {
                HoverWatch::Idle => {
                    // A frozen dock (icon held) may have been left mid-animation.
                    need_anim |= !held_here && !surface.hover_anim.is_settled();
                }
                HoverWatch::Keep => keep = true,
                HoverWatch::Leave => self.on_pointer_leave(idx),
            }
        }
        if need_anim {
            self.ensure_anim_timer();
        }
        if !keep {
            self.hover_watch_active = false;
            // SAFETY: Kills our own timer.
            unsafe {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_HOVER_WATCH);
            }
        }
    }

    fn on_pointer_leave(&mut self, surface_idx: usize) {
        let mut arm_hide = false;
        let mut need_anim = false;
        {
            let Some(surface) = self.surfaces.get_mut(surface_idx) else {
                return;
            };
            surface.tracking_leave = false;
            surface.hovered = None;
            if self.config.bar.magnify_enabled {
                surface.hover_anim.animate_to(0.0, DOCK_EXIT_MS);
                if !surface.hover_anim.is_settled() {
                    need_anim = true;
                }
            } else {
                surface.pointer_x = None;
                surface.pointer_target_x = None;
            }
            if surface.hidden_by_maximized && surface.revealed_from_edge {
                arm_hide = true;
            }
            surface.left_bar_at = Some(Instant::now());
        }
        arm_hide &= !self.surface_kept_up(surface_idx);
        if need_anim {
            self.ensure_anim_timer();
        }
        if !self.drop_rejected_active {
            self.hide_tooltip();
        }
        self.cancel_pending_preview();
        if let Some(preview) = &self.preview
            && preview.is_visible()
        {
            let mut pt = POINT::default();
            let over_popup =
                unsafe { GetCursorPos(&mut pt).is_ok() } && preview.contains_screen_point(pt);
            if !over_popup {
                // Keep preview open for 300 ms grace period before fading out.
                unsafe {
                    let _ = SetTimer(
                        Some(self.host_hwnd),
                        TIMER_PREVIEW_HIDE,
                        PREVIEW_LEAVE_DELAY_MS,
                        None,
                    );
                }
            }
        }
        if arm_hide {
            // Wait ~700 ms after pointer leaves before sliding down.
            self.arm_hide(HIDE_DELAY_MS);
        }
        self.mark_dirty(surface_idx, Dirty::Fast);
        self.request_frame();
    }

    /// Drops the armed hover preview and its timer (click, right click, drag).
    fn cancel_pending_preview(&mut self) {
        if self.preview_trigger.cancel() {
            // SAFETY: Kills our own timer.
            unsafe {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW);
            }
        }
    }

    /// Hides the preview now and clears the highlight box it put on an icon.
    fn hide_preview_now(&mut self) {
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
        if let Some(s_idx) = self.preview_surface.take()
            && let Some(surface) = self.surfaces.get_mut(s_idx)
            && surface.preview_selected_app.take().is_some()
        {
            self.mark_dirty(s_idx, Dirty::Fast);
            self.request_frame();
        }
    }

    fn hide_tooltip(&mut self) {
        self.tooltip_pending = None;
        self.drop_rejected_active = false;
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_TOOLTIP);
            let _ = KillTimer(Some(self.host_hwnd), TIMER_DROP_REJECTED_HIDE);
        }
        if let Some(tooltip) = &mut self.tooltip {
            tooltip.hide();
        }
    }

    fn show_drop_rejected(&mut self, surface_idx: usize, app_id: &str) {
        self.hide_tooltip();
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let Some(app_idx) = find_app_slot_by_id(&surface.apps, app_id) else {
            return;
        };
        let Some(slot) = surface.layout.apps.get(app_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let anchor = popup_anchor(surface, slot.icon, 0.0);
        let text = strings::text().bar_drop_unsupported;
        if let Some(tooltip) = &mut self.tooltip {
            let _ = tooltip.show(&self.gfx, text, anchor, surface.monitor.screen, dpi);
            self.drop_rejected_active = true;
            unsafe {
                let _ = SetTimer(
                    Some(self.host_hwnd),
                    TIMER_DROP_REJECTED_HIDE,
                    DROP_REJECTED_HIDE_MS,
                    None,
                );
            }
        }
    }

    fn update_tooltip_hover(&mut self, surface_idx: usize, hit: Option<BarHit>) {
        if self
            .widget_card
            .as_ref()
            .is_some_and(WidgetCardPopup::is_open)
        {
            self.hide_tooltip();
            return;
        }
        // Keep the «file not supported» notice visible until its timer fires.
        if !should_update_hover_tooltip(self.drop_rejected_active) {
            return;
        }
        // Apps never show a text tooltip (they show the window preview instead).
        let is_tooltip_target = matches!(
            hit,
            Some(
                BarHit::Start
                    | BarHit::Web(_)
                    | BarHit::MusicCover
                    | BarHit::MusicToggle
                    | BarHit::Extra(_)
                    | BarHit::Overflow
                    | BarHit::TrayChevron
                    | BarHit::QuickSettings
                    | BarHit::Clock
                    | BarHit::Bell
                    | BarHit::ShowDesktop
            )
        );
        self.hide_tooltip();
        if is_tooltip_target && let Some(h) = hit {
            self.tooltip_pending = Some((surface_idx, h));
            // SAFETY: 300 ms hover delay before showing dark-pill tooltip.
            unsafe {
                let _ = SetTimer(Some(self.host_hwnd), TIMER_TOOLTIP, TOOLTIP_DELAY_MS, None);
            }
        }
    }

    fn show_pending_tooltip(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_TOOLTIP);
        }
        if self.menu_open
            || self
                .widget_card
                .as_ref()
                .is_some_and(WidgetCardPopup::is_open)
        {
            return;
        }
        let Some((surface_idx, hit)) = self.tooltip_pending.take() else {
            return;
        };
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        if surface.hovered != Some(hit) {
            return;
        }
        let t = strings::text();
        let dpi = surface.monitor.scale;
        let layout = &surface.layout;
        let (text, rect) = match hit {
            BarHit::Start => (t.bar_tip_start.to_owned(), layout.start.icon),
            BarHit::MusicCover => {
                let Some(rect) = layout.right.and_then(|r| r.music_cover) else {
                    return;
                };
                let label = self
                    .media_watch
                    .as_ref()
                    .and_then(media::Watch::snapshot)
                    .map(|tr| tooltip::format_media_tooltip(&tr.title, &tr.artist))
                    .unwrap_or_default();
                (label, rect)
            }
            BarHit::MusicToggle => {
                let Some(rect) = layout.right.and_then(|r| r.music_toggle) else {
                    return;
                };
                let label = self
                    .media_watch
                    .as_ref()
                    .and_then(media::Watch::snapshot)
                    .map(|tr| tooltip::format_media_tooltip(&tr.title, &tr.artist))
                    .unwrap_or_default();
                (label, rect)
            }
            BarHit::Overflow => {
                let Some(slot) = layout.overflow else {
                    return;
                };
                (t.bar_tip_more_apps.to_owned(), slot.icon)
            }
            BarHit::TrayChevron => {
                let Some(right) = layout.right else {
                    return;
                };
                (t.bar_tip_hidden_icons.to_owned(), right.tray_chevron)
            }
            BarHit::QuickSettings => {
                let Some(right) = layout.right else {
                    return;
                };
                (
                    tooltip::format_quick_settings_tooltip(self.network, self.volume, t),
                    right.quick_settings,
                )
            }
            BarHit::Clock => {
                let Some(right) = layout.right else {
                    return;
                };
                let ui_lang = strings::ui_language_active();
                (system::long_date_with_year(ui_lang), right.clock)
            }
            BarHit::Bell => {
                let Some(right) = layout.right else {
                    return;
                };
                (t.bar_tip_notifications.to_owned(), right.bell)
            }
            BarHit::ShowDesktop => {
                let Some(right) = layout.right else {
                    return;
                };
                (menu::clean_label(t.show_desktop), right.show_desktop)
            }
            BarHit::Web(web_idx) => {
                let Some(slot) = layout.webs.get(web_idx) else {
                    return;
                };
                let label = self
                    .config
                    .bar
                    .widgets
                    .webs
                    .get(web_idx)
                    .map(|w| w.name.clone())
                    .unwrap_or_default();
                (label, slot.icon)
            }
            BarHit::TrayIcon(idx) => {
                let Some(tray_rect) = layout.right.and_then(|r| r.tray_icons) else {
                    return;
                };
                let label = self
                    .tray_on_bar
                    .get(idx)
                    .map(|t| t.tooltip.clone())
                    .unwrap_or_default();
                let pitch = pixel_core::bar::BASE_TRAY_ICON_PITCH * layout.metrics.scale;
                (label, tray_icon_rect(layout, tray_rect, idx, pitch))
            }
            BarHit::InputLanguage => {
                let Some(rect) = layout.right.and_then(|r| r.input_language) else {
                    return;
                };
                (strings::text().keyboard.to_owned(), rect)
            }
            BarHit::Extra(slot) => {
                let (Some(rect), Some(Some(face))) = (
                    layout
                        .right
                        .and_then(|r| r.extras.get(slot).copied().flatten()),
                    self.cached_extras.get(slot),
                ) else {
                    return;
                };
                (extras::tooltip_for(face, strings::language()), rect)
            }
            BarHit::App(_) | BarHit::Limits | BarHit::Weather => return,
        };
        if text.is_empty() {
            return;
        }
        let anchor = popup_anchor(surface, rect, 0.0);
        if let Some(tooltip) = &mut self.tooltip {
            let _ = tooltip.show(&self.gfx, &text, anchor, surface.monitor.screen, dpi);
        }
    }

    fn update_preview_hover(&mut self, surface_idx: usize, hit: Option<BarHit>) {
        if !self.config.bar.previews
            || self.menu_open
            || self
                .widget_card
                .as_ref()
                .is_some_and(WidgetCardPopup::is_open)
            || self.drag.is_some()
            || self.surfaces.iter().any(|s| s.pressed_app.is_some())
        {
            return;
        }
        if let Some(BarHit::App(app_idx)) = hit {
            let running = self
                .surfaces
                .get(surface_idx)
                .and_then(|s| s.apps.get(app_idx))
                .is_some_and(|a| a.running);
            if running {
                unsafe {
                    let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW_HIDE);
                }
                let already_visible = self
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.is_visible() && !p.is_fading_out());
                self.preview_trigger.arm(surface_idx, app_idx);
                let delay = preview_open_delay_ms(already_visible);
                if delay == 0 {
                    // Switching to another app while preview is open: switch immediately without waiting 420 ms.
                    self.show_pending_preview();
                } else {
                    unsafe {
                        let _ = SetTimer(Some(self.host_hwnd), TIMER_PREVIEW, delay, None);
                    }
                }
                return;
            }
        }
        self.cancel_pending_preview();
        if self.preview.as_ref().is_some_and(PreviewPopup::is_visible) {
            unsafe {
                let _ = SetTimer(
                    Some(self.host_hwnd),
                    TIMER_PREVIEW_HIDE,
                    PREVIEW_LEAVE_DELAY_MS,
                    None,
                );
            }
        }
    }

    fn show_pending_preview(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW);
            let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW_HIDE);
        }
        let guard = PreviewGuard {
            menu_open: self.menu_open,
            widget_card_open: self
                .widget_card
                .as_ref()
                .is_some_and(WidgetCardPopup::is_open),
            dragging: self.drag.is_some(),
            pressed: self.surfaces.iter().any(|s| s.pressed_app.is_some()),
        };
        let Some((surface_idx, app_idx)) = self.preview_trigger.take_if_allowed(guard) else {
            return;
        };
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        // A game may have come in since the pointer stopped on the icon.
        if pixel_shell::tracker::screen_is_covered_by_fullscreen(surface.monitor.screen) {
            return;
        }
        let Some(app) = surface.apps.get(app_idx) else {
            return;
        };
        let Some(slot) = surface.layout.apps.get(app_idx) else {
            return;
        };
        let filter_screen = self.filters_apps_for_monitor(&surface.monitor);
        let monitor_screen = surface.monitor.screen;
        let app_windows: Vec<TrackedWindow> = self
            .windows
            .iter()
            .filter(|w| {
                w.app_id == app.id && (!filter_screen || window_on_monitor(w.hwnd, monitor_screen))
            })
            .cloned()
            .collect();
        if app_windows.is_empty() {
            return;
        }
        let fg = pixel_shell::tracker::foreground_window();
        let dpi = surface.monitor.scale;
        // Anchor at the top of the bulge (~11.2 DIP past the bar edge); the popup adds its own gap.
        let anchor = popup_anchor(
            surface,
            slot.icon,
            BASE_BULGE_HEIGHT * surface.layout.metrics.scale,
        );
        let icon = app.icon.clone();
        let app_id = app.id.clone();
        let screen = surface.monitor.screen;
        if let Some(preview) = &mut self.preview {
            let _ = preview.show(
                &self.gfx,
                &app_id,
                icon,
                &app_windows,
                fg,
                anchor,
                screen,
                dpi,
            );
            self.preview_surface = Some(surface_idx);
            if preview.is_animating() {
                self.ensure_anim_timer();
            }
        }
    }

    fn on_preview_enter(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW_HIDE);
            self.cancel_hide();
        }
        let app_id = if let Some(preview) = &mut self.preview {
            preview.cancel_fade_out();
            preview.current_app_id().map(str::to_owned)
        } else {
            None
        };
        // Inside the preview popup: dock retracts and the app icon gets the `#282829` box.
        if let Some(s_idx) = self.preview_surface
            && let Some(surface) = self.surfaces.get_mut(s_idx)
        {
            surface.left_bar_at = None;
            if let Some(id) = app_id {
                surface.preview_selected_app = surface.apps.iter().position(|a| a.id == id);
            }
            if self.config.bar.magnify_enabled {
                surface.hover_anim.animate_to(0.0, DOCK_EXIT_MS);
            }
            self.ensure_anim_timer();
            let _ = self.refresh_surface(s_idx, false);
        }
    }

    fn on_preview_hide_timer(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_PREVIEW_HIDE);
        }
        let mut pt = POINT::default();
        let have_pt = unsafe { GetCursorPos(&mut pt) }.is_ok();
        let over_preview = have_pt
            && self
                .preview
                .as_ref()
                .is_some_and(|p| p.contains_screen_point(pt));
        if over_preview {
            return;
        }
        let over_running_app = self.surfaces.iter().any(|s| {
            matches!(s.hovered, Some(BarHit::App(i)) if s.apps.get(i).is_some_and(|a| a.running))
        });
        if over_running_app {
            return;
        }
        if let Some(s_idx) = self.preview_surface
            && let Some(surface) = self.surfaces.get_mut(s_idx)
            && surface.preview_selected_app.take().is_some()
        {
            let _ = self.refresh_surface(s_idx, false);
        }
        if let Some(preview) = &mut self.preview
            && preview.is_visible()
        {
            preview.start_fade_out();
            self.ensure_anim_timer();
        }
        // If the bar was revealed over a maximized window and pointer is outside, schedule auto-hide
        // counting the 700 ms from when the pointer left the bar (not from preview fade start).
        let now = Instant::now();
        let remaining = self
            .surfaces
            .iter()
            .filter(|s| s.hidden_by_maximized && s.revealed_from_edge && !s.tracking_leave)
            .map(|s| {
                let elapsed = s
                    .left_bar_at
                    .map_or(0, |at| now.saturating_duration_since(at).as_millis() as u32);
                hide_remaining_ms(elapsed, HIDE_DELAY_MS)
            })
            .min();
        if let Some(rem) = remaining
            && !self.menu_open
            && !self
                .widget_card
                .as_ref()
                .is_some_and(WidgetCardPopup::is_open)
        {
            if rem == 0 {
                self.on_hide_timer();
            } else {
                self.arm_hide(rem);
            }
        }
    }

    fn on_anim_tick(&mut self) {
        let now = Instant::now();
        let dt_ms = now
            .duration_since(self.last_anim_tick)
            .as_secs_f32()
            .min(0.05)
            * 1000.0;
        self.last_anim_tick = now;

        let mut any_full = false;
        let count = self.surfaces.len();
        for idx in 0..count {
            let mut changed = false;
            {
                let surface = &mut self.surfaces[idx];
                if surface.pressed_app.is_none() {
                    if !surface.hover_anim.is_settled() {
                        changed |= surface.hover_anim.step_ms(dt_ms);
                    }
                    if let (Some(cur), Some(target)) = (surface.pointer_x, surface.pointer_target_x)
                    {
                        let diff = target - cur;
                        if diff.abs() <= 0.25 {
                            if diff.abs() > 1e-4 {
                                surface.pointer_x = Some(target);
                                changed = true;
                            }
                        } else {
                            // Exponential smoothing (~28 ms time constant) keeps glide silky at 60 fps
                            // and settles cleanly so the timer stops at rest (0% idle CPU).
                            let alpha = 1.0 - (-dt_ms / 28.0).exp();
                            surface.pointer_x = Some(cur + diff * alpha);
                            changed = true;
                        }
                    }
                    if surface.hover_anim.is_settled() && surface.hover_anim.target == 0.0 {
                        surface.pointer_x = None;
                        surface.pointer_target_x = None;
                    }
                }
                if !surface.slide_anim.is_settled() {
                    changed |= surface.slide_anim.step_ms(dt_ms);
                }
            }
            // The frame also serves the refreshes requested since the last one.
            match std::mem::take(&mut self.surfaces[idx].dirty) {
                Dirty::Full => {
                    any_full = true;
                    let _ = self.refresh_surface(idx, true);
                }
                Dirty::Fast => {
                    let _ = self.refresh_surface(idx, false);
                }
                Dirty::Clean if changed => {
                    let _ = self.refresh_surface(idx, false);
                }
                Dirty::Clean => {}
            }
        }
        if any_full {
            self.sync_edge_triggers();
            self.rescue_lost_hide();
        }

        let mut any_moving = self.surfaces.iter().any(|s| {
            let pointer_chasing = match (s.pointer_x, s.pointer_target_x) {
                (Some(cur), Some(target)) => (target - cur).abs() > 0.25,
                _ => false,
            };
            (s.pressed_app.is_none() && (!s.hover_anim.is_settled() || pointer_chasing))
                || !s.slide_anim.is_settled()
        });
        if let Some(start) = &mut self.start_popup {
            any_moving |= start.step_anim(&self.gfx, dt_ms);
        }
        for grid in [&mut self.tray_popup, &mut self.overflow_popup]
            .into_iter()
            .flatten()
        {
            any_moving |= grid.step_anim(&self.gfx, dt_ms);
        }
        if let Some(preview) = &mut self.preview
            && preview.step_anim(dt_ms)
        {
            any_moving = true;
        }
        if let Some(menu) = &mut self.context_menu
            && menu.step_anim(&self.gfx, dt_ms)
        {
            any_moving = true;
        }

        if !any_moving {
            self.anim_timer_active = false;
            unsafe {
                let _ = KillTimer(Some(self.host_hwnd), TIMER_ANIM);
            }
            // What kept the bar up may have just closed.
            self.rescue_lost_hide();
        }
    }

    /// The pointer touched an edge strip: reveal that screen's hidden bar
    /// immediately (0 ms dwell, ~200 ms slide up).
    fn on_edge_changed(&mut self, strip: isize) {
        edge_watch::acknowledge();
        let Some(screen) = self.edge_triggers.screen_of(strip) else {
            return;
        };
        // The strip may outlive the switch into a game by a few frames.
        if pixel_shell::tracker::screen_is_covered_by_fullscreen(screen) {
            let _ = self.refresh_all_surfaces();
            return;
        }
        let mut revealed = false;
        for idx in 0..self.surfaces.len() {
            let surface = &mut self.surfaces[idx];
            if surface.monitor.screen == screen
                && surface.hidden_by_maximized
                && !surface.revealed_from_edge
            {
                surface.revealed_from_edge = true;
                surface.slide_anim.animate_to(1.0, SHOW_SLIDE_MS);
                revealed = true;
                self.ensure_anim_timer();
                let _ = self.refresh_surface(idx, false);
            }
        }
        if !revealed {
            return;
        }
        // On-demand taskbar visibility repair (Muelle visibility.rs:248-252):
        // replaces the periodic 2.5 s repair timer.
        if self.config.bar.enabled
            && self.taskbar_worker.is_none()
            && taskbar::needs_visibility_repair()
        {
            let _ = self.request_taskbar(false);
        }
        // The strip gives way to the bar; if the pointer never enters the bar
        // it slides down again after the usual delay.
        self.sync_edge_triggers();
        self.arm_hide(HIDE_DELAY_MS);
    }

    /// Starts (or restarts) the countdown that hides revealed bars.
    fn arm_hide(&mut self, ms: u32) {
        // SAFETY: One-shot timer on our own coordinator window.
        self.hide_armed = unsafe { SetTimer(Some(self.host_hwnd), TIMER_HIDE, ms, None) } != 0;
    }

    fn cancel_hide(&mut self) {
        self.hide_armed = false;
        // SAFETY: Kills our own timer.
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_HIDE);
        }
    }

    /// A bar held up by Alt+Tab, a preview or the pointer when a window covered
    /// its screen may have lost its countdown (another bar cancels the shared
    /// timer): without this it would stay over a film for good.
    fn rescue_lost_hide(&mut self) {
        let lost = (0..self.surfaces.len()).any(|idx| {
            let surface = &self.surfaces[idx];
            hide_was_lost(
                surface.hidden_by_maximized && surface.revealed_from_edge,
                surface.tracking_leave || self.surface_kept_up(idx),
                self.hide_armed,
            )
        });
        if lost {
            self.arm_hide(HIDE_DELAY_MS);
        }
    }

    fn on_hide_timer(&mut self) {
        self.cancel_hide();
        let mut pt = POINT::default();
        let have_pt = unsafe { GetCursorPos(&mut pt) }.is_ok();
        let count = self.surfaces.len();
        let mut hid_any = false;
        let mut rearm = false;
        for idx in 0..count {
            if !self.surfaces[idx].revealed_from_edge
                || self.surfaces[idx].tracking_leave
                || self.surface_kept_up(idx)
            {
                continue;
            }
            let over_surface = have_pt && self.point_over_surface(idx, pt);
            let at_edge = have_pt && {
                let s = self.surfaces[idx].monitor.screen;
                edge_watch::touches_edge(s, self.config.bar.position, pt.x, pt.y)
            };
            if at_edge && !over_surface {
                // Touched the edge outside the pill: the strip is gone and no
                // leave will ever arrive, so check again after the delay.
                rearm = true;
                continue;
            }
            if !over_surface && !at_edge {
                self.surfaces[idx].revealed_from_edge = false;
                self.surfaces[idx].left_bar_at = None;
                if self.widget_card_surface == Some(idx) {
                    self.close_widget_card();
                }
                // Slide down in ~150 ms after 700 ms leave delay.
                self.surfaces[idx]
                    .slide_anim
                    .animate_to(0.0, HIDE_LEAVE_SLIDE_MS);
                self.ensure_anim_timer();
                let _ = self.refresh_surface(idx, false);
                hid_any = true;
            }
        }
        if hid_any {
            self.sync_edge_triggers();
        }
        if rearm {
            self.arm_hide(HIDE_DELAY_MS);
        }
    }

    fn point_over_surface(&self, idx: usize, pt: POINT) -> bool {
        let Some(surface) = self.surfaces.get(idx) else {
            return false;
        };
        let mut rect = RECT::default();
        // SAFETY: Reads the rectangle of our own window.
        if unsafe { GetWindowRect(surface.hwnd, &mut rect) }.is_err() {
            return false;
        }
        // Only what is drawn counts: the window also has transparent room above
        // the pill, where no mouse message ever arrives to hide the bar later.
        let dpi = surface.monitor.scale;
        is_point_in_interactive_area(
            &surface.layout,
            (pt.x - rect.left) as f32 / dpi,
            (pt.y - rect.top) as f32 / dpi,
        )
    }

    fn on_preview_leave(&mut self) {
        if let Some(s_idx) = self.preview_surface
            && let Some(surface) = self.surfaces.get_mut(s_idx)
        {
            surface.left_bar_at = Some(Instant::now());
        }
        // 300 ms grace period before starting 300 ms fade-out.
        unsafe {
            let _ = SetTimer(
                Some(self.host_hwnd),
                TIMER_PREVIEW_HIDE,
                PREVIEW_LEAVE_DELAY_MS,
                None,
            );
        }
    }

    /// The hidden taskbar got the focus (see `taskbar::is_hidden`): move focus
    /// to the front app window or desktop so its invisible tooltip never pops up
    /// (Muelle issue #48, `activation.rs:611`).
    fn leave_hidden_taskbar(&mut self) {
        let _ = self.refresh_all_surfaces();
        let hwnds: Vec<isize> = self.windows.iter().map(|w| w.hwnd).collect();
        launcher::focus_front_or_desktop(&hwnds);
    }

    /// Alt+Tab opened (Muelle `activation.rs:272`): temporarily reveal a bar
    /// hidden over maximized windows while the switcher is open.
    fn task_switcher_opened(&mut self) {
        // Only Alt+Tab (not Win+Tab Task View, whose strip sits at the bottom).
        let alt = unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) < 0 };
        if self.switching || !alt {
            return;
        }
        self.switching = true;
        self.cancel_pending_preview();
        self.hide_preview_now();
        unsafe {
            let _ = SetTimer(Some(self.host_hwnd), TIMER_SWITCHER, SWITCHER_POLL_MS, None);
        }
        let _ = self.refresh_all_surfaces();
    }

    fn check_task_switcher(&mut self) {
        let open = pixel_shell::tracker::task_switcher_state() == Some(true);
        if open {
            return;
        }
        self.switching = false;
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_SWITCHER);
        }
        let _ = self.refresh_all_surfaces();
    }

    fn on_mouse_wheel(&mut self, surface_idx: usize, x_screen: i32, y_screen: i32, delta: i16) {
        if delta == 0 {
            return;
        }
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let x_dip = (x_screen - surface.win_origin.x) as f32 / dpi;
        let y_dip = (y_screen - surface.win_origin.y) as f32 / dpi;
        let hit = surface.layout.hit_test(x_dip, y_dip);
        if let Some(BarHit::Extra(slot)) = hit
            && extras::ExtraKind::from_slot(slot) == Some(extras::ExtraKind::Song)
        {
            self.wheel_song_volume(delta);
            return;
        }
        if hit == Some(BarHit::QuickSettings) {
            let Some(next) =
                accumulate_volume_wheel(self.volume.percent, &mut self.wheel_accum, delta)
            else {
                return;
            };
            if let Some(audio) = &mut self.audio_watch
                && audio.set_percent(next).is_ok()
            {
                self.volume.percent = next;
                if next > 0 {
                    self.volume.muted = false;
                }
                self.volume.level = match next {
                    0 => 0,
                    1..=33 => 1,
                    34..=66 => 2,
                    _ => 3,
                };
                let _ = self.refresh_all_surfaces();
            }
        }
    }

    /// The wheel over the song widget changes the volume of the app that plays
    /// it (not the master volume), five points per detent.
    fn wheel_song_volume(&mut self, delta: i16) {
        let Some(track) = self.current_track() else {
            return;
        };
        let Some(current) = pixel_shell::audio_session::volume(&track.source) else {
            return;
        };
        if let Some(next) = accumulate_wheel_steps(current, &mut self.wheel_accum, delta, 5) {
            let _ = pixel_shell::audio_session::set_volume(&track.source, next);
        }
    }

    fn on_left_click(&mut self, surface_idx: usize, x_px: i32, y_px: i32) {
        // A click never lets a hover preview pop up afterwards.
        self.cancel_pending_preview();
        let had_pressed = self
            .surfaces
            .get_mut(surface_idx)
            .and_then(|s| s.pressed_app.take())
            .is_some();
        // The dock was frozen while pressed: let it finish its animation.
        if had_pressed
            && self
                .surfaces
                .get(surface_idx)
                .is_some_and(|s| !s.hover_anim.is_settled())
        {
            self.ensure_anim_timer();
        }
        if let Some(drag) = self.drag.take() {
            // SAFETY: Releases mouse capture acquired in `on_left_down`.
            unsafe {
                let _ = ReleaseCapture();
            }
            if drag.active {
                if drag.outside_to_unpin && self.roster.is_pinned(&drag.app_id) {
                    self.roster.unpin(&drag.app_id);
                    self.save_pins();
                    let _ = self.refresh_all_surfaces();
                } else if drag.changed {
                    self.save_pins();
                }
                if had_pressed {
                    let _ = self.refresh_surface(surface_idx, false);
                }
                return;
            }
        }
        if had_pressed {
            let _ = self.refresh_surface(surface_idx, false);
        }
        self.hide_preview_now();
        self.hide_tooltip();
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let hit = surface
            .layout
            .hit_test(x_px as f32 / dpi, y_px as f32 / dpi);
        let monitor_screen = surface.monitor.screen;
        let win_origin = surface.win_origin;
        let layout_clone = surface.layout.clone();

        if !matches!(hit, Some(BarHit::Limits) | Some(BarHit::Weather)) {
            self.card_suppressed_kind = None;
            self.close_widget_card();
        }
        match hit {
            Some(BarHit::Start) => {
                let was_open = std::mem::take(&mut self.start_open_at_press);
                if !self.config.bar.own_start {
                    launcher::open_start_menu();
                } else if was_open
                    && self
                        .start_popup
                        .as_ref()
                        .is_some_and(|start| start.phase().closed_by_this_press())
                {
                    // The press already closed it: nothing left to do.
                } else if !self.toggle_own_start(surface_idx) {
                    pixel_shell::log::line(
                        "Inicio propio: el botón no pudo abrirlo; abriendo el Inicio de Windows como respaldo",
                    );
                    launcher::open_start_menu();
                }
            }
            Some(BarHit::App(app_idx)) => self.activate_or_launch(surface_idx, app_idx),
            Some(BarHit::Web(web_idx)) => {
                if let Some(web) = self.config.bar.widgets.webs.get(web_idx) {
                    let _ = webs::open_web_url(&web.url);
                }
            }
            Some(BarHit::Extra(slot)) => {
                if let Some(rect) = layout_clone
                    .right
                    .and_then(|r| r.extras.get(slot).copied().flatten())
                {
                    let (x, y) = (x_px as f32 / dpi, y_px as f32 / dpi);
                    let action = self.extras.click(
                        slot,
                        (x - rect.x, y - rect.y),
                        (rect.width, rect.height),
                        layout_clone.metrics.scale,
                    );
                    if let extras::ExtraAction::Media(command) = action {
                        self.run_media_command(command);
                    }
                    self.widgets_cache_valid = false;
                    let _ = self.refresh_all_surfaces();
                }
            }
            Some(BarHit::Limits) => self.toggle_widget_card(surface_idx, WidgetCardKind::Limits),
            Some(BarHit::Weather) => self.toggle_widget_card(surface_idx, WidgetCardKind::Weather),
            Some(BarHit::MusicCover) | Some(BarHit::MusicToggle) => {
                // Both cover and play/pause toggle playback.
                if let Some(watch) = &self.media_watch
                    && let Some(track) = watch.snapshot()
                {
                    watch.send(&track, media::Control::PlayPause);
                }
            }
            Some(BarHit::TrayIcon(idx)) => {
                if let Some(item) = self.tray_on_bar.get(idx).cloned() {
                    thread::spawn(move || tray::activate_tray_icon(&item, false));
                }
            }
            Some(BarHit::TrayChevron) => {
                self.toggle_tray_popup(surface_idx);
            }
            Some(BarHit::Overflow) => self.toggle_overflow_popup(surface_idx),
            Some(BarHit::InputLanguage) => {
                if let Some(next_code) = keyboard::cycle_next_layout() {
                    self.input_language_code = Some(next_code);
                    let _ = self.refresh_all_surfaces();
                }
            }
            Some(BarHit::QuickSettings) => {
                if let Some(right) = layout_clone.right {
                    let (anchor, edge) = flyout_anchor_for_rect(
                        win_origin,
                        &layout_clone,
                        right.quick_settings,
                        dpi,
                        self.config.bar.position,
                    );
                    launcher::open_quick_settings_at_edge(anchor, monitor_screen, edge);
                } else {
                    launcher::open_quick_settings();
                }
            }
            Some(BarHit::Clock) | Some(BarHit::Bell) => {
                if let Some(right) = layout_clone.right {
                    let rect = match hit {
                        Some(BarHit::Bell) if right.bell.width > 0.0 => right.bell,
                        _ if right.clock.width > 0.0 => right.clock,
                        _ => right.bell,
                    };
                    let (anchor, edge) = flyout_anchor_for_rect(
                        win_origin,
                        &layout_clone,
                        rect,
                        dpi,
                        self.config.bar.position,
                    );
                    launcher::open_notifications_at_edge(anchor, monitor_screen, edge);
                } else {
                    launcher::open_notifications();
                }
            }
            Some(BarHit::ShowDesktop) => launcher::show_desktop(),
            None => {}
        }
    }

    /// The Windows key alone. `Err` says why nothing happened.
    fn toggle_own_start_from_key(&mut self, was_open: bool) -> Result<(), &'static str> {
        let before = self.start_popup.as_ref().map(OwnStartPopup::phase);
        let already_closing =
            was_open && before.is_some_and(start_menu::StartPhase::closed_by_this_press);
        let result = match self.active_surface_index() {
            // It closed by itself while the key was down: this press only closes.
            _ if already_closing => {
                key_hook::clear_front_before_win();
                Ok(())
            }
            None => Err("no hay ninguna barra en pantalla"),
            Some(idx) if self.toggle_own_start(idx) => Ok(()),
            Some(_) if self.start_popup.is_none() => Err("la ventana del Inicio no existe"),
            Some(_) => Err("el Inicio no se pudo mostrar"),
        };
        if diag::enabled() {
            let chosen = self.active_surface_index();
            let screen = chosen
                .and_then(|idx| self.surfaces.get(idx))
                .map(|s| s.monitor.screen);
            pixel_shell::log::line(&format!(
                "tecla Win: alternar Inicio propio; abierto al bajar {was_open}; fase antes {before:?}, después {:?}; resultado {result:?}; barra {chosen:?} de {} en pantalla {:?}",
                self.start_popup.as_ref().map(OwnStartPopup::phase),
                self.surfaces.len(),
                screen.map(|r| (r.left, r.top, r.right, r.bottom)),
            ));
        }
        result
    }

    fn toggle_own_start(&mut self, surface_idx: usize) -> bool {
        if self
            .start_popup
            .as_ref()
            .is_some_and(OwnStartPopup::is_open)
        {
            key_hook::clear_front_before_win();
            if let Some(start) = &mut self.start_popup {
                start.begin_close();
                self.ensure_anim_timer();
            }
            return true;
        }
        self.hide_preview_now();
        self.hide_tooltip();
        if self.menu_open {
            self.close_context_menu();
        }
        self.hide_grid_popups();
        self.close_widget_card();
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return false;
        };
        let dpi = surface.monitor.scale;
        let bar_pos = self.config.bar.position;
        let start_cx = surface.win_origin.x
            + ((surface.layout.start.icon.x + surface.layout.start.icon.width * 0.5) * dpi).round()
                as i32;
        let start_cy = surface.win_origin.y
            + ((surface.layout.start.icon.y + surface.layout.start.icon.height * 0.5) * dpi).round()
                as i32;
        let bar_edge_px = Self::bar_edge_px_for_surface(surface, bar_pos);
        let screen = surface.monitor.screen;
        let start_pins = self.start_pins();
        let bar_pins = self.roster.pinned_apps();
        let icons = bar_pins
            .iter()
            .filter_map(|id| Some((id.clone(), self.icons.get(id)?.clone())))
            .collect();
        let liquid = self.config.bar.liquid_open;
        self.panel_surface = Some(surface_idx);
        if let Some(start) = &mut self.start_popup
            && start
                .show(
                    &self.gfx,
                    start_pins,
                    bar_pins,
                    icons,
                    bar_pos,
                    (start_cx, start_cy),
                    bar_edge_px,
                    screen,
                    dpi,
                    liquid,
                )
                .is_ok()
        {
            self.ensure_anim_timer();
            true
        } else {
            false
        }
    }

    /// What the own Start shows pinned: until it is changed there, the same as the bar.
    fn start_pins(&self) -> Vec<StartPin> {
        self.config.start_pins.clone().unwrap_or_else(|| {
            let apps = self.roster.pinned_apps();
            apps.into_iter().map(StartPin::App).collect()
        })
    }

    /// The progress calls that came while the bar was busy, in their order.
    fn take_waiting_progress(&mut self) {
        let waiting = WAITING_PROGRESS.with(std::cell::RefCell::take);
        for (msg, wparam, lparam) in waiting {
            self.on_task_progress(msg, wparam, lparam);
        }
    }

    /// Saves what the user changed from the own Start.
    fn on_start_changes(&mut self) {
        let Some(start) = &self.start_popup else {
            return;
        };
        let changes = start.take_changes();
        if let Some(pins) = changes.start_pins {
            self.config.start_pins = Some(pins);
            self.save_config("lo anclado en Inicio", |config, ours| {
                config.start_pins.clone_from(&ours.start_pins);
            });
        }
        if let Some(id) = changes.bar_pin {
            self.roster.pin(&id);
            self.save_pins();
            let _ = self.refresh_all_surfaces();
        }
        let (start_pins, bar_pins) = (self.start_pins(), self.roster.pinned_apps());
        if let Some(start) = &mut self.start_popup {
            start.set_pins(&self.gfx, start_pins, bar_pins);
        }
    }

    fn hide_grid_popups(&mut self) {
        for grid in [&mut self.tray_popup, &mut self.overflow_popup]
            .into_iter()
            .flatten()
        {
            grid.hide();
        }
        self.ensure_anim_timer();
    }

    /// The «…» button: the apps that do not fit, in a panel above it.
    fn toggle_overflow_popup(&mut self, surface_idx: usize) {
        let closing = self
            .overflow_popup
            .as_mut()
            .is_some_and(|panel| panel.is_open() || panel.take_dismissed());
        self.hide_grid_popups();
        if closing {
            return;
        }
        self.hide_preview_now();
        self.hide_tooltip();
        if self.menu_open {
            self.close_context_menu();
        }
        if let Some(start) = &mut self.start_popup {
            start.hide_now();
        }
        self.close_widget_card();
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let Some(slot) = surface.layout.overflow else {
            return;
        };
        let dpi = surface.monitor.scale;
        let bar_pos = self.config.bar.position;
        let anchor = (
            surface.win_origin.x + ((slot.icon.x + slot.icon.width * 0.5) * dpi).round() as i32,
            surface.win_origin.y + ((slot.icon.y + slot.icon.height * 0.5) * dpi).round() as i32,
        );
        let content = GridContent::Apps {
            apps: surface
                .apps
                .iter()
                .skip(surface.layout.apps.len())
                .cloned()
                .collect(),
            scale: surface.layout.metrics.scale,
        };
        let bar_edge_px = Self::bar_edge_px_for_surface(surface, bar_pos);
        let screen = surface.monitor.screen;
        let liquid = self.config.bar.liquid_open;
        self.overflow_surface = surface_idx;
        self.panel_surface = Some(surface_idx);
        if let Some(panel) = &mut self.overflow_popup
            && panel
                .show(
                    &self.gfx,
                    content,
                    bar_pos,
                    anchor,
                    bar_edge_px,
                    screen,
                    dpi,
                    liquid,
                )
                .is_ok()
        {
            self.ensure_anim_timer();
        }
    }

    fn on_overflow_pick(&mut self, idx: usize, right_click: bool) {
        let surface_idx = self.overflow_surface;
        let id = self.overflow_popup.as_ref().and_then(|p| p.app_id(idx));
        self.hide_grid_popups();
        let Some(app_idx) =
            id.and_then(|id| find_app_slot_by_id(&self.surfaces.get(surface_idx)?.apps, &id))
        else {
            return;
        };
        if right_click {
            self.open_menu_for(surface_idx, Some(BarHit::App(app_idx)));
            return;
        }
        let app = &self.surfaces[surface_idx].apps[app_idx].id;
        if self.windows.iter().filter(|w| w.app_id == *app).count() > 1 {
            // No previews in the panel to choose from: the front window, then the next.
            self.activate_by_win_number(surface_idx, app_idx);
        } else {
            self.activate_or_launch(surface_idx, app_idx);
        }
    }

    fn toggle_tray_popup(&mut self, surface_idx: usize) {
        if self
            .tray_popup
            .as_ref()
            .is_some_and(TrayOverflowPopup::is_open)
        {
            self.hide_grid_popups();
            return;
        }
        if self
            .tray_popup
            .as_mut()
            .is_some_and(TrayOverflowPopup::take_dismissed)
        {
            return;
        }
        self.hide_grid_popups();
        self.hide_preview_now();
        self.hide_tooltip();
        if self.menu_open {
            self.close_context_menu();
        }
        if let Some(start) = &mut self.start_popup {
            start.hide_now();
        }
        self.close_widget_card();
        // Ask the background watcher to refresh without blocking the UI thread.
        if let Some(watch) = &self.tray_watch {
            let all = watch.snapshot();
            let (on_bar, overflow) =
                tray::partition_tray_icons(&all, self.config.bar.all_tray_icons);
            self.tray_on_bar = on_bar;
            self.tray_overflow = overflow;
            watch.request_refresh();
        }
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let Some(right) = surface.layout.right else {
            return;
        };
        let dpi = surface.monitor.scale;
        let bar_pos = self.config.bar.position;
        let anchor_cx = surface.win_origin.x
            + ((right.tray_chevron.x + right.tray_chevron.width * 0.5) * dpi).round() as i32;
        let anchor_cy = surface.win_origin.y
            + ((right.tray_chevron.y + right.tray_chevron.height * 0.5) * dpi).round() as i32;
        let bar_edge_px = Self::bar_edge_px_for_surface(surface, bar_pos);
        let screen = surface.monitor.screen;
        let icons = self.tray_overflow.clone();
        self.panel_surface = Some(surface_idx);
        let liquid = self.config.bar.liquid_open;
        if let Some(popup) = &mut self.tray_popup
            && popup
                .show(
                    &self.gfx,
                    GridContent::Tray(icons),
                    bar_pos,
                    (anchor_cx, anchor_cy),
                    bar_edge_px,
                    screen,
                    dpi,
                    liquid,
                )
                .is_ok()
        {
            self.ensure_anim_timer();
        }
    }

    fn on_drop_files(&mut self, surface_idx: usize, x_px: i32, y_px: i32, files: Vec<String>) {
        if files.is_empty() {
            return;
        }
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let hit = surface
            .layout
            .hit_test(x_px as f32 / dpi, y_px as f32 / dpi);
        let Some(BarHit::App(app_idx)) = hit else {
            return;
        };
        let Some(app_id) = surface.apps.get(app_idx).map(|a| a.id.clone()) else {
            return;
        };
        let notify = self.host_hwnd.0 as isize;
        let rejected_queue = std::sync::Arc::clone(&self.drop_rejected_queue);
        let rejected_app_id = app_id.clone();
        let mut rejected = false;
        drop_target::dispatch_drop_target(
            &app_id,
            &files,
            |aumid, files| {
                let aumid = aumid.to_owned();
                let files = files.to_vec();
                let queue = std::sync::Arc::clone(&rejected_queue);
                let target_id = rejected_app_id.clone();
                launcher::on_own_thread(move || {
                    let result = launcher::open_with_store_app(&aumid, &files);
                    if result.is_err() && notify != 0 {
                        if let Ok(mut pending) = queue.lock() {
                            pending.push((surface_idx, target_id));
                        }
                        // SAFETY: Asynchronous notification to our live coordinator window.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(notify as *mut _)),
                                MSG_DROP_REJECTED,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    result
                });
                Ok(())
            },
            |exe, files| {
                let app_windows: Vec<isize> = self
                    .windows
                    .iter()
                    .filter(|w| w.app_id == exe)
                    .map(|w| w.hwnd)
                    .collect();
                if !app_windows.is_empty() {
                    launcher::activate(&app_windows);
                }
                let exe = exe.to_owned();
                let files = files.to_vec();
                launcher::on_own_thread(move || launcher::open_with(&exe, &files));
            },
            || {
                rejected = true;
            },
        );
        if rejected {
            self.show_drop_rejected(surface_idx, &app_id);
        }
    }

    fn toggle_widget_card(&mut self, surface_idx: usize, kind: WidgetCardKind) {
        let suppressed = self.card_suppressed_kind.take();
        if !should_reopen_card_on_release(suppressed, kind) {
            if self
                .widget_card
                .as_ref()
                .and_then(WidgetCardPopup::open_kind)
                == Some(kind)
            {
                self.close_widget_card();
            }
            return;
        }
        if let Some((closed_kind, at)) = self.just_closed_card.take()
            && closed_kind == kind
            && at.elapsed() < Duration::from_millis(250)
        {
            return;
        }
        if self
            .widget_card
            .as_ref()
            .and_then(WidgetCardPopup::open_kind)
            == Some(kind)
        {
            self.close_widget_card();
            return;
        }
        self.hide_preview_now();
        self.hide_tooltip();
        if self.menu_open {
            self.close_context_menu();
        }
        match kind {
            WidgetCardKind::Limits => {
                self.usage_active = usage::active_providers();
                self.usage_monitor.refresh(Refresh::Reveal);
            }
            WidgetCardKind::Weather => {
                self.weather.request_if_due();
                self.sync_widget_timers();
            }
        }
        self.show_widget_card_on(surface_idx, kind);
    }

    fn show_widget_card_on(&mut self, surface_idx: usize, kind: WidgetCardKind) {
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let Some(right) = surface.layout.right else {
            return;
        };
        let anchor_rect = match kind {
            WidgetCardKind::Limits => right.limits_rect,
            WidgetCardKind::Weather => right.weather_rect,
        };
        let Some(rect) = anchor_rect else {
            return;
        };
        let dpi = surface.monitor.scale;
        let anchor = popup_anchor(surface, rect, 0.0);
        let screen = surface.monitor.screen;
        let limits = self.build_limits_data();
        let weather = self.build_weather_data().unwrap_or_default();
        if let Some(card) = &mut self.widget_card
            && card
                .show(&self.gfx, kind, &limits, &weather, anchor, screen, dpi)
                .is_ok()
        {
            self.widget_card_surface = Some(surface_idx);
        }
    }

    fn close_widget_card(&mut self) {
        let closed_kind = self
            .widget_card
            .as_ref()
            .and_then(WidgetCardPopup::open_kind);
        if let Some(card) = &mut self.widget_card {
            card.hide();
        }
        self.widget_card_surface = None;
        let Some(k) = closed_kind else {
            return;
        };
        self.just_closed_card = Some((k, Instant::now()));
        let mut arm_hide = false;
        let now = Instant::now();
        for s in &mut self.surfaces {
            if should_arm_hide_after_card_close(
                s.hidden_by_maximized,
                s.revealed_from_edge,
                s.tracking_leave,
                self.menu_open,
            ) {
                s.left_bar_at.get_or_insert(now);
                arm_hide = true;
            }
        }
        if arm_hide {
            self.arm_hide(HIDE_DELAY_MS);
        }
    }

    fn refresh_open_widget_card(&mut self) {
        if let (Some(surface_idx), Some(kind)) = (
            self.widget_card_surface,
            self.widget_card
                .as_ref()
                .and_then(WidgetCardPopup::open_kind),
        ) {
            self.show_widget_card_on(surface_idx, kind);
        }
    }

    fn on_usage_updated(&mut self) {
        self.usage_active = usage::active_providers();
        self.widgets_cache_valid = false;
        self.sync_widget_timers();
        let _ = self.refresh_all_surfaces();
        if self
            .widget_card
            .as_ref()
            .and_then(WidgetCardPopup::open_kind)
            == Some(WidgetCardKind::Limits)
        {
            self.refresh_open_widget_card();
        }
    }

    fn on_weather_ready(&mut self) {
        let changed = self.weather.poll();
        // If the response was discarded because the city changed while in flight,
        // immediately request the new city.
        if self.config.bar.enabled && self.config.bar.widgets.weather {
            self.weather.request_if_due();
        }
        self.sync_widget_timers();
        let card_open = self
            .widget_card
            .as_ref()
            .and_then(WidgetCardPopup::open_kind)
            == Some(WidgetCardKind::Weather);
        if changed || card_open {
            self.widgets_cache_valid = false;
            let _ = self.refresh_all_surfaces();
            if card_open {
                self.refresh_open_widget_card();
            }
        }
    }

    fn on_web_icon_ready(&mut self) {
        if self.web_icons.poll() {
            self.widgets_cache_valid = false;
            let _ = self.refresh_all_surfaces();
        }
    }

    fn activate_or_launch(&mut self, surface_idx: usize, app_idx: usize) {
        let Some((app_id, target_screen, target_work)) =
            self.surfaces.get(surface_idx).and_then(|s| {
                s.apps.get(app_idx).map(|a| {
                    (
                        a.id.clone(),
                        s.monitor.screen,
                        monitor_work_rect(&s.monitor),
                    )
                })
            })
        else {
            return;
        };
        let fg = pixel_shell::tracker::foreground_window();
        if self.surfaces.len() > 1 {
            let mut local_windows = Vec::new();
            let mut other_windows = Vec::new();
            for w in self.windows.iter().filter(|w| w.app_id == app_id) {
                if window_on_monitor(w.hwnd, target_screen) {
                    local_windows.push(w.hwnd);
                } else {
                    other_windows.push(w.hwnd);
                }
            }
            match decide_app_left_click_for_screen(&local_windows, &other_windows, fg) {
                ScreenAppClickAction::Launch => {
                    self.note_launch(surface_idx, &app_id);
                    launch_app_async(app_id);
                }
                ScreenAppClickAction::MinimizeLocal => launcher::minimize(&local_windows),
                ScreenAppClickAction::ActivateLocal => launcher::activate(&local_windows),
                ScreenAppClickAction::MoveAndActivate(hwnd) => {
                    pixel_shell::window_move::move_to_screen_work(
                        hwnd,
                        target_screen,
                        target_work,
                        true,
                    );
                    launcher::activate(&[hwnd]);
                }
                ScreenAppClickAction::PickerOnly => {
                    // Multiple windows on this screen: clicking does nothing (pick in preview).
                }
            }
            return;
        }
        let app_windows: Vec<isize> = self
            .windows
            .iter()
            .filter(|w| w.app_id == app_id)
            .map(|w| w.hwnd)
            .collect();
        match decide_app_left_click(app_windows.len(), app_windows.contains(&fg)) {
            AppClickAction::Launch => {
                self.note_launch(surface_idx, &app_id);
                launch_app_async(app_id);
            }
            AppClickAction::Minimize => launcher::minimize(&app_windows),
            AppClickAction::Activate => launcher::activate(&app_windows),
            AppClickAction::None => {
                // Multiple windows: clicking the icon does nothing (pick in preview).
            }
        }
    }

    /// `Win+number`: launches a closed app, minimizes a lone
    /// foreground window, brings a lone background window forward, and with
    /// several windows walks through them on each press.
    fn activate_by_win_number(&mut self, surface_idx: usize, app_idx: usize) {
        let Some(app_id) = self
            .surfaces
            .get(surface_idx)
            .and_then(|s| s.apps.get(app_idx))
            .map(|a| a.id.clone())
        else {
            return;
        };
        // `self.windows` is in front-to-back order.
        let app_windows: Vec<isize> = self
            .windows
            .iter()
            .filter(|w| w.app_id == app_id)
            .map(|w| w.hwnd)
            .collect();
        let fg = pixel_shell::tracker::foreground_window();
        match decide_app_win_number(&app_windows, fg) {
            WinNumberAction::Launch => {
                self.note_launch(surface_idx, &app_id);
                launch_app_async(app_id);
            }
            WinNumberAction::Minimize => launcher::minimize(&app_windows),
            WinNumberAction::Activate(hwnd) => {
                // The rest of the group stays behind the chosen window.
                let mut order = vec![hwnd];
                order.extend(app_windows.iter().copied().filter(|&h| h != hwnd));
                launcher::activate(&order);
            }
        }
    }

    fn on_right_click(&mut self, surface_idx: usize, x_px: i32, y_px: i32) {
        self.cancel_pending_preview();
        self.hide_preview_now();
        self.hide_tooltip();
        self.close_widget_card();
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let hit = surface
            .layout
            .hit_test(x_px as f32 / dpi, y_px as f32 / dpi);

        // Right-click on the recycle bin widget empties it (Windows asks first).
        if let Some(BarHit::Extra(slot)) = hit {
            self.extras.secondary_click(slot);
            return;
        }

        // Right-click on Start opens the native Windows Win+X menu
        // anchored with its bottom-left just above the Start button.
        if hit == Some(BarHit::Start) {
            let win_origin = surface.win_origin;
            let screen = surface.monitor.screen;
            let start_rect = surface.layout.start.icon;
            let pill = surface.layout.pill;
            let bar_pos = self.config.bar.position;
            let (anchor, edge) = match bar_pos {
                BarPosition::Bottom => (
                    (
                        win_origin.x + (start_rect.x * dpi).round() as i32,
                        win_origin.y + (pill.y * dpi).round() as i32,
                    ),
                    launcher::QuickSettingsEdge::Bottom,
                ),
                BarPosition::Left => (
                    (
                        win_origin.x + ((pill.x + pill.width) * dpi).round() as i32,
                        win_origin.y + (start_rect.y * dpi).round() as i32,
                    ),
                    launcher::QuickSettingsEdge::Left,
                ),
                BarPosition::Right => (
                    (
                        win_origin.x + (pill.x * dpi).round() as i32,
                        win_origin.y + (start_rect.y * dpi).round() as i32,
                    ),
                    launcher::QuickSettingsEdge::Right,
                ),
            };
            if let Some(menu) = &mut self.context_menu {
                menu.hide();
            }
            self.menu_open = false;
            self.menu_surface = None;
            self.active_menu_target = None;
            launcher::open_win_x_at_edge(anchor, screen, edge);
            return;
        }

        self.open_menu_for(surface_idx, hit);
    }

    /// The menu of what is at `hit`, by the pointer.
    fn open_menu_for(&mut self, surface_idx: usize, hit: Option<BarHit>) {
        let Some(surface) = self.surfaces.get(surface_idx) else {
            return;
        };
        let dpi = surface.monitor.scale;
        let mut cursor = POINT::default();
        // SAFETY: Read-only query into our own buffer.
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let bar_top_y = surface.win_origin.y + (surface.layout.pill.y * dpi).round() as i32;
        let screen = surface.monitor.screen;

        let (entries, target) = if let Some(BarHit::App(app_idx)) = hit
            && let Some(app) = surface.apps.get(app_idx).cloned()
        {
            let app_windows: Vec<isize> = self
                .windows
                .iter()
                .filter(|w| w.app_id == app.id)
                .map(|w| w.hwnd)
                .collect();
            let pinned = self.roster.is_pinned(&app.id);
            let entries = app_menu_entries(&app.id, pinned, app_windows.len());
            (
                entries,
                PendingMenuTarget::App {
                    app_id: app.id,
                    pinned,
                    windows: app_windows,
                },
            )
        } else if matches!(
            hit,
            Some(
                BarHit::Clock
                    | BarHit::Bell
                    | BarHit::QuickSettings
                    | BarHit::TrayChevron
                    | BarHit::ShowDesktop
            )
        ) {
            (clock_menu_entries(), PendingMenuTarget::Bar)
        } else {
            (bar_menu_entries(), PendingMenuTarget::Bar)
        };

        if let Some(BarHit::TrayIcon(idx)) = hit {
            if let Some(item) = self.tray_on_bar.get(idx).cloned() {
                thread::spawn(move || tray::activate_tray_icon(&item, true));
            }
            return;
        }
        let bar_pos = self.config.bar.position;
        let (bar_edge_px, win_origin) = self
            .surfaces
            .get(surface_idx)
            .map(|s| (Self::bar_edge_px_for_surface(s, bar_pos), s.win_origin))
            .unwrap_or((bar_top_y, POINT::default()));
        let menu_center_x = self.context_menu.as_mut().and_then(|menu| {
            menu.show(
                &self.gfx,
                entries,
                bar_pos,
                (cursor.x, cursor.y),
                bar_edge_px,
                screen,
                dpi,
            )
            .ok()
        });
        if let Some(center_x) = menu_center_x {
            self.active_menu_target = Some(target);
            self.menu_open = true;
            self.menu_surface = Some(surface_idx);
            let along_origin = match bar_pos {
                BarPosition::Bottom => win_origin.x,
                BarPosition::Left | BarPosition::Right => win_origin.y,
            };
            self.menu_anchor_x_dip = Some((center_x - along_origin) as f32 / dpi);
            let _ = self.refresh_surface(surface_idx, false);
            self.ensure_anim_timer();
        }
    }

    fn close_context_menu(&mut self) {
        if let Some(menu) = &mut self.context_menu {
            menu.hide();
        }
        let prev_surface = self.menu_surface.take();
        self.menu_open = false;
        self.menu_anchor_x_dip = None;
        self.active_menu_target = None;
        if let Some(idx) = prev_surface
            && idx < self.surfaces.len()
        {
            let _ = self.refresh_surface(idx, false);
        }
        let any_revealed_outside = self
            .surfaces
            .iter()
            .any(|s| s.hidden_by_maximized && s.revealed_from_edge && !s.tracking_leave);
        if any_revealed_outside {
            self.arm_hide(HIDE_DELAY_MS);
        }
    }

    fn apply_menu_command(&mut self, cmd: u32) {
        let target = self.active_menu_target.take();
        self.close_context_menu();
        let Some(target) = target else {
            return;
        };
        match target {
            PendingMenuTarget::App {
                app_id,
                pinned,
                windows,
            } => match cmd {
                CMD_OPEN => launch_app_async(app_id),
                CMD_RUN_AS_ADMIN => launch_app_admin_async(app_id),
                CMD_OPEN_LOCATION => {
                    let _ = thread::Builder::new()
                        .name("pixel-isla-reveal".into())
                        .spawn(move || {
                            let _ = launcher::reveal(&app_id);
                        });
                }
                CMD_TOGGLE_PIN => {
                    if pinned {
                        self.roster.unpin(&app_id);
                    } else {
                        self.roster.pin(&app_id);
                    }
                    self.save_pins();
                    let _ = self.refresh_all_surfaces();
                }
                CMD_CLOSE_WINDOW => {
                    let fg = pixel_shell::tracker::foreground_window();
                    if let Some(hwnd) = pick_window_to_close(&windows, fg) {
                        launcher::close(&[hwnd]);
                    }
                }
                CMD_CLOSE_ALL => launcher::close(&windows),
                _ => {}
            },
            PendingMenuTarget::Bar => match cmd {
                CMD_SETTINGS => open_settings(),
                CMD_SHOW_DESKTOP => launcher::show_desktop(),
                CMD_TASK_MANAGER => launch_app_async("taskmgr.exe".into()),
                CMD_DISABLE_BAR => self.disable_bar_emergency(),
                CMD_QUIT => unsafe {
                    PostQuitMessage(0);
                },
                _ => {}
            },
        }
    }

    fn save_pins(&mut self) {
        self.config.pinned = self.roster.pinned().to_vec();
        self.save_config("lo anclado en la barra", |config, ours| {
            config.pinned.clone_from(&ours.pinned);
        });
    }

    /// Saves a part of our configuration. Another program may hold the file for a
    /// moment, so it tries again before giving up, and the log says it when it does.
    fn save_config(
        &self,
        what: &str,
        copy: impl Fn(&mut pixel_config::Config, &pixel_config::Config),
    ) {
        const TRIES: u32 = 4;
        for attempt in 1..=TRIES {
            let saved = pixel_config::update(&pixel_config::default_path(), |saved| {
                let mut config = saved.unwrap_or_else(|| self.config.clone());
                copy(&mut config, &self.config);
                Ok(config)
            });
            match saved {
                Ok(_) => return,
                Err(_) if attempt < TRIES => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => {
                    pixel_shell::log::line(&format!("No se pudo guardar {what}: {error}"));
                }
            }
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        if id == HOTKEY_EMERGENCY {
            self.disable_bar_emergency();
        } else if (HOTKEY_WIN_BASE..HOTKEY_WIN_BASE + 10).contains(&id) {
            let slot = (id - HOTKEY_WIN_BASE) as usize;
            if let Some(primary_idx) =
                primary_surface_index(self.surfaces.iter().map(|s| s.primary))
            {
                self.activate_by_win_number(primary_idx, slot);
            }
        }
    }

    fn on_shell_hook(&mut self, event: usize, hwnd_raw: isize) {
        self.recheck_other_island();
        let is_tracked = self.windows.iter().any(|w| w.hwnd == hwnd_raw);
        match classify_shell_hook(event, is_tracked) {
            ShellHookAction::Ignore => {}
            ShellHookAction::Foreground => self.on_foreground_changed(hwnd_raw),
            ShellHookAction::Language => {
                if self.refresh_input_language() {
                    let _ = self.refresh_all_surfaces();
                }
            }
            ShellHookAction::AttentionAndSync => {
                let fg = pixel_shell::tracker::foreground_window();
                if self.attention.request(hwnd_raw, fg) {
                    let _ = self.refresh_all_surfaces();
                }
                self.schedule_sync();
            }
            ShellHookAction::ForgetAttentionAndSync => {
                self.attention.acknowledge(hwnd_raw);
                self.schedule_sync();
            }
            ShellHookAction::Sync => self.schedule_sync(),
        }
    }

    fn on_foreground_changed(&mut self, hwnd_raw: isize) {
        // The WinEvent and the shell hook both announce the same change: one refresh.
        let now = Instant::now();
        let current = pixel_shell::tracker::foreground_window();
        if is_duplicate_foreground(self.last_foreground, current, now) {
            return;
        }
        self.last_foreground = Some((current, now));
        self.rehook_location(current);
        let _ = self.refresh_input_language();
        if hwnd_raw != 0 {
            self.attention.acknowledge(hwnd_raw);
            if !self.windows.iter().any(|w| w.hwnd == hwnd_raw) {
                self.schedule_sync();
            }
        }
        let _ = self.refresh_all_surfaces();
    }

    fn on_task_progress(&mut self, msg: u32, window: isize, value: isize) {
        let changed = if msg == taskband::SET_PROGRESS_STATE {
            self.progress.set_state(window, value)
        } else {
            self.progress.set_value(window, value.max(0) as usize)
        };
        if changed && !self.progress_armed {
            // SAFETY: A timer of our own window.
            let id = unsafe {
                SetTimer(
                    Some(self.host_hwnd),
                    TIMER_PROGRESS,
                    PROGRESS_REPAINT_MS,
                    None,
                )
            };
            self.progress_armed = id != 0;
        }
    }

    fn on_progress_timer(&mut self) {
        // SAFETY: A timer of our own window.
        unsafe {
            let _ = KillTimer(Some(self.host_hwnd), TIMER_PROGRESS);
        }
        self.progress_armed = false;
        let _ = self.refresh_all_surfaces();
    }

    fn schedule_sync(&self) {
        // SAFETY: Debounces bursts of window events into one sync pass.
        unsafe {
            let _ = SetTimer(Some(self.host_hwnd), TIMER_SYNC, 40, None);
        }
    }
}

/// Accumulates precision-touchpad / mouse wheel deltas and steps volume by ±2%
/// only for each full 120-unit detent (preserving fractional remainder).
fn accumulate_volume_wheel(current: u8, accum: &mut i32, delta: i16) -> Option<u8> {
    accumulate_wheel_steps(current, accum, delta, 2)
}

/// The same accumulator with the size of each detent chosen by the caller.
fn accumulate_wheel_steps(current: u8, accum: &mut i32, delta: i16, step: i32) -> Option<u8> {
    if delta == 0 {
        return None;
    }
    // Reset remainder if scroll direction reversed.
    if (*accum > 0 && delta < 0) || (*accum < 0 && delta > 0) {
        *accum = 0;
    }
    *accum += i32::from(delta);
    let notches = (*accum / 120).clamp(-10, 10);
    if notches == 0 {
        return None;
    }
    *accum -= notches * 120;
    let next = (i32::from(current) + notches * step).clamp(0, 100) as u8;
    Some(next)
}

/// Whether a foreground notification for `current` repeats the previous one.
fn is_duplicate_foreground(last: Option<(isize, Instant)>, current: isize, now: Instant) -> bool {
    last.is_some_and(|(hwnd, at)| hwnd == current && now.duration_since(at) < FOREGROUND_DEDUPE)
}

/// Whether surface `idx` must stay raised although its bar would hide: Alt+Tab
/// (global), or the menu / active preview / widget card opened from this very surface.
#[allow(clippy::too_many_arguments)]
fn surface_pinned_up(
    idx: usize,
    switching: bool,
    menu_open: bool,
    menu_surface: Option<usize>,
    preview_visible: bool,
    preview_surface: Option<usize>,
    card_open: bool,
    card_surface: Option<usize>,
) -> bool {
    switching
        || (menu_open && menu_surface == Some(idx))
        || (preview_visible && preview_surface == Some(idx))
        || (card_open && card_surface == Some(idx))
}

fn launch_app_async(app_id: String) {
    launcher::on_own_thread(move || launcher::open(&app_id));
}

fn launch_app_admin_async(app_id: String) {
    launcher::on_own_thread(move || launcher::open_as_admin(&app_id));
}

/// Which widget timers should be active given the bar and widget toggles.
fn desired_widget_timers(
    bar_enabled: bool,
    limits_enabled: bool,
    weather_enabled: bool,
) -> (bool, bool) {
    if !bar_enabled {
        (false, false)
    } else {
        (limits_enabled, weather_enabled)
    }
}

/// Whether releasing a click on `clicked` should open its card when `suppressed_at_down`
/// was already open (or just closed by the mouse hook) when the mouse button went down.
fn should_reopen_card_on_release(
    suppressed_at_down: Option<WidgetCardKind>,
    clicked: WidgetCardKind,
) -> bool {
    suppressed_at_down != Some(clicked)
}

/// What the hover watchdog does with one bar (see `BarApp::on_hover_watch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HoverWatch {
    /// The bar does not believe the pointer is on it: nothing to watch.
    Idle,
    /// The pointer is really there, or an icon is held (mouse captured): keep watching.
    Keep,
    /// The bar believes it is hovered but the pointer is elsewhere: deliver the leave.
    Leave,
}

fn hover_watch_verdict(believes_hovered: bool, held: bool, pointer_over: bool) -> HoverWatch {
    if !believes_hovered {
        HoverWatch::Idle
    } else if held || pointer_over {
        HoverWatch::Keep
    } else {
        HoverWatch::Leave
    }
}

/// Whether a revealed bar is waiting for a countdown that nobody started.
const fn hide_was_lost(revealed: bool, held_up: bool, armed: bool) -> bool {
    revealed && !held_up && !armed
}

/// Whether a bar is on screen. Over a game never, whatever holds it up.
const fn bar_wanted(under_fullscreen: bool, hidden: bool, held_up: bool) -> bool {
    !under_fullscreen && (!hidden || held_up)
}

/// Whether the bars were made for exactly these screens. The work area does not
/// count: the bar is placed by the bounds of the whole screen.
fn same_screens<'a>(
    bars: impl ExactSizeIterator<Item = (&'a Monitor, bool)>,
    now: &[(Monitor, bool)],
) -> bool {
    !now.is_empty()
        && bars.len() == now.len()
        && bars
            .zip(now)
            .all(|((bar, bar_primary), (monitor, primary))| {
                bar.screen == monitor.screen
                    && bar.scale == monitor.scale
                    && bar_primary == *primary
            })
}

/// Whether a screen gets the invisible strip that brings its hidden bar back.
const fn wants_edge_strip(hidden: bool, revealed: bool, under_fullscreen: bool) -> bool {
    hidden && !revealed && !under_fullscreen
}

/// Whether closing a widget card should arm `TIMER_HIDE` so the bar cannot stay stuck up.
fn should_arm_hide_after_card_close(
    hidden_by_maximized: bool,
    revealed_from_edge: bool,
    pointer_on_bar: bool,
    menu_open: bool,
) -> bool {
    hidden_by_maximized && revealed_from_edge && !pointer_on_bar && !menu_open
}

const BAR_LIMIT_PROVIDERS: [Provider; 3] =
    [Provider::Claude, Provider::Codex, Provider::Antigravity];

fn format_reset_short(resets_at: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    resets_at.map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
}

fn format_reset_card(
    resets_at: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Local>,
    text: &strings::Strings,
) -> Option<String> {
    use chrono::Datelike;
    let resets = resets_at?.with_timezone(&chrono::Local);
    let hm = resets.format("%H:%M").to_string();
    if resets.date_naive() == now.date_naive() {
        Some(text.bar_limits_today.replace("{time}", &hm))
    } else {
        let day = text.weekdays_short[resets.weekday().num_days_from_monday() as usize];
        Some(format!("{day} {hm}"))
    }
}

fn format_age_label(age: Option<Duration>, text: &strings::Strings) -> String {
    match age {
        Some(d) if d.as_secs() < 60 => text.island_now.to_owned(),
        Some(d) if d.as_secs() < 3600 => text
            .bar_limits_ago_min
            .replace("{n}", &(d.as_secs() / 60).to_string()),
        Some(d) => text
            .bar_limits_ago_hours
            .replace("{n}", &(d.as_secs() / 3600).to_string()),
        None => text.bar_limits_no_data.to_owned(),
    }
}

fn build_bar_limits_data(
    snap: &usage::Snapshot,
    active: ActiveProviders,
    now: chrono::DateTime<chrono::Local>,
) -> BarLimitsData {
    build_bar_limits_data_with(
        snap,
        active,
        now,
        std::time::SystemTime::now(),
        strings::text(),
    )
}

fn build_bar_limits_data_with(
    snap: &usage::Snapshot,
    active: ActiveProviders,
    now: chrono::DateTime<chrono::Local>,
    now_sys: std::time::SystemTime,
    text: &strings::Strings,
) -> BarLimitsData {
    let mut bar_items = Vec::new();
    let mut card_items = Vec::with_capacity(BAR_LIMIT_PROVIDERS.len());
    let now_utc = now.with_timezone(&chrono::Utc);

    for provider in BAR_LIMIT_PROVIDERS {
        let u = snap.get(provider);
        let age = u.fetched_at.and_then(|t| now_sys.duration_since(t).ok());
        let age_label = format_age_label(age, text);
        let is_fresh = age.is_some_and(|d| d <= LIMITS_STALE_AFTER);
        let has_data = u.state == UsageState::Ready && !u.windows.is_empty() && is_fresh;
        let window_valid = |w: &usage::Window| w.resets_at.is_none_or(|r| r > now_utc);

        let w5 = has_data
            .then(|| u.short_window())
            .flatten()
            .filter(|w| window_valid(w));
        let w7 = has_data
            .then(|| u.weekly_window_strict())
            .flatten()
            .filter(|w| window_valid(w));

        let card_rows = if !has_data {
            vec![
                BarLimitRow {
                    label: "5 h".to_owned(),
                    percent: None,
                    reset: None,
                },
                BarLimitRow {
                    label: "7 d".to_owned(),
                    percent: None,
                    reset: None,
                },
            ]
        } else if w5.is_some() || w7.is_some() {
            vec![
                BarLimitRow {
                    label: w5.map_or_else(|| "5 h".to_owned(), usage::Window::title),
                    percent: w5.map(|w| w.used_percent),
                    reset: w5.and_then(|w| format_reset_card(w.resets_at, now, text)),
                },
                BarLimitRow {
                    label: w7.map_or_else(|| "7 d".to_owned(), usage::Window::title),
                    percent: w7.map(|w| w.used_percent),
                    reset: w7.and_then(|w| format_reset_card(w.resets_at, now, text)),
                },
            ]
        } else {
            // Provider reports non-standard windows (e.g. Antigravity "Pro"/"Flash"
            // with minutes == 0): show the provider's own window names, never "5 h"/"7 d".
            u.windows
                .iter()
                .take(4)
                .map(|w| {
                    let valid = window_valid(w);
                    BarLimitRow {
                        label: w.title(),
                        percent: valid.then_some(w.used_percent),
                        reset: valid
                            .then(|| format_reset_card(w.resets_at, now, text))
                            .flatten(),
                    }
                })
                .collect()
        };

        let item = BarLimitItem {
            provider,
            name: provider.name(),
            percent_5h: w5.map(|w| w.used_percent),
            reset_5h_short: w5.and_then(|w| format_reset_short(w.resets_at)),
            age_label,
            card_rows,
        };
        if active.has(provider) {
            bar_items.push(item.clone());
        }
        card_items.push(item);
    }

    BarLimitsData {
        bar_items,
        card_items,
    }
}

/// Process whose location events the foreground hook should receive: none for
/// no window or for ourselves.
fn location_hook_target(foreground_pid: u32, own_pid: u32) -> Option<u32> {
    (foreground_pid != 0 && foreground_pid != own_pid).then_some(foreground_pid)
}

fn open_settings() {
    if let Ok(exe) = env::current_exe() {
        let settings = exe.with_file_name("pixel-isla-ajustes.exe");
        let _ = Command::new(settings).spawn();
    }
}

/// The hour and the date as the bar writes them: a side bar is narrow, so it has the
/// hour always with two digits and only the day and the month.
fn current_clock(position: BarPosition) -> (String, String) {
    let beside = position != BarPosition::Bottom;
    let date = if beside {
        system::day_month_text()
    } else {
        system::short_date_text()
    };
    (system::time_text(beside), date)
}

fn flyout_anchor_for_rect(
    win_origin: POINT,
    layout: &BarLayout,
    rect: pixel_core::layout::Rect,
    dpi: f32,
    pos: BarPosition,
) -> ((i32, i32), launcher::QuickSettingsEdge) {
    match pos {
        BarPosition::Bottom => {
            // Align the flyout's right edge with the bar's right end so the
            // visible panel sits directly above Quick Settings / Clock / Bell.
            let ax = win_origin.x + ((layout.pill.x + layout.pill.width) * dpi).round() as i32;
            let ay = win_origin.y + (layout.pill.y * dpi).round() as i32;
            ((ax, ay), launcher::QuickSettingsEdge::Bottom)
        }
        BarPosition::Left => {
            let ax = win_origin.x + ((layout.pill.x + layout.pill.width) * dpi).round() as i32;
            let ay = win_origin.y + ((rect.y + rect.height * 0.5) * dpi).round() as i32;
            ((ax, ay), launcher::QuickSettingsEdge::Left)
        }
        BarPosition::Right => {
            let ax = win_origin.x + (layout.pill.x * dpi).round() as i32;
            let ay = win_origin.y + ((rect.y + rect.height * 0.5) * dpi).round() as i32;
            ((ax, ay), launcher::QuickSettingsEdge::Right)
        }
    }
}

/// Milliseconds until the next minute boundary (+50 ms slack).
fn ms_until_next_minute() -> u32 {
    let now = chrono::Local::now();
    let secs = now.format("%S").to_string().parse::<u32>().unwrap_or(0);
    let remaining_secs = 60u32.saturating_sub(secs).max(1);
    remaining_secs * 1000 + 50
}

fn app_label(id: &str) -> String {
    let tail = id.rsplit(['\\', '/', '!']).next().unwrap_or(id);
    tail.strip_suffix(".exe")
        .or_else(|| tail.strip_suffix(".lnk"))
        .unwrap_or(tail)
        .to_owned()
}

/// Which screen (index into `screens`: its rectangle and whether it is the main
/// one) the keyboard acts on. `front` is the centre of the window in front, or
/// `None` when that window says nothing about a screen (the desktop, which
/// spans all of them, a minimized or vanished window); then the pointer decides,
/// and without it the main screen.
fn keyboard_surface_index(
    front: Option<(i32, i32)>,
    pointer: Option<(i32, i32)>,
    screens: &[(RECT, bool)],
) -> Option<usize> {
    let on_screen = |point: Option<(i32, i32)>| {
        let (x, y) = point?;
        screens.iter().position(|(screen, _)| {
            x >= screen.left && x < screen.right && y >= screen.top && y < screen.bottom
        })
    };
    on_screen(front)
        .or_else(|| on_screen(pointer))
        .or_else(|| primary_surface_index(screens.iter().map(|(_, primary)| *primary)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScreenAppClickAction {
    Launch,
    MinimizeLocal,
    ActivateLocal,
    MoveAndActivate(isize),
    PickerOnly,
}

/// Multi-monitor left-click policy:
/// - 2+ windows on the clicked bar's screen -> no-op (choose from preview).
/// - 1 window on the clicked bar's screen -> minimize if foreground, else activate.
/// - 0 windows on the clicked bar's screen, 1+ on another screen -> restore and
///   move the most recently used window (`other_windows[0]`) to this screen.
/// - 0 windows anywhere -> launch the app onto this screen.
fn decide_app_left_click_for_screen(
    local_windows: &[isize],
    other_windows: &[isize],
    foreground: isize,
) -> ScreenAppClickAction {
    match local_windows {
        [] => match other_windows.first().copied() {
            Some(mru) => ScreenAppClickAction::MoveAndActivate(mru),
            None => ScreenAppClickAction::Launch,
        },
        [only] => {
            if *only == foreground {
                ScreenAppClickAction::MinimizeLocal
            } else {
                ScreenAppClickAction::ActivateLocal
            }
        }
        _ => ScreenAppClickAction::PickerOnly,
    }
}

fn monitor_work_rect(monitor: &Monitor) -> RECT {
    RECT {
        left: monitor.work_left,
        top: monitor.work_top,
        right: monitor.work_right,
        bottom: monitor.work_bottom,
    }
}

fn window_on_monitor(hwnd: isize, screen: RECT) -> bool {
    if let Some((rect, _)) = pixel_shell::tracker::screen_rect(hwnd) {
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        return cx >= screen.left && cx < screen.right && cy >= screen.top && cy < screen.bottom;
    }
    // Minimized windows have no visible screen rect; ask Windows which monitor owns them.
    pixel_shell::window_move::window_monitor_rect(hwnd).is_some_and(|mon| mon == screen)
}

/// Whether pointer hover changes may hide or schedule a regular tooltip.
/// While the «file not supported» notice timer is running, mouse motion leaves it intact.
fn should_update_hover_tooltip(drop_rejected_active: bool) -> bool {
    !drop_rejected_active
}

/// Resolves the current bar slot index for a given `app_id`, so an asynchronous
/// «file not supported» notice points to the right icon even if the bar changed.
fn find_app_slot_by_id(apps: &[BarRenderApp], app_id: &str) -> Option<usize> {
    apps.iter().position(|a| a.id.eq_ignore_ascii_case(app_id))
}

fn create_host_window() -> Result<HWND> {
    // SAFETY: Creates a hidden message-only/top-level coordinator window on the UI thread.
    unsafe {
        let module = GetModuleHandleW(None)?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            BAR_WINDOW_CLASS,
            w!("Pixel Isla"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )
        .context("no se pudo crear la ventana coordinadora de Pixel Isla")
    }
}

fn register_classes() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registrations with valid wndprocs.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let host = WNDCLASSW {
                lpfnWndProc: Some(host_wndproc),
                hInstance: module.into(),
                lpszClassName: BAR_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&host);

            let surface = WNDCLASSW {
                lpfnWndProc: Some(surface_wndproc),
                hInstance: module.into(),
                lpszClassName: BAR_SURFACE_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&surface);
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskbarRestoreMode {
    GiveBack,
    GiveBackOnExit,
}

/// Always restore the Windows taskbar on disable/emergency/shutdown, even if
/// `taskbar_taken` is `false` (`take_over()` can hide the taskbar and return `false`).
fn should_restore_taskbar(mode: TaskbarRestoreMode, _taskbar_taken: bool) -> bool {
    matches!(
        mode,
        TaskbarRestoreMode::GiveBack | TaskbarRestoreMode::GiveBackOnExit
    )
}

fn merge_taskbar_taken(previous: bool, take_over_result: bool) -> bool {
    previous || take_over_result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WinEventAction {
    Ignore,
    MinimizeStart,
    MinimizeEnd,
    Foreground,
    ForegroundGeometry,
    CloakChanged,
}

fn classify_win_event(
    event: u32,
    hwnd: isize,
    object: i32,
    child: i32,
    foreground_hwnd: isize,
) -> WinEventAction {
    if object != OBJID_WINDOW.0 {
        return WinEventAction::Ignore;
    }
    match event {
        EVENT_SYSTEM_MINIMIZESTART => WinEventAction::MinimizeStart,
        EVENT_SYSTEM_MINIMIZEEND => WinEventAction::MinimizeEnd,
        EVENT_SYSTEM_FOREGROUND => WinEventAction::Foreground,
        EVENT_OBJECT_LOCATIONCHANGE => {
            if child == 0 && hwnd != 0 && hwnd == foreground_hwnd {
                WinEventAction::ForegroundGeometry
            } else {
                WinEventAction::Ignore
            }
        }
        EVENT_SYSTEM_MOVESIZEEND => WinEventAction::ForegroundGeometry,
        EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED => WinEventAction::CloakChanged,
        _ => WinEventAction::Ignore,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellHookAction {
    Ignore,
    Foreground,
    Language,
    AttentionAndSync,
    ForgetAttentionAndSync,
    Sync,
}

fn classify_shell_hook(event: usize, is_tracked: bool) -> ShellHookAction {
    match event {
        HSHELL_WINDOWACTIVATED | HSHELL_RUDEAPPACTIVATED => ShellHookAction::Foreground,
        HSHELL_LANGUAGE => ShellHookAction::Language,
        HSHELL_REDRAW if is_tracked => ShellHookAction::Ignore,
        HSHELL_REDRAW | HSHELL_WINDOWCREATED => ShellHookAction::Sync,
        HSHELL_FLASH => ShellHookAction::AttentionAndSync,
        HSHELL_WINDOWDESTROYED => ShellHookAction::ForgetAttentionAndSync,
        _ => ShellHookAction::Ignore,
    }
}

/// Picks the single window to close for «Cerrar ventana»: the foreground window
/// if it belongs to this app, otherwise the first window of the app.
fn pick_window_to_close(windows: &[isize], foreground: isize) -> Option<isize> {
    if foreground != 0 && windows.contains(&foreground) {
        Some(foreground)
    } else {
        windows.first().copied()
    }
}

/// Returns the index of the primary display surface (falling back to 0 if any exist).
fn primary_surface_index(primaries: impl IntoIterator<Item = bool>) -> Option<usize> {
    let mut first = None;
    for (idx, is_primary) in primaries.into_iter().enumerate() {
        if first.is_none() {
            first = Some(idx);
        }
        if is_primary {
            return Some(idx);
        }
    }
    first
}

/// Top-left corner of a bar window `size_px` big on `screen`. A bottom bar is centred
/// along the bottom edge; a column is centred along the left or right edge. `drop_px`
/// moves it toward (and past) its screen edge, which is how it slides out of sight.
fn bar_window_origin(
    position: BarPosition,
    screen: RECT,
    size_px: (i32, i32),
    drop_px: i32,
) -> (i32, i32) {
    let (w_px, h_px) = size_px;
    let centred_y = screen.top + ((screen.bottom - screen.top) - h_px) / 2;
    match position {
        BarPosition::Bottom => (
            screen.left + ((screen.right - screen.left) - w_px) / 2,
            screen.bottom - h_px + drop_px,
        ),
        BarPosition::Left => (screen.left - drop_px, centred_y),
        BarPosition::Right => (screen.right - w_px + drop_px, centred_y),
    }
}

/// Screen-pixel anchor of a popup for the bar element `rect` of `surface`'s window.
/// `lift_dip` pushes the edge that far toward the screen centre (the dock bulge).
fn popup_anchor(
    surface: &BarSurface,
    rect: pixel_core::layout::Rect,
    lift_dip: f32,
) -> anchor::PopupAnchor {
    let layout = &surface.layout;
    let dpi = surface.monitor.scale;
    let origin = surface.win_origin;
    let px = |dip: f32| (dip * dpi).round() as i32;
    match layout.position {
        BarPosition::Bottom => anchor::PopupAnchor {
            position: BarPosition::Bottom,
            along: origin.x + px(rect.x + rect.width * 0.5),
            edge: origin.y + px(layout.pill.y - lift_dip),
        },
        BarPosition::Left => anchor::PopupAnchor {
            position: BarPosition::Left,
            along: origin.y + px(rect.y + rect.height * 0.5),
            edge: origin.x + px(layout.pill.x + layout.pill.width + lift_dip),
        },
        BarPosition::Right => anchor::PopupAnchor {
            position: BarPosition::Right,
            along: origin.y + px(rect.y + rect.height * 0.5),
            edge: origin.x + px(layout.pill.x - lift_dip),
        },
    }
}

/// The slot of tray icon `idx` inside the tray strip `tray`.
fn tray_icon_rect(
    layout: &BarLayout,
    tray: pixel_core::layout::Rect,
    idx: usize,
    pitch: f32,
) -> pixel_core::layout::Rect {
    if layout.is_column() {
        pixel_core::layout::Rect {
            y: tray.y + idx as f32 * pitch,
            height: pitch,
            ..tray
        }
    } else {
        pixel_core::layout::Rect {
            x: tray.x + idx as f32 * pitch,
            width: pitch,
            ..tray
        }
    }
}

/// Returns whether a client-local DIP point lies on the interactive pill (including
/// any active top bulge) or on any (possibly magnified) app icon, rather than the
/// transparent headroom above.
fn is_point_in_interactive_area(layout: &BarLayout, x_dip: f32, y_dip: f32) -> bool {
    // A column answers like the bottom bar it was turned from.
    if let Some(virt) = &layout.virt {
        let (vx, vy) = layout.to_virtual(x_dip, y_dip);
        return is_point_in_interactive_area(virt, vx, vy);
    }
    let contains = |r: pixel_core::layout::Rect| {
        x_dip >= r.x && x_dip < r.x + r.width && y_dip >= r.y && y_dip < r.y + r.height
    };
    if contains(layout.pill) {
        return true;
    }
    if x_dip >= layout.pill.x
        && x_dip < layout.pill.x + layout.pill.width
        && y_dip >= layout.pill.y - layout.bulge_lift_at(x_dip)
        && y_dip < layout.pill.y + layout.pill.height
    {
        return true;
    }
    std::iter::once(&layout.start)
        .chain(layout.apps.iter())
        .chain(layout.overflow.iter())
        .chain(layout.webs.iter())
        .any(|slot| contains(slot.hit))
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 {
        diag::win_event(diag::WE_IGNORED);
        return;
    }
    let foreground = if event == EVENT_OBJECT_LOCATIONCHANGE && id_child == 0 {
        pixel_shell::tracker::foreground_window()
    } else {
        0
    };
    let action = classify_win_event(event, hwnd.0 as isize, id_object, id_child, foreground);
    if action == WinEventAction::Ignore {
        diag::win_event(diag::WE_IGNORED);
        return;
    }
    let host = HOST_HWND.load(Ordering::Acquire);
    if host == 0 {
        return;
    }
    let host_hwnd = HWND(host as *mut _);
    match action {
        WinEventAction::Ignore => {}
        WinEventAction::MinimizeStart | WinEventAction::MinimizeEnd => {
            diag::win_event(if action == WinEventAction::MinimizeStart {
                diag::WE_MINIMIZE_START
            } else {
                diag::WE_MINIMIZE_END
            });
            // SAFETY: Lightweight notification posted to our own coordinator window.
            unsafe {
                let _ = PostMessageW(Some(host_hwnd), MSG_SYNC_NOW, WPARAM(0), LPARAM(0));
            }
        }
        WinEventAction::Foreground => {
            diag::win_event(diag::WE_FOREGROUND);
            pixel_shell::switcher::note_front(hwnd.0 as isize);
            if pixel_shell::tracker::is_task_switcher(hwnd) {
                unsafe {
                    let _ = PostMessageW(Some(host_hwnd), MSG_TASK_SWITCHER, WPARAM(0), LPARAM(0));
                }
            } else if taskbar::is_hidden(hwnd)
                && !launcher::opening_hidden_icons()
                && !launcher::opening_win_x()
                && !launcher::is_win_x_open()
            {
                unsafe {
                    let _ = PostMessageW(
                        Some(host_hwnd),
                        MSG_LEAVE_HIDDEN_TASKBAR,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            } else if !pixel_shell::tracker::is_switch_transient(hwnd) {
                // SAFETY: Immediate foreground notification without timer delay.
                unsafe {
                    let _ = PostMessageW(
                        Some(host_hwnd),
                        MSG_FOREGROUND,
                        WPARAM(hwnd.0 as usize),
                        LPARAM(0),
                    );
                }
            }
        }
        WinEventAction::ForegroundGeometry => {
            diag::win_event(if event == EVENT_OBJECT_LOCATIONCHANGE {
                diag::WE_LOCATION
            } else {
                diag::WE_MOVESIZE
            });
            // SAFETY: Coalesces resize/move bursts of the foreground window without polling apps.
            unsafe {
                let _ = SetTimer(Some(host_hwnd), TIMER_FULLSCREEN, 40, None);
            }
        }
        WinEventAction::CloakChanged => {
            // System windows (Start, flyouts, shell hosts) hiding or appearing
            // are not app windows: no sync, no refresh.
            if !pixel_shell::tracker::is_listed_app_window(hwnd.0 as isize) {
                diag::win_event(diag::WE_IGNORED);
                return;
            }
            diag::win_event(diag::WE_CLOAK);
            // SAFETY: Coalesces virtual-desktop switch bursts into one sync pass.
            unsafe {
                let _ = SetTimer(Some(host_hwnd), TIMER_SYNC, 40, None);
            }
        }
    }
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == HEALTH_CHECK {
        let ok = STATE.with(|slot| {
            let Ok(guard) = slot.try_borrow() else {
                // UI thread is currently executing a handler; it is alive.
                return true;
            };
            if let Some(app) = guard.as_ref()
                && let Err(error) = app.gfx.check_device()
            {
                recovery::graphics_error(&error);
                return false;
            }
            true
        });
        return LRESULT(isize::from(ok));
    }

    if msg != 0 && msg == MSG_CONFIG.get() {
        diag::msg(diag::MSG_IDX_CONFIG);
        STATE.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(app) = guard.as_mut()
            {
                let _ = app.reload_config();
            }
        });
        return LRESULT(0);
    }

    if msg != 0 && msg == MSG_SHELL.get() {
        diag::msg(diag::MSG_IDX_SHELL);
        STATE.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(app) = guard.as_mut()
            {
                app.on_shell_hook(wparam.0, lparam.0);
            }
        });
        return LRESULT(0);
    }

    if msg != 0 && msg == MSG_TASKBAR_CREATED.get() {
        STATE.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(app) = guard.as_mut()
                && app.config.bar.enabled
            {
                app.taskbar_attempts = 0;
                let _ = taskband::claim(app.host_hwnd);
                let _ = app.request_taskbar(true);
            }
        });
        return LRESULT(0);
    }

    if msg == taskband::SET_OVERLAY_ICON {
        STATE.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(app) = guard.as_mut()
            {
                let target = wparam.0 as isize;
                let has_icon = lparam.0 != 0;
                let fg = pixel_shell::tracker::foreground_window();
                let changed = if has_icon {
                    app.attention.request(target, fg)
                } else {
                    app.attention.acknowledge(target)
                };
                if changed {
                    let _ = app.refresh_all_surfaces();
                }
            }
        });
        return LRESULT(0);
    }

    if matches!(
        msg,
        taskband::SET_PROGRESS_VALUE | taskband::SET_PROGRESS_STATE
    ) {
        let taken = STATE.with(|slot| {
            slot.try_borrow_mut().is_ok_and(|mut guard| {
                if let Some(app) = guard.as_mut() {
                    app.take_waiting_progress();
                    app.on_task_progress(msg, wparam.0 as isize, lparam.0);
                }
                true
            })
        });
        if !taken {
            // Busy: again in a moment, or a finished task would leave its mark forever.
            // Posting it back at once would spin for as long as the bar is busy.
            WAITING_PROGRESS.with(|calls| {
                calls
                    .borrow_mut()
                    .push_back((msg, wparam.0 as isize, lparam.0));
            });
            // SAFETY: One-shot timer of our own window.
            unsafe { SetTimer(Some(hwnd), TIMER_PROGRESS_RETRY, 50, None) };
        }
        return LRESULT(0);
    }

    if taskband::CALLS.contains(&msg) {
        diag::msg(diag::MSG_IDX_TASKBAND);
        return LRESULT(0);
    }

    match msg {
        MSG_SYNC_NOW => {
            diag::msg(diag::MSG_IDX_SYNC_NOW);
            STATE.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(app) = guard.as_ref()
                {
                    app.schedule_sync();
                }
            });
            LRESULT(0)
        }
        MSG_FOREGROUND => {
            diag::msg(diag::MSG_IDX_FOREGROUND);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_foreground_changed(wparam.0 as isize);
                }
            });
            LRESULT(0)
        }
        MSG_TASKBAR_TAKEN => {
            diag::msg(diag::MSG_IDX_TASKBAR_TAKEN);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    let _ = app.on_taskbar_taken(wparam.0 != 0, lparam.0 != 0);
                }
            });
            LRESULT(0)
        }
        MSG_LEAVE_HIDDEN_TASKBAR => {
            diag::msg(diag::MSG_IDX_LEAVE_HIDDEN);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.leave_hidden_taskbar();
                }
            });
            LRESULT(0)
        }
        MSG_TASK_SWITCHER => {
            diag::msg(diag::MSG_IDX_SWITCHER);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.task_switcher_opened();
                }
            });
            LRESULT(0)
        }
        MSG_ICON_READY => {
            diag::msg(diag::MSG_IDX_ICON_READY);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.drain_loaded_icons();
                }
            });
            LRESULT(0)
        }
        edge_watch::CHANGED => {
            diag::msg(diag::MSG_IDX_EDGE_CHANGED);
            edge_watch::acknowledge();
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_edge_changed(wparam.0 as isize);
                }
            });
            LRESULT(0)
        }
        thumbnails::MSG_PREVIEW_DISMISS => {
            diag::msg(diag::MSG_IDX_PREVIEW_DISMISS);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.hide_preview_now();
                }
            });
            LRESULT(0)
        }
        thumbnails::MSG_PREVIEW_LEAVE => {
            diag::msg(diag::MSG_IDX_PREVIEW_LEAVE);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_preview_leave();
                }
            });
            LRESULT(0)
        }
        thumbnails::MSG_PREVIEW_ENTER => {
            diag::msg(diag::MSG_IDX_PREVIEW_ENTER);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_preview_enter();
                }
            });
            LRESULT(0)
        }
        thumbnails::MSG_PREVIEW_HOVER => {
            diag::msg(diag::MSG_IDX_PREVIEW_HOVER);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && let Some(preview) = &mut app.preview
                {
                    let _ = preview.repaint_hover(&app.gfx);
                }
            });
            LRESULT(0)
        }
        menu::MSG_MENU_COMMAND => {
            diag::msg(diag::MSG_IDX_MENU_CMD);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.apply_menu_command(wparam.0 as u32);
                }
            });
            LRESULT(0)
        }
        menu::MSG_MENU_CLOSE => {
            diag::msg(diag::MSG_IDX_MENU_CLOSE);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.close_context_menu();
                }
            });
            LRESULT(0)
        }
        menu::MSG_MENU_HOVER_REFRESH => {
            diag::msg(diag::MSG_IDX_MENU_HOVER);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && let Some(menu) = &mut app.context_menu
                {
                    let _ = menu.repaint(&app.gfx);
                }
            });
            LRESULT(0)
        }
        MSG_USAGE_BAR => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_usage_updated();
                }
            });
            LRESULT(0)
        }
        weather::MSG_WEATHER_READY => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_weather_ready();
                }
            });
            LRESULT(0)
        }
        webs::MSG_WEB_ICON_READY => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_web_icon_ready();
                }
            });
            LRESULT(0)
        }
        widget_card::MSG_WIDGET_CARD_CLOSE => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.close_widget_card();
                }
            });
            LRESULT(0)
        }
        start_menu::MSG_START_CLOSE => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && let Some(start) = &mut app.start_popup
                {
                    if start.is_open() {
                        app.start_closed_at = Some(Instant::now());
                    }
                    start.begin_close();
                    app.ensure_anim_timer();
                }
            });
            LRESULT(0)
        }
        start_menu::MSG_START_REPAINT => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && let Some(start) = &mut app.start_popup
                {
                    let _ = start.repaint(&app.gfx);
                }
            });
            LRESULT(0)
        }
        start_menu::MSG_START_PINS => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_start_changes();
                }
            });
            LRESULT(0)
        }
        start_menu::MSG_START_INDEX_READY => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && let Some(start) = &mut app.start_popup
                {
                    start.poll_index(&app.gfx);
                }
            });
            LRESULT(0)
        }
        tray_popup::MSG_TRAY_CLOSE => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    for grid in [&mut app.tray_popup, &mut app.overflow_popup]
                        .into_iter()
                        .flatten()
                    {
                        grid.dismiss();
                    }
                    app.ensure_anim_timer();
                }
            });
            LRESULT(0)
        }
        tray_popup::MSG_TRAY_REPAINT => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    for grid in [&mut app.tray_popup, &mut app.overflow_popup]
                        .into_iter()
                        .flatten()
                    {
                        let _ = grid.repaint(&app.gfx);
                    }
                }
            });
            LRESULT(0)
        }
        tray_popup::MSG_OVERFLOW_PICK => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_overflow_pick(wparam.0, lparam.0 != 0);
                }
            });
            LRESULT(0)
        }
        key_hook::MSG_HOOK_ALT_TAB => {
            // The hook counts what the interface answers (heartbeat); a command
            // posted before the hook gave up on a stuck interface is stale.
            let delivered = STATE.with(|slot| {
                let Ok(mut guard) = slot.try_borrow_mut() else {
                    return false;
                };
                let stale = key_hook::alt_tab_command_received();
                if let Some(app) = guard.as_mut()
                    && let Some(command) = key_hook::alt_tab_command(wparam.0)
                {
                    if stale {
                        app.alt_tab_command(pixel_core::alt_tab_keys::AltTabCommand::Cancel);
                    } else {
                        app.alt_tab_command(command);
                    }
                }
                true
            });
            if !delivered {
                // Re-entrant call (inside another handler): do not lose the order.
                requeue(hwnd, msg, wparam, lparam);
            }
            LRESULT(0)
        }
        crate::alt_tab::MSG_CLICK
        | crate::alt_tab::MSG_HOVER
        | crate::alt_tab::MSG_TICK
        | crate::alt_tab::MSG_WHEEL => {
            let delivered = STATE.with(|slot| {
                let Ok(mut guard) = slot.try_borrow_mut() else {
                    return false;
                };
                if let Some(app) = guard.as_mut() {
                    app.alt_tab_window_event(msg, wparam.0);
                }
                true
            });
            if !delivered {
                requeue(hwnd, msg, wparam, lparam);
            }
            LRESULT(0)
        }
        key_hook::MSG_HOOK_WIN_NUMBER => {
            let slot_idx = wparam.0;
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                    && let Some(idx) = app.active_surface_index()
                {
                    app.activate_by_win_number(idx, slot_idx);
                }
            });
            LRESULT(0)
        }
        key_hook::MSG_HOOK_TOGGLE_START => {
            handle_toggle_start_from_key(hwnd, Some(wparam.0 != 0));
            LRESULT(0)
        }
        MSG_MEDIA => {
            diag::msg(diag::MSG_IDX_MEDIA);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.update_song_timer();
                    app.widgets_cache_valid = false;
                    let _ = app.refresh_all_surfaces();
                }
            });
            LRESULT(0)
        }
        extras::MSG_BIN
        | extras::MSG_MIC
        | extras::MSG_PRIVACY
        | extras::MSG_DEVICES
        | extras::MSG_TIMER_FILE
        | extras::MSG_GITHUB
        | extras::MSG_FOLLOWERS
        | extras::MSG_VIEWS => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_extras_message(msg);
                }
            });
            LRESULT(0)
        }
        MSG_STATUS => {
            diag::msg(diag::MSG_IDX_STATUS);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_status_changed();
                }
            });
            LRESULT(0)
        }
        MSG_TRAY_UPDATED => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_tray_updated();
                }
            });
            LRESULT(0)
        }
        MSG_DROP_REJECTED => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    let last = app
                        .drop_rejected_queue
                        .lock()
                        .ok()
                        .and_then(|mut q| q.drain(..).next_back());
                    if let Some((surface_idx, app_id)) = last {
                        app.show_drop_rejected(surface_idx, &app_id);
                    }
                }
            });
            LRESULT(0)
        }
        WM_HOTKEY => {
            diag::msg(diag::MSG_IDX_HOTKEY);
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_hotkey(wparam.0 as i32);
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            let timer = wparam.0;
            if timer == TIMER_DIAG {
                diag::flush_report();
                return LRESULT(0);
            }
            if timer == TIMER_START_RETRY {
                handle_toggle_start_from_key(hwnd, None);
                return LRESULT(0);
            }
            diag::timer(timer);
            if timer == TIMER_PROGRESS_RETRY {
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut() {
                        // SAFETY: Our own timer.
                        let _ = unsafe { KillTimer(Some(hwnd), TIMER_PROGRESS_RETRY) };
                        if let Some(app) = guard.as_mut() {
                            app.take_waiting_progress();
                        }
                    }
                });
                return LRESULT(0);
            }
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    match timer {
                        TIMER_SYNC => {
                            unsafe {
                                let _ = KillTimer(Some(app.host_hwnd), TIMER_SYNC);
                            }
                            app.sync_windows();
                            let _ = app.refresh_all_surfaces();
                            // A window behind may have closed, opened or changed desktop.
                            pixel_shell::cover::recheck_all();
                        }
                        id if extras::Extras::owns_timer(id) => app.on_extras_timer(id),
                        TIMER_CLOCK => app.on_clock_tick(),
                        TIMER_PROGRESS => app.on_progress_timer(),
                        TIMER_ANIM => app.on_anim_tick(),
                        TIMER_METAL => app.on_metal_tick(),
                        TIMER_PREVIEW => app.show_pending_preview(),
                        TIMER_PREVIEW_HIDE => app.on_preview_hide_timer(),
                        TIMER_TOOLTIP => app.show_pending_tooltip(),
                        TIMER_DROP_REJECTED_HIDE => app.hide_tooltip(),
                        TIMER_FRAME => app.on_frame_timer(),
                        TIMER_HIDE => app.on_hide_timer(),
                        TIMER_HOVER_WATCH => app.on_hover_watch(),
                        TIMER_SWITCHER => app.check_task_switcher(),
                        TIMER_TASKBAR_RETRY => {
                            unsafe {
                                let _ = KillTimer(Some(app.host_hwnd), TIMER_TASKBAR_RETRY);
                            }
                            if app.config.bar.enabled {
                                let _ = app.request_taskbar(true);
                            }
                        }
                        TIMER_SCREENS => app.on_screens_settled(),
                        TIMER_FULLSCREEN => {
                            unsafe {
                                let _ = KillTimer(Some(app.host_hwnd), TIMER_FULLSCREEN);
                            }
                            let _ = app.refresh_all_surfaces();
                        }
                        TIMER_USAGE_BAR => {
                            if app.config.bar.enabled && app.config.bar.widgets.limits {
                                app.usage_active = usage::active_providers();
                                app.usage_monitor.refresh(Refresh::Scheduled);
                            }
                            app.sync_widget_timers();
                        }
                        TIMER_WEATHER => {
                            unsafe {
                                let _ = KillTimer(Some(app.host_hwnd), TIMER_WEATHER);
                            }
                            // Also collects a reading whose message was lost.
                            app.on_weather_ready();
                        }
                        _ => {}
                    }
                }
            });
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            if matches!(wparam.0 as u32, WTS_SESSION_LOCK | WTS_SESSION_UNLOCK) {
                key_hook::reset_state();
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                        && let Some(alt_tab) = &mut app.alt_tab
                    {
                        alt_tab.hide();
                    }
                });
                if wparam.0 as u32 == WTS_SESSION_UNLOCK {
                    STATE.with(|slot| {
                        if let Ok(guard) = slot.try_borrow()
                            && let Some(app) = guard.as_ref()
                            && let Some(hook) = &app.key_hook
                        {
                            hook.reinstall();
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_display_changed();
                }
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE if wparam.0 == SPI_SETDESKWALLPAPER => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    for surface in &app.surfaces {
                        let _ = app.gfx.refresh_backdrops(surface.scene.root());
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Whether a press on the bar found the own Start open: it still is, or this
/// same press has just closed it (the mouse hook runs before the bar hears it).
fn press_found_start_open(open: bool, closed_ago: Option<Duration>) -> bool {
    open || closed_ago.is_some_and(|ago| ago < Duration::from_millis(250))
}

/// `was_open`: whether the own Start was open when the key went down; `None`
/// when it is the retry timer, which goes on with the last press.
fn handle_toggle_start_from_key(hwnd: HWND, was_open: Option<bool>) {
    thread_local! {
        static START_WAS_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static START_RETRY_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    let from_timer = was_open.is_none();
    if let Some(open) = was_open {
        START_RETRY_COUNT.with(|c| c.set(0));
        START_WAS_OPEN.with(|c| c.set(open));
    }
    let was_open = START_WAS_OPEN.with(std::cell::Cell::get);
    let outcome = STATE.with(|slot| {
        let mut guard = slot.try_borrow_mut().ok()?;
        let app = guard.as_mut()?;
        Some(app.toggle_own_start_from_key(was_open))
    });
    match outcome {
        Some(Ok(())) => {
            START_RETRY_COUNT.with(|c| c.set(0));
            // SAFETY: Kills our own retry timer if armed.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_START_RETRY);
            }
        }
        Some(Err(why)) => {
            START_RETRY_COUNT.with(|c| c.set(0));
            // SAFETY: Kills our own retry timer if armed.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_START_RETRY);
            }
            pixel_shell::log::line(&format!(
                "Inicio propio: la tecla Win no pudo alternarlo ({why}); abriendo el Inicio de Windows como respaldo"
            ));
            launcher::open_start_menu();
        }
        None => {
            let attempt = START_RETRY_COUNT.with(|c| {
                let next = c.get() + 1;
                c.set(next);
                next
            });
            if attempt <= START_TOGGLE_RETRIES {
                if !from_timer {
                    // SAFETY: Arms a 15 ms retry timer on our coordinator window.
                    unsafe {
                        let _ =
                            SetTimer(Some(hwnd), TIMER_START_RETRY, START_TOGGLE_RETRY_MS, None);
                    }
                }
            } else {
                START_RETRY_COUNT.with(|c| c.set(0));
                // SAFETY: Stops our retry timer after exhausting attempts.
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_START_RETRY);
                }
                pixel_shell::log::line(
                    "Inicio propio: la tecla Win no pudo alternarlo: la interfaz siguió ocupada",
                );
            }
        }
    }
}

unsafe extern "system" fn surface_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw_idx = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    let surface_idx = (raw_idx > 0).then_some((raw_idx - 1) as usize);

    match msg {
        WM_NCHITTEST => {
            if let Some(idx) = surface_idx {
                let x_screen = (lparam.0 & 0xFFFF) as i16 as i32;
                let y_screen = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let hit_client = STATE.with(|slot| {
                    let Ok(guard) = slot.try_borrow() else {
                        return false;
                    };
                    let Some(app) = guard.as_ref() else {
                        return false;
                    };
                    let Some(surface) = app.surfaces.get(idx) else {
                        return false;
                    };
                    let x_dip = (x_screen - surface.win_origin.x) as f32 / surface.monitor.scale;
                    let y_dip = (y_screen - surface.win_origin.y) as f32 / surface.monitor.scale;
                    is_point_in_interactive_area(&surface.layout, x_dip, y_dip)
                });
                return LRESULT(if hit_client {
                    HTCLIENT as isize
                } else {
                    HTTRANSPARENT as isize
                });
            }
            LRESULT(HTTRANSPARENT as isize)
        }
        WM_MOUSEMOVE => {
            if let Some(idx) = surface_idx {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_pointer_move(idx, x, y);
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(idx) = surface_idx {
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_pointer_leave(idx);
                    }
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(idx) = surface_idx {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_left_down(idx, x, y);
                    }
                });
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    if let Some(drag) = app.drag.take()
                        && drag.changed
                    {
                        app.save_pins();
                    }
                    let count = app.surfaces.len();
                    for idx in 0..count {
                        if app.surfaces[idx].pressed_app.take().is_some() {
                            // The dock was frozen while pressed: let it finish.
                            if !app.surfaces[idx].hover_anim.is_settled() {
                                app.ensure_anim_timer();
                            }
                            let _ = app.refresh_surface(idx, false);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(idx) = surface_idx {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_left_click(idx, x, y);
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(idx) = surface_idx {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                let x_screen = (lparam.0 & 0xFFFF) as i16 as i32;
                let y_screen = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_mouse_wheel(idx, x_screen, y_screen, delta);
                    }
                });
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DROPFILES => {
            if let Some(idx) = surface_idx {
                let hdrop = windows::Win32::UI::Shell::HDROP(wparam.0 as *mut _);
                let ((x_px, y_px), files) = drop_target::take_dropped_files(hdrop);
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_drop_files(idx, x_px, y_px, files);
                    }
                });
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => LRESULT(0),
        WM_RBUTTONUP => {
            if let Some(idx) = surface_idx {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                STATE.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(app) = guard.as_mut()
                    {
                        app.on_right_click(idx, x, y);
                    }
                });
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(app) = guard.as_mut()
                {
                    app.on_display_changed();
                }
            });
            LRESULT(0)
        }
        MSG_APPBAR => {
            diag::msg(diag::MSG_IDX_APPBAR);
            // ABN_FULLSCREENAPP or position change -> sync bar visibility.
            STATE.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(app) = guard.as_ref()
                {
                    app.schedule_sync();
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT {
        left: 100,
        top: 50,
        right: 2100,
        bottom: 1130,
    };

    #[test]
    fn the_press_that_closes_the_start_is_not_a_request_to_open_it() {
        let ms = std::time::Duration::from_millis;
        assert!(super::press_found_start_open(true, None));
        assert!(super::press_found_start_open(false, Some(ms(10))));
        // Closed a while ago, or never open: the click opens it.
        assert!(!super::press_found_start_open(false, Some(ms(250))));
        assert!(!super::press_found_start_open(false, None));
    }

    #[test]
    fn the_timer_of_the_screens_is_not_one_of_the_widgets() {
        assert!(!extras::Extras::owns_timer(TIMER_SCREENS));
    }

    #[test]
    fn nothing_holds_the_bar_up_over_a_game() {
        assert!(!bar_wanted(true, true, true), "pointer, menu or Alt+Tab");
        assert!(!bar_wanted(true, false, false));
        assert!(bar_wanted(false, true, true), "maximized window: the edge");
        assert!(!bar_wanted(false, true, false));
        assert!(bar_wanted(false, false, false));
    }

    #[test]
    fn only_a_real_change_of_screens_makes_the_bars_again() {
        let monitor = |right: i32, scale: f32| Monitor {
            screen: RECT {
                left: 0,
                top: 0,
                right,
                bottom: 1440,
            },
            work_left: 0,
            work_top: 0,
            work_right: right,
            work_bottom: 1440,
            scale,
        };
        let bar = monitor(2560, 1.25);
        let same = |now: &[(Monitor, bool)]| same_screens([(&bar, true)].into_iter(), now);
        assert!(same(&[(monitor(2560, 1.25), true)]), "repeated notice");
        let mut work = monitor(2560, 1.25);
        work.work_bottom = 1392;
        assert!(same(&[(work, true)]), "only the work area");
        assert!(!same(&[(monitor(1920, 1.25), true)]), "resolution");
        assert!(!same(&[(monitor(2560, 1.0), true)]), "scale");
        assert!(!same(&[(monitor(2560, 1.25), false)]), "main screen");
        assert!(!same(&[(monitor(2560, 1.25), true); 2]), "one more screen");
        assert!(!same(&[]), "no screens between two modes");
    }

    #[test]
    fn a_revealed_bar_never_loses_its_countdown() {
        assert!(hide_was_lost(true, false, false), "stuck over a film");
        assert!(
            !hide_was_lost(true, true, false),
            "pointer, menu or Alt+Tab"
        );
        assert!(!hide_was_lost(true, false, true), "already counting");
        assert!(!hide_was_lost(false, false, false), "not revealed");
    }

    #[test]
    fn the_edge_never_brings_the_bar_back_over_a_game() {
        assert!(wants_edge_strip(true, false, false), "maximized window");
        assert!(!wants_edge_strip(true, false, true), "full-screen game");
        assert!(!wants_edge_strip(true, true, false), "already revealed");
        assert!(!wants_edge_strip(false, false, false), "bar in sight");
    }

    #[test]
    fn a_bottom_bar_is_centred_along_the_bottom_edge() {
        assert_eq!(
            bar_window_origin(BarPosition::Bottom, SCREEN, (800, 100), 0),
            (700, 1030)
        );
        // Sliding out moves it down past the screen.
        assert_eq!(
            bar_window_origin(BarPosition::Bottom, SCREEN, (800, 100), 40).1,
            1070
        );
    }

    #[test]
    fn a_column_is_centred_along_its_edge_and_slides_out_sideways() {
        assert_eq!(
            bar_window_origin(BarPosition::Left, SCREEN, (100, 600), 0),
            (100, 290)
        );
        assert_eq!(
            bar_window_origin(BarPosition::Left, SCREEN, (100, 600), 40),
            (60, 290)
        );
        assert_eq!(
            bar_window_origin(BarPosition::Right, SCREEN, (100, 600), 0),
            (2000, 290)
        );
        assert_eq!(
            bar_window_origin(BarPosition::Right, SCREEN, (100, 600), 40),
            (2040, 290)
        );
    }

    #[test]
    fn app_label_strips_path_and_extension() {
        assert_eq!(app_label(r"C:\Program Files\Chrome\chrome.exe"), "chrome");
        assert_eq!(
            app_label("shell:AppsFolder\\SpotifyAB.SpotifyMusic!Spotify"),
            "Spotify"
        );
        assert_eq!(app_label(r"C:\Users\demo\Desktop\Notas.lnk"), "Notas");
    }

    #[test]
    fn minute_timer_is_always_bounded_between_1_and_61_seconds() {
        let ms = ms_until_next_minute();
        assert!((1_000..=61_000).contains(&ms));
    }

    #[test]
    fn taskbar_always_restored_even_when_taken_is_false() {
        assert!(should_restore_taskbar(TaskbarRestoreMode::GiveBack, false));
        assert!(should_restore_taskbar(TaskbarRestoreMode::GiveBack, true));
        assert!(should_restore_taskbar(
            TaskbarRestoreMode::GiveBackOnExit,
            false
        ));
        assert!(should_restore_taskbar(
            TaskbarRestoreMode::GiveBackOnExit,
            true
        ));
    }

    #[test]
    fn merge_taskbar_taken_never_clears_true() {
        assert!(!merge_taskbar_taken(false, false));
        assert!(merge_taskbar_taken(false, true));
        assert!(merge_taskbar_taken(true, false));
        assert!(merge_taskbar_taken(true, true));
    }

    #[test]
    fn win_event_filter_ignores_non_window_objects_and_background_location_changes() {
        // Caret / cursor / child object events must be ignored.
        assert_eq!(
            classify_win_event(EVENT_OBJECT_LOCATIONCHANGE, 100, -8, 0, 100),
            WinEventAction::Ignore
        );
        // Non-zero child IDs must be ignored.
        assert_eq!(
            classify_win_event(EVENT_OBJECT_LOCATIONCHANGE, 100, OBJID_WINDOW.0, 1, 100),
            WinEventAction::Ignore
        );
        // Background windows moving must be ignored.
        assert_eq!(
            classify_win_event(EVENT_OBJECT_LOCATIONCHANGE, 200, OBJID_WINDOW.0, 0, 100),
            WinEventAction::Ignore
        );
    }

    #[test]
    fn win_event_filter_accepts_foreground_location_and_cloak_events() {
        assert_eq!(
            classify_win_event(EVENT_OBJECT_LOCATIONCHANGE, 100, OBJID_WINDOW.0, 0, 100),
            WinEventAction::ForegroundGeometry
        );
        assert_eq!(
            classify_win_event(EVENT_SYSTEM_MOVESIZEEND, 200, OBJID_WINDOW.0, 0, 100),
            WinEventAction::ForegroundGeometry
        );
        assert_eq!(
            classify_win_event(EVENT_SYSTEM_FOREGROUND, 100, OBJID_WINDOW.0, 0, 0),
            WinEventAction::Foreground
        );
        assert_eq!(
            classify_win_event(EVENT_OBJECT_CLOAKED, 100, OBJID_WINDOW.0, 0, 0),
            WinEventAction::CloakChanged
        );
        assert_eq!(
            classify_win_event(EVENT_OBJECT_UNCLOAKED, 100, OBJID_WINDOW.0, 0, 0),
            WinEventAction::CloakChanged
        );
    }

    #[test]
    fn shell_hook_filter_ignores_redraw_for_tracked_windows() {
        assert_eq!(
            classify_shell_hook(HSHELL_REDRAW, true),
            ShellHookAction::Ignore
        );
        assert_eq!(
            classify_shell_hook(HSHELL_REDRAW, false),
            ShellHookAction::Sync
        );
        assert_eq!(
            classify_shell_hook(HSHELL_WINDOWCREATED, false),
            ShellHookAction::Sync
        );
        assert_eq!(
            classify_shell_hook(HSHELL_WINDOWDESTROYED, true),
            ShellHookAction::ForgetAttentionAndSync
        );
        assert_eq!(
            classify_shell_hook(HSHELL_WINDOWACTIVATED, true),
            ShellHookAction::Foreground
        );
        assert_eq!(
            classify_shell_hook(HSHELL_FLASH, true),
            ShellHookAction::AttentionAndSync
        );
    }

    #[test]
    fn transparent_headroom_above_pill_is_click_through() {
        let layout = layout_bar(
            BarSpec {
                shape: BarShape::Floating,
                scale_percent: 100,
                magnify_percent: 150,
                magnify_enabled: true,
                screen_width: 1920.0,
                app_count: 4,
                web_count: 0,
                show_right_zone: true,
                has_music: false,
                limits_count: 0,
                show_weather: false,
                tray_icon_count: 0,
                ..BarSpec::default()
            },
            None,
            0.0,
        );
        // Point well above the pill (in the headroom reserved for dock magnification).
        assert!(!is_point_in_interactive_area(
            &layout,
            layout.pill.x + layout.pill.width * 0.5,
            2.0
        ));
        // Point inside the pill.
        assert!(is_point_in_interactive_area(
            &layout,
            layout.pill.x + layout.pill.width * 0.5,
            layout.pill.y + layout.pill.height * 0.5
        ));
    }

    #[test]
    fn close_window_prefers_foreground_else_first_window() {
        assert_eq!(pick_window_to_close(&[10, 20, 30], 20), Some(20));
        assert_eq!(pick_window_to_close(&[10, 20, 30], 99), Some(10));
        assert_eq!(pick_window_to_close(&[], 20), None);
    }

    #[test]
    fn menu_or_preview_of_one_screen_never_raises_the_bar_of_another() {
        // Menu opened from surface 0: surface 1 stays hidden, surface 0 stays up.
        assert!(surface_pinned_up(
            0,
            false,
            true,
            Some(0),
            false,
            None,
            false,
            None
        ));
        assert!(!surface_pinned_up(
            1,
            false,
            true,
            Some(0),
            false,
            None,
            false,
            None
        ));
        // Same for a visible preview.
        assert!(surface_pinned_up(
            1,
            false,
            false,
            None,
            true,
            Some(1),
            false,
            None
        ));
        assert!(!surface_pinned_up(
            0,
            false,
            false,
            None,
            true,
            Some(1),
            false,
            None
        ));
        // Same for an open widget detail card.
        assert!(surface_pinned_up(
            0,
            false,
            false,
            None,
            false,
            None,
            true,
            Some(0)
        ));
        assert!(!surface_pinned_up(
            1,
            false,
            false,
            None,
            false,
            None,
            true,
            Some(0)
        ));
        // A closed menu / hidden preview / closed card keeps nothing up.
        assert!(!surface_pinned_up(
            0,
            false,
            false,
            Some(0),
            false,
            Some(0),
            false,
            Some(0)
        ));
        // Alt+Tab raises every screen.
        assert!(surface_pinned_up(
            0, true, false, None, false, None, false, None
        ));
        assert!(surface_pinned_up(
            1, true, false, None, false, None, false, None
        ));
    }

    #[test]
    fn limits_data_without_readings_never_invents_numbers_and_hides_inactive_providers() {
        let snap = usage::Snapshot::default();
        let mut active = ActiveProviders::default();
        active.0[Provider::Claude as usize] = true;
        // Codex & Antigravity not active on this PC -> only Claude in bar_items;
        // all three in card_items with None percentages.
        let es = strings::text_in(pixel_config::Language::Es);
        let data = build_bar_limits_data_with(
            &snap,
            active,
            chrono::Local::now(),
            std::time::SystemTime::now(),
            es,
        );
        assert_eq!(data.bar_items.len(), 1);
        assert_eq!(data.bar_items[0].provider, Provider::Claude);
        assert_eq!(data.bar_items[0].percent_5h, None);
        assert_eq!(data.bar_items[0].reset_5h_short, None);
        assert_eq!(data.card_items.len(), 3);
        assert!(data.card_items.iter().all(|i| {
            i.percent_5h.is_none()
                && i.card_rows.iter().all(|r| r.percent.is_none())
                && i.age_label == "Sin datos"
        }));
    }

    #[test]
    fn second_foreground_notification_for_the_same_window_is_ignored() {
        let t0 = Instant::now();
        assert!(!is_duplicate_foreground(None, 10, t0));
        let last = Some((10, t0));
        assert!(is_duplicate_foreground(
            last,
            10,
            t0 + Duration::from_millis(40)
        ));
        // A different window, or the same one much later, is a new change.
        assert!(!is_duplicate_foreground(
            last,
            11,
            t0 + Duration::from_millis(40)
        ));
        assert!(!is_duplicate_foreground(
            last,
            10,
            t0 + Duration::from_millis(400)
        ));
    }

    #[test]
    fn location_hook_follows_only_a_foreign_foreground_process() {
        assert_eq!(location_hook_target(0, 7), None);
        assert_eq!(location_hook_target(7, 7), None);
        assert_eq!(location_hook_target(1234, 7), Some(1234));
    }

    #[test]
    fn dirty_levels_merge_to_the_most_expensive_refresh() {
        assert_eq!(Dirty::Clean.max(Dirty::Fast), Dirty::Fast);
        assert_eq!(Dirty::Fast.max(Dirty::Full), Dirty::Full);
        assert_eq!(Dirty::Full.max(Dirty::Fast), Dirty::Full);
    }

    #[test]
    fn the_keyboard_acts_on_the_screen_of_the_front_window_then_the_pointer_then_the_main_one() {
        let rect = |left: i32, top: i32, right: i32, bottom: i32| RECT {
            left,
            top,
            right,
            bottom,
        };
        // A bigger second screen to the left of the main one. The desktop window
        // covers both, (-3840, -405)-(2560, 1755): its centre, (-640, 675), lies
        // on the second screen, which is why it must not count as a window.
        let screens = [
            (rect(-3840, -405, 0, 1755), false),
            (rect(0, 0, 2560, 1440), true),
        ];
        assert_eq!(
            keyboard_surface_index(Some((-640, 675)), Some((1200, 700)), &screens),
            Some(0),
            "treated as a window, the desktop would pick the wrong screen"
        );
        // A window on each screen picks its own bar.
        assert_eq!(
            keyboard_surface_index(Some((1200, 700)), Some((-2000, 300)), &screens),
            Some(1)
        );
        assert_eq!(
            keyboard_surface_index(Some((-2000, 300)), Some((1200, 700)), &screens),
            Some(0)
        );
        // The desktop in front (no screen of its own): the pointer decides...
        assert_eq!(
            keyboard_surface_index(None, Some((1200, 700)), &screens),
            Some(1)
        );
        assert_eq!(
            keyboard_surface_index(None, Some((-2000, 300)), &screens),
            Some(0)
        );
        // ...and never the first bar just because it is first: the main screen.
        assert_eq!(keyboard_surface_index(None, None, &screens), Some(1));
        // A window whose centre is on no screen says nothing either.
        assert_eq!(
            keyboard_surface_index(Some((9000, 9000)), None, &screens),
            Some(1)
        );
        assert_eq!(
            keyboard_surface_index(Some((9000, 9000)), Some((-2000, 300)), &screens),
            Some(0)
        );
        assert_eq!(
            keyboard_surface_index(Some((5, 5)), Some((5, 5)), &[]),
            None
        );
    }

    #[test]
    fn primary_surface_index_selects_primary_display_even_when_not_zero() {
        assert_eq!(primary_surface_index([false, true, false]), Some(1));
        assert_eq!(primary_surface_index([false, false]), Some(0));
        assert_eq!(primary_surface_index([]), None);
    }

    #[test]
    fn limits_data_marks_stale_or_past_reset_readings_as_missing() {
        let now_utc = chrono::Utc::now();
        let now_local = now_utc.with_timezone(&chrono::Local);
        let mut snap = usage::Snapshot::default();
        // Claude: fetched 20 minutes ago (stale > 15 min) -> must show "—" (None) in bar.
        snap.providers[Provider::Claude as usize] = usage::ProviderUsage {
            state: UsageState::Ready,
            windows: vec![usage::Window {
                label: None,
                minutes: 5 * 60,
                used_percent: 62,
                resets_at: Some(now_utc + chrono::Duration::hours(2)),
            }],
            fetched_at: Some(std::time::SystemTime::now() - Duration::from_secs(20 * 60)),
        };
        // Codex: fetched 1 min ago, but reset time already passed -> must show "—" (None).
        snap.providers[Provider::Codex as usize] = usage::ProviderUsage {
            state: UsageState::Ready,
            windows: vec![usage::Window {
                label: None,
                minutes: 5 * 60,
                used_percent: 85,
                resets_at: Some(now_utc - chrono::Duration::minutes(2)),
            }],
            fetched_at: Some(std::time::SystemTime::now() - Duration::from_secs(60)),
        };
        let mut active = ActiveProviders::default();
        active.0[Provider::Claude as usize] = true;
        active.0[Provider::Codex as usize] = true;

        let data = build_bar_limits_data(&snap, active, now_local);
        assert_eq!(data.bar_items.len(), 2);
        assert_eq!(data.bar_items[0].percent_5h, None);
        assert_eq!(data.bar_items[1].percent_5h, None);
    }

    #[test]
    fn limits_data_does_not_mislabel_weekly_only_or_zero_minute_windows() {
        let now_utc = chrono::Utc::now();
        let now_local = now_utc.with_timezone(&chrono::Local);
        let mut snap = usage::Snapshot::default();
        // Claude: only a weekly window -> percent_5h must be None, percent_7d Some(44).
        snap.providers[Provider::Claude as usize] = usage::ProviderUsage {
            state: UsageState::Ready,
            windows: vec![usage::Window {
                label: None,
                minutes: 7 * 24 * 60,
                used_percent: 44,
                resets_at: Some(now_utc + chrono::Duration::days(3)),
            }],
            fetched_at: Some(std::time::SystemTime::now()),
        };
        // Antigravity legacy format: minutes == 0 with provider labels "Pro" / "Flash".
        snap.providers[Provider::Antigravity as usize] = usage::ProviderUsage {
            state: UsageState::Ready,
            windows: vec![
                usage::Window {
                    label: Some("Pro".into()),
                    minutes: 0,
                    used_percent: 30,
                    resets_at: Some(now_utc + chrono::Duration::hours(1)),
                },
                usage::Window {
                    label: Some("Flash".into()),
                    minutes: 0,
                    used_percent: 10,
                    resets_at: Some(now_utc + chrono::Duration::hours(1)),
                },
            ],
            fetched_at: Some(std::time::SystemTime::now()),
        };
        let mut active = ActiveProviders::default();
        active.0[Provider::Claude as usize] = true;
        active.0[Provider::Antigravity as usize] = true;

        let es = strings::text_in(pixel_config::Language::Es);
        let data =
            build_bar_limits_data_with(&snap, active, now_local, std::time::SystemTime::now(), es);
        assert_eq!(data.bar_items[0].percent_5h, None);
        assert_eq!(data.bar_items[0].card_rows[0].label, "5 h");
        assert_eq!(data.bar_items[0].card_rows[0].percent, None);
        assert_eq!(data.bar_items[0].card_rows[1].label, "7 d");
        assert_eq!(data.bar_items[0].card_rows[1].percent, Some(44));
        // Antigravity legacy windows must show provider names ("Pro", "Flash"), not "5 h"/"7 d".
        assert_eq!(data.bar_items[1].percent_5h, None);
        assert_eq!(data.bar_items[1].card_rows.len(), 2);
        assert_eq!(data.bar_items[1].card_rows[0].label, "Pro");
        assert_eq!(data.bar_items[1].card_rows[0].percent, Some(30));
        assert_eq!(data.bar_items[1].card_rows[1].label, "Flash");
        assert_eq!(data.bar_items[1].card_rows[1].percent, Some(10));
    }

    #[test]
    fn each_subscription_reports_its_own_reading_age() {
        let now_utc = chrono::Utc::now();
        let now_local = now_utc.with_timezone(&chrono::Local);
        let now_sys = std::time::SystemTime::now();
        let mut snap = usage::Snapshot::default();
        snap.providers[Provider::Claude as usize] = usage::ProviderUsage {
            state: UsageState::Ready,
            windows: vec![usage::Window {
                label: None,
                minutes: 5 * 60,
                used_percent: 40,
                resets_at: Some(now_utc + chrono::Duration::hours(2)),
            }],
            fetched_at: Some(now_sys - Duration::from_secs(2 * 3600)),
        };
        snap.providers[Provider::Codex as usize] = usage::ProviderUsage {
            state: UsageState::Ready,
            windows: vec![usage::Window {
                label: None,
                minutes: 5 * 60,
                used_percent: 20,
                resets_at: Some(now_utc + chrono::Duration::hours(2)),
            }],
            fetched_at: Some(now_sys - Duration::from_secs(10)),
        };
        let es = strings::text_in(pixel_config::Language::Es);
        let data =
            build_bar_limits_data_with(&snap, ActiveProviders::default(), now_local, now_sys, es);
        assert_eq!(data.card_items[0].age_label, "hace 2 h");
        assert_eq!(data.card_items[1].age_label, "ahora");
        assert_eq!(data.card_items[2].age_label, "Sin datos");
    }

    #[test]
    fn widget_timers_and_card_close_decisions_match_spec() {
        // Bar disabled -> zero timers regardless of widget toggles.
        assert_eq!(desired_widget_timers(false, true, true), (false, false));
        assert_eq!(desired_widget_timers(true, true, false), (true, false));
        assert_eq!(desired_widget_timers(true, false, true), (false, true));
        assert_eq!(desired_widget_timers(true, true, true), (true, true));

        // M1: holding mouse button >250 ms over the same widget must not reopen it.
        assert!(!should_reopen_card_on_release(
            Some(WidgetCardKind::Limits),
            WidgetCardKind::Limits
        ));
        assert!(should_reopen_card_on_release(
            Some(WidgetCardKind::Limits),
            WidgetCardKind::Weather
        ));
        assert!(should_reopen_card_on_release(None, WidgetCardKind::Limits));

        // B1: closing a card while pointer is outside a revealed bar arms TIMER_HIDE.
        assert!(should_arm_hide_after_card_close(true, true, false, false));
        assert!(!should_arm_hide_after_card_close(true, true, true, false));
        assert!(!should_arm_hide_after_card_close(true, true, false, true));
        assert!(!should_arm_hide_after_card_close(false, true, false, false));
    }

    #[test]
    fn hover_watch_delivers_the_leave_only_when_the_pointer_is_really_gone() {
        // Not hovered: the watchdog has nothing to do and stops (no idle timer).
        assert_eq!(hover_watch_verdict(false, false, false), HoverWatch::Idle);
        assert_eq!(hover_watch_verdict(false, false, true), HoverWatch::Idle);
        assert_eq!(hover_watch_verdict(false, true, false), HoverWatch::Idle);
        // Hovered and the pointer is there: keep watching.
        assert_eq!(hover_watch_verdict(true, false, true), HoverWatch::Keep);
        // An icon is held: the capture keeps the moves coming, even outside the bar.
        assert_eq!(hover_watch_verdict(true, true, false), HoverWatch::Keep);
        // Believes it is hovered but the pointer left without a `WM_MOUSELEAVE`.
        assert_eq!(hover_watch_verdict(true, false, false), HoverWatch::Leave);
    }

    #[test]
    fn magnified_web_icon_protruding_above_pill_is_interactive() {
        let layout = layout_bar(
            BarSpec {
                shape: BarShape::Floating,
                scale_percent: 100,
                magnify_percent: 160,
                magnify_enabled: true,
                screen_width: 1920.0,
                app_count: 2,
                web_count: 1,
                show_right_zone: true,
                has_music: false,
                limits_count: 0,
                show_weather: false,
                tray_icon_count: 0,
                ..BarSpec::default()
            },
            None,
            0.0,
        );
        let web_center_x = layout.webs[0].icon.x + layout.webs[0].icon.width * 0.5;
        let magnified = layout_bar(
            BarSpec {
                shape: BarShape::Floating,
                scale_percent: 100,
                magnify_percent: 160,
                magnify_enabled: true,
                screen_width: 1920.0,
                app_count: 2,
                web_count: 1,
                show_right_zone: true,
                has_music: false,
                limits_count: 0,
                show_weather: false,
                tray_icon_count: 0,
                ..BarSpec::default()
            },
            Some(web_center_x),
            1.0,
        );
        let web_rect = magnified.webs[0].icon;
        assert!(web_rect.y < magnified.pill.y);
        assert!(is_point_in_interactive_area(
            &magnified,
            web_rect.x + web_rect.width * 0.5,
            web_rect.y + 1.0
        ));
    }

    #[test]
    fn the_song_wheel_moves_five_per_detent() {
        let mut accum = 0;
        assert_eq!(accumulate_wheel_steps(40, &mut accum, 120, 5), Some(45));
        assert_eq!(accumulate_wheel_steps(40, &mut accum, -240, 5), Some(30));
        assert_eq!(accumulate_wheel_steps(98, &mut accum, 120, 5), Some(100));
    }

    #[test]
    fn volume_wheel_accumulates_fractional_touchpad_deltas_and_clamps() {
        let mut accum = 0;
        // Precision touchpad sends small deltas (e.g. 30 × 4 = 120 -> single +2% step).
        assert_eq!(accumulate_volume_wheel(20, &mut accum, 30), None);
        assert_eq!(accumulate_volume_wheel(20, &mut accum, 30), None);
        assert_eq!(accumulate_volume_wheel(20, &mut accum, 30), None);
        assert_eq!(accumulate_volume_wheel(20, &mut accum, 30), Some(22));
        assert_eq!(accum, 0);

        assert_eq!(accumulate_volume_wheel(20, &mut accum, -120), Some(18));
        assert_eq!(accumulate_volume_wheel(99, &mut accum, 120), Some(100));
        assert_eq!(accumulate_volume_wheel(1, &mut accum, -120), Some(0));
        assert_eq!(accumulate_volume_wheel(50, &mut accum, 0), None);
    }

    #[test]
    fn shell_hook_classifies_hshell_language() {
        assert_eq!(
            classify_shell_hook(HSHELL_LANGUAGE, false),
            ShellHookAction::Language
        );
    }
}

/// Puts a message back in the queue when it arrived while the state was
/// borrowed (inside another handler). lparam counts the retries.
fn requeue(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) {
    if lparam.0 < 200 {
        // SAFETY: Asynchronous message to our own window.
        unsafe {
            let _ = PostMessageW(Some(hwnd), msg, wparam, LPARAM(lparam.0 + 1));
        }
    }
}

const OTHER_ISLAND_RECHECK: std::time::Duration = std::time::Duration::from_secs(10);

/// The app marked as active on a bar: the one in front, and only on the screen
/// where its window is when each bar shows its own windows.
fn active_app_for_monitor(
    windows: &[TrackedWindow],
    fg_hwnd: isize,
    filter_screen: bool,
    on_monitor: impl Fn(isize) -> bool,
) -> Option<&str> {
    windows
        .iter()
        .find(|w| w.hwnd == fg_hwnd && (!filter_screen || on_monitor(w.hwnd)))
        .map(|w| w.app_id.as_str())
}

/// Whether a periodic check is due: never done, or `every` has passed.
fn recheck_due(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
    every: std::time::Duration,
) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= every)
}

#[cfg(test)]
mod recheck_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn the_other_island_recheck_is_limited_to_one_read_every_ten_seconds() {
        let t0 = Instant::now();
        assert!(recheck_due(None, t0, OTHER_ISLAND_RECHECK));
        assert!(!recheck_due(
            Some(t0),
            t0 + Duration::from_secs(3),
            OTHER_ISLAND_RECHECK
        ));
        assert!(recheck_due(
            Some(t0),
            t0 + Duration::from_secs(10),
            OTHER_ISLAND_RECHECK
        ));
    }

    #[test]
    fn multi_monitor_click_uses_t1_through_t4() {
        // T1: 2 windows on the clicked bar's screen -> picker only (no-op on click).
        assert_eq!(
            decide_app_left_click_for_screen(&[101, 102], &[], 999),
            ScreenAppClickAction::PickerOnly
        );
        // T2: 0 windows on secondary bar's screen, 2 on primary -> restore & move MRU (first).
        assert_eq!(
            decide_app_left_click_for_screen(&[], &[101, 102], 999),
            ScreenAppClickAction::MoveAndActivate(101)
        );
        // T3/T4: 1 window on clicked bar's screen -> activate if background, minimize if foreground.
        assert_eq!(
            decide_app_left_click_for_screen(&[201], &[101], 999),
            ScreenAppClickAction::ActivateLocal
        );
        assert_eq!(
            decide_app_left_click_for_screen(&[201], &[101], 201),
            ScreenAppClickAction::MinimizeLocal
        );
        // Closed pinned app -> launch onto the clicked bar's screen.
        assert_eq!(
            decide_app_left_click_for_screen(&[], &[], 999),
            ScreenAppClickAction::Launch
        );
    }

    #[test]
    fn active_app_is_marked_only_on_the_focused_screen_when_filtering_by_monitor() {
        let windows = vec![
            TrackedWindow {
                hwnd: 101,
                app_id: "chrome.exe".into(),
                minimized: false,
            },
            TrackedWindow {
                hwnd: 202,
                app_id: "chrome.exe".into(),
                minimized: false,
            },
        ];
        // Window 101 is focused on monitor 1; window 202 is on monitor 2.
        let on_mon1 = |hwnd: isize| hwnd == 101;
        let on_mon2 = |hwnd: isize| hwnd == 202;

        // Per-screen mode: active ONLY on monitor 1, NOT on monitor 2.
        assert_eq!(
            active_app_for_monitor(&windows, 101, true, on_mon1),
            Some("chrome.exe")
        );
        assert_eq!(active_app_for_monitor(&windows, 101, true, on_mon2), None);

        // Show-all-windows mode: keeps active on both monitors.
        assert_eq!(
            active_app_for_monitor(&windows, 101, false, on_mon1),
            Some("chrome.exe")
        );
        assert_eq!(
            active_app_for_monitor(&windows, 101, false, on_mon2),
            Some("chrome.exe")
        );
    }

    #[test]
    fn drop_rejected_notice_survives_hover_and_tracks_app_by_id() {
        assert!(!should_update_hover_tooltip(true));
        assert!(should_update_hover_tooltip(false));

        let slot = |id: &str| BarRenderApp {
            id: id.into(),
            label: id.into(),
            icon: None,
            running: true,
            active: false,
            attention: false,
            progress: None,
        };
        let apps = vec![slot("app.one"), slot("App.Two"), slot("app.three")];
        // Even if the target shifted to index 1, lookup by app_id finds it accurately.
        assert_eq!(find_app_slot_by_id(&apps, "app.two"), Some(1));
        // If the app disappeared from the bar meanwhile, no other icon is targeted.
        assert_eq!(find_app_slot_by_id(&apps, "app.gone"), None);
    }
}
