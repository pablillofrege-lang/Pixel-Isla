//! Keeps the native Win+X menu where Pixel Isla puts it.
//!
//! The Windows 11 Win+X menu is a XAML `MenuFlyout` of the taskbar, shown in a
//! windowed popup (`Xaml_WindowedPopupClass`, title `PopupHost`) of
//! `explorer.exe`. XAML owns that window's position: it computes it from the
//! menu's anchor in the taskbar and applies it again on its own layout passes,
//! so a move from outside lasts only until the next one. Polling every few
//! milliseconds loses that race (measured: 43 successful moves in 1.6 s and the
//! menu still ended at Windows' spot).
//!
//! Instead, an out-of-context WinEvent hook on Explorer's process reports every
//! show and every location change of the popup the moment it happens, and the
//! popup is moved back at once, usually before the next frame is composed. The
//! hook stays until the menu closes. Taskbar moves are logged too, to tell
//! whether XAML re-places the popup when the auto-hidden taskbar slides.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST},
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            WindowsAndMessaging::{
                DispatchMessageW, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
                EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED,
                FindWindowW, GetClassNameW, GetMessageW, GetWindowRect, GetWindowThreadProcessId,
                IsWindow, IsWindowVisible, KillTimer, MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW,
                SetTimer, TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
                WM_TIMER,
            },
        },
    },
    core::w,
};

use crate::launcher::{FlyoutAlign, Placement, QuickSettingsEdge};

/// How long to wait for the menu to appear before giving up.
pub const FIND_TIMEOUT: Duration = Duration::from_millis(1600);
/// The longest a single menu is kept in place (it normally closes far sooner).
pub const PIN_LIMIT: Duration = Duration::from_secs(60);
/// Fallback check rate while the menu is opening (and the hook may be late).
const TICK_FAST_MS: u32 = 10;
/// Fallback check rate once the menu has been open a while.
const TICK_SLOW_MS: u32 = 100;
const TICK_FAST_FOR: Duration = Duration::from_secs(2);
/// Diagnostic timeline entries kept per opening.
const TIMELINE_LIMIT: usize = 160;

/// Identifies the newest opening; an older pin session stops when it changes.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Starts a new pin session and returns its generation.
pub fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::AcqRel) + 1
}

/// Whether `generation` is still the newest opening.
#[must_use]
pub fn is_current(generation: u64) -> bool {
    GENERATION.load(Ordering::Acquire) == generation
}

/// What Windows reported about a window, or a fallback check of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinEvent {
    Show,
    Hide,
    Destroy,
    Location,
    Poll,
}

/// What to do with the window an event was about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinAction {
    Ignore,
    /// Put the window at the target (a no-op if it is already there).
    Place,
    /// The menu that was shown has closed: the session is over.
    Finish,
}

/// Decides which window is the menu being opened and when it closes.
///
/// Explorer keeps a pool of hidden `PopupHost` windows and may size and place
/// one while it is still hidden, so a hidden window of the right shape is
/// placed too (moving it early means it appears in the right spot). Once a
/// window has been seen visible, the tracker sticks to it.
#[derive(Debug, Default)]
pub struct PinTracker {
    existing: Vec<isize>,
    tracked: Option<isize>,
    shown: bool,
}

impl PinTracker {
    /// `existing` are Win+X windows already visible before the keys were sent;
    /// they are never moved (the keys close an open menu).
    #[must_use]
    pub fn new(existing: Vec<isize>) -> Self {
        Self {
            existing,
            tracked: None,
            shown: false,
        }
    }

    #[must_use]
    pub fn tracked(&self) -> Option<isize> {
        self.tracked
    }

