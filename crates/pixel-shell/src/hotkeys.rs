//! Global hotkey registration with Shift fallback.

use pixel_core::island::hotkey::Chord;
use thiserror::Error;
use windows::Win32::{
    Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HWND},
    UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        UnregisterHotKey,
    },
};

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("el atajo ya está ocupado")]
    Taken,
    #[error("no se pudo registrar el atajo")]
    Os(#[from] windows::core::Error),
}

#[must_use]
fn flags(chord: Chord) -> HOT_KEY_MODIFIERS {
    let mut modifiers = MOD_NOREPEAT;
    if chord.alt {
        modifiers |= MOD_ALT;
    }
    if chord.ctrl {
        modifiers |= MOD_CONTROL;
    }
    if chord.shift {
        modifiers |= MOD_SHIFT;
    }
    if chord.win {
        modifiers |= MOD_WIN;
    }
    modifiers
}

fn is_taken(err: &windows::core::Error) -> bool {
    err.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult()
}

fn try_register(hwnd: Option<HWND>, id: i32, chord: Chord) -> windows::core::Result<()> {
    // SAFETY: `RegisterHotKey` operates on the caller-provided window handle (or thread when `None`).
    unsafe { RegisterHotKey(hwnd, id, flags(chord), u32::from(chord.vkey)) }
}

pub fn register(window: isize, id: i32, chord: Chord) -> Result<Chord, HotkeyError> {
    let hwnd = (window != 0).then_some(HWND(window as *mut _));
    match try_register(hwnd, id, chord) {
        Ok(()) => Ok(chord),
        Err(err) if is_taken(&err) => {
            let Some(fallback) = chord.with_shift() else {
                return Err(HotkeyError::Taken);
            };
            match try_register(hwnd, id, fallback) {
                Ok(()) => Ok(fallback),
                Err(err) if is_taken(&err) => Err(HotkeyError::Taken),
                Err(err) => Err(HotkeyError::Os(err)),
            }
        }
        Err(err) => Err(HotkeyError::Os(err)),
    }
}

/// Registers `chord` strictly without silently falling back to a `Shift` variant
/// when the OS or Explorer already holds it (used for `Win+1..0`).
pub fn register_exact(window: isize, id: i32, chord: Chord) -> Result<(), HotkeyError> {
    let hwnd = (window != 0).then_some(HWND(window as *mut _));
    match try_register(hwnd, id, chord) {
        Ok(()) => Ok(()),
        Err(err) if is_taken(&err) => Err(HotkeyError::Taken),
        Err(err) => Err(HotkeyError::Os(err)),
    }
}

pub fn unregister(window: isize, id: i32) {
    let hwnd = (window != 0).then_some(HWND(window as *mut _));
    // SAFETY: Unregistering an unknown id is a harmless no-op in Win32.
    let _ = unsafe { UnregisterHotKey(hwnd, id) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use pixel_core::island::hotkey::parse;

    #[test]
    fn modifiers_map_to_the_windows_flags() -> Result<(), &'static str> {
        let base = parse("Ctrl+Alt+I").ok_or("base chord should parse")?;
        assert_eq!(flags(base).0, 0x4003);
        let all = parse("Ctrl+Alt+Shift+Win+I").ok_or("full chord should parse")?;
        assert_eq!(flags(all).0, 0x400F);
        Ok(())
    }

    #[test]
    #[ignore = "Registra un atajo global"]
    fn a_taken_chord_falls_back_to_shift() -> Result<(), Box<dyn std::error::Error>> {
        let base = parse("Ctrl+Alt+F12").ok_or("chord should parse")?;
        let first = register(0, 0x5101, base)?;
        assert_eq!(first, base);
        let second = register(0, 0x5102, base)?;
        assert_eq!(second, base.with_shift().ok_or("expected shift variant")?);
        unregister(0, 0x5102);
        unregister(0, 0x5101);
        Ok(())
    }
}
