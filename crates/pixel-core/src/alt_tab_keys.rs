//! Pure keyboard state machine of Pixel Isla's own Alt+Tab.
//!
//! The low-level hook feeds every key event to [`AltTabKeys::on_key`] and acts on
//! the answer. It owns no window and calls no Windows API, so each rule is
//! tested here. Alt itself is never swallowed: it always reaches Windows, with a
//! harmless mask key in front of its release when Windows would otherwise take a
//! lone Alt for a tap on the menu bar. That is why Alt can never stay pressed.

pub const VK_TAB: u32 = 0x09;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;
pub const VK_MENU: u32 = 0x12;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;

/// What the interface thread is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AltTabCommand {
    /// Alt+Tab (or Alt+Shift+Tab) pressed: show the switcher.
    Open {
        backwards: bool,
    },
    Step(i8),
    /// Esc: close without switching.
    Cancel,
    /// Alt released: switch to the selected window.
    Commit,
    /// Delete: close the selected window.
    CloseSelected,
}

/// What the hook does with the key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AltTabAction {
    /// Let it through untouched.
    Pass,
    /// Let it through and post `command` (Alt was lost somewhere we did not see).
    PassAndPost(AltTabCommand),
    /// Swallow it (and post `command` if any).
    Swallow(Option<AltTabCommand>),
    /// Let the event through after injecting the mask key, and post `command` if any.
    Mask(Option<AltTabCommand>),
}

/// The keys held at the moment of an event, read by the hook from the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub win: bool,
}