    /// Whether the tracked window has been seen visible.
    #[must_use]
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// `shape_ok`: class, process and size match a Win+X popup (visibility
    /// aside). Ignored for `Hide` and `Destroy`.
    pub fn on_event(
        &mut self,
        hwnd: isize,
        event: PinEvent,
        shape_ok: bool,
        visible: bool,
    ) -> PinAction {
        if hwnd == 0 || self.existing.contains(&hwnd) {
            return PinAction::Ignore;
        }
        match event {
            PinEvent::Hide | PinEvent::Destroy => {
                if self.tracked == Some(hwnd) {
                    if self.shown {
                        return PinAction::Finish;
                    }
                    if event == PinEvent::Destroy {
                        self.tracked = None;
                    }
                }
                PinAction::Ignore
            }
            PinEvent::Show | PinEvent::Location | PinEvent::Poll => {
                let is_tracked = self.tracked == Some(hwnd);
                // The open menu turned into something else (hidden, cloaked
                // or shrunk back to a pooled 0x0 window): it has closed.
                if is_tracked && self.shown && !(shape_ok && visible) {
                    return PinAction::Finish;
                }
                if !shape_ok {
                    return PinAction::Ignore;
                }
                if !is_tracked {
                    if self.shown {
                        return PinAction::Ignore;
                    }
                    self.tracked = Some(hwnd);
                }
                if visible {
                    self.shown = true;
                }
                PinAction::Place
            }
        }
    }
}

/// Timings of one opening, for the diagnostic log.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PinStats {
    pub first_seen_ms: Option<u128>,
    pub first_visible_ms: Option<u128>,
    pub first_move_ms: Option<u128>,
    pub moves: u32,
    /// Moves needed after the window had already been at the target: each is
    /// Explorer putting it back.
    pub reverts: u32,
    pub last_revert_ms: Option<u128>,
    pub tray_moves: u32,
    placed: bool,
}

impl PinStats {
    /// Records one placement; `moved` is false when the window was already at
    /// the target.
    pub fn record(&mut self, elapsed_ms: u128, visible: bool, moved: bool) {
        self.first_seen_ms.get_or_insert(elapsed_ms);
        if visible {
            self.first_visible_ms.get_or_insert(elapsed_ms);
        }
        if moved {
            self.moves += 1;
            self.first_move_ms.get_or_insert(elapsed_ms);
            if self.placed {
                self.reverts += 1;
                self.last_revert_ms = Some(elapsed_ms);
            }
        }
        // Moved or already there: from now on it is at the target.
        self.placed = true;
    }
}

/// Why a pin session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Closed,
    NotFound,
    Limit,
    Superseded,
}

impl StopReason {
    fn label(self) -> &'static str {
        match self {
            Self::Closed => "cerrado",
            Self::NotFound => "no_encontrado",
            Self::Limit => "limite",
            Self::Superseded => "otra_apertura",
        }
    }
}

/// Whether the session should end now.
#[must_use]
pub fn should_stop(
    elapsed: Duration,
    shown: bool,
    finished: bool,
    current: bool,
) -> Option<StopReason> {
    if !current {
        Some(StopReason::Superseded)
    } else if finished {
        Some(StopReason::Closed)
    } else if !shown && elapsed >= FIND_TIMEOUT {
        Some(StopReason::NotFound)
    } else if elapsed >= PIN_LIMIT {
        Some(StopReason::Limit)
    } else {
        None
    }
}

