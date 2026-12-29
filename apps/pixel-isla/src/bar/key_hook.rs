//! Low-level keyboard hook (`WH_KEYBOARD_LL`) for:
//! 1. `Win+1..Win+9, Win+0` (Explorer reserves these against `RegisterHotKey`).
//! 2. Solo `Win` key tap to toggle OwnStart without breaking any `Win+<key>`
//!    system shortcut (`Win+E`, `Win+D`, `Win+R`, `Win+L`, `Win+Shift+S`,
//!    `Win+Tab`, `Win+X`, `Win+A`, `Win+N`, etc.).
//!
//! Safety:
//! - Ignores injected events (`LLKHF_INJECTED`) so our own `SendInput` calls
//!   never recurse. Only with `PIXEL_ISLA_TECLAS_SIMULADAS=1` at startup (a test
//!   mode) the keys injected by other programs count as real ones; ours, which
//!   carry [`OWN_INPUT_TAG`], are ignored in both modes.
//! - Always passes `Win` key-down and key-up through to Windows (injecting a
//!   harmless unassigned mask key `0xE8` before `Win`-up when suppressing
//!   Windows' native Start menu) so the Windows key can NEVER get stuck.
//! - Automatically unhooked in `Drop`, on `shutdown()`, on emergency disable,
//!   and by the OS if the process terminates unexpectedly.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use pixel_core::alt_tab_keys::{AltTabAction, AltTabCommand, AltTabKeys, Held};
use pixel_shell::own_input::OWN_INPUT_TAG;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
            VK_SHIFT,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, PM_NOREMOVE,
            PeekMessageW, PostMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW,
            UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
            WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
        },
    },
};

pub const MSG_HOOK_WIN_NUMBER: u32 = WM_APP + 44;
/// The Windows key alone; `wparam` is 1 when the own Start was open at Win-down.
pub const MSG_HOOK_TOGGLE_START: u32 = WM_APP + 45;
/// The own Alt+Tab asks the interface thread for something; `wparam` is [`alt_tab_code`].
pub const MSG_HOOK_ALT_TAB: u32 = WM_APP + 32;
const MSG_HOOK_REINSTALL: u32 = WM_APP + 1;

/// Unassigned virtual key code used solely as a no-op mask key so Windows sees
/// a non-Win key event between Win-down and Win-up and does not open native
/// Start, while still cleanly releasing the Win key state.
const VK_MASK_NOOP: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// Environment variable that turns on the test mode for simulated keys.
const SIMULATED_KEYS_ENV: &str = "PIXEL_ISLA_TECLAS_SIMULADAS";

/// Whether the variable's value turns the test mode on: only exactly `1`.
#[must_use]
pub fn simulated_keys_requested(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// Read once, at the first hook installation, so it cannot change mid-run.
fn simulated_keys_mode() -> bool {
    static MODE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let on = simulated_keys_requested(std::env::var_os(SIMULATED_KEYS_ENV).as_deref());
        if on {
            pixel_shell::log::line(
                "teclas: modo de prueba activo, las teclas simuladas por otros programas cuentan como reales",
            );
        }
        on
    })
}

/// Whether the hook must let a key event through untouched because it was
/// injected. Normally every injected event is; in the test mode only our own
/// (tagged with [`OWN_INPUT_TAG`] in `dwExtraInfo`) are, and the ones other
/// programs inject are handled like real keys.
#[must_use]
pub const fn ignore_as_injected(injected: bool, extra_info: usize, simulated_keys: bool) -> bool {
    injected && (!simulated_keys || extra_info == OWN_INPUT_TAG)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Pass the event untouched to Windows / other apps.
    Pass,
    /// Swallow the digit key, mask Win-up, and trigger `Win+number` for `slot` (`0..=9`).
    SwallowWinNumber(usize),
    /// Pass Win-up through after injecting the no-op mask key, and toggle OwnStart.
    MaskAndToggleStart,
    /// Pass Win-up through after injecting the no-op mask key (e.g. after `Win+1`).
    MaskOnly,
}

/// Whether a press of the Windows key belongs to Windows' own Start: over a game
/// or anything else in full screen, like Alt+Tab (ours throws a game out of
/// exclusive full screen, and fights for the focus with one that minimizes
/// itself), and the next press, which closes the Start opened that way.
#[must_use]
fn start_is_for_windows(
    over_game: bool,
    opened_over_game: bool,
    windows_start_in_front: impl FnOnce() -> bool,
) -> bool {
    over_game || (opened_over_game && windows_start_in_front())
}

/// Pure, unit-tested state machine for the Windows key hook.
#[derive(Clone, Copy, Debug, Default)]
pub struct WinKeyMachine {
    lwin_down: bool,
    rwin_down: bool,
    other_key_while_win: bool,
    suppress_native_start: bool,
    /// Virtual key of a digit currently held under Win (suppresses auto-repeat
    /// and ensures matching key-up is swallowed even if Win is released first).
    digit_down: Option<u32>,
}

