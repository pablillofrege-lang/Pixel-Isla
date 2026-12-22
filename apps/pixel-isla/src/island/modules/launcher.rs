//! Launcher tab (`LauncherPanel`):
//! - Top row: Capture, Snip, Record (with red dot / active Stop state).
//! - Bottom row: 6 customizable app/file slots (`LaunchApps[6]`) with dashed borders when empty,
//!   real Shell app icons when filled, and per-slot hotkeys.
//! - Inline Gallery view (Captures / Snips / Recordings) with async scanning, downscaled
//!   thumbnails, play ▶ overlay on videos, hover actions (Copy / Folder / Open), and grid view.
//! - Screen recording with real monotonic timestamps, WASAPI loopback + mic audio, 2 h / 2 GB
//!   limits, thin red line at top edge of screen, non-blocking stop,
//!   visible error/mic toasts, `WM_ENDSESSION` finalize, and automatic open in Recordings on stop.
//! - Interactive fullscreen region snip overlay (`Esc` cancels), saving + copying + Shelf + toast.
//! - Eyedropper (`Ctrl+Alt+C`) toast `#RRGGBB rgb(r,g,b) copiado` / `copied`.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsStr,
    fs::{self, File},
    io::BufWriter,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
};

use anyhow::Result;
use chrono::Local;
use pixel_core::island::{
    launcher::{EyedropperColor, GalleryItem, GalleryTab, LauncherView, slot_label},
    toast::{PRIORITY_HUD, PRIORITY_NOTICE},
};
use pixel_shell::{
    capture, clipboard_io,
    icons::{self, IconImage},
    recorder::{
        self, RecordEvent, RecordOptions, RecordStopReason, RecordingIndicatorBar, ScreenRecorder,
    },
};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::DataExchange::GetClipboardSequenceNumber,
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL, WM_ENDSESSION},
        },
    },
    core::{PCWSTR, w},
};

use crate::{
    gfx::TextStyle,
    island::{
        face::painted,
        ids::{KEY_COLOR_PICK, MSG_RECORDER, MSG_SNIP, next_notice_key},
        module::{
            Badge, Command, Cx, Effect, Icon, Module, Part, Pointer, Seen, Shared, TabId, TabInfo,
            Toast, ToastSize,
        },
        modules::{clipboard, screenshot, shelf},
    },
    strings,
};

const GLYPH: char = crate::gfx::line_icons::SIX_DOTS;
pub const CONTENT_HEIGHT: f32 = 131.0;
pub const GALLERY_CONTENT_HEIGHT: f32 = 228.0;
const MARGIN: f32 = 16.0;
const TOP_BTN_H: f32 = 36.0;
const SLOT_SZ: f32 = 44.0;
#[cfg(test)]
const REC_PILL_WIDTH: f32 = 166.0;
const MAX_GALLERY_THUMBS: usize = 16;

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

/// Builds the eyedropper toast (`#E90012 rgb(233,0,18) copiado`).
#[must_use]
pub fn eyedropper_toast(color: EyedropperColor, copied_word: &str) -> Toast {
    Toast {
        key: KEY_COLOR_PICK,
        priority: PRIORITY_HUD,
        duration_ms: 3500,
        size: ToastSize::Hud,
        icon: Icon::Badge(Badge::CopiedCheck),
        title: color.toast_line(copied_word),
        body: String::new(),
        meter: None,
        indicator: None,
        open_tab: None,
        log: false,
    }
}

/// Samples the pixel under the cursor, copies `#RRGGBB` to clipboard, and returns its toast.
pub fn pick_color_at_cursor(hwnd_raw: isize) -> Option<Toast> {
    let (r, g, b) = recorder::sample_cursor_color()?;
    let color = EyedropperColor { r, g, b };
    if let Ok(seq) = clipboard_io::write_text_to_clipboard(Some(hwnd_raw), &color.hex()) {
        clipboard::suppress_sequence(seq);
    }
    Some(eyedropper_toast(
        color,
        strings::tanda_d().launch_color_copied,
    ))
}

fn launch_path(path: &str) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return;
    }
    let wide: Vec<u16> = OsStr::new(trimmed).encode_wide().chain(Some(0)).collect();
    // SAFETY: Launches a user-configured file, folder, or executable via ShellExecuteW.
    unsafe {
        let _ = ShellExecuteW(
            Some(HWND::default()),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub(super) fn open_settings_app() {
    if let Ok(exe) = std::env::current_exe() {
        let settings = exe.with_file_name("pixel-isla-ajustes.exe");
        if settings.exists() {
            launch_path(&settings.to_string_lossy());
        }
    }
}

fn scan_gallery(tab: GalleryTab) -> Vec<GalleryItem> {
    let dir = match tab {
        GalleryTab::Screenshots | GalleryTab::Snips => capture::screenshots_dir(),
        GalleryTab::Recordings => recorder::videos_dir(),
    };
    let Some(dir) = dir else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        let lower = name.to_ascii_lowercase();
        let matches = match tab {
            GalleryTab::Screenshots => lower.ends_with(".png") && !lower.starts_with("snip "),
            GalleryTab::Snips => lower.ends_with(".png") && lower.starts_with("snip "),
            GalleryTab::Recordings => lower.ends_with(".mp4"),
        };
        if !matches {
            continue;
        }
        let meta = entry.metadata().ok();
        let bytes = meta.as_ref().map_or(0, fs::Metadata::len);
        let modified_unix = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        items.push(GalleryItem {
            path: path.to_string_lossy().into_owned(),
            name,
            kind: tab,
            bytes,
            modified_unix,
        });
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.modified_unix));
    items
}

fn load_png_thumbnail(path: &Path, max_w: u32, max_h: u32) -> Option<IconImage> {
    let file = File::open(path).ok()?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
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
    let (tw, th, scaled) =
        clipboard_io::downscale_bgra(info.width, info.height, &bgra, max_w, max_h);
    Some(IconImage {
        width: tw,
        height: th,
        bgra: scaled,
    })
}

