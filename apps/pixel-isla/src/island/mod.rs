//! Standalone island component shared by `--island` mode and the dock.

pub mod face;
mod host;
pub mod ids;
pub mod module;
pub mod modules;
pub mod persist;
#[cfg(test)]
mod preview_franja_musica;
#[cfg(test)]
pub(crate) mod preview_tanda_a;
#[cfg(test)]
mod preview_tanda_c;
#[cfg(test)]
mod preview_tanda_d;
#[cfg(test)]
mod preview_tanda_e;
#[cfg(test)]
mod preview_tanda_e2;
#[cfg(test)]
mod preview_tanda_h;
pub mod registry;
pub mod scene;
pub mod standalone;
pub mod tabbar;

use anyhow::Result;
use pixel_config::IslandConfig;
use pixel_shell::island_link::ISLAND_WINDOW_CLASS;
use windows::Win32::{
    Foundation::HWND,
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId},
};

use crate::gfx::Gfx;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Placement {
    pub offset_x: i32,
    pub offset_y: i32,
    pub standalone: bool,
    /// The island of an extra screen (`all_monitors`): its own window and thread,
    /// without the global hotkeys and shared stores the first island owns.
    pub secondary: bool,
}

pub struct Island(host::Handle);

impl Island {
    pub fn create(gfx: &Gfx, config: &IslandConfig, placement: Placement) -> Result<Self> {
        host::create(gfx, config, placement).map(Self)
    }

    pub fn apply(&self, config: &IslandConfig) -> Result<()> {
        host::apply(config)
    }

    /// If `other` (an HWND) sits above the island, raises the island back on top.
    #[allow(dead_code)]
    pub fn keep_above(&self, other: isize) {
        host::keep_above(other);
    }

    /// `true` if there is an `ISLAND_WINDOW_CLASS` window belonging to another process.
    #[must_use]
    #[allow(dead_code)]
    pub fn running_elsewhere() -> bool {
        let mut owners = Vec::new();
        let mut after: Option<HWND> = None;
        for _ in 0..16 {
            // SAFETY: Read-only enumeration of top-level windows matching our class name.
            let Ok(hwnd) = (unsafe { FindWindowExW(None, after, ISLAND_WINDOW_CLASS, None) })
            else {
                break;
            };
            if hwnd.0.is_null() {
                break;
            }
            let mut pid = 0u32;
            // SAFETY: Reads the owning process id for a valid window handle.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            owners.push(pid);
            after = Some(hwnd);
        }
        // SAFETY: Always safe to query the current process id.
        let current = unsafe { GetCurrentProcessId() };
        other_process(&owners, current)
    }
}

#[allow(dead_code)]
fn other_process(owners: &[u32], current: u32) -> bool {
    owners.iter().any(|&pid| pid != 0 && pid != current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_windows_do_not_count_as_another_island() {
        assert!(!other_process(&[], 7));
        assert!(!other_process(&[7], 7));
        assert!(other_process(&[7, 9], 7));
    }
}