impl WinKeyMachine {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    #[must_use]
    const fn any_win_down(&self) -> bool {
        self.lwin_down || self.rwin_down
    }

    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn on_key(
        &mut self,
        vk: u32,
        is_down: bool,
        injected: bool,
        other_modifiers_held: bool,
        win_physically_down: bool,
        own_start_enabled: bool,
        win_number_enabled: bool,
    ) -> KeyAction {
        if injected {
            return KeyAction::Pass;
        }
        let is_lwin = vk == u32::from(VK_LWIN.0);
        let is_rwin = vk == u32::from(VK_RWIN.0);
        if is_lwin || is_rwin {
            if is_down {
                let was_any = self.any_win_down();
                if is_lwin {
                    self.lwin_down = true;
                } else {
                    self.rwin_down = true;
                }
                if !was_any {
                    self.other_key_while_win = false;
                    self.suppress_native_start = false;
                    self.digit_down = None;
                }
                return KeyAction::Pass;
            }
            // Win key released.
            let was_any = self.any_win_down();
            if is_lwin {
                self.lwin_down = false;
            } else {
                self.rwin_down = false;
            }
            if self.any_win_down() {
                // The other Win key is still held.
                return KeyAction::Pass;
            }
            let was_solo = was_any && !self.other_key_while_win;
            let suppress = self.suppress_native_start;
            self.other_key_while_win = false;
            self.suppress_native_start = false;

            if suppress {
                return KeyAction::MaskOnly;
            }
            if was_solo && own_start_enabled && !other_modifiers_held {
                return KeyAction::MaskAndToggleStart;
            }
            return KeyAction::Pass;
        }

        // If a digit pressed under Win is released after Win was already released,
        // still swallow the orphan digit key-up so apps/games don't see an unmatched key-up.
        if self.digit_down == Some(vk) && !self.any_win_down() {
            self.digit_down = None;
            if !is_down {
                return KeyAction::SwallowWinNumber(usize::MAX);
            }
        }

        if !self.any_win_down() {
            return KeyAction::Pass;
        }

        // If Win was released on a secure desktop (Win+L, UAC, Ctrl+Alt+Del)
        // our LL hook never saw Win-up; trust the physical key state and reset.
        if !win_physically_down {
            self.reset();
            return KeyAction::Pass;
        }

        if let Some(slot) = digit_to_slot(vk)
            && win_number_enabled
            && !other_modifiers_held
        {
            self.other_key_while_win = true;
            self.suppress_native_start = true;
            if is_down {
                if self.digit_down == Some(vk) {
                    // Key auto-repeat while held: swallow without firing again.
                    return KeyAction::SwallowWinNumber(usize::MAX);
                }
                self.digit_down = Some(vk);
                return KeyAction::SwallowWinNumber(slot);
            }
            if self.digit_down == Some(vk) {
                self.digit_down = None;
            }
            // Swallow matching digit key-up as well so Explorer never sees it.
            return KeyAction::SwallowWinNumber(usize::MAX);
        }

        // Any other key pressed while Win is held (Win+E, Win+D, Win+R, Win+Shift+S...):
        // mark so releasing Win does NOT trigger OwnStart, and pass untouched!
        if is_down {
            self.other_key_while_win = true;
        }
        KeyAction::Pass
    }
}

#[must_use]
pub const fn is_win_key(vk: u32) -> bool {
    vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32
}

/// Everything the hook knew when it decided what to do with a Windows key event.
#[derive(Clone, Copy, Debug)]
pub struct WinKeyReport {
    pub vk: u32,
    pub is_down: bool,
    /// Windows marked the event as simulated.
    pub raw_injected: bool,
    /// It carries our own mark.
    pub ours: bool,
    /// The hook let it through as a simulated key, without looking further.
    pub ignored: bool,
    pub other_mods: bool,
    pub own_start: bool,
    pub machine_busy: bool,
    pub host_missing: bool,
    pub action: KeyAction,
}

/// One diagnostic line (`PIXEL_ISLA_DIAG=1`) per Windows key event: what was
/// seen, what the hook does with it and why.
#[must_use]
pub fn win_key_report(r: &WinKeyReport) -> String {
    let key = if r.vk == VK_RWIN.0 as u32 {
        "Win dcha"
    } else {
        "Win izda"
    };
    let way = if r.is_down { "baja" } else { "sube" };
    let source = match (r.raw_injected, r.ours) {
        (false, _) => "física",
        (true, true) => "simulada nuestra",
        (true, false) => "simulada por otro",
    };
    let (does, why) = if r.ignored {
        (
            "pasa a Windows sin tocar",
            "es una tecla simulada que el gancho ignora",
        )
    } else if r.machine_busy {
        (
            "pasa a Windows sin tocar",
            "el estado de teclas estaba ocupado",
        )
    } else {
        match (r.action, r.is_down) {
            (KeyAction::MaskAndToggleStart, _) if r.host_missing => (
                "pasa con tecla de máscara, sin aviso",
                "pulsación sola, pero no hay ventana a la que avisar",
            ),
            (KeyAction::MaskAndToggleStart, _) => (
                "pasa con tecla de máscara (Windows no abre su Inicio) y pide alternar el Inicio propio",
                "pulsación sola de Win",
            ),
            (KeyAction::MaskOnly, _) => (
                "pasa con tecla de máscara (Windows no abre su Inicio)",
                "se usó Win+número",
            ),
            (KeyAction::SwallowWinNumber(_), _) => ("tragada", "Win+número"),
            (KeyAction::Pass, true) => ("pasa a Windows", "Win baja siempre pasa"),
            (KeyAction::Pass, false) if !r.own_start => (
                "pasa a Windows SIN máscara (Windows puede abrir su Inicio)",
                "el Inicio propio está apagado para el gancho",
            ),
            (KeyAction::Pass, false) if r.other_mods => (
                "pasa a Windows SIN máscara",
                "había Ctrl, Alt o Mayús pulsada",
            ),
            (KeyAction::Pass, false) => (
                "pasa a Windows SIN máscara",
                "no fue una pulsación sola (otra tecla con Win, la otra Win sigue pulsada o no se vio bajar)",
            ),
        }
    };
    format!("tecla Win: {key} {way} ({source}) -> {does}; motivo: {why}")
}

/// Maps top-row ASCII digit virtual keys `'1'..'9'` → `0..=8`, `'0'` → `9`.
#[must_use]
pub const fn digit_to_slot(vk: u32) -> Option<usize> {
    match vk {
        0x31..=0x39 => Some((vk - 0x31) as usize),
        0x30 => Some(9),
        _ => None,
    }
}