/// Splits diagnostic entries into log lines below the logger's line limit.
#[must_use]
pub fn chunk_entries(entries: &[String], max_len: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for entry in entries {
        if !current.is_empty() && current.len() + 1 + entry.len() > max_len {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(entry);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

struct Session {
    started: Instant,
    generation: u64,
    tracker: PinTracker,
    stats: PinStats,
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
    explorer_pid: u32,
    finished: bool,
    last_target: Option<(i32, i32)>,
    last_swp_err: Option<i32>,
    diag: bool,
    timeline: Vec<String>,
    dropped: u32,
}

impl Session {
    fn ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }

    fn note(&mut self, entry: String) {
        if !self.diag {
            return;
        }
        if self.timeline.len() < TIMELINE_LIMIT {
            self.timeline.push(entry);
        } else {
            self.dropped += 1;
        }
    }
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static QUEUE: RefCell<VecDeque<(isize, PinEvent)>> = const { RefCell::new(VecDeque::new()) };
    static DRAINING: Cell<bool> = const { Cell::new(false) };
    static TRAY: Cell<isize> = const { Cell::new(0) };
}

fn rect_text(r: RECT) -> String {
    format!("({},{},{},{})", r.left, r.top, r.right, r.bottom)
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 96];
    // SAFETY: Read-only query into a local buffer.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

fn is_popup_class(class: &str) -> bool {
    crate::launcher::is_win_x_class(class)
}

/// `(shape_ok, visible, rect)` for a window that may be the menu.
fn facts(hwnd: HWND, explorer_pid: u32) -> Option<(bool, bool, RECT)> {
    let mut rect = RECT::default();
    // SAFETY: Read-only queries on `hwnd`; a stale handle just fails.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
    }
    let class = class_of(hwnd);
    if !is_popup_class(&class) {
        return Some((false, false, rect));
    }
    let mut pid = 0u32;
    // SAFETY: Read-only query.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let process = if explorer_pid != 0 && pid == explorer_pid {
        "explorer.exe".to_owned()
    } else {
        crate::launcher::process_basename(pid)
    };
    // SAFETY: Read-only query.
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() } && !crate::tracker::is_cloaked(hwnd);
    let shape_ok = crate::launcher::is_win_x_candidate(
        &class,
        &process,
        true,
        false,
        rect.right - rect.left,
        rect.bottom - rect.top,
    );
    Some((shape_ok, visible, rect))
}

fn handle(session: &mut Session, raw: isize, event: PinEvent) {
    let hwnd = HWND(raw as *mut _);
    let ms = session.ms();
    if raw == TRAY.get() {
        if event == PinEvent::Location {
            session.stats.tray_moves += 1;
            let mut rect = RECT::default();
            // SAFETY: Read-only query.
            let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
            session.note(format!("+{ms} barra{}", rect_text(rect)));
        }
        return;
    }
    let (shape_ok, visible, rect) = match event {
        PinEvent::Hide | PinEvent::Destroy => (false, false, RECT::default()),
        _ => match facts(hwnd, session.explorer_pid) {
            Some(found) => found,
            None => return,
        },
    };
    match session.tracker.on_event(raw, event, shape_ok, visible) {
        PinAction::Ignore => {}
        PinAction::Finish => {
            session.finished = true;
            session.note(format!("+{ms} {event:?} 0x{raw:X} cerrado"));
        }
        PinAction::Place => {
            let placement = crate::launcher::position_flyout(
                hwnd,
                session.anchor,
                session.screen,
                session.edge,
                FlyoutAlign::Start,
            );
            let moved = matches!(placement, Placement::Moved { .. });
            let was_placed = session.stats.placed;
            session.stats.record(ms, visible, moved);
            if let Placement::Moved { target, swp_err } = placement {
                session.last_target = Some(target);
                session.last_swp_err = swp_err;
                let kind = if was_placed { "revertido" } else { "movido" };
                session.note(format!(
                    "+{ms} {event:?} 0x{raw:X}{} vis={} {kind}->({},{}) swp={swp_err:?}",
                    rect_text(rect),
                    u8::from(visible),
                    target.0,
                    target.1
                ));
            } else if event == PinEvent::Show || !was_placed {
                session.note(format!(
                    "+{ms} {event:?} 0x{raw:X}{} vis={} en_destino",
                    rect_text(rect),
                    u8::from(visible)
                ));
            }
        }
    }
}

