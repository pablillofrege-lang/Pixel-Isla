//! Raw-input watcher for Caps Lock, Num Lock and Scroll Lock.

use pixel_core::island::hud::{VK_CAPITAL, VK_NUMLOCK, VK_SCROLL};
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::GetKeyState,
        Input::{
            GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
            RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
        },
        WindowsAndMessaging::RI_KEY_BREAK,
    },
};

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_KEYBOARD: u16 = 0x06;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub vkey: u16,
    pub released: bool,
}

#[must_use]
fn filter(vkey: u16, flags: u32) -> Option<KeyEvent> {
    if !matches!(vkey, VK_CAPITAL | VK_NUMLOCK | VK_SCROLL) {
        return None;
    }
    Some(KeyEvent {
        vkey,
        released: flags & RI_KEY_BREAK != 0,
    })
}

#[must_use]
pub fn watch(window: isize) -> bool {
    let device = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_GENERIC,
        usUsage: HID_USAGE_GENERIC_KEYBOARD,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: HWND(window as *mut _),
    };
    // SAFETY: `device` is a valid single-element slice matching the declared size.
    let result = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) };
    if let Err(err) = result {
        crate::log::line(&format!(
            "No se pudo activar la lectura de teclas de bloqueo: {err}"
        ));
        return false;
    }
    true
}

pub fn unwatch() {
    let device = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_GENERIC,
        usUsage: HID_USAGE_GENERIC_KEYBOARD,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: HWND::default(),
    };
    // SAFETY: `device` is a valid single-element slice with `hwndTarget` null as required by `RIDEV_REMOVE`.
    let _ = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) };
}

#[must_use]
pub fn read(lparam: isize) -> Option<KeyEvent> {
    let handle = HRAWINPUT(lparam as *mut _);
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: `raw` is stack-allocated with `size` initialized to its exact byte size.
    let bytes = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            Some((&raw mut raw).cast()),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if bytes == u32::MAX || (bytes as usize) < size_of::<RAWINPUTHEADER>() {
        return None;
    }
    if raw.header.dwType != RIM_TYPEKEYBOARD.0 {
        return None;
    }
    // SAFETY: `dwType == RIM_TYPEKEYBOARD` guarantees the `keyboard` union variant is active.
    let keyboard = unsafe { raw.data.keyboard };
    filter(keyboard.VKey, u32::from(keyboard.Flags))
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
    fn only_lock_keys_leave_the_reader() {
        assert_eq!(filter(0x41, 0), None);
        assert_eq!(
            filter(VK_CAPITAL, 0),
            Some(KeyEvent {
                vkey: VK_CAPITAL,
                released: false,
            })
        );
        assert_eq!(
            filter(VK_CAPITAL, RI_KEY_BREAK),
            Some(KeyEvent {
                vkey: VK_CAPITAL,
                released: true,
            })
        );
        assert_eq!(
            filter(VK_NUMLOCK, 0),
            Some(KeyEvent {
                vkey: VK_NUMLOCK,
                released: false,
            })
        );
        assert_eq!(
            filter(VK_SCROLL, RI_KEY_BREAK),
            Some(KeyEvent {
                vkey: VK_SCROLL,
                released: true,
            })
        );
    }
}