static HOOK_HOST: AtomicIsize = AtomicIsize::new(0);
static HOOK_GEN: AtomicU64 = AtomicU64::new(0);
static OWN_START_FLAG: AtomicBool = AtomicBool::new(false);
static ALT_TAB_FLAG: AtomicBool = AtomicBool::new(false);
static ALT_MACHINE: Mutex<AltTabKeys> = Mutex::new(AltTabKeys::new_const());
static WIN_NUMBER_FLAG: AtomicBool = AtomicBool::new(false);
static SIMULATED_KEYS: AtomicBool = AtomicBool::new(false);
/// The window in front when the Windows key went down, and when (ms, 0 = none).
/// Windows moves the foreground to its own search host as soon as Win goes
/// down, so by the time the own Start opens the window the user was in is no
/// longer in front: this is how the Start knows where to give the focus back.
static WIN_DOWN_FRONT: AtomicIsize = AtomicIsize::new(0);
static WIN_DOWN_AT: AtomicU64 = AtomicU64::new(0);
/// Whether the own Start is open right now, kept up to date by the Start itself.
static START_OPEN: AtomicBool = AtomicBool::new(false);
/// Whether it was open when the Windows key of this press went down. If the
/// Start closes by itself before the key goes up (it lost the focus), a plain
/// toggle would open it again.
static START_OPEN_AT_WIN_DOWN: AtomicBool = AtomicBool::new(false);

/// The own Start says whether it is open (shown and not on its way out).
pub fn note_start_open(open: bool) {
    START_OPEN.store(open, Ordering::Release);
}

/// A window remembered at Win-down older than this is not used.
const WIN_DOWN_FRONT_MAX_AGE_MS: u64 = 1500;

/// Whether a window remembered `age_ms` ago at Win-down still counts.
#[must_use]
pub const fn win_down_front_is_fresh(remembered_at: u64, now: u64) -> bool {
    remembered_at != 0 && now.saturating_sub(remembered_at) <= WIN_DOWN_FRONT_MAX_AGE_MS
}

/// Discards any remembered foreground window from a previous Win-down (e.g.
/// when the press turned out to be `Win+D`/`Win+E`/`Win+1` or closed Start).
pub fn clear_front_before_win() {
    WIN_DOWN_AT.store(0, Ordering::Release);
    WIN_DOWN_FRONT.store(0, Ordering::Release);
}

/// Whether a key event should clear the foreground window remembered at Win-down.
#[must_use]
pub const fn should_clear_win_down_front(
    is_down: bool,
    injected: bool,
    is_win: bool,
    action: KeyAction,
) -> bool {
    !is_down && !injected && is_win && !matches!(action, KeyAction::MaskAndToggleStart)
}

/// The window that was in front when the Windows key of this press went down,
/// once (`0` when there is none or it is old).
pub fn take_front_before_win() -> isize {
    let at = WIN_DOWN_AT.swap(0, Ordering::AcqRel);
    let front = WIN_DOWN_FRONT.swap(0, Ordering::AcqRel);
    if win_down_front_is_fresh(at, now_ms()) {
        front
    } else {
        0
    }
}

/// The keys that make Windows allow a change of the window in front: Alt down
/// and up, with the mask key in between so no window takes it for a tap on its
/// menu bar. Windows lets any program bring a window forward once the user
/// presses Alt (documented under `LockSetForegroundWindow`); the own Start needs
/// it because Windows' search host holds the foreground after the Win key.
#[must_use]
fn alt_unlock_inputs() -> [INPUT; 4] {
    [
        key_input(VK_MENU, false),
        key_input(VK_MASK_NOOP, false),
        key_input(VK_MASK_NOOP, true),
        key_input(VK_MENU, true),
    ]
}

/// Sends [`alt_unlock_inputs`]. They carry our mark, so the hook ignores them.
pub fn unlock_foreground_with_alt() {
    let inputs = alt_unlock_inputs();
    // SAFETY: Stack array lives for the duration of SendInput.
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}
/// The current press of the Windows key is left to Windows' own Start.
static WIN_FOR_WINDOWS: AtomicBool = AtomicBool::new(false);
/// That press found a game in front.
static WIN_OVER_GAME: AtomicBool = AtomicBool::new(false);
/// Windows' Start was opened over a game: the next press may be to close it.
static WINDOWS_START_OPENED: AtomicBool = AtomicBool::new(false);
static MACHINE: Mutex<WinKeyMachine> = Mutex::new(WinKeyMachine {
    lwin_down: false,
    rwin_down: false,
    other_key_while_win: false,
    suppress_native_start: false,
    digit_down: None,
});

/// Resets the key state machines (called on `WTS_SESSION_LOCK` / `UNLOCK`).
pub fn reset_state() {
    if let Ok(mut m) = MACHINE.lock() {
        m.reset();
    }
    if let Ok(mut m) = ALT_MACHINE.lock() {
        m.reset();
    }
}

/// The interface closed the Alt+Tab switcher by itself (a click or a failure).
pub fn alt_tab_session_ended() {
    if let Ok(mut m) = ALT_MACHINE.lock() {
        m.session_ended();
    }
}

/// The switcher could not open, or must not: give Windows the Alt+Tab that was
/// swallowed, and the following Tabs while Alt stays down.
pub fn alt_tab_fall_back_to_windows() {
    if let Ok(mut m) = ALT_MACHINE.lock() {
        m.give_to_windows();
    }
    // Answered here: the heartbeat must not send it a second time.
    LAST_ALT_TAB.store(usize::MAX, Ordering::Release);
    alt_tab_fall_back_to_windows_raw(alt_is_held());
}

/// The keys that open Windows' switcher (the hook ignores them). With Alt still
/// down, a Tab is enough; if it was released meanwhile, a lone Tab would land in
/// the game, so the whole Alt+Tab is sent.
fn fall_back_inputs(alt_held: bool) -> Vec<INPUT> {
    let tab = VIRTUAL_KEY(0x09);
    let mut inputs = vec![key_input(tab, false), key_input(tab, true)];
    if !alt_held {
        inputs.insert(0, key_input(VK_MENU, false));
        inputs.push(key_input(VK_MENU, true));
    }
    inputs
}

fn alt_is_held() -> bool {
    // SAFETY: Reads the key state.
    unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) < 0 }
}

fn alt_tab_fall_back_to_windows_raw(alt_held: bool) {
    // SAFETY: The inputs outlive the call.
    unsafe {
        SendInput(&fall_back_inputs(alt_held), size_of::<INPUT>() as i32);
    }
}

