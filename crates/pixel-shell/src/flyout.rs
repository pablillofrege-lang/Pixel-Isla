//! Safe suppression of the native Windows volume OSD flyout.
//!
//! Only hides confirmed native `explorer.exe` volume OSD windows
//! (`NativeHWNDHost` with a `DirectUIHWND` child on Windows 10, or the compact
//! untitled `XamlExplorerHostIslandWindow` pill on Windows 11) and **only**
//! during a short (~800 ms) window following a real volume change.
//!
//! Hiding a window after Windows shows it lets a few frames through, one flash
//! per key repeat. So the OSD window, which explorer reuses, is kept *veiled*
//! (fully transparent) beforehand. When it appears for anything other than the
//! volume it is unveiled again after `REVEAL_DELAY_MS`.
//!
//! The veil outlives this process, so it is marked with a window property:
//! dropping the last guard removes it, and the watchdog calls [`restore_native`]
//! after any exit, even an unexpected one.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicIsize, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

use windows::{
    Win32::{
        Foundation::{COLORREF, CloseHandle, HANDLE, HWND, RECT},
        System::Threading::{
            OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
            },
            WindowsAndMessaging::{
                EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW, FindWindowExW, GWL_EXSTYLE, GetClassNameW,
                GetPropW, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
                GetWindowThreadProcessId, IsWindowVisible, KillTimer, LWA_ALPHA, OBJID_WINDOW,
                RemovePropW, SW_HIDE, SetLayeredWindowAttributes, SetPropW, SetTimer,
                SetWindowLongPtrW, ShowWindowAsync, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
                WS_EX_LAYERED,
            },
        },
    },
    core::{PCWSTR, PWSTR, w},
};

/// Suppression window after a real volume change (~800 ms).
pub const SUPPRESS_WINDOW_MS: u64 = 800;

/// How long a veiled OSD waits for a volume change before being shown. The volume
/// notification arrives about 10 ms after the window does.
const REVEAL_DELAY_MS: u32 = 120;

/// Marks the windows this module made transparent, in any process.
const VEIL_PROP: PCWSTR = w!("PixelIsla.OsdVeil");

/// The veiled window waiting for its reveal timer, and that timer.
static PENDING_HWND: AtomicIsize = AtomicIsize::new(0);
static PENDING_TIMER: AtomicUsize = AtomicUsize::new(0);

/// Reference count of active `FlyoutGuard` instances (prevents overlapping
/// rebuilds from disabling suppression prematurely).
static ACTIVE_GUARDS: AtomicUsize = AtomicUsize::new(0);

/// Monotonic millisecond deadline (relative to `EPOCH`) until which native
/// volume OSD suppression is armed. `0` means disarmed.
static SUPPRESS_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn now_ms() -> u64 {
    let epoch = EPOCH.get_or_init(Instant::now);
    // Add 1 so `0` is strictly reserved for "disarmed".
    (epoch.elapsed().as_millis() as u64).saturating_add(1)
}

/// Pure check: whether `now` is within the armed suppression deadline `until`.
#[must_use]
pub fn is_within_window(now: u64, until: u64) -> bool {
    until != 0 && now <= until
}

fn suppression_armed() -> bool {
    ACTIVE_GUARDS.load(Ordering::Acquire) > 0
        && is_within_window(now_ms(), SUPPRESS_UNTIL_MS.load(Ordering::Acquire))
}

/// Classification of a top-level window candidate for native OSD suppression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlyoutCandidate {
    pub has_title: bool,
    pub is_explorer: bool,
    /// Width in logical DIPs (96-DPI normalized).
    pub width_dip: i32,
    /// Height in logical DIPs (96-DPI normalized).
    pub height_dip: i32,
    pub has_directui_child: bool,
}

/// Pure decision function: `true` only for the Windows `explorer.exe` hardware
/// volume OSD. Never matches Start Menu, Quick Settings, Action Center, Snap
/// Layouts, or other applications' windows.
#[must_use]
pub fn is_native_volume_flyout(class_name: &str, info: FlyoutCandidate) -> bool {
    if info.has_title || !info.is_explorer {
        return false;
    }
    if class_name == "NativeHWNDHost" {
        return info.has_directui_child;
    }
    if class_name == "XamlExplorerHostIslandWindow" {
        // Windows 11 hardware volume pill is a compact, untitled explorer.exe
        // island (~200-340 x 44-80 DIP). Checking DIPs keeps 100/125/150/200%
        // DPI scaling tight so Snap Layouts and larger explorer flyouts never match.
        return (140..=380).contains(&info.width_dip) && (32..=110).contains(&info.height_dip);
    }
    false
}

