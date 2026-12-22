use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use thiserror::Error;
use windows::{
    Win32::{
        Foundation::{CloseHandle, E_INVALIDARG, HANDLE, HWND, LPARAM, RECT, WPARAM},
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode},
            Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::{
            Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
                SendInput, VIRTUAL_KEY, VK_A, VK_B, VK_D, VK_ESCAPE, VK_LCONTROL, VK_LWIN, VK_N,
                VK_S, VK_SPACE, VK_TAB, VK_V, VK_W, VK_X,
            },
            Shell::{
                ApplicationActivationManager, Common::ITEMIDLIST, IApplicationActivationManager,
                ILCreateFromPathW, ILFree, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC,
                SHCreateShellItemArrayFromIDLists, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, FindWindowExW, FindWindowW, GWL_EXSTYLE,
                GetForegroundWindow, GetShellWindow, GetWindowLongW, GetWindowRect,
                GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PostMessageW,
                SMTO_ABORTIFHUNG, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL, SWP_ASYNCWINDOWPOS,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
                SendMessageTimeoutW, SetForegroundWindow, SetWindowPos, ShowWindowAsync,
                SwitchToThisWindow, WM_CLOSE, WM_NULL, WS_EX_TOPMOST,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

#[derive(Debug, Error)]
#[error("no se pudo abrir `{id}` (código {code} del shell)")]
pub struct LaunchError {
    id: String,
    code: isize,
}

/// The dock never takes the focus, so Windows may refuse the foreground to the
/// app it starts and open it behind other windows. The click that asked for it
/// was the dock's, which lets the dock hand that right on.
pub(crate) fn allow_foreground() {
    // SAFETY: No pointers; failure only means Windows keeps its default.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// Runs a launch on a thread of its own, so a slow shell never holds the UI.
/// The shell (Store apps above all) needs COM there.
pub fn on_own_thread(launch: impl FnOnce() -> Result<(), LaunchError> + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("pixel-isla-open".into())
        .spawn(move || {
            // SAFETY: COM for this thread only, balanced below.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if let Err(error) = launch() {
                crate::log::line(&error.to_string());
            }
            if com.is_ok() {
                // SAFETY: Balances the successful `CoInitializeEx` above.
                unsafe { CoUninitialize() };
            }
        });
    if let Err(error) = spawned {
        crate::log::line(&format!("no se pudo lanzar: {error}"));
    }
}

pub fn open(id: &str) -> Result<(), LaunchError> {
    shell_execute(w!("open"), id, None)
}

/// Opens `id` as administrator, with the UAC prompt, as the taskbar's
/// "Run as administrator" and Ctrl+Shift+click do.
pub fn open_as_admin(id: &str) -> Result<(), LaunchError> {
    shell_execute(w!("runas"), id, None)
}

fn shell_execute(verb: PCWSTR, id: &str, arguments: Option<&str>) -> Result<(), LaunchError> {
    allow_foreground();
    // SAFETY: Suppresses system modal error popups (e.g. broken shell extensions or missing ordinals).
    unsafe {
        let _ = SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
    let file = HSTRING::from(id);
    let arguments = arguments.map(HSTRING::from);
    let mut request = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // A disposable caller must finish activation (including DDE) before
        // its thread exits. This does not wait for the launched app to close.
        // SEE_MASK_FLAG_NO_UI suppresses shell error dialogs without hiding UAC prompts.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: arguments
            .as_ref()
            .map_or(PCWSTR::null(), |value| PCWSTR(value.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: The strings live for the duration of the call.
    unsafe { ShellExecuteExW(&mut request) }.map_err(|error| LaunchError {
        id: id.to_owned(),
        code: error.code().0 as isize,
    })
}

/// Opens `files` with the executable `app`.
pub fn open_with(app: &str, files: &[String]) -> Result<(), LaunchError> {
    let arguments: Vec<String> = files.iter().map(|file| format!("\"{file}\"")).collect();
    shell_execute(w!("open"), app, Some(&arguments.join(" ")))
}

/// Extracts the AppUserModelID from a Store / UWP / packaged app identifier
/// (`shell:AppsFolder\<AUMID>` or bare `<Family>!<App>`). Returns `None` for
/// classic Win32 file paths or empty strings.
#[must_use]
pub fn store_app_aumid(app_id: &str) -> Option<&str> {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    const PREFIX: &str = "shell:appsfolder\\";
    // Checked split: a path with accents may not split at this byte.
    if let Some((head, rest)) = trimmed.split_at_checked(PREFIX.len())
        && head.eq_ignore_ascii_case(PREFIX)
    {
        let rest = rest.trim();
        return (!rest.is_empty()).then_some(rest);
    }
    if trimmed.contains('!') && !trimmed.contains('\\') && !trimmed.contains('/') {
        return Some(trimmed);
    }
    None
}

/// Opens `files` with a Microsoft Store / UWP / packaged app identified by its
/// `aumid` via Windows' `IApplicationActivationManager::ActivateForFile`.
///
/// Never falls back to `ShellExecuteExW` (so it never opens a different app),
/// and never includes file paths in the returned error.
pub fn open_with_store_app(aumid: &str, files: &[String]) -> Result<(), LaunchError> {
    let aumid = aumid.trim();
    if aumid.is_empty() || files.is_empty() {
        return Err(LaunchError {
            id: aumid.to_owned(),
            code: E_INVALIDARG.0 as isize,
        });
    }
    allow_foreground();

    struct PidlGuard(Vec<*mut ITEMIDLIST>);
    impl Drop for PidlGuard {
        fn drop(&mut self) {
            for pidl in self.0.drain(..) {
                if !pidl.is_null() {
                    // SAFETY: Each pointer came from `ILCreateFromPathW`.
                    unsafe { ILFree(Some(pidl.cast_const())) };
                }
            }
        }
    }

    let mut pidls = PidlGuard(Vec::with_capacity(files.len()));
    for path in files {
        let wide = HSTRING::from(path.as_str());
        // SAFETY: `wide` is NUL-terminated for the duration of the call.
        let pidl = unsafe { ILCreateFromPathW(&wide) };
        if pidl.is_null() {
            return Err(LaunchError {
                id: aumid.to_owned(),
                code: E_INVALIDARG.0 as isize,
            });
        }
        pidls.0.push(pidl);
    }
    let const_pidls: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|p| p.cast_const()).collect();

    // SAFETY: Caller initializes COM on this thread (e.g. `on_own_thread`); all
    // pointers are valid for the duration of the COM calls.
    unsafe {
        let item_array =
            SHCreateShellItemArrayFromIDLists(&const_pidls).map_err(|error| LaunchError {
                id: aumid.to_owned(),
                code: error.code().0 as isize,
            })?;
        let manager: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER).map_err(
                |error| LaunchError {
                    id: aumid.to_owned(),
                    code: error.code().0 as isize,
                },
            )?;
        let app_id_h = HSTRING::from(aumid);
        let _pid = manager
            .ActivateForFile(&app_id_h, &item_array, w!("open"))
            .map_err(|error| LaunchError {
                id: aumid.to_owned(),
                code: error.code().0 as isize,
            })?;
    }
    Ok(())
}

/// `true` if the window in front belongs to a program running as
/// administrator (Task Manager, an admin terminal, an installer), or to one
/// the dock cannot even inspect, which is never less privileged.
fn foreground_is_elevated() -> bool {
    // SAFETY: Read-only queries on the foreground window.
    let pid = unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        pid
    };
    process_is_elevated(pid)
}

/// See [`foreground_is_elevated`].
#[must_use]
pub fn process_is_elevated(pid: u32) -> bool {
    // SAFETY: Read-only queries; both handles are closed before returning.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true;
        };
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(process);
        if !opened {
            return true;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = 0u32;
        let read = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(token);
        !read || elevation.TokenIsElevated != 0
    }
}

/// Presses the given keys together and releases them.
///
/// Windows drops simulated input aimed at a program running as administrator
/// (UIPI), so with one in front the Windows key did nothing. In that case the
/// dock first takes the focus itself, which it may because the user just
/// clicked it, and the keys then go to an ordinary process.
fn tap(keys: &[VIRTUAL_KEY]) {
    allow_foreground();
    if foreground_is_elevated() {
        // SAFETY: Looks up Pixel Isla's bar window (or falls back to the desktop
        // shell window if the coordinator window is hidden) so UIPI does not drop
        // simulated keys.
        unsafe {
            let focused = FindWindowW(crate::island_link::BAR_WINDOW_CLASS, None)
                .ok()
                .is_some_and(|window| IsWindowVisible(window).as_bool() && bring_to_front(window));
            if !focused {
                let shell = GetShellWindow();
                if !shell.is_invalid() {
                    bring_to_front(shell);
                }
            }
        }
    }
    let key = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                // Lets the keyboard hook tell our own keys apart in its test mode.
                dwExtraInfo: crate::own_input::OWN_INPUT_TAG,
                ..Default::default()
            },
        },
    };
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&vk| key(vk, KEYBD_EVENT_FLAGS(0)))
        .chain(keys.iter().rev().map(|&vk| key(vk, KEYEVENTF_KEYUP)))
        .collect();
    // SAFETY: The array lives for the duration of the call.
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// Opens the Windows Start menu, exactly as the Windows key does.
pub fn open_start_menu() {
    tap(&[VK_LWIN]);
}