/// Wire code of a command in the `wparam` of [`MSG_HOOK_ALT_TAB`].
#[must_use]
pub const fn alt_tab_code(command: AltTabCommand) -> usize {
    match command {
        AltTabCommand::Open { backwards: false } => 0,
        AltTabCommand::Open { backwards: true } => 1,
        AltTabCommand::Step(delta) if delta >= 0 => 2,
        AltTabCommand::Step(_) => 3,
        AltTabCommand::Cancel => 4,
        AltTabCommand::Commit => 5,
        AltTabCommand::CloseSelected => 6,
    }
}

#[must_use]
pub const fn alt_tab_command(code: usize) -> Option<AltTabCommand> {
    Some(match code {
        0 => AltTabCommand::Open { backwards: false },
        1 => AltTabCommand::Open { backwards: true },
        2 => AltTabCommand::Step(1),
        3 => AltTabCommand::Step(-1),
        4 => AltTabCommand::Cancel,
        5 => AltTabCommand::Commit,
        6 => AltTabCommand::CloseSelected,
        _ => return None,
    })
}

/// How long the interface may take to answer a command before the hook gives
/// the Alt+Tab back to Windows. Entering or leaving a full-screen game keeps it
/// busy for up to 420 ms (measured): late, but not stuck.
const HEARTBEAT_TIMEOUT_MS: u64 = 1000;

/// Heartbeat between the hook thread and the interface thread: every command
/// posted is counted, every command the interface handles is counted. If the
/// oldest unanswered command is too old, the interface is stuck.
///
/// One lock, held for a few instructions: with separate atomics, an answer
/// crossing a new command could leave it unwatched, or the switcher off for good.
pub struct Heartbeat(Mutex<Beat>);

struct Beat {
    unanswered: u64,
    /// Instant (ms) of the oldest unanswered command.
    pending_since: u64,
    /// The interface was found stuck: the hook lets everything through until
    /// the stale commands are drained.
    hung: bool,
}

impl Heartbeat {
    pub const fn new() -> Self {
        Self(Mutex::new(Beat {
            unanswered: 0,
            pending_since: 0,
            hung: false,
        }))
    }

    fn beat(&self) -> std::sync::MutexGuard<'_, Beat> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The hook is about to post a command at now ms.
    pub fn posting(&self, now: u64) {
        let mut beat = self.beat();
        if beat.unanswered == 0 {
            beat.pending_since = now;
        }
        beat.unanswered += 1;
    }

    /// The interface handled one command. Returns `true` when it is stale (it
    /// was posted before the hook gave up on the interface): it must not act.
    pub fn handled(&self) -> bool {
        let mut beat = self.beat();
        let stale = beat.hung;
        beat.unanswered = beat.unanswered.saturating_sub(1);
        if beat.unanswered == 0 {
            beat.hung = false;
        }
        stale
    }

    /// Whether the interface is stuck at now ms. Marks it so the first time.
    pub fn is_stuck(&self, now: u64) -> bool {
        let mut beat = self.beat();
        if beat.unanswered > 0 && now.saturating_sub(beat.pending_since) > HEARTBEAT_TIMEOUT_MS {
            beat.hung = true;
        }
        beat.hung
    }

    /// Stuck and already reported (the hook lets keys through).
    pub fn is_hung(&self) -> bool {
        self.beat().hung
    }
}

static HEARTBEAT: Heartbeat = Heartbeat::new();

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
        + 1
}

/// The interface calls this for every MSG_HOOK_ALT_TAB it receives. `true`
/// means the command is stale and must be ignored.
pub fn alt_tab_command_received() -> bool {
    HEARTBEAT.handled()
}

/// If the interface stopped answering while the own switcher was in use, the
/// hook gives the Alt+Tab back to Windows: one injected Tab (Alt is still down)
/// opens the native switcher, and the hook stops swallowing until the
/// interface answers again. Called with each key and from a timer.
fn check_heartbeat(alt_held: bool) -> bool {
    if HEARTBEAT.is_hung() {
        return true;
    }
    if !HEARTBEAT.is_stuck(now_ms()) {
        return false;
    }
    let was_open = ALT_MACHINE.lock().is_ok_and(|mut m| {
        let open = m.session_active();
        m.give_to_windows();
        open
    });
    // Alt already released, with the switch itself still waiting: a quick
    // Alt+Tab that was swallowed and would be lost.
    let unanswered_switch =
        LAST_ALT_TAB.swap(usize::MAX, Ordering::AcqRel) == alt_tab_code(AltTabCommand::Commit);
    pixel_shell::log::line("Alt+Tab: la interfaz no responde; vuelve el Alt+Tab de Windows");
    if was_open || unanswered_switch {
        alt_tab_fall_back_to_windows_raw(alt_held);
    }
    true
}

/// Code of the last command posted.
static LAST_ALT_TAB: AtomicUsize = AtomicUsize::new(usize::MAX);

fn post_alt_tab(command: AltTabCommand) {
    let host = HOOK_HOST.load(Ordering::Acquire);
    if host != 0 {
        LAST_ALT_TAB.store(alt_tab_code(command), Ordering::Release);
        HEARTBEAT.posting(now_ms());
        // SAFETY: Asynchronous notification to the coordinator window.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(host as *mut _)),
                MSG_HOOK_ALT_TAB,
                WPARAM(alt_tab_code(command)),
                LPARAM(0),
            );
        }
    }
}

/// Guard holding the live `WH_KEYBOARD_LL` hook on its own dedicated message-loop
/// thread (`pixel-isla-keyhook`) so UI stalls never delay system input or cause
/// Windows to silently drop the hook. Automatically uninstalled on `Drop`.
pub struct KeyboardHook {
    thread_id: u32,
    generation: u64,
    handle: Option<JoinHandle<()>>,
}

static HOOK_LOG_TX: std::sync::OnceLock<mpsc::SyncSender<WinKeyReport>> =
    std::sync::OnceLock::new();

