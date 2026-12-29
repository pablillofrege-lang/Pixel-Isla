//! Island window host: the window, its poses, toasts, tabs and modules.
//!
//! The state lives in a thread-local `RefCell`. Many Win32 and COM calls send
//! messages back to this window before returning, so a message that finds the
//! state taken waits in `PENDING` and runs as soon as it is free: losing a
//! `WM_MOUSELEAVE` would leave the card open, and losing a key press would
//! invert its lock state for good.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    marker::PhantomData,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use pixel_config::{
    IslandConfig, IslandIdle, IslandOpenOn, IslandPosition, IslandShape, IslandSpeed, Language,
};
use pixel_core::island::{
    Cover, Shape, Speed,
    agents::AgentStore,
    clipboard::ClipboardStore,
    geometry::{
        self, Bounds, CARD_WIDTH, CLOCK_PILL_WIDTH, HUD_WIDTH, Metrics, NOTCH_PILL_HEIGHT,
        NOTICE_HEIGHT, NOTICE_WIDTH, PILL_HEIGHT, TAB_BAR_HEIGHT, TabHit, Target,
    },
    history::History,
    hotkey,
    machine::{Action, Input, Machine, Pose, Settings},
    motion::{self, Motion, Spring, scaled_ms},
    shelf::ShelfStore,
    theme::{match_app_rule, notice_duration_ms, resolve_reduced_motion},
    tiles::TileStore,
    toast::{Meta, Pushed, Queue, Removed},
};
use pixel_shell::{
    battery,
    cover::{self, CoverWatch},
    hotkeys, island_link, launcher, log, monitor, power, system,
};
use windows::{
    UI::Composition::Desktop::DesktopWindowTarget,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            SystemInformation::GetLocalTime,
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, TME_LEAVE,
                TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_LBUTTON, VK_RBUTTON,
            },
            Shell::{DragAcceptFiles, HDROP},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GW_HWNDPREV, GWLP_USERDATA,
                GetCursorPos, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
                HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE,
                PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC, PostQuitMessage, RegisterClassW,
                RegisterWindowMessageW, SET_WINDOW_POS_FLAGS, SPI_SETWORKAREA, SW_HIDE,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetTimer,
                SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WHEEL_DELTA, WM_CAPTURECHANGED, WM_CLOSE,
                WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DROPFILES, WM_ENDSESSION,
                WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_POWERBROADCAST, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_TIMECHANGE,
                WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};

use super::{
    Placement, face,
    ids::{
        HOTKEY_CHAT, HOTKEY_COLOR_PICK, HOTKEY_DELETE_NOTICE, HOTKEY_HIDE, HOTKEY_LAUNCHER_BASE,
        HOTKEY_MIC_MUTE, HOTKEY_NEW_REMINDER, HOTKEY_NEXT_OUTPUT, HOTKEY_OBS_RECORD,
        HOTKEY_OBS_STREAM, HOTKEY_PLAY_PAUSE, HOTKEY_POWER_MODES, HOTKEY_SCREEN_RECORD,
        HOTKEY_SCREENSHOT, HOTKEY_TIMER, HOTKEY_TOGGLE, KEY_VOLUME, MSG_CALENDAR, MSG_COVER,
        MSG_LAST, MSG_MEDIA, MSG_MORPH_DONE, MSG_SCREENSHOT, MSG_SCREENSHOT_CAPTURED, MSG_SPECTRUM,
        MSG_WIDGETS_NET, TIMER_CLOCK, TIMER_COVER_RETRY, TIMER_FILE_DRAG, TIMER_FULLSCREEN,
        TIMER_HOVER, TIMER_LEAVE, TIMER_METAL, TIMER_MORPH_FALLBACK, TIMER_PROGRESS,
        TIMER_SAVE_PANEL, TIMER_SCREENS, TIMER_TOAST, TIMER_TRIM,
    },
    module::{
        Command, Cx, Effect, LogEntry, Module, Part, PillFace, Pointer, Seen, Shared, TabId,
        TabInfo, Toast, ToastSize, Zone,
    },
    modules::{clipboard::WM_CLIPBOARDUPDATE, screenshot, shelf},
    registry::{self, ModuleId},
    scene::{Fade, Layer, Scene, Tint},
    tabbar,
};
use crate::{gfx::Gfx, strings};

const WM_MOUSELEAVE: u32 = 0x02A3; // Not in the enabled `windows` features.

/// Extra wait over the opening delay when the island is a thin strip under a
/// maximized window, so clicks on browser tabs at the top edge do not open it.
const STRIP_EXTRA_MS: u32 = 50;
const LEAVE_GRACE_MS: u32 = 250;
const FULLSCREEN_CHECK_MS: u32 = 3000;
const COVER_RETRY_MS: u32 = 200;
/// How long the screens must stay the same before the island moves with them.
const SCREENS_SETTLE_MS: u32 = 700;
const FILE_DRAG_CHECK_MS: u32 = 250;
const TRIM_DELAY_MS: u32 = 3000;
const SAVE_PANEL_DEBOUNCE_MS: u32 = 1500;
/// Margin of the timer that ends a transformation whose batch never reports.
const MORPH_MARGIN_MS: u32 = 250;
/// The tallest card: the tab bar over the notifications or limits tab (spec §3.1).
const TALLEST_CARD: f32 = 227.0;
/// Content height of a card without tabs: only the gear is left.
const EMPTY_CONTENT: f32 = TAB_BAR_HEIGHT;
/// Takes a rebuilt scene to its form at once.
const SNAP: Spring = Spring {
    period_ms: 0.0,
    damping: 1.0,
};
const NO_FADE: Fade = Fade { delay_ms: 0, ms: 0 };
/// Windows looked at above the island: a guard against a list that changes
/// under the walk, far beyond what a desktop holds.
#[allow(dead_code)]
const ABOVE_STEPS: usize = 1024;
const PENDING_CAPACITY: usize = 64;
const DRAIN_LIMIT: usize = 256;
const EFFECT_ROUNDS: usize = 8;
/// Between two pictures of the metal while the shape changes its size.
const METAL_MORPH_MS: u32 = 16;
/// Windows may deliver a timer a little early.
const TIMER_SLACK: Duration = Duration::from_millis(16);

thread_local! {
    static STATE: RefCell<Option<Host>> = const { RefCell::new(None) };
    static PENDING: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    static PENDING_CONFIG: RefCell<Option<IslandConfig>> = const { RefCell::new(None) };
    static CLOSING: Cell<bool> = const { Cell::new(false) };
    /// Outside `STATE`: `handled` must run even when the state is taken.
    static COVER: RefCell<Option<CoverWatch>> = const { RefCell::new(None) };
    /// The registered "configuration changed" message; 0 when hosted inside the bar.
    static CONFIG_MESSAGE: Cell<u32> = const { Cell::new(0) };
}

/// Owns the island of this thread: dropping it closes everything.
pub(super) struct Handle {
    _ui_thread: PhantomData<*const ()>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        close();
    }
}

pub(super) fn create(gfx: &Gfx, config: &IslandConfig, placement: Placement) -> Result<Handle> {
    if STATE.with(|state| state.try_borrow().map_or(true, |host| host.is_some())) {
        bail!("ya hay una isla en este hilo");
    }
    crate::gfx::set_ui_font(config.font);
    crate::gfx::set_ui_theme(config.surface, config.accent);
    crate::gfx::set_metal_still(resolve_reduced_motion(
        config.accessibility.reduce_motion,
        system::animations_enabled(),
    ));
    crate::gfx::set_ui_accessibility(
        pixel_core::island::theme::resolve_higher_contrast(
            config.accessibility.higher_contrast,
            false,
        ),
        pixel_core::island::theme::resolve_text_size(
            config.accessibility.text_size_auto,
            config.accessibility.text_size,
            system::text_scale_percent(),
        ),
    );
    if !placement.secondary {
        pixel_shell::capture::set_export_folder(&config.streaming.export_folder);
    }
    let monitor = resolve_monitor(config).context("no se pudo leer el monitor principal")?;
    let layout = Layout::new(config, placement, monitor.screen, monitor.scale);
    let window = Window::create(&layout, placement.standalone)?;
    apply_capture_affinity(window.0, hidden_from_captures(config));
    // SAFETY: A live window of this thread, the one that owns the compositor.
    let target = unsafe {
        gfx.compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(window.0, true)?
    };
    let scene = Scene::build_positioned(
        gfx,
        layout.metrics,
        layout.size,
        config.surface,
        config.glass_blur,
        resolve_reduced_motion(
            config.accessibility.reduce_motion,
            system::animations_enabled(),
        ),
        layout.align,
        layout.side_edge,
    )?;
    target.SetRoot(scene.root())?;
    if placement.standalone {
        // SAFETY: A constant, null-terminated name.
        CONFIG_MESSAGE.set(unsafe { RegisterWindowMessageW(island_link::CONFIG_CHANGED) });
    }

    let hwnd = window.0;
    let host = Host::new(gfx, config, placement, layout, scene, Some(target), window);
    STATE.with(|state| *state.borrow_mut() = Some(host));
    // From here on, dropping the handle undoes everything above.
    let handle = Handle {
        _ui_thread: PhantomData,
    };
    let watch = CoverWatch::start(hwnd.0 as isize, MSG_COVER);
    COVER.with(|cover| *cover.borrow_mut() = watch);
    enter(Host::begin).context("la isla se cerró mientras arrancaba")?;
    Ok(handle)
}

pub(super) fn apply(config: &IslandConfig) -> Result<()> {
    if is_busy() {
        PENDING_CONFIG.with(|pending| *pending.borrow_mut() = Some(config.clone()));
        return Ok(());
    }
    enter(|host| host.apply(config)).unwrap_or(Ok(()))
}

#[allow(dead_code)]
pub(super) fn keep_above(other: isize) {
    if other == 0 {
        return;
    }
    // The borrow ends before moving the window, which sends it messages.
    let window = STATE.with(|state| {
        let state = state.try_borrow().ok()?;
        let host = state.as_ref()?;
        (host.pose != Pose::Hidden).then_some(host.window.0)
    });
    let Some(hwnd) = window else {
        return;
    };
    // SAFETY: Read-only walk up the Z-order; a window that closed ends it.
    let next = |window: &HWND| unsafe { GetWindow(*window, GW_HWNDPREV) }.ok();
    let above = std::iter::successors(next(&hwnd), next).map(|window| window.0 as isize);
    if is_below(above, other) {
        raise(hwnd, false);
    }
}

/// Puts the island in front of every window, without taking the focus.
fn raise(hwnd: HWND, show: bool) {
    // SAFETY: Our own live window; it neither moves, resizes nor activates.
    let raised = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, raise_flags(show)) };
    if let Err(error) = raised {
        note(&format!("la isla no pudo ponerse delante: {error}"));
    }
}

fn raise_flags(show: bool) -> SET_WINDOW_POS_FLAGS {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    if show { flags | SWP_SHOWWINDOW } else { flags }
}

/// `above` are the windows over the island, from the nearest to the topmost.
/// With too many to look at, `other` may be among the rest: raising the island
/// for nothing costs little, and leaving it under the bar would last.
#[allow(dead_code)]
fn is_below(above: impl IntoIterator<Item = isize>, other: isize) -> bool {
    other != 0
        && above
            .into_iter()
            .zip(1..)
            .any(|(window, steps)| window == other || steps >= ABOVE_STEPS)
}

/// `--quit` asks every standalone island window to close; the hosted one belongs to the main app.
fn closes_on_request(standalone: bool) -> bool {
    standalone
}

fn note(text: &str) {
    if cfg!(test) {
        eprintln!("{text}"); // The tests leave the user's log alone.
    } else {
        log::line(text);
    }
}

// ---------------------------------------------------------------- dispatch

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Event {
    msg: u32,
    w: usize,
    l: isize,
}

/// Keeps a message that arrived while the state was taken.
fn defer(pending: &mut VecDeque<Event>, event: Event) {
    // Timers keep firing until someone stops them, so nothing is lost.
    if event.msg == WM_TIMER {
        return;
    }
    if matches!(event.msg, WM_MOUSEMOVE | MSG_SPECTRUM)
        && let Some(last) = pending.back_mut()
        && last.msg == event.msg
    {
        *last = event;
        return;
    }
    if pending.len() < PENDING_CAPACITY {
        pending.push_back(event);
    }
}

fn is_busy() -> bool {
    STATE.with(|state| state.try_borrow_mut().is_err())
}

/// Runs `action` on the island, if there is one and it is free.
fn with_host<R>(action: impl FnOnce(&mut Host) -> R) -> Option<R> {
    STATE.with(|state| {
        let mut state = state.try_borrow_mut().ok()?;
        state.as_mut().map(action)
    })
}

/// `with_host`, and then whatever arrived in the meantime.
fn enter<R>(action: impl FnOnce(&mut Host) -> R) -> Option<R> {
    let result = with_host(action)?;
    drain();
    Some(result)
}

fn drain() {
    for _ in 0..DRAIN_LIMIT {
        if CLOSING.get() {
            teardown();
            return;
        }
        if let Some(config) = PENDING_CONFIG.with(|pending| pending.borrow_mut().take()) {
            with_host(|host| {
                let applied = host.apply(&config);
                host.check("ajustes", applied);
            });
            continue;
        }
        let Some(event) = PENDING.with(|pending| pending.borrow_mut().pop_front()) else {
            return;
        };
        with_host(|host| host.event(event));
    }
}

/// `false` if the message has to wait.
fn dispatch(event: Event) -> bool {
    if is_busy() {
        PENDING.with(|pending| defer(&mut pending.borrow_mut(), event));
        return false;
    }
    enter(|host| host.event(event));
    true
}

/// Closes the island now, or as soon as it finishes what it is doing.
fn close() {
    if is_busy() {
        CLOSING.set(true);
    } else {
        teardown();
    }
}

fn teardown() {
    CLOSING.set(false);
    CONFIG_MESSAGE.set(0);
    // Taken out first: closing the window sends it messages, which must find
    // neither an island nor a borrow.
    let watch = COVER.with(|cover| cover.borrow_mut().take());
    let host = STATE.with(|state| state.borrow_mut().take());
    drop(watch);
    drop(host);
    PENDING.with(|pending| pending.borrow_mut().clear());
    PENDING_CONFIG.with(|pending| pending.borrow_mut().take());
}

fn cover_handled() {
    COVER.with(|cover| {
        if let Ok(cover) = cover.try_borrow()
            && let Some(watch) = cover.as_ref()
        {
            watch.handled();
        }
    });
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let event = Event {
        msg,
        w: w.0,
        l: l.0,
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            if closes_on_request(is_standalone(hwnd)) {
                close();
            }
        }
        WM_DESTROY => {
            if is_standalone(hwnd) {
                // SAFETY: Ends the message loop of the trial island.
                unsafe { PostQuitMessage(0) };
            }
        }
        MSG_COVER => {
            cover_handled();
            dispatch(event);
        }
        WM_TIMER
        | WM_HOTKEY
        | WM_CLIPBOARDUPDATE
        | WM_DROPFILES
        | WM_MOUSEMOVE
        | WM_MOUSELEAVE
        | WM_LBUTTONDOWN
        | WM_LBUTTONUP
        | WM_RBUTTONDOWN
        | WM_MOUSEWHEEL
        | WM_CAPTURECHANGED
        | WM_DPICHANGED
        | MSG_MORPH_DONE
        | crate::bar::webs::MSG_WEB_ICON_READY
        | MSG_MEDIA..=MSG_LAST => {
            dispatch(event);
        }
        _ => {
            let ours = match msg {
                WM_DISPLAYCHANGE | WM_TIMECHANGE | WM_ENDSESSION => true,
                WM_SETTINGCHANGE => w.0 == SPI_SETWORKAREA.0 as usize,
                // Resume and power-status changes carry no pointer in `l`.
                WM_POWERBROADCAST => {
                    w.0 == PBT_APMRESUMEAUTOMATIC as usize
                        || w.0 == PBT_APMPOWERSTATUSCHANGE as usize
                }
                // Lock and unlock; the session id in `l` is not a pointer.
                WM_WTSSESSION_CHANGE => true,
                _ => msg != 0 && msg == CONFIG_MESSAGE.get(),
            };
            if ours {
                dispatch(event);
            }
            // SAFETY: Forwarded exactly as delivered by Win32.
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
    }
    LRESULT(0)
}

fn is_standalone(hwnd: HWND) -> bool {
    // SAFETY: Only a flag is stored there, when the window is created.
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0 }
}

// ------------------------------------------------------------------ window

struct Window(HWND);

