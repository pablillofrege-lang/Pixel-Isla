//! How other Pixel Isla processes talk to the running island.

use windows::{
    Win32::{
        Foundation::{CloseHandle, LPARAM, WPARAM},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        UI::WindowsAndMessaging::{FindWindowW, PostMessageW, RegisterWindowMessageW},
    },
    core::{PCWSTR, w},
};

pub const BAR_WINDOW_CLASS: PCWSTR = w!("PixelIsla.Bar");
pub const ISLAND_WINDOW_CLASS: PCWSTR = w!("PixelIsla.Island");
/// Muelle's own window classes, checked at startup so both apps never run side by side.
pub const MUELLE_DOCK_WINDOW_CLASS: PCWSTR = w!("MuelleWindow");
pub const MUELLE_ISLAND_WINDOW_CLASS: PCWSTR = w!("MuelleIslandWindow");
/// Name of the registered window message meaning "the configuration file changed".
pub const CONFIG_CHANGED: PCWSTR = w!("PixelIsla.ConfigChanged");

/// `true` if Pixel Isla's bar window is running in this session.
#[must_use]
pub fn bar_is_running() -> bool {
    // SAFETY: Read-only window lookup.
    unsafe { FindWindowW(BAR_WINDOW_CLASS, None).is_ok() }
}

/// `true` if an island window is running in this session, in any process.
#[must_use]
pub fn island_is_running() -> bool {
    // SAFETY: Read-only window lookup.
    unsafe { FindWindowW(ISLAND_WINDOW_CLASS, None).is_ok() }
}

/// `true` if Muelle (dock or island) is running in this session.
#[must_use]
pub fn muelle_is_running() -> bool {
    // SAFETY: Read-only window lookups.
    unsafe {
        FindWindowW(MUELLE_DOCK_WINDOW_CLASS, None).is_ok()
            || FindWindowW(MUELLE_ISLAND_WINDOW_CLASS, None).is_ok()
    }
}

/// Pure check: whether a process executable name belongs to another island
/// that takes the same keys. Both cannot listen at once, so ours steps back.
#[must_use]
pub fn is_other_island_exe(name: &str) -> bool {
    name.eq_ignore_ascii_case("NotchPixel.exe")
}

/// `true` if another island's process is currently running.
#[must_use]
pub fn other_island_is_running() -> bool {
    // SAFETY: Read-only Toolhelp32 process snapshot; handle is always closed.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if is_other_island_exe(&exe) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// Tells the running bar and/or standalone island to reload their configuration.
/// A window message instead of a file watcher: spends nothing while idle.
pub fn notify_config_changed() {
    // SAFETY: Looks up windows and posts a message without associated data.
    unsafe {
        let bar = FindWindowW(BAR_WINDOW_CLASS, None).ok();
        let island = FindWindowW(ISLAND_WINDOW_CLASS, None).ok();
        if bar.is_some() || island.is_some() {
            let message = RegisterWindowMessageW(CONFIG_CHANGED);
            if let Some(bar) = bar {
                let _ = PostMessageW(Some(bar), message, WPARAM(0), LPARAM(0));
            }
            if let Some(island) = island {
                let _ = PostMessageW(Some(island), message, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_island_process_name_matches_case_insensitively() {
        assert!(is_other_island_exe("NotchPixel.exe"));
        assert!(is_other_island_exe("notchpixel.exe"));
        assert!(!is_other_island_exe("pixel-isla.exe"));
    }
}