impl Held {
    /// Reads the held keys for the event of key k, given the state Windows
    /// reports (down(vk), as GetAsyncKeyState).
    ///
    /// In a low-level hook that state is the one from *before* the event being
    /// processed: when Alt is released, its own key still reads as down. So on
    /// an Alt event only the *other* Alt key (VK_LMENU <-> VK_RMENU), which
    /// is up to date, tells whether Alt is still held. On any other key, the
    /// generic VK_MENU is right.
    #[must_use]
    pub fn read(vk: u32, down: impl Fn(u32) -> bool) -> Self {
        let alt = match vk {
            VK_LMENU => down(VK_RMENU),
            VK_RMENU => down(VK_LMENU),
            // Only the left/right codes reach a keyboard hook.
            VK_MENU => false,
            _ => down(VK_MENU),
        };
        Self {
            alt,
            ctrl: down(VK_CONTROL),
            shift: down(VK_SHIFT),
            win: down(VK_LWIN) || down(VK_RWIN),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AltTabKeys {
    alt_down: bool,
    session: bool,
    /// Something was swallowed while Alt was down: its release needs the mask key.
    tainted: bool,
    /// Windows' own switcher has this press of Alt: every Tab goes to it.
    native: bool,
    /// Bit per swallowed virtual key (all of ours are below 64), so its key-up
    /// is swallowed too.
    swallowed: u64,
}

const fn bit(vk: u32) -> u64 {
    if vk < 64 { 1 << vk } else { 0 }
}

const fn is_alt(vk: u32) -> bool {
    matches!(vk, VK_MENU | VK_LMENU | VK_RMENU)
}

impl AltTabKeys {
    /// A `const` stand-in for `default()`, for a `static`.
    #[must_use]
    pub const fn new_const() -> Self {
        Self {
            alt_down: false,
            session: false,
            tainted: false,
            native: false,
            swallowed: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The interface closed the switcher by itself (a click, or a failure).
    pub fn session_ended(&mut self) {
        self.session = false;
    }

    /// Windows' own switcher takes over until Alt is released: ours must not
    /// open on top of it with the next Tab.
    pub fn give_to_windows(&mut self) {
        self.session = false;
        self.native = self.alt_down;
    }

    #[must_use]
    pub const fn session_active(&self) -> bool {
        self.session
    }

    /// Something is pending (a session, a mask, or a swallowed key whose
    /// release must still be swallowed): the hook must keep feeding the machine
    /// even if the setting was just turned off.
    #[must_use]
    pub const fn pending(&self) -> bool {
        self.session || self.tainted || self.swallowed != 0
    }

    /// `enabled`: the setting and no other island. `held`: physical state read from
    /// the system, which also catches an Alt release on a secure desktop (Win+L).
    #[must_use]
    pub fn on_key(
        &mut self,
        vk: u32,
        is_down: bool,
        injected: bool,
        held: Held,
        enabled: bool,
    ) -> AltTabAction {
        // Our own injected keys (the mask, the fallback Tab) never recurse.
        if injected {
            return AltTabAction::Pass;
        }
        // Alt released somewhere we did not see: forget everything.
        if !held.alt
            && !is_alt(vk)
            && (self.alt_down || self.session || self.tainted || self.native)
        {
            let was_open = self.session;
            self.reset();
            if was_open {
                return AltTabAction::PassAndPost(AltTabCommand::Cancel);
            }
        }

        if is_alt(vk) {
            if is_down {
                self.alt_down = true;
                return AltTabAction::Pass;
            }
            if held.alt {
                // The other Alt key is still down.
                return AltTabAction::Pass;
            }
            self.alt_down = false;
            self.native = false;
            if self.session {
                self.session = false;
                self.tainted = false;
                return AltTabAction::Mask(Some(AltTabCommand::Commit));
            }
            if self.tainted {
                self.tainted = false;
                return AltTabAction::Mask(None);
            }
            return AltTabAction::Pass;
        }

        // The key-up of something we swallowed goes nowhere.
        if !is_down && self.swallowed & bit(vk) != 0 {
            self.swallowed &= !bit(vk);
            return AltTabAction::Swallow(None);
        }
        if self.native {
            if is_down {
                // Let through (a repeat of the Tab we swallowed): so is its release.
                self.swallowed &= !bit(vk);
            }
            return AltTabAction::Pass;
        }
        // A press that is let through is no longer ours: its release must go through too.
        if is_down && !(self.session || enabled && held.alt && !held.ctrl && !held.win) {
            self.swallowed &= !bit(vk);
            return AltTabAction::Pass;
        }
        if !is_down || !held.alt || held.ctrl || held.win {
            return AltTabAction::Pass;
        }
        let command = match vk {
            VK_TAB => {
                if self.session {
                    Some(AltTabCommand::Step(if held.shift { -1 } else { 1 }))
                } else {
                    self.session = true;
                    Some(AltTabCommand::Open {
                        backwards: held.shift,
                    })
                }
            }
            VK_ESCAPE if self.session => {
                self.session = false;
                Some(AltTabCommand::Cancel)
            }
            VK_LEFT | VK_UP if self.session => Some(AltTabCommand::Step(-1)),
            VK_RIGHT | VK_DOWN if self.session => Some(AltTabCommand::Step(1)),
            VK_DELETE if self.session => Some(AltTabCommand::CloseSelected),
            _ => {
                self.swallowed &= !bit(vk);
                return AltTabAction::Pass;
            }
        };
        self.tainted = true;
        self.swallowed |= bit(vk);
        AltTabAction::Swallow(command)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const ALT: Held = Held {
        alt: true,
        ctrl: false,
        shift: false,
        win: false,
    };
    const NONE: Held = Held {
        alt: false,
        ctrl: false,
        shift: false,
        win: false,
    };

    fn key(m: &mut AltTabKeys, vk: u32, down: bool, held: Held) -> AltTabAction {
        m.on_key(vk, down, false, held, true)
    }

    #[test]
    fn alt_tab_opens_steps_and_alt_up_commits_with_the_mask() {
        let mut m = AltTabKeys::default();
        assert_eq!(key(&mut m, VK_LMENU, true, ALT), AltTabAction::Pass);
        assert_eq!(
            key(&mut m, VK_TAB, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Open { backwards: false }))
        );
        assert!(m.session_active());
        // The Tab key-up is swallowed too.
        assert_eq!(key(&mut m, VK_TAB, false, ALT), AltTabAction::Swallow(None));
        assert_eq!(
            key(&mut m, VK_TAB, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Step(1)))
        );
        key(&mut m, VK_TAB, false, ALT);
        let shift = Held { shift: true, ..ALT };
        assert_eq!(
            key(&mut m, VK_TAB, true, shift),
            AltTabAction::Swallow(Some(AltTabCommand::Step(-1)))
        );
        key(&mut m, VK_TAB, false, shift);
        assert_eq!(
            key(&mut m, VK_LMENU, false, NONE),
            AltTabAction::Mask(Some(AltTabCommand::Commit))
        );
        assert!(!m.session_active());
        // Afterwards everything passes.
        assert_eq!(key(&mut m, VK_TAB, true, NONE), AltTabAction::Pass);
    }

    #[test]
    fn arrows_delete_and_escape_work_only_inside_a_session() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        // Outside a session Alt+Left (back in the browser) is not ours.
        assert_eq!(key(&mut m, VK_LEFT, true, ALT), AltTabAction::Pass);
        key(&mut m, VK_TAB, true, ALT);
        key(&mut m, VK_TAB, false, ALT);
        assert_eq!(
            key(&mut m, VK_RIGHT, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Step(1)))
        );
        key(&mut m, VK_RIGHT, false, ALT);
        assert_eq!(
            key(&mut m, VK_LEFT, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Step(-1)))
        );
        key(&mut m, VK_LEFT, false, ALT);
        assert_eq!(
            key(&mut m, VK_DELETE, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::CloseSelected))
        );
        key(&mut m, VK_DELETE, false, ALT);
        assert_eq!(
            key(&mut m, VK_ESCAPE, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Cancel))
        );
        key(&mut m, VK_ESCAPE, false, ALT);
        assert!(!m.session_active());
        // Alt is still down after Esc: its release is masked, but nothing commits.
        assert_eq!(key(&mut m, VK_LMENU, false, NONE), AltTabAction::Mask(None));
        assert_eq!(key(&mut m, VK_LMENU, false, NONE), AltTabAction::Pass);
    }

    #[test]
    fn once_given_to_windows_every_tab_is_its_own_until_alt_is_released() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        m.give_to_windows();
        // The release of the Tab we swallowed still goes nowhere.
        assert_eq!(key(&mut m, VK_TAB, false, ALT), AltTabAction::Swallow(None));
        assert_eq!(key(&mut m, VK_TAB, true, ALT), AltTabAction::Pass);
        assert_eq!(key(&mut m, VK_TAB, false, ALT), AltTabAction::Pass);
        key(&mut m, VK_LMENU, false, NONE);
        // The next Alt+Tab is ours again.
        key(&mut m, VK_LMENU, true, ALT);
        assert_eq!(
            key(&mut m, VK_TAB, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Open { backwards: false }))
        );
    }

    #[test]
    fn a_tab_still_held_when_given_to_windows_is_released_there_too() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        m.give_to_windows();
        assert_eq!(key(&mut m, VK_TAB, true, ALT), AltTabAction::Pass);
        assert_eq!(key(&mut m, VK_TAB, false, ALT), AltTabAction::Pass);
    }

    #[test]
    fn with_both_alt_keys_down_releasing_one_keeps_windows_switcher() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, NONE);
        key(&mut m, VK_RMENU, true, ALT);
        m.give_to_windows();
        key(&mut m, VK_LMENU, false, ALT);
        assert_eq!(key(&mut m, VK_TAB, true, ALT), AltTabAction::Pass);
    }

    #[test]
    fn given_to_windows_after_alt_was_released_leaves_nothing_behind() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        key(&mut m, VK_TAB, false, ALT);
        key(&mut m, VK_LMENU, false, NONE);
        m.give_to_windows();
        key(&mut m, VK_LMENU, true, ALT);
        assert!(matches!(
            key(&mut m, VK_TAB, true, ALT),
            AltTabAction::Swallow(Some(AltTabCommand::Open { .. }))
        ));
    }

    #[test]
    fn disabled_injected_and_modified_chords_pass() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        let action = m.on_key(VK_TAB, true, false, ALT, false);
        assert_eq!(action, AltTabAction::Pass);
        // Our own injected Tab (fallback to the Windows switcher) is ignored.
        let action = m.on_key(VK_TAB, true, true, ALT, true);
        assert_eq!(action, AltTabAction::Pass);
        assert!(!m.session_active());
        // Ctrl+Alt+Tab and Win+Alt+Tab are Windows'.
        let ctrl = Held { ctrl: true, ..ALT };
        assert_eq!(key(&mut m, VK_TAB, true, ctrl), AltTabAction::Pass);
        let win = Held { win: true, ..ALT };
        assert_eq!(key(&mut m, VK_TAB, true, win), AltTabAction::Pass);
    }

    #[test]
    fn alt_lost_on_a_secure_desktop_cancels_and_never_sticks() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        assert!(m.session_active());
        // Win+L: the Alt-up went to the lock screen. The next key finds Alt up.
        assert_eq!(
            key(&mut m, b'A' as u32, true, NONE),
            AltTabAction::PassAndPost(AltTabCommand::Cancel)
        );
        assert!(!m.session_active());
        assert_eq!(key(&mut m, VK_TAB, true, NONE), AltTabAction::Pass);
    }

    #[test]
    fn the_session_can_be_ended_from_the_window_and_alt_up_is_still_masked() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        key(&mut m, VK_TAB, false, ALT);
        m.session_ended(); // a click chose a window
        assert_eq!(key(&mut m, VK_LMENU, false, NONE), AltTabAction::Mask(None));
    }

    /// Windows' real key state inside a low-level hook: the key of the event
    /// being processed has not been updated yet.
    struct WindowsState {
        down: std::collections::HashSet<u32>,
    }

    impl WindowsState {
        fn new() -> Self {
            Self {
                down: std::collections::HashSet::new(),
            }
        }

        /// What the hook sees for this event; the state changes afterwards.
        fn event(&mut self, m: &mut AltTabKeys, vk: u32, down: bool) -> AltTabAction {
            // GetAsyncKeyState(VK_MENU) is true when either Alt is down.
            let held = Held::read(vk, |k| {
                if k == VK_MENU {
                    self.down.contains(&VK_LMENU) || self.down.contains(&VK_RMENU)
                } else {
                    self.down.contains(&k)
                }
            });
            let action = m.on_key(vk, down, false, held, true);
            if down {
                self.down.insert(vk);
            } else {
                self.down.remove(&vk);
            }
            action
        }
    }

    #[test]
    fn alt_up_commits_with_the_stale_state_windows_reports_in_the_hook() {
        let mut m = AltTabKeys::default();
        let mut w = WindowsState::new();
        w.event(&mut m, VK_LMENU, true);
        assert_eq!(
            w.event(&mut m, VK_TAB, true),
            AltTabAction::Swallow(Some(AltTabCommand::Open { backwards: false }))
        );
        w.event(&mut m, VK_TAB, false);
        // The own key still reads as down: the release must commit anyway.
        assert_eq!(
            w.event(&mut m, VK_LMENU, false),
            AltTabAction::Mask(Some(AltTabCommand::Commit))
        );
        assert!(!m.session_active());
    }

    #[test]
    fn right_alt_up_commits_and_a_held_other_alt_does_not() {
        let mut m = AltTabKeys::default();
        let mut w = WindowsState::new();
        w.event(&mut m, VK_RMENU, true);
        w.event(&mut m, VK_TAB, true);
        assert_eq!(
            w.event(&mut m, VK_RMENU, false),
            AltTabAction::Mask(Some(AltTabCommand::Commit))
        );

        let mut m = AltTabKeys::default();
        let mut w = WindowsState::new();
        w.event(&mut m, VK_LMENU, true);
        w.event(&mut m, VK_RMENU, true);
        w.event(&mut m, VK_TAB, true);
        assert_eq!(w.event(&mut m, VK_LMENU, false), AltTabAction::Pass);
        assert!(m.session_active());
        assert_eq!(
            w.event(&mut m, VK_RMENU, false),
            AltTabAction::Mask(Some(AltTabCommand::Commit))
        );
    }

    #[test]
    fn alt_tab_without_a_session_still_masks_a_lone_alt_with_stale_state() {
        let mut m = AltTabKeys::default();
        let mut w = WindowsState::new();
        w.event(&mut m, VK_LMENU, true);
        // Esc while open leaves Alt down: its release is masked, nothing commits.
        w.event(&mut m, VK_TAB, true);
        w.event(&mut m, VK_TAB, false);
        w.event(&mut m, VK_ESCAPE, true);
        w.event(&mut m, VK_ESCAPE, false);
        assert_eq!(w.event(&mut m, VK_LMENU, false), AltTabAction::Mask(None));
    }

    #[test]
    fn a_tab_held_past_the_alt_release_is_not_left_pressed() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        // Alt up with Tab still held: the repeats now reach the app.
        key(&mut m, VK_LMENU, false, NONE);
        assert_eq!(key(&mut m, VK_TAB, true, NONE), AltTabAction::Pass);
        // So the release of that Tab must reach the app as well.
        assert_eq!(key(&mut m, VK_TAB, false, NONE), AltTabAction::Pass);
        assert!(!m.pending());
    }

    #[test]
    fn both_alt_keys_must_be_up_to_commit() {
        let mut m = AltTabKeys::default();
        key(&mut m, VK_LMENU, true, ALT);
        key(&mut m, VK_RMENU, true, ALT);
        key(&mut m, VK_TAB, true, ALT);
        // Left Alt up while right Alt is still down: nothing yet.
        assert_eq!(key(&mut m, VK_LMENU, false, ALT), AltTabAction::Pass);
        assert_eq!(
            key(&mut m, VK_RMENU, false, NONE),
            AltTabAction::Mask(Some(AltTabCommand::Commit))
        );
    }
}
