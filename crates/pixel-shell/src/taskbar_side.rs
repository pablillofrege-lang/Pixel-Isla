//! «Ocultarla automáticamente cuando la isla está en un lateral»: turns on
//! Windows' own auto-hide for its taskbar, so it retreats until the pointer
//! touches the screen edge, without hiding it altogether.
//!
//! It shares the saved-original file with `taskbar::take_over`, so the same
//! `taskbar::give_back` (also what the watchdog runs after a crash) puts the
//! user's own auto-hide setting back.

use std::{env, fs, mem::size_of, path::Path, path::PathBuf};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::{
            Shell::{ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage},
            WindowsAndMessaging::FindWindowW,
        },
    },
    core::w,
};

fn state_file() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("PixelIsla")
        .join("taskbar-original")
}

fn appbar_data() -> APPBARDATA {
    // SAFETY: Read-only window lookup with a static string.
    let hwnd = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.unwrap_or_default();
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    }
}

fn autohide_enabled() -> bool {
    let mut data = appbar_data();
    // SAFETY: `data` is a valid APPBARDATA with its size set.
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) };
    state as u32 & ABS_AUTOHIDE != 0
}

fn set_autohide(enabled: bool) {
    let mut data = appbar_data();
    data.lParam = LPARAM(if enabled { ABS_AUTOHIDE as isize } else { 0 });
    // SAFETY: Same as above.
    unsafe { SHAppBarMessage(ABM_SETSTATE, &mut data) };
}

/// The decision, with the shell's calls passed in so it is tested without
/// touching the real taskbar. Returns whether auto-hide is on afterwards.
fn engage_with(
    shell_present: bool,
    file: &Path,
    autohide_now: impl Fn() -> bool,
    mut set: impl FnMut(bool),
) -> bool {
    // Without the shell there is no real original state to save.
    if !shell_present {
        return false;
    }
    if !file.exists() {
        let original = if autohide_now() { "1" } else { "0" };
        let saved = file
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(file, original));
        if saved.is_err() {
            // Never change the taskbar unless it can be put back.
            return false;
        }
    }
    if !autohide_now() {
        set(true);
    }
    true
}

/// Turns Windows' auto-hide on, saving the original setting first. Undo it with
/// `taskbar::give_back`.
pub fn engage() -> bool {
    // SAFETY: Read-only window lookup with a static string.
    let present =
        unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.is_ok_and(|h| h != HWND::default());
    engage_with(present, &state_file(), autohide_enabled, set_autohide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn temp_file(name: &str) -> PathBuf {
        env::temp_dir().join(format!("pixel-isla-side-{}-{name}", std::process::id()))
    }

    #[test]
    fn it_saves_the_original_setting_then_turns_auto_hide_on() {
        let file = temp_file("a");
        let _ = fs::remove_file(&file);
        let on = Cell::new(false);
        let engaged = engage_with(true, &file, || on.get(), |v| on.set(v));
        assert!(engaged && on.get());
        assert_eq!(fs::read_to_string(&file).ok().as_deref(), Some("0"));
        let _ = fs::remove_file(&file);
    }

    #[test]
    fn an_original_already_saved_is_never_overwritten() {
        let file = temp_file("b");
        let _ = fs::write(&file, "1");
        let on = Cell::new(true);
        assert!(engage_with(true, &file, || on.get(), |v| on.set(v)));
        assert_eq!(fs::read_to_string(&file).ok().as_deref(), Some("1"));
        let _ = fs::remove_file(&file);
    }

    #[test]
    fn without_the_shell_nothing_is_saved_or_changed() {
        let file = temp_file("c");
        let _ = fs::remove_file(&file);
        let touched = Cell::new(false);
        assert!(!engage_with(false, &file, || false, |_| touched.set(true)));
        assert!(!file.exists() && !touched.get());
    }

    #[test]
    fn a_setting_that_cannot_be_saved_is_not_changed() {
        // The parent of the file is a plain file, so the folder cannot be made.
        let blocker = temp_file("d");
        let _ = fs::remove_dir_all(&blocker);
        let _ = fs::write(&blocker, "blocker");
        let child = blocker.join("x").join("y");
        let touched = Cell::new(false);
        assert!(!engage_with(true, &child, || false, |_| touched.set(true)));
        assert!(!touched.get());
        let _ = fs::remove_file(&blocker);
    }
}