/// Runs queued events. Re-entrant calls (a WinEvent delivered while
/// `SetWindowPos` waits on Explorer) only queue; the outer call runs them.
fn drain() {
    if DRAINING.replace(true) {
        return;
    }
    while let Some((raw, event)) = QUEUE.with(|queue| queue.borrow_mut().pop_front()) {
        SESSION.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut()
                && let Some(session) = slot.as_mut()
            {
                handle(session, raw, event);
            }
        });
    }
    DRAINING.set(false);
}

fn push(raw: isize, event: PinEvent) {
    QUEUE.with(|queue| queue.borrow_mut().push_back((raw, event)));
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    let raw = hwnd.0 as isize;
    let kind = match event {
        EVENT_OBJECT_SHOW => PinEvent::Show,
        EVENT_OBJECT_HIDE => PinEvent::Hide,
        EVENT_OBJECT_DESTROY => PinEvent::Destroy,
        EVENT_OBJECT_LOCATIONCHANGE => PinEvent::Location,
        // Shell popups may be shown cloaked and uncloaked once drawn.
        EVENT_OBJECT_UNCLOAKED => PinEvent::Show,
        EVENT_OBJECT_CLOAKED => PinEvent::Hide,
        _ => return,
    };
    // Cheap filter before queueing: the taskbar, or a popup-class window.
    // Hide/Destroy of the tracked window must pass even when its class can no
    // longer be read.
    let relevant = raw == TRAY.get()
        || matches!(kind, PinEvent::Hide | PinEvent::Destroy)
        || is_popup_class(&class_of(hwnd));
    if relevant {
        push(raw, kind);
        drain();
    }
}

/// Periodic check: finds the menu if the hook missed it, notices it closing,
/// and returns why the session should end, if it should.
fn tick() -> Option<StopReason> {
    let state = SESSION.with(|cell| {
        cell.try_borrow().ok().and_then(|slot| {
            slot.as_ref()
                .map(|s| (s.tracker.tracked(), s.tracker.shown()))
        })
    });
    let (tracked, shown) = state?;
    if shown {
        if let Some(raw) = tracked {
            let hwnd = HWND(raw as *mut _);
            // SAFETY: Read-only queries; a stale handle reads as closed.
            let open = unsafe { IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool() }
                && !crate::tracker::is_cloaked(hwnd);
            push(raw, if open { PinEvent::Poll } else { PinEvent::Hide });
        }
    } else {
        for hwnd in crate::launcher::find_win_x_windows() {
            push(hwnd.0 as isize, PinEvent::Poll);
        }
    }
    drain();
    SESSION.with(|cell| {
        cell.try_borrow().ok().and_then(|slot| {
            slot.as_ref().and_then(|s| {
                should_stop(
                    s.started.elapsed(),
                    s.tracker.shown(),
                    s.finished,
                    is_current(s.generation),
                )
            })
        })
    })
}

/// Keeps the hook handles for the session; unhooks on drop.
struct Hooks(Vec<HWINEVENTHOOK>);

