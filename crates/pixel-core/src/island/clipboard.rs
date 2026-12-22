//! Platform-independent clipboard history, classification, filtering, pinning, and snippets.

/// Maximum size in bytes stored for a single text clipboard entry (~100 KB).
pub const MAX_TEXT_BYTES: usize = 100 * 1024;

/// Truncates `text` to at most `max_bytes` UTF-8 bytes without splitting a character.
#[must_use]
pub fn truncate_text(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Link,
    Color,
    Code,
    Image,
    File,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipFilter {
    #[default]
    All,
    Text,
    Links,
    Images,
    Files,
    Pinned,
    Snippets,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipEntry {
    pub id: u64,
    pub kind: ClipKind,
    /// Main text content (text, URL, hex color, file path(s), or image filename).
    pub text: String,
    /// Optional image file name stored under `clipboard-images/`.
    pub image_file: Option<String>,
    /// Image dimensions `(width, height)` for `ClipKind::Image`.
    pub image_size: Option<(u32, u32)>,
    /// Parsed `(r, g, b)` for `ClipKind::Color`.
    pub color_rgb: Option<(u8, u8, u8)>,
    /// File paths for `ClipKind::File`.
    pub files: Vec<String>,
    /// Cached OCR text extracted from an image via Windows.Media.Ocr.
    pub ocr_text: Option<String>,
    pub pinned: bool,
    pub at_unix: u64,
}

impl ClipEntry {
    /// Short preview title for card/list display.
    #[must_use]
    pub fn title(&self) -> String {
        match self.kind {
            ClipKind::Image => match self.image_size {
                Some((w, h)) => format!("{w} × {h}"),
                None => "Imagen".to_owned(),
            },
            ClipKind::Color => {
                if let Some((r, g, b)) = self.color_rgb {
                    format!("#{r:02X}{g:02X}{b:02X}")
                } else {
                    self.text.trim().to_owned()
                }
            }
            ClipKind::Link => extract_domain(&self.text).unwrap_or_else(|| self.text.clone()),
            ClipKind::File => {
                if let Some(first) = self.files.first() {
                    let name = std::path::Path::new(first)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(first);
                    if self.files.len() > 1 {
                        format!("{name} (+{})", self.files.len() - 1)
                    } else {
                        name.to_owned()
                    }
                } else {
                    self.text.clone()
                }
            }
            ClipKind::Text | ClipKind::Code => {
                let first_line = self
                    .text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                first_line.chars().take(80).collect()
            }
        }
    }

    /// URL path portion for `ClipKind::Link`, e.g. `/prueba`.
    #[must_use]
    pub fn link_path(&self) -> Option<String> {
        let trimmed = self.text.trim();
        let rest = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))?;
        let idx = rest.find('/')?;
        let path = &rest[idx..];
        (!path.is_empty() && path != "/").then(|| path.chars().take(60).collect())
    }
}

/// Parses `#RGB`, `#RRGGBB`, or `rgb(r, g, b)` into `(r, g, b)`.
#[must_use]
pub fn parse_color(raw: &str) -> Option<(u8, u8, u8)> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some((r, g, b));
        }
        if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some((r, g, b));
        }
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r = parts[0].parse::<u8>().ok()?;
            let g = parts[1].parse::<u8>().ok()?;
            let b = parts[2].parse::<u8>().ok()?;
            return Some((r, g, b));
        }
    }
    None
}

#[must_use]
pub fn extract_domain(raw: &str) -> Option<String> {
    let s = raw.trim();
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))?;
    if rest.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let domain = host.split(':').next().unwrap_or("");
    if domain.is_empty() || (!domain.contains('.') && !domain.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    Some(domain.to_owned())
}

/// Classifies plain text into `Color`, `Link`, `Code`, or `Text`.
#[must_use]
pub fn classify_text(raw: &str) -> (ClipKind, Option<(u8, u8, u8)>) {
    if let Some(rgb) = parse_color(raw) {
        return (ClipKind::Color, Some(rgb));
    }
    if extract_domain(raw).is_some() {
        return (ClipKind::Link, None);
    }
    if looks_like_code(raw) {
        return (ClipKind::Code, None);
    }
    (ClipKind::Text, None)
}

#[must_use]
fn looks_like_code(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let first = trimmed.lines().next().unwrap_or("").trim();
    let prefixes = [
        "fn ",
        "pub fn ",
        "let ",
        "const ",
        "import ",
        "export ",
        "def ",
        "class ",
        "struct ",
        "enum ",
        "cd ",
        "git ",
        "cargo ",
        "npm ",
        "curl ",
        "SELECT ",
        "INSERT ",
        "UPDATE ",
        "DELETE ",
        "<?",
        "<!DOCTYPE",
        "<html",
        "#include",
    ];
    if prefixes.iter().any(|p| first.starts_with(p)) {
        return true;
    }
    let has_braces = trimmed.contains('{') && trimmed.contains('}');
    let has_semicolon_or_arrow =
        trimmed.contains("=>") || trimmed.contains("->") || trimmed.contains("();");
    let multiline_indent = trimmed.lines().count() >= 3
        && trimmed
            .lines()
            .any(|l| l.starts_with("    ") || l.starts_with('\t'));
    has_braces && (has_semicolon_or_arrow || multiline_indent)
}

