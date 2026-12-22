//! Shelf tab (`ShelfEnabled`): drop files onto the island via real OLE `IDropTarget`
//! (automatically opening the Shelf with white dashed border and «Suelte para dejarlo aquí»),
//! show document cards with folded top-right corner and extension badges, drag out to copy,
//! right-click to copy with toast, clear, and receive captures (`CapturesToShelf`) and
//! CLI `--shelf` / API `/shelf` with local-path validation and off-UI metadata inspection.

use std::{collections::VecDeque, path::Path, sync::Mutex, thread};

use anyhow::Result;
use pixel_core::island::shelf::{FileCategory, ShelfItem};
use pixel_shell::clipboard_io::{self, DropTargetEvent, DropTargetGuard};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{PostMessageW, WM_RBUTTONDOWN, WM_TIMER},
    },
};

use crate::{
    gfx::{Canvas, TextStyle},
    island::{
        face::painted,
        ids::{MSG_PHONE, MSG_SHELF, TIMER_PHONE},
        module::{Cx, Effect, Module, Part, Pointer, Seen, Shared, TabId, TabInfo, Zone},
        modules::{clipboard, shelf_phone::Phone},
    },
    strings,
};

const GLYPH: char = '\u{E8B7}'; // Folder icon.
pub const CONTENT_HEIGHT: f32 = 127.0;
const MARGIN: f32 = 17.0;
const HEADER_H: f32 = 24.0;
const ITEM_W: f32 = 64.0;
const ITEM_GAP: f32 = 12.0;
const DOC_W: f32 = 50.0;
const DOC_H: f32 = 64.0;
const DRAG_THRESHOLD: f32 = 6.0;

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

enum ShelfAsyncEvent {
    ItemsReady(Vec<ShelfItem>),
    DragEnter,
    DragLeave,
    DropPaths(Vec<String>),
}

static SHELF_EVENTS: Mutex<VecDeque<ShelfAsyncEvent>> = Mutex::new(VecDeque::new());

fn post_shelf_event(hwnd_raw: isize, ev: ShelfAsyncEvent) {
    if let Ok(mut q) = SHELF_EVENTS.lock() {
        q.push_back(ev);
    }
    if hwnd_raw != 0 {
        // SAFETY: Posting our app message to the island window handle.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                MSG_SHELF,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Tells the Shelf that the files dragged over it are gone.
pub fn drag_ended(hwnd: HWND) {
    post_shelf_event(hwnd.0 as isize, ShelfAsyncEvent::DragLeave);
}

/// Validates and adds one or more local filesystem paths to the Shelf store.
/// Rejects UNC/extended/relative paths. When an HWND is live, inspects `exists()`,
/// `is_dir()`, and media metadata on a background worker thread so slow drives
/// never freeze the UI thread (I7).
pub fn add_paths(paths: &[String], cx: &mut Cx) -> bool {
    if !cx.shared.config.shelf.enabled || paths.is_empty() {
        return false;
    }
    let safe_paths: Vec<String> = paths
        .iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| clipboard_io::is_safe_local_shelf_path(s))
        .collect();
    if safe_paths.is_empty() {
        return false;
    }

    let inspect_media = cx.shared.config.shelf.media_info_on_drop;
    let hwnd = cx.shared.hwnd;
    if hwnd.is_invalid() {
        // Synchronous fallback for headless tests/previews.
        let mut changed = false;
        for trimmed in safe_paths {
            let path = Path::new(&trimmed);
            let is_dir = path.is_dir();
            let media = if inspect_media && !is_dir {
                clipboard_io::inspect_media_meta(path)
            } else {
                None
            };
            if cx
                .shared
                .shelf
                .push(ShelfItem::from_path(&trimmed, is_dir, media))
            {
                changed = true;
            }
        }
        if changed {
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
        }
        return changed;
    }

    let hwnd_raw = hwnd.0 as isize;
    let _ = thread::Builder::new()
        .name("pixel-shelf-meta".into())
        .spawn(move || {
            let mut items = Vec::new();
            for trimmed in safe_paths {
                let path = Path::new(&trimmed);
                if !path.exists() {
                    continue;
                }
                let is_dir = path.is_dir();
                let media = if inspect_media && !is_dir {
                    clipboard_io::inspect_media_meta(path)
                } else {
                    None
                };
                items.push(ShelfItem::from_path(&trimmed, is_dir, media));
            }
            if !items.is_empty() {
                post_shelf_event(hwnd_raw, ShelfAsyncEvent::ItemsReady(items));
            }
        });
    true
}

fn badge_color(category: FileCategory) -> Color {
    let rgb = |r, g, b| Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    };
    match category {
        FileCategory::Document => rgb(41, 121, 255),
        FileCategory::Image => rgb(48, 209, 88),
        FileCategory::Video => rgb(191, 90, 242),
        FileCategory::Audio => rgb(255, 55, 95),
        FileCategory::Archive => rgb(255, 159, 10),
        FileCategory::Code => rgb(100, 210, 255),
        FileCategory::Folder => rgb(255, 204, 0),
        FileCategory::Other => rgb(142, 142, 147),
    }
}