impl Window {
    fn create(layout: &Layout, standalone: bool) -> Result<Self> {
        // SAFETY: The class and the window belong to this thread, and the
        // procedure lives as long as the process.
        let window = unsafe {
            let instance = GetModuleHandleW(None)?;
            // Fails harmlessly when an earlier island registered it.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: island_link::ISLAND_WINDOW_CLASS,
                ..Default::default()
            });
            let window = Self(CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                island_link::ISLAND_WINDOW_CLASS,
                w!("Pixel Isla"),
                WS_POPUP,
                layout.origin.0,
                layout.origin.1,
                layout.size.0,
                layout.size.1,
                None,
                None,
                Some(instance.into()),
                None,
            )?);
            SetWindowLongPtrW(window.0, GWLP_USERDATA, isize::from(standalone));
            DragAcceptFiles(window.0, true);
            // The lock keys are read again on unlock. Without it they may
            // only come out reversed, so a failure is just noted.
            if let Err(error) = WTSRegisterSessionNotification(window.0, NOTIFY_FOR_THIS_SESSION) {
                log::line(&format!(
                    "La isla no recibirá los desbloqueos de sesión: {error}"
                ));
            }
            window
        };
        system::set_window_transitions(window.0.0 as isize, false);
        Ok(window)
    }

    /// `None` without a window, as in the tests.
    fn live(&self) -> Option<HWND> {
        (!self.0.is_invalid()).then_some(self.0)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(hwnd) = self.live() {
            // SAFETY: Our own window, on the thread that created it; the
            // unregistering is harmless if the registering had failed.
            unsafe {
                let _ = WTSUnRegisterSessionNotification(hwnd);
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    metrics: Metrics,
    size: (i32, i32),
    origin: (i32, i32),
    screen: RECT,
    align: geometry::Align,
    side_edge: bool,
}

fn align_for(position: IslandPosition) -> geometry::Align {
    match position {
        IslandPosition::Center => geometry::Align::Center,
        IslandPosition::Left | IslandPosition::LeftEdge => geometry::Align::Left,
        IslandPosition::Right | IslandPosition::RightEdge => geometry::Align::Right,
    }
}

fn is_side_edge(position: IslandPosition) -> bool {
    matches!(
        position,
        IslandPosition::LeftEdge | IslandPosition::RightEdge
    )
}

fn resolve_monitor(config: &IslandConfig) -> Option<system::Monitor> {
    let primary = system::primary_monitor()?;
    let id = config.monitor.trim();
    if id.is_empty() || config.all_monitors {
        Some(primary)
    } else {
        Some(system::selected_monitor(Some(id), primary))
    }
}

impl Layout {
    fn new(config: &IslandConfig, placement: Placement, screen: RECT, dpi: f32) -> Self {
        let metrics = metrics(config, dpi);
        let size = geometry::window_size(metrics, TALLEST_CARD);
        let align = align_for(config.position);
        let side_edge = is_side_edge(config.position);
        let ear = if !side_edge && metrics.shape == Shape::Notch {
            (geometry::EAR * metrics.scale()).round() as i32
        } else {
            0
        };
        Self {
            metrics,
            size,
            origin: origin_for(
                screen,
                size,
                config.position,
                config.edge_margin,
                config.side_position_percent,
                dpi,
                ear,
                placement.offset_x,
                placement.offset_y,
            ),
            screen,
            align,
            side_edge,
        }
    }
}

fn metrics(config: &IslandConfig, dpi: f32) -> Metrics {
    Metrics {
        shape: match config.shape {
            IslandShape::Island => Shape::Island,
            IslandShape::Notch => Shape::Notch,
        },
        dpi,
        zoom: config.size_percent as f32 / 100.0,
        top_gap: config.top_gap as f32,
        roundness: config.corner_roundness as f32 / 100.0,
        open_zoom: config.open_size_percent as f32 / 100.0,
    }
}

/// Whether the island stays out of screenshots and recordings: when the user asks for it,
/// and on glass surfaces unless «Cristal en capturas» is on (the glass would come out wrong).
fn hidden_from_captures(config: &IslandConfig) -> bool {
    config.hide_from_captures
        || (pixel_core::island::theme::surface_palette(config.surface).is_glass
            && !config.glass_in_recordings)
}

fn apply_capture_affinity(hwnd: HWND, hide_from_captures: bool) {
    if hwnd.is_invalid() {
        return;
    }
    let affinity = if hide_from_captures {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    // SAFETY: Our own top-level window on the UI thread.
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
}

/// Positions the island window on `screen` according to `position`, margins and offsets.
#[allow(clippy::too_many_arguments)]
fn origin_for(
    screen: RECT,
    size: (i32, i32),
    position: IslandPosition,
    edge_margin: u32,
    side_position_percent: u32,
    dpi: f32,
    ear: i32,
    offset_x: i32,
    offset_y: i32,
) -> (i32, i32) {
    let (width, height) = size;
    let margin = (edge_margin as f32 * dpi).round() as i32;
    let last_x = (screen.right - width).max(screen.left);
    let last_y = (screen.bottom - height.min(screen.bottom - screen.top)).max(screen.top);
    let (base_x, base_y) = match position {
        IslandPosition::Center => (
            screen.left + (screen.right - screen.left - width) / 2,
            screen.top,
        ),
        IslandPosition::Left => (screen.left + margin - ear, screen.top),
        IslandPosition::Right => (screen.right - width - margin + ear, screen.top),
        IslandPosition::LeftEdge => {
            let pct = side_position_percent.clamp(10, 90) as i32;
            let y = screen.top + (screen.bottom - screen.top - height) * pct / 100;
            (screen.left, y)
        }
        IslandPosition::RightEdge => {
            let pct = side_position_percent.clamp(10, 90) as i32;
            let y = screen.top + (screen.bottom - screen.top - height) * pct / 100;
            (screen.right - width, y)
        }
    };
    (
        base_x.saturating_add(offset_x).clamp(screen.left, last_x),
        base_y.saturating_add(offset_y).clamp(screen.top, last_y),
    )
}

/// Centred at the top of `screen`, moved by the offsets but never out of it.
#[allow(dead_code)]
fn origin(screen: RECT, width: i32, offset_x: i32, offset_y: i32) -> (i32, i32) {
    origin_for(
        screen,
        (width, 1),
        IslandPosition::Center,
        24,
        50,
        1.0,
        0,
        offset_x,
        offset_y,
    )
}

/// Screen rectangle of the pill (including notch ears on top-edge notch),
/// aligned to `layout.align` just like the composition scene.
fn pill_screen_rect(layout: Layout, pill_width: f32) -> RECT {
    let pill = geometry::form(Target::Pill { width: pill_width }, layout.metrics);
    let region_metrics = if layout.side_edge {
        Metrics {
            shape: Shape::Island,
            ..layout.metrics
        }
    } else {
        layout.metrics
    };
    let bounds = geometry::region_aligned(pill, pill, region_metrics, layout.size.0, layout.align);
    RECT {
        left: layout.origin.0 + bounds.left,
        top: layout.origin.1 + bounds.top,
        right: layout.origin.0 + bounds.right,
        bottom: layout.origin.1 + bounds.bottom,
    }
}

/// The screen edge the island hangs from.
fn cover_edge(layout: Layout) -> cover::Edge {
    match (layout.side_edge, layout.align) {
        (true, geometry::Align::Left) => cover::Edge::Left,
        (true, geometry::Align::Right) => cover::Edge::Right,
        _ => cover::Edge::Top,
    }
}

// -------------------------------------------------------------- pure rules

fn content_height(tab: Option<f32>) -> f32 {
    tab.unwrap_or(EMPTY_CONTENT)
        .clamp(0.0, TALLEST_CARD - TAB_BAR_HEIGHT)
}

fn target(
    pose: Pose,
    pill_width: f32,
    toast: ToastSize,
    tab_height: Option<f32>,
    shape: Shape,
) -> Target {
    match pose {
        Pose::Hidden => Target::Hidden,
        Pose::Strip => Target::Strip,
        Pose::Pill => Target::Pill { width: pill_width },
        Pose::Toast => match toast {
            ToastSize::Hud => Target::Toast {
                width: HUD_WIDTH,
                height: pill_height(shape),
            },
            ToastSize::Notice => Target::Toast {
                width: NOTICE_WIDTH,
                height: NOTICE_HEIGHT,
            },
        },
        Pose::Card => Target::Card {
            height: TAB_BAR_HEIGHT + content_height(tab_height),
        },
    }
}

fn pill_height(shape: Shape) -> f32 {
    match shape {
        Shape::Island => PILL_HEIGHT,
        Shape::Notch => NOTCH_PILL_HEIGHT,
    }
}

/// Growing opens, shrinking closes, and the same pose only resizes.
fn motion_between(from: Pose, to: Pose) -> Motion {
    match (from, to) {
        _ if from == to => Motion::Panel,
        (_, Pose::Strip | Pose::Hidden) | (Pose::Card, _) | (Pose::Toast, Pose::Pill) => {
            Motion::Close
        }
        _ => Motion::Open,
    }
}

fn pick_tab(
    open_on: IslandOpenOn,
    last: Option<TabId>,
    tabs: &[TabId],
    requested: Option<TabId>,
) -> Option<TabId> {
    let music = (open_on == IslandOpenOn::Music).then_some(TabId::Music);
    [requested, music, last]
        .into_iter()
        .flatten()
        .find(|tab| tabs.contains(tab))
        .or_else(|| tabs.first().copied())
}

/// The tab one step away: wheel up goes to the previous one, without wrapping.
fn neighbour(tabs: &[TabId], current: TabId, notches: i32) -> TabId {
    let Some(index) = tabs.iter().position(|&tab| tab == current) else {
        return current;
    };
    let next = match notches.signum() {
        1 => index.saturating_sub(1),
        -1 => index + 1,
        _ => index,
    };
    tabs.get(next).copied().unwrap_or(current)
}

/// Adds up the fractions of a notch that touchpads and fine wheels send.
#[derive(Default)]
struct Wheel(i32);

impl Wheel {
    fn feed(&mut self, delta: i32) -> i32 {
        if self.0.signum() * delta.signum() < 0 {
            self.0 = 0;
        }
        let notch = WHEEL_DELTA as i32;
        let total = self.0.saturating_add(delta);
        self.0 = total % notch;
        total / notch
    }
}

#[derive(Default, Debug, PartialEq)]
struct Scope {
    scene: bool,
    machine: bool,
    hotkeys: bool,
    modules: Vec<ModuleId>,
}

/// What a new configuration touches (spec §10.4).
fn scope(old: &IslandConfig, new: &IslandConfig) -> Scope {
    Scope {
        scene: old.shape != new.shape
            || old.size_percent != new.size_percent
            || old.open_size_percent != new.open_size_percent
            || old.top_gap != new.top_gap
            || old.corner_roundness != new.corner_roundness
            || old.surface != new.surface
            || old.glass_blur != new.glass_blur
            || old.accent != new.accent
            || old.font != new.font
            || old.position != new.position
            || old.edge_margin != new.edge_margin
            || old.side_position_percent != new.side_position_percent
            || old.monitor != new.monitor
            || old.all_monitors != new.all_monitors
            || old.motion != new.motion
            || old.speed != new.speed
            || old.idle != new.idle
            || old.accessibility != new.accessibility,
        machine: machine_settings(old) != machine_settings(new),
        hotkeys: old.hotkeys != new.hotkeys
            || old.launcher.enabled != new.launcher.enabled
            || old.controls.enabled != new.controls.enabled,
        modules: registry::changed(old, new),
    }
}

/// Which modules to drop and which to create; the rest are left alone.
fn plan_modules(
    alive: &[ModuleId],
    enabled: &[ModuleId],
    changed: &[ModuleId],
) -> (Vec<ModuleId>, Vec<ModuleId>) {
    let dropped: Vec<_> = alive
        .iter()
        .copied()
        .filter(|id| !enabled.contains(id) || changed.contains(id))
        .collect();
    let created = enabled
        .iter()
        .copied()
        .filter(|id| !alive.contains(id) || dropped.contains(id))
        .collect();
    (dropped, created)
}

/// The modules that could not start and have no reason to be tried again.
fn still_failed(failed: &[ModuleId], enabled: &[ModuleId], changed: &[ModuleId]) -> Vec<ModuleId> {
    failed
        .iter()
        .copied()
        .filter(|id| enabled.contains(id) && !changed.contains(id))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct Route {
    show: bool,
    log: bool,
}

/// A toast that cannot show (hidden, or with the card open) is still recorded.
fn route(log: bool, accepts: bool, card_open: bool) -> Route {
    Route {
        show: accepts && !card_open,
        log,
    }
}

fn ms_to_next_minute(second: u16, millisecond: u16) -> u32 {
    let elapsed = u32::from(second) * 1000 + u32::from(millisecond);
    60_000 - elapsed.min(59_999)
}

fn idle_weather_temp(forecast: Option<&crate::bar::weather::Forecast>, fahrenheit: bool) -> String {
    match forecast {
        Some(f) => pixel_core::island::widgets::format_temp(f32::from(f.temperature), fahrenheit),
        None => "--°".to_owned(),
    }
}

fn format_short_month_day(month: u32, day: u32, t: &crate::strings::Strings) -> Option<String> {
    let month_name = t
        .months_short
        .get(month.checked_sub(1)? as usize)?
        .trim_end_matches('.');
    if t.island_date_fmt.contains("{month}{num}日") {
        Some(format!("{month_name}{day}日"))
    } else if t.island_date_fmt.find("{month}") < t.island_date_fmt.find("{num}") {
        Some(format!("{month_name} {day}"))
    } else {
        Some(format!("{day} {month_name}"))
    }
}

fn idle_next_event_text(
    event: Option<&pixel_core::island::widgets::IcsEvent>,
    now_unix: u64,
    t: &crate::strings::Strings,
    local_date_of: impl Fn(u64) -> Option<(usize, u32, u32)>,
) -> String {
    let Some(ev) = event else {
        return "—".to_owned();
    };
    if ev.start_unix <= now_unix {
        return format!("{} · {}", t.widgets.event_now, ev.summary);
    }
    let delta_secs = ev.start_unix - now_unix;
    let mins = delta_secs.div_ceil(60);
    if mins < 60 {
        format!("{mins}m · {}", ev.summary)
    } else if mins < 24 * 60 {
        format!("{}h · {}", mins / 60, ev.summary)
    } else if delta_secs >= 7 * 86_400 {
        if let Some((_, month, day)) = local_date_of(ev.start_unix)
            && let Some(date) = format_short_month_day(month, day, t)
        {
            format!("{date} · {}", ev.summary)
        } else {
            ev.summary.clone()
        }
    } else if let Some((wd, _, _)) = local_date_of(ev.start_unix)
        && let Some(day) = t.weekdays_short.get(wd).map(|s| s.trim_end_matches('.'))
    {
        format!("{day} · {}", ev.summary)
    } else {
        ev.summary.clone()
    }
}

const DELETE_HOTKEY_MODIFIERS: windows::Win32::UI::Input::KeyboardAndMouse::HOT_KEY_MODIFIERS =
    windows::Win32::UI::Input::KeyboardAndMouse::MOD_NOREPEAT;

fn next_delete_hotkey_state(
    current: bool,
    want: bool,
    register: impl FnOnce() -> bool,
    unregister: impl FnOnce(),
) -> bool {
    if want == current {
        return current;
    }
    if want {
        register()
    } else {
        unregister();
        false
    }
}

fn wants_delete_hotkey(
    secondary: bool,
    pose: Pose,
    open: Option<TabId>,
    pointer_inside: bool,
) -> bool {
    !secondary && pose == Pose::Card && open == Some(TabId::Notifications) && pointer_inside
}

fn tab_id_to_key(id: TabId) -> &'static str {
    match id {
        TabId::Music => "music",
        TabId::Web => "web",
        TabId::Notifications => "notifications",
        TabId::Shelf => "shelf",
        TabId::Clipboard => "clipboard",
        TabId::Widgets => "widgets",
        TabId::Controls => "controls",
        TabId::Launcher => "launcher",
        TabId::Call => "call",
        TabId::Agents => "agents",
        TabId::Limits => "limits",
        TabId::Tiles => "tiles",
        TabId::Chat => "chat",
    }
}

fn tab_id_from_key(raw: &str) -> Option<TabId> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "music" => Some(TabId::Music),
        "web" => Some(TabId::Web),
        "notifications" => Some(TabId::Notifications),
        "shelf" => Some(TabId::Shelf),
        "clipboard" => Some(TabId::Clipboard),
        "widgets" => Some(TabId::Widgets),
        "controls" => Some(TabId::Controls),
        "launcher" => Some(TabId::Launcher),
        "call" => Some(TabId::Call),
        "agents" => Some(TabId::Agents),
        "limits" => Some(TabId::Limits),
        "tiles" => Some(TabId::Tiles),
        "chat" => Some(TabId::Chat),
        _ => None,
    }
}

#[cfg(test)]
fn persist_last_panel(path: &std::path::Path, tab: TabId) -> Result<(), pixel_config::ConfigError> {
    super::persist::persist_last_panel_key(path, tab_id_to_key(tab))
}

fn speed(config: &IslandConfig) -> Speed {
    match config.speed {
        IslandSpeed::Relaxed => Speed::Relaxed,
        IslandSpeed::Fast => Speed::Fast,
        IslandSpeed::Normal => Speed::Normal,
    }
}

fn machine_settings(config: &IslandConfig) -> Settings {
    Settings {
        hover_delay_ms: config.hover_delay_ms,
        strip_delay_ms: config.hover_delay_ms.saturating_add(STRIP_EXTRA_MS),
        leave_grace_ms: LEAVE_GRACE_MS,
        slim_when_covered: config.slim_when_covered,
        hide_in_fullscreen: config.hide_in_fullscreen,
        hidden_until_hover: config.hidden_until_hover,
        gamer_overlay_in_fullscreen: config.games.gamer_overlay,
    }
}

fn union(a: Bounds, b: Bounds) -> Bounds {
    Bounds {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn contains(bounds: Bounds, x: i32, y: i32) -> bool {
    x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom
}

/// Signed coordinates of a mouse message.
fn point(l: isize) -> (i32, i32) {
    (
        i32::from((l & 0xFFFF) as i16),
        i32::from(((l >> 16) & 0xFFFF) as i16),
    )
}

/// The host's one-shot timers. Stopping a Win32 timer does not remove the
/// message it already queued, so each one carries its deadline.
#[derive(Default)]
struct Timers(Vec<(usize, Instant)>);

#[derive(Debug, PartialEq, Eq)]
enum Fired {
    Due,
    /// From an earlier use of the same id: wait this much longer.
    Early(u32),
    Stale,
}

impl Timers {
    fn arm(&mut self, id: usize, deadline: Instant) {
        self.cancel(id);
        self.0.push((id, deadline));
    }

    fn cancel(&mut self, id: usize) -> bool {
        let before = self.0.len();
        self.0.retain(|&(armed, _)| armed != id);
        self.0.len() != before
    }

    fn fire(&mut self, id: usize, now: Instant) -> Fired {
        let Some(&(_, deadline)) = self.0.iter().find(|&&(armed, _)| armed == id) else {
            return Fired::Stale;
        };
        let left = deadline.saturating_duration_since(now);
        if left > TIMER_SLACK {
            return Fired::Early(u32::try_from(left.as_millis()).unwrap_or(u32::MAX));
        }
        self.cancel(id);
        Fired::Due
    }
}

// -------------------------------------------------------------------- host

struct Slot {
    id: ModuleId,
    module: Box<dyn Module>,
    seen: Seen,
}

/// Who drew what the pill or the toast shows now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Face {
    Empty,
    Clock,
    Toast,
    Module(ModuleId),
}

#[derive(Default)]
struct PointerState {
    inside: bool,
    /// Over the tab's content: its module has to hear when that ends.
    over_content: bool,
    /// The module that took a press and owns the mouse until the release.
    captured: Option<ModuleId>,
    /// A press on the content that still owes its release.
    content_down: bool,
    /// What a press on the tab bar hit; it acts on the release.
    bar_down: Option<TabHit>,
    /// Files from another program are being dragged over the island.
    dragging_files: bool,
}

// Fields drop in order: the modules while their window lives, the window last.
struct Host {
    modules: Vec<Slot>,
    /// Enabled modules that could not start, until their settings change.
    failed: Vec<ModuleId>,
    scene: Scene,
    root_target: Option<DesktopWindowTarget>,
    shared: Shared,
    effects: Vec<Effect>,
    placement: Placement,
    layout: Layout,
    speed: Speed,
    reduced: bool,
    language: Language,
    machine: Machine,
    /// The last reading of what is in front.
    cover: Cover,
    /// The pose on screen; the machine starts at `Pill`, the scene hidden.
    pose: Pose,
    queue: Queue<Toast>,
    tabs: Vec<(ModuleId, TabInfo)>,
    open: Option<TabId>,
    last: Option<TabId>,
    persisted_last_panel: Option<TabId>,
    dirty_last_panel: Option<TabId>,
    /// The card is fading out: its content goes when the form settles.
    closing: bool,
    face: Face,
    /// The module whose pill shows, or is under the toast that covers it.
    pill_owner: Option<ModuleId>,
    /// The module whose background the form wears.
    tint_owner: Option<ModuleId>,
    pill_width: f32,
    target: Target,
    morphing: bool,
    generation: usize,
    region: Option<Bounds>,
    visible: bool,
    pointer: PointerState,
    wheel: Wheel,
    timers: Timers,
    sampler: monitor::Sampler,
    last_error: String,
    /// Last foreground window seen for per-app rules (avoids re-querying on window drag).
    last_fg_hwnd: isize,
    /// Foreground window that already received its single delayed cover re-read.
    retried_fg_hwnd: isize,
    /// Prevents re-entrant `read_cover` loops when `refresh_face` changes `pill_width`.
    reading_cover: bool,
    fg_app_cache: std::collections::HashMap<isize, String>,
    /// Whether the full-screen window in front counts as a game (see `games.any_fullscreen`).
    gamer_ok: bool,
    delete_hotkey_active: bool,
    window: Window,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.flush_last_panel();
        if !self.placement.secondary {
            super::persist::flush_and_wait(super::persist::SHUTDOWN_FLUSH_TIMEOUT);
        }
        self.unregister_hotkeys();
    }
}

impl Host {
    fn new(
        gfx: &Gfx,
        config: &IslandConfig,
        placement: Placement,
        layout: Layout,
        scene: Scene,
        root_target: Option<DesktopWindowTarget>,
        window: Window,
    ) -> Self {
        Self {
            modules: Vec::new(),
            failed: Vec::new(),
            scene,
            root_target,
            shared: Shared {
                hwnd: window.0,
                gfx: gfx.clone(),
                config: config.clone(),
                scale: layout.metrics.scale(),
                cover: Cover::default(),
                history: History::new(),
                shelf: ShelfStore::default(),
                clipboard: ClipboardStore::default(),
                agents: AgentStore::default(),
                tiles: TileStore::default(),
                timer: None,
            },
            effects: Vec::new(),
            placement,
            layout,
            speed: speed(config),
            reduced: resolve_reduced_motion(
                config.accessibility.reduce_motion,
                system::animations_enabled(),
            ),
            language: strings::language(),
            machine: Machine::new(machine_settings(config)),
            cover: Cover::default(),
            pose: Pose::Hidden,
            queue: Queue::new(),
            tabs: Vec::new(),
            open: None,
            last: tab_id_from_key(&config.last_panel),
            persisted_last_panel: tab_id_from_key(&config.last_panel),
            dirty_last_panel: None,
            closing: false,
            face: Face::Empty,
            pill_owner: None,
            tint_owner: None,
            pill_width: CLOCK_PILL_WIDTH,
            target: Target::Hidden,
            morphing: false,
            generation: 0,
            region: None,
            visible: false,
            pointer: PointerState::default(),
            wheel: Wheel::default(),
            timers: Timers::default(),
            sampler: monitor::Sampler::default(),
            last_error: String::new(),
            last_fg_hwnd: 0,
            retried_fg_hwnd: 0,
            reading_cover: false,
            fg_app_cache: std::collections::HashMap::new(),
            gamer_ok: true,
            delete_hotkey_active: false,
            window,
        }
    }

    fn begin(&mut self) {
        for id in registry::enabled_for(&self.shared.config, self.placement.secondary) {
            self.start_module(id, registry::build(id));
        }
        self.tabs = self.collect_tabs();
        self.register_hotkeys();
        if self.shared.config.idle == IslandIdle::NextEvent {
            self.request_idle_calendar();
        }
        // A window may already be maximized: the hooks only report changes.
        self.read_cover();
        self.go(self.machine.pose());
        self.settle_effects();
    }

    fn event(&mut self, event: Event) {
        let Event { msg, w, l } = event;
        match msg {
            WM_TIMER if w < TIMER_PROGRESS => match self.timers.fire(w, Instant::now()) {
                Fired::Due => {
                    self.kill_timer(w);
                    self.timer(w);
                }
                Fired::Early(left) => self.set_timer(w, left),
                Fired::Stale => self.kill_timer(w),
            },
            MSG_MORPH_DONE => {
                if w == self.generation {
                    self.finish_morph();
                }
            }
            MSG_COVER => self.read_cover(),
            MSG_CALENDAR => {
                if self.face == Face::Clock
                    && self.shared.config.idle == IslandIdle::NextEvent
                    && self.refresh_face(0)
                {
                    self.read_cover();
                }
            }
            MSG_SCREENSHOT_CAPTURED => {
                self.show();
            }
            MSG_SCREENSHOT => {
                self.show();
                if let Some(saved) = screenshot::take_result() {
                    if self.shared.config.shelf.captures_to_shelf {
                        let path = saved.path.to_string_lossy().into_owned();
                        let mut cx = Cx {
                            shared: &mut self.shared,
                            effects: &mut self.effects,
                        };
                        shelf::add_paths(&[path], &mut cx);
                    }
                    self.effects
                        .push(Effect::Toast(screenshot::toast_for_active(&saved)));
                }
            }
            WM_DROPFILES => {
                let (_, files) = crate::bar::drop_target::take_dropped_files(HDROP(w as *mut _));
                let added = {
                    let mut cx = Cx {
                        shared: &mut self.shared,
                        effects: &mut self.effects,
                    };
                    shelf::add_paths(&files, &mut cx)
                };
                if added && self.tabs.iter().any(|t| t.1.id == TabId::Shelf) {
                    self.last = Some(TabId::Shelf);
                    self.note_last_panel(TabId::Shelf);
                    if self.pose != Pose::Card {
                        self.input(Input::ToggleCard);
                    } else if self.open != Some(TabId::Shelf) {
                        self.switch_tab(TabId::Shelf);
                    }
                }
            }
            WM_HOTKEY => self.hotkey(w as i32),
            WM_MOUSEMOVE => {
                let (x, y) = point(l);
                self.pointer_moved(x, y);
            }
            WM_MOUSELEAVE => {
                // A drag keeps the card open; the release looks again.
                if self.pointer.captured.is_none()
                    && self.pointer.inside
                    && !self.pointer.dragging_files
                {
                    self.pointer_left();
                }
            }
            WM_LBUTTONDOWN => {
                let (x, y) = point(l);
                self.pressed(x, y);
            }
            WM_LBUTTONUP => {
                let (x, y) = point(l);
                self.released(x, y);
            }
            WM_RBUTTONDOWN => {
                let (x, y) = point(l);
                self.right_pressed(x, y);
            }
            WM_MOUSEWHEEL => {
                // The wheel comes in screen coordinates.
                let (x, y) = point(l);
                let (left, top) = self.layout.origin;
                let delta = i32::from(((w >> 16) & 0xFFFF) as u16 as i16);
                self.wheel_turned(x - left, y - top, delta);
            }
            WM_CAPTURECHANGED => self.capture_changed(),
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => self.display_changed(),
            WM_TIMECHANGE | WM_POWERBROADCAST => {
                if self.face == Face::Clock && self.refresh_face(0) {
                    self.read_cover();
                }
                if msg == WM_POWERBROADCAST {
                    self.broadcast(msg, WPARAM(w), LPARAM(l));
                }
            }
            WM_ENDSESSION => {
                if w != 0 {
                    self.flush_last_panel();
                    if !self.placement.secondary {
                        super::persist::flush_and_wait(super::persist::SHUTDOWN_FLUSH_TIMEOUT);
                    }
                }
                self.broadcast(msg, WPARAM(w), LPARAM(l));
            }
            _ if msg != 0 && msg == CONFIG_MESSAGE.get() => self.reload_config(),
            _ => {
                self.broadcast(msg, WPARAM(w), LPARAM(l));
                if msg == MSG_WIDGETS_NET
                    && self.face == Face::Clock
                    && self.shared.config.idle == IslandIdle::NextEvent
                    && self.refresh_face(0)
                {
                    self.read_cover();
                }
            }
        }
        self.settle_effects();
    }

    fn timer(&mut self, id: usize) {
        match id {
            TIMER_HOVER => self.input(Input::HoverElapsed),
            TIMER_FILE_DRAG => self.check_file_drag(),
            TIMER_LEAVE => self.input(Input::LeaveElapsed),
            TIMER_TOAST => {
                if self.queue.advance() {
                    self.present_toast(motion::PILL_FADE_OUT_MS);
                } else {
                    self.input(Input::ToastCleared);
                }
            }
            TIMER_CLOCK => {
                if self.face == Face::Clock && self.refresh_face(0) {
                    self.read_cover();
                }
            }
            TIMER_FULLSCREEN | TIMER_COVER_RETRY => self.read_cover(),
            TIMER_SCREENS => self.screens_settled(),
            TIMER_MORPH_FALLBACK => self.finish_morph(),
            TIMER_TRIM if self.pose != Pose::Card => power::trim_memory(),
            TIMER_SAVE_PANEL => self.flush_last_panel(),
            TIMER_METAL => self.flow_metal(),
            _ => {}
        }
    }

    // ------------------------------------------------------------- helpers

    /// Logs an error once while it repeats, and hands a lost device over.
    fn report(&mut self, what: &str, error: &anyhow::Error) {
        let text = format!("isla, {what}: {error:#}");
        if text != self.last_error {
            note(&text);
            self.last_error = text;
        }
        if crate::recovery::device_lost(error) {
            crate::recovery::graphics_error(error);
        }
    }

    /// Drops the error after reporting it: a piece that fails to draw must
    /// not leave the form, the region and the pose out of step.
    fn check<T>(&mut self, what: &str, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.report(what, &error);
                None
            }
        }
    }

    fn set_timer(&self, id: usize, ms: u32) {
        if let Some(hwnd) = self.window.live() {
            // SAFETY: Our own window; arming an id again restarts it.
            unsafe { SetTimer(Some(hwnd), id, ms, None) };
        }
    }

    fn kill_timer(&self, id: usize) {
        if let Some(hwnd) = self.window.live() {
            // SAFETY: Our own window; stopping an unknown id does nothing.
            let _ = unsafe { KillTimer(Some(hwnd), id) };
        }
    }

    fn arm(&mut self, id: usize, ms: u32) {
        self.timers
            .arm(id, Instant::now() + Duration::from_millis(u64::from(ms)));
        self.set_timer(id, ms);
    }

    fn cancel(&mut self, id: usize) {
        if self.timers.cancel(id) {
            self.kill_timer(id);
        }
    }

    fn fade(&self, delay_ms: u32, ms: u32) -> Fade {
        Fade {
            delay_ms: scaled_ms(delay_ms, self.speed),
            ms: scaled_ms(ms, self.speed),
        }
    }

    fn fade_layer(&mut self, layer: Layer, visible: bool, fade: Fade) {
        let result = self.scene.fade(layer, visible, fade);
        self.check("fundido", result);
    }

    // ------------------------------------------------------------- modules

    fn with_module<R>(
        &mut self,
        id: ModuleId,
        what: &str,
        action: impl FnOnce(&mut dyn Module, &mut Cx) -> Result<R>,
    ) -> Option<R> {
        let slot = self.modules.iter_mut().find(|slot| slot.id == id)?;
        let result = action(
            slot.module.as_mut(),
            &mut Cx {
                shared: &mut self.shared,
                effects: &mut self.effects,
            },
        );
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                self.report(&format!("{what} de {id:?}"), &error);
                None
            }
        }
    }

    fn sync_delete_hotkey(&mut self) {
        let want = wants_delete_hotkey(
            self.placement.secondary,
            self.pose,
            self.open,
            self.pointer.inside,
        );
        let hwnd = self.window.live();
        self.delete_hotkey_active = next_delete_hotkey_state(
            self.delete_hotkey_active,
            want,
            || {
                let Some(hwnd) = hwnd else {
                    return false;
                };
                // SAFETY: Registers VK_DELETE (0x2E) with MOD_NOREPEAT only while the
                // pointer is over the open Notifications tab.
                unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey(
                        Some(hwnd),
                        HOTKEY_DELETE_NOTICE,
                        DELETE_HOTKEY_MODIFIERS,
                        0x2E,
                    )
                    .is_ok()
                }
            },
            || {
                if let Some(hwnd) = hwnd {
                    hotkeys::unregister(hwnd.0 as isize, HOTKEY_DELETE_NOTICE);
                }
            },
        );
    }

    fn confirmed_last_panel(&self) -> Option<TabId> {
        super::persist::confirmed_last_panel()
            .and_then(|key| tab_id_from_key(&key))
            .or(self.persisted_last_panel)
    }

    fn note_last_panel(&mut self, tab: TabId) {
        if self.placement.secondary {
            return;
        }
        if self.confirmed_last_panel() == Some(tab) {
            self.dirty_last_panel = None;
            self.cancel(TIMER_SAVE_PANEL);
            return;
        }
        self.dirty_last_panel = Some(tab);
        self.arm(TIMER_SAVE_PANEL, SAVE_PANEL_DEBOUNCE_MS);
    }

    fn flush_last_panel(&mut self) {
        self.cancel(TIMER_SAVE_PANEL);
        let Some(tab) = self.dirty_last_panel.take() else {
            return;
        };
        if self.placement.secondary || self.confirmed_last_panel() == Some(tab) {
            return;
        }
        let key = tab_id_to_key(tab).to_owned();
        self.shared.config.last_panel.clone_from(&key);
        #[cfg(not(test))]
        super::persist::enqueue(super::persist::SaveOp::LastPanel(key));
        #[cfg(test)]
        {
            self.persisted_last_panel = Some(tab);
        }
    }

    fn request_idle_calendar(&self) {
        let url = &self.shared.config.widgets.calendar_ics_url;
        let hwnd = self.window.live().map_or(0, |h| h.0 as isize);
        crate::island::modules::widgets::refresh_calendar(url, hwnd, MSG_CALENDAR);
    }

    fn broadcast(&mut self, msg: u32, w: WPARAM, l: LPARAM) {
        let mut errors = Vec::new();
        for slot in &mut self.modules {
            let mut cx = Cx {
                shared: &mut self.shared,
                effects: &mut self.effects,
            };
            if let Err(error) = slot.module.message(msg, w, l, &mut cx) {
                errors.push((slot.id, error));
            }
        }
        for (id, error) in errors {
            self.report(&format!("mensaje de {id:?}"), &error);
        }
    }

    /// Starts a module and puts it in its place. One that fails is let go.
    fn start_module(&mut self, id: ModuleId, mut module: Box<dyn Module>) {
        module.set_secondary(self.placement.secondary);
        let started = module.start(&mut Cx {
            shared: &mut self.shared,
            effects: &mut self.effects,
        });
        if self
            .check(&format!("arranque de {id:?}"), started)
            .is_none()
        {
            self.failed.push(id);
            return;
        }
        let place = self
            .modules
            .iter()
            .position(|slot| slot.id as usize > id as usize)
            .unwrap_or(self.modules.len());
        self.modules.insert(
            place,
            Slot {
                id,
                module,
                seen: Seen::default(),
            },
        );
    }

    fn drop_module(&mut self, id: ModuleId) {
        if self.pointer.captured == Some(id) {
            self.cancel_capture();
        }
        self.modules.retain(|slot| slot.id != id);
        if self.face == Face::Module(id) {
            self.face = Face::Empty;
        }
    }

    /// Tells each module which of its parts are on screen, only on change.
    fn sync_seen(&mut self) {
        let card = (self.pose == Pose::Card || self.closing)
            .then(|| self.open_tab().map(|(id, _)| id))
            .flatten();
        let pill = match self.face {
            Face::Module(id) if self.pose == Pose::Pill => Some(id),
            _ => None,
        };
        self.sync_delete_hotkey();
        let mut errors = Vec::new();
        for slot in &mut self.modules {
            let seen = Seen {
                pill: pill == Some(slot.id),
                card: card == Some(slot.id),
            };
            if slot.seen == seen {
                continue;
            }
            slot.seen = seen;
            let mut cx = Cx {
                shared: &mut self.shared,
                effects: &mut self.effects,
            };
            if let Err(error) = slot.module.seen(seen, &mut cx) {
                errors.push((slot.id, error));
            }
        }
        for (id, error) in errors {
            self.report(&format!("visibilidad de {id:?}"), &error);
        }
    }

    fn settle_effects(&mut self) {
        for _ in 0..EFFECT_ROUNDS {
            if self.effects.is_empty() {
                break;
            }
            self.run_effects();
        }
        if !self.effects.is_empty() {
            // Two parts that keep invalidating each other would hang the thread.
            self.effects.clear();
            note("isla: los módulos no dejan de pedir cambios; se descartan");
        }
        self.sync_backdrop();
    }

    fn run_effects(&mut self) {
        let (mut tabs, mut pill, mut backdrop) = (false, false, false);
        let mut cards = Vec::new();
        let mut shown = None;
        let mut open_tab = None;
        let mut file_drag = None;
        let mut dismissed_current = false;
        for effect in std::mem::take(&mut self.effects) {
            match effect {
                Effect::Dismiss(key) => {
                    dismissed_current |= self.queue.remove(key) == Removed::Current;
                }
                Effect::Toast(toast) => {
                    let route = route(
                        toast.log,
                        self.machine.accepts_toasts(),
                        self.pose == Pose::Card,
                    );
                    if route.log {
                        self.shared.history.push(LogEntry {
                            icon: toast.icon.clone(),
                            title: toast.title.clone(),
                            body: toast.body.clone(),
                            at_unix: SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map_or(0, |since| since.as_secs()),
                            app_id: String::new(),
                        });
                        cards.push(TabId::Notifications);
                    }
                    if route.show {
                        let meta = Meta {
                            key: toast.key,
                            priority: toast.priority,
                            duration_ms: toast.duration_ms,
                        };
                        match self.queue.push(meta, toast) {
                            Pushed::Shown => shown = Some(motion::PILL_FADE_OUT_MS),
                            // Same toast with a new value: no fade, no lag.
                            Pushed::Replaced => shown = shown.or(Some(0)),
                            Pushed::Queued | Pushed::Dropped => {}
                        }
                    }
                }
                Effect::Invalidate(Part::Tabs) => tabs = true,
                Effect::Invalidate(Part::Pill) => pill = true,
                Effect::Invalidate(Part::Backdrop) => backdrop = true,
                Effect::Invalidate(Part::Card(id)) => cards.push(id),
                Effect::OpenTab(id) => open_tab = Some(id),
                Effect::FileDrag(over) => file_drag = Some(over),
            }
        }
        if let Some(tab) = open_tab
            && self.tabs.iter().any(|t| t.1.id == tab)
        {
            self.last = Some(tab);
            if self.pose != Pose::Card {
                self.input(Input::ToggleCard);
            } else if self.open != Some(tab) {
                self.switch_tab(tab);
            } else {
                self.note_last_panel(tab);
                cards.push(tab);
            }
        }
        if let Some(over) = file_drag {
            self.file_drag(over);
        }
        if dismissed_current && shown.is_none() {
            if self.queue.current().is_some() {
                shown = Some(motion::PILL_FADE_OUT_MS);
            } else {
                self.cancel(TIMER_TOAST);
                self.input(Input::ToastCleared);
            }
        }
        // A burst of toasts draws only the one that ends up in front.
        if let Some(fade_ms) = shown {
            self.present_toast(fade_ms);
        }
        if tabs {
            self.refresh_tabs();
        }
        if self.pose == Pose::Card && self.open.is_some_and(|open| cards.contains(&open)) {
            self.refresh_card();
        }
        if pill && self.pose == Pose::Pill {
            let width_changed = self.refresh_face(0);
            self.sync_seen();
            self.morph(Motion::Panel);
            if width_changed {
                self.read_cover();
            }
        }
        if backdrop {
            self.refresh_backdrop(scaled_ms(motion::TINT_FADE_MS, self.speed));
        }
    }

    /// Whether what shows now takes the background of that module: only its own
    /// pill and tab do, and the volume toast, which stands in for the pill.
    fn wears(&self, id: ModuleId) -> bool {
        match self.pose {
            Pose::Pill => self.pill_owner == Some(id),
            Pose::Toast => self.shows_volume(),
            Pose::Card => self.open_tab().is_some_and(|(open, _)| open == id),
            Pose::Strip | Pose::Hidden => false,
        }
    }

    /// Follows what shows. While the owner is the same its brush stays: Music
    /// lets go of its own under a toast, and a new one would blink.
    fn sync_backdrop(&mut self) {
        if !self.tint_owner.is_some_and(|id| self.wears(id)) {
            self.refresh_backdrop(scaled_ms(motion::TINT_FADE_MS, self.speed));
        }
    }

    fn refresh_backdrop(&mut self, ms: u32) {
        let mut ids: Vec<_> = self.modules.iter().map(|slot| slot.id).collect();
        ids.retain(|&id| self.wears(id));
        let found: Option<(ModuleId, Tint)> = ids.into_iter().find_map(|id| {
            let tint = self.with_module(id, "fondo", |module, cx| module.backdrop(cx))??;
            Some((id, tint))
        });
        self.tint_owner = found.as_ref().map(|(id, _)| *id);
        let result = self
            .scene
            .set_tint(found.as_ref().map(|(_, tint)| tint), ms);
        self.check("fondo", result);
    }

    // --------------------------------------------------------------- poses

    fn input(&mut self, input: Input) {
        for action in self.machine.handle(input) {
            match action {
                Action::Pose(pose) => self.go(pose),
                Action::ArmHover(ms) => self.arm(TIMER_HOVER, ms),
                Action::CancelHover => self.cancel(TIMER_HOVER),
                Action::ArmLeave(ms) => self.arm(TIMER_LEAVE, ms),
                Action::CancelLeave => self.cancel(TIMER_LEAVE),
            }
        }
    }

    fn go(&mut self, to: Pose) {
        let from = self.pose;
        if from == to {
            return;
        }
        self.pose = to;
        if from == Pose::Card {
            self.cancel_capture();
            self.leave_content();
            self.pointer.bar_down = None;
            self.closing = true;
        }
        if to == Pose::Hidden {
            // Nothing shows while hidden, nor pops up late when it comes back.
            self.queue.clear();
            self.cancel(TIMER_TOAST);
            self.input(Input::ToastCleared);
        }

        let width_changed = if to == Pose::Card {
            self.open_card(from);
            let out = self.fade(0, motion::PILL_FADE_OUT_MS);
            self.fade_layer(Layer::Face, false, out);
            let enter = self.fade(motion::CARD_FADE_IN_DELAY_MS, motion::CARD_FADE_IN_MS);
            self.fade_layer(Layer::Card, true, enter);
            false
        } else {
            let had_face = matches!(from, Pose::Pill | Pose::Toast);
            let has_face = matches!(to, Pose::Pill | Pose::Toast);
            // One face hands over to the next only while both are visible.
            let handover = if had_face && has_face {
                motion::PILL_FADE_OUT_MS
            } else {
                0
            };
            let width_changed = self.refresh_face(handover);
            self.sync_seen();
            if from == Pose::Card {
                let out = self.fade(0, motion::CARD_FADE_OUT_MS);
                self.fade_layer(Layer::Card, false, out);
            }
            if has_face && !had_face {
                let enter = self.fade(motion::PILL_FADE_IN_DELAY_MS, motion::PILL_FADE_IN_MS);
                self.fade_layer(Layer::Face, true, enter);
            } else if had_face && !has_face {
                let out = self.fade(0, motion::PILL_FADE_OUT_MS);
                self.fade_layer(Layer::Face, false, out);
            }
            width_changed
        };
        self.morph(motion_between(from, to));

        // The machine ignores the pointer while hidden, and a form that grows
        // under a still pointer gets no new movement from it.
        if from == Pose::Hidden {
            self.pointer.inside = false;
        }
        let over = self.cursor_is_over();
        if over && !self.pointer.inside && (from == Pose::Hidden || to == Pose::Card) {
            self.pointer_entered();
        } else if !over && self.pointer.inside {
            self.pointer_left();
        }
        if width_changed && !self.reading_cover {
            self.read_cover();
        }
    }

    fn wanted_target(&self) -> Target {
        target(
            self.pose,
            self.pill_width,
            self.queue
                .current()
                .map_or(ToastSize::Hud, |(_, toast)| toast.size),
            self.open_tab().map(|(_, tab)| tab.height),
            self.layout.metrics.shape,
        )
    }

    fn morph(&mut self, motion: Motion) {
        self.morph_with(motion::spring_for_mode(
            motion,
            self.speed,
            self.shared.config.motion,
            self.reduced,
        ));
    }

    fn morph_with(&mut self, spring: Spring) {
        let to = self.wanted_target();
        if to == self.target {
            if !self.morphing {
                self.settled();
            }
            return;
        }
        let metrics = self.layout.metrics;
        let mut region = geometry::region_aligned(
            geometry::form(self.target, metrics),
            geometry::form(to, metrics),
            metrics,
            self.layout.size.0,
            self.layout.align,
        );
        // Interrupted halfway, the form on screen can exceed both ends.
        if self.morphing
            && let Some(current) = self.region
        {
            region = union(region, current);
        }
        self.target = to;
        self.morphing = true;
        if crate::gfx::metal_flows() {
            self.arm(TIMER_METAL, 1);
        }
        self.generation = self.generation.wrapping_add(1);
        // What already counts as the form has to receive the mouse.
        self.set_region(union(region, self.resting_bounds()));
        self.show();
        self.arm(
            TIMER_MORPH_FALLBACK,
            motion::settle_ms(spring).saturating_add(MORPH_MARGIN_MS),
        );
        let done = self
            .window
            .live()
            .map(|hwnd| (hwnd, MSG_MORPH_DONE, self.generation));
        let result = self.scene.morph(to, spring, done);
        self.check("transformación", result);
    }

    fn finish_morph(&mut self) {
        if self.morphing {
            self.morphing = false;
            self.cancel(TIMER_MORPH_FALLBACK);
            self.settled();
        }
    }

    /// The form reached its target: exact region, and what no longer shows goes.
    fn settled(&mut self) {
        self.set_region(self.resting_bounds());
        if self.pose == Pose::Hidden {
            if self.machine.hover_wake_active() {
                self.show();
            } else {
                self.hide();
            }
        }
        if matches!(self.pose, Pose::Strip | Pose::Hidden) {
            let result = self.scene.set_face(None, NO_FADE);
            self.check("cara", result);
        }
        if self.closing && self.pose != Pose::Card {
            self.closing = false;
            let result = self.scene.set_tabs(None);
            self.check("barra de pestañas", result);
            let result = self.scene.set_content(None, NO_FADE);
            self.check("contenido", result);
            self.sync_seen();
            self.arm(TIMER_TRIM, TRIM_DELAY_MS);
        }
        // The form shrank away from a still pointer.
        if self.pointer.inside
            && self.pointer.captured.is_none()
            && !self.pointer.dragging_files
            && !self.cursor_is_over()
        {
            self.pointer_left();
        }
    }

    /// Thin invisible sensor strip along the edge for `hidden_until_hover` (B2).
    fn wake_bounds(&self) -> Bounds {
        let metrics = self.layout.metrics;
        let s = metrics.scale();
        let win_w = self.layout.size.0;
        let win_h = self.layout.size.1;
        if self.layout.side_edge {
            let strip_h = (geometry::STRIP_WIDTH * s).ceil() as i32;
            let top = ((win_h - strip_h) / 2).max(0);
            let bottom = (top + strip_h).min(win_h);
            match self.layout.align {
                geometry::Align::Right => Bounds {
                    left: (win_w - 2).max(0),
                    top,
                    right: win_w,
                    bottom,
                },
                _ => Bounds {
                    left: 0,
                    top,
                    right: 2.min(win_w),
                    bottom,
                },
            }
        } else {
            let strip_w = (geometry::STRIP_WIDTH * s).ceil() as i32;
            let x = geometry::shape_x(strip_w as f32, win_w, metrics, self.layout.align);
            let left = x.floor().max(0.0) as i32;
            let right = (left + strip_w).min(win_w);
            Bounds {
                left,
                top: 0,
                right: right.max(left),
                bottom: 2.min(win_h),
            }
        }
    }

    /// Where the form ends, in window pixels.
    fn resting_bounds(&self) -> Bounds {
        if self.machine.hover_wake_active() && self.target == Target::Hidden {
            return self.wake_bounds();
        }
        let metrics = self.layout.metrics;
        let form = geometry::form(self.target, metrics);
        let mut bounds =
            geometry::region_aligned(form, form, metrics, self.layout.size.0, self.layout.align);
        // The gap above an open card is part of it: the strip that opens it
        // touches the screen edge, and the pointer is still there.
        if matches!(self.target, Target::Card { .. }) {
            bounds.top = 0;
        }
        bounds
    }

    fn set_region(&mut self, bounds: Bounds) {
        if self.region == Some(bounds) {
            return;
        }
        if let Some(hwnd) = self.window.live() {
            // SAFETY: Windows owns the region after a success; after a failure
            // it is still ours to delete.
            let installed = unsafe {
                let region = CreateRectRgn(bounds.left, bounds.top, bounds.right, bounds.bottom);
                // A null region would remove the clip and take every click.
                let installed = !region.is_invalid() && SetWindowRgn(hwnd, Some(region), true) != 0;
                if !installed && !region.is_invalid() {
                    let _ = DeleteObject(region.into());
                }
                installed
            };
            if !installed {
                note("isla: no se pudo recortar la ventana");
                return;
            }
        }
        self.region = Some(bounds);
    }

    fn show(&mut self) {
        if self.visible || (self.pose == Pose::Hidden && !self.machine.hover_wake_active()) {
            return;
        }
        self.visible = true;
        if let Some(hwnd) = self.window.live() {
            // In front as well: the menu bar took the place while it was away.
            raise(hwnd, true);
        }
        self.flow_metal();
    }

    /// Paints the liquid metal of now and asks for the next picture while it is seen.
    fn flow_metal(&mut self) {
        if !self.visible {
            return;
        }
        let painted = self.scene.flow(&self.shared.gfx);
        self.check("metal líquido", painted);
        if crate::gfx::metal_flows() {
            let ms = if self.morphing {
                METAL_MORPH_MS
            } else {
                crate::gfx::METAL_FRAME_MS
            };
            self.arm(TIMER_METAL, ms);
        }
    }

    fn hide(&mut self) {
        self.pointer.inside = false;
        self.sync_delete_hotkey();
        if !std::mem::replace(&mut self.visible, false) {
            return;
        }
        if let Some(hwnd) = self.window.live() {
            // SAFETY: Our own window.
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
    }

    // ------------------------------------------------------ pill and toasts

    fn shows_volume(&self) -> bool {
        self.pose == Pose::Toast
            && self
                .queue
                .current()
                .is_some_and(|(meta, _)| meta.key == KEY_VOLUME)
    }

    /// Shows the toast in front of the queue and starts counting its time.
    fn present_toast(&mut self, fade_ms: u32) {
        let Some(base_ms) = self.queue.current().map(|(meta, _)| meta.duration_ms) else {
            return;
        };
        let duration_ms =
            notice_duration_ms(base_ms, self.shared.config.accessibility.longer_notices);
        self.arm(TIMER_TOAST, duration_ms);
        let already = self.pose == Pose::Toast;
        self.input(Input::ToastShown);
        if already && self.pose == Pose::Toast {
            self.refresh_face(fade_ms);
            self.morph(Motion::Panel);
        }
    }

    /// Draws what the pill or the toast shows in the current pose.
    /// Returns `true` when `pill_width` changed so the caller can re-read cover.
    fn refresh_face(&mut self, fade_ms: u32) -> bool {
        self.cancel(TIMER_CLOCK);
        let mut width_changed = false;
        let visual = match self.pose {
            Pose::Hidden | Pose::Strip | Pose::Card => {
                // The old face stays in the scene until its layer fades out.
                self.face = Face::Empty;
                self.pill_owner = None;
                return false;
            }
            Pose::Toast => {
                self.face = Face::Toast;
                let metrics = self.layout.metrics;
                let drawn = self
                    .queue
                    .current()
                    .map(|(_, toast)| face::toast(&self.shared.gfx, toast, metrics))
                    .transpose();
                self.check("aviso", drawn).flatten()
            }
            Pose::Pill => {
                let drawn = self.module_face().or_else(|| self.idle_face());
                let (owner, width, visual) = match drawn {
                    Some((owner, face)) => (owner, face.width, Some(face.visual)),
                    None => (Face::Empty, CLOCK_PILL_WIDTH, None),
                };
                self.face = owner;
                self.pill_owner = match owner {
                    Face::Module(id) => Some(id),
                    _ => None,
                };
                width_changed = (width - self.pill_width).abs() > f32::EPSILON;
                self.pill_width = width;
                visual
            }
        };
        let fade = self.fade(0, fade_ms);
        let result = self.scene.set_face(visual.as_ref(), fade);
        self.check("cara", result);
        width_changed
    }

    /// The pill of the first module that has one.
    fn module_face(&mut self) -> Option<(Face, PillFace)> {
        let metrics = self.layout.metrics;
        let height = pill_height(metrics.shape) * metrics.scale();
        let ids: Vec<_> = self.modules.iter().map(|slot| slot.id).collect();
        // Music shows it next to the title instead of its dots.
        self.shared.timer = self.modules.iter().find_map(|slot| slot.module.timer());
        ids.into_iter().find_map(|id| {
            let face = self.with_module(id, "píldora", |module, cx| module.pill(height, cx))??;
            Some((Face::Module(id), face))
        })
    }

    fn idle_face(&mut self) -> Option<(Face, PillFace)> {
        let idle = self.shared.config.idle;
        if idle == IslandIdle::Nothing {
            return None;
        }
        // SAFETY: Read-only local time query.
        let now = unsafe { GetLocalTime() };
        let next_min = ms_to_next_minute(now.wSecond, now.wMilliseconds) + 50;
        let metrics = self.layout.metrics;
        let drawn = match idle {
            IslandIdle::Nothing => return None,
            IslandIdle::Clock => {
                self.arm(TIMER_CLOCK, next_min);
                face::clock(&self.shared.gfx, &system::time_text(false), metrics)
            }
            IslandIdle::Date => {
                self.arm(TIMER_CLOCK, next_min);
                // GetLocalTime().wDayOfWeek: 0 = Sunday .. 6 = Saturday -> Monday = 0.
                let mon0 = (usize::from(now.wDayOfWeek) + 6) % 7;
                let label = face::format_date_label(
                    mon0,
                    u32::from(now.wDay),
                    u32::from(now.wMonth),
                    strings::text(),
                );
                face::idle_date(&self.shared.gfx, &label, metrics)
            }
            IslandIdle::Weather => {
                self.arm(TIMER_CLOCK, next_min);
                let temp = idle_weather_temp(
                    crate::bar::weather::latest_shared().as_ref(),
                    self.shared.config.widgets.weather_fahrenheit,
                );
                face::idle_weather(&self.shared.gfx, &temp, metrics)
            }
            IslandIdle::ClockWeather => {
                self.arm(TIMER_CLOCK, next_min);
                let temp = idle_weather_temp(
                    crate::bar::weather::latest_shared().as_ref(),
                    self.shared.config.widgets.weather_fahrenheit,
                );
                face::idle_clock_weather(
                    &self.shared.gfx,
                    &system::time_text(false),
                    &temp,
                    metrics,
                )
            }
            IslandIdle::Battery => {
                self.arm(TIMER_CLOCK, next_min);
                let bat = battery::read_battery();
                if bat.has_battery {
                    face::idle_battery(&self.shared.gfx, bat.percent, bat.charging, metrics)
                } else {
                    face::clock(&self.shared.gfx, &system::time_text(false), metrics)
                }
            }
            IslandIdle::System => {
                self.arm(TIMER_CLOCK, 5000);
                let reading = self.sampler.sample();
                face::idle_system(&self.shared.gfx, reading.cpu, reading.memory, metrics)
            }
            IslandIdle::NextEvent => {
                self.arm(TIMER_CLOCK, next_min);
                self.request_idle_calendar();
                let now_unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let event = crate::island::modules::widgets::next_calendar_event();
                let label = idle_next_event_text(
                    event.as_ref(),
                    now_unix,
                    strings::text(),
                    system::unix_to_local_date,
                );
                face::idle_next_event(&self.shared.gfx, &label, metrics)
            }
        };
        let face = self.check("reposo", drawn)?;
        Some((Face::Clock, face))
    }

    // ---------------------------------------------------------------- card

    fn collect_tabs(&self) -> Vec<(ModuleId, TabInfo)> {
        self.modules
            .iter()
            .filter_map(|slot| Some((slot.id, slot.module.tab(&self.shared)?)))
            .collect()
    }

    fn tab_ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|(_, tab)| tab.id).collect()
    }

    fn open_tab(&self) -> Option<(ModuleId, TabInfo)> {
        let open = self.open?;
        self.tabs.iter().copied().find(|(_, tab)| tab.id == open)
    }

    fn open_card(&mut self, from: Pose) {
        self.cancel(TIMER_TRIM);
        self.cancel(TIMER_CLOCK);
        self.closing = false;
        self.face = Face::Empty;
        self.tabs = self.collect_tabs();
        let ids = self.tab_ids();
        // Resting on a toast opens the tab it comes from.
        let requested = self
            .queue
            .current()
            .filter(|_| from == Pose::Toast)
            .and_then(|(_, toast)| toast.open_tab);
        let dragging = self.pointer.dragging_files;
        let requested = if dragging {
            Some(TabId::Shelf)
        } else {
            requested
        };
        self.open = pick_tab(self.shared.config.open_on, self.last, &ids, requested);
        // A stand-in for a tab that is missing now is not the user's choice, nor is
        // the Shelf while files only pass over.
        if !dragging && self.last.is_none_or(|last| ids.contains(&last)) {
            self.last = self.open;
            if let Some(tab) = self.open {
                self.note_last_panel(tab);
            }
        }
        self.show_card(NO_FADE);
    }

    /// `seen` comes before `render`: Music asks the player for the position there.
    fn show_card(&mut self, fade: Fade) {
        self.sync_seen();
        self.render_tabs();
        self.render_card(fade);
    }

    fn switch_tab(&mut self, tab: TabId) {
        self.last = Some(tab);
        self.note_last_panel(tab);
        self.show_tab(tab);
    }

    fn show_tab(&mut self, tab: TabId) {
        if self.open == Some(tab) {
            return;
        }
        self.cancel_capture();
        self.leave_content();
        self.open = Some(tab);
        let fade = self.fade(0, motion::TAB_FADE_MS);
        self.show_card(fade);
        self.morph(Motion::Panel);
    }

    fn render_tabs(&mut self) {
        let tabs: Vec<_> = self.tabs.iter().map(|&(_, tab)| tab).collect();
        let active = tabs
            .iter()
            .position(|tab| Some(tab.id) == self.open)
            .unwrap_or(0);
        let drawn = tabbar::render(&self.shared.gfx, &tabs, active, self.layout.metrics);
        if let Some(bar) = self.check("barra de pestañas", drawn) {
            let result = self.scene.set_tabs(Some(&bar));
            self.check("barra de pestañas", result);
        }
    }

    fn render_card(&mut self, fade: Fade) {
        let content = self.open_tab().and_then(|(id, tab)| {
            let scale = self.layout.metrics.card_scale();
            let prev_scale = self.shared.scale;
            self.shared.scale = scale;
            let height = content_height(Some(tab.height)) * scale;
            let res = self.with_module(id, "pestaña", |module, cx| {
                module.render(CARD_WIDTH * scale, height, cx)
            });
            self.shared.scale = prev_scale;
            res?
        });
        let result = self.scene.set_content(content.as_ref(), fade);
        self.check("contenido", result);
    }

    /// The open tab has new content, perhaps of another height.
    fn refresh_card(&mut self) {
        if !self.refresh_tabs() {
            self.render_card(NO_FADE);
        }
    }

    /// Reads the tabs again. `true` if that also drew the open one.
    fn refresh_tabs(&mut self) -> bool {
        let tabs = self.collect_tabs();
        if tabs == self.tabs {
            return false;
        }
        let before = self.open_tab();
        self.tabs = tabs;
        if self.pose != Pose::Card {
            return false;
        }
        let after = self.open_tab();
        if after.is_none() {
            self.cancel_capture();
            self.leave_content();
            self.open = self.tab_ids().first().copied();
            let fade = self.fade(0, motion::TAB_FADE_MS);
            self.show_card(fade);
        } else {
            self.render_tabs();
            if after != before {
                self.render_card(NO_FADE);
            }
        }
        self.morph(Motion::Panel);
        after != before
    }

    /// Asks again for everything on screen, as after changing modules.
    fn redraw(&mut self) {
        self.tabs = self.collect_tabs();
        match self.pose {
            Pose::Card => {
                if self.open_tab().is_none() {
                    self.open = self.tab_ids().first().copied();
                }
                self.show_card(NO_FADE);
            }
            Pose::Pill | Pose::Toast => {
                self.refresh_face(0);
                self.sync_seen();
            }
            Pose::Strip | Pose::Hidden => self.sync_seen(),
        }
        self.refresh_backdrop(0);
    }

    fn open_settings(&mut self) {
        let settings = std::env::current_exe()
            .map(|exe| exe.with_file_name("pixel-isla-ajustes.exe"))
            .ok()
            .filter(|path| path.exists());
        let Some(path) = settings else {
            note("isla: no se encontró pixel-isla-ajustes.exe junto al ejecutable");
            return;
        };
        // The shell can take seconds to start an app; keep it off the UI thread.
        let opening = std::thread::Builder::new()
            .name("pixel-isla-open".into())
            .spawn(move || {
                // SAFETY: Balanced on this thread, which only lives for the call.
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                if let Err(error) = launcher::open(&path.to_string_lossy()) {
                    note(&format!("isla: {error}"));
                }
                if com.is_ok() {
                    // SAFETY: Matches the successful call above.
                    unsafe { CoUninitialize() };
                }
            });
        if let Err(error) = opening {
            self.report("Ajustes", &error.into());
            return;
        }
        if self.pose == Pose::Card {
            self.input(Input::ToggleCard);
        }
    }

    // ------------------------------------------------------------- pointer

    fn cursor_is_over(&self) -> bool {
        if self.window.live().is_none() {
            return self.pointer.inside;
        }
        let mut cursor = POINT::default();
        // SAFETY: Reads the pointer position into a live local.
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            return false;
        }
        let (left, top) = self.layout.origin;
        contains(self.resting_bounds(), cursor.x - left, cursor.y - top)
    }

    /// Card coordinates start at its top left corner.
    fn to_card(&self, x: i32, y: i32) -> (f32, f32) {
        let form = geometry::form(self.target, self.layout.metrics);
        let left = geometry::shape_x(
            form.width,
            self.layout.size.0,
            self.layout.metrics,
            self.layout.align,
        );
        (x as f32 - left, y as f32 - form.top)
    }

    /// Content coordinates start below the tab bar. A drag can leave them.
    fn to_content(&self, x: i32, y: i32) -> (f32, f32) {
        let (x, y) = self.to_card(x, y);
        (x, y - TAB_BAR_HEIGHT * self.layout.metrics.card_scale())
    }

    /// Position inside the tab's content, if it is there.
    fn content_point(&self, x: i32, y: i32) -> Option<(f32, f32)> {
        let (x, y) = self.to_content(x, y);
        let form = geometry::form(self.target, self.layout.metrics);
        let height = form.height - TAB_BAR_HEIGHT * self.layout.metrics.card_scale();
        (x >= 0.0 && x < form.width && y >= 0.0 && y < height).then_some((x, y))
    }

    fn track_leave(&mut self) {
        let Some(hwnd) = self.window.live() else {
            return;
        };
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `track` describes our live window. If the pointer is not
        // really there, Windows reports the leave at once.
        let result = unsafe { TrackMouseEvent(&mut track) };
        self.check("seguimiento del puntero", result.map_err(Into::into));
    }

    fn pointer_entered(&mut self) {
        self.pointer.inside = true;
        self.track_leave();
        self.input(Input::PointerEntered);
        self.sync_delete_hotkey();
    }

    /// Files are being dragged over the island, or no longer are. Whoever drags them
    /// has the pointer, so Windows tells of a leave that did not happen.
    fn file_drag(&mut self, over: bool) {
        if std::mem::replace(&mut self.pointer.dragging_files, over) == over {
            return;
        }
        if over {
            self.arm(TIMER_FILE_DRAG, FILE_DRAG_CHECK_MS);
            if self.pose == Pose::Card && self.tab_ids().contains(&TabId::Shelf) {
                self.show_tab(TabId::Shelf);
            }
            // Only resting on it opens it, as with the pointer alone.
            self.input(Input::PointerEntered);
            return;
        }
        self.cancel(TIMER_FILE_DRAG);
        if self.cursor_is_over() {
            self.pointer_entered();
        } else {
            self.pointer_left();
        }
    }

    /// The program that drags may die, or the Shelf be turned off, and then nobody
    /// tells that the files are gone: without a button down there is no drag.
    fn check_file_drag(&mut self) {
        // SAFETY: Reads the state of the mouse buttons.
        let held = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0;
        if self.window.live().is_some() && (held(VK_LBUTTON) || held(VK_RBUTTON)) {
            self.arm(TIMER_FILE_DRAG, FILE_DRAG_CHECK_MS);
            return;
        }
        shelf::drag_ended(self.shared.hwnd);
        self.file_drag(false);
    }

    fn pointer_left(&mut self) {
        self.pointer.inside = false;
        let lit = self.scene.light_near(None);
        self.check("luces", lit);
        self.sync_delete_hotkey();
        self.leave_content();
        self.input(Input::PointerLeft);
    }

    /// `true` if the module took the event.
    fn send_pointer(&mut self, id: ModuleId, event: Pointer) -> bool {
        self.with_module(id, "puntero", |module, cx| module.pointer(event, cx))
            .unwrap_or(false)
    }

    fn leave_content(&mut self) {
        self.pointer.content_down = false;
        if std::mem::replace(&mut self.pointer.over_content, false)
            && let Some((id, _)) = self.open_tab()
        {
            self.send_pointer(id, Pointer::Leave);
        }
    }

    fn pointer_moved(&mut self, x: i32, y: i32) {
        if let Some(id) = self.pointer.captured {
            let (x, y) = self.to_content(x, y);
            self.send_pointer(id, Pointer::Move { x, y });
            return;
        }
        // While it shrinks the window is larger than the form: what counts is
        // where the form is going.
        let over = contains(self.resting_bounds(), x, y);
        if over && !self.pointer.inside {
            self.pointer_entered();
        } else if !over && self.pointer.inside {
            self.pointer_left();
        }
        if over {
            let lit = self.scene.light_near(Some(x as f32));
            self.check("luces", lit);
        }
        if self.pose != Pose::Card || !over {
            return;
        }
        match (self.content_point(x, y), self.open_tab()) {
            (Some((x, y)), Some((id, _))) => {
                self.pointer.over_content = true;
                self.send_pointer(id, Pointer::Move { x, y });
            }
            _ => self.leave_content(),
        }
    }

    fn pressed(&mut self, x: i32, y: i32) {
        // A tap arrives without any movement before it.
        self.pointer_moved(x, y);
        if self.pose != Pose::Card || !self.pointer.inside {
            return; // A click never opens the island.
        }
        self.pointer.bar_down = self.bar_hit(x, y);
        let (Some((x, y)), Some((id, _))) = (self.content_point(x, y), self.open_tab()) else {
            return;
        };
        self.pointer.content_down = true;
        if self.send_pointer(id, Pointer::Down { x, y }) {
            self.pointer.captured = Some(id);
            if let Some(hwnd) = self.window.live() {
                // SAFETY: Our own window, until the release.
                unsafe { SetCapture(hwnd) };
            }
        }
    }

    fn right_pressed(&mut self, x: i32, y: i32) {
        self.pointer_moved(x, y);
        if self.pose != Pose::Card || !self.pointer.inside {
            return;
        }
        let (Some((cx, cy)), Some((id, _))) = (self.content_point(x, y), self.open_tab()) else {
            return;
        };
        let packed =
            (((cy.round() as i32 as u16) as usize) << 16) | ((cx.round() as i32 as u16) as usize);
        self.with_module(id, "clic derecho", |module, ctx| {
            module.message(WM_RBUTTONDOWN, WPARAM(0), LPARAM(packed as isize), ctx)
        });
    }

    fn released(&mut self, x: i32, y: i32) {
        let bar_down = self.pointer.bar_down.take();
        let content_down = std::mem::replace(&mut self.pointer.content_down, false);
        if let Some(id) = self.pointer.captured.take() {
            self.release_mouse();
            let (cx, cy) = self.to_content(x, y);
            self.send_pointer(id, Pointer::Up { x: cx, y: cy });
            // The leave did not count during the drag.
            if contains(self.resting_bounds(), x, y) {
                self.track_leave();
            } else if self.pointer.inside {
                self.pointer_left();
            }
            return;
        }
        if self.pose != Pose::Card {
            return;
        }
        if let Some(hit) = bar_down {
            if self.bar_hit(x, y) == Some(hit) {
                self.bar_clicked(hit);
            }
        } else if content_down
            && let Some((x, y)) = self.content_point(x, y)
            && let Some((id, _)) = self.open_tab()
        {
            self.send_pointer(id, Pointer::Up { x, y });
        }
    }

    fn bar_hit(&self, x: i32, y: i32) -> Option<TabHit> {
        let (x, y) = self.to_card(x, y);
        geometry::tab_hit(x, y, self.tabs.len(), self.layout.metrics)
    }

    fn bar_clicked(&mut self, hit: TabHit) {
        match hit {
            TabHit::Settings => self.open_settings(),
            TabHit::Tab(index) => {
                if let Some(&(_, tab)) = self.tabs.get(index) {
                    self.switch_tab(tab.id);
                }
            }
        }
    }

    fn release_mouse(&self) {
        if self.window.live().is_some() {
            // SAFETY: Only called while this window holds the capture.
            let _ = unsafe { ReleaseCapture() };
        }
    }

    /// Ends a drag that will not get its release.
    fn cancel_capture(&mut self) {
        if let Some(id) = self.pointer.captured.take() {
            self.release_mouse();
            self.drag_lost(id);
        }
    }

    fn drag_lost(&mut self, id: ModuleId) {
        self.pointer.content_down = false;
        self.pointer.over_content = false;
        self.send_pointer(id, Pointer::Leave);
    }

    fn capture_changed(&mut self) {
        // Our own releases get here with nothing captured, or after a newer press.
        // SAFETY: Read-only query of this thread's capture.
        if unsafe { GetCapture() } == self.window.0 {
            return;
        }
        let Some(id) = self.pointer.captured.take() else {
            return;
        };
        self.drag_lost(id);
        if self.cursor_is_over() {
            self.track_leave();
        } else if self.pointer.inside {
            self.pointer_left();
        }
    }

    fn wheel_turned(&mut self, x: i32, y: i32, delta: i32) {
        if !contains(self.resting_bounds(), x, y) {
            return;
        }
        let raw_notches = self.wheel.feed(delta);
        if raw_notches == 0 {
            return;
        }
        let notches = if self.shared.config.reverse_scroll {
            -raw_notches
        } else {
            raw_notches
        };
        match self.pose {
            Pose::Pill | Pose::Toast => {
                // Turning the wheel on stacked notification toasts cycles to the next notice;
                // volume HUD forwards to the pill owner; other HUD toasts ignore the wheel.
                let is_notice_toast = self.pose == Pose::Toast
                    && self
                        .queue
                        .current()
                        .is_some_and(|(_, toast)| matches!(toast.size, ToastSize::Notice));
                let other_hud_toast =
                    self.pose == Pose::Toast && !self.shows_volume() && !is_notice_toast;
                if is_notice_toast {
                    if self.queue.advance() {
                        self.present_toast(motion::PILL_FADE_OUT_MS);
                    }
                } else if !other_hud_toast && let Some(id) = self.pill_owner {
                    self.with_module(id, "rueda", |module, cx| {
                        module.wheel(notches, Zone::Pill, cx)
                    });
                }
            }
            Pose::Card => {
                let Some((id, tab)) = self.open_tab() else {
                    return;
                };
                if let Some((x, y)) = self.content_point(x, y) {
                    self.with_module(id, "rueda", |module, cx| {
                        module.wheel(notches, Zone::Card { x, y }, cx)
                    });
                } else if self.to_content(x, y).1 < 0.0 {
                    let next = neighbour(&self.tab_ids(), tab.id, notches);
                    self.switch_tab(next);
                }
            }
            Pose::Hidden | Pose::Strip => {}
        }
    }

    // ------------------------------------------------- system and settings

    fn hotkey(&mut self, id: i32) {
        match id {
            HOTKEY_TOGGLE => self.input(Input::ToggleCard),
            HOTKEY_HIDE => self.input(Input::ToggleHidden),
            HOTKEY_PLAY_PAUSE => {
                let ids: Vec<_> = self.modules.iter().map(|slot| slot.id).collect();
                for id in ids {
                    let handled = self.with_module(id, "atajo", |module, cx| {
                        module.command(Command::PlayPause, cx)
                    });
                    if handled == Some(true) {
                        break;
                    }
                }
            }
            HOTKEY_SCREENSHOT => {
                if !screenshot::is_in_flight()
                    && let Some(hwnd) = self.window.live()
                {
                    // Hide the island only for the ~80 ms BitBlt, then restore
                    // immediately if the worker could not be started.
                    self.hide();
                    if !screenshot::trigger_async(hwnd) {
                        self.show();
                    }
                }
            }
            HOTKEY_MIC_MUTE => {
                if let Some(muted) = pixel_shell::mic::toggle_all_mics() {
                    self.send_command(Command::SyncMicMuted(muted));
                }
            }
            HOTKEY_COLOR_PICK => self.send_command(Command::ColorPick),
            HOTKEY_SCREEN_RECORD => self.send_command(Command::ToggleRecording),
            HOTKEY_NEXT_OUTPUT => self.send_command(Command::CycleAudioOutput),
            HOTKEY_OBS_RECORD => self.send_command(Command::ObsRecord),
            HOTKEY_OBS_STREAM => self.send_command(Command::ObsStream),
            HOTKEY_CHAT => self.send_command(Command::ToggleChat),
            HOTKEY_TIMER => self.send_command(Command::ToggleTimer),
            HOTKEY_POWER_MODES => self.send_command(Command::CyclePowerMode),
            HOTKEY_NEW_REMINDER => self.send_command(Command::NewReminder),
            HOTKEY_DELETE_NOTICE => {
                if wants_delete_hotkey(
                    self.placement.secondary,
                    self.pose,
                    self.open,
                    self.pointer.inside,
                ) {
                    self.send_command(Command::DeleteSelected);
                }
            }
            id if (HOTKEY_LAUNCHER_BASE..HOTKEY_LAUNCHER_BASE + 6).contains(&id) => {
                self.send_command(Command::LaunchSlot((id - HOTKEY_LAUNCHER_BASE) as usize));
            }
            _ => {}
        }
    }

    fn send_command(&mut self, command: Command) {
        let ids: Vec<_> = self.modules.iter().map(|slot| slot.id).collect();
        for id in ids {
            let handled = self.with_module(id, "atajo", |module, cx| module.command(command, cx));
            if handled == Some(true) {
                break;
            }
        }
    }

    fn register_hotkeys(&self) {
        let Some(hwnd) = self.window.live() else {
            return;
        };
        if self.placement.secondary {
            return;
        }
        let config = &self.shared.config.hotkeys;
        let other_island_open = pixel_shell::island_link::other_island_is_running();
        if other_island_open {
            note(
                "isla: hay otra isla abierta; no se registran atajos compartidos (Ctrl+Alt+S/M/C/O/Shift+R) para evitar acciones duplicadas",
            );
        }
        let launcher_on = self.shared.config.launcher.enabled;
        let controls_on = self.shared.config.controls.enabled;
        let mut entries: Vec<(i32, &str, bool)> = vec![
            (HOTKEY_TOGGLE, &config.toggle, false),
            (HOTKEY_PLAY_PAUSE, &config.play_pause, false),
            (HOTKEY_HIDE, &config.hide, false),
            (HOTKEY_SCREENSHOT, &config.screenshot, true),
            (HOTKEY_MIC_MUTE, &config.mic_mute, true),
        ];
        if launcher_on {
            entries.push((HOTKEY_COLOR_PICK, &config.color_pick, true));
            entries.push((HOTKEY_SCREEN_RECORD, &config.screen_record, true));
            for (i, slot) in config.launcher_slots.iter().enumerate() {
                entries.push((HOTKEY_LAUNCHER_BASE + i as i32, slot.as_str(), true));
            }
        }
        if controls_on {
            entries.push((HOTKEY_NEXT_OUTPUT, &config.next_output, true));
            entries.push((HOTKEY_POWER_MODES, &config.power_modes, true));
        }
        if self.shared.config.widgets.enabled {
            entries.push((HOTKEY_TIMER, &config.timer, true));
            entries.push((HOTKEY_NEW_REMINDER, &config.new_reminder, true));
        }
        let streaming = &self.shared.config.streaming;
        if streaming.obs_enabled {
            entries.push((HOTKEY_OBS_RECORD, &config.obs_record, true));
            entries.push((HOTKEY_OBS_STREAM, &config.obs_stream, true));
        }
        if crate::island::modules::chat::wanted(streaming) {
            entries.push((HOTKEY_CHAT, &config.chat, true));
        }
        for (id, text, exact_only) in entries {
            if exact_only && other_island_open {
                continue;
            }
            if text.trim().is_empty() {
                continue; // Turned off.
            }
            let Some(chord) = hotkey::parse(text) else {
                note(&format!("isla: «{text}» no es un atajo válido"));
                continue;
            };
            if exact_only {
                if let Err(error) = hotkeys::register_exact(hwnd.0 as isize, id, chord) {
                    note(&format!(
                        "isla: atajo {} ocupado por otra app ({error}); no se reasigna a Shift",
                        chord.label()
                    ));
                }
            } else {
                match hotkeys::register(hwnd.0 as isize, id, chord) {
                    Ok(used) if used != chord => {
                        note(&format!(
                            "isla: {} estaba ocupado; se usa {}",
                            chord.label(),
                            used.label()
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => note(&format!("isla: atajo {}: {error}", chord.label())),
                }
            }
        }
    }

    fn unregister_hotkeys(&mut self) {
        self.delete_hotkey_active = false;
        if let Some(hwnd) = self.window.live() {
            for id in [
                HOTKEY_TOGGLE,
                HOTKEY_PLAY_PAUSE,
                HOTKEY_HIDE,
                HOTKEY_SCREENSHOT,
                HOTKEY_MIC_MUTE,
                HOTKEY_COLOR_PICK,
                HOTKEY_SCREEN_RECORD,
                HOTKEY_NEXT_OUTPUT,
                HOTKEY_DELETE_NOTICE,
                HOTKEY_OBS_RECORD,
                HOTKEY_OBS_STREAM,
                HOTKEY_CHAT,
                HOTKEY_TIMER,
                HOTKEY_POWER_MODES,
                HOTKEY_NEW_REMINDER,
            ]
            .into_iter()
            .chain(HOTKEY_LAUNCHER_BASE..HOTKEY_LAUNCHER_BASE + 6)
            {
                hotkeys::unregister(hwnd.0 as isize, id);
            }
        }
    }

    fn read_cover(&mut self) {
        if self.reading_cover {
            return;
        }
        self.reading_cover = true;
        let mut reading = cover::Reading {
            cover: None,
            retry: false,
        };
        for _ in 0..2 {
            let width_before = self.pill_width;
            let island = pill_screen_rect(self.layout, self.pill_width);
            reading = cover::read(island, self.layout.screen, cover_edge(self.layout));
            self.covered(reading.cover);
            if (self.pill_width - width_before).abs() <= f32::EPSILON {
                break;
            }
        }
        self.reading_cover = false;
        // SAFETY: Read-only Win32 query for the current foreground window.
        let fg_hwnd = unsafe { GetForegroundWindow() }.0 as isize;
        self.handle_cover_retry(fg_hwnd, reading.retry);
        let fg_changed = fg_hwnd != self.last_fg_hwnd;
        if fg_changed {
            // One island per screen (`all_monitors`): each reads its own cover; none follows the window.
            self.last_fg_hwnd = fg_hwnd;
        }
        let needs_app = !self.shared.config.games.app_rules.is_empty()
            || (self.shared.config.games.gamer_overlay && !self.shared.config.games.any_fullscreen);
        if needs_app && (fg_changed || !self.fg_app_cache.contains_key(&fg_hwnd)) {
            if self.fg_app_cache.len() >= 64 {
                self.fg_app_cache.clear();
            }
            let app = cover::foreground_process_name(fg_hwnd).unwrap_or_default();
            self.fg_app_cache.insert(fg_hwnd, app);
        }
        let fg_app = self.fg_app_cache.get(&fg_hwnd).map_or("", String::as_str);
        let rule = if self.shared.config.games.app_rules.is_empty() {
            None
        } else {
            match_app_rule(&self.shared.config.games.app_rules, fg_app)
        };
        let gamer_ok = self.cover != Cover::Fullscreen
            || pixel_core::island::theme::fullscreen_counts_as_game(
                self.shared.config.games.any_fullscreen,
                cover::exclusive_d3d_fullscreen(),
                fg_app,
            );
        if gamer_ok != self.gamer_ok {
            self.gamer_ok = gamer_ok;
            self.input(Input::Settings(self.machine_settings_now()));
        }
        self.input(Input::AppRule(rule));
    }

    /// Arms a single delayed cover re-read when a newly opened foreground window
    /// is not yet visible, is cloaked, or has no title (`ApplicationFrameWindow`).
    fn handle_cover_retry(&mut self, fg_hwnd: isize, retry: bool) {
        if retry && fg_hwnd != 0 {
            if self.retried_fg_hwnd != fg_hwnd {
                self.retried_fg_hwnd = fg_hwnd;
                self.arm(TIMER_COVER_RETRY, COVER_RETRY_MS);
            }
        } else {
            self.cancel(TIMER_COVER_RETRY);
            if !retry {
                self.retried_fg_hwnd = 0;
            }
        }
    }

    /// The machine's settings, with the game strip only when the front window is a game.
    fn machine_settings_now(&self) -> Settings {
        let mut settings = machine_settings(&self.shared.config);
        settings.gamer_overlay_in_fullscreen &= self.gamer_ok;
        settings
    }

    /// `None` on the way from one window to another: nothing covers the island
    /// then, and the pill would jump out over a maximized window at every Alt+Tab.
    fn covered(&mut self, reading: Option<Cover>) {
        let cover = reading.unwrap_or(self.cover);
        self.cover = cover;
        self.shared.cover = cover;
        if cover == Cover::Fullscreen {
            // Some full-screen apps leave without any window event.
            self.arm(TIMER_FULLSCREEN, FULLSCREEN_CHECK_MS);
        } else {
            self.cancel(TIMER_FULLSCREEN);
        }
        self.input(Input::Cover(cover));
        if cover == Cover::Fullscreen && self.pose == Pose::Hidden && self.morphing {
            // No goodbye over a game: it is gone at once.
            self.finish_morph();
        }
    }

    fn display_changed(&mut self) {
        pixel_shell::brightness::request_refresh();
        let Some(monitor) = resolve_monitor(&self.shared.config) else {
            // Between two modes there may be none: it is looked at again later.
            self.arm(TIMER_SCREENS, SCREENS_SETTLE_MS);
            return;
        };
        let layout = Layout::new(
            &self.shared.config,
            self.placement,
            monitor.screen,
            monitor.scale,
        );
        if layout.screen == self.layout.screen && layout.metrics == self.layout.metrics {
            // Repeated notice, or only the work area changed.
            self.cancel(TIMER_SCREENS);
            // First whether a game is in front: `place` must not raise over it.
            self.read_cover();
            if self.moved_away() {
                self.place();
            }
        } else {
            // A game entering full screen changes the screens several times:
            // coming to the front in the middle makes Windows throw it out.
            self.arm(TIMER_SCREENS, SCREENS_SETTLE_MS);
        }
    }

    /// The screens stopped changing: the island takes its place on the new ones.
    fn screens_settled(&mut self) {
        let Some(monitor) = resolve_monitor(&self.shared.config) else {
            // Still between two modes: look again.
            self.arm(TIMER_SCREENS, SCREENS_SETTLE_MS);
            return;
        };
        if pixel_shell::tracker::screen_is_covered_by_fullscreen(monitor.screen) {
            // Out of sight before moving, if it hides from games.
            self.covered(Some(Cover::Fullscreen));
        }
        let layout = Layout::new(
            &self.shared.config,
            self.placement,
            monitor.screen,
            monitor.scale,
        );
        if layout.metrics == self.layout.metrics && layout.size == self.layout.size {
            self.layout = layout;
            self.place();
        } else {
            let rebuilt = self.rebuild(layout);
            self.check("cambio de pantalla", rebuilt);
        }
        self.read_cover();
    }

    /// Whether Windows moved the window along with the monitors.
    fn moved_away(&self) -> bool {
        let Some(hwnd) = self.window.live() else {
            return false;
        };
        let mut rect = RECT::default();
        // SAFETY: Reads the rectangle of our own window.
        unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok()
            && (rect.left, rect.top) != self.layout.origin
    }

    fn place(&mut self) {
        let Some(hwnd) = self.window.live() else {
            return;
        };
        let Layout { origin, size, .. } = self.layout;
        // Hidden, or with a game in front, it keeps its place in the order:
        // `raise` puts it in front when it shows.
        let flags = if self.visible && self.cover != Cover::Fullscreen {
            SWP_NOACTIVATE
        } else {
            SWP_NOACTIVATE | SWP_NOZORDER
        };
        // SAFETY: Our own window, moved without taking the focus.
        let placed = unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                origin.0,
                origin.1,
                size.0,
                size.1,
                flags,
            )
        };
        self.check("posición", placed.map_err(Into::into));
    }

    /// New measures: a new scene with the same pose, tab and modules. If it
    /// cannot be built, the old one stays whole.
    fn rebuild(&mut self, layout: Layout) -> Result<()> {
        let scene = Scene::build_positioned(
            &self.shared.gfx,
            layout.metrics,
            layout.size,
            self.shared.config.surface,
            self.shared.config.glass_blur,
            self.reduced,
            layout.align,
            layout.side_edge,
        )?;
        if let Some(target) = &self.root_target {
            target.SetRoot(scene.root())?;
        }
        self.scene = scene;
        self.flow_metal();
        self.layout = layout;
        self.shared.scale = layout.metrics.scale();
        self.place();

        // The new scene starts hidden, with nothing left from the old one.
        self.cancel(TIMER_MORPH_FALLBACK);
        self.generation = self.generation.wrapping_add(1);
        self.morphing = false;
        self.target = Target::Hidden;
        if std::mem::replace(&mut self.closing, false) {
            self.arm(TIMER_TRIM, TRIM_DELAY_MS);
        }
        self.redraw();
        match self.pose {
            Pose::Card => self.fade_layer(Layer::Card, true, NO_FADE),
            Pose::Pill | Pose::Toast => self.fade_layer(Layer::Face, true, NO_FADE),
            Pose::Strip | Pose::Hidden => {}
        }
        self.morph_with(SNAP);
        Ok(())
    }

    fn apply(&mut self, config: &IslandConfig) -> Result<()> {
        let scope = scope(&self.shared.config, config);
        let idle_changed = self.shared.config.idle != config.idle;
        let weather_f_changed =
            self.shared.config.widgets.weather_fahrenheit != config.widgets.weather_fahrenheit;
        let ics_changed =
            self.shared.config.widgets.calendar_ics_url != config.widgets.calendar_ics_url;
        let affinity_changed =
            hidden_from_captures(&self.shared.config) != hidden_from_captures(config);
        if self.shared.config.clipboard.enabled && !config.clipboard.enabled {
            self.shared.clipboard = pixel_core::island::clipboard::ClipboardStore::default();
            crate::island::modules::clipboard::purge_persisted_data_async();
        }
        self.shared.config = config.clone();
        self.persisted_last_panel = tab_id_from_key(&config.last_panel);
        super::persist::sync_confirmed_last_panel(
            self.persisted_last_panel
                .map(|t| tab_id_to_key(t).to_owned()),
        );
        if !self.placement.secondary {
            pixel_shell::capture::set_export_folder(&config.streaming.export_folder);
        }
        crate::gfx::set_ui_font(config.font);
        crate::gfx::set_ui_theme(config.surface, config.accent);
        crate::gfx::set_ui_accessibility(
            pixel_core::island::theme::resolve_higher_contrast(
                config.accessibility.higher_contrast,
                false,
            ),
            pixel_core::island::theme::resolve_text_size(
                config.accessibility.text_size_auto,
                config.accessibility.text_size,
                system::text_scale_percent(),
            ),
        );
        if affinity_changed && let Some(hwnd) = self.window.live() {
            apply_capture_affinity(hwnd, hidden_from_captures(config));
        }
        self.speed = speed(config);
        self.reduced = resolve_reduced_motion(
            config.accessibility.reduce_motion,
            system::animations_enabled(),
        );
        crate::gfx::set_metal_still(self.reduced);
        let language = strings::language();
        let translated = std::mem::replace(&mut self.language, language) != language;

        let alive: Vec<_> = self.modules.iter().map(|slot| slot.id).collect();
        let enabled = registry::enabled_for(config, self.placement.secondary);
        let (dropped, mut created) = plan_modules(&alive, &enabled, &scope.modules);
        self.failed = still_failed(&self.failed, &enabled, &scope.modules);
        created.retain(|id| !self.failed.contains(id));
        let replaced = !dropped.is_empty() || !created.is_empty();
        for id in dropped {
            self.drop_module(id);
        }
        for id in created {
            self.start_module(id, registry::build(id));
        }
        let kept: Vec<_> = self.modules.iter().map(|slot| slot.id).collect();
        for id in kept {
            self.with_module(id, "ajustes", |module, cx| module.config_changed(cx));
        }

        let outcome = if scope.scene {
            let (screen, dpi) = if let Some(m) = resolve_monitor(config) {
                (m.screen, m.scale)
            } else {
                (self.layout.screen, self.layout.metrics.dpi)
            };
            self.rebuild(Layout::new(config, self.placement, screen, dpi))
        } else {
            Ok(())
        };
        if ics_changed {
            crate::island::modules::widgets::sync_calendar_url(&config.widgets.calendar_ics_url);
        }
        if config.idle == IslandIdle::NextEvent && (idle_changed || ics_changed) {
            self.request_idle_calendar();
        }
        if (replaced || translated) && (!scope.scene || outcome.is_err()) {
            self.redraw();
            self.morph(Motion::Panel);
        } else if !scope.scene && self.face == Face::Clock && (weather_f_changed || ics_changed) {
            self.refresh_face(0);
        }
        if scope.machine {
            self.input(Input::Settings(self.machine_settings_now()));
        }
        if scope.hotkeys {
            self.unregister_hotkeys();
            self.register_hotkeys();
            self.sync_delete_hotkey();
        }
        self.read_cover();
        self.settle_effects();
        outcome
    }

    /// Only for a standalone island: when hosted, the main app passes the changes on.
    fn reload_config(&mut self) {
        let loaded = pixel_config::load(&pixel_config::default_path()).map_err(Into::into);
        // An unreadable file keeps the current settings.
        let Some(loaded) = self.check("lectura de la configuración", loaded) else {
            return;
        };
        let config = loaded.unwrap_or_default();
        strings::set_language(config.language);
        let applied = self.apply(&config.island);
        self.check("ajustes", applied);
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use pixel_config::IslandProgress;
    use pixel_core::island::toast::{PRIORITY_HUD, PRIORITY_NOTICE};
    use windows::{
        System::DispatcherQueueController, UI::Composition::ContainerVisual,
        Win32::UI::WindowsAndMessaging::IsWindow,
    };

    use super::*;
    use crate::island::module::Icon;

    const SCREEN: RECT = RECT {
        left: 0,
        top: 0,
        right: 3840,
        bottom: 2160,
    };

    #[test]
    fn each_pose_has_its_target() {
        let target = |pose, toast, shape| target(pose, 128.0, toast, Some(139.0), shape);
        assert_eq!(
            target(Pose::Pill, ToastSize::Hud, Shape::Notch),
            Target::Pill { width: 128.0 }
        );
        assert_eq!(
            target(Pose::Toast, ToastSize::Hud, Shape::Island),
            Target::Toast {
                width: HUD_WIDTH,
                height: PILL_HEIGHT
            }
        );
        assert_eq!(
            target(Pose::Toast, ToastSize::Hud, Shape::Notch),
            Target::Toast {
                width: HUD_WIDTH,
                height: NOTCH_PILL_HEIGHT
            }
        );
        assert_eq!(
            target(Pose::Toast, ToastSize::Notice, Shape::Notch),
            Target::Toast {
                width: NOTICE_WIDTH,
                height: NOTICE_HEIGHT
            }
        );
        assert_eq!(
            target(Pose::Card, ToastSize::Hud, Shape::Notch),
            Target::Card { height: 167.0 }
        );
        assert_eq!(
            target(Pose::Strip, ToastSize::Hud, Shape::Notch),
            Target::Strip
        );
        assert_eq!(
            target(Pose::Hidden, ToastSize::Hud, Shape::Notch),
            Target::Hidden
        );
    }

    #[test]
    fn a_card_never_outgrows_its_window() {
        assert_eq!(TAB_BAR_HEIGHT + content_height(Some(5000.0)), TALLEST_CARD);
        assert_eq!(content_height(None), EMPTY_CONTENT);
    }

    #[test]
    fn each_transition_has_its_spring() {
        for (from, to) in [
            (Pose::Pill, Pose::Card),
            (Pose::Strip, Pose::Card),
            (Pose::Toast, Pose::Card),
            (Pose::Pill, Pose::Toast),
            (Pose::Strip, Pose::Toast),
            (Pose::Strip, Pose::Pill),
            (Pose::Hidden, Pose::Pill),
        ] {
            assert_eq!(motion_between(from, to), Motion::Open, "{from:?} {to:?}");
        }
        for (from, to) in [
            (Pose::Card, Pose::Pill),
            (Pose::Card, Pose::Toast),
            (Pose::Toast, Pose::Pill),
            (Pose::Pill, Pose::Strip),
            (Pose::Toast, Pose::Strip),
            (Pose::Card, Pose::Hidden),
            (Pose::Strip, Pose::Hidden),
            (Pose::Hidden, Pose::Strip),
        ] {
            assert_eq!(motion_between(from, to), Motion::Close, "{from:?} {to:?}");
        }
        assert_eq!(motion_between(Pose::Card, Pose::Card), Motion::Panel);
        assert_eq!(motion_between(Pose::Pill, Pose::Pill), Motion::Panel);
    }

    #[test]
    fn glass_surfaces_stay_out_of_captures_unless_the_user_allows_them() {
        let mut config = IslandConfig {
            surface: pixel_config::SurfaceTheme::Black,
            ..IslandConfig::default()
        };
        assert!(!hidden_from_captures(&config));
        config.surface = pixel_config::SurfaceTheme::Glass;
        assert!(hidden_from_captures(&config));
        config.glass_in_recordings = true;
        assert!(!hidden_from_captures(&config));
        config.hide_from_captures = true;
        assert!(hidden_from_captures(&config));
    }

    #[test]
    fn the_strip_waits_a_little_more_than_the_opening_delay() {
        let mut config = IslandConfig::default();
        assert_eq!(machine_settings(&config).strip_delay_ms, 200);
        config.hover_delay_ms = 0;
        assert_eq!(machine_settings(&config).strip_delay_ms, STRIP_EXTRA_MS);
    }

    #[test]
    fn the_opening_tab_follows_the_setting() {
        use TabId::*;
        use pixel_config::IslandOpenOn as On;
        let all = [Music, Notifications, Limits];
        assert_eq!(pick_tab(On::Last, Some(Limits), &all, None), Some(Limits));
        assert_eq!(
            pick_tab(On::Music, Some(Limits), &[Music, Limits], None),
            Some(Music)
        );
        // Music is gone.
        assert_eq!(
            pick_tab(On::Last, Some(Music), &[Notifications, Limits], None),
            Some(Notifications)
        );
        // The toast asks for it.
        assert_eq!(
            pick_tab(On::Last, Some(Music), &[Music, Limits], Some(Limits)),
            Some(Limits)
        );
        assert_eq!(pick_tab(On::Last, None, &[], None), None);
    }

    #[test]
    fn the_wheel_moves_one_tab_and_stops_at_the_ends() {
        use TabId::*;
        let tabs = [Music, Notifications, Limits];
        assert_eq!(neighbour(&tabs, Notifications, 1), Music);
        assert_eq!(neighbour(&tabs, Notifications, -1), Limits);
        assert_eq!(neighbour(&tabs, Music, 1), Music);
        assert_eq!(neighbour(&tabs, Limits, -1), Limits);
        assert_eq!(neighbour(&tabs, Limits, 5), Notifications);
        assert_eq!(neighbour(&[], Limits, 1), Limits);
    }

    #[test]
    fn wheel_deltas_add_up_to_notches() {
        let mut wheel = Wheel::default();
        assert_eq!(wheel.feed(60), 0);
        assert_eq!(wheel.feed(60), 1);
        assert_eq!(wheel.feed(-240), -2);
        // Turning back starts over instead of paying off the rest.
        assert_eq!(wheel.feed(110), 0);
        assert_eq!(wheel.feed(-120), -1);
    }

    #[test]
    fn a_config_change_touches_only_what_it_must() {
        type Edit = fn(&mut IslandConfig);
        let base = IslandConfig::default();
        let changed = |edit: Edit| {
            let mut new = base.clone();
            edit(&mut new);
            scope(&base, &new)
        };
        let modules = |id| Scope {
            modules: vec![id],
            ..Scope::default()
        };
        let untouched: [Edit; 3] = [
            |_| {},
            |c| c.open_on = IslandOpenOn::Music,
            |c| c.notifications.seconds = 9,
        ];
        for edit in untouched {
            assert_eq!(changed(edit), Scope::default());
        }
        let scene: [Edit; 5] = [
            |c| c.size_percent = 120,
            |c| c.shape = IslandShape::Island,
            |c| c.top_gap = 20,
            |c| c.speed = IslandSpeed::Fast,
            |c| c.idle = IslandIdle::Nothing,
        ];
        for edit in scene {
            let expected = Scope {
                scene: true,
                ..Scope::default()
            };
            assert_eq!(changed(edit), expected);
        }
        let machine: [Edit; 3] = [
            |c| c.hover_delay_ms = 400,
            |c| c.slim_when_covered = false,
            |c| c.hide_in_fullscreen = false,
        ];
        for edit in machine {
            let expected = Scope {
                machine: true,
                ..Scope::default()
            };
            assert_eq!(changed(edit), expected);
        }
        let hotkeys = Scope {
            hotkeys: true,
            ..Scope::default()
        };
        assert_eq!(changed(|c| c.hotkeys.toggle = "Ctrl+Alt+J".into()), hotkeys);
        assert_eq!(
            changed(|c| c.music.progress = IslandProgress::Simple),
            modules(ModuleId::Music)
        );
        assert_eq!(changed(|c| c.api.port = 47900), modules(ModuleId::Api));
    }

    #[test]
    fn kept_modules_survive_a_rebuild() {
        use ModuleId::*;
        assert_eq!(
            plan_modules(&[Music, Limits, Api], &[Music, Limits, Api], &[Music]),
            (vec![Music], vec![Music])
        );
        assert_eq!(
            plan_modules(&[Music, Limits], &[Limits], &[]),
            (vec![Music], vec![])
        );
        assert_eq!(
            plan_modules(&[Limits], &[Music, Limits], &[]),
            (vec![], vec![Music])
        );
    }

    #[test]
    fn a_failed_module_waits_for_its_own_settings() {
        use ModuleId::*;
        let failed = [Volume, Api];
        assert_eq!(still_failed(&failed, &[Music, Volume, Api], &[]), failed);
        assert_eq!(still_failed(&failed, &[Volume, Api], &[Music]), failed);
        assert_eq!(still_failed(&failed, &[Volume, Api], &[Api]), [Volume]);
        // Turned off: turning it on again is a new try.
        assert_eq!(still_failed(&failed, &[Api], &[Volume]), [Api]);
    }

    #[test]
    fn a_logged_toast_is_recorded_even_when_it_cannot_show() {
        let answer = |show, log| Route { show, log };
        assert_eq!(route(true, false, false), answer(false, true));
        assert_eq!(route(true, true, true), answer(false, true));
        assert_eq!(route(true, true, false), answer(true, true));
        assert_eq!(route(false, false, false), answer(false, false));
        assert_eq!(route(false, false, true), answer(false, false));
    }

    #[test]
    fn the_clock_timer_aims_at_the_next_minute() {
        assert_eq!(ms_to_next_minute(59, 500), 500);
        assert_eq!(ms_to_next_minute(0, 0), 60_000);
        assert_eq!(ms_to_next_minute(60, 900), 1);
    }

    #[test]
    fn the_island_is_raised_only_when_the_other_window_is_above_it() {
        assert!(is_below([11, 22, 33], 22));
        assert!(!is_below([11, 33], 22));
        assert!(!is_below([], 22));
        assert!(!is_below([11], 0));
    }

    #[test]
    fn a_long_pile_of_windows_does_not_leave_the_island_under_the_bar() {
        // Dozens of hidden windows can stand between the island and the bar.
        assert!(is_below((100..200).chain([22]), 22));
        assert!(!is_below(100..200, 22));
        // Nobody knows what is beyond the limit; the walk must end there too.
        assert!(is_below(std::iter::repeat(11), 22));
        assert!(!is_below(std::iter::repeat(11), 0));
    }

    #[test]
    fn showing_again_also_puts_it_in_front() {
        // Leaving full screen, the menu bar shows first and takes the front.
        let show = raise_flags(true);
        assert!(show.contains(SWP_SHOWWINDOW | SWP_NOACTIVATE));
        assert!(!show.contains(SWP_NOZORDER));
        let keep = raise_flags(false);
        assert!(keep.contains(SWP_NOACTIVATE));
        assert!(!keep.contains(SWP_SHOWWINDOW) && !keep.contains(SWP_NOZORDER));
    }

    #[test]
    fn only_the_trial_island_obeys_a_close_request() {
        assert!(closes_on_request(true));
        assert!(!closes_on_request(false));
    }

    #[test]
    fn metrics_and_origin_follow_the_monitor() {
        let m = metrics(&IslandConfig::default(), 1.5);
        assert_eq!((m.dpi, m.zoom), (1.5, 1.06));
        assert_eq!((m.shape, m.top_gap), (Shape::Notch, 6.0));
        assert_eq!(origin(SCREEN, 700, 0, 0), (1570, 0));
        assert_eq!(origin(SCREEN, 700, 500, 0), (2070, 0));
        let left = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(origin(left, 700, 0, 0), (-1310, 0));
        assert_eq!(origin(SCREEN, 700, 9000, 0).0, 3840 - 700);
        assert_eq!(origin(SCREEN, 700, -9000, -50), (0, 0));
        assert_eq!(origin(SCREEN, 700, i32::MAX, i32::MAX), (3140, 2159));
        // Wider than its monitor: it stays at the left edge.
        assert_eq!(origin(SCREEN, 5000, 0, 0), (0, 0));
    }

    #[test]
    fn mouse_coordinates_keep_their_sign() {
        assert_eq!(point(pack(-5, 12)), (-5, 12));
        assert_eq!(point(pack(700, -3)), (700, -3));
    }

    #[test]
    fn messages_that_find_the_island_busy_wait_their_turn() {
        use super::super::ids::MSG_LOCKS;
        let event = |msg, w| Event { msg, w, l: 0 };
        let mut pending = VecDeque::new();
        for (msg, w) in [
            (WM_MOUSEMOVE, 1),
            (WM_MOUSEMOVE, 2),
            (WM_MOUSELEAVE, 0),
            (WM_MOUSEMOVE, 3),
            (MSG_SPECTRUM, 7),
            (MSG_SPECTRUM, 0),
            // The same key twice is two presses; a timer fires again by itself.
            (MSG_LOCKS, 1),
            (MSG_LOCKS, 1),
            (WM_TIMER, TIMER_HOVER),
        ] {
            defer(&mut pending, event(msg, w));
        }
        assert_eq!(
            pending.iter().map(|e| (e.msg, e.w)).collect::<Vec<_>>(),
            [
                (WM_MOUSEMOVE, 2),
                (WM_MOUSELEAVE, 0),
                (WM_MOUSEMOVE, 3),
                (MSG_SPECTRUM, 0),
                (MSG_LOCKS, 1),
                (MSG_LOCKS, 1),
            ]
        );
        for w in 0..500 {
            defer(&mut pending, event(WM_HOTKEY, w));
        }
        assert_eq!(pending.len(), PENDING_CAPACITY);
    }

    #[test]
    fn a_late_timer_message_does_not_count() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut timers = Timers::default();
        assert_eq!(timers.fire(TIMER_HOVER, start), Fired::Stale);
        // Cancelled with its message already in the queue, and armed again.
        timers.arm(TIMER_HOVER, after(150));
        assert!(timers.cancel(TIMER_HOVER));
        assert!(!timers.cancel(TIMER_HOVER));
        timers.arm(TIMER_HOVER, after(290));
        assert_eq!(timers.fire(TIMER_HOVER, after(150)), Fired::Early(140));
        assert_eq!(timers.fire(TIMER_HOVER, after(280)), Fired::Due);
        assert_eq!(timers.fire(TIMER_HOVER, after(290)), Fired::Stale);
    }

    // ---------------------------------------- the host without its window

    type Calls = Rc<RefCell<Vec<String>>>;

    #[derive(Clone)]
    struct Fake {
        name: &'static str,
        tab: Rc<Cell<Option<TabInfo>>>,
        pill: bool,
        backdrop: bool,
        takes_pointer: bool,
        fails: bool,
        calls: Calls,
    }

    impl Fake {
        fn new(name: &'static str, id: TabId, height: f32, calls: &Calls) -> Self {
            Self {
                name,
                tab: Rc::new(Cell::new(Some(TabInfo {
                    id,
                    glyph: 'x',
                    height,
                }))),
                pill: false,
                backdrop: false,
                takes_pointer: false,
                fails: false,
                calls: calls.clone(),
            }
        }

        fn say(&self, what: &str) {
            self.calls
                .borrow_mut()
                .push(format!("{} {what}", self.name));
        }
    }

    impl Module for Fake {
        fn start(&mut self, _: &mut Cx) -> Result<()> {
            if self.fails {
                bail!("sin fuente");
            }
            Ok(())
        }
        fn message(&mut self, msg: u32, w: WPARAM, _: LPARAM, cx: &mut Cx) -> Result<()> {
            self.say(&format!("message {msg:#x} {}", w.0));
            cx.effects.push(Effect::Invalidate(Part::Pill));
            Ok(())
        }
        fn tab(&self, _: &Shared) -> Option<TabInfo> {
            self.tab.get()
        }
        fn render(&mut self, _: f32, _: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
            self.say("render");
            Ok(Some(cx.shared.gfx.compositor.CreateContainerVisual()?))
        }
        fn seen(&mut self, seen: Seen, _: &mut Cx) -> Result<()> {
            self.say(&format!("seen {} {}", seen.pill, seen.card));
            Ok(())
        }
        fn pointer(&mut self, event: Pointer, _: &mut Cx) -> Result<bool> {
            self.say(match event {
                Pointer::Down { .. } => "down",
                Pointer::Move { .. } => "move",
                Pointer::Up { .. } => "up",
                Pointer::Leave => "leave",
            });
            Ok(self.takes_pointer)
        }
        fn wheel(&mut self, notches: i32, zone: Zone, _: &mut Cx) -> Result<bool> {
            let zone = if zone == Zone::Pill { "pill" } else { "card" };
            self.say(&format!("wheel {notches} {zone}"));
            Ok(true)
        }
        fn pill(&mut self, _: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
            if !self.pill {
                return Ok(None);
            }
            // Keeps asking for itself: the host must not follow it forever.
            cx.effects.push(Effect::Invalidate(Part::Pill));
            Ok(Some(PillFace {
                visual: cx.shared.gfx.compositor.CreateContainerVisual()?,
                width: 212.0,
            }))
        }
        /// A new brush each time, like Music after letting go of its own.
        fn backdrop(&mut self, cx: &mut Cx) -> Result<Option<Tint>> {
            if !self.backdrop {
                return Ok(None);
            }
            self.say("backdrop");
            let brush = cx.shared.gfx.compositor.CreateColorBrush()?;
            Ok(Some(Tint {
                brush: brush.cast()?,
                corners: [windows::UI::Color::default(); 2],
            }))
        }
    }

    fn pack(x: i32, y: i32) -> isize {
        (((y & 0xFFFF) << 16) | (x & 0xFFFF)) as isize
    }

    fn settings() -> IslandConfig {
        let mut config = IslandConfig {
            // Whatever the desktop shows while the tests run must not matter.
            slim_when_covered: false,
            hide_in_fullscreen: false,
            ai_limits: false,
            ..IslandConfig::default()
        };
        config.hud = pixel_config::IslandHud {
            volume: false,
            replace_volume_flyout: false,
            brightness: false,
            battery: false,
            battery_estimate: false,
            lock_keys: false,
            bluetooth: false,
            microphone: false,
            copied: false,
            downloads: false,
            privacy_indicator: false,
        };
        config.shelf.enabled = false;
        config.clipboard.enabled = false;
        config.widgets.enabled = false;
        config.controls.enabled = false;
        config.launcher.enabled = false;
        config.calls.enabled = false;
        config.web.enabled = false;
        config.games.gamer_overlay = false;
        config.api.enabled = false;
        config
    }

    /// An island resting as a pill. The queue must outlive it.
    fn resting(modules: Vec<(ModuleId, Fake)>) -> Result<(Host, DispatcherQueueController)> {
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        };
        // SAFETY: A queue for this test's own thread, without any window.
        let queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let config = settings();
        let placement = Placement::default();
        let layout = Layout::new(&config, placement, SCREEN, 1.5);
        let scene = Scene::build(&gfx, layout.metrics, layout.size)?;
        let window = Window(HWND::default());
        let mut host = Host::new(&gfx, &config, placement, layout, scene, None, window);
        for (id, module) in modules {
            host.start_module(id, Box::new(module));
        }
        host.go(Pose::Pill);
        host.settle_effects();
        host.finish_morph();
        Ok((host, queue))
    }

    fn two_tabs(calls: &Calls) -> Vec<(ModuleId, Fake)> {
        let music = Fake::new("music", TabId::Music, 139.0, calls);
        let notes = Fake::new("notes", TabId::Notifications, 199.0, calls);
        vec![(ModuleId::Music, music), (ModuleId::Notifications, notes)]
    }

    fn toast(key: u32, priority: u8, log: bool) -> Effect {
        Effect::Toast(Toast {
            key,
            priority,
            duration_ms: 2000,
            size: ToastSize::Hud,
            icon: Icon::Glyph('x'),
            title: "Aviso".into(),
            body: String::new(),
            meter: None,
            indicator: None,
            open_tab: Some(TabId::Notifications),
            log,
        })
    }

    fn send(host: &mut Host, msg: u32, w: usize, l: isize) {
        host.event(Event { msg, w, l });
    }

    /// Window position of a point of the card, given in DIP from its corner.
    fn at(host: &Host, x: f32, y: f32) -> (i32, i32) {
        let scale = host.layout.metrics.scale();
        let left = (host.layout.size.0 as f32 - CARD_WIDTH * scale) * 0.5;
        ((left + x * scale) as i32, (y * scale) as i32)
    }

    fn mouse(host: &mut Host, msg: u32, (x, y): (i32, i32)) {
        send(host, msg, 0, pack(x, y));
    }

    fn turn(host: &mut Host, delta: i16, (x, y): (i32, i32)) {
        let (left, top) = host.layout.origin;
        let w = usize::from(delta as u16) << 16;
        send(host, WM_MOUSEWHEEL, w, pack(x + left, y + top));
    }

    /// Lets an armed timer expire now.
    fn elapse(host: &mut Host, id: usize) {
        assert!(
            host.timers.cancel(id),
            "el temporizador {id} no está armado"
        );
        host.timer(id);
        host.settle_effects();
    }

    fn rest_on(host: &mut Host) {
        let pill = at(host, CARD_WIDTH * 0.5, 10.0);
        mouse(host, WM_MOUSEMOVE, pill);
        elapse(host, TIMER_HOVER);
        host.settle_effects();
    }

    fn taken(calls: &Calls) -> Vec<String> {
        std::mem::take(&mut calls.borrow_mut())
    }

    fn armed(host: &Host, id: usize) -> bool {
        host.timers.0.iter().any(|&(armed, _)| armed == id)
    }

    fn shown_key(host: &Host) -> Option<u32> {
        host.queue.current().map(|(meta, _)| meta.key)
    }

    #[test]
    fn resting_opens_the_card_and_leaving_lets_everything_go() -> Result<()> {
        let calls = Calls::default();
        let (mut host, _queue) = resting(two_tabs(&calls))?;
        assert_eq!((host.pose, host.face), (Pose::Pill, Face::Clock));
        assert!(armed(&host, TIMER_CLOCK));
        assert!(taken(&calls).is_empty());

        let pill = at(&host, CARD_WIDTH * 0.5, 10.0);
        mouse(&mut host, WM_MOUSEMOVE, pill);
        assert!(armed(&host, TIMER_HOVER));
        // Too soon: the message belongs to an earlier rest.
        send(&mut host, WM_TIMER, TIMER_HOVER, 0);
        assert_eq!(host.pose, Pose::Pill);
        elapse(&mut host, TIMER_HOVER);
        assert_eq!(host.pose, Pose::Card);
        assert_eq!(host.target, Target::Card { height: 167.0 });
        assert!(!armed(&host, TIMER_CLOCK));
        assert_eq!(taken(&calls), ["music seen false true", "music render"]);

        send(&mut host, WM_MOUSELEAVE, 0, 0);
        assert!(armed(&host, TIMER_LEAVE));
        elapse(&mut host, TIMER_LEAVE);
        assert_eq!(host.pose, Pose::Pill);
        // Its content stays until the form has closed.
        let current = host.generation;
        send(&mut host, MSG_MORPH_DONE, current - 1, 0);
        assert!(host.closing && taken(&calls).is_empty());
        send(&mut host, MSG_MORPH_DONE, current, 0);
        assert!(!host.closing && armed(&host, TIMER_TRIM));
        assert_eq!(taken(&calls), ["music seen false false"]);
        assert_eq!(host.region, Some(host.resting_bounds()));
        Ok(())
    }

    #[test]
    fn the_shrinking_card_does_not_catch_the_pointer() -> Result<()> {
        let (mut host, _queue) = resting(two_tabs(&Calls::default()))?;
        rest_on(&mut host);
        send(&mut host, WM_MOUSELEAVE, 0, 0);
        elapse(&mut host, TIMER_LEAVE);
        // The window still covers the card, but the form is leaving.
        let low = at(&host, 200.0, 120.0);
        assert!(
            host.region
                .is_some_and(|region| contains(region, low.0, low.1))
        );
        mouse(&mut host, WM_MOUSEMOVE, low);
        assert!(!armed(&host, TIMER_HOVER));
        let pill = at(&host, 200.0, 10.0);
        mouse(&mut host, WM_MOUSEMOVE, pill);
        assert!(armed(&host, TIMER_HOVER));
        Ok(())
    }

    #[test]
    fn resting_on_the_strip_keeps_the_card_open() -> Result<()> {
        let (mut host, _queue) = resting(two_tabs(&Calls::default()))?;
        let mut config = settings();
        config.shape = IslandShape::Island;
        config.slim_when_covered = true;
        host.input(Input::Settings(machine_settings(&config)));
        host.input(Input::Cover(Cover::Covered));
        for dpi in [1.0, 1.5, 2.0] {
            host.rebuild(Layout::new(&config, host.placement, SCREEN, dpi))?;
            host.finish_morph();
            assert_eq!(host.pose, Pose::Strip);
            let strip = host.resting_bounds();
            let x = host.layout.size.0 / 2;
            mouse(&mut host, WM_MOUSEMOVE, (x, strip.top));
            elapse(&mut host, TIMER_HOVER);
            assert_eq!(host.pose, Pose::Card);
            // The card hangs lower than the strip that opened it, and the
            // pointer is still at the edge of the screen.
            for settled in [false, true] {
                if settled {
                    host.finish_morph();
                }
                for y in strip.top..strip.bottom {
                    mouse(&mut host, WM_MOUSEMOVE, (x, y));
                    assert!(!armed(&host, TIMER_LEAVE), "{dpi} {settled} {y}");
                    // Outside the region Windows would report a leave.
                    assert!(host.region.is_some_and(|region| contains(region, x, y)));
                }
            }
            send(&mut host, WM_MOUSELEAVE, 0, 0);
            elapse(&mut host, TIMER_LEAVE);
            host.finish_morph();
        }
        Ok(())
    }

    #[test]
    fn dragged_files_open_the_island_and_keep_it_open() -> Result<()> {
        let (mut host, _queue) = resting(two_tabs(&Calls::default()))?;
        let drag = |host: &mut Host, over| {
            host.effects.push(Effect::FileDrag(over));
            host.settle_effects();
        };
        // A quick pass does not open it.
        drag(&mut host, true);
        assert!(armed(&host, TIMER_HOVER));
        drag(&mut host, false);
        assert!(!armed(&host, TIMER_HOVER));
        assert_eq!(host.pose, Pose::Pill);
        // Resting does, and the leave Windows makes up does not close it.
        drag(&mut host, true);
        elapse(&mut host, TIMER_HOVER);
        assert_eq!(host.pose, Pose::Card);
        let inside = at(&host, 100.0, 60.0);
        mouse(&mut host, WM_MOUSEMOVE, inside);
        send(&mut host, WM_MOUSELEAVE, 0, 0);
        assert!(!armed(&host, TIMER_LEAVE));
        // Passing over is not choosing the Shelf.
        assert_eq!(host.last, None);
        // It closes once they are gone.
        host.pointer.inside = false;
        drag(&mut host, false);
        assert!(armed(&host, TIMER_LEAVE));
        assert!(!armed(&host, TIMER_FILE_DRAG));
        // Also when the leave never comes.
        drag(&mut host, true);
        elapse(&mut host, TIMER_FILE_DRAG);
        assert!(!host.pointer.dragging_files);
        assert!(armed(&host, TIMER_LEAVE));
        Ok(())
    }

    #[test]
    fn the_window_switcher_does_not_bring_the_pill_out() -> Result<()> {
        let (mut host, _queue) = resting(Vec::new())?;
        let mut config = settings();
        config.slim_when_covered = true;
        config.hide_in_fullscreen = true;
        host.input(Input::Settings(machine_settings(&config)));
        host.covered(Some(Cover::Covered));
        assert_eq!(host.pose, Pose::Strip);
        // Alt+Tab puts a window of its own in front: no reading.
        host.covered(None);
        assert_eq!(host.pose, Pose::Strip);
        host.covered(Some(Cover::Fullscreen));
        host.timers.cancel(TIMER_FULLSCREEN);
        host.covered(None);
        assert_eq!(host.pose, Pose::Hidden);
        assert!(armed(&host, TIMER_FULLSCREEN), "it has to look again");
        host.covered(Some(Cover::Clear));
        assert_eq!(host.pose, Pose::Pill);
        assert!(!armed(&host, TIMER_FULLSCREEN));
        Ok(())
    }

    #[test]
    fn a_card_opened_from_the_pill_takes_the_gap_above_it_at_once() -> Result<()> {
        let (mut host, _queue) = resting(two_tabs(&Calls::default()))?;
        let mut config = settings();
        config.shape = IslandShape::Island;
        host.rebuild(Layout::new(&config, host.placement, SCREEN, 1.5))?;
        host.finish_morph();
        let gap = (host.layout.size.0 / 2, 0);
        // Above the pill the clicks belong to the window underneath.
        assert!(!contains(host.resting_bounds(), gap.0, gap.1));
        send(&mut host, WM_HOTKEY, HOTKEY_TOGGLE as usize, 0);
        assert!(host.morphing && contains(host.resting_bounds(), gap.0, gap.1));
        assert!(
            host.region
                .is_some_and(|region| contains(region, gap.0, gap.1))
        );
        Ok(())
    }

    #[test]
    fn tabs_change_by_click_and_wheel_and_a_lost_one_gives_way() -> Result<()> {
        let calls = Calls::default();
        let modules = two_tabs(&calls);
        let music = modules.first().context("sin módulos")?.1.clone();
        let (mut host, _queue) = resting(modules)?;
        rest_on(&mut host);
        taken(&calls);

        let bar = geometry::tab_bar(2, host.layout.metrics);
        let &(x, y) = bar.tabs.get(1).context("falta la pestaña")?;
        let scale = host.layout.metrics.scale();
        let second = at(&host, x / scale, y / scale);
        mouse(&mut host, WM_LBUTTONDOWN, second);
        assert_eq!(host.open, Some(TabId::Music));
        mouse(&mut host, WM_LBUTTONUP, second);
        assert_eq!(host.open, Some(TabId::Notifications));
        assert_eq!(host.target, Target::Card { height: 227.0 });
        assert_eq!(
            taken(&calls),
            [
                "music seen false false",
                "notes seen false true",
                "notes render"
            ]
        );

        // Up over the bar, the previous tab; over the content, its module.
        turn(&mut host, 120, second);
        assert_eq!(host.open, Some(TabId::Music));
        taken(&calls);
        let content = at(&host, 200.0, 90.0);
        turn(&mut host, 120, content);
        assert_eq!(taken(&calls), ["music wheel 1 card"]);

        music.tab.set(None);
        host.effects.push(Effect::Invalidate(Part::Tabs));
        host.settle_effects();
        assert_eq!(
            (host.pose, host.open),
            (Pose::Card, Some(TabId::Notifications))
        );
        // Only a stand-in: Music opens again when it comes back.
        assert_eq!(host.last, Some(TabId::Music));
        Ok(())
    }

    #[test]
    fn a_drag_keeps_the_card_open_until_the_release() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, music)) = modules.first_mut() {
            music.takes_pointer = true;
        }
        let (mut host, _queue) = resting(modules)?;
        rest_on(&mut host);
        host.finish_morph();
        taken(&calls);

        let inside = at(&host, 100.0, 100.0);
        mouse(&mut host, WM_LBUTTONDOWN, inside);
        mouse(&mut host, WM_MOUSEMOVE, (-400, 900));
        send(&mut host, WM_MOUSELEAVE, 0, 0);
        assert!(!armed(&host, TIMER_LEAVE));
        mouse(&mut host, WM_LBUTTONUP, (-400, 900));
        assert!(armed(&host, TIMER_LEAVE));
        assert_eq!(
            taken(&calls),
            [
                "music move",
                "music down",
                "music move",
                "music up",
                "music leave"
            ]
        );
        Ok(())
    }

    #[test]
    fn toasts_show_wait_and_are_recorded() -> Result<()> {
        let calls = Calls::default();
        let (mut host, _queue) = resting(two_tabs(&calls))?;
        host.effects.push(toast(1, PRIORITY_NOTICE, true));
        host.effects.push(toast(2, PRIORITY_HUD, false));
        host.settle_effects();
        assert_eq!((host.pose, host.face), (Pose::Toast, Face::Toast));
        assert_eq!(shown_key(&host), Some(2));
        assert_eq!(host.shared.history.len(), 1);
        elapse(&mut host, TIMER_TOAST);
        assert_eq!(shown_key(&host), Some(1));

        // Resting on it opens its tab. Another one now is only recorded.
        rest_on(&mut host);
        assert_eq!(
            (host.pose, host.open),
            (Pose::Card, Some(TabId::Notifications))
        );
        taken(&calls);
        host.effects.push(toast(3, PRIORITY_HUD, true));
        host.settle_effects();
        assert_eq!((host.pose, host.queue.len()), (Pose::Card, 1));
        assert_eq!(host.shared.history.len(), 2);
        assert_eq!(taken(&calls), ["notes render"]);

        elapse(&mut host, TIMER_TOAST);
        send(&mut host, WM_MOUSELEAVE, 0, 0);
        elapse(&mut host, TIMER_LEAVE);
        assert_eq!((host.pose, host.face), (Pose::Pill, Face::Clock));
        Ok(())
    }

    #[test]
    fn hiding_drops_the_toasts_that_were_waiting() -> Result<()> {
        let (mut host, _queue) = resting(Vec::new())?;
        host.effects.push(toast(1, PRIORITY_NOTICE, false));
        host.effects.push(toast(2, PRIORITY_NOTICE, false));
        host.settle_effects();
        send(&mut host, WM_HOTKEY, HOTKEY_HIDE as usize, 0);
        assert_eq!(host.pose, Pose::Hidden);
        assert!(host.queue.is_empty() && !armed(&host, TIMER_TOAST));
        host.finish_morph();
        assert!(!host.visible);
        host.effects.push(toast(3, PRIORITY_HUD, true));
        host.settle_effects();
        assert!(host.queue.is_empty() && host.shared.history.len() == 1);
        send(&mut host, WM_HOTKEY, HOTKEY_HIDE as usize, 0);
        assert_eq!((host.pose, host.visible), (Pose::Pill, true));
        Ok(())
    }

    #[test]
    fn the_first_module_with_a_pill_owns_it() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, notes)) = modules.last_mut() {
            notes.pill = true;
        }
        let (mut host, _queue) = resting(modules)?;
        assert_eq!(host.face, Face::Module(ModuleId::Notifications));
        assert_eq!(host.target, Target::Pill { width: 212.0 });
        assert!(!armed(&host, TIMER_CLOCK));
        assert_eq!(taken(&calls), ["notes seen true false"]);

        let pill = at(&host, CARD_WIDTH * 0.5, 10.0);
        turn(&mut host, -240, pill);
        assert_eq!(taken(&calls), ["notes wheel -2 pill"]);
        send(&mut host, MSG_MEDIA, 0, 0);
        assert!(host.effects.is_empty());
        Ok(())
    }

    #[test]
    fn the_volume_toast_does_not_stop_the_wheel_of_the_pill_it_covers() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, notes)) = modules.last_mut() {
            notes.pill = true;
        }
        let (mut host, _queue) = resting(modules)?;
        host.effects.push(toast(KEY_VOLUME, PRIORITY_HUD, false));
        host.effects
            .push(toast(KEY_VOLUME + 1, PRIORITY_HUD, false));
        host.settle_effects();
        taken(&calls);

        let pill = at(&host, CARD_WIDTH * 0.5, 10.0);
        turn(&mut host, 120, pill);
        assert_eq!(
            (host.pose, shown_key(&host)),
            (Pose::Toast, Some(KEY_VOLUME))
        );
        assert_eq!(taken(&calls), ["notes wheel 1 pill"]);
        // Any other toast ignores it.
        elapse(&mut host, TIMER_TOAST);
        turn(&mut host, 120, pill);
        assert_eq!(shown_key(&host), Some(KEY_VOLUME + 1));
        assert!(taken(&calls).is_empty());
        Ok(())
    }

    /// How many times the modules were asked for a brush since the last look.
    fn brushes(calls: &Calls) -> usize {
        let asked = |call: &String| call.ends_with("backdrop");
        taken(calls).iter().filter(|call| asked(call)).count()
    }

    #[test]
    fn only_what_belongs_to_the_music_wears_its_colours() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, music)) = modules.first_mut() {
            (music.pill, music.backdrop) = (true, true);
        }
        let (mut host, _queue) = resting(modules)?;
        let music = Some(ModuleId::Music);
        assert_eq!((host.tint_owner, brushes(&calls)), (music, 1));

        // The volume toast keeps the brush of the pill: a new one would blink.
        host.effects.push(toast(KEY_VOLUME, PRIORITY_HUD, false));
        host.effects
            .push(toast(KEY_VOLUME + 1, PRIORITY_HUD, false));
        host.settle_effects();
        assert_eq!(shown_key(&host), Some(KEY_VOLUME));
        assert_eq!((host.tint_owner, brushes(&calls)), (music, 0));
        // The lock keys have nothing to do with the music.
        elapse(&mut host, TIMER_TOAST);
        assert_eq!(shown_key(&host), Some(KEY_VOLUME + 1));
        assert_eq!((host.tint_owner, brushes(&calls)), (None, 0));
        elapse(&mut host, TIMER_TOAST);
        assert_eq!((host.pose, host.tint_owner), (Pose::Pill, music));

        rest_on(&mut host);
        assert_eq!((host.open, host.tint_owner), (Some(TabId::Music), music));
        host.switch_tab(TabId::Notifications);
        host.settle_effects();
        assert_eq!(host.tint_owner, None);
        host.switch_tab(TabId::Music);
        host.settle_effects();
        assert_eq!(host.tint_owner, music);

        // A new scene is dressed at once, and only where it belongs.
        let config = host.shared.config.clone();
        host.rebuild(Layout::new(&config, host.placement, SCREEN, 2.0))?;
        assert_eq!(host.tint_owner, music);
        host.switch_tab(TabId::Notifications);
        host.settle_effects();
        host.rebuild(Layout::new(&config, host.placement, SCREEN, 1.5))?;
        assert_eq!(host.tint_owner, None);
        Ok(())
    }

    #[test]
    fn over_a_maximized_window_only_the_volume_toast_wears_the_music() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, music)) = modules.first_mut() {
            (music.pill, music.backdrop) = (true, true);
        }
        let (mut host, _queue) = resting(modules)?;
        let mut config = settings();
        config.slim_when_covered = true;
        host.input(Input::Settings(machine_settings(&config)));
        host.covered(Some(Cover::Covered));
        host.settle_effects();
        assert_eq!((host.pose, host.tint_owner), (Pose::Strip, None));
        host.effects.push(toast(KEY_VOLUME, PRIORITY_HUD, false));
        host.settle_effects();
        assert_eq!(
            (host.pose, host.tint_owner),
            (Pose::Toast, Some(ModuleId::Music))
        );
        elapse(&mut host, TIMER_TOAST);
        assert_eq!((host.pose, host.tint_owner), (Pose::Strip, None));
        Ok(())
    }

    #[test]
    fn every_module_hears_that_the_pc_woke_up() -> Result<()> {
        let calls = Calls::default();
        let (mut host, _queue) = resting(two_tabs(&calls))?;
        let resumed = PBT_APMRESUMEAUTOMATIC as usize;
        send(&mut host, WM_POWERBROADCAST, resumed, 0);
        assert_eq!(
            taken(&calls),
            ["music message 0x218 18", "notes message 0x218 18"]
        );
        Ok(())
    }

    #[test]
    fn a_failed_module_is_not_tried_again_until_its_settings_change() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, notes)) = modules.last_mut() {
            notes.fails = true;
        }
        let (mut host, _queue) = resting(modules)?;
        rest_on(&mut host);
        taken(&calls);

        // With Notifications on in the settings, but not running.
        let mut config = host.shared.config.clone();
        config.hover_delay_ms = 400;
        config.tools.night_light_warning = false;
        host.apply(&config)?;
        let ids: Vec<_> = host.modules.iter().map(|slot| slot.id).collect();
        assert_eq!(ids, [ModuleId::Music]);
        assert!(taken(&calls).is_empty());
        assert_eq!(host.failed, [ModuleId::Notifications]);
        // Turned off, it is forgotten: turning it on is a new try.
        config.notifications.enabled = false;
        host.apply(&config)?;
        assert!(host.failed.is_empty());
        Ok(())
    }

    #[test]
    fn modules_keep_their_order_and_a_failed_one_is_let_go() -> Result<()> {
        let calls = Calls::default();
        let mut broken = Fake::new("broken", TabId::Limits, 172.0, &calls);
        broken.fails = true;
        let mut modules = two_tabs(&calls);
        modules.reverse();
        modules.insert(1, (ModuleId::Limits, broken));
        let (host, _queue) = resting(modules)?;
        let ids: Vec<_> = host.modules.iter().map(|slot| slot.id).collect();
        assert_eq!(ids, [ModuleId::Music, ModuleId::Notifications]);
        Ok(())
    }

    #[test]
    fn a_new_size_redraws_the_open_card_with_the_same_modules() -> Result<()> {
        let calls = Calls::default();
        let (mut host, _queue) = resting(two_tabs(&calls))?;
        rest_on(&mut host);
        taken(&calls);
        let before = host.generation;

        let mut config = host.shared.config.clone();
        config.size_percent = 130;
        host.apply(&config)?;
        assert_eq!((host.pose, host.open), (Pose::Card, Some(TabId::Music)));
        assert_eq!(host.shared.scale, host.layout.metrics.scale());
        assert_eq!(host.layout.metrics.zoom, 1.3);
        assert_eq!(host.target, Target::Card { height: 167.0 });
        assert!(host.generation > before);
        // Drawn again, without being told it had gone away.
        assert_eq!(taken(&calls), ["music render"]);

        config.hover_delay_ms = 400;
        config.open_on = IslandOpenOn::Music;
        host.apply(&config)?;
        assert!(taken(&calls).is_empty());
        Ok(())
    }

    #[test]
    fn what_arrives_during_a_call_runs_after_it() -> Result<()> {
        let (host, _queue) = resting(Vec::new())?;
        let mut config = host.shared.config.clone();
        config.size_percent = 80;
        STATE.with(|state| *state.borrow_mut() = Some(host));
        let handle = Handle {
            _ui_thread: PhantomData,
        };
        enter(|host| {
            // As a Win32 or COM call that pumps messages would do.
            assert!(!dispatch(Event {
                msg: WM_HOTKEY,
                w: HOTKEY_HIDE as usize,
                l: 0,
            }));
            assert!(apply(&config).is_ok());
            keep_above(1);
            assert_eq!((host.pose, host.layout.metrics.zoom), (Pose::Pill, 1.06));
        });
        let state = || with_host(|host| (host.pose, host.layout.metrics.zoom));
        assert_eq!(state(), Some((Pose::Hidden, 0.8)));

        // Closing has to wait as well.
        enter(|host| {
            drop(handle);
            assert_eq!(host.pose, Pose::Hidden);
        });
        assert_eq!(state(), None);
        assert!(!CLOSING.get());
        Ok(())
    }

    #[test]
    fn idle_weather_temp_uses_cached_forecast_or_placeholder() {
        assert_eq!(idle_weather_temp(None, false), "--°");
        let forecast = crate::bar::weather::Forecast {
            city: "Sevilla".into(),
            temperature: 17,
            condition: Some(crate::bar::weather::Condition::Clear),
            is_day: true,
            days: Vec::new(),
        };
        assert_eq!(idle_weather_temp(Some(&forecast), false), "17°");
        assert_eq!(idle_weather_temp(Some(&forecast), true), "63°F");
    }

    #[test]
    fn scope_marks_hotkeys_dirty_for_screenshot_and_mic_mute() {
        let base = IslandConfig::default();
        let mut shot = base.clone();
        shot.hotkeys.screenshot = "Ctrl+Alt+P".into();
        let s = scope(&base, &shot);
        assert!(s.hotkeys && !s.scene && s.modules.is_empty());

        let mut mic = base.clone();
        mic.hotkeys.mic_mute = "Ctrl+Alt+N".into();
        let m = scope(&base, &mic);
        assert!(m.hotkeys && !m.scene && m.modules.is_empty());
    }

    #[test]
    fn idle_modes_arm_and_cancel_clock_timer_as_expected() -> Result<()> {
        let (mut host, _queue) = resting(Vec::new())?;

        host.shared.config.idle = IslandIdle::System;
        host.refresh_face(0);
        assert!(armed(&host, TIMER_CLOCK));

        host.shared.config.idle = IslandIdle::NextEvent;
        host.refresh_face(0);
        assert!(armed(&host, TIMER_CLOCK));

        host.shared.config.idle = IslandIdle::Clock;
        host.refresh_face(0);
        assert!(armed(&host, TIMER_CLOCK));

        host.shared.config.idle = IslandIdle::Nothing;
        host.refresh_face(0);
        assert!(!armed(&host, TIMER_CLOCK));
        Ok(())
    }

    #[test]
    fn pill_screen_rect_follows_alignment_side_edges_and_notch_ears() {
        let base = IslandConfig {
            size_percent: 100,
            edge_margin: 24,
            top_gap: 6,
            ..IslandConfig::default()
        };
        let dpi = 1.5;
        let placement = Placement::default();
        let pill_w = CLOCK_PILL_WIDTH;

        for shape in [IslandShape::Island, IslandShape::Notch] {
            let mut config = base.clone();
            config.shape = shape;
            let ear_px = if shape == IslandShape::Notch {
                (geometry::EAR * dpi).round() as i32
            } else {
                0
            };
            let expected_w_top = ((pill_w * dpi) + 2.0 * ear_px as f32).round() as i32;
            let expected_w_side = (pill_w * dpi).round() as i32;

            // Center
            config.position = IslandPosition::Center;
            let center_layout = Layout::new(&config, placement, SCREEN, dpi);
            let center_rect = pill_screen_rect(center_layout, pill_w);
            let center_mid = (center_rect.left + center_rect.right) / 2;
            assert!((center_mid - 1920).abs() <= 1, "{shape:?} center");
            assert!(
                ((center_rect.right - center_rect.left) - expected_w_top).abs() <= 2,
                "{shape:?} center width"
            );

            // Left (anchored at left margin, including notch ear on the left)
            config.position = IslandPosition::Left;
            let left_layout = Layout::new(&config, placement, SCREEN, dpi);
            let left_rect = pill_screen_rect(left_layout, pill_w);
            assert_eq!(cover_edge(left_layout), cover::Edge::Top);
            let margin_px = (24.0 * dpi).round() as i32;
            assert_eq!(left_rect.left, margin_px - ear_px, "{shape:?} left");
            assert!(
                ((left_rect.right - left_rect.left) - expected_w_top).abs() <= 2,
                "{shape:?} left width"
            );
            assert!(left_rect.right < 500, "{shape:?} left must not be centered");

            // Right (anchored at right margin, including notch ear on the right)
            config.position = IslandPosition::Right;
            let right_layout = Layout::new(&config, placement, SCREEN, dpi);
            let right_rect = pill_screen_rect(right_layout, pill_w);
            assert_eq!(
                right_rect.right,
                SCREEN.right - margin_px + ear_px,
                "{shape:?} right"
            );
            assert!(
                ((right_rect.right - right_rect.left) - expected_w_top).abs() <= 2,
                "{shape:?} right width"
            );
            assert!(
                right_rect.left > SCREEN.right - 500,
                "{shape:?} right must not be centered"
            );

            // LeftEdge (side edge never draws notch ears)
            config.position = IslandPosition::LeftEdge;
            let le_layout = Layout::new(&config, placement, SCREEN, dpi);
            let le_rect = pill_screen_rect(le_layout, pill_w);
            assert_eq!(cover_edge(le_layout), cover::Edge::Left);
            assert_eq!(le_rect.left, SCREEN.left, "{shape:?} LeftEdge");
            assert!(
                ((le_rect.right - le_rect.left) - expected_w_side).abs() <= 2,
                "{shape:?} LeftEdge width (no ears)"
            );
            assert!(le_rect.top > 0, "{shape:?} LeftEdge vertical placement");

            // RightEdge (side edge never draws notch ears)
            config.position = IslandPosition::RightEdge;
            let re_layout = Layout::new(&config, placement, SCREEN, dpi);
            let re_rect = pill_screen_rect(re_layout, pill_w);
            assert_eq!(cover_edge(re_layout), cover::Edge::Right);
            assert_eq!(re_rect.right, SCREEN.right, "{shape:?} RightEdge");
            assert!(
                ((re_rect.right - re_rect.left) - expected_w_side).abs() <= 2,
                "{shape:?} RightEdge width (no ears)"
            );
            assert!(re_rect.top > 0, "{shape:?} RightEdge vertical placement");
        }
    }

    #[test]
    fn unready_foreground_arms_a_single_cover_retry_timer() -> Result<()> {
        let (mut host, _queue) = resting(Vec::new())?;
        assert!(!armed(&host, TIMER_COVER_RETRY));

        // First sighting of an unready foreground window arms one retry.
        host.handle_cover_retry(42, true);
        assert!(armed(&host, TIMER_COVER_RETRY));

        // Timer fires; if the same window is still unready, do NOT re-arm (0 idle CPU).
        host.timers.cancel(TIMER_COVER_RETRY);
        host.handle_cover_retry(42, true);
        assert!(!armed(&host, TIMER_COVER_RETRY));

        // A different unready foreground window gets its own single retry.
        host.handle_cover_retry(99, true);
        assert!(armed(&host, TIMER_COVER_RETRY));

        // Once ready (or non-retry), cancel the timer and reset state.
        host.handle_cover_retry(99, false);
        assert!(!armed(&host, TIMER_COVER_RETRY));
        assert_eq!(host.retried_fg_hwnd, 0);
        Ok(())
    }

    #[test]
    fn refresh_face_reports_when_pill_width_changes_and_stays_loop_free() -> Result<()> {
        let calls = Calls::default();
        let mut modules = two_tabs(&calls);
        if let Some((_, notes)) = modules.last_mut() {
            notes.pill = true;
        }
        let (mut host, _queue) = resting(modules)?;
        assert_eq!(host.pill_width, 212.0);
        // Same width -> false (no redundant cover re-read).
        assert!(!host.refresh_face(0));

        // Drop the module pill so it falls back to the 128 DIP clock pill -> true.
        host.drop_module(ModuleId::Notifications);
        assert!(host.refresh_face(0));
        assert_eq!(host.pill_width, CLOCK_PILL_WIDTH);
        assert!(!host.refresh_face(0));
        Ok(())
    }

    #[test]
    fn delete_hotkey_requires_open_notifications_tab_and_pointer_inside() {
        assert!(wants_delete_hotkey(
            false,
            Pose::Card,
            Some(TabId::Notifications),
            true
        ));
        assert!(!wants_delete_hotkey(
            false,
            Pose::Card,
            Some(TabId::Notifications),
            false
        ));
        assert!(!wants_delete_hotkey(
            false,
            Pose::Card,
            Some(TabId::Music),
            true
        ));
        assert!(!wants_delete_hotkey(
            false,
            Pose::Pill,
            Some(TabId::Notifications),
            true
        ));
        assert!(!wants_delete_hotkey(
            true,
            Pose::Card,
            Some(TabId::Notifications),
            true
        ));
    }

    #[test]
    fn idle_next_event_formats_upcoming_event_and_falls_back_to_dash() {
        use pixel_config::Language;
        use pixel_core::island::widgets::IcsEvent;
        let es = crate::strings::text_in(Language::Es);
        let mon_may_15 = |_: u64| Some((0usize, 5u32, 15u32));

        assert_eq!(idle_next_event_text(None, 1_000, es, mon_may_15), "—");
        let soon = IcsEvent {
            summary: "Daily".into(),
            start_unix: 1_000 + 15 * 60,
            end_unix: 1_000 + 45 * 60,
            all_day: false,
        };
        assert_eq!(
            idle_next_event_text(Some(&soon), 1_000, es, mon_may_15),
            "15m · Daily"
        );
        let later = IcsEvent {
            summary: "Demo".into(),
            start_unix: 1_000 + 2 * 3600,
            end_unix: 1_000 + 3 * 3600,
            all_day: false,
        };
        assert_eq!(
            idle_next_event_text(Some(&later), 1_000, es, mon_may_15),
            "2h · Demo"
        );
        let live = IcsEvent {
            summary: "En curso".into(),
            start_unix: 900,
            end_unix: 1_200,
            all_day: false,
        };
        assert_eq!(
            idle_next_event_text(Some(&live), 1_000, es, mon_may_15),
            "Ahora · En curso"
        );
        let within_week = IcsEvent {
            summary: "Demo".into(),
            start_unix: 1_000 + 5 * 86_400,
            end_unix: 1_000 + 5 * 86_400 + 3600,
            all_day: false,
        };
        assert_eq!(
            idle_next_event_text(Some(&within_week), 1_000, es, mon_may_15),
            "lun · Demo"
        );
        let three_weeks = IcsEvent {
            summary: "Demo".into(),
            start_unix: 1_000 + 21 * 86_400,
            end_unix: 1_000 + 21 * 86_400 + 3600,
            all_day: false,
        };
        assert_eq!(
            idle_next_event_text(Some(&three_weeks), 1_000, es, mon_may_15),
            "15 MAY · Demo"
        );
        assert_eq!(
            idle_next_event_text(
                Some(&three_weeks),
                1_000,
                crate::strings::text_in(Language::En),
                mon_may_15,
            ),
            "MAY 15 · Demo"
        );
        assert_eq!(
            idle_next_event_text(
                Some(&three_weeks),
                1_000,
                crate::strings::text_in(Language::Zh),
                mon_may_15,
            ),
            "5月15日 · Demo"
        );

        // Ongoing, within-week and >=7d labels are distinct and localized in all 8 languages.
        for lang in [
            Language::Es,
            Language::En,
            Language::Fr,
            Language::Pt,
            Language::Zh,
            Language::Hi,
            Language::Ar,
            Language::Bn,
        ] {
            let t = crate::strings::text_in(lang);
            let now_label = idle_next_event_text(Some(&live), 1_000, t, mon_may_15);
            let day_label = idle_next_event_text(Some(&within_week), 1_000, t, mon_may_15);
            let far_label = idle_next_event_text(Some(&three_weeks), 1_000, t, mon_may_15);
            assert!(now_label.starts_with(t.widgets.event_now));
            assert!(day_label.starts_with(t.weekdays_short[0].trim_end_matches('.')));
            assert!(far_label.contains("15"));
            assert!(far_label.contains(t.months_short[4].trim_end_matches('.')));
            assert_ne!(now_label, day_label);
            assert_ne!(day_label, far_label);
        }
    }

    #[test]
    fn wm_endsession_with_nonzero_wparam_flushes_pending_last_panel() -> Result<()> {
        let (mut host, _queue) = resting(vec![])?;
        host.dirty_last_panel = Some(TabId::Widgets);
        // wParam == 0 means session shutdown was cancelled: do not flush yet.
        send(&mut host, WM_ENDSESSION, 0, 0);
        assert_eq!(host.persisted_last_panel, None);
        assert_eq!(host.dirty_last_panel, Some(TabId::Widgets));
        // wParam != 0 means Windows is ending the session: flush immediately.
        send(&mut host, WM_ENDSESSION, 1, 0);
        assert_eq!(host.persisted_last_panel, Some(TabId::Widgets));
        assert_eq!(host.dirty_last_panel, None);
        Ok(())
    }

    #[test]
    fn idle_weather_temp_respects_fahrenheit_setting() {
        use crate::bar::weather::{Condition, Forecast};
        assert_eq!(idle_weather_temp(None, false), "--°");
        assert_eq!(idle_weather_temp(None, true), "--°");
        let f = Forecast {
            city: "Sevilla".into(),
            temperature: 20,
            condition: Some(Condition::Clear),
            is_day: true,
            days: Vec::new(),
        };
        assert_eq!(idle_weather_temp(Some(&f), false), "20°");
        assert_eq!(idle_weather_temp(Some(&f), true), "68°F");
    }

    #[test]
    fn last_panel_round_trips_and_persists_without_overwriting_concurrent_settings() -> Result<()> {
        for tab in [
            TabId::Music,
            TabId::Web,
            TabId::Notifications,
            TabId::Shelf,
            TabId::Clipboard,
            TabId::Widgets,
            TabId::Controls,
            TabId::Launcher,
            TabId::Call,
            TabId::Agents,
            TabId::Limits,
            TabId::Tiles,
            TabId::Chat,
        ] {
            assert_eq!(tab_id_from_key(tab_id_to_key(tab)), Some(tab));
        }
        assert_eq!(tab_id_from_key(""), None);
        assert_eq!(tab_id_from_key("unknown"), None);

        let dir = std::env::temp_dir().join(format!("pixel-isla-panel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let mut initial = pixel_config::Config {
            language: Language::En,
            ..Default::default()
        };
        initial.island.size_percent = 132;
        pixel_config::save(&path, &initial)?;

        persist_last_panel(&path, TabId::Shelf)?;
        let loaded = pixel_config::load(&path)?.context("config missing")?;
        assert_eq!(loaded.island.last_panel, "shelf");
        assert_eq!(loaded.language, Language::En);
        assert_eq!(loaded.island.size_percent, 132);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    #[ignore = "Abre la ventana de la isla"]
    fn the_island_opens_and_closes() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        fn pump(ms: u64) {
            let end = Instant::now() + Duration::from_millis(ms);
            let mut msg = MSG::default();
            while Instant::now() < end {
                // SAFETY: The message loop of the test's own thread.
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&msg) };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        let _queue = crate::ui_thread()?;
        let gfx = Gfx::new()?;
        let mut config = settings();
        config.music.enabled = false;
        config.notifications.enabled = false;
        config.hotkeys.toggle.clear();
        config.hotkeys.play_pause.clear();
        config.hotkeys.hide.clear();

        let handle = create(&gfx, &config, Placement::default())?;
        assert!(create(&gfx, &config, Placement::default()).is_err());
        pump(1200);
        let state = || with_host(|host| (host.pose, host.morphing, host.closing));
        assert_eq!(state(), Some((Pose::Pill, false, false)));
        let hwnd = with_host(|host| host.window.0).context("no hay isla")?;
        enter(|host| host.input(Input::ToggleCard));
        pump(1200);
        assert_eq!(state(), Some((Pose::Card, false, false)));
        enter(|host| host.input(Input::ToggleCard));
        pump(1200);
        assert_eq!(state(), Some((Pose::Pill, false, false)));
        drop(handle);
        assert!(state().is_none());
        // SAFETY: Read-only query.
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
        Ok(())
    }

    #[test]
    fn delete_hotkey_tracks_real_registration_and_uses_norepeat() {
        use windows::Win32::UI::Input::KeyboardAndMouse::MOD_NOREPEAT;
        assert_eq!(DELETE_HOTKEY_MODIFIERS, MOD_NOREPEAT);

        let mut active = false;
        active = next_delete_hotkey_state(active, true, || false, || {});
        assert!(!active);

        active = next_delete_hotkey_state(active, true, || true, || {});
        assert!(active);

        active = false;
        let mut called = false;
        active = next_delete_hotkey_state(
            active,
            true,
            || {
                called = true;
                true
            },
            || {},
        );
        assert!(called);
        assert!(active);

        let mut released = false;
        active = next_delete_hotkey_state(active, false, || true, || released = true);
        assert!(released);
        assert!(!active);
    }
}