/// Starts the off-hook diagnostic logger thread when `PIXEL_ISLA_DIAG=1` so
/// `ll_keyboard_proc` never formats strings, spawns threads, or touches disk.
fn ensure_hook_logger() {
    if !super::diag::enabled() || HOOK_LOG_TX.get().is_some() {
        return;
    }
    let (tx, rx) = mpsc::sync_channel::<WinKeyReport>(64);
    if HOOK_LOG_TX.set(tx).is_ok() {
        let _ = thread::Builder::new()
            .name("pixel-isla-keyhook-log".into())
            .spawn(move || {
                for report in rx {
                    pixel_shell::log::line(&win_key_report(&report));
                }
            });
    }
}

impl KeyboardHook {
    pub fn install(host: HWND, own_start: bool, win_number: bool, alt_tab: bool) -> Option<Self> {
        ensure_hook_logger();
        let generation = HOOK_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        OWN_START_FLAG.store(own_start, Ordering::Release);
        ALT_TAB_FLAG.store(alt_tab, Ordering::Release);
        WIN_NUMBER_FLAG.store(win_number, Ordering::Release);
        HOOK_HOST.store(host.0 as isize, Ordering::Release);
        SIMULATED_KEYS.store(simulated_keys_mode(), Ordering::Release);
        reset_state();

        let (tx, rx) = mpsc::sync_channel::<Option<u32>>(1);
        let handle = thread::Builder::new()
            .name("pixel-isla-keyhook".to_string())
            .spawn(move || {
                // Ensure this thread has a Win32 message queue before sharing its ID.
                let mut msg = MSG::default();
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                let tid = unsafe { GetCurrentThreadId() };
                let Some(mut hook) = install_ll_keyboard_hook() else {
                    let _ = tx.send(None);
                    return;
                };
                let _ = tx.send(Some(tid));

                // SAFETY: Dedicated message loop that only pumps WH_KEYBOARD_LL
                // callbacks and control messages (reinstall / WM_QUIT).
                // A timer on this thread checks the heartbeat even with no keys.
                unsafe {
                    SetTimer(None, 0, 100, None);
                }
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    if msg.message == WM_TIMER {
                        if ALT_TAB_FLAG.load(Ordering::Acquire) {
                            check_heartbeat(alt_is_held());
                        }
                    } else if msg.message == MSG_HOOK_REINSTALL {
                        unsafe {
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        if let Some(new_hook) = install_ll_keyboard_hook() {
                            hook = new_hook;
                        } else {
                            return;
                        }
                    }
                }
                unsafe {
                    let _ = UnhookWindowsHookEx(hook);
                }
            })
            .ok()?;

        match rx.recv().ok().flatten() {
            Some(thread_id) => Some(Self {
                thread_id,
                generation,
                handle: Some(handle),
            }),
            None => {
                let _ = handle.join();
                None
            }
        }
    }

    pub fn update_flags(&self, own_start: bool, win_number: bool, alt_tab: bool) {
        OWN_START_FLAG.store(own_start, Ordering::Release);
        ALT_TAB_FLAG.store(alt_tab, Ordering::Release);
        WIN_NUMBER_FLAG.store(win_number, Ordering::Release);
    }

    /// Asks the dedicated hook thread to unhook and reinstall `WH_KEYBOARD_LL`
    /// (recovers if Windows silently detached it, e.g. after sleep/session unlock).
    pub fn reinstall(&self) {
        reset_state();
        // SAFETY: Posts a private control message to our own hook thread.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, MSG_HOOK_REINSTALL, WPARAM(0), LPARAM(0));
        }
    }
}

fn install_ll_keyboard_hook() -> Option<HHOOK> {
    // SAFETY: Installs a low-level keyboard hook on the calling dedicated thread.
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(ll_keyboard_proc),
            Some(module.into()),
            0,
        )
        .ok()
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        if HOOK_GEN.load(Ordering::Acquire) == self.generation {
            HOOK_HOST.store(0, Ordering::Release);
            OWN_START_FLAG.store(false, Ordering::Release);
            WIN_NUMBER_FLAG.store(false, Ordering::Release);
            ALT_TAB_FLAG.store(false, Ordering::Release);
        }
        // SAFETY: Signals the dedicated hook thread to exit its message loop and unhook.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                dwExtraInfo: OWN_INPUT_TAG,
                ..Default::default()
            },
        },
    }
}