/// Pure check: whether an executable path belongs to `explorer.exe`.
#[must_use]
pub fn is_explorer_image_path(path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    file.eq_ignore_ascii_case("explorer.exe")
}

fn is_explorer_pid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: Limited read-only process query; handle is always closed.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        is_explorer_image_path(&path)
    }
}

/// Active guard that suppresses the native Windows volume flyout during the
/// short window after a real volume change. Dropping it immediately stops
/// suppression so Windows shows its native flyout again on the next key press.
pub struct FlyoutGuard {
    hook: HWINEVENTHOOK,
}

impl FlyoutGuard {
    #[must_use]
    pub fn start() -> Self {
        ACTIVE_GUARDS.fetch_add(1, Ordering::AcqRel);
        // SAFETY: Out-of-context WinEvent hook on the UI thread; unhooked on Drop.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_HIDE,
                None,
                Some(on_window_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        for_each_osd(|hwnd| {
            veil(hwnd);
        });
        Self { hook }
    }

    /// Arms suppression for `SUPPRESS_WINDOW_MS` (~800 ms) following a real
    /// volume change and hides any currently visible native volume OSD.
    pub fn suppress_for_volume_change(&self) {
        if ACTIVE_GUARDS.load(Ordering::Acquire) == 0 {
            return;
        }
        arm();
        cancel_reveal();
        hide_visible_now();
    }
}

fn arm() {
    let deadline = now_ms().saturating_add(SUPPRESS_WINDOW_MS);
    SUPPRESS_UNTIL_MS.store(deadline, Ordering::Release);
}

/// A volume key is down right now. Covers the OSD that Windows shows
/// when the volume is already at its limit.
fn volume_key_pressed() -> bool {
    [VK_VOLUME_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE]
        .into_iter()
        // SAFETY: Read-only query. The sign bit is "down now"; the low bit would
        // remember an old press and swallow a later brightness notice.
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
}

impl Drop for FlyoutGuard {
    fn drop(&mut self) {
        let prev = ACTIVE_GUARDS.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            SUPPRESS_UNTIL_MS.store(0, Ordering::Release);
            cancel_reveal();
            restore_native();
        }
        if !self.hook.is_invalid() {
            // SAFETY: Hook handle returned by `SetWinEventHook` on this thread.
            unsafe {
                let _ = UnhookWinEvent(self.hook);
            }
        }
    }
}

unsafe extern "system" fn on_window_event(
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
    if ACTIVE_GUARDS.load(Ordering::Acquire) == 0 {
        return;
    }
    if !is_candidate_osd(hwnd) {
        // Explorer reused a veiled window for something else: never hide that.
        if event == EVENT_OBJECT_SHOW {
            unveil(hwnd);
        }
        return;
    }
    if event == EVENT_OBJECT_HIDE {
        // Ready for next time, also after having been revealed.
        veil(hwnd);
        return;
    }
    if event != EVENT_OBJECT_SHOW {
        return;
    }
    if !suppression_armed() && volume_key_pressed() {
        arm();
    }
    if suppression_armed() {
        conceal(hwnd);
    } else {
        // An explorer OSD appeared outside a volume change (e.g. brightness key):
        // let the native OSD be seen unless a volume change follows at once,
        // and wake any off-thread DDC/CI brightness watcher.
        if is_veiled(hwnd) {
            schedule_reveal(hwnd);
        }
        crate::brightness::request_refresh();
    }
}

fn schedule_reveal(hwnd: HWND) {
    cancel_reveal();
    PENDING_HWND.store(hwnd.0 as isize, Ordering::Release);
    // SAFETY: Thread timer on the UI thread that pumps the WinEvent hook.
    let timer = unsafe { SetTimer(None, 0, REVEAL_DELAY_MS, Some(on_reveal)) };
    PENDING_TIMER.store(timer, Ordering::Release);
    if timer == 0 {
        // Better a late OSD than a missing one.
        PENDING_HWND.store(0, Ordering::Release);
        unveil(hwnd);
    }
}

/// Stops the reveal timer and returns the window that was waiting, if any.
fn cancel_reveal() -> Option<HWND> {
    let timer = PENDING_TIMER.swap(0, Ordering::AcqRel);
    if timer != 0 {
        // SAFETY: Timer created by `schedule_reveal` on this same thread.
        unsafe {
            let _ = KillTimer(None, timer);
        }
    }
    let hwnd = PENDING_HWND.swap(0, Ordering::AcqRel);
    (hwnd != 0).then_some(HWND(hwnd as *mut _))
}

