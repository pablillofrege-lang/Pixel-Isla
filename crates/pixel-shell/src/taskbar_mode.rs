//! Windows' own setting for taskbars on several screens ("Show taskbar apps
//! on"), read for the bar's «Como Windows» choice.

use windows::{
    Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    core::w,
};

/// What Windows does with the apps of a second screen's taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiMonitorMode {
    /// Every taskbar shows every app (Windows' default).
    AllTaskbars,
    /// The main taskbar shows every app; the others only the windows on their screen.
    MainAndWhereOpen,
    /// Every taskbar shows only the windows open on its own screen.
    WhereOpen,
}

impl MultiMonitorMode {
    /// From the `MMTaskbarMode` registry value; a missing or unknown one is the default.
    #[must_use]
    pub fn from_registry(value: Option<u32>) -> Self {
        match value {
            Some(1) => Self::MainAndWhereOpen,
            Some(2) => Self::WhereOpen,
            _ => Self::AllTaskbars,
        }
    }

    /// Whether the taskbar of one screen shows only its own screen's windows.
    #[must_use]
    pub fn filters_by_screen(self, is_main_taskbar: bool) -> bool {
        match self {
            Self::AllTaskbars => false,
            Self::MainAndWhereOpen => !is_main_taskbar,
            Self::WhereOpen => true,
        }
    }
}

/// Reads the current setting.
#[must_use]
pub fn read() -> MultiMonitorMode {
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `data` and `size` are valid for the call and sized for a DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            w!("MMTaskbarMode"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
    };
    MultiMonitorMode::from_registry(status.is_ok().then_some(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_registry_values_and_a_missing_one_map_to_their_modes() {
        assert_eq!(
            MultiMonitorMode::from_registry(Some(0)),
            MultiMonitorMode::AllTaskbars
        );
        assert_eq!(
            MultiMonitorMode::from_registry(Some(1)),
            MultiMonitorMode::MainAndWhereOpen
        );
        assert_eq!(
            MultiMonitorMode::from_registry(Some(2)),
            MultiMonitorMode::WhereOpen
        );
        assert_eq!(
            MultiMonitorMode::from_registry(None),
            MultiMonitorMode::AllTaskbars
        );
        assert_eq!(
            MultiMonitorMode::from_registry(Some(9)),
            MultiMonitorMode::AllTaskbars
        );
    }

    #[test]
    fn only_the_non_main_taskbars_filter_in_main_and_where_open() {
        assert!(!MultiMonitorMode::AllTaskbars.filters_by_screen(false));
        assert!(!MultiMonitorMode::MainAndWhereOpen.filters_by_screen(true));
        assert!(MultiMonitorMode::MainAndWhereOpen.filters_by_screen(false));
        assert!(MultiMonitorMode::WhereOpen.filters_by_screen(true));
    }

    #[test]
    fn reading_the_real_setting_never_fails() {
        let _ = read();
    }
}
