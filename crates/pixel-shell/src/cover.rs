//! Foreground window coverage detection for the island.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use pixel_core::island::Cover;
use windows::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM},
    System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
            EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, GetWindowThreadProcessId,
            OBJID_WINDOW, PostMessageW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        },
    },
};

struct WatchTarget {
    window: isize,
    message: u32,
    pending: AtomicBool,
}

impl WatchTarget {
    fn new(window: isize, message: u32) -> Self {
        Self {
            window,
            message,
            pending: AtomicBool::new(false),
        }
    }

    fn claim(&self) -> bool {
        claim(&self.pending)
    }

    fn handled(&self) {
        self.pending.store(false, Ordering::Release);
    }

    /// Posts the message unless one is already waiting.
    fn notify(&self) {
        if !self.claim() {
            return;
        }
        // SAFETY: Posting an application message to the target window is asynchronous.
        let posted = self.window != 0
            && unsafe {
                PostMessageW(
                    Some(HWND(self.window as *mut _)),
                    self.message,
                    WPARAM(0),
                    LPARAM(0),
                )
            }
            .is_ok();
        if !posted {
            self.handled();
        }
    }
}

struct WatchEntry {
    hooks: [isize; 4],
    /// Process whose windows the last hook follows: the one in front, because every
    /// move of the mouse or of a caret in the others would wake the island. 0 is none.
    moves_of: u32,
    target: Arc<WatchTarget>,
}

#[derive(Default)]
struct WatchRegistry {
    entries: Vec<WatchEntry>,
}

impl WatchRegistry {
    fn register(&mut self, hooks: [isize; 4], target: Arc<WatchTarget>) {
        self.entries.push(WatchEntry {
            hooks,
            moves_of: 0,
            target,
        });
    }

    /// Forgets the entry and gives back its hooks.
    fn unregister(&mut self, target: &Arc<WatchTarget>) -> Option<[isize; 4]> {
        let index = self
            .entries
            .iter()
            .position(|entry| Arc::ptr_eq(&entry.target, target))?;
        Some(self.entries.remove(index).hooks)
    }

    /// Points the hook of the moves to `pid`: the old one to remove and where the new
    /// one goes, or `None` if it already follows it.
    fn follow(&mut self, hook: isize, pid: u32) -> Option<(isize, &mut isize)> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.hooks.contains(&hook))?;
        if entry.moves_of == pid {
            return None;
        }
        entry.moves_of = pid;
        let slot = &mut entry.hooks[MOVES];
        Some((std::mem::take(slot), slot))
    }

    fn target_for_hook(&self, hook: isize) -> Option<Arc<WatchTarget>> {
        self.entries
            .iter()
            .find(|entry| entry.hooks.contains(&hook))
            .map(|entry| Arc::clone(&entry.target))
    }
}

/// Place of the hook of the moves among the four.
const MOVES: usize = 3;

static WATCHES: Mutex<WatchRegistry> = Mutex::new(WatchRegistry {
    entries: Vec::new(),
});