fn save_snip_png(dir: &Path, width: u32, height: u32, bgra: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("mkdir: {e}"))?;
    let stamp = Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
    let path = dir.join(format!("Snip {stamp}.png"));
    let file = File::create(&path).map_err(|e| format!("create: {e}"))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| format!("header: {e}"))?;
    let mut rgba = vec![0u8; bgra.len()];
    for (src, dst) in bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    writer
        .write_image_data(&rgba)
        .map_err(|e| format!("write: {e}"))?;
    Ok(path)
}

enum AsyncLauncherEvent {
    Recorder(RecordEvent),
    SnipSaved {
        path: PathBuf,
        width: u32,
        height: u32,
        bytes: u64,
    },
    SnipFailed(String),
    SnipNoScreenshotsDir,
    GalleryScanned {
        tab: GalleryTab,
        items: Vec<GalleryItem>,
    },
    ThumbLoaded {
        path: String,
        image: Option<IconImage>,
    },
}

pub struct Launcher {
    view: LauncherView,
    grid_view: bool,
    gallery_items: Vec<GalleryItem>,
    gallery_index: usize,
    gallery_hovered: bool,
    gallery_thumbs: HashMap<String, IconImage>,
    gallery_thumb_order: VecDeque<String>,
    gallery_thumb_inflight: HashSet<String>,
    slot_icons: HashMap<String, Option<IconImage>>,
    recorder: Option<ScreenRecorder>,
    rec_bar: Option<RecordingIndicatorBar>,
    stopping_recorder: bool,
    events: Arc<Mutex<VecDeque<AsyncLauncherEvent>>>,
    capture_btn: Option<Rect>,
    snip_btn: Option<Rect>,
    record_btn: Option<Rect>,
    slot_rects: Vec<(usize, Rect)>,
    back_rect: Option<Rect>,
    grid_rect: Option<Rect>,
    tab_rects: Vec<(GalleryTab, Rect)>,
    preview_rect: Option<Rect>,
    hover_copy_rect: Option<Rect>,
    hover_folder_rect: Option<Rect>,
    hover_open_rect: Option<Rect>,
    grid_hits: Vec<(usize, Rect)>,
    action_rect: Option<Rect>,
    folder_rect: Option<Rect>,
    next_rect: Option<Rect>,
}

impl Launcher {
    pub fn new() -> Self {
        Self {
            view: LauncherView::Home,
            grid_view: false,
            gallery_items: Vec::new(),
            gallery_index: 0,
            gallery_hovered: false,
            gallery_thumbs: HashMap::new(),
            gallery_thumb_order: VecDeque::new(),
            gallery_thumb_inflight: HashSet::new(),
            slot_icons: HashMap::new(),
            recorder: None,
            rec_bar: None,
            stopping_recorder: false,
            events: Arc::new(Mutex::new(VecDeque::new())),
            capture_btn: None,
            snip_btn: None,
            record_btn: None,
            slot_rects: Vec::new(),
            back_rect: None,
            grid_rect: None,
            tab_rects: Vec::new(),
            preview_rect: None,
            hover_copy_rect: None,
            hover_folder_rect: None,
            hover_open_rect: None,
            grid_hits: Vec::new(),
            action_rect: None,
            folder_rect: None,
            next_rect: None,
        }
    }

    #[cfg(test)]
    pub fn set_view_for_preview(&mut self, view: LauncherView, items: Vec<GalleryItem>) {
        self.view = view;
        self.gallery_items = items;
        self.gallery_index = 0;
    }

