//! Helpers for photo, video and design work: the apps whose colours the night
//! light spoils, and when the island warns about it.

/// Programs (file name without `.exe`, lower case) where colour matters.
pub const COLOR_APPS: [&str; 14] = [
    "photoshop",
    "lightroom",
    "lightroomclassic",
    "premiere pro",
    "adobe premiere pro",
    "resolve",
    "captureone",
    "affinityphoto",
    "affinitydesigner",
    "affinitypublisher",
    "gimp-2.10",
    "gimp",
    "krita",
    "blender",
];

/// Whether `process` (an executable name such as `Photoshop.exe`) is one of them.
#[must_use]
pub fn is_color_app(process: &str) -> bool {
    let name = process.trim().to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    COLOR_APPS.contains(&stem) || stem.starts_with("gimp-")
}

/// Warns once each time a colour app comes to the front with the night light on.
#[derive(Debug, Default)]
pub struct NightLightGuard {
    warned_for: Option<String>,
}

impl NightLightGuard {
    /// The foreground app is now `process`. `true` = warn.
    pub fn check(&mut self, enabled: bool, night_light_on: bool, process: Option<&str>) -> bool {
        let Some(process) = process.filter(|p| is_color_app(p)) else {
            // Another app came forward: the next colour app warns again.
            self.warned_for = None;
            return false;
        };
        if !enabled || !night_light_on {
            return false;
        }
        let name = process.to_ascii_lowercase();
        if self.warned_for.as_deref() == Some(name.as_str()) {
            return false;
        }
        self.warned_for = Some(name);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_apps_are_recognised_by_file_name() {
        for app in [
            "Photoshop.exe",
            "Resolve.exe",
            "blender.exe",
            "gimp-2.10.exe",
            "Krita.EXE",
        ] {
            assert!(is_color_app(app), "{app}");
        }
        for app in ["chrome.exe", "notepad.exe", "", "photoshopper.exe"] {
            assert!(!is_color_app(app), "{app}");
        }
    }

    #[test]
    fn it_warns_once_per_visit_and_only_with_the_night_light_on() {
        let mut guard = NightLightGuard::default();
        assert!(
            !guard.check(true, false, Some("Photoshop.exe")),
            "night light off"
        );
        assert!(guard.check(true, true, Some("Photoshop.exe")));
        assert!(
            !guard.check(true, true, Some("Photoshop.exe")),
            "same visit"
        );
        assert!(!guard.check(true, true, Some("chrome.exe")));
        assert!(
            guard.check(true, true, Some("Photoshop.exe")),
            "a new visit"
        );
        assert!(!guard.check(false, true, Some("Krita.exe")), "setting off");
    }
}
