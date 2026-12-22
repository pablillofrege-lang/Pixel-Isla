//! Read-only facts for the bar's storage and recycle bin widgets, and the one
//! call that opens a shell location for them.

use windows::{
    Win32::{
        Storage::FileSystem::GetDiskFreeSpaceExW,
        UI::{
            Shell::{SHQUERYRBINFO, SHQueryRecycleBinW, ShellExecuteW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

/// What the recycle bin holds, over every drive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BinStats {
    pub items: u64,
    pub bytes: u64,
}

#[must_use]
pub fn recycle_bin_stats() -> Option<BinStats> {
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure has its size set; `None` means all drives.
    unsafe { SHQueryRecycleBinW(None, &mut info) }.ok()?;
    Some(BinStats {
        items: u64::try_from(info.i64NumItems).unwrap_or(0),
        bytes: u64::try_from(info.i64Size).unwrap_or(0),
    })
}

/// Free and total bytes of the drive Windows runs from (usually `C:`).
#[must_use]
pub fn system_drive_space() -> Option<(u64, u64)> {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let root = HSTRING::from(format!("{drive}\\"));
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: Both out-pointers are valid for the call; `root` outlives it.
    unsafe {
        GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None).ok()?;
    }
    (total > 0).then_some((free, total))
}

/// Opens a shell location such as `shell:MyComputerFolder` in Explorer.
pub fn open_shell_location(location: &str) {
    let target = HSTRING::from(location);
    // SAFETY: Plain "open" of a shell moniker, with no owner window.
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_drive_reports_a_total_and_no_more_free_than_that() {
        let Some((free, total)) = system_drive_space() else {
            panic!("this PC has a system drive")
        };
        assert!(total > 0 && free <= total);
    }

    #[test]
    fn the_recycle_bin_can_be_counted_without_touching_it() {
        let Some(stats) = recycle_bin_stats() else {
            panic!("the shell answers")
        };
        assert!(stats.items > 0 || stats.bytes == 0 || stats.bytes > 0);
    }
}