unsafe extern "system" fn on_reveal(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
    if let Some(hwnd) = cancel_reveal()
        && !suppression_armed()
    {
        // SAFETY: Read-only query; a destroyed window is simply not visible.
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            unveil(hwnd);
        }
    }
}

fn is_veiled(hwnd: HWND) -> bool {
    // SAFETY: Read-only query of a window property.
    unsafe { !GetPropW(hwnd, VEIL_PROP).is_invalid() }
}

/// Makes `hwnd` fully transparent and click-through. Returns `false` if it could
/// not, including windows that already manage their own transparency.
fn veil(hwnd: HWND) -> bool {
    let ours = is_veiled(hwnd);
    // SAFETY: Scalar-only style and property changes on a top-level window; each
    // call fails harmlessly if the window is gone or access is denied.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as isize;
        if style & layered != 0 {
            return ours;
        }
        if style == 0 {
            return false;
        }
        // Mark first: a crash in between must leave something to undo.
        if SetPropW(hwnd, VEIL_PROP, Some(HANDLE(std::ptr::dangling_mut()))).is_err() {
            return false;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | layered);
        if SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA).is_err() {
            unveil(hwnd);
            return false;
        }
    }
    true
}

/// Undoes [`veil`]; does nothing to windows this module did not mark.
fn unveil(hwnd: HWND) {
    if !is_veiled(hwnd) {
        return;
    }
    // SAFETY: Same scalar-only calls as `veil`, on a window it marked.
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED.0 as isize));
        let _ = RemovePropW(hwnd, VEIL_PROP);
    }
}

/// Gives Windows its OSD back. Safe to repeat and to call from another process
/// (the watchdog) after Pixel Isla has gone.
pub fn restore_native() {
    for_each_host_window(unveil);
}

fn for_each_osd(mut action: impl FnMut(HWND)) {
    for_each_host_window(|hwnd| {
        if is_candidate_osd(hwnd) {
            action(hwnd);
        }
    });
}

/// Visits every top-level window of the OSD classes. `EnumWindows` does not list
/// the Windows 11 one (explorer keeps it in a higher band); `FindWindowExW` does.
fn for_each_host_window(mut action: impl FnMut(HWND)) {
    for class in [w!("XamlExplorerHostIslandWindow"), w!("NativeHWNDHost")] {
        let mut previous = None;
        // Bounded: windows may be reordered or destroyed while iterating.
        for _ in 0..64 {
            // SAFETY: Read-only lookup; a stale `previous` only ends the search.
            let Ok(hwnd) = (unsafe { FindWindowExW(None, previous, class, None) }) else {
                break;
            };
            action(hwnd);
            previous = Some(hwnd);
        }
    }
}

/// Scans top-level windows and hides any matching visible native OSD while
/// suppression is armed.
pub fn hide_visible_now() {
    if !suppression_armed() {
        return;
    }
    for_each_osd(|hwnd| {
        // SAFETY: Read-only visibility query during enumeration.
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            conceal(hwnd);
        }
    });
}

fn is_candidate_osd(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    // SAFETY: `GetClassNameW` writes at most `buf.len()` code units.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let class_name = String::from_utf16_lossy(&buf[..len as usize]);
    if class_name != "NativeHWNDHost" && class_name != "XamlExplorerHostIslandWindow" {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: Read-only queries on the candidate HWND.
    let info = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let has_title = GetWindowTextLengthW(hwnd) > 0;
        let mut rect = RECT::default();
        let ok = GetWindowRect(hwnd, &mut rect).is_ok();
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let (width_dip, height_dip) = if ok {
            (
                (rect.right - rect.left) * 96 / dpi,
                (rect.bottom - rect.top) * 96 / dpi,
            )
        } else {
            (0, 0)
        };
        let has_directui_child = class_name == "NativeHWNDHost"
            && FindWindowExW(Some(hwnd), None, w!("DirectUIHWND"), None)
                .is_ok_and(|child| !child.0.is_null());
        FlyoutCandidate {
            has_title,
            is_explorer: is_explorer_pid(pid),
            width_dip,
            height_dip,
            has_directui_child,
        }
    };
    is_native_volume_flyout(&class_name, info)
}

