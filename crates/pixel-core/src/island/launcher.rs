//! Platform-independent Launcher, Gallery, Eyedropper, and Screen Recording models.

use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LauncherView {
    #[default]
    Home,
    Gallery(GalleryTab),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GalleryTab {
    Screenshots,
    Snips,
    Recordings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GalleryItem {
    pub path: String,
    pub name: String,
    pub kind: GalleryTab,
    pub bytes: u64,
    pub modified_unix: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EyedropperColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl EyedropperColor {
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    #[must_use]
    pub fn rgb(self) -> String {
        format!("rgb({},{},{})", self.r, self.g, self.b)
    }

    /// Formats the eyedropper toast text:
    /// `#E90012 rgb(233,0,18) copiado` (or `copied` in English).
    #[must_use]
    pub fn toast_line(self, copied_word: &str) -> String {
        format!("{} {} {}", self.hex(), self.rgb(), copied_word)
    }
}

/// Derives a short display label from an application/file path for a Launcher slot.
#[must_use]
pub fn slot_label(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    Path::new(trimmed)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .chars()
        .take(14)
        .collect()
}

/// Formats elapsed recording time as `M:SS` (e.g. `0:05`, `12:34`).
#[must_use]
pub fn format_rec_elapsed(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eyedropper_formats_exact_string() {
        let c = EyedropperColor {
            r: 233,
            g: 0,
            b: 18,
        };
        assert_eq!(c.hex(), "#E90012");
        assert_eq!(c.rgb(), "rgb(233,0,18)");
        assert_eq!(c.toast_line("copied"), "#E90012 rgb(233,0,18) copied");
        assert_eq!(c.toast_line("copiado"), "#E90012 rgb(233,0,18) copiado");
    }

    #[test]
    fn slot_label_and_recording_timer_format_cleanly() {
        assert_eq!(slot_label(r"C:\Program Files\App\Spotify.exe"), "Spotify");
        assert_eq!(slot_label(""), "");
        assert_eq!(format_rec_elapsed(5), "0:05");
        assert_eq!(format_rec_elapsed(125), "2:05");
    }
}
