//! Platform-independent Shelf (file drop tray) state and formatting.

use std::path::Path;

/// Maximum files held in the shelf at once.
pub const MAX_SHELF_ITEMS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileCategory {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Folder,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaMeta {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_secs: Option<u32>,
    pub bytes: u64,
}

impl MediaMeta {
    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let (Some(w), Some(h)) = (self.width, self.height) {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(secs) = self.duration_secs {
            let m = secs / 60;
            let s = secs % 60;
            parts.push(format!("{m}:{s:02}"));
        }
        parts.push(format_file_size(self.bytes));
        parts.join(" · ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfItem {
    pub path: String,
    pub name: String,
    pub ext_badge: String,
    pub category: FileCategory,
    pub is_dir: bool,
    pub media: Option<MediaMeta>,
}

impl ShelfItem {
    #[must_use]
    pub fn from_path(path: impl Into<String>, is_dir: bool, media: Option<MediaMeta>) -> Self {
        let path = path.into();
        let p = Path::new(&path);
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or(&path)
            .to_owned();
        let ext = if is_dir {
            "DIR".to_owned()
        } else {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_uppercase().chars().take(4).collect())
                .filter(|e: &String| !e.is_empty())
                .unwrap_or_else(|| "FILE".to_owned())
        };
        let category = if is_dir {
            FileCategory::Folder
        } else {
            classify_extension(&ext)
        };
        Self {
            path,
            name,
            ext_badge: ext,
            category,
            is_dir,
            media,
        }
    }

    /// Middle-truncates the filename (`prueba_....txt`).
    #[must_use]
    pub fn short_name(&self, max_chars: usize) -> String {
        middle_truncate(&self.name, max_chars)
    }
}

#[must_use]
pub fn classify_extension(ext_upper: &str) -> FileCategory {
    match ext_upper {
        "PNG" | "JPG" | "JPEG" | "WEBP" | "GIF" | "BMP" | "SVG" | "ICO" | "AVIF" | "HEIC" => {
            FileCategory::Image
        }
        "MP4" | "MOV" | "MKV" | "WEBM" | "AVI" | "WMV" | "M4V" => FileCategory::Video,
        "MP3" | "WAV" | "FLAC" | "OGG" | "AAC" | "M4A" | "OPUS" => FileCategory::Audio,
        "TXT" | "PDF" | "DOC" | "DOCX" | "MD" | "RTF" | "XLS" | "XLSX" | "PPT" | "PPTX" | "CSV" => {
            FileCategory::Document
        }
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" | "XZ" => FileCategory::Archive,
        "RS" | "TS" | "TSX" | "JS" | "JSX" | "PY" | "JSON" | "TOML" | "YAML" | "YML" | "HTML"
        | "CSS" | "C" | "CPP" | "H" | "CS" | "GO" | "JAVA" | "SH" | "PS1" => FileCategory::Code,
        _ => FileCategory::Other,
    }
}

/// Truncates `text` from the middle keeping prefix and suffix (including extension).
#[must_use]
pub fn middle_truncate(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return text.to_owned();
    }
    let tail = (max_chars / 2).min(5);
    let head = max_chars.saturating_sub(tail + 1);
    let prefix: String = chars[..head].iter().collect();
    let suffix: String = chars[chars.len() - tail..].iter().collect();
    format!("{prefix}…{suffix}")
}

#[must_use]
pub fn format_file_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Session-only store of file paths dropped on the island (never copies files on disk).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShelfStore {
    items: Vec<ShelfItem>,
}

impl ShelfStore {
    #[must_use]
    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Adds an item at the front, deduplicating case-insensitively by path.
    /// Returns `true` if the store changed.
    pub fn push(&mut self, item: ShelfItem) -> bool {
        if item.path.trim().is_empty() {
            return false;
        }
        if let Some(pos) = self
            .items
            .iter()
            .position(|existing| existing.path.eq_ignore_ascii_case(&item.path))
        {
            self.items.remove(pos);
        }
        self.items.insert(0, item);
        self.items.truncate(MAX_SHELF_ITEMS);
        true
    }

    pub fn remove_at(&mut self, index: usize) -> bool {
        if index < self.items.len() {
            self.items.remove(index);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        self.items.clear();
        true
    }

    #[must_use]
    pub fn all_paths(&self) -> Vec<String> {
        self.items.iter().map(|i| i.path.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_deduplicates_moves_to_front_and_caps_items() {
        let mut store = ShelfStore::default();
        assert!(store.push(ShelfItem::from_path(r"C:\tmp\a.txt", false, None)));
        assert!(store.push(ShelfItem::from_path(r"C:\tmp\b.png", false, None)));
        assert_eq!(store.len(), 2);
        assert_eq!(store.items()[0].ext_badge, "PNG");
        assert_eq!(store.items()[0].category, FileCategory::Image);
        // Re-adding a.txt (different case) moves it to the front without duplicating.
        assert!(store.push(ShelfItem::from_path(r"c:\tmp\A.TXT", false, None)));
        assert_eq!(store.len(), 2);
        assert_eq!(store.items()[0].ext_badge, "TXT");

        assert!(store.remove_at(0));
        assert_eq!(store.len(), 1);
        assert!(store.clear());
        assert!(store.is_empty());
        assert!(!store.clear());
    }

    #[test]
    fn middle_truncate_and_media_meta_format_cleanly() {
        assert_eq!(middle_truncate("a.txt", 12), "a.txt");
        assert_eq!(
            middle_truncate("prueba_estante_largo.txt", 14),
            "prueba_e…o.txt"
        );
        let meta = MediaMeta {
            width: Some(1920),
            height: Some(1080),
            duration_secs: Some(75),
            bytes: 3_145_728,
        };
        assert_eq!(meta.summary(), "1920×1080 · 1:15 · 3.0 MB");
    }
}