/// Veils and hides an OSD already on screen.
fn conceal(hwnd: HWND) {
    veil(hwnd);
    // SAFETY: `ShowWindowAsync` never blocks the calling thread.
    unsafe {
        let _ = ShowWindowAsync(hwnd, SW_HIDE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_win10_native_osd_only_for_explorer_with_directui_child() {
        let valid = FlyoutCandidate {
            has_title: false,
            is_explorer: true,
            width_dip: 240,
            height_dip: 80,
            has_directui_child: true,
        };
        assert!(is_native_volume_flyout("NativeHWNDHost", valid));

        assert!(!is_native_volume_flyout(
            "NativeHWNDHost",
            FlyoutCandidate {
                is_explorer: false,
                ..valid
            }
        ));
        assert!(!is_native_volume_flyout(
            "NativeHWNDHost",
            FlyoutCandidate {
                has_directui_child: false,
                ..valid
            }
        ));
        assert!(!is_native_volume_flyout(
            "NativeHWNDHost",
            FlyoutCandidate {
                has_title: true,
                ..valid
            }
        ));
    }

    #[test]
    fn matches_win11_compact_explorer_xaml_flyout_and_rejects_other_panels() {
        let pill = FlyoutCandidate {
            has_title: false,
            is_explorer: true,
            width_dip: 256,
            height_dip: 64,
            has_directui_child: false,
        };
        assert!(is_native_volume_flyout(
            "XamlExplorerHostIslandWindow",
            pill
        ));

        // Non-explorer window with same class/size is rejected.
        assert!(!is_native_volume_flyout(
            "XamlExplorerHostIslandWindow",
            FlyoutCandidate {
                is_explorer: false,
                ..pill
            }
        ));

        // Snap Layouts / Quick Settings / Start Menu are taller or wider in DIPs.
        let snap_layouts = FlyoutCandidate {
            has_title: false,
            is_explorer: true,
            width_dip: 320,
            height_dip: 150,
            has_directui_child: false,
        };
        assert!(!is_native_volume_flyout(
            "XamlExplorerHostIslandWindow",
            snap_layouts
        ));

        let other_class = FlyoutCandidate {
            has_title: false,
            is_explorer: true,
            width_dip: 256,
            height_dip: 64,
            has_directui_child: true,
        };
        assert!(!is_native_volume_flyout("Chrome_WidgetWin_1", other_class));
    }

    #[test]
    fn suppression_window_gates_hiding_to_800ms_and_explorer_path_check_is_case_insensitive() {
        assert!(!is_within_window(100, 0));
        assert!(is_within_window(100, 900));
        assert!(is_within_window(900, 900));
        assert!(!is_within_window(901, 900));

        assert!(is_explorer_image_path(r"C:\Windows\explorer.exe"));
        assert!(is_explorer_image_path(r"C:\WINDOWS\EXPLORER.EXE"));
        assert!(!is_explorer_image_path(
            r"C:\Windows\System32\ShellExperienceHost.exe"
        ));
        assert!(!is_explorer_image_path(r"C:\Apps\fake_explorer.exe"));
    }

    #[test]
    fn overlapping_guards_keep_refcount_active_until_last_drop() {
        let g1 = FlyoutGuard::start();
        let g2 = FlyoutGuard::start();
        assert!(ACTIVE_GUARDS.load(Ordering::Acquire) >= 2);
        drop(g1);
        assert!(ACTIVE_GUARDS.load(Ordering::Acquire) >= 1);
        drop(g2);
        assert_eq!(ACTIVE_GUARDS.load(Ordering::Acquire), 0);
        assert_eq!(SUPPRESS_UNTIL_MS.load(Ordering::Acquire), 0);
    }

    #[test]
    #[allow(clippy::expect_used)]
    fn veil_makes_a_window_transparent_and_unveil_leaves_it_as_it_was() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetLayeredWindowAttributes,
            LAYERED_WINDOW_ATTRIBUTES_FLAGS, WINDOW_EX_STYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_POPUP,
        };
        let create = |ex: WINDOW_EX_STYLE| unsafe {
            CreateWindowExW(
                ex,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .expect("test window")
        };
        let style = |hwnd| unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
        // Never shown: nothing appears on the desktop.
        let hwnd = create(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE);
        let before = style(hwnd);
        assert!(veil(hwnd) && veil(hwnd) && is_veiled(hwnd));
        let mut alpha = 255u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
        unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)) }
            .expect("layered");
        assert_eq!((alpha, flags), (0, LWA_ALPHA));
        unveil(hwnd);
        assert!(!is_veiled(hwnd));
        assert_eq!(style(hwnd), before);

        // A window with its own transparency is left alone.
        let own = create(WS_EX_TOOLWINDOW | WS_EX_LAYERED);
        let before = style(own);
        assert!(!veil(own));
        unveil(own);
        assert_eq!(style(own), before);
        unsafe {
            let _ = DestroyWindow(hwnd);
            let _ = DestroyWindow(own);
        }
    }
}