/// Opens the native Windows Quick Link menu (Win+X), as right-clicking Start does.
pub fn open_win_x() {
    tap(&[VK_LWIN, VK_X]);
}

/// While Pixel Isla is opening the native Win+X menu, `Shell_TrayWnd` takes
/// focus briefly to host its `Xaml_WindowedPopupClass` menu; the hidden-taskbar
/// focus guard must not steal focus away or it immediately dismisses Win+X.
static OPENING_WIN_X: AtomicBool = AtomicBool::new(false);

/// Delay before injecting `Win+X` from a right-click handler so `WM_RBUTTONUP`
/// finishes returning before Explorer opens its popup menu.
const WIN_X_SEND_DELAY: Duration = Duration::from_millis(10);

/// Whether Pixel Isla is currently opening the native Win+X menu.
#[must_use]
pub fn opening_win_x() -> bool {
    OPENING_WIN_X.load(Ordering::Relaxed)
}

/// Whether a native Windows Win+X menu popup owned by `explorer.exe` is
/// currently visible and uncloaked.
#[must_use]
pub fn is_win_x_open() -> bool {
    !find_win_x_windows().is_empty()
}

const WIN_X_CLASS_NAMES: [&str; 3] = ["Xaml_WindowedPopupClass", "LauncherTipWnd", "#32768"];
const WIN_X_CLASSES_WIDE: [PCWSTR; 3] = [
    w!("Xaml_WindowedPopupClass"),
    w!("LauncherTipWnd"),
    w!("#32768"),
];
const WIN_X_WIDTH_RANGE: std::ops::RangeInclusive<i32> = 150..=800;
const WIN_X_HEIGHT_RANGE: std::ops::RangeInclusive<i32> = 200..=1600;

pub(crate) fn is_win_x_class(class: &str) -> bool {
    WIN_X_CLASS_NAMES.contains(&class)
}

fn is_win_x_size(width: i32, height: i32) -> bool {
    WIN_X_WIDTH_RANGE.contains(&width) && WIN_X_HEIGHT_RANGE.contains(&height)
}

/// Whether a top-level window is a native Windows Win+X popup menu candidate:
/// - Windows 11: `Xaml_WindowedPopupClass` hosted by `explorer.exe` (~237×577
///   at 100% DPI; excludes tiny taskbar tooltips like 58×42 and 0×0 pools).
/// - Windows 10 / classic fallback: `LauncherTipWnd` or `#32768` in `explorer.exe`.
#[must_use]
pub fn is_win_x_candidate(
    class: &str,
    process_name: &str,
    visible: bool,
    cloaked: bool,
    width: i32,
    height: i32,
) -> bool {
    if !visible || cloaked {
        return false;
    }
    if !process_name.eq_ignore_ascii_case("explorer.exe") {
        return false;
    }
    is_win_x_class(class) && is_win_x_size(width, height)
}

/// Opens the native Windows Win+X menu after the right-click settles, suppresses
/// the hidden-taskbar focus guard while it opens, and keeps its bottom-left
/// corner above `anchor` (the Start button's leading edge beside the bar) until
/// it closes.
///
/// Explorer's XAML re-applies its own position to the menu's popup window after
/// any outside move, so a single move (or polling) loses; see
/// [`crate::win_x_pin`], which answers each of Explorer's moves through a
/// WinEvent hook. Polling remains only as a fallback if the hook cannot be set.
pub fn open_win_x_at_edge(anchor: (i32, i32), screen: RECT, edge: QuickSettingsEdge) {
    /// Clears the "opening" flag unless a newer opening owns it.
    struct OpeningWinXGuard(u64);
    impl OpeningWinXGuard {
        fn release(&self) {
            if crate::win_x_pin::is_current(self.0) {
                OPENING_WIN_X.store(false, Ordering::Relaxed);
            }
        }
    }
    impl Drop for OpeningWinXGuard {
        fn drop(&mut self) {
            self.release();
        }
    }

    let existing: Vec<isize> = find_win_x_windows()
        .into_iter()
        .map(|h| h.0 as isize)
        .collect();
    let existing_fg = foreground_raw();
    let generation = crate::win_x_pin::next_generation();
    OPENING_WIN_X.store(true, Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("pixel-isla-win-x".into())
        .spawn(move || {
            let guard = OpeningWinXGuard(generation);
            let pinned = crate::win_x_pin::run(
                generation,
                existing.clone(),
                anchor,
                screen,
                edge,
                WIN_X_SEND_DELAY,
                || tap(&[VK_LWIN, VK_X]),
                || guard.release(),
            );
            if pinned {
                return;
            }
            std::thread::sleep(WIN_X_SEND_DELAY);
            tap(&[VK_LWIN, VK_X]);
            poll_and_position_flyout(
                "win_x",
                find_win_x_windows,
                existing,
                existing_fg,
                anchor,
                screen,
                edge,
                FlyoutAlign::Start,
            );
        });
    if spawned.is_err() {
        OPENING_WIN_X.store(false, Ordering::Relaxed);
    }
}

fn inspect_win_x_hwnd(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    // SAFETY: Read-only Win32 metadata queries on `hwnd`.
    unsafe {
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || crate::tracker::is_cloaked(hwnd)
        {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if !is_win_x_size(width, height) {
            return false;
        }
        let mut class_buf = [0u16; 96];
        let clen = GetClassNameW(hwnd, &mut class_buf);
        if clen <= 0 {
            return false;
        }
        let class = String::from_utf16_lossy(&class_buf[..clen as usize]);
        if !is_win_x_class(&class) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let proc_name = process_basename(pid);
        is_win_x_candidate(&class, &proc_name, true, false, width, height)
    }
}

/// Finds visible, uncloaked Win+X popup windows via `FindWindowExW` (faster
/// than `EnumWindows` and sees immersive shell bands immediately).
pub(crate) fn find_win_x_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    // SAFETY: Read-only top-level window lookups across static class names.
    unsafe {
        for class in WIN_X_CLASSES_WIDE {
            let mut prev = None;
            while let Ok(hwnd) = FindWindowExW(None, prev, class, None) {
                if inspect_win_x_hwnd(hwnd) && !found.contains(&hwnd) {
                    found.push(hwnd);
                }
                prev = Some(hwnd);
            }
        }
        let fg = GetForegroundWindow();
        if inspect_win_x_hwnd(fg) && !found.contains(&fg) {
            found.push(fg);
        }
    }
    found
}

/// Opens the Windows 11 quick settings panel (network, volume, battery): Win+A.
pub fn open_quick_settings() {
    tap(&[VK_LWIN, VK_A]);
}

const QUICK_SETTINGS_HOLD: Duration = Duration::from_millis(1600);
const QUICK_SETTINGS_GAP: i32 = 8;
/// Aggressive poll interval during the initial show window so Win+X and shell
/// flyouts are moved before DWM presents them at Windows' default coordinates.
const FLYOUT_FAST_POLL: Duration = Duration::from_millis(2);
const FLYOUT_FAST_WINDOW: Duration = Duration::from_millis(400);
const QUICK_SETTINGS_POLL: Duration = Duration::from_millis(10);
/// Continuous time the flyout must stay at its target before we stop polling.
/// Windows 11 XAML animates flyouts over ~200-350 ms and may re-apply its
/// default position mid-animation.
const FLYOUT_STABLE_DURATION: Duration = Duration::from_millis(250);
const QUICK_SETTINGS_CLASS: &str = "ControlCenterWindow";
const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";

/// Screen edge where Pixel Isla's bar lives when anchoring Quick Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickSettingsEdge {
    Bottom,
    Left,
    Right,
}

/// How a repositioned flyout aligns along the bar's main axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlyoutAlign {
    /// Center the flyout on the anchor point.
    Center,
    /// Align the flyout's leading edge (left on Bottom bar, top on Left/Right bars) to the anchor (Win+X above Start).
    Start,
    /// Align the flyout's trailing edge (right on Bottom bar, bottom on Left/Right bars) to the anchor (Quick Settings / Notifications above bar's right end).
    End,
}

