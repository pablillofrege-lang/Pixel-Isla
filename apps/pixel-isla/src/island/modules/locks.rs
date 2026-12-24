//! Lock keys HUD module for the island.

use anyhow::{Result, anyhow};
use pixel_core::island::{
    hud::{LockKey, LockTracker},
    toast::PRIORITY_HUD,
};
use pixel_shell::lock_keys;
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK},
};

use crate::{
    island::{
        ids::{KEY_LOCK, MSG_LOCKS},
        module::{Badge, Cx, Effect, Icon, Indicator, Module, Toast, ToastSize},
    },
    strings::{self, Strings},
};

const TOAST_MS: u32 = 1600;

/// Shows a toast when Caps Lock, Num Lock or Scroll Lock changes. Only those
/// three keys are read; nothing else typed is looked at or kept.
pub struct Locks {
    tracker: Option<LockTracker>,
    watcher: Option<lock_keys::Watcher>,
}

impl Locks {
    pub fn new() -> Self {
        Self {
            tracker: None,
            watcher: None,
        }
    }
}

impl Default for Locks {
    fn default() -> Self {
        Self::new()
    }
}

fn toast_for(key: LockKey, on: bool, text: &Strings) -> Toast {
    let (badge, title) = match (key, on) {
        (LockKey::Caps, true) => (Badge::CapsLock, text.island_caps_on),
        (LockKey::Caps, false) => (Badge::CapsLock, text.island_caps_off),
        (LockKey::Num, true) => (Badge::NumLock, text.island_num_on),
        (LockKey::Num, false) => (Badge::NumLock, text.island_num_off),
        (LockKey::Scroll, true) => (Badge::ScrollLock, text.island_scroll_on),
        (LockKey::Scroll, false) => (Badge::ScrollLock, text.island_scroll_off),
    };
    Toast {
        key: KEY_LOCK,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Badge(badge),
        title: title.to_owned(),
        body: String::new(),
        meter: None,
        indicator: Some(if on { Indicator::Dot } else { Indicator::Ring }),
        open_tab: None,
        log: false,
    }
}

/// The session was unlocked: what was pressed on the lock screen never
/// reached the island, so the keys have to be read again.
fn is_unlock(msg: u32, w: usize) -> bool {
    msg == WM_WTSSESSION_CHANGE && w == WTS_SESSION_UNLOCK as usize
}

impl Module for Locks {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.watcher = None;
        self.watcher = lock_keys::watch(cx.shared.hwnd.0 as isize, MSG_LOCKS);
        if self.watcher.is_none() {
            return Err(anyhow!(
                "No se pudo leer el teclado para las teclas de bloqueo"
            ));
        }
        self.tracker = Some(LockTracker::new(lock_keys::states()));
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, l: LPARAM, cx: &mut Cx) -> Result<()> {
        if is_unlock(msg, w.0) {
            // Windows may drop a hook silently while the PC sleeps: a fresh one.
            self.watcher = None;
            self.watcher = lock_keys::watch(cx.shared.hwnd.0 as isize, MSG_LOCKS);
            if let Some(tracker) = self.tracker.as_mut() {
                tracker.resync(lock_keys::states());
            }
            return Ok(());
        }
        if msg != MSG_LOCKS {
            return Ok(());
        }
        let (Some(tracker), Some(event)) = (self.tracker.as_mut(), lock_keys::read(w.0, l.0))
        else {
            return Ok(());
        };
        if let Some((key, on)) = tracker.on_key(event.vkey, event.released) {
            cx.effects
                .push(Effect::Toast(toast_for(key, on, strings::text())));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pixel_config::Language;

    use super::*;
    use crate::strings::text_in;

    #[test]
    fn each_lock_key_has_its_text() {
        let es = text_in(Language::Es);
        let caps = toast_for(LockKey::Caps, true, es);
        assert_eq!(caps.title, "Bloq Mayús activado");
        assert_eq!(
            toast_for(LockKey::Num, false, es).title,
            "Bloq Num desactivado"
        );
        assert_eq!(
            toast_for(LockKey::Scroll, true, es).title,
            "Bloq Despl activado"
        );
        assert_eq!(
            (caps.key, caps.duration_ms, caps.priority, caps.log),
            (KEY_LOCK, 1600, PRIORITY_HUD, false)
        );
        assert!(matches!(caps.icon, Icon::Badge(Badge::CapsLock)));
        assert_eq!(caps.indicator, Some(Indicator::Dot));
        assert_eq!(
            toast_for(LockKey::Num, false, es).indicator,
            Some(Indicator::Ring)
        );
        assert!(matches!(caps.size, ToastSize::Hud));
    }

    #[test]
    fn only_an_unlock_rereads_the_keys() {
        use windows::Win32::UI::WindowsAndMessaging::WTS_SESSION_LOCK;
        assert!(is_unlock(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK as usize));
        assert!(!is_unlock(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize));
        assert!(!is_unlock(MSG_LOCKS, WTS_SESSION_UNLOCK as usize));
    }

    #[test]
    fn the_language_follows_the_catalog() {
        let en = text_in(Language::En);
        assert_eq!(toast_for(LockKey::Caps, false, en).title, "Caps Lock off");
    }
}
