//! Clipboard module:
//! - "Copiado" peek HUD (`ClipboardCopiedPeek`) via `AddClipboardFormatListener` (zero polling).
//! - Encrypted clipboard history tab (`ClipboardEnabled`): DPAPI-protected `clipboard.dat`,
//!   DPAPI-encrypted PNGs + downscaled thumbnails in `clipboard-images/`, DPAPI-encrypted
//!   `snippets.dat`, password-manager exclusion, filter chips, Cards & 2-column List views,
//!   pinning, and on-demand native Windows.Media.Ocr.
//! - All heavy I/O (clipboard reading, PNG encoding, thumbnailing, DPAPI encryption, OCR,
//!   disk writes, orphan cleanup) runs on a dedicated background worker thread that sleeps
//!   with 0 ms CPU when idle.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use pixel_core::island::{
    clipboard::{ClipEntry, ClipFilter, ClipKind, ClipboardStore},
    toast::PRIORITY_HUD,
};
use pixel_shell::{
    capture,
    clipboard_io::{self, ClipboardPayload},
    icons::IconImage,
};
use serde::{Deserialize, Serialize};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::DataExchange::{
            AddClipboardFormatListener, CountClipboardFormats, GetClipboardSequenceNumber,
            RemoveClipboardFormatListener,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
};

use crate::{
    gfx::{Canvas, TextStyle},
    island::{
        face::painted,
        ids::{KEY_COPIED, MSG_CLIPBOARD},
        module::{
            Badge, Cx, Effect, Icon, Module, Part, Pointer, Seen, Shared, TabId, TabInfo, Toast,
            ToastSize, Zone,
        },
    },
    strings::{self, Strings},
};

pub const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const TOAST_MS: u32 = 1300;
const GLYPH: char = crate::gfx::line_icons::CLIPBOARD;
pub const CONTENT_HEIGHT: f32 = 167.0;
const MARGIN: f32 = 16.0;
const CHIP_H: f32 = 22.0;
const CARD_W: f32 = 112.0;
const CARD_H: f32 = 128.0;
const CARD_GAP: f32 = 10.0;
const THUMB_MAX_W: u32 = 330;
const THUMB_MAX_H: u32 = 190;
const MAX_THUMB_CACHE: usize = 12;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(250);