/// Whether Windows says an app is in exclusive Direct3D full screen (a game).
#[must_use]
pub fn exclusive_d3d_fullscreen() -> bool {
    use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    // SAFETY: Read-only shell query with no arguments.
    unsafe { SHQueryUserNotificationState() }
        .is_ok_and(|state| state == QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// How close to the edge of the screen a window must be to count as resting
/// on it. 3 px counts, 12 px does not.
const EDGE_REACH: i32 = 6;

/// The screen edge the island hangs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Left,
    Right,
}

/// Whether a window with this visible frame covers the island: it rests on the
/// screen edge the island hangs from and passes under it.
/// Maximized or not makes no difference, and a loose window a little lower,
/// with its title bar free, leaves the pill alone.
#[must_use]
pub fn covers_island(window: RECT, island: RECT, screen: RECT, edge: Edge) -> bool {
    if island.right <= island.left || island.bottom <= island.top {
        return false;
    }
    let meets = window.left < island.right
        && window.right > island.left
        && window.top < island.bottom
        && window.bottom > island.top;
    let rests = match edge {
        Edge::Top => window.top <= screen.top + EDGE_REACH,
        Edge::Left => window.left <= screen.left + EDGE_REACH,
        Edge::Right => window.right >= screen.right - EDGE_REACH,
    };
    meets && rests
}

/// Whether the window in front on this screen is maximized or runs from top to
/// bottom of it, at any width. The bar of each screen steps aside for these
/// (12 px short is not enough), also while the
/// user works on another screen.
#[must_use]
pub fn front_window_fills_height(screen: RECT) -> bool {
    crate::tracker::front_app_window_on(screen).is_some_and(|(hwnd, window)| {
        fills_height(window, screen)
            || crate::tracker::screen_rect(hwnd).is_some_and(|(_, maximized)| maximized)
    })
}

fn fills_height(window: RECT, screen: RECT) -> bool {
    window.top <= screen.top + EDGE_REACH && window.bottom >= screen.bottom - EDGE_REACH
}

/// Returns the executable file name (e.g. `"chrome.exe"`) of `hwnd`'s owning
/// process, querying only that single window without enumerating the desktop.
#[must_use]
pub fn foreground_process_name(hwnd: isize) -> Option<String> {
    if hwnd == 0 {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: Read-only Win32 query on a window handle and process handle.
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let name = full.rsplit(['\\', '/']).next().unwrap_or(&full).trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    /// `None` preserves the previous cover state (Alt+Tab, Windows panel, or
    /// one of Pixel Isla's own windows in front).
    pub cover: Option<Cover>,
    /// `true` when the foreground window is newly opened and not ready yet
    /// (invisible, cloaked, or an untitled `ApplicationFrameWindow`).
    pub retry: bool,
}

/// `covers` tells whether a frame covers the island; `behind`, whether any
/// window other than the one in front does (only asked when that one does not).
fn classify_reading(
    fullscreen: bool,
    front: crate::tracker::ForegroundKind,
    covers: impl Fn(RECT) -> bool,
    behind: impl FnOnce() -> bool,
) -> Reading {
    use crate::tracker::ForegroundKind;
    let cover = match front {
        ForegroundKind::Preserve => None,
        _ if fullscreen => Some(Cover::Fullscreen),
        ForegroundKind::App(rect) if covers(rect) => Some(Cover::Covered),
        _ if behind() => Some(Cover::Covered),
        _ => Some(Cover::Clear),
    };
    Reading {
        cover,
        retry: !fullscreen && front == ForegroundKind::Unready,
    }
}

#[must_use]
pub fn read(island: RECT, screen: RECT, edge: Edge) -> Reading {
    let front = crate::tracker::foreground_kind(crate::tracker::foreground_window());
    let fullscreen = !matches!(front, crate::tracker::ForegroundKind::Preserve)
        && crate::tracker::screen_is_covered_by_fullscreen(screen);
    let covers = |window| covers_island(window, island, screen, edge);
    classify_reading(fullscreen, front, covers, || {
        crate::tracker::any_app_window(covers)
    })
}

/// Asks every island of this process to read its cover again. The bar calls it
/// when a window opens, closes or changes desktop: the islands' own hooks only
/// follow the window in front, and one behind may be the one that covers.
pub fn recheck_all() {
    let targets: Vec<_> = WATCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entries
        .iter()
        .map(|entry| Arc::clone(&entry.target))
        .collect();
    for target in targets {
        target.notify();
    }
}

pub struct CoverWatch {
    target: Arc<WatchTarget>,
    /// The hooks belong to the thread that made them.
    _ui_thread: std::marker::PhantomData<*const ()>,
}

impl CoverWatch {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Option<Self> {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let events = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            // A window behind the one in front may be the one that covers.
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        ];
        // The last one stays empty until `follow_moves`.
        let mut hooks = [HWINEVENTHOOK::default(); 4];
        for (slot, &(first, last)) in hooks.iter_mut().zip(&events) {
            // SAFETY: `on_win_event` matches `WINEVENTPROC` and lives for the process lifetime.
            let hook =
                unsafe { SetWinEventHook(first, last, None, Some(on_win_event), 0, 0, flags) };
            if hook.is_invalid() {
                unhook_all(&hooks);
                crate::log::line("No se pudieron instalar los ganchos de cobertura de la isla");
                return None;
            }
            *slot = hook;
        }

        let target = Arc::new(WatchTarget::new(window, message));
        let hook_ids = hooks.map(|hook| hook.0 as isize);
        WATCHES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .register(hook_ids, Arc::clone(&target));
        follow_moves(hook_ids[0], crate::tracker::foreground_window());

        Some(Self {
            target,
            _ui_thread: std::marker::PhantomData,
        })
    }

    pub fn handled(&self) {
        self.target.handled();
    }
}

impl Drop for CoverWatch {
    fn drop(&mut self) {
        let hooks = WATCHES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unregister(&self.target);
        if let Some(hooks) = hooks {
            unhook_all(&hooks.map(|hook| HWINEVENTHOOK(hook as *mut _)));
        }
    }
}

fn unhook_all(hooks: &[HWINEVENTHOOK]) {
    for &hook in hooks {
        if !hook.is_invalid() {
            // SAFETY: Hook handle was created by `SetWinEventHook` on this thread.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }
}

/// Makes the watch of `hook` follow the moves of the process of `front`. It runs on
/// the thread of the watch, the only one that can change its hooks.
fn follow_moves(hook: isize, front: isize) {
    let mut pid = 0;
    if front != 0 {
        // SAFETY: Read-only query; with a window that is gone, pid stays 0.
        unsafe { GetWindowThreadProcessId(HWND(front as *mut _), Some(&mut pid)) };
    }
    let mut watches = WATCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((old, slot)) = watches.follow(hook, pid) else {
        return;
    };
    unhook_all(&[HWINEVENTHOOK(old as *mut _)]);
    if pid != 0 {
        // SAFETY: As in `CoverWatch::start`, limited to one process.
        let new = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_win_event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        *slot = new.0 as isize;
    }
}

/// Takes the only message slot; it stays taken until `handled`.
fn claim(pending: &AtomicBool) -> bool {
    pending
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

unsafe extern "system" fn on_win_event(
    hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_OBJECT_LOCATIONCHANGE
        && (id_object != OBJID_WINDOW.0
            || id_child != 0
            || hwnd.is_invalid()
            || (hwnd.0 as isize) != crate::tracker::foreground_window())
    {
        return;
    }

    if event == EVENT_SYSTEM_FOREGROUND {
        follow_moves(hook.0 as isize, hwnd.0 as isize);
    }
    let target = WATCHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .target_for_hook(hook.0 as isize);
    if let Some(target) = target {
        target.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = rect(0, 0, 2560, 1440);
    const ISLAND: RECT = rect(1139, 0, 1420, 56);

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Cases measured with test windows.
    #[test]
    fn windows_resting_on_the_top_edge_cover_the_island() {
        let covers = |window| covers_island(window, ISLAND, SCREEN, Edge::Top);
        assert!(covers(SCREEN));
        assert!(covers(rect(0, 0, 1280, 1440)));
        assert!(covers(rect(1280, 0, 2560, 1300)));
        assert!(covers(rect(0, 0, 1280, 720)));
        assert!(covers(rect(500, 0, 1180, 600)));
        assert!(covers(rect(900, 3, 1600, 603)));
        assert!(!covers(rect(0, 12, 1280, 1440)));
        assert!(!covers(rect(900, 20, 1600, 620)));
        assert!(!covers(rect(0, 0, 300, 1440)));
        assert!(!covers(rect(700, 700, 1800, 1440)));
        assert!(!covers_island(SCREEN, RECT::default(), SCREEN, Edge::Top));
    }

    #[test]
    fn a_side_island_is_covered_from_its_own_edge() {
        let left = rect(0, 600, 56, 880);
        let covers = |window| covers_island(window, left, SCREEN, Edge::Left);
        assert!(covers(rect(0, 100, 900, 1200)));
        assert!(!covers(rect(30, 100, 900, 1200)));
        let right = rect(2504, 600, 2560, 880);
        let covers = |window| covers_island(window, right, SCREEN, Edge::Right);
        assert!(covers(rect(1280, 0, 2560, 1440)));
        assert!(!covers(rect(0, 0, 1280, 1440)));
    }

    #[test]
    fn a_top_island_near_a_corner_still_hangs_from_the_top() {
        // Position "left": closer to the side (24 px) than to the top (40 px).
        let island = rect(24, 40, 304, 96);
        let covers = |window| covers_island(window, island, SCREEN, Edge::Top);
        assert!(covers(rect(30, 0, 900, 700)));
        assert!(!covers(rect(0, 20, 900, 700)));
    }

    #[test]
    fn a_screen_left_of_the_primary_uses_its_own_edges() {
        let screen = rect(-3840, -405, 0, 1755);
        let island = rect(-2100, -405, -1740, -335);
        let covers = |window| covers_island(window, island, screen, Edge::Top);
        assert!(covers(rect(-3840, -405, -1920, 1755)));
        assert!(!covers(rect(-3840, 0, -1920, 1755)));
        assert!(fills_height(rect(-3840, -405, -1920, 1755), screen));
        assert!(!fills_height(rect(-3840, 0, -1920, 1755), screen));
    }

    /// Cases measured with test windows.
    #[test]
    fn the_bar_steps_aside_for_a_window_of_full_height() {
        assert!(fills_height(SCREEN, SCREEN));
        assert!(fills_height(rect(0, 0, 1280, 1440), SCREEN));
        assert!(fills_height(rect(853, 0, 2560, 1440), SCREEN));
        assert!(fills_height(rect(0, 0, 300, 1440), SCREEN));
        assert!(!fills_height(rect(0, 12, 1280, 1440), SCREEN));
        assert!(!fills_height(rect(0, 0, 1280, 1428), SCREEN));
        assert!(!fills_height(rect(0, 720, 2560, 1440), SCREEN));
        assert!(!fills_height(rect(700, 700, 1800, 1440), SCREEN));
    }

    #[test]
    fn a_burst_takes_one_message_until_it_is_handled() {
        let pending = AtomicBool::new(false);
        assert!(claim(&pending));
        assert!(!claim(&pending) && !claim(&pending));
        pending.store(false, Ordering::Release);
        assert!(claim(&pending));
    }

    #[test]
    fn a_reading_keeps_the_last_one_on_panels_and_asks_again_when_unready() {
        use crate::tracker::ForegroundKind;
        let read = |fullscreen, front, behind: bool| {
            let covers = |window| covers_island(window, ISLAND, SCREEN, Edge::Top);
            let reading = classify_reading(fullscreen, front, covers, || behind);
            (reading.cover, reading.retry)
        };
        let half = ForegroundKind::App(rect(0, 0, 1280, 1440));
        let loose = ForegroundKind::App(rect(300, 200, 1800, 1000));
        assert_eq!(read(false, ForegroundKind::Preserve, true), (None, false));
        assert_eq!(read(true, ForegroundKind::Preserve, false), (None, false));
        assert_eq!(read(false, half, false), (Some(Cover::Covered), false));
        assert_eq!(read(false, loose, false), (Some(Cover::Clear), false));
        assert_eq!(read(false, loose, true), (Some(Cover::Covered), false));
        let (desktop, unready) = (ForegroundKind::Desktop, ForegroundKind::Unready);
        assert_eq!(read(false, desktop, false), (Some(Cover::Clear), false));
        assert_eq!(read(true, desktop, false), (Some(Cover::Fullscreen), false));
        assert_eq!(read(false, unready, false), (Some(Cover::Clear), true));
    }

    #[test]
    fn registry_routes_each_hook_and_coalesces_per_window() {
        let mut registry = WatchRegistry::default();
        let first = Arc::new(WatchTarget::new(101, 10));
        let second = Arc::new(WatchTarget::new(202, 20));
        registry.register([1, 2, 3, 7], Arc::clone(&first));
        registry.register([4, 5, 6, 8], Arc::clone(&second));

        let hit_first = registry.target_for_hook(2);
        let hit_second = registry.target_for_hook(6);
        assert!(hit_first.as_ref().is_some_and(|t| Arc::ptr_eq(t, &first)));
        assert!(hit_second.as_ref().is_some_and(|t| Arc::ptr_eq(t, &second)));
        assert!(registry.target_for_hook(99).is_none());

        // Pending on the first window does not block the second window.
        assert!(first.claim());
        assert!(!first.claim());
        assert!(second.claim());
        assert!(!second.claim());
        first.handled();
        assert!(first.claim());
        assert!(!second.claim());
        second.handled();
        assert!(second.claim());

        // The hook of the moves changes only with the process in front.
        if let Some((old, slot)) = registry.follow(1, 500) {
            assert_eq!(old, 7);
            *slot = 70;
        }
        assert!(registry.follow(1, 500).is_none());
        assert!(registry.target_for_hook(7).is_none());
        assert!(registry.target_for_hook(70).is_some());

        // Removing the first window leaves the second active.
        assert_eq!(registry.unregister(&first), Some([1, 2, 3, 70]));
        assert!(registry.target_for_hook(1).is_none());
        assert!(
            registry
                .target_for_hook(4)
                .is_some_and(|t| Arc::ptr_eq(&t, &second))
        );
        assert!(registry.unregister(&second).is_some());
        assert!(registry.entries.is_empty());
    }

    #[test]
    #[ignore = "Instala ganchos de eventos de ventana"]
    fn multiple_watches_coexist_and_clean_up_on_drop() -> Result<(), &'static str> {
        let first = CoverWatch::start(0, 0).ok_or("expected first watch to start")?;
        let second = CoverWatch::start(0, 0).ok_or("expected second watch to start")?;
        first.handled();
        second.handled();
        drop(first);
        // Second watch remains alive and clean after first drops.
        second.handled();
        drop(second);
        let third = CoverWatch::start(0, 0).ok_or("expected watch to start after drop")?;
        drop(third);
        Ok(())
    }
}
