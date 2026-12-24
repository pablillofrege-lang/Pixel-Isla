//! Watcher for Caps Lock, Num Lock and Scroll Lock.
//!
//! It is a low-level keyboard hook and not raw input on purpose: while a program
//! registered for raw keyboard input has one of its own windows in front, Windows
//! stops calling that program's low-level keyboard hooks. The bar's hook (the
//! Windows key, Win+number and Alt+Tab) went deaf that way as soon as the own
//! Start or the switcher took the focus. Nothing in this process may register
//! the keyboard for raw input.

use std::{
    sync::{
        atomic::{AtomicIsize, AtomicU32, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use pixel_core::island::hud::{VK_CAPITAL, VK_NUMLOCK, VK_SCROLL};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::GetKeyState,
        WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW,
            PostMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
            WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

/// Where the hook, a plain callback, sends the lock keys: window and message.
static TARGET: AtomicIsize = AtomicIsize::new(0);
static MESSAGE: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub vkey: u16,
    pub released: bool,
}

/// Only the three lock keys leave the hook.
#[must_use]
fn filter(vkey: u32, message: u32) -> Option<KeyEvent> {
    let vkey = u16::try_from(vkey).ok()?;
    if !matches!(vkey, VK_CAPITAL | VK_NUMLOCK | VK_SCROLL) {
        return None;
    }
    let released = match message {
        WM_KEYDOWN | WM_SYSKEYDOWN => false,
        WM_KEYUP | WM_SYSKEYUP => true,
        _ => return None,
    };
    Some(KeyEvent { vkey, released })
}

/// The live hook, on its own thread. Dropping it takes the hook away.
pub struct Watcher {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

/// Posts `message` to `window` for each lock key pressed or released; read it
/// with [`read`]. One watcher at a time.
#[must_use]
pub fn watch(window: isize, message: u32) -> Option<Watcher> {
    let (tx, rx) = mpsc::sync_channel::<Option<u32>>(1);
    let handle = thread::Builder::new()
        .name("pixel-isla-lockkeys".into())
        .spawn(move || {
            let mut msg = MSG::default();
            // SAFETY: Creates this thread's message queue, installs the hook on it and
            // pumps messages until `WM_QUIT`; the hook is removed before leaving.
            unsafe {
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let hook = GetModuleHandleW(None).and_then(|module| {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)
                });
                let hook = match hook {
                    Ok(hook) => hook,
                    Err(err) => {
                        crate::log::line(&format!(
                            "No se pudo activar la lectura de teclas de bloqueo: {err}"
                        ));
                        let _ = tx.send(None);
                        return;
                    }
                };
                let _ = tx.send(Some(GetCurrentThreadId()));
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
                let _ = UnhookWindowsHookEx(hook);
            }
        })
        .ok()?;
    let Some(thread_id) = rx.recv().ok().flatten() else {
        let _ = handle.join();
        return None;
    };
    MESSAGE.store(message, Ordering::Release);
    TARGET.store(window, Ordering::Release);
    Some(Watcher {
        thread_id,
        handle: Some(handle),
    })
}

impl Drop for Watcher {
    fn drop(&mut self) {
        TARGET.store(0, Ordering::Release);
        // SAFETY: Asks our own hook thread to leave its message loop.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let event = if code >= 0 && lparam.0 != 0 {
        // SAFETY: For WH_KEYBOARD_LL, `lparam` points to a valid KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        filter(info.vkCode, wparam.0 as u32)
    } else {
        None
    };
    // SAFETY: Standard hook chaining.
    let result = unsafe { CallNextHookEx(None, code, wparam, lparam) };
    // A key another program swallowed does not change the lock.
    if let Some(event) = event
        && result.0 == 0
    {
        let window = TARGET.load(Ordering::Acquire);
        if window != 0 {
            // SAFETY: Two plain numbers posted to our own window.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut _)),
                    MESSAGE.load(Ordering::Acquire),
                    WPARAM(usize::from(event.vkey)),
                    LPARAM(isize::from(event.released)),
                );
            }
        }
    }
    result
}

/// The key in a message of [`watch`].
#[must_use]
pub fn read(wparam: usize, lparam: isize) -> Option<KeyEvent> {
    Some(KeyEvent {
        vkey: u16::try_from(wparam).ok()?,
        released: lparam != 0,
    })
}

#[must_use]
pub fn states() -> [bool; 3] {
    // SAFETY: `GetKeyState` is a read-only query of the toggle state in the low bit.
    unsafe {
        [
            GetKeyState(i32::from(VK_CAPITAL)) & 1 != 0,
            GetKeyState(i32::from(VK_NUMLOCK)) & 1 != 0,
            GetKeyState(i32::from(VK_SCROLL)) & 1 != 0,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lock_keys_leave_the_hook() {
        assert_eq!(filter(0x41, WM_KEYDOWN), None);
        assert_eq!(filter(u32::from(VK_CAPITAL), 0), None);
        for vkey in [VK_CAPITAL, VK_NUMLOCK, VK_SCROLL] {
            for (message, released) in [
                (WM_KEYDOWN, false),
                (WM_SYSKEYDOWN, false),
                (WM_KEYUP, true),
                (WM_SYSKEYUP, true),
            ] {
                let event = KeyEvent { vkey, released };
                assert_eq!(filter(u32::from(vkey), message), Some(event));
                assert_eq!(read(usize::from(vkey), isize::from(released)), Some(event));
            }
        }
    }
}