pub(crate) fn diag_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("PIXEL_ISLA_DIAG").is_some_and(|v| v == "1"))
}

/// Whether a window is a Windows 11 Quick Settings or Notification Center
/// flyout candidate across all Windows 11 builds (language-independent):
/// - 21H2–23H2: `ControlCenterWindow` (visible & uncloaked).
/// - 24H2+/26300+: `Windows.UI.Core.CoreWindow` or XAML popup/island window
///   hosted by `ShellHost.exe` or `ShellExperienceHost.exe` with flyout-like
///   dimensions (never 1×1 `DesktopWindowXamlSource`, never `WorkerW`/`IME`,
///   never Start/Search).
///
/// Pre-existing windows (such as an already-open Notification Center in any
/// Windows language) are excluded by `pick_new_flyout_window`.
#[must_use]
pub fn is_quick_settings_candidate(
    class: &str,
    process_name: &str,
    _title: &str,
    visible: bool,
    cloaked: bool,
    width: i32,
    height: i32,
) -> bool {
    if !visible || cloaked {
        return false;
    }
    if width < 150 || height < 150 {
        return false;
    }
    if class == QUICK_SETTINGS_CLASS {
        return true;
    }
    let proc_lower = process_name.to_ascii_lowercase();
    if !matches!(
        proc_lower.as_str(),
        "shellhost.exe" | "shellexperiencehost.exe"
    ) {
        return false;
    }
    if width > 1600 || height > 2400 {
        return false;
    }
    matches!(
        class,
        CORE_WINDOW_CLASS
            | "Xaml_WindowedPopupClass"
            | "XamlExplorerHostIslandWindow"
            | "XamlExplorerHostIslandWindow_WASDK"
            | "TopLevelWindowForOverflowXamlIsland"
    ) || class.contains("ControlCenter")
        || class.contains("Notification")
        || class.contains("Flyout")
}

/// Returns ONLY a newly appeared Quick Settings candidate that was NOT present
/// before `Win+A` was sent — never moves a pre-existing window.
#[must_use]
pub fn pick_new_quick_settings_window(candidates: &[isize], existing: &[isize]) -> Option<isize> {
    pick_new_flyout_window(candidates, existing, None, None)
}

/// Picks a newly appeared flyout candidate, or a reused flyout window that just
/// became the foreground window after the shortcut was sent.
#[must_use]
pub fn pick_new_flyout_window(
    candidates: &[isize],
    existing: &[isize],
    foreground: Option<isize>,
    existing_foreground: Option<isize>,
) -> Option<isize> {
    if let Some(new_hwnd) = candidates
        .iter()
        .copied()
        .find(|hwnd| !existing.contains(hwnd))
    {
        return Some(new_hwnd);
    }
    if let Some(fg) = foreground
        && Some(fg) != existing_foreground
        && candidates.contains(&fg)
    {
        return Some(fg);
    }
    None
}

/// Returns `true` when the flyout window is a full-height invisible column
/// (Windows 11 `ControlCenterWindow` and `Windows.UI.Core.CoreWindow`
/// Notification Center span the monitor height and draw their visible panel at
/// the bottom). Those columns must only be moved horizontally, preserving their
/// `y` coordinate and height.
fn is_full_height_column(vis_h: i32, screen: RECT) -> bool {
    let screen_h = (screen.bottom - screen.top).max(1);
    vis_h * 4 >= screen_h * 3
}

/// Computes the target `(left, top)` for `SetWindowPos` so the visible frame
/// (`visible_rect`) sits aligned to `anchor` beside the bar edge, clamped
/// inside `screen`. Accounts for invisible DWM shadow borders.
///
/// For full-height shell flyout columns (e.g. `ControlCenterWindow` 480×1380
/// and Notification Center 450×1440 on 2560×1440), only the horizontal position
/// changes so `win_rect.top` and height stay intact.
#[must_use]
pub fn compute_flyout_pos_for_edge(
    win_rect: RECT,
    visible_rect: RECT,
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
    align: FlyoutAlign,
) -> (i32, i32) {
    let vis_w = (visible_rect.right - visible_rect.left).max(1);
    let vis_h = (visible_rect.bottom - visible_rect.top).max(1);
    let pad_left = visible_rect.left - win_rect.left;
    let pad_top = visible_rect.top - win_rect.top;

    if is_full_height_column(vis_h, screen) {
        let target_vis_left = match edge {
            QuickSettingsEdge::Bottom => {
                let (anchor_x, _) = anchor;
                let raw_left = match align {
                    FlyoutAlign::Center => anchor_x - vis_w / 2,
                    FlyoutAlign::Start => anchor_x,
                    FlyoutAlign::End => anchor_x - vis_w,
                };
                raw_left.clamp(screen.left, (screen.right - vis_w).max(screen.left))
            }
            QuickSettingsEdge::Left => {
                let (bar_right_x, _) = anchor;
                (bar_right_x + QUICK_SETTINGS_GAP)
                    .min((screen.right - vis_w).max(screen.left))
                    .max(screen.left)
            }
            QuickSettingsEdge::Right => {
                let (bar_left_x, _) = anchor;
                (bar_left_x - vis_w - QUICK_SETTINGS_GAP)
                    .max(screen.left)
                    .min((screen.right - vis_w).max(screen.left))
            }
        };
        return (target_vis_left - pad_left, win_rect.top);
    }

    let (target_vis_left, target_vis_top) = match edge {
        QuickSettingsEdge::Bottom => {
            let (anchor_x, bar_top_y) = anchor;
            let raw_left = match align {
                FlyoutAlign::Center => anchor_x - vis_w / 2,
                FlyoutAlign::Start => anchor_x,
                FlyoutAlign::End => anchor_x - vis_w,
            };
            let left = raw_left.clamp(
                screen.left + QUICK_SETTINGS_GAP,
                (screen.right - QUICK_SETTINGS_GAP - vis_w).max(screen.left),
            );
            let top = (bar_top_y - vis_h - QUICK_SETTINGS_GAP).max(screen.top + QUICK_SETTINGS_GAP);
            (left, top)
        }
        QuickSettingsEdge::Left => {
            let (bar_right_x, anchor_y) = anchor;
            let left = (bar_right_x + QUICK_SETTINGS_GAP)
                .min((screen.right - QUICK_SETTINGS_GAP - vis_w).max(screen.left));
            let raw_top = match align {
                FlyoutAlign::Center => anchor_y - vis_h / 2,
                FlyoutAlign::Start => anchor_y,
                FlyoutAlign::End => anchor_y - vis_h,
            };
            let top = raw_top.clamp(
                screen.top + QUICK_SETTINGS_GAP,
                (screen.bottom - QUICK_SETTINGS_GAP - vis_h).max(screen.top),
            );
            (left, top)
        }
        QuickSettingsEdge::Right => {
            let (bar_left_x, anchor_y) = anchor;
            let left =
                (bar_left_x - vis_w - QUICK_SETTINGS_GAP).max(screen.left + QUICK_SETTINGS_GAP);
            let raw_top = match align {
                FlyoutAlign::Center => anchor_y - vis_h / 2,
                FlyoutAlign::Start => anchor_y,
                FlyoutAlign::End => anchor_y - vis_h,
            };
            let top = raw_top.clamp(
                screen.top + QUICK_SETTINGS_GAP,
                (screen.bottom - QUICK_SETTINGS_GAP - vis_h).max(screen.top),
            );
            (left, top)
        }
    };

    (target_vis_left - pad_left, target_vis_top - pad_top)
}

/// Computes the target `(left, top)` for `SetWindowPos` so the visible frame
/// (`visible_rect`) sits centered on `anchor` beside the bar edge, clamped
/// inside `screen`. Accounts for invisible DWM shadow borders.
#[must_use]
pub fn compute_quick_settings_pos_for_edge(
    win_rect: RECT,
    visible_rect: RECT,
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
) -> (i32, i32) {
    compute_flyout_pos_for_edge(
        win_rect,
        visible_rect,
        anchor,
        screen,
        edge,
        FlyoutAlign::Center,
    )
}