pub struct Shelf {
    scroll: usize,
    last_max_visible: usize,
    drag_over: bool,
    hovered_path: Option<String>,
    pressed_item: Option<(String, f32, f32)>,
    drag_started: bool,
    item_rects: Vec<(usize, String, Rect, Rect)>,
    copy_all_rect: Option<Rect>,
    clear_rect: Option<Rect>,
    drop_guard: Option<DropTargetGuard>,
    phone: Phone,
    phone_rect: Option<Rect>,
    phone_close_rect: Option<Rect>,
}

impl Shelf {
    pub fn new() -> Self {
        Self {
            scroll: 0,
            last_max_visible: 4,
            drag_over: false,
            hovered_path: None,
            pressed_item: None,
            drag_started: false,
            item_rects: Vec::new(),
            copy_all_rect: None,
            clear_rect: None,
            drop_guard: None,
            phone: Phone::default(),
            phone_rect: None,
            phone_close_rect: None,
        }
    }

    #[cfg(test)]
    pub fn set_drag_over_for_preview(&mut self, drag_over: bool) {
        self.drag_over = drag_over;
    }
}

impl Default for Shelf {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Shelf {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        let hwnd = cx.shared.hwnd;
        if !hwnd.is_invalid() {
            // What was over the window before this one says nothing about it.
            if let Ok(mut events) = SHELF_EVENTS.lock() {
                events.retain(|event| matches!(event, ShelfAsyncEvent::ItemsReady(_)));
            }
            let hwnd_raw = hwnd.0 as isize;
            let guard = DropTargetGuard::register(hwnd, move |ev| match ev {
                DropTargetEvent::Enter => post_shelf_event(hwnd_raw, ShelfAsyncEvent::DragEnter),
                DropTargetEvent::Leave => post_shelf_event(hwnd_raw, ShelfAsyncEvent::DragLeave),
                DropTargetEvent::Drop(paths) => {
                    post_shelf_event(hwnd_raw, ShelfAsyncEvent::DropPaths(paths));
                }
            });
            self.drop_guard = guard;
        }
        Ok(())
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        shared.config.shelf.enabled.then_some(TabInfo {
            id: TabId::Shelf,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        if !seen.card {
            self.hovered_path = None;
            self.pressed_item = None;
            self.drag_started = false;
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_PHONE || (msg == WM_TIMER && w.0 == TIMER_PHONE) {
            return self.phone.on_message(cx);
        }
        if msg == WM_RBUTTONDOWN {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            // Right-click copies file to clipboard with toast.
            for (_, path, rect, _) in &self.item_rects {
                if rect.contains(x, y) {
                    if let Ok(seq) = clipboard_io::write_files_to_clipboard(
                        Some(cx.shared.hwnd.0 as isize),
                        std::slice::from_ref(path),
                    ) {
                        clipboard::suppress_sequence(seq);
                        cx.effects
                            .push(Effect::Toast(clipboard::toast_for(strings::text())));
                    }
                    break;
                }
            }
            return Ok(());
        }
        if msg != MSG_SHELF {
            return Ok(());
        }
        let events: Vec<ShelfAsyncEvent> = SHELF_EVENTS
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for ev in events {
            match ev {
                ShelfAsyncEvent::ItemsReady(items) => {
                    let mut changed = false;
                    for item in items {
                        if cx.shared.shelf.push(item) {
                            changed = true;
                        }
                    }
                    if changed {
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                    }
                }
                ShelfAsyncEvent::DragEnter => {
                    self.drag_over = true;
                    cx.effects.push(Effect::FileDrag(true));
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                }
                ShelfAsyncEvent::DragLeave => {
                    cx.effects.push(Effect::FileDrag(false));
                    if self.drag_over {
                        self.drag_over = false;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                    }
                }
                ShelfAsyncEvent::DropPaths(paths) => {
                    self.drag_over = false;
                    add_paths(&paths, cx);
                    cx.effects.push(Effect::OpenTab(TabId::Shelf));
                    cx.effects.push(Effect::FileDrag(false));
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                }
            }
        }
        Ok(())
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let (width, height) = (width.max(1.0), height.max(1.0));
        let s = cx.shared.scale.max(0.01);
        let t = strings::tanda_d();
        let items = cx.shared.shelf.items();
        let max_visible = ((width - 2.0 * MARGIN * s) / ((ITEM_W + ITEM_GAP) * s))
            .floor()
            .max(1.0) as usize;
        self.last_max_visible = max_visible;
        self.scroll = self.scroll.min(items.len().saturating_sub(max_visible));
        self.item_rects.clear();
        self.copy_all_rect = None;
        self.clear_rect = None;

        let white = |a: u8| crate::gfx::ui_text_alpha(a);
        let scroll = self.scroll;
        let hovered = self.hovered_path.clone();
        let drag_over = self.drag_over;
        let show_media = cx.shared.config.shelf.media_info_on_drop;
        let mut item_rects = Vec::new();
        let mut copy_rect = None;
        let mut clear_rect = None;
        let mut phone_btn = None;
        let mut phone_close = None;
        let phone_enabled = cx.shared.config.shelf.send_to_phone;
        let phone_on = self.phone.active();
        if phone_on {
            self.phone.refresh(cx);
        }
        let phone_panel = &self.phone;

        let visual = painted(&cx.shared.gfx, width, height, |k| {
            // Header row: "Estante · 1 archivo" + clean action icons on right.
            let title_style = TextStyle {
                size: 13.0 * s,
                bold: false,
                mono: false,
                color: white(240),
            };
            let title_at = ((MARGIN + 0.7) * s, 12.0 * s);
            let tw = k.text_at(t.shelf_title, title_style, title_at, 0.0, 140.0 * s)?;
            let mut count = None;
            if !items.is_empty() {
                let count_label = if items.len() == 1 {
                    format!("· {}", t.shelf_file_one)
                } else {
                    format!(
                        "· {}",
                        t.shelf_files_many.replace("{n}", &items.len().to_string())
                    )
                };
                let sub_style = TextStyle {
                    size: 11.5 * s,
                    bold: false,
                    mono: false,
                    color: white(140),
                };
                count = Some((count_label, sub_style));
                let btn = 24.0 * s;
                let clear_x = width - MARGIN * s - btn;
                let copy_x = clear_x - btn - 8.0 * s;
                let btn_y = 0.0;
                k.glyph(
                    '\u{E8C8}',
                    12.5 * s,
                    white(205),
                    copy_x + btn * 0.5,
                    btn_y + btn * 0.5,
                )?;
                k.glyph(
                    '\u{E74D}',
                    12.5 * s,
                    white(205),
                    clear_x + btn * 0.5,
                    btn_y + btn * 0.5,
                )?;
                copy_rect = Some(Rect {
                    x: copy_x,
                    y: btn_y,
                    w: btn,
                    h: btn,
                });
                clear_rect = Some(Rect {
                    x: clear_x,
                    y: btn_y,
                    w: btn,
                    h: btn,
                });
            }

            if phone_enabled {
                // To the left of the actions on the files, when there are any.
                let label = strings::tanda_h().phone_button;
                let dark = crate::gfx::ui_surface_body();
                let style = TextStyle {
                    size: 11.5 * s,
                    bold: false,
                    mono: false,
                    color: dark,
                };
                let (lw, _) = k.measure(label, style, 180.0 * s)?;
                let (w, h) = (lw + 39.0 * s, 24.0 * s);
                let right = copy_rect.map_or(width - MARGIN * s, |copy: Rect| copy.x - 8.0 * s);
                let (x, y) = (right - w, 0.0);
                k.fill_rounded(x, y, w, h, h * 0.5, crate::gfx::ui_text())?;
                k.glyph('\u{E8EA}', 13.0 * s, dark, x + 18.0 * s, y + h * 0.5)?;
                k.text_at(label, style, (x + 28.5 * s, y + h * 0.5), 0.0, lw)?;
                phone_btn = Some(Rect { x, y, w, h });
            }

            if let Some((label, style)) = count {
                let x = (MARGIN + 6.0) * s + tw;
                let end = phone_btn.or(copy_rect).map_or(width, |rect| rect.x);
                let room = (end - 8.0 * s - x).min(140.0 * s);
                if room > 20.0 * s {
                    k.text_at(&label, style, (x, 12.0 * s), 0.0, room)?;
                }
            }

            let body_y = HEADER_H * s + 6.0 * s;
            let body_h = (height - body_y - 13.0 * s).max(40.0);

            if phone_on {
                let panel = (MARGIN * s, body_y, width - 2.0 * MARGIN * s, body_h);
                phone_close =
                    phone_panel
                        .paint(k, panel, s)?
                        .map(|(x, y, w, h)| Rect { x, y, w, h });
            } else if items.is_empty() || drag_over {
                // Dashed empty/drag-over drop zone.
                let zx = MARGIN * s;
                let zw = width - 2.0 * MARGIN * s;
                k.fill_rounded(
                    zx,
                    body_y,
                    zw,
                    body_h,
                    18.0 * s,
                    white(if drag_over { 14 } else { 0 }),
                )?;
                k.stroke_rounded_dashed(
                    zx,
                    body_y,
                    zw,
                    body_h,
                    18.0 * s,
                    if drag_over { 1.6 * s } else { 1.0 * s },
                    white(if drag_over { 230 } else { 62 }),
                )?;

                // A photo, a sheet and a folder, as outlines.
                let ink = white(if drag_over { 85 } else { 40 });
                let shape = |points: &[(f32, f32)], closed: bool| -> Result<()> {
                    let points: Vec<_> = points
                        .iter()
                        .map(|&(x, y)| (zx + x * s, body_y + body_h * 0.5 + y * s))
                        .collect();
                    k.stroke_path(&points, closed, 1.0 * s, ink)
                };
                shape(
                    &[(25.0, -14.0), (53.5, -20.6), (63.5, 15.5), (32.7, 22.7)],
                    true,
                )?;
                shape(
                    &[(29.0, -11.3), (52.8, -16.3), (57.8, 7.2), (34.2, 12.6)],
                    true,
                )?;
                shape(
                    &[
                        (56.4, -20.2),
                        (76.7, -20.2),
                        (84.5, -13.4),
                        (84.5, 18.4),
                        (56.4, 18.4),
                    ],
                    true,
                )?;
                shape(
                    &[
                        (82.6, -13.4),
                        (94.0, -10.9),
                        (97.2, -5.8),
                        (115.0, -2.2),
                        (110.3, 19.4),
                        (76.7, 12.4),
                    ],
                    true,
                )?;

                let middle = body_y + body_h * 0.5;
                let text_x = zx + 128.7 * s;
                let text_w = (zw - 140.0 * s).max(80.0);
                k.glyph(
                    '\u{E896}',
                    15.0 * s,
                    white(if drag_over { 240 } else { 170 }),
                    text_x + 9.5 * s,
                    middle - 13.4 * s,
                )?;
                let title = if drag_over {
                    t.shelf_drop_release
                } else {
                    t.shelf_drop_title
                };
                for (text, size, alpha, y) in [
                    (title, 13.0, if drag_over { 248 } else { 235 }, 3.7),
                    (t.shelf_drop_hint, 11.5, 125, 19.4),
                ] {
                    let style = TextStyle {
                        size: size * s,
                        bold: false,
                        mono: false,
                        color: white(alpha),
                    };
                    k.text_at(text, style, (text_x, middle + y * s), 0.0, text_w)?;
                }
            } else {
                for (vis_idx, (real_idx, item)) in items
                    .iter()
                    .enumerate()
                    .skip(scroll)
                    .take(max_visible)
                    .enumerate()
                {
                    let x = MARGIN * s + vis_idx as f32 * (ITEM_W + ITEM_GAP) * s;
                    let is_hovered = hovered.as_deref() == Some(item.path.as_str());
                    paint_item(k, item, x, body_y, s, is_hovered, show_media)?;
                    let full_rect = Rect {
                        x,
                        y: body_y,
                        w: ITEM_W * s,
                        h: body_h,
                    };
                    let close_sz = 16.0 * s;
                    let close_rect = Rect {
                        x: x + (ITEM_W - 14.0) * s,
                        y: body_y - 2.0 * s,
                        w: close_sz,
                        h: close_sz,
                    };
                    item_rects.push((real_idx, item.path.clone(), full_rect, close_rect));
                }
            }
            Ok(())
        })?;

        self.item_rects = item_rects;
        self.copy_all_rect = copy_rect;
        self.clear_rect = clear_rect;
        self.phone_rect = phone_btn;
        self.phone_close_rect = phone_close;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        match event {
            Pointer::Move { x, y } => {
                if let Some((ref path, px, py)) = self.pressed_item
                    && !self.drag_started
                    && ((x - px).hypot(y - py) >= DRAG_THRESHOLD * cx.shared.scale.max(1.0))
                {
                    self.drag_started = true;
                    let drag_path = path.clone();
                    let _ = clipboard_io::start_file_drag(&[drag_path]);
                    self.pressed_item = None;
                    return Ok(true);
                }
                let next_hover = self
                    .item_rects
                    .iter()
                    .find(|(_, _, rect, close)| rect.contains(x, y) || close.contains(x, y))
                    .map(|(_, p, _, _)| p.clone());
                if next_hover != self.hovered_path {
                    self.hovered_path = next_hover;
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                }
                Ok(false)
            }
            Pointer::Down { x, y } => {
                if self.phone_close_rect.is_some_and(|r| r.contains(x, y))
                    || self.phone_rect.is_some_and(|r| r.contains(x, y))
                {
                    self.phone.toggle(cx);
                    return Ok(true);
                }
                if self.phone.active() {
                    return Ok(false);
                }
                if self.clear_rect.is_some_and(|r| r.contains(x, y)) {
                    if cx.shared.shelf.clear() {
                        self.scroll = 0;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                    }
                    return Ok(true);
                }
                if self.copy_all_rect.is_some_and(|r| r.contains(x, y)) {
                    let paths = cx.shared.shelf.all_paths();
                    if !paths.is_empty()
                        && let Ok(seq) = clipboard_io::write_files_to_clipboard(
                            Some(cx.shared.hwnd.0 as isize),
                            &paths,
                        )
                    {
                        clipboard::suppress_sequence(seq);
                        cx.effects
                            .push(Effect::Toast(clipboard::toast_for(strings::text())));
                    }
                    return Ok(true);
                }
                for (idx, path, rect, close) in &self.item_rects {
                    if close.contains(x, y) {
                        if cx.shared.shelf.remove_at(*idx) {
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                        }
                        return Ok(true);
                    }
                    if rect.contains(x, y) {
                        // Store stable path identity instead of raw index (safe against API insertions).
                        self.pressed_item = Some((path.clone(), x, y));
                        self.drag_started = false;
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Pointer::Up { .. } => {
                self.pressed_item = None;
                self.drag_started = false;
                Ok(false)
            }
            Pointer::Leave => {
                if self.hovered_path.take().is_some() {
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
                }
                self.pressed_item = None;
                self.drag_started = false;
                Ok(false)
            }
        }
    }

    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        if !matches!(zone, Zone::Card { .. }) {
            return Ok(false);
        }
        let len = cx.shared.shelf.len();
        let page = self.last_max_visible.max(1);
        if len <= page {
            return Ok(false);
        }
        let next = if notches < 0 {
            (self.scroll + 1).min(len.saturating_sub(page))
        } else {
            self.scroll.saturating_sub(1)
        };
        if next != self.scroll {
            self.scroll = next;
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
            return Ok(true);
        }
        Ok(false)
    }
}

fn paint_item(
    k: &Canvas<'_>,
    item: &ShelfItem,
    x: f32,
    y: f32,
    s: f32,
    hovered: bool,
    show_media: bool,
) -> Result<()> {
    let doc_x = x + (ITEM_W - DOC_W) * 0.5 * s;
    let doc_y = y + 4.0 * s;
    let doc_w = DOC_W * s;
    let doc_h = DOC_H * s;

    // Light document sheet.
    let sheet = Color {
        A: 255,
        R: 214,
        G: 222,
        B: 236,
    };
    k.fill_rounded(doc_x, doc_y, doc_w, doc_h, 7.0 * s, sheet)?;

    // Folded top-right corner.
    let fold = 11.0 * s;
    let fx = doc_x + doc_w - fold;
    let fy = doc_y;
    k.fill_rounded(
        fx,
        fy,
        fold,
        fold,
        2.0 * s,
        Color {
            A: 255,
            R: 12,
            G: 12,
            B: 14,
        },
    )?;
    k.line(
        fx,
        fy,
        fx,
        fy + fold,
        1.4 * s,
        Color {
            A: 255,
            R: 170,
            G: 184,
            B: 204,
        },
    )?;
    k.line(
        fx,
        fy + fold,
        fx + fold,
        fy + fold,
        1.4 * s,
        Color {
            A: 255,
            R: 170,
            G: 184,
            B: 204,
        },
    )?;
    k.line(
        fx,
        fy,
        fx + fold,
        fy + fold,
        1.4 * s,
        Color {
            A: 255,
            R: 130,
            G: 150,
            B: 182,
        },
    )?;

    // Subtle decorative text lines inside the sheet.
    let line_col = Color {
        A: 120,
        R: 150,
        G: 162,
        B: 180,
    };
    k.fill_rounded(
        doc_x + 8.0 * s,
        doc_y + 14.0 * s,
        doc_w - 22.0 * s,
        3.0 * s,
        1.5 * s,
        line_col,
    )?;
    k.fill_rounded(
        doc_x + 8.0 * s,
        doc_y + 21.0 * s,
        doc_w - 24.0 * s,
        3.0 * s,
        1.5 * s,
        line_col,
    )?;
    k.fill_rounded(
        doc_x + 8.0 * s,
        doc_y + 28.0 * s,
        doc_w - 20.0 * s,
        3.0 * s,
        1.5 * s,
        line_col,
    )?;

    // Colored extension pill near bottom of document icon (e.g. blue "TXT").
    let badge_h = 16.0 * s;
    let badge_w = doc_w - 10.0 * s;
    let badge_x = doc_x + 5.0 * s;
    let badge_y = doc_y + doc_h - badge_h - 6.0 * s;
    k.fill_rounded(
        badge_x,
        badge_y,
        badge_w,
        badge_h,
        4.0 * s,
        badge_color(item.category),
    )?;
    let badge_style = TextStyle {
        size: 9.5 * s,
        bold: true,
        mono: false,
        color: crate::gfx::ui_text_alpha(255),
    };
    let (bw, _) = k.measure(&item.ext_badge, badge_style, badge_w)?;
    k.text(
        &item.ext_badge,
        badge_style,
        badge_x + ((badge_w - bw) * 0.5).max(1.0),
        badge_y + 2.0 * s,
        badge_w,
    )?;

    // Hover close badge ✕.
    if hovered {
        let cx_pos = doc_x + doc_w - 2.0 * s;
        let cy_pos = doc_y + 2.0 * s;
        k.fill_circle(
            cx_pos,
            cy_pos,
            7.5 * s,
            Color {
                A: 235,
                R: 48,
                G: 48,
                B: 52,
            },
        )?;
        k.glyph(
            '\u{E711}',
            8.0 * s,
            crate::gfx::ui_text_alpha(255),
            cx_pos,
            cy_pos,
        )?;
    }

    // Middle-truncated filename below card.
    let short = item.short_name(12);
    let name_style = TextStyle {
        size: 10.0 * s,
        bold: false,
        mono: false,
        color: crate::gfx::ui_text_alpha(230),
    };
    // The size of photos and videos goes below the name.
    let meta = item.media.as_ref().filter(|_| {
        show_media && matches!(item.category, FileCategory::Image | FileCategory::Video)
    });
    let name_y = doc_y + doc_h + if meta.is_some() { 2.5 } else { 6.0 } * s;
    let (nw, _) = k.measure(&short, name_style, ITEM_W * s)?;
    k.text(
        &short,
        name_style,
        x + ((ITEM_W * s - nw) * 0.5).max(0.0),
        name_y,
        ITEM_W * s,
    )?;

    if let Some(meta) = meta {
        let sub = format_compact_bytes(meta.bytes);
        let sub_style = TextStyle {
            size: 8.5 * s,
            bold: false,
            mono: true,
            color: crate::gfx::ui_text_alpha(140),
        };
        let (sw, _) = k.measure(&sub, sub_style, ITEM_W * s)?;
        k.text(
            &sub,
            sub_style,
            x + ((ITEM_W * s - sw) * 0.5).max(0.0),
            doc_y + doc_h + 14.5 * s,
            ITEM_W * s,
        )?;
    }
    Ok(())
}

fn format_compact_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