static SUPPRESSED_SEQ: AtomicU32 = AtomicU32::new(0);
static SUPPRESS_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn now_ms() -> u64 {
    let epoch = EPOCH.get_or_init(Instant::now);
    (epoch.elapsed().as_millis() as u64).saturating_add(1)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn suppress_sequence(seq: u32) {
    if seq != 0 {
        SUPPRESSED_SEQ.store(seq, Ordering::Release);
    }
}

pub fn suppress_for(duration: Duration) {
    let until = now_ms().saturating_add(duration.as_millis() as u64);
    SUPPRESS_UNTIL_MS.store(until, Ordering::Release);
}

#[must_use]
fn is_suppressed_now(now: u64, until: u64) -> bool {
    until != 0 && now <= until
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/* ----------------------------------------------------- DPAPI Persistence */

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedEntry {
    id: u64,
    kind: String,
    text: String,
    image_file: Option<String>,
    image_size: Option<(u32, u32)>,
    color_rgb: Option<(u8, u8, u8)>,
    files: Vec<String>,
    ocr_text: Option<String>,
    pinned: bool,
    at_unix: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedClipboard {
    next_id: u64,
    entries: Vec<PersistedEntry>,
}

fn kind_to_str(k: ClipKind) -> &'static str {
    match k {
        ClipKind::Text => "text",
        ClipKind::Link => "link",
        ClipKind::Color => "color",
        ClipKind::Code => "code",
        ClipKind::Image => "image",
        ClipKind::File => "file",
    }
}

fn str_to_kind(s: &str) -> ClipKind {
    match s {
        "link" => ClipKind::Link,
        "color" => ClipKind::Color,
        "code" => ClipKind::Code,
        "image" => ClipKind::Image,
        "file" => ClipKind::File,
        _ => ClipKind::Text,
    }
}

fn clipboard_dir() -> PathBuf {
    pixel_config::default_path()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

pub fn clipboard_dat_path() -> PathBuf {
    clipboard_dir().join("clipboard.dat")
}

pub fn snippets_dat_path() -> PathBuf {
    clipboard_dir().join("snippets.dat")
}

pub fn clipboard_images_dir() -> PathBuf {
    clipboard_dir().join("clipboard-images")
}

/// Deletes `clipboard.dat` and `clipboard-images/` in a background thread when
/// clipboard history is disabled.
pub fn purge_persisted_data_async() {
    let dat = clipboard_dat_path();
    let imgs = clipboard_images_dir();
    let _ = thread::Builder::new()
        .name("pixel-clip-purge".into())
        .spawn(move || {
            clipboard_io::delete_all_clipboard_data(&dat, &imgs);
        });
}

/// Loads and DPAPI-decrypts `clipboard.dat` from `path`.
pub fn load_encrypted_store(path: &Path) -> ClipboardStore {
    let Ok(cipher) = fs::read(path) else {
        return ClipboardStore::default();
    };
    let Ok(plain) = clipboard_io::dpapi_unprotect(&cipher) else {
        return ClipboardStore::default();
    };
    let Ok(parsed): Result<PersistedClipboard, _> = serde_json::from_slice(&plain) else {
        return ClipboardStore::default();
    };
    let entries = parsed
        .entries
        .into_iter()
        .map(|e| ClipEntry {
            id: e.id,
            kind: str_to_kind(&e.kind),
            text: e.text,
            image_file: e.image_file,
            image_size: e.image_size,
            color_rgb: e.color_rgb,
            files: e.files,
            ocr_text: e.ocr_text,
            pinned: e.pinned,
            at_unix: e.at_unix,
        })
        .collect();
    ClipboardStore::from_parts(parsed.next_id, entries)
}

/// Serializes and DPAPI-encrypts `store` atomically to `path`.
pub fn save_encrypted_store(path: &Path, store: &ClipboardStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    }
    let payload = PersistedClipboard {
        next_id: store.next_id(),
        entries: store
            .entries()
            .iter()
            .map(|e| PersistedEntry {
                id: e.id,
                kind: kind_to_str(e.kind).to_owned(),
                text: e.text.clone(),
                image_file: e.image_file.clone(),
                image_size: e.image_size,
                color_rgb: e.color_rgb,
                files: e.files.clone(),
                ocr_text: e.ocr_text.clone(),
                pinned: e.pinned,
                at_unix: e.at_unix,
            })
            .collect(),
    };
    let json = serde_json::to_vec(&payload).map_err(|e| format!("json: {e}"))?;
    let cipher = clipboard_io::dpapi_protect(&json)?;
    let tmp = path.with_extension("dat.tmp");
    fs::write(&tmp, &cipher).map_err(|e| format!("write: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

fn encode_bgra_to_png_bytes(width: u32, height: u32, bgra: &[u8]) -> Option<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || bgra.len() < expected {
        return None;
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        let mut rgba = vec![0u8; expected];
        for (src, dst) in bgra[..expected]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
        writer.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

fn decode_png_bytes_to_bgra(png_bytes: &[u8]) -> Option<IconImage> {
    let decoder = png::Decoder::new(Cursor::new(png_bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let mut bgra = Vec::with_capacity((info.width as usize) * (info.height as usize) * 4);
    match info.color_type {
        png::ColorType::Rgba => {
            for px in raw.as_chunks::<4>().0 {
                bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        png::ColorType::Rgb => {
            for px in raw.as_chunks::<3>().0 {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        _ => return None,
    }
    Some(IconImage {
        width: info.width,
        height: info.height,
        bgra,
    })
}

/// Saves an image as DPAPI-encrypted PNG (`clip_<id>_<ts>.png.dat`) alongside a
/// DPAPI-encrypted downscaled thumbnail (`clip_<id>_<ts>.thumb.dat`).
pub fn save_clip_image_encrypted(
    dir: &Path,
    id: u64,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Option<(String, IconImage)> {
    fs::create_dir_all(dir).ok()?;
    let full_png = encode_bgra_to_png_bytes(width, height, bgra)?;
    let full_cipher = clipboard_io::dpapi_protect(&full_png).ok()?;
    let name = format!("clip_{id}_{}.png.dat", now_unix());
    let full_path = dir.join(&name);
    let tmp = full_path.with_extension("dat.tmp");
    fs::write(&tmp, &full_cipher).ok()?;
    fs::rename(&tmp, &full_path).ok()?;

    let (tw, th, thumb_bgra) =
        clipboard_io::downscale_bgra(width, height, bgra, THUMB_MAX_W, THUMB_MAX_H);
    if let Some(thumb_png) = encode_bgra_to_png_bytes(tw, th, &thumb_bgra)
        && let Ok(thumb_cipher) = clipboard_io::dpapi_protect(&thumb_png)
    {
        let thumb_path = dir.join(clipboard_io::thumb_name_for(&name));
        let ttmp = thumb_path.with_extension("dat.tmp");
        if fs::write(&ttmp, &thumb_cipher).is_ok() {
            let _ = fs::rename(&ttmp, &thumb_path);
        }
    }

    Some((
        name,
        IconImage {
            width: tw,
            height: th,
            bgra: thumb_bgra,
        },
    ))
}

/// Loads a full-resolution clipboard image (decrypting DPAPI if `.dat`, or legacy `.png`).
pub fn load_clip_image_encrypted(dir: &Path, filename: &str) -> Option<IconImage> {
    let raw = fs::read(dir.join(filename)).ok()?;
    let png_bytes = if filename.ends_with(".dat") {
        clipboard_io::dpapi_unprotect(&raw).ok()?
    } else {
        raw
    };
    decode_png_bytes_to_bgra(&png_bytes)
}

/// Loads the small downscaled thumbnail for `filename` (never decoding full 4K PNGs when
/// `.thumb.dat` exists). Falls back to downscaling the full image for legacy entries.
pub fn load_clip_thumb_encrypted(dir: &Path, filename: &str) -> Option<IconImage> {
    let thumb_path = dir.join(clipboard_io::thumb_name_for(filename));
    if let Ok(cipher) = fs::read(&thumb_path)
        && let Ok(png_bytes) = clipboard_io::dpapi_unprotect(&cipher)
        && let Some(img) = decode_png_bytes_to_bgra(&png_bytes)
    {
        return Some(img);
    }
    let full = load_clip_image_encrypted(dir, filename)?;
    let (tw, th, bgra) = clipboard_io::downscale_bgra(
        full.width,
        full.height,
        &full.bgra,
        THUMB_MAX_W,
        THUMB_MAX_H,
    );
    Some(IconImage {
        width: tw,
        height: th,
        bgra,
    })
}

fn delete_image_files_on_disk(dir: &Path, files: &[String]) {
    for file in files {
        let _ = fs::remove_file(dir.join(file));
        let _ = fs::remove_file(dir.join(clipboard_io::thumb_name_for(file)));
    }
}

fn image_files_from(entries: &[ClipEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|e| e.image_file.clone())
        .collect()
}

/* ----------------------------------------------------- Background Worker */

enum WorkerCmd {
    ReadClipboard {
        next_id_hint: u64,
    },
    LoadThumb {
        filename: String,
    },
    RunOcr {
        id: u64,
        image_file: String,
        owner: Option<isize>,
    },
    CopyImage {
        image_file: String,
        owner: Option<isize>,
    },
    SaveStore(ClipboardStore),
    SaveSnippets(Vec<String>),
    DeleteImages(Vec<String>),
    PruneOrphans(HashSet<String>),
    Shutdown,
}

enum WorkerEvent {
    CapturedText(String),
    CapturedFiles(Vec<String>),
    CapturedImage {
        filename: String,
        width: u32,
        height: u32,
        thumb: IconImage,
    },
    ThumbReady {
        filename: String,
        image: Option<IconImage>,
    },
    OcrReady {
        id: u64,
        text: Option<String>,
    },
}

struct ClipboardWorker {
    tx: Sender<WorkerCmd>,
    events: Arc<Mutex<VecDeque<WorkerEvent>>>,
    handle: Option<JoinHandle<()>>,
}

impl ClipboardWorker {
    fn spawn(hwnd_raw: isize) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let events = Arc::new(Mutex::new(VecDeque::new()));
        let events_bg = Arc::clone(&events);
        let dat_path = clipboard_dat_path();
        let snip_path = snippets_dat_path();
        let img_dir = clipboard_images_dir();

        let handle = thread::Builder::new()
            .name("pixel-clipboard".into())
            .spawn(move || {
                let notify = |ev: WorkerEvent| {
                    if let Ok(mut q) = events_bg.lock() {
                        q.push_back(ev);
                    }
                    if hwnd_raw != 0 {
                        // SAFETY: Posting our app message to the island window handle.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd_raw as *mut _)),
                                MSG_CLIPBOARD,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                };

                let mut pending_save: Option<ClipboardStore> = None;

                loop {
                    let cmd = if pending_save.is_some() {
                        match rx.recv_timeout(SAVE_DEBOUNCE) {
                            Ok(c) => c,
                            Err(RecvTimeoutError::Timeout) => {
                                if let Some(store) = pending_save.take() {
                                    let _ = save_encrypted_store(&dat_path, &store);
                                }
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(c) => c,
                            Err(_) => break,
                        }
                    };

                    match cmd {
                        WorkerCmd::ReadClipboard { next_id_hint } => {
                            let Some(payload) = clipboard_io::read_clipboard_payload(None) else {
                                continue;
                            };
                            match payload {
                                ClipboardPayload::Text(text) => {
                                    notify(WorkerEvent::CapturedText(text));
                                }
                                ClipboardPayload::Files(files) => {
                                    notify(WorkerEvent::CapturedFiles(files));
                                }
                                ClipboardPayload::Image {
                                    width,
                                    height,
                                    bgra,
                                } => {
                                    if let Some((filename, thumb)) = save_clip_image_encrypted(
                                        &img_dir,
                                        next_id_hint,
                                        width,
                                        height,
                                        &bgra,
                                    ) {
                                        notify(WorkerEvent::CapturedImage {
                                            filename,
                                            width,
                                            height,
                                            thumb,
                                        });
                                    }
                                }
                            }
                        }
                        WorkerCmd::LoadThumb { filename } => {
                            let image = load_clip_thumb_encrypted(&img_dir, &filename);
                            notify(WorkerEvent::ThumbReady { filename, image });
                        }
                        WorkerCmd::RunOcr {
                            id,
                            image_file,
                            owner,
                        } => {
                            let text =
                                load_clip_image_encrypted(&img_dir, &image_file).and_then(|img| {
                                    clipboard_io::ocr_bgra_image(img.width, img.height, &img.bgra)
                                });
                            if let Some(ref recognized) = text
                                && let Ok(seq) =
                                    clipboard_io::write_text_to_clipboard(owner, recognized)
                            {
                                suppress_sequence(seq);
                            }
                            notify(WorkerEvent::OcrReady { id, text });
                        }
                        WorkerCmd::CopyImage { image_file, owner } => {
                            if let Some(img) = load_clip_image_encrypted(&img_dir, &image_file)
                                && capture::copy_bgra_to_clipboard(
                                    owner, img.width, img.height, &img.bgra,
                                )
                                .is_ok()
                            {
                                // SAFETY: Read-only sequence query right after writing.
                                let seq = unsafe { GetClipboardSequenceNumber() };
                                suppress_sequence(seq);
                            }
                        }
                        WorkerCmd::SaveStore(store) => {
                            pending_save = Some(store);
                        }
                        WorkerCmd::SaveSnippets(snippets) => {
                            let _ = clipboard_io::save_encrypted_snippets(&snip_path, &snippets);
                        }
                        WorkerCmd::DeleteImages(files) => {
                            delete_image_files_on_disk(&img_dir, &files);
                        }
                        WorkerCmd::PruneOrphans(referenced) => {
                            let _ = clipboard_io::prune_orphan_files(&img_dir, &referenced);
                        }
                        WorkerCmd::Shutdown => {
                            if let Some(store) = pending_save.take() {
                                let _ = save_encrypted_store(&dat_path, &store);
                            }
                            break;
                        }
                    }
                }
            })
            .ok()?;

        Some(Self {
            tx,
            events,
            handle: Some(handle),
        })
    }

    fn send(&self, cmd: WorkerCmd) {
        let _ = self.tx.send(cmd);
    }

    fn drain_events(&self) -> Vec<WorkerEvent> {
        let Ok(mut q) = self.events.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }
}

impl Drop for ClipboardWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerCmd::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/* ----------------------------------------------------------- Module UI */

#[derive(Clone, Copy)]
struct CardHit {
    id: u64,
    card: Rect,
    pin: Rect,
    bookmark: Rect,
    delete: Rect,
    ocr: Option<Rect>,
}

pub struct ClipboardPeek {
    hwnd: Option<HWND>,
    worker: Option<ClipboardWorker>,
    last_seq: u32,
    filter: ClipFilter,
    list_view: bool,
    scroll: usize,
    hovered_id: Option<u64>,
    copied_id: Option<(u64, Instant)>,
    chip_hits: Vec<(ClipFilter, Rect)>,
    clear_rect: Option<Rect>,
    toggle_view_rect: Option<Rect>,
    next_arrow_rect: Option<Rect>,
    card_hits: Vec<CardHit>,
    snippet_hits: Vec<(usize, Rect)>,
    snippets: Vec<String>,
    thumb_cache: HashMap<String, IconImage>,
    thumb_order: VecDeque<String>,
    thumb_inflight: HashSet<String>,
}

impl ClipboardPeek {
    pub fn new() -> Self {
        Self {
            hwnd: None,
            worker: None,
            last_seq: 0,
            filter: ClipFilter::All,
            list_view: false,
            scroll: 0,
            hovered_id: None,
            copied_id: None,
            chip_hits: Vec::new(),
            clear_rect: None,
            toggle_view_rect: None,
            next_arrow_rect: None,
            card_hits: Vec::new(),
            snippet_hits: Vec::new(),
            snippets: Vec::new(),
            thumb_cache: HashMap::new(),
            thumb_order: VecDeque::new(),
            thumb_inflight: HashSet::new(),
        }
    }

    #[cfg(test)]
    pub fn set_list_view(&mut self, list_view: bool) {
        self.list_view = list_view;
    }

    fn should_announce(
        &mut self,
        seq: u32,
        suppressed_seq: u32,
        in_suppress_window: bool,
        has_formats: bool,
    ) -> bool {
        if seq == 0 || seq == self.last_seq {
            return false;
        }
        self.last_seq = seq;
        !in_suppress_window && seq != suppressed_seq && has_formats
    }

    fn insert_thumb_bounded(&mut self, filename: String, img: IconImage) {
        if !self.thumb_cache.contains_key(&filename) {
            self.thumb_order.push_back(filename.clone());
        }
        self.thumb_cache.insert(filename, img);
        while self.thumb_cache.len() > MAX_THUMB_CACHE {
            if let Some(oldest) = self.thumb_order.pop_front() {
                self.thumb_cache.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn persist_async(&self, store: &ClipboardStore) {
        if let Some(ref w) = self.worker {
            w.send(WorkerCmd::SaveStore(store.clone()));
        } else {
            let _ = save_encrypted_store(&clipboard_dat_path(), store);
        }
    }

    fn delete_images_async(&self, removed: &[ClipEntry]) {
        let files = image_files_from(removed);
        if files.is_empty() {
            return;
        }
        if let Some(ref w) = self.worker {
            w.send(WorkerCmd::DeleteImages(files));
        } else {
            delete_image_files_on_disk(&clipboard_images_dir(), &files);
        }
    }

    fn save_snippets_async(&self) {
        if let Some(ref w) = self.worker {
            w.send(WorkerCmd::SaveSnippets(self.snippets.clone()));
        } else {
            let _ = clipboard_io::save_encrypted_snippets(&snippets_dat_path(), &self.snippets);
        }
    }

    fn handle_worker_events(&mut self, cx: &mut Cx) {
        let Some(ref worker) = self.worker else {
            return;
        };
        let events = worker.drain_events();
        if events.is_empty() {
            return;
        }
        let now = now_unix();
        let max_items = cx.shared.config.clipboard.history_size as usize;
        let keep_hours = cx.shared.config.clipboard.keep_hours;
        let mut store_changed = false;
        let mut ui_changed = false;

        for ev in events {
            match ev {
                WorkerEvent::CapturedText(text) => {
                    let expired = cx.shared.clipboard.prune_expired(now, keep_hours);
                    self.delete_images_async(&expired);
                    let (_, evicted) = cx.shared.clipboard.push_text(text, now, max_items);
                    self.delete_images_async(&evicted);
                    store_changed = true;
                    ui_changed = true;
                }
                WorkerEvent::CapturedFiles(files) => {
                    let expired = cx.shared.clipboard.prune_expired(now, keep_hours);
                    self.delete_images_async(&expired);
                    let (_, evicted) = cx.shared.clipboard.push_files(files, now, max_items);
                    self.delete_images_async(&evicted);
                    store_changed = true;
                    ui_changed = true;
                }
                WorkerEvent::CapturedImage {
                    filename,
                    width,
                    height,
                    thumb,
                } => {
                    let expired = cx.shared.clipboard.prune_expired(now, keep_hours);
                    self.delete_images_async(&expired);
                    let (_, evicted) = cx.shared.clipboard.push_image(
                        filename.clone(),
                        width,
                        height,
                        now,
                        max_items,
                    );
                    self.delete_images_async(&evicted);
                    self.insert_thumb_bounded(filename, thumb);
                    store_changed = true;
                    ui_changed = true;
                }
                WorkerEvent::ThumbReady { filename, image } => {
                    self.thumb_inflight.remove(&filename);
                    if let Some(img) = image {
                        self.insert_thumb_bounded(filename, img);
                        ui_changed = true;
                    }
                }
                WorkerEvent::OcrReady { id, text } => {
                    if let Some(recognized) = text {
                        cx.shared.clipboard.set_ocr_text(id, recognized);
                        self.copied_id = Some((id, Instant::now()));
                        store_changed = true;
                        ui_changed = true;
                    }
                }
            }
        }
        if store_changed {
            self.persist_async(&cx.shared.clipboard);
        }
        if ui_changed {
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
        }
    }
}

impl Default for ClipboardPeek {
    fn default() -> Self {
        Self::new()
    }
}

pub fn toast_for(text: &Strings) -> Toast {
    Toast {
        key: KEY_COPIED,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Badge(Badge::CopiedCheck),
        title: text.island_copied.to_owned(),
        body: String::new(),
        meter: None,
        indicator: None,
        open_tab: None,
        log: false,
    }
}

fn kind_header_color(kind: ClipKind) -> (Color, Color) {
    let c = |a, r, g, b| Color {
        A: a,
        R: r,
        G: g,
        B: b,
    };
    match kind {
        ClipKind::Image => (c(255, 22, 68, 38), c(255, 48, 209, 88)),
        ClipKind::Color => (c(255, 92, 34, 52), c(255, 255, 90, 130)),
        ClipKind::Link => (c(255, 24, 58, 92), c(255, 86, 178, 255)),
        ClipKind::Code => (c(255, 58, 38, 92), c(255, 191, 138, 255)),
        ClipKind::File => (c(255, 84, 54, 24), c(255, 255, 169, 64)),
        ClipKind::Text => (c(255, 59, 59, 58), c(255, 200, 198, 194)),
    }
}

fn kind_glyph(kind: ClipKind) -> char {
    match kind {
        ClipKind::Image => '\u{EB9F}',
        ClipKind::Color => '\u{E790}',
        ClipKind::Link => '\u{E774}',
        ClipKind::Code => '\u{E756}',
        ClipKind::File => '\u{E8B7}',
        ClipKind::Text => 'T',
    }
}

fn kind_label(kind: ClipKind, t: &strings::TandaDText) -> &'static str {
    match kind {
        ClipKind::Image => t.clip_kind_image,
        ClipKind::Color => t.clip_kind_color,
        ClipKind::Link => t.clip_kind_link,
        ClipKind::Code => t.clip_kind_code,
        ClipKind::File => t.clip_kind_file,
        ClipKind::Text => t.clip_kind_text,
    }
}

fn age_label(at_unix: u64, now: u64, s: &Strings) -> String {
    let diff = now.saturating_sub(at_unix);
    if diff < 60 {
        s.island_now.to_owned()
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else {
        format!("{}d", diff / 86_400)
    }
}

/// Draws a crisp bookmark ribbon icon centered at `(cx, cy)`.
fn draw_bookmark_icon(k: &Canvas<'_>, cx: f32, cy: f32, size: f32, color: Color) -> Result<()> {
    let hw = size * 0.34;
    let hh = size * 0.44;
    let sw = (size * 0.11).max(1.0);
    let top = cy - hh;
    let bot = cy + hh;
    let notch = cy + hh * 0.42;
    k.line(cx - hw, top, cx + hw, top, sw, color)?;
    k.line(cx - hw, top, cx - hw, bot, sw, color)?;
    k.line(cx + hw, top, cx + hw, bot, sw, color)?;
    k.line(cx - hw, bot, cx, notch, sw, color)?;
    k.line(cx + hw, bot, cx, notch, sw, color)?;
    Ok(())
}

/// Draws a crisp "T" icon centered at `(cx, cy)` so text chips/rows never render `Ꭿ`.
fn draw_text_t_icon(k: &Canvas<'_>, cx: f32, cy: f32, size: f32, color: Color) -> Result<()> {
    let style = TextStyle {
        size,
        bold: true,
        mono: false,
        color,
    };
    let (tw, th) = k.measure("T", style, size * 2.0)?;
    k.text("T", style, cx - tw * 0.5, cy - th * 0.5, tw + 2.0)?;
    Ok(())
}

impl Module for ClipboardPeek {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.list_view = cx.shared.config.clipboard.list_view;

        // Load DPAPI-encrypted snippets, migrating any legacy plaintext snippets from config.json.
        let mut snippets = clipboard_io::load_encrypted_snippets(&snippets_dat_path());
        if !cx.shared.config.clipboard.snippets.is_empty() {
            let mut migrated = false;
            for legacy in &cx.shared.config.clipboard.snippets {
                if !legacy.trim().is_empty() && !snippets.contains(legacy) {
                    snippets.push(legacy.clone());
                    migrated = true;
                }
            }
            if migrated {
                let _ = clipboard_io::save_encrypted_snippets(&snippets_dat_path(), &snippets);
            }
            // Clear plaintext snippets from config.json so secrets don't sit unencrypted.
            cx.shared.config.clipboard.snippets.clear();
            let _ = pixel_config::update_preferences(
                &pixel_config::default_path(),
                serde_json::Map::from_iter([(
                    "island".into(),
                    serde_json::json!({ "clipboard": { "snippets": [] } }),
                )]),
            );
        }
        self.snippets = snippets;

        if cx.shared.config.clipboard.enabled && cx.shared.clipboard.entries().is_empty() {
            let mut loaded = load_encrypted_store(&clipboard_dat_path());
            let removed = loaded.prune_expired(now_unix(), cx.shared.config.clipboard.keep_hours);
            delete_image_files_on_disk(&clipboard_images_dir(), &image_files_from(&removed));
            cx.shared.clipboard = loaded;
        }

        let hwnd = cx.shared.hwnd;
        if hwnd.is_invalid() {
            return Ok(());
        }
        self.worker = ClipboardWorker::spawn(hwnd.0 as isize);

        // Clean up any orphan image files in the background on startup.
        if let Some(ref w) = self.worker {
            let referenced: HashSet<String> = cx
                .shared
                .clipboard
                .entries()
                .iter()
                .filter_map(|e| e.image_file.clone())
                .collect();
            w.send(WorkerCmd::PruneOrphans(referenced));
        }

        // SAFETY: Read-only sequence query and standard listener registration for our window.
        unsafe {
            self.last_seq = GetClipboardSequenceNumber();
            if AddClipboardFormatListener(hwnd).is_ok() {
                self.hwnd = Some(hwnd);
            }
        }
        Ok(())
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        shared.config.clipboard.enabled.then_some(TabInfo {
            id: TabId::Clipboard,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        if !seen.card {
            self.hovered_id = None;
            self.thumb_cache.clear();
            self.thumb_order.clear();
            self.thumb_inflight.clear();
        } else if cx.shared.config.clipboard.enabled {
            // Reload encrypted snippets in case Settings deleted/edited one.
            self.snippets = clipboard_io::load_encrypted_snippets(&snippets_dat_path());
            // Prune expired entries on tab open so old entries don't linger past keep_hours.
            let removed = cx
                .shared
                .clipboard
                .prune_expired(now_unix(), cx.shared.config.clipboard.keep_hours);
            if !removed.is_empty() {
                self.delete_images_async(&removed);
                self.persist_async(&cx.shared.clipboard);
            }
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_CLIPBOARD {
            self.handle_worker_events(cx);
            return Ok(());
        }
        if msg != WM_CLIPBOARDUPDATE {
            return Ok(());
        }
        // SAFETY: Fast read-only clipboard queries on the UI thread (zero blocking I/O).
        let (seq, has_formats) =
            unsafe { (GetClipboardSequenceNumber(), CountClipboardFormats() > 0) };
        let suppressed_seq = SUPPRESSED_SEQ.load(Ordering::Acquire);
        let in_window = is_suppressed_now(now_ms(), SUPPRESS_UNTIL_MS.load(Ordering::Acquire));
        if !self.should_announce(seq, suppressed_seq, in_window, has_formats) {
            return Ok(());
        }
        if cx.shared.config.hud.copied {
            cx.effects.push(Effect::Toast(toast_for(strings::text())));
        }
        if !cx.shared.config.clipboard.enabled {
            return Ok(());
        }
        // Offload clipboard reading, PNG encoding, thumbnailing, and DPAPI encryption to worker.
        if let Some(ref w) = self.worker {
            let next_id_hint = cx.shared.clipboard.next_id().saturating_add(1);
            w.send(WorkerCmd::ReadClipboard { next_id_hint });
        }
        Ok(())
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let (width, height) = (width.max(1.0), height.max(1.0));
        let s = cx.shared.scale.max(0.01);
        let td = strings::tanda_d();
        let st = strings::text();
        let now = now_unix();

        self.chip_hits.clear();
        self.card_hits.clear();
        self.snippet_hits.clear();
        self.clear_rect = None;
        self.toggle_view_rect = None;
        self.next_arrow_rect = None;

        let has_pinned = cx.shared.clipboard.has_pinned();
        if self.filter == ClipFilter::Pinned && !has_pinned {
            self.filter = ClipFilter::All;
        }
        let mut filters = vec![
            (ClipFilter::All, GLYPH, td.clip_all),
            (ClipFilter::Text, 'T', td.clip_text),
            (ClipFilter::Links, '\u{E774}', td.clip_links),
            (ClipFilter::Images, '\u{EB9F}', td.clip_images),
            (ClipFilter::Files, '\u{E8B7}', td.clip_files),
        ];
        if has_pinned {
            filters.push((ClipFilter::Pinned, '\u{E718}', td.clip_pinned));
        }
        // Only the kinds there is something of.
        let store = &cx.shared.clipboard;
        filters.retain(|&(f, ..)| {
            f == ClipFilter::All || f == self.filter || !store.filtered(f).is_empty()
        });
        filters.push((ClipFilter::Snippets, '\u{E728}', td.clip_snippets));

        let active_filter = self.filter;
        let list_view = self.list_view;
        let hovered_id = self.hovered_id;
        let copied_recent = self
            .copied_id
            .filter(|(_, t)| t.elapsed() < Duration::from_secs(2))
            .map(|(id, _)| id);
        let filtered: Vec<ClipEntry> = cx
            .shared
            .clipboard
            .filtered(active_filter)
            .into_iter()
            .cloned()
            .collect();
        let snippets = self.snippets.clone();
        let scroll = self.scroll;
        let page = if list_view { 6 } else { 3 };

        // Request ONLY thumbnails for the currently visible slice (never decode all entries!).
        let img_dir = clipboard_images_dir();
        let mut to_load = Vec::new();
        for entry in filtered.iter().skip(scroll).take(page) {
            if let Some(ref f) = entry.image_file
                && !self.thumb_cache.contains_key(f)
                && !self.thumb_inflight.contains(f)
            {
                to_load.push(f.clone());
            }
        }
        for f in to_load {
            if let Some(ref w) = self.worker {
                self.thumb_inflight.insert(f.clone());
                w.send(WorkerCmd::LoadThumb { filename: f });
            } else if let Some(img) = load_clip_thumb_encrypted(&img_dir, &f) {
                // Synchronous preview/test fallback when running without an HWND worker.
                self.insert_thumb_bounded(f, img);
            }
        }

        // Most recent unpinned entry gets the white outline.
        let newest_unpinned_id = filtered.iter().find(|e| !e.pinned).map(|e| e.id);
        let thumbs = &self.thumb_cache;

        let mut chip_hits = Vec::new();
        let mut card_hits = Vec::new();
        let mut snippet_hits = Vec::new();
        let mut clear_rect = None;
        let mut toggle_rect = None;
        let mut next_rect = None;

        let white = |a: u8| crate::gfx::ui_text_alpha(a);

        let visual = painted(&cx.shared.gfx, width, height, |k| {
            // Top filter chip strip.
            let mut cx_pos = MARGIN * s;
            let cy_pos = 0.0;
            let chip_h = CHIP_H * s;
            for &(f, glyph, label) in &filters {
                let active = f == active_filter;
                let w = if active {
                    let style = TextStyle {
                        size: 11.5 * s,
                        bold: false,
                        mono: false,
                        color: crate::gfx::ui_surface_body(),
                    };
                    let (lw, _) = k.measure(label, style, 90.0 * s)?;
                    (lw + 31.0 * s).min(110.0 * s)
                } else {
                    26.0 * s
                };
                let bg = if active { white(240) } else { white(14) };
                let fg = if active {
                    crate::gfx::ui_surface_body()
                } else {
                    white(195)
                };
                k.fill_rounded(cx_pos, cy_pos, w, chip_h, chip_h * 0.5, bg)?;
                let icx = if active {
                    cx_pos + 13.0 * s
                } else {
                    cx_pos + w * 0.5
                };
                let icy = cy_pos + chip_h * 0.5;
                match f {
                    ClipFilter::Text => draw_text_t_icon(k, icx, icy, 13.0 * s, fg)?,
                    ClipFilter::Snippets => draw_bookmark_icon(k, icx, icy, 12.5 * s, fg)?,
                    _ => k.glyph(glyph, 12.5 * s, fg, icx, icy)?,
                }
                if active {
                    let style = TextStyle {
                        size: 11.5 * s,
                        bold: false,
                        mono: false,
                        color: fg,
                    };
                    k.text_at(label, style, (cx_pos + 22.0 * s, icy), 0.0, w - 26.0 * s)?;
                }
                chip_hits.push((
                    f,
                    Rect {
                        x: cx_pos,
                        y: cy_pos,
                        w,
                        h: chip_h,
                    },
                ));
                cx_pos += w + 4.0 * s;
            }

            // Right actions: "Vaciar" + Cards/List toggle icon (grid in cards view, cards in list view).
            let toggle_w = 24.0 * s;
            let toggle_x = width - MARGIN * s - toggle_w;
            let view_glyph = if list_view { '\u{E8A1}' } else { '\u{F0E2}' };
            k.glyph(
                view_glyph,
                13.5 * s,
                white(215),
                toggle_x + toggle_w * 0.5,
                cy_pos + chip_h * 0.5,
            )?;
            toggle_rect = Some(Rect {
                x: toggle_x,
                y: cy_pos,
                w: toggle_w,
                h: chip_h,
            });

            let clear_style = TextStyle {
                size: 11.5 * s,
                bold: false,
                mono: false,
                color: white(170),
            };
            let (cw, _) = k.measure(td.clip_clear, clear_style, 60.0 * s)?;
            let clear_x = toggle_x - cw - 12.0 * s;
            k.text_at(
                td.clip_clear,
                clear_style,
                (clear_x, cy_pos + chip_h * 0.5),
                0.0,
                cw,
            )?;
            clear_rect = Some(Rect {
                x: clear_x - 4.0 * s,
                y: cy_pos,
                w: cw + 8.0 * s,
                h: chip_h,
            });

            let body_y = cy_pos + chip_h + 6.0 * s;
            let body_h = (height - body_y - 11.0 * s).max(40.0);

            if active_filter == ClipFilter::Snippets {
                if snippets.is_empty() {
                    k.text(
                        td.clip_snippets_empty,
                        TextStyle {
                            size: 12.5 * s,
                            bold: true,
                            mono: false,
                            color: white(210),
                        },
                        MARGIN * s,
                        body_y + 34.0 * s,
                        width - 2.0 * MARGIN * s,
                    )?;
                    k.text(
                        td.clip_snippets_hint,
                        TextStyle {
                            size: 10.5 * s,
                            bold: false,
                            mono: false,
                            color: white(125),
                        },
                        MARGIN * s,
                        body_y + 54.0 * s,
                        width - 2.0 * MARGIN * s,
                    )?;
                } else {
                    let col_w = (width - 2.0 * MARGIN * s - 8.0 * s) * 0.5;
                    let row_h = 38.0 * s;
                    for (idx, snip) in snippets.iter().enumerate().skip(scroll).take(6) {
                        let slot = idx - scroll;
                        let col = slot % 2;
                        let row = slot / 2;
                        let rx = MARGIN * s + col as f32 * (col_w + 8.0 * s);
                        let ry = body_y + row as f32 * (row_h + 6.0 * s);
                        k.fill_rounded(rx, ry, col_w, row_h, 9.0 * s, white(16))?;
                        k.text(
                            snip,
                            TextStyle {
                                size: 10.5 * s,
                                bold: false,
                                mono: false,
                                color: white(230),
                            },
                            rx + 10.0 * s,
                            ry + 11.0 * s,
                            col_w - 20.0 * s,
                        )?;
                        snippet_hits.push((
                            idx,
                            Rect {
                                x: rx,
                                y: ry,
                                w: col_w,
                                h: row_h,
                            },
                        ));
                    }
                }
            } else if filtered.is_empty() {
                k.text(
                    td.clip_empty,
                    TextStyle {
                        size: 12.0 * s,
                        bold: false,
                        mono: false,
                        color: white(130),
                    },
                    MARGIN * s,
                    body_y + 42.0 * s,
                    width - 2.0 * MARGIN * s,
                )?;
            } else if list_view {
                // 2-column row-major list view matching 05_vista_lista.png.
                let col_w = (width - 2.0 * MARGIN * s - 8.0 * s) * 0.5;
                let row_h = 38.0 * s;
                for (vis, entry) in filtered.iter().skip(scroll).take(6).enumerate() {
                    let col = vis % 2;
                    let row = vis / 2;
                    let rx = MARGIN * s + col as f32 * (col_w + 8.0 * s);
                    let ry = body_y + row as f32 * (row_h + 6.0 * s);
                    let is_newest = newest_unpinned_id == Some(entry.id);
                    k.fill_rounded(rx, ry, col_w, row_h, 9.0 * s, white(15))?;
                    if is_newest {
                        k.stroke_rounded(rx, ry, col_w, row_h, 9.0 * s, 1.4 * s, white(230))?;
                    }
                    let (hdr_bg, hdr_fg) = kind_header_color(entry.kind);
                    let icon_sz = 24.0 * s;
                    let ix = rx + 7.0 * s;
                    let iy = ry + (row_h - icon_sz) * 0.5;
                    if let Some((r, g, b)) = entry.color_rgb {
                        k.fill_rounded(
                            ix,
                            iy,
                            icon_sz,
                            icon_sz,
                            6.0 * s,
                            Color {
                                A: 255,
                                R: r,
                                G: g,
                                B: b,
                            },
                        )?;
                    } else if entry.kind == ClipKind::Image
                        && let Some(img) = entry.image_file.as_ref().and_then(|f| thumbs.get(f))
                    {
                        k.image(img, ix, iy, icon_sz, icon_sz, 5.0 * s)?;
                    } else if entry.kind == ClipKind::Text {
                        k.fill_rounded(ix, iy, icon_sz, icon_sz, 6.0 * s, hdr_bg)?;
                        draw_text_t_icon(
                            k,
                            ix + icon_sz * 0.5,
                            iy + icon_sz * 0.5,
                            12.0 * s,
                            hdr_fg,
                        )?;
                    } else {
                        k.fill_rounded(ix, iy, icon_sz, icon_sz, 6.0 * s, hdr_bg)?;
                        k.glyph(
                            kind_glyph(entry.kind),
                            11.5 * s,
                            hdr_fg,
                            ix + icon_sz * 0.5,
                            iy + icon_sz * 0.5,
                        )?;
                    }
                    let tx = ix + icon_sz + 8.0 * s;
                    let tw = col_w - icon_sz - 30.0 * s;
                    k.text(
                        &entry.title(),
                        TextStyle {
                            size: 10.5 * s,
                            bold: true,
                            mono: entry.kind == ClipKind::Code,
                            color: white(240),
                        },
                        tx,
                        ry + 5.0 * s,
                        tw,
                    )?;
                    let sub = if copied_recent == Some(entry.id) {
                        td.clip_copied_check.to_owned()
                    } else {
                        format!(
                            "{} · {}",
                            kind_label(entry.kind, td),
                            age_label(entry.at_unix, now, st)
                        )
                    };
                    k.text(
                        &sub,
                        TextStyle {
                            size: 9.0 * s,
                            bold: is_newest,
                            mono: false,
                            color: white(if is_newest { 215 } else { 135 }),
                        },
                        tx,
                        ry + 20.0 * s,
                        tw,
                    )?;
                    if entry.pinned {
                        k.glyph(
                            '\u{E718}',
                            10.0 * s,
                            Color {
                                A: 255,
                                R: 255,
                                G: 159,
                                B: 10,
                            },
                            rx + col_w - 12.0 * s,
                            ry + row_h * 0.5,
                        )?;
                    }
                    let full = Rect {
                        x: rx,
                        y: ry,
                        w: col_w,
                        h: row_h,
                    };
                    let pin_r = Rect {
                        x: rx + col_w - 22.0 * s,
                        y: ry,
                        w: 22.0 * s,
                        h: row_h,
                    };
                    card_hits.push(CardHit {
                        id: entry.id,
                        card: full,
                        pin: pin_r,
                        bookmark: Rect {
                            x: 0.0,
                            y: 0.0,
                            w: 0.0,
                            h: 0.0,
                        },
                        delete: Rect {
                            x: 0.0,
                            y: 0.0,
                            w: 0.0,
                            h: 0.0,
                        },
                        ocr: None,
                    });
                }
            } else {
                // Horizontal card carousel matching 05_portapapeles_todo.png.
                let cw = CARD_W * s;
                let ch = body_h.min(CARD_H * s);
                let gap = CARD_GAP * s;
                for (vis, entry) in filtered.iter().skip(scroll).take(3).enumerate() {
                    let cx_card = MARGIN * s + vis as f32 * (cw + gap);
                    let cy_card = body_y;
                    let is_newest = newest_unpinned_id == Some(entry.id);
                    let is_hovered = hovered_id == Some(entry.id);
                    let hit = paint_card(
                        k,
                        entry,
                        cx_card,
                        cy_card,
                        cw,
                        ch,
                        s,
                        is_newest,
                        is_hovered,
                        copied_recent == Some(entry.id),
                        now,
                        td,
                        st,
                        entry.image_file.as_ref().and_then(|f| thumbs.get(f)),
                    )?;
                    card_hits.push(hit);
                }
                if filtered.len() > scroll + 3 {
                    let r = 13.0 * s;
                    let ax = width - MARGIN * s - r;
                    let ay = body_y + ch * 0.5;
                    k.fill_circle(
                        ax,
                        ay,
                        r,
                        Color {
                            A: 230,
                            R: 40,
                            G: 40,
                            B: 44,
                        },
                    )?;
                    k.stroke_circle(ax, ay, r, 1.0 * s, white(60))?;
                    k.glyph('\u{E76C}', 10.0 * s, white(240), ax, ay)?;
                    next_rect = Some(Rect {
                        x: ax - r,
                        y: ay - r,
                        w: r * 2.0,
                        h: r * 2.0,
                    });
                }
            }
            Ok(())
        })?;

        self.chip_hits = chip_hits;
        self.card_hits = card_hits;
        self.snippet_hits = snippet_hits;
        self.clear_rect = clear_rect;
        self.toggle_view_rect = toggle_rect;
        self.next_arrow_rect = next_rect;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        match event {
            Pointer::Move { x, y } => {
                let next = self
                    .card_hits
                    .iter()
                    .find(|h| h.card.contains(x, y))
                    .map(|h| h.id);
                if next != self.hovered_id {
                    self.hovered_id = next;
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                }
                Ok(false)
            }
            Pointer::Leave => {
                if self.hovered_id.take().is_some() {
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                }
                Ok(false)
            }
            Pointer::Down { x, y } => {
                for &(f, r) in &self.chip_hits {
                    if r.contains(x, y) {
                        self.filter = f;
                        self.scroll = 0;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                        return Ok(true);
                    }
                }
                if self.toggle_view_rect.is_some_and(|r| r.contains(x, y)) {
                    self.list_view = !self.list_view;
                    self.scroll = 0;
                    cx.shared.config.clipboard.list_view = self.list_view;
                    #[cfg(not(test))]
                    crate::island::persist::enqueue(
                        crate::island::persist::SaveOp::ClipboardListView(self.list_view),
                    );
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                    return Ok(true);
                }
                if self.clear_rect.is_some_and(|r| r.contains(x, y)) {
                    let removed = cx.shared.clipboard.clear_unpinned();
                    self.delete_images_async(&removed);
                    self.persist_async(&cx.shared.clipboard);
                    self.scroll = 0;
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                    return Ok(true);
                }
                if self.next_arrow_rect.is_some_and(|r| r.contains(x, y)) {
                    self.scroll += 1;
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                    return Ok(true);
                }
                for &(idx, r) in &self.snippet_hits {
                    if r.contains(x, y)
                        && let Some(snip) = self.snippets.get(idx)
                    {
                        if let Ok(seq) = clipboard_io::write_text_to_clipboard(
                            Some(cx.shared.hwnd.0 as isize),
                            snip,
                        ) {
                            suppress_sequence(seq);
                        }
                        return Ok(true);
                    }
                }
                for hit in &self.card_hits {
                    if hit.delete.w > 0.0 && hit.delete.contains(x, y) {
                        if let Some(removed) = cx.shared.clipboard.remove(hit.id) {
                            self.delete_images_async(&[removed]);
                            self.persist_async(&cx.shared.clipboard);
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                        }
                        return Ok(true);
                    }
                    if hit.pin.w > 0.0 && hit.pin.contains(x, y) {
                        if cx.shared.clipboard.toggle_pin(hit.id) {
                            self.persist_async(&cx.shared.clipboard);
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                        }
                        return Ok(true);
                    }
                    if hit.bookmark.w > 0.0 && hit.bookmark.contains(x, y) {
                        if let Some(entry) = cx
                            .shared
                            .clipboard
                            .entries()
                            .iter()
                            .find(|e| e.id == hit.id)
                            && !entry.text.trim().is_empty()
                            && !self.snippets.contains(&entry.text)
                        {
                            self.snippets.push(entry.text.clone());
                            self.save_snippets_async();
                        }
                        return Ok(true);
                    }
                    if hit.ocr.is_some_and(|r| r.contains(x, y)) {
                        if let Some(entry) = cx
                            .shared
                            .clipboard
                            .entries()
                            .iter()
                            .find(|e| e.id == hit.id)
                        {
                            let hwnd_raw = Some(cx.shared.hwnd.0 as isize);
                            if let Some(ref ocr) = entry.ocr_text {
                                if let Ok(seq) =
                                    clipboard_io::write_text_to_clipboard(hwnd_raw, ocr)
                                {
                                    suppress_sequence(seq);
                                }
                                self.copied_id = Some((hit.id, Instant::now()));
                                cx.effects
                                    .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                            } else if let Some(ref image_file) = entry.image_file
                                && let Some(ref w) = self.worker
                            {
                                // On-demand OCR in background thread (never blocks UI).
                                w.send(WorkerCmd::RunOcr {
                                    id: hit.id,
                                    image_file: image_file.clone(),
                                    owner: hwnd_raw,
                                });
                            }
                        }
                        return Ok(true);
                    }
                    if hit.card.contains(x, y) {
                        if let Some(entry) = cx
                            .shared
                            .clipboard
                            .entries()
                            .iter()
                            .find(|e| e.id == hit.id)
                        {
                            let hwnd_raw = Some(cx.shared.hwnd.0 as isize);
                            match entry.kind {
                                ClipKind::File => {
                                    if let Ok(seq) = clipboard_io::write_files_to_clipboard(
                                        hwnd_raw,
                                        &entry.files,
                                    ) {
                                        suppress_sequence(seq);
                                    }
                                }
                                ClipKind::Image => {
                                    if let Some(ref f) = entry.image_file
                                        && let Some(ref w) = self.worker
                                    {
                                        w.send(WorkerCmd::CopyImage {
                                            image_file: f.clone(),
                                            owner: hwnd_raw,
                                        });
                                    }
                                }
                                _ => {
                                    if let Ok(seq) =
                                        clipboard_io::write_text_to_clipboard(hwnd_raw, &entry.text)
                                    {
                                        suppress_sequence(seq);
                                    }
                                }
                            }
                            self.copied_id = Some((hit.id, Instant::now()));
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
                        }
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Pointer::Up { .. } => Ok(false),
        }
    }

    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        if !matches!(zone, Zone::Card { .. }) {
            return Ok(false);
        }
        let total = if self.filter == ClipFilter::Snippets {
            self.snippets.len()
        } else {
            cx.shared.clipboard.filtered(self.filter).len()
        };
        let page = if self.list_view { 6 } else { 3 };
        if total <= page {
            return Ok(false);
        }
        let max_scroll = total.saturating_sub(page);
        let next = if notches < 0 {
            (self.scroll + 1).min(max_scroll)
        } else {
            self.scroll.saturating_sub(1)
        };
        if next != self.scroll {
            self.scroll = next;
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Clipboard)));
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
fn persist_clipboard_list_view(
    path: &Path,
    list_view: bool,
) -> Result<(), pixel_config::ConfigError> {
    crate::island::persist::persist_clipboard_list_view(path, list_view)
}

#[allow(clippy::too_many_arguments)]
fn paint_card(
    k: &Canvas<'_>,
    entry: &ClipEntry,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    is_newest: bool,
    is_hovered: bool,
    copied: bool,
    now: u64,
    td: &strings::TandaDText,
    st: &Strings,
    thumb: Option<&IconImage>,
) -> Result<CardHit> {
    let white = crate::gfx::ui_text_alpha;
    let radius = 15.0 * s;
    let hdr_h = 22.0 * s;
    let (hdr_bg, hdr_fg) = kind_header_color(entry.kind);

    // Card base.
    k.fill_rounded(
        x,
        y,
        w,
        h,
        radius,
        Color {
            A: 255,
            R: 28,
            G: 28,
            B: 29,
        },
    )?;
    // Colored top header bar.
    k.fill_rounded(x, y, w, hdr_h + 6.0 * s, radius, hdr_bg)?;
    // Body fill.
    k.fill_rounded(
        x,
        y + hdr_h,
        w,
        h - hdr_h,
        radius,
        if let Some((r, g, b)) = entry.color_rgb {
            Color {
                A: 255,
                R: r,
                G: g,
                B: b,
            }
        } else {
            Color {
                A: 255,
                R: 28,
                G: 28,
                B: 29,
            }
        },
    )?;

    // Header icon + kind label + age.
    if entry.kind == ClipKind::Text {
        draw_text_t_icon(k, x + 12.0 * s, y + hdr_h * 0.5, 10.0 * s, hdr_fg)?;
    } else {
        k.glyph(
            kind_glyph(entry.kind),
            10.0 * s,
            hdr_fg,
            x + 12.0 * s,
            y + hdr_h * 0.5,
        )?;
    }
    k.text(
        kind_label(entry.kind, td),
        TextStyle {
            size: 9.5 * s,
            bold: true,
            mono: false,
            color: hdr_fg,
        },
        x + 21.0 * s,
        y + 5.5 * s,
        w * 0.48,
    )?;
    let age = if is_newest {
        format!("• {}", st.island_now)
    } else {
        age_label(entry.at_unix, now, st)
    };
    let age_style = TextStyle {
        size: 8.5 * s,
        bold: is_newest,
        mono: false,
        color: white(if is_newest { 240 } else { 155 }),
    };
    let (aw, _) = k.measure(&age, age_style, w * 0.45)?;
    k.text(&age, age_style, x + w - aw - 7.0 * s, y + 6.0 * s, aw + 2.0)?;

    // Body content by kind.
    let body_y = y + hdr_h + 6.0 * s;
    let footer_h = 20.0 * s;
    let content_h = (h - hdr_h - footer_h - 10.0 * s).max(20.0);

    match entry.kind {
        ClipKind::Image => {
            if let Some(img) = thumb {
                k.image(
                    img,
                    x + 4.0 * s,
                    y + hdr_h + 2.0 * s,
                    w - 8.0 * s,
                    content_h + 4.0 * s,
                    4.0 * s,
                )?;
            } else {
                k.glyph(
                    '\u{EB9F}',
                    24.0 * s,
                    white(90),
                    x + w * 0.5,
                    body_y + content_h * 0.5,
                )?;
            }
        }
        ClipKind::Color => {
            let (r, g, b) = entry.color_rgb.unwrap_or((128, 128, 128));
            let luma = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
            let ink = if luma > 135.0 {
                Color {
                    A: 235,
                    R: 18,
                    G: 18,
                    B: 20,
                }
            } else {
                white(245)
            };
            k.text(
                &entry.title(),
                TextStyle {
                    size: 11.0 * s,
                    bold: true,
                    mono: true,
                    color: ink,
                },
                x + 8.0 * s,
                y + h - footer_h - 16.0 * s,
                w - 16.0 * s,
            )?;
        }
        ClipKind::Link => {
            k.text(
                &entry.title(),
                TextStyle {
                    size: 11.5 * s,
                    bold: true,
                    mono: false,
                    color: white(240),
                },
                x + 8.0 * s,
                body_y + 2.0 * s,
                w - 16.0 * s,
            )?;
            if let Some(path) = entry.link_path() {
                k.text(
                    &path,
                    TextStyle {
                        size: 9.5 * s,
                        bold: false,
                        mono: false,
                        color: white(150),
                    },
                    x + 8.0 * s,
                    body_y + 18.0 * s,
                    w - 16.0 * s,
                )?;
            }
        }
        ClipKind::Code => {
            k.text(
                &entry.title(),
                TextStyle {
                    size: 9.5 * s,
                    bold: false,
                    mono: true,
                    color: white(220),
                },
                x + 8.0 * s,
                body_y + 2.0 * s,
                w - 16.0 * s,
            )?;
        }
        ClipKind::File => {
            k.glyph('\u{E8B7}', 22.0 * s, hdr_fg, x + w * 0.5, body_y + 24.0 * s)?;
            k.text(
                &entry.title(),
                TextStyle {
                    size: 9.5 * s,
                    bold: false,
                    mono: false,
                    color: white(225),
                },
                x + 8.0 * s,
                body_y + 44.0 * s,
                w - 16.0 * s,
            )?;
        }
        ClipKind::Text => {
            k.text(
                &entry.title(),
                TextStyle {
                    size: 10.5 * s,
                    bold: false,
                    mono: false,
                    color: white(230),
                },
                x + 8.0 * s,
                body_y + 2.0 * s,
                w - 16.0 * s,
            )?;
        }
    }

    // Bottom footer strip (dark translucent bar with metadata or hover action icons).
    let fy = y + h - footer_h;
    k.fill_rounded(
        x,
        fy,
        w,
        footer_h,
        0.0,
        Color {
            A: 220,
            R: 22,
            G: 22,
            B: 26,
        },
    )?;

    let mut ocr_rect = None;
    let btn_w = 20.0 * s;
    let del_r = Rect {
        x: x + w - btn_w - 4.0 * s,
        y: fy,
        w: btn_w,
        h: footer_h,
    };
    let pin_r = Rect {
        x: del_r.x - btn_w,
        y: fy,
        w: btn_w,
        h: footer_h,
    };
    let bm_r = Rect {
        x: pin_r.x - btn_w,
        y: fy,
        w: btn_w,
        h: footer_h,
    };

    if copied {
        k.text(
            td.clip_copied_check,
            TextStyle {
                size: 9.5 * s,
                bold: true,
                mono: false,
                color: Color {
                    A: 255,
                    R: 48,
                    G: 209,
                    B: 88,
                },
            },
            x + 8.0 * s,
            fy + 3.5 * s,
            w - 16.0 * s,
        )?;
    } else if is_hovered {
        draw_bookmark_icon(
            k,
            bm_r.x + btn_w * 0.5,
            fy + footer_h * 0.5,
            10.0 * s,
            white(200),
        )?;
        k.glyph(
            '\u{E718}',
            9.5 * s,
            if entry.pinned {
                Color {
                    A: 255,
                    R: 255,
                    G: 159,
                    B: 10,
                }
            } else {
                white(200)
            },
            pin_r.x + btn_w * 0.5,
            fy + footer_h * 0.5,
        )?;
        k.glyph(
            '\u{E711}',
            9.0 * s,
            white(200),
            del_r.x + btn_w * 0.5,
            fy + footer_h * 0.5,
        )?;
        // On-demand OCR button shown on hover for every image card.
        if entry.kind == ClipKind::Image {
            let or = Rect {
                x: x + 4.0 * s,
                y: fy + 2.0 * s,
                w: (bm_r.x - x - 6.0 * s).max(20.0),
                h: footer_h - 4.0 * s,
            };
            k.fill_rounded(or.x, or.y, or.w, or.h, 4.0 * s, white(24))?;
            k.text(
                td.clip_copy_ocr,
                TextStyle {
                    size: 8.0 * s,
                    bold: true,
                    mono: false,
                    color: white(235),
                },
                or.x + 3.0 * s,
                or.y + 2.0 * s,
                or.w - 4.0 * s,
            )?;
            ocr_rect = Some(or);
        }
    } else {
        let foot = match entry.kind {
            ClipKind::Image => entry.title(),
            ClipKind::Link => entry.title(),
            ClipKind::Text | ClipKind::Code => td
                .clip_chars
                .replace("{n}", &entry.text.chars().count().to_string()),
            ClipKind::Color => String::new(),
            ClipKind::File => {
                if entry.files.len() == 1 {
                    td.shelf_file_one.to_owned()
                } else {
                    td.shelf_files_many
                        .replace("{n}", &entry.files.len().to_string())
                }
            }
        };
        if !foot.is_empty() {
            k.text(
                &foot,
                TextStyle {
                    size: 8.5 * s,
                    bold: false,
                    mono: false,
                    color: white(145),
                },
                x + 8.0 * s,
                fy + 4.0 * s,
                w - 28.0 * s,
            )?;
        }
        if entry.pinned {
            k.glyph(
                '\u{E718}',
                9.5 * s,
                Color {
                    A: 255,
                    R: 255,
                    G: 159,
                    B: 10,
                },
                x + w - 12.0 * s,
                fy + footer_h * 0.5,
            )?;
        }
    }

    // White outline around the newest unpinned card.
    if is_newest {
        k.stroke_rounded(x, y, w, h, radius, 1.5 * s, white(235))?;
    }

    Ok(CardHit {
        id: entry.id,
        card: Rect { x, y, w, h },
        pin: pin_r,
        bookmark: bm_r,
        delete: del_r,
        ocr: ocr_rect,
    })
}

impl Drop for ClipboardPeek {
    fn drop(&mut self) {
        self.worker = None;
        if let Some(hwnd) = self.hwnd.take() {
            // SAFETY: Matches `AddClipboardFormatListener` on the same window.
            unsafe {
                let _ = RemoveClipboardFormatListener(hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pixel_config::Language;

    use super::*;
    use crate::strings::text_in;

    #[test]
    fn copied_toast_uses_c1() {
        let es = text_in(Language::Es);
        let toast = toast_for(es);
        assert_eq!(toast.title, "Copiado");
        assert_eq!(toast.duration_ms, 1300);
        assert!(matches!(toast.icon, Icon::Badge(Badge::CopiedCheck)));
        assert!(matches!(toast.size, ToastSize::Hud));
        assert!(!toast.log);
    }

    #[test]
    fn duplicate_suppressed_window_and_empty_clipboard_are_ignored() {
        let mut peek = ClipboardPeek::new();
        assert!(!peek.should_announce(0, 0, false, true));
        assert!(peek.should_announce(10, 0, false, true));
        assert!(!peek.should_announce(10, 0, false, true));
        assert!(!peek.should_announce(11, 11, false, true));
        assert!(!peek.should_announce(12, 11, true, true));
        assert!(!peek.should_announce(13, 11, false, false));
        assert!(peek.should_announce(14, 11, false, true));
    }

    #[test]
    fn suppress_window_boundary_is_exact() {
        assert!(!is_suppressed_now(100, 0));
        assert!(is_suppressed_now(100, 1100));
        assert!(is_suppressed_now(1100, 1100));
        assert!(!is_suppressed_now(1101, 1100));
    }

    #[test]
    fn encrypted_clipboard_store_round_trips_on_disk_with_dpapi() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-clip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("clipboard.dat");

        let mut store = ClipboardStore::default();
        let (id, _) = store.push_text("#FF8800".into(), 1000, 20);
        let id = id.ok_or_else(|| "push".to_owned())?;
        store.toggle_pin(id);
        let _ = store.push_text("https://example.com/prueba".into(), 1001, 20);
        save_encrypted_store(&path, &store)?;

        // File on disk must NOT contain plaintext.
        let raw = fs::read(&path).map_err(|e| e.to_string())?;
        assert!(!String::from_utf8_lossy(&raw).contains("example.com"));

        let loaded = load_encrypted_store(&path);
        assert_eq!(loaded, store);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn encrypted_image_and_thumbnail_are_ciphered_and_bounded() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-clipimg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // 800x400 solid orange image.
        let mut bgra = vec![0u8; 800 * 400 * 4];
        for px in bgra.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[0, 136, 255, 255]);
        }
        let (name, thumb) = save_clip_image_encrypted(&dir, 42, 800, 400, &bgra)
            .ok_or_else(|| "save encrypted image".to_owned())?;
        assert!(name.ends_with(".png.dat"));
        assert!(thumb.width <= THUMB_MAX_W && thumb.height <= THUMB_MAX_H);

        // Ciphertext on disk must NOT start with the PNG signature.
        let disk_full = fs::read(dir.join(&name)).map_err(|e| e.to_string())?;
        assert!(!disk_full.starts_with(b"\x89PNG"));
        let disk_thumb =
            fs::read(dir.join(clipboard_io::thumb_name_for(&name))).map_err(|e| e.to_string())?;
        assert!(!disk_thumb.starts_with(b"\x89PNG"));

        let loaded_thumb =
            load_clip_thumb_encrypted(&dir, &name).ok_or_else(|| "load thumb".to_owned())?;
        assert_eq!(
            (loaded_thumb.width, loaded_thumb.height),
            (thumb.width, thumb.height)
        );

        let loaded_full =
            load_clip_image_encrypted(&dir, &name).ok_or_else(|| "load full".to_owned())?;
        assert_eq!((loaded_full.width, loaded_full.height), (800, 400));

        // Cache eviction stays within MAX_THUMB_CACHE.
        let mut peek = ClipboardPeek::new();
        for i in 0..(MAX_THUMB_CACHE + 5) {
            peek.insert_thumb_bounded(
                format!("f_{i}.png.dat"),
                IconImage {
                    width: 2,
                    height: 2,
                    bgra: vec![0; 16],
                },
            );
        }
        assert_eq!(peek.thumb_cache.len(), MAX_THUMB_CACHE);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn toggle_view_persists_list_view_without_clobbering_other_settings() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-clip-view-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let mut initial = pixel_config::Config::default();
        initial.island.clipboard.history_size = 25;
        initial.island.clipboard.list_view = false;
        pixel_config::save(&path, &initial).map_err(|e| e.to_string())?;

        persist_clipboard_list_view(&path, true).map_err(|e| e.to_string())?;
        let loaded = pixel_config::load(&path)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing config".to_owned())?;
        assert!(loaded.island.clipboard.list_view);
        assert_eq!(loaded.island.clipboard.history_size, 25);

        persist_clipboard_list_view(&path, false).map_err(|e| e.to_string())?;
        let loaded = pixel_config::load(&path)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing config".to_owned())?;
        assert!(!loaded.island.clipboard.list_view);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
