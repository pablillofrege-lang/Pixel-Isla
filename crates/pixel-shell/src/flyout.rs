//! Safe suppression of the native Windows volume OSD flyout.
//!
//! Only hides confirmed native `explorer.exe` volume OSD windows
//! (`NativeHWNDHost` with a `DirectUIHWND` child on Windows 10, or the compact
//! untitled `XamlExplorerHostIslandWindow` pill on Windows 11) and **only**
//! during a short (~800 ms) window following a real volume change.
//!
//! Because it never alters window styles, positions, or registry keys, Windows
//! naturally shows its own flyout again as soon as suppression is disabled or
//! the process exits—even if terminated unexpectedly.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        System::Threading::{
            OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                EVENT_OBJECT_SHOW, EnumWindows, FindWindowExW, GetClassNameW, GetWindowRect,
                GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, OBJID_WINDOW,
                SW_HIDE, ShowWindowAsync, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
            },
        },
    },
    core::{BOOL, PWSTR, w},
};

/// Suppression window after a real volume change (~800 ms).
pub const SUPPRESS_WINDOW_MS: u64 = 800;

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
                EVENT_OBJECT_SHOW,
                None,
                Some(on_window_show),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        Self { hook }
    }

    /// Arms suppression for `SUPPRESS_WINDOW_MS` (~800 ms) following a real
    /// volume change and hides any currently visible native volume OSD.
    pub fn suppress_for_volume_change(&self) {
        if ACTIVE_GUARDS.load(Ordering::Acquire) == 0 {
            return;
        }
        let deadline = now_ms().saturating_add(SUPPRESS_WINDOW_MS);
        SUPPRESS_UNTIL_MS.store(deadline, Ordering::Release);
        hide_visible_now();
    }
}

impl Drop for FlyoutGuard {
    fn drop(&mut self) {
        let prev = ACTIVE_GUARDS.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            SUPPRESS_UNTIL_MS.store(0, Ordering::Release);
        }
        if !self.hook.is_invalid() {
            // SAFETY: Hook handle returned by `SetWinEventHook` on this thread.
            unsafe {
                let _ = UnhookWinEvent(self.hook);
            }
        }
    }
}

unsafe extern "system" fn on_window_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    if suppression_armed() {
        maybe_hide(hwnd);
    } else if ACTIVE_GUARDS.load(Ordering::Acquire) > 0 && is_candidate_osd(hwnd) {
        // An explorer OSD appeared outside a volume change (e.g. brightness key):
        // leave the native OSD visible if brightness HUD isn't replacing it,
        // and wake any off-thread DDC/CI brightness watcher.
        crate::brightness::request_refresh();
    }
}

/// Scans top-level windows and hides any matching visible native OSD while
/// suppression is armed.
pub fn hide_visible_now() {
    if !suppression_armed() {
        return;
    }
    // SAFETY: Standard read-only `EnumWindows` with a stateless callback.
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(0));
    }
}

unsafe extern "system" fn enum_cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    if suppression_armed() {
        // SAFETY: Checking visibility of a live top-level HWND during enumeration.
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            maybe_hide(hwnd);
        }
    }
    BOOL(1)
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

fn maybe_hide(hwnd: HWND) {
    if is_candidate_osd(hwnd) {
        // SAFETY: `ShowWindowAsync` never blocks the calling thread and does
        // not alter window position/styles, so Windows restores it naturally.
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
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
}