/// Persistent clipboard history store (serialized and DPAPI-encrypted on disk).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardStore {
    next_id: u64,
    entries: Vec<ClipEntry>,
}

impl ClipboardStore {
    #[must_use]
    pub fn from_parts(next_id: u64, entries: Vec<ClipEntry>) -> Self {
        Self { next_id, entries }
    }

    #[must_use]
    pub fn next_id(&self) -> u64 {
        self.next_id
    }
    #[must_use]
    pub fn entries(&self) -> &[ClipEntry] {
        &self.entries
    }

    #[must_use]
    pub fn has_pinned(&self) -> bool {
        self.entries.iter().any(|e| e.pinned)
    }

    #[must_use]
    pub fn filtered(&self, filter: ClipFilter) -> Vec<&ClipEntry> {
        self.entries
            .iter()
            .filter(|e| match filter {
                ClipFilter::All => true,
                ClipFilter::Text => {
                    matches!(e.kind, ClipKind::Text | ClipKind::Code | ClipKind::Color)
                }
                ClipFilter::Links => e.kind == ClipKind::Link,
                ClipFilter::Images => e.kind == ClipKind::Image,
                ClipFilter::Files => e.kind == ClipKind::File,
                ClipFilter::Pinned => e.pinned,
                ClipFilter::Snippets => false,
            })
            .collect()
    }

    /// Inserts a text entry (auto-classified as Color, Link, Code, or Text).
    /// Truncates texts exceeding `MAX_TEXT_BYTES`. Moves duplicates to the front.
    /// Pinned items are not evicted by `max_unpinned`.
    /// Returns `(inserted_id, evicted_entries)`.
    pub fn push_text(
        &mut self,
        text: String,
        at_unix: u64,
        max_unpinned: usize,
    ) -> (Option<u64>, Vec<ClipEntry>) {
        if text.trim().is_empty() {
            return (None, Vec::new());
        }
        let text = truncate_text(text, MAX_TEXT_BYTES);
        let (kind, color_rgb) = classify_text(&text);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.kind == kind && e.text == text)
        {
            let mut existing = self.entries.remove(pos);
            existing.at_unix = at_unix;
            let id = existing.id;
            self.insert_ordered(existing);
            return (Some(id), Vec::new());
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.insert_ordered(ClipEntry {
            id,
            kind,
            text,
            image_file: None,
            image_size: None,
            color_rgb,
            files: Vec::new(),
            ocr_text: None,
            pinned: false,
            at_unix,
        });
        let evicted = self.enforce_limit(max_unpinned);
        (Some(id), evicted)
    }

    /// Inserts a file-drop clipboard entry.
    /// Returns `(inserted_id, evicted_entries)`.
    pub fn push_files(
        &mut self,
        files: Vec<String>,
        at_unix: u64,
        max_unpinned: usize,
    ) -> (Option<u64>, Vec<ClipEntry>) {
        if files.is_empty() {
            return (None, Vec::new());
        }
        let text = files.join("\n");
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.kind == ClipKind::File && e.files == files)
        {
            let mut existing = self.entries.remove(pos);
            existing.at_unix = at_unix;
            let id = existing.id;
            self.insert_ordered(existing);
            return (Some(id), Vec::new());
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.insert_ordered(ClipEntry {
            id,
            kind: ClipKind::File,
            text,
            image_file: None,
            image_size: None,
            color_rgb: None,
            files,
            ocr_text: None,
            pinned: false,
            at_unix,
        });
        let evicted = self.enforce_limit(max_unpinned);
        (Some(id), evicted)
    }

    /// Inserts an image entry pointing to a saved encrypted image under `clipboard-images/`.
    /// Returns `(inserted_id, evicted_entries)`.
    pub fn push_image(
        &mut self,
        image_file: String,
        width: u32,
        height: u32,
        at_unix: u64,
        max_unpinned: usize,
    ) -> (u64, Vec<ClipEntry>) {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.insert_ordered(ClipEntry {
            id,
            kind: ClipKind::Image,
            text: format!("{width} × {height}"),
            image_file: Some(image_file),
            image_size: Some((width, height)),
            color_rgb: None,
            files: Vec::new(),
            ocr_text: None,
            pinned: false,
            at_unix,
        });
        let evicted = self.enforce_limit(max_unpinned);
        (id, evicted)
    }