impl Drop for Hooks {
    fn drop(&mut self) {
        for &hook in &self.0 {
            // SAFETY: Handles created by `SetWinEventHook` on this thread.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

fn install_hooks(pid: u32) -> Option<Hooks> {
    if pid == 0 {
        return None;
    }
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    let ranges = [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    let mut hooks = Hooks(Vec::with_capacity(ranges.len()));
    for (min, max) in ranges {
        // SAFETY: `on_win_event` matches `WINEVENTPROC`; out-of-context hooks
        // call it on this thread while it pumps messages.
        let hook = unsafe { SetWinEventHook(min, max, None, Some(on_win_event), pid, 0, flags) };
        if hook.is_invalid() {
            return None;
        }
        hooks.0.push(hook);
    }
    Some(hooks)
}

/// Opens the Win+X menu with `send_keys` and keeps it at the position given by
/// `anchor`/`edge` until it closes. Returns `false` (having sent nothing) if
/// the hooks could not be installed, so the caller can fall back to polling.
///
/// Runs on the calling thread, which must be a thread of its own: it pumps
/// messages until the menu closes. `on_opened` runs once the opening phase
/// (`FIND_TIMEOUT`) is over or the session ends, whichever is first.
#[allow(clippy::too_many_arguments)]
pub fn run(
    generation: u64,
    existing: Vec<isize>,
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
    send_delay: Duration,
    send_keys: impl FnOnce(),
    on_opened: impl FnOnce(),
) -> bool {
    let started = Instant::now();
    let diag = crate::launcher::diag_enabled();
    // SAFETY: Read-only lookups; `tray` may be absent (Explorer restarting).
    let (tray, explorer_pid) = unsafe {
        let tray = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
        let mut pid = 0u32;
        if !tray.is_invalid() {
            GetWindowThreadProcessId(tray, Some(&mut pid));
        }
        (tray, pid)
    };
    if explorer_pid == 0 {
        if diag {
            crate::log::line("win_x[pin]: sin PID de Explorer; se usa el sondeo");
        }
        return false;
    }
    // SAFETY: Creates this thread's message queue before hooking, so no
    // event is lost; raises priority only for this short-lived thread.
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let Some(hooks) = install_hooks(explorer_pid) else {
        if diag {
            crate::log::line("win_x[pin]: no se pudo instalar el gancho; se usa el sondeo");
        }
        return false;
    };
    TRAY.set(tray.0 as isize);
    QUEUE.with(|queue| queue.borrow_mut().clear());
    SESSION.with(|cell| {
        *cell.borrow_mut() = Some(Session {
            started,
            generation,
            tracker: PinTracker::new(existing),
            stats: PinStats::default(),
            anchor,
            screen,
            edge,
            explorer_pid,
            finished: false,
            last_target: None,
            last_swp_err: None,
            diag,
            timeline: Vec::new(),
            dropped: 0,
        });
    });
    if diag {
        let mut tray_rect = RECT::default();
        // SAFETY: Read-only query.
        let _ = unsafe { GetWindowRect(tray, &mut tray_rect) };
        crate::log::line(&format!(
            "win_x[pin]: gancho listo en {}ms explorer_pid={explorer_pid} barra=0x{:X}{} ancla=({},{})",
            started.elapsed().as_millis(),
            tray.0 as isize,
            rect_text(tray_rect),
            anchor.0,
            anchor.1
        ));
    }

    std::thread::sleep(send_delay);
    send_keys();
    let keys_ms = started.elapsed().as_millis();

    // SAFETY: Thread timer (no window); killed below.
    let mut timer = unsafe { SetTimer(None, 0, TICK_FAST_MS, None) };
    let mut slow = false;
    let mut on_opened = Some(on_opened);
    let mut reason = StopReason::Limit;
    let mut msg = MSG::default();
    loop {
        // SAFETY: Standard message loop on this thread; WinEvents are delivered
        // inside `GetMessageW`.
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if got.0 <= 0 {
            break;
        }
        if msg.message == WM_TIMER && msg.hwnd.is_invalid() {
            if let Some(stop) = tick() {
                reason = stop;
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= FIND_TIMEOUT
                && let Some(done) = on_opened.take()
            {
                done();
            }
            if !slow && elapsed >= TICK_FAST_FOR {
                slow = true;
                // SAFETY: Replaces the thread timer with a slower one.
                unsafe {
                    let _ = KillTimer(None, timer);
                    timer = SetTimer(None, 0, TICK_SLOW_MS, None);
                }
            }
        } else {
            // SAFETY: Dispatches messages of this thread's own queue.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    // SAFETY: Timer created above on this thread.
    unsafe {
        let _ = KillTimer(None, timer);
    }
    drop(hooks);
    TRAY.set(0);
    QUEUE.with(|queue| queue.borrow_mut().clear());
    let session = SESSION.with(|cell| cell.borrow_mut().take());
    if let Some(done) = on_opened.take() {
        done();
    }
    if let Some(session) = session
        && diag
    {
        log_summary(&session, reason, keys_ms);
    }
    true
}

fn log_summary(session: &Session, reason: StopReason, keys_ms: u128) {
    let stats = &session.stats;
    let fmt = |v: Option<u128>| v.map_or_else(|| "-".to_owned(), |ms| format!("{ms}ms"));
    let rect = session.tracker.tracked().map_or_else(
        || "-".to_owned(),
        |raw| {
            let mut r = RECT::default();
            // SAFETY: Read-only query; a closed window leaves the default.
            let _ = unsafe { GetWindowRect(HWND(raw as *mut _), &mut r) };
            rect_text(r)
        },
    );
    let target = session
        .last_target
        .map_or_else(|| "-".to_owned(), |(x, y)| format!("({x},{y})"));
    crate::log::line(&format!(
        "win_x[pin]: fin motivo={} dur={}ms teclas={keys_ms}ms hwnd=0x{:X} visto={} visible={} 1er_mov={} movs={} reversiones={} ult_rev={} movs_barra={} swp_err={:?} destino={target} rect={rect}",
        reason.label(),
        session.ms(),
        session.tracker.tracked().unwrap_or(0),
        fmt(stats.first_seen_ms),
        fmt(stats.first_visible_ms),
        fmt(stats.first_move_ms),
        stats.moves,
        stats.reverts,
        fmt(stats.last_revert_ms),
        stats.tray_moves,
        session.last_swp_err,
    ));
    let mut entries = session.timeline.clone();
    if session.dropped > 0 {
        entries.push(format!("(+{} eventos sin anotar)", session.dropped));
    }
    for line in chunk_entries(&entries, 3800) {
        crate::log::line(&format!("win_x[pin] linea: {line}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_never_touches_windows_open_before_the_keys() {
        let mut t = PinTracker::new(vec![10]);
        assert_eq!(
            t.on_event(10, PinEvent::Show, true, true),
            PinAction::Ignore
        );
        assert_eq!(t.tracked(), None);
        assert_eq!(
            t.on_event(10, PinEvent::Hide, false, false),
            PinAction::Ignore
        );
    }

    #[test]
    fn tracker_places_hidden_pool_window_then_locks_on_the_visible_menu() {
        let mut t = PinTracker::new(vec![]);
        // A hidden PopupHost is sized and placed before it is shown.
        assert_eq!(
            t.on_event(20, PinEvent::Location, true, false),
            PinAction::Place
        );
        assert!(!t.shown());
        // Another pool window gets used instead: switch to it.
        assert_eq!(t.on_event(30, PinEvent::Show, true, true), PinAction::Place);
        assert_eq!(t.tracked(), Some(30));
        assert!(t.shown());
        // Once the menu is visible, other popups (a tooltip-sized one passing
        // the filter or a second menu) are left alone.
        assert_eq!(
            t.on_event(20, PinEvent::Location, true, true),
            PinAction::Ignore
        );
        // Every move of the menu itself is answered.
        assert_eq!(
            t.on_event(30, PinEvent::Location, true, true),
            PinAction::Place
        );
    }

    #[test]
    fn tracker_ignores_wrong_shapes_and_zero_sized_pool_windows() {
        let mut t = PinTracker::new(vec![]);
        assert_eq!(
            t.on_event(40, PinEvent::Show, false, true),
            PinAction::Ignore
        );
        assert_eq!(t.tracked(), None);
        assert_eq!(t.on_event(0, PinEvent::Show, true, true), PinAction::Ignore);
    }

    #[test]
    fn tracker_finishes_only_when_the_shown_menu_hides() {
        let mut t = PinTracker::new(vec![]);
        t.on_event(50, PinEvent::Location, true, false);
        // Hidden candidate reported hidden again: not the end.
        assert_eq!(
            t.on_event(50, PinEvent::Hide, false, false),
            PinAction::Ignore
        );
        // A destroyed hidden candidate is forgotten.
        assert_eq!(
            t.on_event(50, PinEvent::Destroy, false, false),
            PinAction::Ignore
        );
        assert_eq!(t.tracked(), None);
        t.on_event(60, PinEvent::Show, true, true);
        assert_eq!(
            t.on_event(70, PinEvent::Hide, false, false),
            PinAction::Ignore
        );
        assert_eq!(
            t.on_event(60, PinEvent::Hide, false, false),
            PinAction::Finish
        );
    }

    #[test]
    fn tracker_finishes_when_the_open_menu_is_cloaked_or_shrunk() {
        let mut t = PinTracker::new(vec![]);
        // Placed while still cloaked: not yet shown, so not finished.
        assert_eq!(
            t.on_event(80, PinEvent::Location, true, false),
            PinAction::Place
        );
        assert_eq!(
            t.on_event(80, PinEvent::Poll, true, false),
            PinAction::Place
        );
        assert_eq!(t.on_event(80, PinEvent::Show, true, true), PinAction::Place);
        // Returned to the pool as a 0x0 window while still "visible".
        assert_eq!(
            t.on_event(80, PinEvent::Location, false, true),
            PinAction::Finish
        );
        let mut t = PinTracker::new(vec![]);
        t.on_event(90, PinEvent::Show, true, true);
        assert_eq!(
            t.on_event(90, PinEvent::Location, true, false),
            PinAction::Finish
        );
    }

    #[test]
    fn stats_count_reverts_only_after_the_first_placement() {
        let mut s = PinStats::default();
        s.record(5, false, true); // first move, while hidden
        s.record(9, true, false); // shown already at the target
        s.record(40, true, true); // Explorer put it back
        s.record(41, true, false);
        s.record(72, true, true); // and again
        assert_eq!(s.first_seen_ms, Some(5));
        assert_eq!(s.first_visible_ms, Some(9));
        assert_eq!(s.first_move_ms, Some(5));
        assert_eq!(s.moves, 3);
        assert_eq!(s.reverts, 2);
        assert_eq!(s.last_revert_ms, Some(72));
    }

    #[test]
    fn stats_first_seen_at_target_is_not_a_revert() {
        let mut s = PinStats::default();
        s.record(3, true, false);
        s.record(30, true, true);
        assert_eq!(s.moves, 1);
        assert_eq!(s.reverts, 1);
        assert_eq!(s.first_move_ms, Some(30));
    }

    #[test]
    fn session_stops_for_the_right_reasons() {
        let ms = Duration::from_millis;
        assert_eq!(should_stop(ms(100), false, false, true), None);
        assert_eq!(
            should_stop(FIND_TIMEOUT, false, false, true),
            Some(StopReason::NotFound)
        );
        // A shown menu is kept in place past the find timeout.
        assert_eq!(should_stop(ms(5000), true, false, true), None);
        assert_eq!(
            should_stop(ms(5000), true, true, true),
            Some(StopReason::Closed)
        );
        assert_eq!(
            should_stop(PIN_LIMIT, true, false, true),
            Some(StopReason::Limit)
        );
        assert_eq!(
            should_stop(ms(10), false, false, false),
            Some(StopReason::Superseded)
        );
    }

    #[test]
    fn generations_supersede_older_sessions() {
        let first = next_generation();
        assert!(is_current(first));
        let second = next_generation();
        assert!(!is_current(first));
        assert!(is_current(second));
    }

    #[test]
    fn chunk_entries_respects_the_line_limit() {
        let entries: Vec<String> = (0..10).map(|i| format!("e{i:03}")).collect();
        let lines = chunk_entries(&entries, 12);
        assert!(lines.iter().all(|l| l.len() <= 12));
        assert_eq!(lines.join(" "), entries.join(" "));
        assert!(chunk_entries(&[], 12).is_empty());
    }

    #[test]
    fn install_hooks_refuses_zero_pid() {
        assert!(install_hooks(0).is_none());
    }
}