    fn post_event(
        events: &Arc<Mutex<VecDeque<AsyncLauncherEvent>>>,
        hwnd_raw: isize,
        msg: u32,
        ev: AsyncLauncherEvent,
    ) {
        if let Ok(mut q) = events.lock() {
            q.push_back(ev);
        }
        if hwnd_raw != 0 {
            // SAFETY: Posting our app message to the island window handle.
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), msg, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn insert_thumb_bounded(&mut self, path: String, img: IconImage) {
        if !self.gallery_thumbs.contains_key(&path) {
            self.gallery_thumb_order.push_back(path.clone());
        }
        self.gallery_thumbs.insert(path, img);
        while self.gallery_thumbs.len() > MAX_GALLERY_THUMBS {
            if let Some(oldest) = self.gallery_thumb_order.pop_front() {
                self.gallery_thumbs.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn open_gallery(&mut self, tab: GalleryTab, hwnd: HWND) {
        self.view = LauncherView::Gallery(tab);
        self.gallery_index = 0;
        self.gallery_hovered = false;
        let hwnd_raw = hwnd.0 as isize;
        if hwnd.is_invalid() {
            self.gallery_items = scan_gallery(tab);
            return;
        }
        let events = Arc::clone(&self.events);
        let _ = thread::Builder::new()
            .name("pixel-gallery-scan".into())
            .spawn(move || {
                let items = scan_gallery(tab);
                Self::post_event(
                    &events,
                    hwnd_raw,
                    MSG_RECORDER,
                    AsyncLauncherEvent::GalleryScanned { tab, items },
                );
            });
    }

    fn request_gallery_thumb(&mut self, path: &str, hwnd: HWND) {
        if self.gallery_thumbs.contains_key(path) || self.gallery_thumb_inflight.contains(path) {
            return;
        }
        if !path.to_ascii_lowercase().ends_with(".png") {
            return;
        }
        if hwnd.is_invalid() {
            if let Some(img) = load_png_thumbnail(Path::new(path), 280, 160) {
                self.insert_thumb_bounded(path.to_owned(), img);
            }
            return;
        }
        self.gallery_thumb_inflight.insert(path.to_owned());
        let events = Arc::clone(&self.events);
        let hwnd_raw = hwnd.0 as isize;
        let owned = path.to_owned();
        let _ = thread::Builder::new()
            .name("pixel-gallery-thumb".into())
            .spawn(move || {
                let image = load_png_thumbnail(Path::new(&owned), 280, 160);
                Self::post_event(
                    &events,
                    hwnd_raw,
                    MSG_RECORDER,
                    AsyncLauncherEvent::ThumbLoaded { path: owned, image },
                );
            });
    }

    fn toggle_recording(&mut self, cx: &mut Cx) {
        let hwnd = cx.shared.hwnd;
        let hwnd_raw = hwnd.0 as isize;
        if let Some(rec) = self.recorder.take() {
            // Stop asynchronously so MP4 Finalize NEVER freezes the UI thread!
            self.stopping_recorder = true;
            self.rec_bar = None;
            rec.request_stop();
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
            return;
        }
        if self.stopping_recorder {
            return;
        }

        let Some(dir) = recorder::videos_dir() else {
            let td = strings::tanda_d();
            cx.effects.push(Effect::Toast(Toast {
                key: next_notice_key(),
                priority: PRIORITY_NOTICE,
                duration_ms: 4500,
                size: ToastSize::Notice,
                icon: Icon::Badge(Badge::CameraBox),
                title: td.launch_recording_title.into(),
                body: td.launch_recording_no_dir.into(),
                meter: None,
                indicator: None,
                open_tab: None,
                log: true,
            }));
            return;
        };
        let stamp = Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
        let output_path = dir.join(format!("Screen {stamp}.mp4"));
        let opts = RecordOptions {
            output_path,
            fps: 30,
            record_pc_sound: cx.shared.config.launcher.record_pc_sound,
            record_microphone: cx.shared.config.launcher.record_microphone,
        };
        let events = Arc::clone(&self.events);
        match ScreenRecorder::start(opts, move |ev| {
            Self::post_event(
                &events,
                hwnd_raw,
                MSG_RECORDER,
                AsyncLauncherEvent::Recorder(ev),
            );
        }) {
            Ok(rec) => {
                self.recorder = Some(rec);
                self.rec_bar = RecordingIndicatorBar::show();
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
            }
            Err(err) => {
                let td = strings::tanda_d();
                pixel_shell::log::line(&format!("no se pudo iniciar la grabación: {err}"));
                cx.effects.push(Effect::Toast(Toast {
                    key: next_notice_key(),
                    priority: PRIORITY_NOTICE,
                    duration_ms: 5000,
                    size: ToastSize::Notice,
                    icon: Icon::Badge(Badge::CameraBox),
                    title: td.launch_recording_error.into(),
                    body: err,
                    meter: None,
                    indicator: None,
                    open_tab: None,
                    log: true,
                }));
            }
        }
    }

    fn trigger_snip(&self, cx: &mut Cx) {
        let hwnd_raw = cx.shared.hwnd.0 as isize;
        let events = Arc::clone(&self.events);
        let _ = thread::Builder::new()
            .name("pixel-isla-snip".into())
            .spawn(move || {
                // Interactive fullscreen region selection (Esc or right-click cancels).
                let Some((rx, ry, rw, rh)) = recorder::select_screen_region() else {
                    return;
                };
                match recorder::capture_region(rx, ry, rw, rh) {
                    Ok(shot) => {
                        let Some(dir) = capture::screenshots_dir() else {
                            Self::post_event(
                                &events,
                                hwnd_raw,
                                MSG_SNIP,
                                AsyncLauncherEvent::SnipNoScreenshotsDir,
                            );
                            return;
                        };
                        match save_snip_png(&dir, shot.width, shot.height, &shot.bgra) {
                            Ok(path) => {
                                if capture::copy_bgra_to_clipboard(
                                    Some(hwnd_raw),
                                    shot.width,
                                    shot.height,
                                    &shot.bgra,
                                )
                                .is_ok()
                                {
                                    // SAFETY: Read-only sequence query right after writing.
                                    let seq = unsafe { GetClipboardSequenceNumber() };
                                    clipboard::suppress_sequence(seq);
                                }
                                let bytes = fs::metadata(&path).map_or(0, |m| m.len());
                                Self::post_event(
                                    &events,
                                    hwnd_raw,
                                    MSG_SNIP,
                                    AsyncLauncherEvent::SnipSaved {
                                        path,
                                        width: shot.width,
                                        height: shot.height,
                                        bytes,
                                    },
                                );
                            }
                            Err(err) => Self::post_event(
                                &events,
                                hwnd_raw,
                                MSG_SNIP,
                                AsyncLauncherEvent::SnipFailed(err),
                            ),
                        }
                    }
                    Err(err) => Self::post_event(
                        &events,
                        hwnd_raw,
                        MSG_SNIP,
                        AsyncLauncherEvent::SnipFailed(err),
                    ),
                }
            });
    }

    fn handle_async_events(&mut self, cx: &mut Cx) {
        let drained: Vec<AsyncLauncherEvent> = self
            .events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        if drained.is_empty() {
            return;
        }
        let td = strings::tanda_d();
        for ev in drained {
            match ev {
                AsyncLauncherEvent::Recorder(RecordEvent::Started { mic_missing }) => {
                    if mic_missing {
                        cx.effects.push(Effect::Toast(Toast {
                            key: next_notice_key(),
                            priority: PRIORITY_NOTICE,
                            duration_ms: 4000,
                            size: ToastSize::Notice,
                            icon: Icon::Glyph('\u{E7BA}'),
                            title: td.launch_recording_title.into(),
                            body: td.launch_recording_no_mic.into(),
                            meter: None,
                            indicator: None,
                            open_tab: None,
                            log: false,
                        }));
                    }
                }
                AsyncLauncherEvent::Recorder(RecordEvent::Finished { result, reason }) => {
                    self.recorder = None;
                    self.rec_bar = None;
                    self.stopping_recorder = false;
                    match result {
                        Ok(saved_path) => {
                            let path_str = saved_path.to_string_lossy().into_owned();
                            if cx.shared.config.shelf.captures_to_shelf {
                                shelf::add_paths(std::slice::from_ref(&path_str), cx);
                            }
                            let reason_note = match reason {
                                RecordStopReason::UserStopped => saved_path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or(&path_str)
                                    .to_owned(),
                                RecordStopReason::MaxDuration => {
                                    td.launch_recording_max_duration.into()
                                }
                                RecordStopReason::LowDiskSpace => {
                                    td.launch_recording_low_disk.into()
                                }
                            };
                            cx.effects.push(Effect::Toast(Toast {
                                key: next_notice_key(),
                                priority: PRIORITY_NOTICE,
                                duration_ms: 4500,
                                size: ToastSize::Notice,
                                icon: Icon::Badge(Badge::CameraBox),
                                title: td.launch_recording_saved.to_owned(),
                                body: reason_note,
                                meter: None,
                                indicator: None,
                                open_tab: Some(TabId::Launcher),
                                log: true,
                            }));
                            // Open the island card directly in Recordings.
                            self.open_gallery(GalleryTab::Recordings, cx.shared.hwnd);
                            cx.effects.push(Effect::Invalidate(Part::Tabs));
                            cx.effects.push(Effect::OpenTab(TabId::Launcher));
                        }
                        Err(err) => {
                            pixel_shell::log::line(&format!("grabación fallida: {err}"));
                            cx.effects.push(Effect::Toast(Toast {
                                key: next_notice_key(),
                                priority: PRIORITY_NOTICE,
                                duration_ms: 5000,
                                size: ToastSize::Notice,
                                icon: Icon::Glyph('\u{E7BA}'),
                                title: td.launch_recording_error.into(),
                                body: err,
                                meter: None,
                                indicator: None,
                                open_tab: None,
                                log: true,
                            }));
                        }
                    }
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                }
                AsyncLauncherEvent::SnipSaved {
                    path,
                    width,
                    height,
                    bytes,
                } => {
                    let path_str = path.to_string_lossy().into_owned();
                    if cx.shared.config.shelf.captures_to_shelf {
                        shelf::add_paths(std::slice::from_ref(&path_str), cx);
                    }
                    let kb = (bytes / 1024).max(1);
                    cx.effects.push(Effect::Toast(Toast {
                        key: next_notice_key(),
                        priority: PRIORITY_NOTICE,
                        duration_ms: 4000,
                        size: ToastSize::Notice,
                        icon: Icon::Badge(Badge::CameraBox),
                        title: td.launch_snip_saved.into(),
                        body: format!("{width}×{height}, {kb} KB"),
                        meter: None,
                        indicator: None,
                        open_tab: Some(TabId::Launcher),
                        log: true,
                    }));
                    if self.view == LauncherView::Gallery(GalleryTab::Snips) {
                        self.open_gallery(GalleryTab::Snips, cx.shared.hwnd);
                    }
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                }
                AsyncLauncherEvent::SnipNoScreenshotsDir => {
                    cx.effects.push(Effect::Toast(Toast {
                        key: next_notice_key(),
                        priority: PRIORITY_NOTICE,
                        duration_ms: 4000,
                        size: ToastSize::Notice,
                        icon: Icon::Glyph('\u{E7BA}'),
                        title: td.launch_snip_error.into(),
                        body: td.launch_snip_no_dir.into(),
                        meter: None,
                        indicator: None,
                        open_tab: None,
                        log: true,
                    }));
                }
                AsyncLauncherEvent::SnipFailed(err) => {
                    cx.effects.push(Effect::Toast(Toast {
                        key: next_notice_key(),
                        priority: PRIORITY_NOTICE,
                        duration_ms: 4000,
                        size: ToastSize::Notice,
                        icon: Icon::Glyph('\u{E7BA}'),
                        title: td.launch_snip_error.into(),
                        body: err,
                        meter: None,
                        indicator: None,
                        open_tab: None,
                        log: true,
                    }));
                }
                AsyncLauncherEvent::GalleryScanned { tab, items } => {
                    if self.view == LauncherView::Gallery(tab) {
                        self.gallery_items = items;
                        self.gallery_index = 0;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                    }
                }
                AsyncLauncherEvent::ThumbLoaded { path, image } => {
                    self.gallery_thumb_inflight.remove(&path);
                    if let Some(img) = image {
                        self.insert_thumb_bounded(path, img);
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                    }
                }
            }
        }
    }
}

impl Default for Launcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Launcher {
    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        let height = match self.view {
            LauncherView::Home => CONTENT_HEIGHT,
            LauncherView::Gallery(_) => GALLERY_CONTENT_HEIGHT,
        };
        shared.config.launcher.enabled.then_some(TabInfo {
            id: TabId::Launcher,
            glyph: GLYPH,
            height,
        })
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        if !seen.card && self.view != LauncherView::Home {
            self.view = LauncherView::Home;
            self.grid_view = false;
            self.gallery_hovered = false;
            cx.effects.push(Effect::Invalidate(Part::Tabs));
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_RECORDER || msg == MSG_SNIP {
            self.handle_async_events(cx);
        } else if msg == WM_ENDSESSION {
            // Finalize any active recording synchronously before Windows closes the session.
            self.rec_bar = None;
            if let Some(rec) = self.recorder.take() {
                rec.stop_sync();
            }
        }
        Ok(())
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        match command {
            Command::ToggleRecording => {
                self.toggle_recording(cx);
                Ok(true)
            }
            Command::ColorPick => {
                if let Some(toast) = pick_color_at_cursor(cx.shared.hwnd.0 as isize) {
                    cx.effects.push(Effect::Toast(toast));
                }
                Ok(true)
            }
            Command::LaunchSlot(index) => {
                if let Some(path) = cx.shared.config.launcher.apps.get(index)
                    && !path.trim().is_empty()
                {
                    launch_path(path);
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let (width, height) = (width.max(1.0), height.max(1.0));
        let s = cx.shared.scale.max(0.01);
        let t = strings::tanda_d();

        self.capture_btn = None;
        self.snip_btn = None;
        self.record_btn = None;
        self.slot_rects.clear();
        self.back_rect = None;
        self.grid_rect = None;
        self.tab_rects.clear();
        self.preview_rect = None;
        self.hover_copy_rect = None;
        self.hover_folder_rect = None;
        self.hover_open_rect = None;
        self.grid_hits.clear();
        self.action_rect = None;
        self.folder_rect = None;
        self.next_rect = None;

        let recording = self.recorder.is_some();
        let apps = cx.shared.config.launcher.apps.clone();
        let view = self.view;
        let grid_view = self.grid_view;
        let hovered = self.gallery_hovered;
        let items = self.gallery_items.clone();
        let g_idx = self.gallery_index;

        // Lazily load real Shell icons for configured slots.
        for app_path in &apps {
            let trimmed = app_path.trim();
            if !trimmed.is_empty() && !self.slot_icons.contains_key(trimmed) {
                let icon = icons::load_icon(trimmed, 32).ok();
                self.slot_icons.insert(trimmed.to_owned(), icon);
            }
        }

        // Request async thumbnails only for currently visible gallery items.
        if let LauncherView::Gallery(_) = view {
            let visible_paths: Vec<String> = if grid_view {
                items.iter().take(4).map(|i| i.path.clone()).collect()
            } else if let Some(cur) = items.get(g_idx.min(items.len().saturating_sub(1))) {
                vec![cur.path.clone()]
            } else {
                Vec::new()
            };
            for p in visible_paths {
                self.request_gallery_thumb(&p, cx.shared.hwnd);
            }
        }

        let slot_icons = &self.slot_icons;
        let gallery_thumbs = &self.gallery_thumbs;

        let mut cap_r = None;
        let mut snip_r = None;
        let mut rec_r = None;
        let mut slot_rs = Vec::new();
        let mut back_r = None;
        let mut grid_r = None;
        let mut tab_rs = Vec::new();
        let mut prev_r = None;
        let mut hc_r = None;
        let mut hf_r = None;
        let mut ho_r = None;
        let mut g_hits = Vec::new();
        let mut act_r = None;
        let mut fld_r = None;
        let mut nxt_r = None;

        let white = |a: u8| crate::gfx::ui_text_alpha(a);

        let visual = painted(&cx.shared.gfx, width, height, |k| match view {
            LauncherView::Home => {
                let gap = 8.0 * s;
                let btn_w = (width - 2.0 * MARGIN * s - 2.0 * gap) / 3.0;
                let btn_h = TOP_BTN_H * s;
                let by = 0.0;

                let btns = [
                    (0, '\u{E722}', t.launch_capture, false),
                    (1, '\u{E8C6}', t.launch_snip, false),
                    (
                        2,
                        '\u{E7C8}',
                        if recording {
                            t.launch_stop
                        } else {
                            t.launch_record
                        },
                        true,
                    ),
                ];
                for &(i, glyph, label, is_rec) in &btns {
                    let bx = MARGIN * s + i as f32 * (btn_w + gap);
                    let r = Rect {
                        x: bx,
                        y: by,
                        w: btn_w,
                        h: btn_h,
                    };
                    k.fill_rounded(
                        bx,
                        by,
                        btn_w,
                        btn_h,
                        14.0 * s,
                        if is_rec && recording {
                            Color {
                                A: 255,
                                R: 96,
                                G: 30,
                                B: 30,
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
                    let style = TextStyle {
                        size: 12.0 * s,
                        bold: true,
                        mono: false,
                        color: white(240),
                    };
                    let (lw, _) = k.measure(label, style, btn_w - 30.0 * s)?;
                    let total = 19.0 * s + lw;
                    // Slightly to the left.
                    let start_x = bx + ((btn_w - total) * 0.5 - 6.5 * s).max(8.0 * s);
                    if is_rec {
                        k.fill_circle(
                            start_x + 6.0 * s,
                            by + btn_h * 0.5,
                            5.0 * s,
                            Color {
                                A: 255,
                                R: 255,
                                G: 59,
                                B: 48,
                            },
                        )?;
                    } else {
                        k.glyph(
                            glyph,
                            14.5 * s,
                            white(230),
                            start_x + 6.5 * s,
                            by + btn_h * 0.5,
                        )?;
                    }
                    k.text_at(
                        label,
                        style,
                        (start_x + 18.5 * s, by + btn_h * 0.5),
                        0.0,
                        lw,
                    )?;
                    match i {
                        0 => cap_r = Some(r),
                        1 => snip_r = Some(r),
                        _ => rec_r = Some(r),
                    }
                }

                // Bottom row: 6 app slots (`LaunchApps[6]`) with dashed borders when empty
                // and real Shell app icons when filled.
                let slot_y = 51.0 * s;
                let slot_sz = SLOT_SZ * s;
                let pitch = (width - 2.0 * MARGIN * s + 6.0 * s) / 6.0;
                let first = MARGIN * s + (pitch - 6.0 * s - slot_sz) * 0.5;
                for (i, app_path) in apps.iter().enumerate() {
                    let sx = first + i as f32 * pitch;
                    let trimmed = app_path.trim();
                    let filled = !trimmed.is_empty();
                    if filled {
                        k.fill_rounded(
                            sx,
                            slot_y,
                            slot_sz,
                            slot_sz,
                            12.0 * s,
                            Color {
                                A: 255,
                                R: 34,
                                G: 34,
                                B: 38,
                            },
                        )?;
                        if let Some(Some(icon_img)) = slot_icons.get(trimmed) {
                            let pad = 9.0 * s;
                            k.image(
                                icon_img,
                                sx + pad,
                                slot_y + pad,
                                slot_sz - 2.0 * pad,
                                slot_sz - 2.0 * pad,
                                5.0 * s,
                            )?;
                        } else {
                            k.glyph(
                                '\u{E74C}',
                                18.0 * s,
                                white(235),
                                sx + slot_sz * 0.5,
                                slot_y + slot_sz * 0.5,
                            )?;
                        }
                    } else {
                        k.stroke_rounded_dashed(
                            sx,
                            slot_y,
                            slot_sz,
                            slot_sz,
                            12.0 * s,
                            1.0 * s,
                            white(62),
                        )?;
                        k.glyph(
                            '\u{E710}',
                            14.0 * s,
                            white(145),
                            sx + slot_sz * 0.5,
                            slot_y + slot_sz * 0.5,
                        )?;
                    }
                    let lbl = if filled {
                        slot_label(trimmed)
                    } else {
                        t.launch_add.to_owned()
                    };
                    let lstyle = TextStyle {
                        size: 11.0 * s,
                        bold: false,
                        mono: false,
                        color: white(if filled { 215 } else { 145 }),
                    };
                    let below = (sx + slot_sz * 0.5, slot_y + slot_sz + 11.3 * s);
                    k.text_at(&lbl, lstyle, below, 0.5, pitch - 4.0 * s)?;
                    slot_rs.push((
                        i,
                        Rect {
                            x: sx,
                            y: slot_y,
                            w: slot_sz,
                            h: slot_sz + 18.0 * s,
                        },
                    ));
                }
                Ok(())
            }
            LauncherView::Gallery(active_tab) => {
                // Header: `<` back + [Capturas | Recortes | Grabaciones] + grid toggle.
                let hy = 4.0 * s;
                let back = Rect {
                    x: MARGIN * s,
                    y: hy,
                    w: 22.0 * s,
                    h: 22.0 * s,
                };
                k.glyph(
                    '\u{E76B}',
                    11.0 * s,
                    white(210),
                    back.x + 11.0 * s,
                    back.y + 11.0 * s,
                )?;
                back_r = Some(back);

                let gr = Rect {
                    x: width - MARGIN * s - 22.0 * s,
                    y: hy,
                    w: 22.0 * s,
                    h: 22.0 * s,
                };
                k.fill_rounded(
                    gr.x,
                    gr.y,
                    gr.w,
                    gr.h,
                    6.0 * s,
                    white(if grid_view { 34 } else { 14 }),
                )?;
                k.glyph(
                    '\u{F0E2}',
                    10.5 * s,
                    white(220),
                    gr.x + 11.0 * s,
                    gr.y + 11.0 * s,
                )?;
                grid_r = Some(gr);

                let tabs = [
                    (GalleryTab::Screenshots, t.launch_tab_captures),
                    (GalleryTab::Snips, t.launch_tab_snips),
                    (GalleryTab::Recordings, t.launch_tab_recordings),
                ];
                let mut tx = MARGIN * s + 64.0 * s;
                for &(gt, label) in &tabs {
                    let is_act = gt == active_tab;
                    let style = TextStyle {
                        size: 10.5 * s,
                        bold: is_act,
                        mono: false,
                        color: white(if is_act { 245 } else { 140 }),
                    };
                    let (lw, _) = k.measure(label, style, 90.0 * s)?;
                    let pill_w = lw + 16.0 * s;
                    if is_act {
                        k.fill_rounded(tx, hy, pill_w, 22.0 * s, 11.0 * s, white(28))?;
                    }
                    k.text(label, style, tx + 8.0 * s, hy + 4.0 * s, lw + 2.0)?;
                    tab_rs.push((
                        gt,
                        Rect {
                            x: tx,
                            y: hy,
                            w: pill_w,
                            h: 22.0 * s,
                        },
                    ));
                    tx += pill_w + 6.0 * s;
                }

                // Body: thumbnail preview (carousel or 2x2 grid).
                let body_y = hy + 30.0 * s;
                let foot_y = height - 34.0 * s;
                let body_h = (foot_y - body_y - 8.0 * s).max(74.0 * s);

                if items.is_empty() {
                    let empty = match active_tab {
                        GalleryTab::Screenshots => t.launch_empty_captures,
                        GalleryTab::Snips => t.launch_empty_snips,
                        GalleryTab::Recordings => t.launch_empty_recordings,
                    };
                    let style = TextStyle {
                        size: 11.5 * s,
                        bold: false,
                        mono: false,
                        color: white(140),
                    };
                    let (ew, _) = k.measure(empty, style, width - 2.0 * MARGIN * s)?;
                    k.text(
                        empty,
                        style,
                        (width - ew) * 0.5,
                        body_y + body_h * 0.4,
                        width,
                    )?;
                } else if grid_view {
                    let gap = 8.0 * s;
                    let cw = (width - 2.0 * MARGIN * s - gap) * 0.5;
                    let ch = (body_h - gap) * 0.5;
                    for (idx, item) in items.iter().take(4).enumerate() {
                        let col = idx % 2;
                        let row = idx / 2;
                        let gx = MARGIN * s + col as f32 * (cw + gap);
                        let gy = body_y + row as f32 * (ch + gap);
                        k.fill_rounded(
                            gx,
                            gy,
                            cw,
                            ch,
                            8.0 * s,
                            Color {
                                A: 255,
                                R: 28,
                                G: 28,
                                B: 32,
                            },
                        )?;
                        if let Some(img) = gallery_thumbs.get(&item.path) {
                            k.image(
                                img,
                                gx + 2.0 * s,
                                gy + 2.0 * s,
                                cw - 4.0 * s,
                                ch - 4.0 * s,
                                6.0 * s,
                            )?;
                        } else {
                            let icon = if active_tab == GalleryTab::Recordings {
                                '\u{E768}'
                            } else {
                                '\u{EB9F}'
                            };
                            k.glyph(icon, 16.0 * s, white(200), gx + cw * 0.5, gy + ch * 0.5)?;
                        }
                        if active_tab == GalleryTab::Recordings {
                            k.fill_circle(
                                gx + cw * 0.5,
                                gy + ch * 0.5,
                                12.0 * s,
                                Color {
                                    A: 180,
                                    R: 0,
                                    G: 0,
                                    B: 0,
                                },
                            )?;
                            k.glyph(
                                '\u{E768}',
                                10.0 * s,
                                white(245),
                                gx + cw * 0.5 + 1.0 * s,
                                gy + ch * 0.5,
                            )?;
                        }
                        g_hits.push((
                            idx,
                            Rect {
                                x: gx,
                                y: gy,
                                w: cw,
                                h: ch,
                            },
                        ));
                    }
                } else {
                    let current = &items[g_idx.min(items.len() - 1)];
                    let card_w = (width - 2.0 * MARGIN * s - 64.0 * s).clamp(210.0 * s, 260.0 * s);
                    let card_h = body_h;
                    let cx_card = (width - card_w) * 0.5;
                    k.fill_rounded(
                        cx_card,
                        body_y,
                        card_w,
                        card_h,
                        10.0 * s,
                        Color {
                            A: 255,
                            R: 28,
                            G: 28,
                            B: 32,
                        },
                    )?;
                    if let Some(img) = gallery_thumbs.get(&current.path) {
                        k.image(
                            img,
                            cx_card + 2.0 * s,
                            body_y + 2.0 * s,
                            card_w - 4.0 * s,
                            card_h - 4.0 * s,
                            8.0 * s,
                        )?;
                    } else {
                        let icon = if active_tab == GalleryTab::Recordings {
                            '\u{E768}'
                        } else {
                            '\u{EB9F}'
                        };
                        k.glyph(
                            icon,
                            22.0 * s,
                            white(210),
                            cx_card + card_w * 0.5,
                            body_y + card_h * 0.42,
                        )?;
                        k.text(
                            &current.name,
                            TextStyle {
                                size: 9.5 * s,
                                bold: false,
                                mono: false,
                                color: white(205),
                            },
                            cx_card + 10.0 * s,
                            body_y + card_h - 22.0 * s,
                            card_w - 20.0 * s,
                        )?;
                    }
                    if active_tab == GalleryTab::Recordings {
                        let pr = 16.0 * s;
                        k.fill_circle(
                            cx_card + card_w * 0.5,
                            body_y + card_h * 0.5,
                            pr,
                            Color {
                                A: 185,
                                R: 0,
                                G: 0,
                                B: 0,
                            },
                        )?;
                        k.glyph(
                            '\u{E768}',
                            12.0 * s,
                            white(245),
                            cx_card + card_w * 0.5 + 1.5 * s,
                            body_y + card_h * 0.5,
                        )?;
                    }
                    k.stroke_rounded(
                        cx_card,
                        body_y,
                        card_w,
                        card_h,
                        10.0 * s,
                        1.0 * s,
                        white(45),
                    )?;
                    prev_r = Some(Rect {
                        x: cx_card,
                        y: body_y,
                        w: card_w,
                        h: card_h,
                    });

                    // Hover action overlay: Copiar / Carpeta / Abrir.
                    if hovered {
                        let bar_h = 26.0 * s;
                        let bar_y = body_y + card_h - bar_h - 6.0 * s;
                        let bw = (card_w - 24.0 * s) / 3.0;
                        let labels = [t.launch_copy, t.launch_folder, t.launch_open];
                        for (i, lbl) in labels.iter().enumerate() {
                            let bx = cx_card + 6.0 * s + i as f32 * (bw + 6.0 * s);
                            k.fill_rounded(
                                bx,
                                bar_y,
                                bw,
                                bar_h,
                                6.0 * s,
                                Color {
                                    A: 215,
                                    R: 18,
                                    G: 18,
                                    B: 22,
                                },
                            )?;
                            let st = TextStyle {
                                size: 9.0 * s,
                                bold: true,
                                mono: false,
                                color: white(240),
                            };
                            let (lw, _) = k.measure(lbl, st, bw - 4.0 * s)?;
                            k.text(lbl, st, bx + (bw - lw) * 0.5, bar_y + 6.5 * s, bw)?;
                            let r = Rect {
                                x: bx,
                                y: bar_y,
                                w: bw,
                                h: bar_h,
                            };
                            match i {
                                0 => hc_r = Some(r),
                                1 => hf_r = Some(r),
                                _ => ho_r = Some(r),
                            }
                        }
                    }

                    if items.len() > 1 {
                        let r = 12.0 * s;
                        let ax = cx_card + card_w + 18.0 * s;
                        let ay = body_y + card_h * 0.5;
                        k.fill_circle(ax, ay, r, white(28))?;
                        k.glyph('\u{E76C}', 9.0 * s, white(235), ax, ay)?;
                        nxt_r = Some(Rect {
                            x: ax - r,
                            y: ay - r,
                            w: r * 2.0,
                            h: r * 2.0,
                        });
                    }
                }

                // Bottom row: counter `1 / N` + white action pill + folder button.
                if !items.is_empty() {
                    let count = format!("{} / {}", g_idx + 1, items.len());
                    k.text(
                        &count,
                        TextStyle {
                            size: 10.0 * s,
                            bold: false,
                            mono: true,
                            color: white(150),
                        },
                        MARGIN * s,
                        foot_y + 6.0 * s,
                        60.0 * s,
                    )?;
                }
                let action_label = match active_tab {
                    GalleryTab::Screenshots => t.launch_take_capture,
                    GalleryTab::Snips => t.launch_take_snip,
                    GalleryTab::Recordings => {
                        if recording {
                            t.launch_stop
                        } else {
                            t.launch_start_record
                        }
                    }
                };
                let act_style = TextStyle {
                    size: 11.0 * s,
                    bold: true,
                    mono: false,
                    color: Color {
                        A: 255,
                        R: 18,
                        G: 18,
                        B: 20,
                    },
                };
                let (aw, _) = k.measure(action_label, act_style, 160.0 * s)?;
                let pill_w = aw + 28.0 * s;
                let pill_h = 26.0 * s;
                let px = (width - pill_w) * 0.5;
                k.fill_rounded(px, foot_y, pill_w, pill_h, pill_h * 0.5, white(245))?;
                k.text(
                    action_label,
                    act_style,
                    px + 14.0 * s,
                    foot_y + 5.5 * s,
                    aw + 4.0,
                )?;
                act_r = Some(Rect {
                    x: px,
                    y: foot_y,
                    w: pill_w,
                    h: pill_h,
                });

                let fr = Rect {
                    x: width - MARGIN * s - 24.0 * s,
                    y: foot_y + 1.0 * s,
                    w: 24.0 * s,
                    h: 24.0 * s,
                };
                k.glyph(
                    '\u{E8B7}',
                    12.5 * s,
                    white(190),
                    fr.x + 12.0 * s,
                    fr.y + 12.0 * s,
                )?;
                fld_r = Some(fr);
                Ok(())
            }
        })?;

        self.capture_btn = cap_r;
        self.snip_btn = snip_r;
        self.record_btn = rec_r;
        self.slot_rects = slot_rs;
        self.back_rect = back_r;
        self.grid_rect = grid_r;
        self.tab_rects = tab_rs;
        self.preview_rect = prev_r;
        self.hover_copy_rect = hc_r;
        self.hover_folder_rect = hf_r;
        self.hover_open_rect = ho_r;
        self.grid_hits = g_hits;
        self.action_rect = act_r;
        self.folder_rect = fld_r;
        self.next_rect = nxt_r;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        match event {
            Pointer::Move { x, y } => {
                if let LauncherView::Gallery(_) = self.view {
                    let next = self.preview_rect.is_some_and(|r| r.contains(x, y));
                    if next != self.gallery_hovered {
                        self.gallery_hovered = next;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                    }
                }
                Ok(false)
            }
            Pointer::Leave => {
                if self.gallery_hovered {
                    self.gallery_hovered = false;
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                }
                Ok(false)
            }
            Pointer::Up { .. } => Ok(false),
            Pointer::Down { x, y } => match self.view {
                LauncherView::Home => {
                    if self.capture_btn.is_some_and(|r| r.contains(x, y)) {
                        self.open_gallery(GalleryTab::Screenshots, cx.shared.hwnd);
                        cx.effects.push(Effect::Invalidate(Part::Tabs));
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                        return Ok(true);
                    }
                    if self.snip_btn.is_some_and(|r| r.contains(x, y)) {
                        self.open_gallery(GalleryTab::Snips, cx.shared.hwnd);
                        cx.effects.push(Effect::Invalidate(Part::Tabs));
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                        return Ok(true);
                    }
                    if self.record_btn.is_some_and(|r| r.contains(x, y)) {
                        self.toggle_recording(cx);
                        return Ok(true);
                    }
                    for &(idx, r) in &self.slot_rects {
                        if r.contains(x, y) {
                            if let Some(path) = cx.shared.config.launcher.apps.get(idx)
                                && !path.trim().is_empty()
                            {
                                launch_path(path);
                            } else {
                                open_settings_app();
                            }
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
                LauncherView::Gallery(tab) => {
                    if self.back_rect.is_some_and(|r| r.contains(x, y)) {
                        self.view = LauncherView::Home;
                        self.grid_view = false;
                        cx.effects.push(Effect::Invalidate(Part::Tabs));
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                        return Ok(true);
                    }
                    if self.grid_rect.is_some_and(|r| r.contains(x, y)) {
                        self.grid_view = !self.grid_view;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                        return Ok(true);
                    }
                    for &(gt, r) in &self.tab_rects {
                        if r.contains(x, y) {
                            self.open_gallery(gt, cx.shared.hwnd);
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                            return Ok(true);
                        }
                    }
                    if self.grid_view {
                        for &(idx, r) in &self.grid_hits {
                            if r.contains(x, y) {
                                self.gallery_index = idx;
                                self.grid_view = false;
                                cx.effects
                                    .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                                return Ok(true);
                            }
                        }
                    }
                    if let Some(cur) = self.gallery_items.get(
                        self.gallery_index
                            .min(self.gallery_items.len().saturating_sub(1)),
                    ) {
                        if self.hover_copy_rect.is_some_and(|r| r.contains(x, y)) {
                            if let Ok(seq) = clipboard_io::write_files_to_clipboard(
                                Some(cx.shared.hwnd.0 as isize),
                                std::slice::from_ref(&cur.path),
                            ) {
                                clipboard::suppress_sequence(seq);
                            }
                            return Ok(true);
                        }
                        if self.hover_folder_rect.is_some_and(|r| r.contains(x, y)) {
                            if let Some(parent) = Path::new(&cur.path).parent() {
                                launch_path(&parent.to_string_lossy());
                            }
                            return Ok(true);
                        }
                        if self.hover_open_rect.is_some_and(|r| r.contains(x, y)) {
                            launch_path(&cur.path);
                            return Ok(true);
                        }
                    }
                    if self.next_rect.is_some_and(|r| r.contains(x, y))
                        && !self.gallery_items.is_empty()
                    {
                        self.gallery_index = (self.gallery_index + 1) % self.gallery_items.len();
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Launcher)));
                        return Ok(true);
                    }
                    if self.folder_rect.is_some_and(|r| r.contains(x, y)) {
                        let dir = match tab {
                            GalleryTab::Screenshots | GalleryTab::Snips => {
                                capture::screenshots_dir()
                            }
                            GalleryTab::Recordings => recorder::videos_dir(),
                        };
                        if let Some(d) = dir {
                            launch_path(&d.to_string_lossy());
                        }
                        return Ok(true);
                    }
                    if self.action_rect.is_some_and(|r| r.contains(x, y)) {
                        match tab {
                            GalleryTab::Screenshots => {
                                if !screenshot::is_in_flight() {
                                    let _ = screenshot::trigger_async(cx.shared.hwnd);
                                }
                            }
                            GalleryTab::Snips => self.trigger_snip(cx),
                            GalleryTab::Recordings => self.toggle_recording(cx),
                        }
                        return Ok(true);
                    }
                    Ok(false)
                }
            },
        }
    }
}

/// Renders the `● REC 0:05` indicator (kept for tests/preview compatibility).
#[cfg(test)]
pub fn render_rec_pill(
    gfx: &crate::gfx::Gfx,
    height: f32,
    scale: f32,
    elapsed_secs: u64,
) -> Result<ContainerVisual> {
    let s = scale.max(0.01);
    let width = REC_PILL_WIDTH * s;
    let time = pixel_core::island::launcher::format_rec_elapsed(elapsed_secs);
    painted(gfx, width, height, |k| {
        k.fill_circle(
            18.0 * s,
            height * 0.5,
            4.5 * s,
            Color {
                A: 255,
                R: 255,
                G: 59,
                B: 48,
            },
        )?;
        k.text(
            "REC",
            TextStyle {
                size: 11.0 * s,
                bold: true,
                mono: false,
                color: Color {
                    A: 255,
                    R: 255,
                    G: 85,
                    B: 75,
                },
            },
            28.0 * s,
            (height - 14.0 * s) * 0.5,
            38.0 * s,
        )?;
        k.text(
            &time,
            TextStyle {
                size: 11.5 * s,
                bold: true,
                mono: true,
                color: crate::gfx::ui_text_alpha(245),
            },
            66.0 * s,
            (height - 15.0 * s) * 0.5,
            56.0 * s,
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eyedropper_toast_formats_spanish_and_english() {
        let color = EyedropperColor {
            r: 233,
            g: 0,
            b: 18,
        };
        let es = eyedropper_toast(
            color,
            strings::tanda_d_in(pixel_config::Language::Es).launch_color_copied,
        );
        assert_eq!(es.title, "#E90012 rgb(233,0,18) copiado");
        let en = eyedropper_toast(
            color,
            strings::tanda_d_in(pixel_config::Language::En).launch_color_copied,
        );
        assert_eq!(en.title, "#E90012 rgb(233,0,18) copied");
    }

    #[test]
    fn changing_launcher_apps_does_not_rebuild_launcher_module() {
        let old = pixel_config::IslandConfig::default();
        let mut new = old.clone();
        new.launcher.apps[0] = r"C:\Windows\notepad.exe".into();
        let changed = crate::island::registry::changed(&old, &new);
        assert!(!changed.contains(&crate::island::registry::ModuleId::Launcher));
    }
}