    pub fn toggle_pin(&mut self, id: u64) -> bool {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return false;
        };
        let mut entry = self.entries.remove(pos);
        entry.pinned = !entry.pinned;
        self.insert_ordered(entry);
        true
    }

    pub fn set_ocr_text(&mut self, id: u64, text: String) -> bool {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            entry.ocr_text = Some(text);
            true
        } else {
            false
        }
    }

    pub fn remove(&mut self, id: u64) -> Option<ClipEntry> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Clears all non-pinned entries (returns removed entries so caller can delete image files).
    pub fn clear_unpinned(&mut self) -> Vec<ClipEntry> {
        let mut removed = Vec::new();
        self.entries.retain(|e| {
            if e.pinned {
                true
            } else {
                removed.push(e.clone());
                false
            }
        });
        removed
    }

    /// Removes non-pinned entries older than `keep_hours` (`0` = keep forever).
    pub fn prune_expired(&mut self, now_unix: u64, keep_hours: u32) -> Vec<ClipEntry> {
        if keep_hours == 0 {
            return Vec::new();
        }
        let max_age = u64::from(keep_hours) * 3600;
        let mut removed = Vec::new();
        self.entries.retain(|e| {
            if e.pinned || now_unix.saturating_sub(e.at_unix) <= max_age {
                true
            } else {
                removed.push(e.clone());
                false
            }
        });
        removed
    }

    fn insert_ordered(&mut self, entry: ClipEntry) {
        if entry.pinned {
            self.entries.insert(0, entry);
        } else {
            let first_unpinned = self
                .entries
                .iter()
                .position(|e| !e.pinned)
                .unwrap_or(self.entries.len());
            self.entries.insert(first_unpinned, entry);
        }
    }

    fn enforce_limit(&mut self, max_unpinned: usize) -> Vec<ClipEntry> {
        let mut unpinned = 0usize;
        let mut evicted = Vec::new();
        self.entries.retain(|e| {
            if e.pinned {
                true
            } else {
                unpinned += 1;
                if unpinned <= max_unpinned {
                    true
                } else {
                    evicted.push(e.clone());
                    false
                }
            }
        });
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_colors_links_code_and_plain_text() {
        assert_eq!(
            classify_text("#FF8800"),
            (ClipKind::Color, Some((255, 136, 0)))
        );
        assert_eq!(
            classify_text("#f80"),
            (ClipKind::Color, Some((255, 136, 0)))
        );
        assert_eq!(
            classify_text("rgb(233, 0, 18)"),
            (ClipKind::Color, Some((233, 0, 18)))
        );
        assert_eq!(
            classify_text("https://example.com/prueba"),
            (ClipKind::Link, None)
        );
        assert_eq!(
            classify_text("fn main() { println!(\"hi\"); }"),
            (ClipKind::Code, None)
        );
        assert_eq!(classify_text("Hola mundo"), (ClipKind::Text, None));
    }

    #[test]
    fn pinned_items_stay_first_and_survive_limit_and_expiration() -> Result<(), &'static str> {
        let mut store = ClipboardStore::default();
        let (id1, ev1) = store.push_text("uno".into(), 100, 2);
        let id1 = id1.ok_or("push 1")?;
        assert!(ev1.is_empty());
        let (_id2, ev2) = store.push_text("dos".into(), 200, 2);
        assert!(ev2.is_empty());
        assert!(store.toggle_pin(id1));
        assert!(store.has_pinned());
        // Adding two more unpinned items should evict "dos" (returned!) but keep pinned "uno".
        let (_id3, ev3) = store.push_text("tres".into(), 300, 2);
        assert!(ev3.is_empty());
        let (_id4, ev4) = store.push_text("cuatro".into(), 400, 2);
        assert_eq!(ev4.len(), 1);
        assert_eq!(ev4[0].text, "dos");
        assert_eq!(store.entries().len(), 3);
        assert_eq!(store.entries()[0].text, "uno");
        assert!(store.entries()[0].pinned);

        // Expiring after 1 hour keeps pinned "uno" and removes old unpinned entries.
        let removed = store.prune_expired(100 + 7200, 1);
        assert_eq!(removed.len(), 2);
        assert_eq!(store.entries().len(), 1);
        assert_eq!(store.entries()[0].text, "uno");
        Ok(())
    }

    #[test]
    fn push_image_returns_evicted_image_for_cleanup() {
        let mut store = ClipboardStore::default();
        let (_id1, ev1) = store.push_image("clip_1.png.dat".into(), 100, 100, 10, 1);
        assert!(ev1.is_empty());
        let (_id2, ev2) = store.push_image("clip_2.png.dat".into(), 200, 200, 20, 1);
        assert_eq!(ev2.len(), 1);
        assert_eq!(ev2[0].image_file.as_deref(), Some("clip_1.png.dat"));
    }

    #[test]
    fn large_text_is_truncated_on_utf8_boundary() -> Result<(), &'static str> {
        let mut store = ClipboardStore::default();
        // Repeat a 2-byte UTF-8 char ('é') past MAX_TEXT_BYTES.
        let big = "é".repeat(MAX_TEXT_BYTES);
        let (id, _) = store.push_text(big, 100, 10);
        let id = id.ok_or("push big")?;
        let entry = store
            .entries()
            .iter()
            .find(|e| e.id == id)
            .ok_or("find big")?;
        assert!(entry.text.len() <= MAX_TEXT_BYTES);
        assert!(entry.text.len() >= MAX_TEXT_BYTES - 4);
        assert!(entry.text.chars().all(|c| c == 'é'));
        Ok(())
    }
}