fn send_mask_key() {
    let inputs = [
        key_input(VK_MASK_NOOP, false),
        key_input(VK_MASK_NOOP, true),
    ];
    // SAFETY: Stack array lives for the duration of SendInput.
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn held_keys(vk: u32) -> Held {
    Held::read(vk, |key| {
        // SAFETY: Reads the physical key state.
        (unsafe { GetAsyncKeyState(key as i32) } as u16 & 0x8000) != 0
    })
}
/// Feeds the own Alt+Tab. `Some` when the event must not go further.
fn alt_tab_key(vk: u32, is_down: bool, injected: bool) -> Option<LRESULT> {
    let enabled = ALT_TAB_FLAG.load(Ordering::Acquire);
    let held = held_keys(vk);
    let is_alt = matches!(vk, 0x12 | 0xA4 | 0xA5);
    // `held` leaves out the Alt of this very event.
    let hung = check_heartbeat(held.alt || is_alt && is_down);
    let Ok(mut machine) = ALT_MACHINE.try_lock() else {
        return None;
    };
    if hung {
        // Windows' switcher until the interface answers. The machine still sees
        // every key, so what was swallowed stays paired with its release.
        machine.give_to_windows();
    }
    // A disabled switcher with nothing pending costs nothing.
    if !enabled && !machine.pending() && !injected && vk != 0x12 && vk != 0xA4 && vk != 0xA5 {
        return None;
    }
    let action = machine.on_key(vk, is_down, injected, held, enabled);
    drop(machine);
    match action {
        AltTabAction::Pass => None,
        AltTabAction::PassAndPost(command) => {
            post_alt_tab(command);
            None
        }
        AltTabAction::Swallow(command) => {
            if let Some(command) = command {
                post_alt_tab(command);
            }
            Some(LRESULT(1))
        }
        AltTabAction::Mask(command) => {
            send_mask_key();
            if let Some(command) = command {
                post_alt_tab(command);
            }
            None
        }
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        let is_down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
        let is_up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
        if is_down || is_up {
            // SAFETY: For WH_KEYBOARD_LL, `lparam` points to a valid KBDLLHOOKSTRUCT.
            let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let raw_injected = (info.flags.0 & LLKHF_INJECTED.0) != 0;
            let injected = ignore_as_injected(
                raw_injected,
                info.dwExtraInfo,
                SIMULATED_KEYS.load(Ordering::Acquire),
            );
            if let Some(result) = alt_tab_key(info.vkCode, is_down, injected) {
                return result;
            }
            let other_mods = unsafe {
                (GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0
                    || (GetAsyncKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0
                    || (GetAsyncKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0
            };
            let win_physically_down = unsafe {
                ((GetAsyncKeyState(i32::from(VK_LWIN.0)) | GetAsyncKeyState(i32::from(VK_RWIN.0)))
                    as u16
                    & 0x8000)
                    != 0
            };
            if is_down
                && !injected
                && !win_physically_down
                && is_win_key(info.vkCode)
                && OWN_START_FLAG.load(Ordering::Acquire)
            {
                let over_game = pixel_shell::tracker::foreground_is_fullscreen_app();
                // Good for one press only, whatever comes of it.
                let opened = WINDOWS_START_OPENED.swap(false, Ordering::AcqRel);
                WIN_FOR_WINDOWS.store(
                    start_is_for_windows(over_game, opened, || {
                        pixel_shell::tracker::foreground_class() == "Windows.UI.Core.CoreWindow"
                    }),
                    Ordering::Release,
                );
                WIN_OVER_GAME.store(over_game, Ordering::Release);
            }
            let own_start = OWN_START_FLAG.load(Ordering::Acquire);
            let win_num = WIN_NUMBER_FLAG.load(Ordering::Acquire);

            let (action, machine_busy) = if let Ok(mut m) = MACHINE.try_lock() {
                (
                    m.on_key(
                        info.vkCode,
                        is_down,
                        injected,
                        other_mods,
                        win_physically_down,
                        own_start,
                        win_num,
                    ),
                    false,
                )
            } else {
                (KeyAction::Pass, true)
            };
            let action = if action == KeyAction::MaskAndToggleStart
                && WIN_FOR_WINDOWS.load(Ordering::Acquire)
            {
                // A press on its own (not Win+1): Windows' Start opens, or closes.
                WINDOWS_START_OPENED
                    .store(WIN_OVER_GAME.load(Ordering::Acquire), Ordering::Release);
                KeyAction::Pass
            } else {
                action
            };
            // First Win-down of a press: remember who is in front right now.
            if is_down && !injected && !win_physically_down && is_win_key(info.vkCode) {
                WIN_DOWN_FRONT.store(pixel_shell::tracker::foreground_window(), Ordering::Release);
                WIN_DOWN_AT.store(now_ms(), Ordering::Release);
                START_OPEN_AT_WIN_DOWN.store(START_OPEN.load(Ordering::Acquire), Ordering::Release);
            } else if should_clear_win_down_front(
                is_down,
                injected,
                is_win_key(info.vkCode),
                action,
            ) {
                clear_front_before_win();
            }
            if is_win_key(info.vkCode)
                && let Some(tx) = HOOK_LOG_TX.get()
            {
                let _ = tx.try_send(WinKeyReport {
                    vk: info.vkCode,
                    is_down,
                    raw_injected,
                    ours: info.dwExtraInfo == OWN_INPUT_TAG,
                    ignored: injected,
                    other_mods,
                    own_start,
                    machine_busy,
                    host_missing: HOOK_HOST.load(Ordering::Acquire) == 0,
                    action,
                });
            }

            let host = HOOK_HOST.load(Ordering::Acquire);
            match action {
                KeyAction::Pass => {}
                KeyAction::SwallowWinNumber(slot) => {
                    if slot < 10 && host != 0 {
                        // SAFETY: Asynchronous notification to coordinator window.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(host as *mut _)),
                                MSG_HOOK_WIN_NUMBER,
                                WPARAM(slot),
                                LPARAM(0),
                            );
                        }
                    }
                    return LRESULT(1);
                }
                KeyAction::MaskAndToggleStart => {
                    send_mask_key();
                    if host != 0 {
                        // SAFETY: Asynchronous notification to coordinator window.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(host as *mut _)),
                                MSG_HOOK_TOGGLE_START,
                                WPARAM(usize::from(START_OPEN_AT_WIN_DOWN.load(Ordering::Acquire))),
                                LPARAM(0),
                            );
                        }
                    }
                }
                KeyAction::MaskOnly => {
                    send_mask_key();
                }
            }
        }
    }
    // SAFETY: Standard hook chaining.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LWIN: u32 = VK_LWIN.0 as u32;

    #[test]
    fn over_a_game_the_windows_key_is_for_windows_until_its_start_closes() {
        assert!(start_is_for_windows(true, false, || false), "opens it");
        assert!(start_is_for_windows(false, true, || true), "closes it");
        assert!(!start_is_for_windows(false, true, || false), "back at work");
        assert!(!start_is_for_windows(false, false, || true), "ours");
    }

    #[test]
    fn solo_win_tap_toggles_own_start_without_breaking_win_combos() {
        let mut m = WinKeyMachine::default();

        // Solo Win tap: down passes, up masks and toggles OwnStart.
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(LWIN, false, false, false, false, true, true),
            KeyAction::MaskAndToggleStart
        );

        // Win+E passes through completely untouched (never triggers OwnStart).
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'E' as u32, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'E' as u32, false, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(LWIN, false, false, false, false, true, true),
            KeyAction::Pass
        );
    }

    #[test]
    fn win_plus_digit_triggers_bar_slot_and_masks_win_up() {
        let mut m = WinKeyMachine::default();

        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'1' as u32, true, false, false, true, true, true),
            KeyAction::SwallowWinNumber(0)
        );
        assert_eq!(
            m.on_key(b'1' as u32, false, false, false, true, true, true),
            KeyAction::SwallowWinNumber(usize::MAX)
        );
        // Win+0 maps to slot 9.
        assert_eq!(
            m.on_key(b'0' as u32, true, false, false, true, true, true),
            KeyAction::SwallowWinNumber(9)
        );
        // Releasing Win masks native Start but does NOT open OwnStart.
        assert_eq!(
            m.on_key(LWIN, false, false, false, false, true, true),
            KeyAction::MaskOnly
        );
        assert!(should_clear_win_down_front(
            false,
            false,
            true,
            KeyAction::MaskOnly
        ));
        assert!(should_clear_win_down_front(
            false,
            false,
            true,
            KeyAction::Pass
        ));
        assert!(!should_clear_win_down_front(
            false,
            false,
            true,
            KeyAction::MaskAndToggleStart
        ));
    }

    #[test]
    fn injected_events_and_modified_chords_always_pass() {
        let mut m = WinKeyMachine::default();
        // Injected Win+A (our own Quick Settings trigger) is ignored.
        assert_eq!(
            m.on_key(LWIN, true, true, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(LWIN, false, true, false, false, true, true),
            KeyAction::Pass
        );

        // Win+Shift+1 passes through (other_modifiers_held = true).
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'1' as u32, true, false, true, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(LWIN, false, false, true, false, true, true),
            KeyAction::Pass
        );
    }

    #[test]
    fn win_l_secure_desktop_desync_does_not_swallow_digits_after_unlock() {
        let mut m = WinKeyMachine::default();
        // User presses Win+L; Win-up happens on the Winlogon secure desktop,
        // so our LL hook never receives Win-up.
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'L' as u32, true, false, false, true, true, true),
            KeyAction::Pass
        );
        // After unlock, user types '1' with Win physically up -> must Pass and reset.
        assert_eq!(
            m.on_key(b'1' as u32, true, false, false, false, true, true),
            KeyAction::Pass
        );
        // Subsequent digits also pass.
        assert_eq!(
            m.on_key(b'2' as u32, true, false, false, false, true, true),
            KeyAction::Pass
        );
    }

    #[test]
    fn session_reset_clears_stuck_win_state() {
        let mut m = WinKeyMachine::default();
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        m.reset();
        assert_eq!(
            m.on_key(b'1' as u32, true, false, false, true, true, true),
            KeyAction::Pass
        );
    }

    #[test]
    fn win_plus_digit_autorepeat_fires_only_once() {
        let mut m = WinKeyMachine::default();
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'1' as u32, true, false, false, true, true, true),
            KeyAction::SwallowWinNumber(0)
        );
        // Key auto-repeat while held must swallow without re-posting slot 0.
        assert_eq!(
            m.on_key(b'1' as u32, true, false, false, true, true, true),
            KeyAction::SwallowWinNumber(usize::MAX)
        );
        assert_eq!(
            m.on_key(b'1' as u32, false, false, false, true, true, true),
            KeyAction::SwallowWinNumber(usize::MAX)
        );
    }

    #[test]
    fn releasing_win_before_digit_still_swallows_digit_up() {
        let mut m = WinKeyMachine::default();
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(b'1' as u32, true, false, false, true, true, true),
            KeyAction::SwallowWinNumber(0)
        );
        assert_eq!(
            m.on_key(LWIN, false, false, false, false, true, true),
            KeyAction::MaskOnly
        );
        assert_eq!(
            m.on_key(b'1' as u32, false, false, false, false, true, true),
            KeyAction::SwallowWinNumber(usize::MAX)
        );
    }

    #[test]
    fn lwin_and_rwin_held_together_tracks_both_keys() {
        let mut m = WinKeyMachine::default();
        let rwin = u32::from(VK_RWIN.0);
        assert_eq!(
            m.on_key(LWIN, true, false, false, true, true, true),
            KeyAction::Pass
        );
        assert_eq!(
            m.on_key(rwin, true, false, false, true, true, true),
            KeyAction::Pass
        );
        // Releasing LWin while RWin is still held must not trigger Start yet.
        assert_eq!(
            m.on_key(LWIN, false, false, false, true, true, true),
            KeyAction::Pass
        );
        // Releasing RWin finishes the solo tap.
        assert_eq!(
            m.on_key(rwin, false, false, false, false, true, true),
            KeyAction::MaskAndToggleStart
        );
    }

    #[test]
    fn injected_keys_are_ignored_unless_the_test_mode_is_on_and_they_are_not_ours() {
        let other = 0usize;
        // A real key is never ignored.
        assert!(!ignore_as_injected(false, other, false));
        assert!(!ignore_as_injected(false, other, true));
        assert!(!ignore_as_injected(false, OWN_INPUT_TAG, true));
        // Default: everything injected is ignored, ours or not.
        assert!(ignore_as_injected(true, other, false));
        assert!(ignore_as_injected(true, OWN_INPUT_TAG, false));
        assert!(ignore_as_injected(true, 0xDEAD_BEEF, false));
        // Test mode: other programs' keys count as real, ours stay ignored.
        assert!(!ignore_as_injected(true, other, true));
        assert!(!ignore_as_injected(true, 0xDEAD_BEEF, true));
        assert!(ignore_as_injected(true, OWN_INPUT_TAG, true));
    }

    #[test]
    fn the_test_mode_needs_exactly_one_in_the_variable() {
        use std::ffi::OsStr;
        assert!(simulated_keys_requested(Some(OsStr::new("1"))));
        for off in ["", "0", "true", "si", " 1", "11"] {
            assert!(!simulated_keys_requested(Some(OsStr::new(off))), "{off:?}");
        }
        assert!(!simulated_keys_requested(None));
    }

    #[test]
    fn the_diagnostic_line_says_what_happens_to_the_windows_key_and_why() {
        let base = WinKeyReport {
            vk: LWIN,
            is_down: false,
            raw_injected: false,
            ours: false,
            ignored: false,
            other_mods: false,
            own_start: true,
            machine_busy: false,
            host_missing: false,
            action: KeyAction::MaskAndToggleStart,
        };
        let line = win_key_report(&base);
        assert!(line.contains("Win izda sube (física)"), "{line}");
        assert!(line.contains("pide alternar el Inicio propio"), "{line}");
        // Every way the native Start could open says so.
        let off = win_key_report(&WinKeyReport {
            own_start: false,
            action: KeyAction::Pass,
            ..base
        });
        assert!(
            off.contains("SIN máscara") && off.contains("apagado"),
            "{off}"
        );
        let mods = win_key_report(&WinKeyReport {
            other_mods: true,
            action: KeyAction::Pass,
            ..base
        });
        assert!(
            mods.contains("SIN máscara") && mods.contains("Ctrl"),
            "{mods}"
        );
        let combo = win_key_report(&WinKeyReport {
            action: KeyAction::Pass,
            ..base
        });
        assert!(combo.contains("no fue una pulsación sola"), "{combo}");
        let ignored = win_key_report(&WinKeyReport {
            vk: u32::from(VK_RWIN.0),
            raw_injected: true,
            ours: true,
            ignored: true,
            action: KeyAction::Pass,
            ..base
        });
        assert!(
            ignored.contains("Win dcha sube (simulada nuestra)"),
            "{ignored}"
        );
        assert!(ignored.contains("el gancho ignora"), "{ignored}");
        let other = win_key_report(&WinKeyReport {
            is_down: true,
            raw_injected: true,
            action: KeyAction::Pass,
            ..base
        });
        assert!(other.contains("baja (simulada por otro)") && other.contains("siempre pasa"));
        assert!(is_win_key(LWIN) && is_win_key(u32::from(VK_RWIN.0)) && !is_win_key(0x41));
    }

    #[test]
    fn the_alt_that_unlocks_the_foreground_is_masked_and_ours() {
        let inputs = alt_unlock_inputs();
        // SAFETY: `key_input` always builds keyboard inputs.
        let keys: Vec<(u16, bool, usize)> = inputs
            .iter()
            .map(|input| unsafe {
                let ki = input.Anonymous.ki;
                (
                    ki.wVk.0,
                    ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0,
                    ki.dwExtraInfo,
                )
            })
            .collect();
        assert_eq!(
            keys,
            [
                (VK_MENU.0, false, OWN_INPUT_TAG),
                (VK_MASK_NOOP.0, false, OWN_INPUT_TAG),
                (VK_MASK_NOOP.0, true, OWN_INPUT_TAG),
                (VK_MENU.0, true, OWN_INPUT_TAG),
            ]
        );
        // The hook ignores every one of them, also in the test mode.
        for (_, _, tag) in keys {
            assert!(ignore_as_injected(true, tag, true));
            assert!(ignore_as_injected(true, tag, false));
        }
    }

    #[test]
    fn the_window_in_front_at_win_down_is_used_only_while_fresh() {
        assert!(!win_down_front_is_fresh(0, 5_000));
        assert!(win_down_front_is_fresh(4_000, 4_000));
        assert!(win_down_front_is_fresh(4_000, 5_500));
        assert!(!win_down_front_is_fresh(4_000, 5_501));
        // A clock that went backwards does not make it stale.
        assert!(win_down_front_is_fresh(4_000, 3_000));
    }

    #[test]
    fn our_own_keys_carry_the_tag() {
        let input = key_input(VK_MASK_NOOP, false);
        // SAFETY: `key_input` always builds a keyboard input.
        assert_eq!(unsafe { input.Anonymous.ki.dwExtraInfo }, OWN_INPUT_TAG);
    }

    #[test]
    fn dedicated_hook_thread_installs_reinstalls_and_exits_cleanly() {
        let Some(hook) = KeyboardHook::install(HWND::default(), false, false, false) else {
            panic!("dedicated keyboard hook thread must install");
        };
        hook.update_flags(true, true, true);
        hook.reinstall();
        drop(hook);
    }

    #[test]
    fn the_fallback_never_sends_a_lone_tab_without_alt() {
        // SAFETY: Every input built by `key_input` is a keyboard one.
        let keys = |held| -> Vec<u16> {
            fall_back_inputs(held)
                .iter()
                .map(|i| unsafe { i.Anonymous.ki.wVk.0 })
                .collect()
        };
        assert_eq!(keys(true), [0x09, 0x09]);
        assert_eq!(keys(false), [VK_MENU.0, 0x09, 0x09, VK_MENU.0]);
    }

    #[test]
    fn heartbeat_outlives_the_busy_time_of_a_game_taking_the_screen() {
        let hb = Heartbeat::new();
        hb.posting(1000);
        assert!(!hb.is_stuck(1000 + 420), "measured: up to 420 ms");
    }

    #[test]
    fn heartbeat_detects_a_stuck_interface_and_drops_stale_commands() {
        let hb = Heartbeat::new();
        // Answered in time: never stuck.
        hb.posting(1000);
        assert!(!hb.is_stuck(1100));
        assert!(!hb.handled());
        assert!(!hb.is_stuck(5000));
        // Not answered: stuck after the timeout, once.
        hb.posting(6000);
        hb.posting(6010);
        // Busy while a game takes or leaves the screen: late, not stuck.
        assert!(!hb.is_stuck(6000 + HEARTBEAT_TIMEOUT_MS));
        assert!(hb.is_stuck(6001 + HEARTBEAT_TIMEOUT_MS));
        assert!(hb.is_hung());
        // The late answers are stale until everything is drained.
        assert!(hb.handled());
        assert!(hb.is_hung());
        assert!(hb.handled());
        assert!(!hb.is_hung());
        // Then the next one works as usual.
        hb.posting(9000);
        assert!(!hb.handled());
    }
}