/// Computes the target `(left, top)` for a bottom bar (convenience wrapper).
#[must_use]
pub fn compute_quick_settings_pos(
    win_rect: RECT,
    visible_rect: RECT,
    anchor: (i32, i32),
    screen: RECT,
) -> (i32, i32) {
    compute_quick_settings_pos_for_edge(
        win_rect,
        visible_rect,
        anchor,
        screen,
        QuickSettingsEdge::Bottom,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    Moved {
        target: (i32, i32),
        swp_err: Option<i32>,
    },
    AtTarget,
    Unavailable,
}

#[derive(Clone, Debug)]
struct WindowSummary {
    hwnd: isize,
    class: String,
    process: String,
    title: String,
    rect: RECT,
}

fn describe_window(hwnd: HWND) -> WindowSummary {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW};
    let mut class_buf = [0u16; 96];
    let mut title_buf = [0u16; 128];
    let mut rect = RECT::default();
    let mut pid = 0u32;
    // SAFETY: Read-only window metadata queries on `hwnd`.
    let (class, title) = unsafe {
        let clen = GetClassNameW(hwnd, &mut class_buf);
        let tlen = GetWindowTextW(hwnd, &mut title_buf);
        let _ = GetWindowRect(hwnd, &mut rect);
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (
            String::from_utf16_lossy(&class_buf[..clen.max(0) as usize]),
            String::from_utf16_lossy(&title_buf[..tlen.max(0) as usize]),
        )
    };
    WindowSummary {
        hwnd: hwnd.0 as isize,
        class,
        process: process_basename(pid),
        title,
        rect,
    }
}

fn foreground_raw() -> Option<isize> {
    // SAFETY: Read-only query.
    let fg = unsafe { GetForegroundWindow() };
    (!fg.is_invalid()).then_some(fg.0 as isize)
}

/// Opens Windows 11 Quick Settings (`Win+A`) and repositions its flyout window
/// above `anchor` (`(center_x, bar_top_y)` in screen pixels) inside `screen`.
pub fn open_quick_settings_at(anchor: (i32, i32), screen: RECT) {
    open_quick_settings_at_edge(anchor, screen, QuickSettingsEdge::Bottom);
}

/// Opens Windows 11 Quick Settings (`Win+A`) and repositions ONLY the newly
/// spawned flyout window beside the given bar edge.
pub fn open_quick_settings_at_edge(anchor: (i32, i32), screen: RECT, edge: QuickSettingsEdge) {
    open_shell_flyout_at_edge(
        "quick_settings",
        &[VK_LWIN, VK_A],
        anchor,
        screen,
        edge,
        FlyoutAlign::End,
    );
}

/// Opens the notification center and calendar (`Win+N` on Windows 11, `Win+A`
/// on Windows 10) and repositions the flyout window beside the given bar edge.
pub fn open_notifications_at_edge(anchor: (i32, i32), screen: RECT, edge: QuickSettingsEdge) {
    let keys: &[VIRTUAL_KEY] = if crate::system::is_windows_11() {
        &[VK_LWIN, VK_N]
    } else {
        &[VK_LWIN, VK_A]
    };
    open_shell_flyout_at_edge(
        "notifications",
        keys,
        anchor,
        screen,
        edge,
        FlyoutAlign::End,
    );
}

fn open_shell_flyout_at_edge(
    label: &'static str,
    keys: &[VIRTUAL_KEY],
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
    align: FlyoutAlign,
) {
    let existing: Vec<isize> = find_quick_settings_windows()
        .into_iter()
        .map(|h| h.0 as isize)
        .collect();
    let existing_fg = foreground_raw();
    tap(keys);
    std::thread::spawn(move || {
        poll_and_position_flyout(
            label,
            find_quick_settings_windows,
            existing,
            existing_fg,
            anchor,
            screen,
            edge,
            align,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn poll_and_position_flyout(
    label: &'static str,
    find_windows: fn() -> Vec<HWND>,
    existing: Vec<isize>,
    existing_fg: Option<isize>,
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
    align: FlyoutAlign,
) {
    let diag = diag_enabled();
    let started = Instant::now();
    let until = started + QUICK_SETTINGS_HOLD;
    let mut stable_since: Option<Instant> = None;
    let mut tracked: Option<isize> = None;
    let mut move_attempts = 0_u32;
    let mut last_swp_err: Option<i32> = None;
    let mut last_target = (0, 0);

    while Instant::now() < until {
        let candidates: Vec<isize> = find_windows().into_iter().map(|h| h.0 as isize).collect();
        let fg = foreground_raw();
        let target_hwnd = tracked
            .filter(|h| candidates.contains(h))
            .or_else(|| pick_new_flyout_window(&candidates, &existing, fg, existing_fg));

        if let Some(raw) = target_hwnd {
            let first_match = tracked != Some(raw);
            tracked = Some(raw);
            let hwnd = HWND(raw as *mut _);
            match position_flyout(hwnd, anchor, screen, edge, align) {
                Placement::Moved { target, swp_err } => {
                    stable_since = None;
                    move_attempts += 1;
                    last_swp_err = swp_err;
                    last_target = target;
                    if diag && first_match {
                        let info = describe_window(hwnd);
                        crate::log::line(&format!(
                            "flyout[{label}]: encontrado en {}ms hwnd=0x{:X} proc={} class='{}' title='{}' target=({},{}) swp={:?}",
                            started.elapsed().as_millis(),
                            info.hwnd,
                            info.process,
                            info.class,
                            info.title,
                            target.0,
                            target.1,
                            swp_err
                        ));
                    }
                }
                Placement::AtTarget => {
                    if diag && first_match {
                        let info = describe_window(hwnd);
                        crate::log::line(&format!(
                            "flyout[{label}]: ya en destino en {}ms hwnd=0x{:X} proc={} class='{}' title='{}'",
                            started.elapsed().as_millis(),
                            info.hwnd,
                            info.process,
                            info.class,
                            info.title
                        ));
                    }
                    let since = *stable_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= FLYOUT_STABLE_DURATION {
                        break;
                    }
                }
                Placement::Unavailable => {}
            }
        }
        let poll = if started.elapsed() < FLYOUT_FAST_WINDOW {
            FLYOUT_FAST_POLL
        } else {
            QUICK_SETTINGS_POLL
        };
        std::thread::sleep(poll);
    }

    if diag {
        if let Some(raw) = tracked {
            let info = describe_window(HWND(raw as *mut _));
            let settled = stable_since.is_some_and(|s| s.elapsed() >= FLYOUT_STABLE_DURATION);
            crate::log::line(&format!(
                "flyout[{label}]: fin hwnd=0x{:X} proc={} class='{}' settled={} moves={} swp_err={:?} target=({},{}) rect=({},{},{},{})",
                info.hwnd,
                info.process,
                info.class,
                settled,
                move_attempts,
                last_swp_err,
                last_target.0,
                last_target.1,
                info.rect.left,
                info.rect.top,
                info.rect.right,
                info.rect.bottom
            ));
        } else {
            let fg_desc = foreground_raw()
                .map(|raw| {
                    let info = describe_window(HWND(raw as *mut _));
                    format!(
                        "fg=0x{:X} proc={} class='{}' title='{}' rect=({},{},{},{})",
                        info.hwnd,
                        info.process,
                        info.class,
                        info.title,
                        info.rect.left,
                        info.rect.top,
                        info.rect.right,
                        info.rect.bottom
                    )
                })
                .unwrap_or_else(|| "fg=none".to_owned());
            crate::log::line(&format!(
                "flyout[{label}]: no encontrado en {}ms ({fg_desc})",
                QUICK_SETTINGS_HOLD.as_millis()
            ));
        }
    }
}

pub(crate) fn process_basename(pid: u32) -> String {
    use windows::Win32::System::Threading::{PROCESS_NAME_FORMAT, QueryFullProcessImageNameW};
    // SAFETY: Read-only query on process handle; closed before returning.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if !ok || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().unwrap_or("").to_owned()
    }
}

fn inspect_quick_settings_hwnd(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW};
    // SAFETY: Read-only Win32 metadata queries on `hwnd`.
    unsafe {
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || crate::tracker::is_cloaked(hwnd)
        {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width < 150 || height < 150 {
            return false;
        }
        let mut class_buf = [0u16; 96];
        let clen = GetClassNameW(hwnd, &mut class_buf);
        if clen <= 0 {
            return false;
        }
        let class = String::from_utf16_lossy(&class_buf[..clen as usize]);
        let proc_name = if class == QUICK_SETTINGS_CLASS {
            String::new()
        } else {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            process_basename(pid)
        };
        let mut title_buf = [0u16; 128];
        let tlen = GetWindowTextW(hwnd, &mut title_buf);
        let title = String::from_utf16_lossy(&title_buf[..tlen.max(0) as usize]);
        is_quick_settings_candidate(&class, &proc_name, &title, true, false, width, height)
    }
}

/// Finds visible, uncloaked Windows 11 Quick Settings and Notification Center
/// windows using `FindWindowExW` (plus `GetForegroundWindow`), because
/// `EnumWindows` skips immersive Z-order bands (`ZBID_IMMERSIVE_*`) where
/// `ControlCenterWindow` (`ShellHost.exe`) and `Windows.UI.Core.CoreWindow`
/// (`ShellExperienceHost.exe`) live.
fn find_quick_settings_windows() -> Vec<HWND> {
    const CLASSES: [PCWSTR; 3] = [
        w!("ControlCenterWindow"),
        w!("Windows.UI.Core.CoreWindow"),
        w!("Xaml_WindowedPopupClass"),
    ];
    let mut found = Vec::new();
    // SAFETY: Read-only top-level window lookups across static class names.
    unsafe {
        for class in CLASSES {
            let mut prev = None;
            while let Ok(hwnd) = FindWindowExW(None, prev, class, None) {
                if inspect_quick_settings_hwnd(hwnd) && !found.contains(&hwnd) {
                    found.push(hwnd);
                }
                prev = Some(hwnd);
            }
        }
        let fg = GetForegroundWindow();
        if inspect_quick_settings_hwnd(fg) && !found.contains(&fg) {
            found.push(fg);
        }
    }
    found
}

pub(crate) fn position_flyout(
    flyout: HWND,
    anchor: (i32, i32),
    screen: RECT,
    edge: QuickSettingsEdge,
    align: FlyoutAlign,
) -> Placement {
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    let mut win_rect = RECT::default();
    // SAFETY: `win_rect` is a valid out-parameter.
    if unsafe { GetWindowRect(flyout, &mut win_rect) }.is_err() {
        return Placement::Unavailable;
    }
    let width = win_rect.right - win_rect.left;
    let height = win_rect.bottom - win_rect.top;
    if width <= 0 || height <= 0 {
        return Placement::Unavailable;
    }
    let mut vis_rect = win_rect;
    // SAFETY: Querying DWM extended frame bounds into a valid RECT.
    unsafe {
        let _ = DwmGetWindowAttribute(
            flyout,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut vis_rect).cast(),
            size_of::<RECT>() as u32,
        );
    }
    if vis_rect.right <= vis_rect.left || vis_rect.bottom <= vis_rect.top {
        vis_rect = win_rect;
    }
    let (left, top) = compute_flyout_pos_for_edge(win_rect, vis_rect, anchor, screen, edge, align);
    if (win_rect.left - left).abs() <= 1 && (win_rect.top - top).abs() <= 1 {
        return Placement::AtTarget;
    }
    // Skip if the target process is hung so we never block the Win+X/flyout
    // worker thread (and `OPENING_WIN_X` is always released on time).
    // SAFETY: `WM_NULL` is a no-op liveness probe with a 50 ms abort-if-hung bound.
    let alive = unsafe {
        SendMessageTimeoutW(
            flyout,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            50,
            None,
        )
        .0 != 0
    };
    if !alive {
        return Placement::Unavailable;
    }
    // SAFETY: Moves the flyout window asynchronously without changing size,
    // z-order or focus, so a hung Explorer/ShellHost cannot stall this thread.
    let swp_err = unsafe {
        SetWindowPos(
            flyout,
            None,
            left,
            top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    }
    .err()
    .map(|e| e.code().0);
    Placement::Moved {
        target: (left, top),
        swp_err,
    }
}

/// Opens the notification center and calendar: Win+N on Windows 11. Windows
/// 10 keeps notifications in the Action Center, which is Win+A there.
pub fn open_notifications() {
    if crate::system::is_windows_11() {
        tap(&[VK_LWIN, VK_N]);
    } else {
        tap(&[VK_LWIN, VK_A]);
    }
}

/// Windows Search, as the taskbar's search button: Win+S.
pub fn open_search() {
    tap(&[VK_LWIN, VK_S]);
}

/// Task View (open windows and virtual desktops): Win+Tab.
pub fn open_task_view() {
    tap(&[VK_LWIN, VK_TAB]);
}

/// The Widgets board: Win+W.
pub fn open_widgets() {
    tap(&[VK_LWIN, VK_W]);
}

/// The sound output page of quick settings (Windows 11 22H2+): Win+Ctrl+V.
/// Windows 10 has no shortcut for its volume flyout, so it opens the sound
/// page of Settings instead.
pub fn open_sound() {
    if crate::system::is_windows_11() {
        tap(&[VK_LWIN, VK_LCONTROL, VK_V]);
    } else {
        let _ = open("ms-settings:sound");
    }
}

/// Opens the Windows Bluetooth settings page.
pub fn open_bluetooth() {
    let _ = open("ms-settings:bluetooth");
}

/// Power & battery in Settings (Power & sleep on Windows 10), as clicking the
/// battery on macOS shows its power options (issue #55).
pub fn open_power_settings() {
    let _ = open("ms-settings:powersleep");
}

/// The list of available networks, as the Wi-Fi icon shows it on macOS,
/// instead of all of quick settings (which the control center icon already
/// opens, issue #55). Falls back to quick settings if the URI is unavailable.
pub fn open_network_list() {
    if open("ms-availablenetworks:").is_err() {
        open_quick_settings();
    }
}

/// Shows the desktop, or brings the windows back: what the taskbar's corner
/// button does (Win+D).
pub fn show_desktop() {
    tap(&[VK_LWIN, VK_D]);
}

/// How long the taskbar takes to put the focus on its notification area.
const HIDDEN_ICONS_DELAY: Duration = Duration::from_millis(250);
/// How long Win+B may take to give the taskbar the focus at all; past it the
/// key that opens the flyout is not sent, since it would reach another app.
const HIDDEN_ICONS_FOCUS_WAIT: Duration = Duration::from_millis(800);
/// How long the flyout is kept under the arrow while Windows finishes
/// opening it (it may place it again during its animation).
const HIDDEN_ICONS_HOLD: Duration = Duration::from_millis(1200);
/// Space between the menu bar and the flyout, in physical pixels.
const HIDDEN_ICONS_GAP: i32 = 6;
/// The hidden-icons flyout: Windows 11, then Windows 10.
const OVERFLOW_CLASSES: [PCWSTR; 2] = [
    w!("TopLevelWindowForOverflowXamlIsland"),
    w!("NotifyIconOverflowWindow"),
];

/// The notification area's hidden icons, the taskbar's "^" button: Win+B
/// moves the focus to that button and Space opens it. Not Enter: the button
/// opens on Enter's key-down, the flyout then puts the focus on its first
/// icon, and Enter's key-up started that app (issue #52). Space opens it on
/// its key-up, once the key is over. The taskbar itself
/// stays invisible while Pixel Isla runs; only its flyout shows. Windows offers
/// no other way: the button is not exposed while the taskbar is hidden.
///
/// Windows opens the flyout at the bottom of the screen, above where the
/// taskbar would be, so it is then moved under the arrow that opened it:
/// `anchor` is the arrow's centre and the bottom of the menu bar.
///
/// A second click closes it, as with the taskbar's own button. Win+B with the
/// flyout open would instead move the focus, and the pointer, to its first
/// icon.
pub fn toggle_hidden_icons(anchor: (i32, i32)) {
    let was_open = OVERFLOW_OPEN_AT_PRESS.swap(false, Ordering::Relaxed);
    if let Some(flyout) = open_overflow() {
        // SAFETY: Focuses the flyout so that Escape reaches it and not the
        // app the user was working in.
        unsafe {
            if GetForegroundWindow() != flyout {
                bring_to_front(flyout);
            }
            if GetForegroundWindow() == flyout {
                tap(&[VK_ESCAPE]);
            }
        }
        return;
    }
    if was_open {
        // The press itself already dismissed it.
        return;
    }
    // Win+B gives the hidden taskbar the focus on purpose: the dock must
    // leave it there until Enter has opened the flyout.
    OPENING_HIDDEN_ICONS.store(true, Ordering::Relaxed);
    tap(&[VK_LWIN, VK_B]);
    let pressed = Instant::now();
    // The rest waits on its own short-lived thread so the dock never sleeps.
    std::thread::spawn(move || {
        // Space goes only to the taskbar: in any other window it would press
        // whatever has the focus there.
        // SAFETY: Read-only lookup of the foreground window.
        while !crate::taskbar::is_taskbar(unsafe { GetForegroundWindow() }) {
            if pressed.elapsed() >= HIDDEN_ICONS_FOCUS_WAIT {
                OPENING_HIDDEN_ICONS.store(false, Ordering::Relaxed);
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(HIDDEN_ICONS_DELAY.saturating_sub(pressed.elapsed()));
        tap(&[VK_SPACE]);
        let until = Instant::now() + HIDDEN_ICONS_HOLD;
        while Instant::now() < until {
            if let Some(flyout) = open_overflow() {
                keep_under(flyout, anchor);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        OPENING_HIDDEN_ICONS.store(false, Ordering::Relaxed);
    });
}

/// From Win+B until the hidden-icons flyout has had time to open.
static OPENING_HIDDEN_ICONS: AtomicBool = AtomicBool::new(false);

/// Whether the taskbar has the focus because Pixel Isla is opening its
/// hidden-icons flyout (see `toggle_hidden_icons`).
#[must_use]
pub fn opening_hidden_icons() -> bool {
    OPENING_HIDDEN_ICONS.load(Ordering::Relaxed)
}

/// Gives the focus to the first of `windows` (front to back) that is on
/// screen, or to the desktop when none is, as a click on it would.
pub fn focus_front_or_desktop(windows: &[isize]) {
    // SAFETY: Read-only checks and one focus request; they have no effect on
    // a window that is gone, or when Windows refuses the request.
    unsafe {
        let front = windows
            .iter()
            .map(|&raw| HWND(raw as *mut _))
            .find(|&hwnd| {
                IsWindowVisible(hwnd).as_bool()
                    && !IsIconic(hwnd).as_bool()
                    && !crate::tracker::is_cloaked(hwnd)
            })
            .unwrap_or_else(|| GetShellWindow());
        if !front.is_invalid() {
            bring_to_front(front);
        }
    }
}

/// Whether the hidden-icons flyout was open when the mouse button went down
/// on the menu bar: if that press dismissed it, the click must not reopen it.
static OVERFLOW_OPEN_AT_PRESS: AtomicBool = AtomicBool::new(false);

/// Call on mouse-button down over the menu bar, before its click.
pub fn note_menu_bar_press() {
    OVERFLOW_OPEN_AT_PRESS.store(open_overflow().is_some(), Ordering::Relaxed);
}

/// The hidden-icons flyout, if it is open.
fn open_overflow() -> Option<HWND> {
    OVERFLOW_CLASSES.iter().find_map(|&class| {
        // SAFETY: Read-only window lookups.
        unsafe {
            FindWindowW(class, None)
                .ok()
                .filter(|&window| IsWindowVisible(window).as_bool())
        }
    })
}

/// Moves `flyout` (keeping its size) so it hangs centred under `anchor`,
/// inside the primary monitor. Does nothing once it is there.
fn keep_under(flyout: HWND, (center, top): (i32, i32)) {
    let Some(monitor) = crate::system::primary_monitor() else {
        return;
    };
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out parameter.
    if unsafe { GetWindowRect(flyout, &mut rect) }.is_err() {
        return;
    }
    let width = rect.right - rect.left;
    let screen = monitor.screen;
    let left = (center - width / 2).clamp(
        screen.left + HIDDEN_ICONS_GAP,
        (screen.right - HIDDEN_ICONS_GAP - width).max(screen.left),
    );
    let top = top + HIDDEN_ICONS_GAP;
    if (rect.left, rect.top) == (left, top) {
        return;
    }
    // SAFETY: Moves a window of the same user session; its size and
    // z-order stay as Windows set them.
    unsafe {
        let _ = SetWindowPos(
            flyout,
            None,
            left,
            top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

pub fn reveal(path: &str) -> Result<(), LaunchError> {
    shell_execute(
        w!("open"),
        "explorer.exe",
        Some(&format!("/select,\"{path}\"")),
    )
}

/// Asks the windows to close, as the close button does; each app can prompt
/// the user to save changes.
pub fn close(windows: &[isize]) {
    for &hwnd in windows {
        // SAFETY: Only a message is sent; if the window no longer exists, the call has no effect.
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Brings an app's windows to the foreground. `windows` is ordered from front
/// to back; the first window receives focus.
///
/// If all windows are minimized, restores only the first one, as macOS does.
pub fn activate(windows: &[isize]) {
    activate_with(windows, |front| {
        // SAFETY: The activation helper validates the handle before calling us.
        unsafe { bring_to_front(front) }
    });
}

fn activate_with(windows: &[isize], request_focus: impl FnOnce(HWND) -> bool) {
    let handles = || windows.iter().map(|&raw| HWND(raw as *mut _));
    // SAFETY: Requests targeting another process are queued, so its hung UI
    // cannot block the dock. Calls on a closed window fail without effect.
    unsafe {
        let valid = |hwnd: HWND| IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool();
        let Some(front) = handles()
            .find(|&hwnd| {
                valid(hwnd) && !IsIconic(hwnd).as_bool() && !crate::tracker::is_cloaked(hwnd)
            })
            .or_else(|| handles().find(|&hwnd| valid(hwnd) && !IsIconic(hwnd).as_bool()))
            .or_else(|| handles().find(|&hwnd| valid(hwnd)))
        else {
            return;
        };
        if IsIconic(front).as_bool() && !ShowWindowAsync(front, SW_RESTORE).as_bool() {
            // As in native Alt+Tab, this also restores elevated applications.
            SwitchToThisWindow(front, true);
        }
        // Restoration and focus are separate requests. A transient shell
        // flyout can reject activation, but must not leave the app minimized.
        if !request_focus(front) {
            return;
        }
        // Foreground activation is asynchronous across input queues. Wait
        // briefly for it to settle; never stack background peers on refusal.
        if SendMessageTimeoutW(
            front,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            None,
        )
        .0 == 0
        {
            return;
        }
        stack_group_behind(front, windows, || GetForegroundWindow());
    }
}

/// Requests focus once. A later user action, such as Alt+Tab, must win over
/// this request; synthetic mouse input must not force it back.
unsafe fn bring_to_front(hwnd: HWND) -> bool {
    // SAFETY: Calls on another window; they fail without effect if it is gone.
    unsafe { SetForegroundWindow(hwnd).as_bool() }
}

/// Stack peers beneath the confirmed foreground window, never above it.
/// This also keeps all peers behind the next app when native Alt+Tab wins.
fn stack_group_behind(front: HWND, windows: &[isize], foreground: impl Fn() -> HWND) {
    // SAFETY: Read-only checks and queued positioning of live top-level windows.
    unsafe {
        if foreground() != front || GetWindowLongW(front, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
        {
            return;
        }
        let mut previous = front;
        for &raw in windows {
            let hwnd = HWND(raw as *mut _);
            if foreground() != front {
                break;
            }
            if hwnd == front
                || !IsWindow(Some(hwnd)).as_bool()
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || crate::tracker::is_cloaked(hwnd)
                || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
            {
                continue;
            }
            if SetWindowPos(
                hwnd,
                Some(previous),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
            )
            .is_ok()
            {
                previous = hwnd;
            }
        }
    }
}

/// Minimizes an app's windows, as clicking the active app's taskbar button
/// does. Asynchronous, so an app that is not responding cannot block the dock.
pub fn minimize(windows: &[isize]) {
    for &raw in windows {
        let hwnd = HWND(raw as *mut _);
        // SAFETY: Calls on another window; they fail without effect if it is gone.
        unsafe {
            if IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && !crate::tracker::is_cloaked(hwnd)
            {
                let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
            }
        }
    }
}

/// Puts the PC into sleep/suspend (S3/Modern Standby) directly via
/// `SetSuspendState(false, false, false)` so Windows never hibernates instead.
pub fn suspend_pc() -> bool {
    use windows::Win32::System::Power::SetSuspendState;
    // SAFETY: Standard Win32 power API; bHibernate = false guarantees sleep, not hibernate.
    unsafe { SetSuspendState(false, false, false) }
}

/// Brings a popup window owned by this process to the foreground even when
/// triggered from a low-level hook (`AttachThreadInput` + `SetForegroundWindow`).
pub fn force_focus_window(hwnd_raw: isize) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    let hwnd = HWND(hwnd_raw as *mut _);
    // SAFETY: Temporarily attaches our input queue to the foreground thread so
    // `SetForegroundWindow` succeeds when opening OwnStart via the Win key.
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() {
            return true;
        }
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let ok = SetForegroundWindow(hwnd).as_bool();
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
        ok
    }
}

/// Enumerates all installed apps in `shell:AppsFolder` (including Microsoft Store /
/// UWP / MSIX apps such as Settings, Calculator, Photos, Terminal, WhatsApp, etc.).
/// Returns `(display_name, "shell:AppsFolder\\<AUMID>")` pairs.
#[must_use]
pub fn enumerate_apps_folder() -> Vec<(String, String)> {
    use windows::Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT,
            SHGetKnownFolderItem, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
        },
    };
    let mut out = Vec::new();
    // SAFETY: Initializes COM STA for this call, enumerates `FOLDERID_AppsFolder`,
    // frees each CoTaskMem string, and uninitializes COM if we initialized it.
    unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        if let Ok(folder) =
            SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            && let Ok(enumerator) =
                folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems)
        {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            while enumerator.Next(&mut batch, Some(&mut fetched)).is_ok() && fetched > 0 {
                if let Some(item) = batch[0].take() {
                    let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok().map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0.cast()));
                        s
                    });
                    let parsing = item
                        .GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                        .ok()
                        .map(|p| {
                            let s = p.to_string().unwrap_or_default();
                            CoTaskMemFree(Some(p.0.cast()));
                            s
                        });
                    if let (Some(name), Some(parsing)) = (name, parsing) {
                        let name = name.trim();
                        let parsing = parsing.trim();
                        if !name.is_empty() && !parsing.is_empty() {
                            out.push((name.to_owned(), format!(r"shell:AppsFolder\{parsing}")));
                        }
                    }
                }
                fetched = 0;
            }
        }
        if com_init {
            CoUninitialize();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_folder_enumerates_store_and_system_apps() {
        let apps = enumerate_apps_folder();
        assert!(
            !apps.is_empty(),
            "shell:AppsFolder must return installed apps"
        );
        assert!(
            apps.iter()
                .any(|(_, target)| target.starts_with(r"shell:AppsFolder\") && target.contains('!')),
            "expected at least one packaged Store/UWP AUMID in AppsFolder"
        );
    }

    #[test]
    fn pick_new_quick_settings_never_moves_preexisting_windows() {
        // If Notification Center (hwnd 10) was already open in any language,
        // and Win+A closed Quick Settings leaving only 10, nothing is moved.
        assert_eq!(pick_new_quick_settings_window(&[10], &[10]), None);
        // When Win+A opens Quick Settings (hwnd 20), only 20 is selected.
        assert_eq!(pick_new_quick_settings_window(&[10, 20], &[10]), Some(20));
    }

    #[test]
    fn quick_settings_candidate_is_language_independent_and_rejects_non_flyouts() {
        // Windows 11 24H2 Quick Settings in any language (Portuguese, Chinese, etc.)
        assert!(is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "ShellHost.exe",
            "Configurações rápidas",
            true,
            false,
            450,
            520,
        ));
        // Windows 11 21H2-23H2: ControlCenterWindow
        assert!(is_quick_settings_candidate(
            "ControlCenterWindow",
            "ShellExperienceHost.exe",
            "快速设置",
            true,
            false,
            450,
            520,
        ));
        // Reject hidden 1x1 DesktopWindowXamlSource
        assert!(!is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "ShellHost.exe",
            "DesktopWindowXamlSource",
            true,
            false,
            1,
            1,
        ));
        // Reject cloaked or invisible windows
        assert!(!is_quick_settings_candidate(
            "ControlCenterWindow",
            "ShellExperienceHost.exe",
            "Quick settings",
            true,
            true,
            450,
            520,
        ));
        // Reject Start menu and Search
        assert!(!is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "StartMenuExperienceHost.exe",
            "Inicio",
            true,
            false,
            600,
            700,
        ));
        assert!(!is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "SearchHost.exe",
            "Buscar",
            true,
            false,
            600,
            700,
        ));
        // Tall Notification Center + Calendar on 1440p at 125% DPI
        assert!(is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "ShellExperienceHost.exe",
            "Centro de notificaciones",
            true,
            false,
            450,
            1380,
        ));
        // Windows 11 26300 ShellHost XAML popup / flyout-sized DesktopWindowXamlSource
        assert!(is_quick_settings_candidate(
            "Xaml_WindowedPopupClass",
            "ShellHost.exe",
            "PopupHost",
            true,
            false,
            450,
            560,
        ));
        assert!(is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "ShellHost.exe",
            "DesktopWindowXamlSource",
            true,
            false,
            450,
            560,
        ));
        // Reject ShellHost helper windows
        assert!(!is_quick_settings_candidate(
            "WorkerW",
            "ShellHost.exe",
            "",
            true,
            false,
            450,
            560,
        ));
    }

    #[test]
    fn pick_new_flyout_handles_reused_foreground_window() {
        // Pre-existing window that stayed in background is not picked.
        assert_eq!(
            pick_new_flyout_window(&[10], &[10], Some(99), Some(99)),
            None
        );
        // Pre-existing window that was already foreground before shortcut is not picked.
        assert_eq!(
            pick_new_flyout_window(&[10], &[10], Some(10), Some(10)),
            None
        );
        // Reused HWND that newly became foreground IS picked.
        assert_eq!(
            pick_new_flyout_window(&[10], &[10], Some(10), Some(99)),
            Some(10)
        );
    }

    #[test]
    fn compute_flyout_pos_supports_start_alignment_and_negative_monitor_coords() {
        let secondary = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let win_rect = RECT {
            left: 0,
            top: 0,
            right: 300,
            bottom: 600,
        };
        // Bottom bar on secondary monitor: anchor bottom-left above Start at x=-1500, bar_top=1016
        assert_eq!(
            compute_flyout_pos_for_edge(
                win_rect,
                win_rect,
                (-1500, 1016),
                secondary,
                QuickSettingsEdge::Bottom,
                FlyoutAlign::Start,
            ),
            (-1500, 408)
        );
    }

    #[test]
    fn full_height_quick_settings_and_notifications_move_horizontally_only() {
        let primary = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        // Live Windows 11 26300 @ 125%: ControlCenterWindow (ShellHost.exe) 480x1380
        let quick_settings = RECT {
            left: 2080,
            top: 0,
            right: 2560,
            bottom: 1380,
        };
        assert!(is_quick_settings_candidate(
            "ControlCenterWindow",
            "ShellHost.exe",
            "Configuración rápida",
            true,
            false,
            quick_settings.right - quick_settings.left,
            quick_settings.bottom - quick_settings.top,
        ));
        assert_eq!(
            compute_flyout_pos_for_edge(
                quick_settings,
                quick_settings,
                (1900, 1372),
                primary,
                QuickSettingsEdge::Bottom,
                FlyoutAlign::End,
            ),
            (1420, 0)
        );

        // Live Windows 11 26300 @ 125%: Windows.UI.Core.CoreWindow (ShellExperienceHost.exe) 450x1440
        let notifications = RECT {
            left: 2110,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        assert!(is_quick_settings_candidate(
            "Windows.UI.Core.CoreWindow",
            "ShellExperienceHost.exe",
            "Centro de notificaciones",
            true,
            false,
            notifications.right - notifications.left,
            notifications.bottom - notifications.top,
        ));
        assert_eq!(
            compute_flyout_pos_for_edge(
                notifications,
                notifications,
                (1900, 1372),
                primary,
                QuickSettingsEdge::Bottom,
                FlyoutAlign::End,
            ),
            (1450, 0)
        );

        // Clamping inside negative-coordinate secondary monitor keeps y=0
        let secondary = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let sec_column = RECT {
            left: -480,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(
            compute_flyout_pos_for_edge(
                sec_column,
                sec_column,
                (-1700, 1016),
                secondary,
                QuickSettingsEdge::Bottom,
                FlyoutAlign::End,
            ),
            (-1920, 0)
        );
    }

    #[test]
    fn win_x_candidate_matches_explorer_popup_and_rejects_tooltips() {
        // Real Windows 11 26300 Win+X popup window
        assert!(is_win_x_candidate(
            "Xaml_WindowedPopupClass",
            "explorer.exe",
            true,
            false,
            296,
            721,
        ));
        // Classic / Windows 10 Win+X menu
        assert!(is_win_x_candidate(
            "#32768",
            "explorer.exe",
            true,
            false,
            240,
            560,
        ));
        // Reject tiny taskbar tooltip of the same Xaml_WindowedPopupClass
        assert!(!is_win_x_candidate(
            "Xaml_WindowedPopupClass",
            "explorer.exe",
            true,
            false,
            58,
            42,
        ));
        // Reject non-explorer popups and hidden/cloaked windows
        assert!(!is_win_x_candidate(
            "Xaml_WindowedPopupClass",
            "ShellHost.exe",
            true,
            false,
            296,
            721,
        ));
        assert!(!is_win_x_candidate(
            "Xaml_WindowedPopupClass",
            "explorer.exe",
            false,
            false,
            296,
            721,
        ));
    }

    #[test]
    fn compute_quick_settings_pos_handles_bottom_left_and_right_bars() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        let win_rect = RECT {
            left: 2070,
            top: 850,
            right: 2550,
            bottom: 1370,
        };
        let vis_rect = RECT {
            left: 2080,
            top: 860,
            right: 2540,
            bottom: 1360,
        };
        // Bottom bar: visible size 460x500, anchor=(1550, 1372)
        assert_eq!(
            compute_quick_settings_pos(win_rect, vis_rect, (1550, 1372), screen),
            (1310, 854)
        );
        // Left bar: bar right edge at x=64, center_y=900 -> opens to the right of bar
        let (left_l, top_l) = compute_quick_settings_pos_for_edge(
            win_rect,
            vis_rect,
            (64, 900),
            screen,
            QuickSettingsEdge::Left,
        );
        assert_eq!((left_l, top_l), (62, 640));
        // Right bar: bar left edge at x=2496, center_y=900 -> opens to the left of bar
        let (left_r, top_r) = compute_quick_settings_pos_for_edge(
            win_rect,
            vis_rect,
            (2496, 900),
            screen,
            QuickSettingsEdge::Right,
        );
        assert_eq!((left_r, top_r), (2018, 640));
    }
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, EnumWindows, HWND_TOP, HWND_TOPMOST, SW_SHOWNOACTIVATE,
            ShowWindow, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
        },
        core::BOOL,
    };

    struct Desktop {
        windows: Vec<HWND>,
    }

    impl Desktop {
        fn new() -> windows::core::Result<Self> {
            let mut desktop = Self {
                windows: Vec::new(),
            };
            // Only test-owned windows are moved or activated. The third covers
            // both side-by-side peers, like a maximized browser.
            for (index, (x, width)) in [(40, 240), (280, 240), (40, 480)].into_iter().enumerate() {
                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_TOOLWINDOW,
                        w!("STATIC"),
                        &HSTRING::from(format!("Pixel Isla stacking test {index}")),
                        WS_OVERLAPPEDWINDOW,
                        x,
                        40,
                        width,
                        240,
                        None,
                        None,
                        None,
                        None,
                    )?
                };
                desktop.windows.push(hwnd);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            Ok(desktop)
        }

        fn order(&self) -> windows::core::Result<Vec<isize>> {
            unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
                // SAFETY: The vector outlives the synchronous enumeration.
                unsafe {
                    (*(data.0 as *mut Vec<isize>)).push(hwnd.0 as isize);
                }
                true.into()
            }
            let mut order: Vec<isize> = Vec::new();
            unsafe {
                EnumWindows(Some(collect), LPARAM(&raw mut order as isize))?;
            }
            order.retain(|raw| self.windows.iter().any(|hwnd| hwnd.0 as isize == *raw));
            Ok(order)
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            unsafe {
                for &hwnd in &self.windows {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a Windows desktop; cloaks only a test-owned window without taking focus"]
    fn native_workspace_activation_prefers_visible_peers_and_preserves_background_cloaks()
    -> windows::core::Result<()> {
        use std::cell::Cell;
        use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};

        let desktop = Desktop::new()?;
        let [cloaked, visible, _] = desktop.windows[..] else {
            unreachable!("three test windows");
        };
        let cloak = windows::core::BOOL::from(true);
        // SAFETY: Only the fixture's own window is cloaked, never user apps.
        unsafe {
            DwmSetWindowAttribute(
                cloaked,
                DWMWA_CLOAK,
                (&raw const cloak).cast(),
                size_of::<windows::core::BOOL>() as u32,
            )?;
        }
        assert!(crate::tracker::is_cloaked(cloaked));
        let group = [cloaked.0 as isize, visible.0 as isize];
        let selected = Cell::new(HWND::default());
        activate_with(&group, |target| {
            selected.set(target);
            false // Record the request without changing the user's foreground.
        });
        assert_eq!(selected.get(), visible);
        activate_with(&group[..1], |target| {
            selected.set(target);
            false
        });
        assert_eq!(
            selected.get(),
            cloaked,
            "a remote-only window remains activatable"
        );
        let before = desktop.order()?;
        stack_group_behind(visible, &group, || visible);
        assert_eq!(desktop.order()?, before, "do not reposition a cloaked peer");
        minimize(&group[..1]);
        assert!(!unsafe { IsIconic(cloaked) }.as_bool());
        assert!(crate::tracker::is_cloaked(cloaked));
        Ok(())
    }

    #[test]
    #[ignore = "Requires a Windows desktop; briefly restores only a test-owned window"]
    fn native_minimized_window_restores_even_when_the_focus_request_is_refused()
    -> windows::core::Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_SHOWMINNOACTIVE,
        };
        let desktop = Desktop::new()?;
        let target = desktop.windows[0];
        // SAFETY: Minimize only a window this fixture owns without activating it.
        unsafe {
            let _ = ShowWindow(target, SW_SHOWMINNOACTIVE);
        }
        assert!(unsafe { IsIconic(target) }.as_bool());
        activate_with(&[target.0 as isize], |_| false);
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut message = MSG::default();
        // SAFETY: Drain this test thread's queue so asynchronous restoration
        // can complete. All windows are destroyed by the fixture afterwards.
        while unsafe { IsIconic(target) }.as_bool() && Instant::now() < deadline {
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            std::thread::yield_now();
        }
        assert!(!unsafe { IsIconic(target) }.as_bool());
        Ok(())
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop; positions only test-owned windows"]
    fn native_group_should_not_restack_after_foreground_changes() -> windows::core::Result<()> {
        let desktop = Desktop::new()?;
        let [left, right, cover] = desktop.windows[..] else {
            unreachable!("three test windows");
        };
        let group = [right.0 as isize, left.0 as isize];
        // Inject the foreground identity to exercise the real native stacking
        // without fighting the foreground lock or interrupting the user's app.
        unsafe {
            SetWindowPos(
                right,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )?;
        }
        stack_group_behind(right, &group, || right);
        assert_eq!(
            desktop.order()?,
            [right.0 as isize, left.0 as isize, cover.0 as isize]
        );
        // The next app's position must cover both side-by-side peers.
        unsafe {
            SetWindowPos(
                cover,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )?;
        }
        let order = desktop.order()?;
        assert_eq!(order[0], cover.0 as isize);
        // A stale activation must not restack the old group over the browser.
        stack_group_behind(right, &group, || cover);
        assert_eq!(desktop.order()?, order);
        // An app's explicit always-on-top choice must not spread to peers.
        unsafe {
            SetWindowPos(
                left,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )?;
        }
        stack_group_behind(left, &[left.0 as isize, right.0 as isize], || left);
        assert_eq!(
            unsafe { GetWindowLongW(right, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0,
            0
        );
        Ok(())
    }

    #[test]
    fn store_app_aumid_extracts_packaged_app_ids_and_rejects_classic_paths() {
        assert_eq!(
            store_app_aumid(r"shell:AppsFolder\Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
            Some("Microsoft.Windows.Photos_8wekyb3d8bbwe!App")
        );
        assert_eq!(
            store_app_aumid(r"SHELL:APPSFOLDER\SpotifyAB.SpotifyMusic!Spotify"),
            Some("SpotifyAB.SpotifyMusic!Spotify")
        );
        assert_eq!(
            store_app_aumid("Microsoft.WindowsStore_8wekyb3d8bbwe!App"),
            Some("Microsoft.WindowsStore_8wekyb3d8bbwe!App")
        );
        assert_eq!(store_app_aumid(r"C:\Windows\System32\notepad.exe"), None);
        assert_eq!(store_app_aumid("notepad.exe"), None);
        assert_eq!(store_app_aumid("aplicación-añeja"), None);
        assert_eq!(store_app_aumid("0123456789abcdefñandú"), None);
        assert_eq!(store_app_aumid("shell:AppsFolder\\"), None);
        assert_eq!(store_app_aumid(""), None);
    }

    #[test]
    fn open_with_store_app_rejects_empty_inputs_without_logging_file_names() {
        let secret_file = r"C:\Users\secret\top-secret-file.png".to_owned();
        let Err(err) = open_with_store_app("", std::slice::from_ref(&secret_file)) else {
            panic!("empty aumid must fail");
        };
        assert!(!err.to_string().contains("top-secret-file.png"));
        let Err(err) = open_with_store_app("Microsoft.Windows.Photos_8wekyb3d8bbwe!App", &[])
        else {
            panic!("empty files must fail");
        };
        assert!(!err.to_string().contains("top-secret-file.png"));
    }
}
