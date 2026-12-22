//! Notifications module for the island: Windows notices become toasts, and the
//! tab lists what the island has said.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use pixel_core::island::{
    history::{Age, History, age, format_clock_time},
    toast::PRIORITY_NOTICE,
};
use pixel_shell::{
    icons::{IconImage, load_icon},
    launcher,
    notifications::{Access, Listener, Notice},
    tracker::WindowTracker,
};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::SystemInformation::{GetLocalTime, GetSystemTime},
    },
};

use crate::{
    gfx::{Canvas, Gfx, TextStyle},
    island::{
        face::painted,
        ids::{MSG_NOTIFICATIONS, next_notice_key},
        module::{
            Command, Cx, Effect, Icon, LogEntry, Module, Part, Pointer, Seen, TabId, TabInfo,
            Toast, ToastSize, Zone,
        },
    },
    strings::{self, Strings},
};

const GLYPH: char = '\u{EA8F}';
/// Height of the tab content, in DIP.
const CONTENT_HEIGHT: f32 = 204.0;
const HEADER: f32 = 22.0;
const ROW: f32 = 42.0;
/// The one of the music card, so that nothing jumps between tabs.
const MARGIN: f32 = 22.0;
/// The messages are centred, so they need not line up with anything, and the
/// longest translation of the identity hint takes 379 DIP.
const MESSAGE_MARGIN: f32 = 8.0;
/// Width of the area on the right of the header that works as the «Vaciar» button.
const CLEAR_ZONE: f32 = 96.0;
const TEXT_X: f32 = MARGIN + 36.0;

fn white(alpha: u8) -> Color {
    crate::gfx::ui_text_alpha(alpha)
}

/// What the tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    NoIdentity,
    Denied,
    Empty,
    List,
}

fn view(access: Access, entries: usize) -> View {
    if entries > 0 {
        return View::List;
    }
    match access {
        Access::NoIdentity => View::NoIdentity,
        Access::Denied => View::Denied,
        Access::Unspecified | Access::Allowed => View::Empty,
    }
}

/// How many whole rows fit under the header of a tab `content_height` DIP tall.
fn visible_rows(content_height: f32) -> usize {
    ((content_height - HEADER) / ROW).floor().max(0.0) as usize
}

/// The scroll offset after `notches` of wheel (positive is up), kept inside the list.
pub(super) fn scrolled(offset: usize, notches: i32, total: usize, visible: usize) -> usize {
    let last = i64::try_from(total.saturating_sub(visible)).unwrap_or(i64::MAX);
    let next = i64::try_from(offset)
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::from(notches));
    usize::try_from(next.clamp(0, last)).unwrap_or(0)
}

/// Which entries are on show, when they are not all of them.
fn range_text(offset: usize, total: usize, rows: usize) -> Option<String> {
    let last = offset.saturating_add(rows).min(total);
    (rows > 0 && total > rows).then(|| format!("{}–{last} / {total}", offset + 1))
}

/// Windows tells the listener about a permission granted later in its settings
/// only when asked again, so the tab asks whenever the answer is not final.
fn should_request(access: Access) -> bool {
    matches!(access, Access::Unspecified | Access::Denied)
}

fn age_text(age: Age, text: &Strings) -> String {
    let number = |template: &str, n: u32| template.replace("{n}", &n.to_string());
    match age {
        Age::Now => text.island_now.to_owned(),
        Age::Minutes(n) => number(text.island_minutes, n),
        Age::Hours(n) => number(text.island_hours, n),
        Age::Days(n) => number(text.island_days, n),
    }
}

fn toast_for(notice: Notice, seconds: u32, icon: Icon) -> Toast {
    let title = if notice.title.trim().is_empty() {
        notice.app
    } else {
        notice.title
    };
    Toast {
        key: next_notice_key(),
        priority: PRIORITY_NOTICE,
        duration_ms: seconds.saturating_mul(1000),
        size: ToastSize::Notice,
        icon,
        title,
        body: notice.body,
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Notifications),
        log: true,
    }
}

fn unix_to_local_hm(unix_secs: u64) -> (u16, u16) {
    // Compute local UTC offset in minutes from Win32 local vs UTC clock.
    // SAFETY: Read-only Win32 time queries.
    let (local, utc) = unsafe { (GetLocalTime(), GetSystemTime()) };
    let local_min = i64::from(local.wHour) * 60 + i64::from(local.wMinute);
    let utc_min = i64::from(utc.wHour) * 60 + i64::from(utc.wMinute);
    let mut offset_min = local_min - utc_min;
    if offset_min > 720 {
        offset_min -= 1440;
    } else if offset_min < -720 {
        offset_min += 1440;
    }
    let adjusted = (unix_secs as i64 + offset_min * 60).rem_euclid(86_400);
    ((adjusted / 3600) as u16, ((adjusted % 3600) / 60) as u16)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowHit {
    Clear,
    Dismiss(usize),
    Open(usize),
}

/// Hit-tests the notifications tab (px relative to content).
fn hit_test(
    can_clear: bool,
    width: f32,
    scale: f32,
    offset: usize,
    total: usize,
    x: f32,
    y: f32,
) -> Option<RowHit> {
    if on_clear(can_clear, width, scale, x, y) {
        return Some(RowHit::Clear);
    }
    let header_px = HEADER * scale;
    let row_px = ROW * scale;
    if y < header_px || row_px <= 0.0 {
        return None;
    }
    let row_idx = ((y - header_px) / row_px).floor() as usize;
    let entry_idx = offset.saturating_add(row_idx);
    if entry_idx >= total {
        return None;
    }
    let dismiss_left = width - (MARGIN + 22.0) * scale;
    if x >= dismiss_left && x <= width {
        Some(RowHit::Dismiss(entry_idx))
    } else {
        Some(RowHit::Open(entry_idx))
    }
}

fn is_valid_aumid(aumid: &str) -> bool {
    !aumid.is_empty()
        && aumid.len() <= 256
        && !aumid.contains("..")
        && aumid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'!' | b'-'))
}

fn open_notice_app(app_id: &str) {
    let trimmed = app_id.trim();
    if !is_valid_aumid(trimmed) {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    let lower_stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    let windows = WindowTracker::default().list();
    if let Some(win) = windows.iter().find(|w| {
        let id = w.app_id.to_ascii_lowercase();
        let file = id.rsplit(['\\', '/']).next().unwrap_or(&id);
        let file_stem = file.strip_suffix(".exe").unwrap_or(file);
        id == lower || file == lower || file_stem == lower_stem
    }) {
        launcher::activate(&[win.hwnd]);
        return;
    }
    let _ = launcher::open(&format!("shell:AppsFolder\\{trimmed}"));
}

/// Whether a pointer position (px, relative to the tab content) is on «Vaciar».
fn on_clear(can_clear: bool, width: f32, scale: f32, x: f32, y: f32) -> bool {
    can_clear && x >= width - CLEAR_ZONE * scale && x <= width && (0.0..HEADER * scale).contains(&y)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Draws a title and, under it, its help, both centered in a `width` × `height` area.
pub(super) fn paint_message(
    c: &Canvas<'_>,
    width: f32,
    height: f32,
    scale: f32,
    bell: bool,
    title: &str,
    hint: &str,
) -> Result<()> {
    let title_style = TextStyle {
        size: 12.5 * scale,
        bold: false,
        mono: false,
        color: white(255),
    };
    let hint_style = TextStyle {
        size: 11.0 * scale,
        bold: false,
        mono: false,
        color: white(153),
    };
    let max_width = (width - 2.0 * MESSAGE_MARGIN * scale).max(1.0);
    let (title_width, title_height) = c.measure(title, title_style, max_width)?;
    let gap = 3.5 * scale;
    // The bell and the air under it.
    let above = if bell { 32.0 * scale } else { 0.0 };
    let (hint_width, hint_height) = if hint.is_empty() {
        (0.0, 0.0)
    } else {
        c.measure(hint, hint_style, max_width)?
    };
    let used = above
        + title_height
        + if hint.is_empty() {
            0.0
        } else {
            gap + hint_height
        };
    // A little above the middle, since the tabs already weigh at the top.
    let lift = if bell { 13.0 * scale } else { 0.0 };
    let top = ((height - used) / 2.0 - lift).max(0.0) + above;
    if bell {
        let centre = (width * 0.5, top - 21.0 * scale);
        let size = (22.0 * scale, 1.25 * scale);
        crate::gfx::line_icons::bell(c, size, white(140), centre.0, centre.1)?;
    }
    c.text(
        title,
        title_style,
        (width - title_width) / 2.0,
        top,
        max_width,
    )?;
    if !hint.is_empty() {
        c.text(
            hint,
            hint_style,
            (width - hint_width) / 2.0,
            top + title_height + gap,
            max_width,
        )?;
    }
    Ok(())
}

fn paint_icon(c: &Canvas<'_>, icon: &Icon, scale: f32, center_y: f32) -> Result<()> {
    let center_x = (MARGIN + 12.0) * scale;
    match icon {
        Icon::Glyph(glyph) => c.glyph(*glyph, 18.0 * scale, white(255), center_x, center_y),
        Icon::Image(image) => c.image(
            image,
            center_x - 12.0 * scale,
            center_y - 12.0 * scale,
            24.0 * scale,
            24.0 * scale,
            5.0 * scale,
        ),
        Icon::Badge(_) => c.glyph(GLYPH, 18.0 * scale, white(255), center_x, center_y),
    }
}

/// Everything drawn on the tab, in px.
struct Page<'a> {
    width: f32,
    height: f32,
    scale: f32,
    view: View,
    history: &'a History<LogEntry>,
    offset: usize,
    now_unix: u64,
    clock_time: bool,
    text: &'a Strings,
}

/// The tab drawn at its exact size: stretching the surface to the visual would
/// blur the text at a fractional scale.
fn visual(gfx: &Gfx, page: &Page<'_>) -> Result<ContainerVisual> {
    painted(gfx, page.width, page.height, |c| paint(c, page))
}

fn paint(c: &Canvas<'_>, page: &Page<'_>) -> Result<()> {
    let Page {
        width,
        height,
        scale,
        ..
    } = *page;
    let text = page.text;
    match page.view {
        View::NoIdentity => {
            return paint_message(
                c,
                width,
                height,
                scale,
                true,
                text.island_no_identity,
                text.island_no_identity_hint,
            );
        }
        View::Denied => {
            return paint_message(c, width, height, scale, true, text.island_access_denied, "");
        }
        View::Empty => {
            return paint_message(
                c,
                width,
                height,
                scale,
                true,
                text.island_history_empty,
                text.island_history_empty_hint,
            );
        }
        View::List => {}
    }

    let clear_style = TextStyle {
        size: 12.0 * scale,
        bold: true,
        mono: false,
        color: white(179),
    };
    let (clear_width, clear_height) = c.measure(text.island_history_clear, clear_style, width)?;
    c.text(
        text.island_history_clear,
        clear_style,
        width - MARGIN * scale - clear_width,
        (HEADER * scale - clear_height) / 2.0,
        width,
    )?;

    let title_style = TextStyle {
        size: 13.0 * scale,
        bold: true,
        mono: false,
        color: white(255),
    };
    let body_style = TextStyle {
        size: 12.0 * scale,
        bold: false,
        mono: false,
        color: white(153),
    };
    let age_style = TextStyle {
        size: 11.0 * scale,
        bold: false,
        mono: false,
        color: white(128),
    };
    let rows = visible_rows(height / scale.max(0.01));
    if let Some(range) = range_text(page.offset, page.history.len(), rows) {
        let room = (width - (MARGIN + CLEAR_ZONE) * scale).max(1.0);
        let (_, range_height) = c.measure(&range, age_style, room)?;
        c.text(
            &range,
            age_style,
            MARGIN * scale,
            (HEADER * scale - range_height) / 2.0,
            room,
        )?;
    }
    let text_x = TEXT_X * scale;
    let dismiss_x = width - (MARGIN + 8.0) * scale;
    for (index, entry) in page.history.iter().skip(page.offset).take(rows).enumerate() {
        let top = (HEADER + ROW * index as f32) * scale;
        paint_icon(c, &entry.icon, scale, top + ROW * scale / 2.0)?;
        let time_label = if page.clock_time {
            let (h, m) = unix_to_local_hm(entry.at_unix);
            format_clock_time(h, m)
        } else {
            age_text(age(page.now_unix, entry.at_unix), text)
        };
        let (age_width, _) = c.measure(&time_label, age_style, width / 3.0)?;
        let age_x = dismiss_x - 14.0 * scale - age_width;
        c.text(
            &time_label,
            age_style,
            age_x,
            top + 7.0 * scale,
            age_width + 1.0,
        )?;
        // Individual ✕ dismiss glyph on the right of each row.
        c.glyph(
            '\u{E711}',
            9.0 * scale,
            white(115),
            dismiss_x,
            top + 13.0 * scale,
        )?;
        c.text(
            &entry.title,
            title_style,
            text_x,
            top + 5.0 * scale,
            (age_x - 8.0 * scale - text_x).max(1.0),
        )?;
        c.text(
            &entry.body,
            body_style,
            text_x,
            top + 24.0 * scale,
            (width - MARGIN * scale - text_x).max(1.0),
        )?;
    }
    Ok(())
}

pub struct Notifications {
    listener: Option<Listener>,
    hwnd: windows::Win32::Foundation::HWND,
    /// Index of the first history entry shown.
    offset: usize,
    /// Width and scale of the last render, for hit testing.
    width: f32,
    scale: f32,
    can_clear: bool,
    /// Hit captured on mouse down; acted on if release matches.
    pressed: Option<RowHit>,
    /// Row currently hovered by the cursor (used by Supr / DeleteSelected).
    hovered: Option<usize>,
    /// Cached real app icons keyed by AppUserModelId.
    app_icons: HashMap<String, Option<Arc<IconImage>>>,
    /// App IDs whose icon is currently being loaded on a background thread.
    pending_icons: std::collections::HashSet<String>,
    icon_rx: std::sync::mpsc::Receiver<(String, Option<Arc<IconImage>>)>,
    icon_tx: std::sync::mpsc::Sender<(String, Option<Arc<IconImage>>)>,
}

impl Notifications {
    pub fn new() -> Self {
        let (icon_tx, icon_rx) = std::sync::mpsc::channel();
        Self {
            listener: None,
            hwnd: windows::Win32::Foundation::HWND::default(),
            offset: 0,
            width: 0.0,
            scale: 1.0,
            can_clear: false,
            pressed: None,
            hovered: None,
            app_icons: HashMap::new(),
            pending_icons: std::collections::HashSet::new(),
            icon_rx,
            icon_tx,
        }
    }

    fn drain_loaded_icons(&mut self, cx: &mut Cx) -> bool {
        let mut updated = false;
        while let Ok((app_id, img)) = self.icon_rx.try_recv() {
            self.pending_icons.remove(&app_id);
            if let Some(arc) = &img {
                for entry in cx.shared.history.iter_mut() {
                    if entry.app_id == app_id {
                        entry.icon = Icon::Image(Arc::clone(arc));
                    }
                }
            }
            self.app_icons.insert(app_id, img);
            updated = true;
        }
        updated
    }

    fn resolve_icon(&mut self, app_id: &str) -> Icon {
        let trimmed = app_id.trim();
        if !is_valid_aumid(trimmed) {
            return Icon::Glyph(GLYPH);
        }
        if let Some(cached) = self.app_icons.get(trimmed) {
            return match cached {
                Some(img) => Icon::Image(Arc::clone(img)),
                None => Icon::Glyph(GLYPH),
            };
        }
        if self.pending_icons.insert(trimmed.to_owned()) {
            let key = trimmed.to_owned();
            let tx = self.icon_tx.clone();
            let hwnd_raw = self.hwnd.0 as isize;
            let _ = std::thread::Builder::new()
                .name("pixel-notice-icon".into())
                .spawn(move || {
                    let img = load_icon(&format!("shell:AppsFolder\\{key}"), 48)
                        .ok()
                        .map(Arc::new);
                    let _ = tx.send((key, img));
                    if hwnd_raw != 0 {
                        // SAFETY: Posting a notification message to our island window.
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                Some(windows::Win32::Foundation::HWND(hwnd_raw as *mut _)),
                                MSG_NOTIFICATIONS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                });
        }
        Icon::Glyph(GLYPH)
    }

    fn access(&self) -> Access {
        self.listener
            .as_ref()
            .map_or(Access::NoIdentity, Listener::access)
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Notifications {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        self.listener = Some(Listener::start(
            cx.shared.hwnd.0 as isize,
            MSG_NOTIFICATIONS,
        ));
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg != MSG_NOTIFICATIONS {
            return Ok(());
        }
        let icons_updated = self.drain_loaded_icons(cx);
        let incoming = self.listener.as_ref().map_or_else(Vec::new, Listener::take);
        let seconds = cx.shared.config.notifications.seconds;
        for notice in incoming {
            let icon = self.resolve_icon(&notice.app_id);
            let app_id = notice.app_id.clone();
            let toast = toast_for(notice, seconds, icon.clone());
            // Also record app_id on the logged entry when host logs it, or directly.
            let mut logged = toast;
            if !app_id.is_empty() {
                // Store app_id in history directly and suppress duplicate logging.
                logged.log = false;
                cx.shared.history.push(LogEntry {
                    icon,
                    title: logged.title.clone(),
                    body: logged.body.clone(),
                    at_unix: unix_now(),
                    app_id,
                });
            }
            cx.effects.push(Effect::Toast(logged));
        }
        // The access may have changed too, or background icons arrived.
        if icons_updated || self.listener.is_some() {
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Notifications)));
        }
        Ok(())
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        if command != Command::DeleteSelected || cx.shared.history.is_empty() {
            return Ok(false);
        }
        let target = self
            .hovered
            .filter(|&idx| idx < cx.shared.history.len())
            .unwrap_or_else(|| self.offset.min(cx.shared.history.len().saturating_sub(1)));
        if cx.shared.history.remove_at(target).is_some() {
            self.offset = scrolled(
                self.offset,
                0,
                cx.shared.history.len(),
                visible_rows(CONTENT_HEIGHT),
            );
            if self.hovered.is_some_and(|i| i >= cx.shared.history.len()) {
                self.hovered = None;
            }
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Notifications)));
            return Ok(true);
        }
        Ok(false)
    }

    fn tab(&self, shared: &crate::island::module::Shared) -> Option<TabInfo> {
        shared.config.notifications.panel.then_some(TabInfo {
            id: TabId::Notifications,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let width = width.max(1.0);
        let height = height.max(1.0);
        let scale = cx.shared.scale.max(0.01);
        let entries = cx.shared.history.len();
        let view = view(self.access(), entries);
        self.offset = scrolled(self.offset, 0, entries, visible_rows(CONTENT_HEIGHT));
        self.width = width;
        self.scale = scale;
        self.can_clear = view == View::List;
        let page = Page {
            width,
            height,
            scale,
            view,
            history: &cx.shared.history,
            offset: self.offset,
            now_unix: unix_now(),
            clock_time: cx.shared.config.notifications.clock_time,
            text: strings::text(),
        };
        visual(&cx.shared.gfx, &page).map(Some)
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        if seen.card {
            if should_request(self.access())
                && let Some(listener) = &self.listener
            {
                listener.request_access();
            }
        } else {
            self.offset = 0;
            self.pressed = None;
        }
        Ok(())
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        match event {
            Pointer::Down { x, y } => {
                self.pressed = hit_test(
                    self.can_clear,
                    self.width,
                    self.scale,
                    self.offset,
                    cx.shared.history.len(),
                    x,
                    y,
                );
                Ok(self.pressed.is_some())
            }
            Pointer::Up { x, y } => {
                let pressed = self.pressed.take();
                let released = hit_test(
                    self.can_clear,
                    self.width,
                    self.scale,
                    self.offset,
                    cx.shared.history.len(),
                    x,
                    y,
                );
                if pressed.is_none() || pressed != released {
                    return Ok(false);
                }
                match pressed {
                    Some(RowHit::Clear) => {
                        cx.shared.history.clear();
                        self.offset = 0;
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Notifications)));
                        Ok(true)
                    }
                    Some(RowHit::Dismiss(idx)) => {
                        if cx.shared.history.remove_at(idx).is_some() {
                            self.offset = scrolled(
                                self.offset,
                                0,
                                cx.shared.history.len(),
                                visible_rows(CONTENT_HEIGHT),
                            );
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Notifications)));
                        }
                        Ok(true)
                    }
                    Some(RowHit::Open(idx)) => {
                        if let Some(entry) = cx.shared.history.get(idx) {
                            open_notice_app(&entry.app_id);
                        }
                        Ok(true)
                    }
                    None => Ok(false),
                }
            }
            Pointer::Leave => {
                self.pressed = None;
                self.hovered = None;
                Ok(false)
            }
            Pointer::Move { x, y } => {
                let hit = hit_test(
                    self.can_clear,
                    self.width,
                    self.scale,
                    self.offset,
                    cx.shared.history.len(),
                    x,
                    y,
                );
                let next_hover = match hit {
                    Some(RowHit::Open(idx) | RowHit::Dismiss(idx)) => Some(idx),
                    _ => None,
                };
                if next_hover != self.hovered {
                    self.hovered = next_hover;
                }
                Ok(false)
            }
        }
    }

    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        if !matches!(zone, Zone::Card { .. }) {
            return Ok(false);
        }
        let next = scrolled(
            self.offset,
            notches,
            cx.shared.history.len(),
            visible_rows(CONTENT_HEIGHT),
        );
        if next == self.offset {
            return Ok(false);
        }
        self.offset = next;
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Notifications)));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pixel_shell::icons::IconImage;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    use pixel_config::{IslandConfig, Language};
    use windows::{
        System::DispatcherQueueController,
        UI::Composition::{CompositionStretch, CompositionSurfaceBrush, SpriteVisual},
        Win32::Foundation::HWND,
        core::Interface,
    };

    use super::*;
    use crate::{island::module::Shared, strings::text_in};

    fn notice(title: &str) -> Notice {
        Notice {
            id: 1,
            app: "Correo".into(),
            app_id: "Microsoft.Outlook".into(),
            title: title.into(),
            body: "Hola".into(),
            at_unix: 0,
        }
    }

    #[test]
    fn a_windows_notice_becomes_a_logged_toast() {
        let toast = toast_for(notice("Ana"), 5, Icon::Glyph(GLYPH));
        assert_eq!((toast.title.as_str(), toast.body.as_str()), ("Ana", "Hola"));
        assert_eq!(
            (toast.priority, toast.duration_ms, toast.log),
            (PRIORITY_NOTICE, 5000, true)
        );
        assert!(
            matches!(toast.size, ToastSize::Notice) && toast.open_tab == Some(TabId::Notifications)
        );
    }

    #[test]
    fn each_notice_gets_its_own_key_and_a_huge_duration_does_not_overflow() {
        let first = toast_for(notice("a"), u32::MAX, Icon::Glyph(GLYPH));
        let second = toast_for(notice("b"), 1, Icon::Glyph(GLYPH));
        assert_ne!(first.key, second.key);
        assert_eq!(first.duration_ms, u32::MAX);
    }

    #[test]
    fn an_untitled_notice_takes_the_app_name() {
        assert_eq!(toast_for(notice(""), 5, Icon::Glyph(GLYPH)).title, "Correo");
        assert_eq!(
            toast_for(notice("   "), 5, Icon::Glyph(GLYPH)).title,
            "Correo"
        );
    }

    #[test]
    fn ages_are_written_in_the_users_language() {
        let es = text_in(Language::Es);
        assert_eq!(age_text(Age::Now, es), "ahora");
        assert_eq!(age_text(Age::Minutes(5), es), "5 min");
        assert_eq!(age_text(Age::Hours(2), es), "2 h");
        assert_eq!(age_text(Age::Days(3), es), "3 d");
        assert_eq!(age_text(Age::Now, text_in(Language::En)), "now");
    }

    #[test]
    fn the_empty_tab_explains_itself() {
        assert_eq!(view(Access::NoIdentity, 0), View::NoIdentity);
        assert_eq!(view(Access::Denied, 0), View::Denied);
        assert_eq!(view(Access::Allowed, 0), View::Empty);
        assert_eq!(view(Access::Unspecified, 0), View::Empty);
        for access in [
            Access::NoIdentity,
            Access::Denied,
            Access::Allowed,
            Access::Unspecified,
        ] {
            assert_eq!(view(access, 3), View::List);
        }
    }

    #[test]
    fn the_list_scrolls_within_its_rows() {
        assert_eq!(visible_rows(CONTENT_HEIGHT), 4);
        assert_eq!(visible_rows(10.0), 0);
        assert_eq!(scrolled(0, -1, 10, 3), 1);
        assert_eq!(scrolled(7, -1, 10, 3), 7);
        assert_eq!(scrolled(0, 1, 10, 3), 0);
        assert_eq!(scrolled(0, -1, 2, 3), 0);
        assert_eq!(
            scrolled(5, 0, 6, 3),
            3,
            "a shrunk list pulls the offset back"
        );
        assert_eq!(scrolled(0, i32::MIN, 10, 3), 7);
        assert_eq!(scrolled(0, i32::MAX, 10, 3), 0);
    }

    #[test]
    fn the_header_tells_when_there_is_more() {
        assert_eq!(range_text(0, 5, 4).as_deref(), Some("1–4 / 5"));
        assert_eq!(range_text(1, 5, 4).as_deref(), Some("2–5 / 5"));
        assert_eq!(range_text(0, 4, 4), None);
        assert_eq!(range_text(0, 0, 4), None);
        assert_eq!(range_text(0, 5, 0), None);
    }

    #[test]
    fn the_tab_asks_for_access_when_it_is_not_final() {
        // Wave 2: asked on every open for `Unspecified` and for `Denied`, so a
        // permission granted later in Windows settings is noticed.
        assert!(should_request(Access::Unspecified));
        assert!(should_request(Access::Denied));
        assert!(!should_request(Access::Allowed));
        assert!(!should_request(Access::NoIdentity));
    }

    #[test]
    fn clear_is_only_hit_in_the_header_corner() {
        assert!(on_clear(true, 400.0, 1.0, 390.0, 10.0));
        assert!(on_clear(true, 800.0, 2.0, 790.0, 20.0));
        assert!(!on_clear(true, 400.0, 1.0, 100.0, 10.0));
        assert!(!on_clear(true, 400.0, 1.0, 390.0, 40.0));
        assert!(!on_clear(false, 400.0, 1.0, 390.0, 10.0));
    }

    fn entry(title: &str, icon: Icon) -> LogEntry {
        LogEntry {
            icon,
            title: title.into(),
            body: "uno\ndos\ttres".into(),
            at_unix: 1_000,
            app_id: String::new(),
        }
    }

    fn draw(view: View, history: &History<LogEntry>, offset: usize) -> Result<()> {
        let (_queue, gfx) = queue_and_gfx()?;
        draw_at(&gfx, view, history, offset, 1.0)
    }

    fn queue_and_gfx() -> Result<(DispatcherQueueController, Gfx)> {
        // SAFETY: The options are initialized and only read during the call.
        let queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        Ok((queue, Gfx::new()?))
    }

    /// Draws the tab at `scale` and checks the visual keeps its exact fractional
    /// size and does not stretch its surface (stretching blurs the text).
    fn draw_at(
        gfx: &Gfx,
        view: View,
        history: &History<LogEntry>,
        offset: usize,
        scale: f32,
    ) -> Result<()> {
        let (width, height) = (400.0 * scale, CONTENT_HEIGHT * scale);
        let page = Page {
            width,
            height,
            scale,
            view,
            history,
            offset,
            now_unix: 1_000 + 7_300,
            clock_time: false,
            text: text_in(Language::Es),
        };
        let visual = visual(gfx, &page)?;
        let size = visual.Size()?;
        assert_eq!((size.X, size.Y), (width, height));
        let sprite: SpriteVisual = visual.cast()?;
        let brush: CompositionSurfaceBrush = sprite.Brush()?.cast()?;
        assert_eq!(brush.Stretch()?, CompositionStretch::None);
        Ok(())
    }

    #[test]
    fn the_history_list_and_the_empty_states_render() -> Result<()> {
        let image = Arc::new(IconImage {
            width: 2,
            height: 2,
            bgra: vec![255; 16],
        });
        let mut history = History::new();
        history.push(entry("Ana", Icon::Glyph(GLYPH)));
        history.push(entry(&"t".repeat(500), Icon::Image(image)));
        history.push(entry("العربية", Icon::Glyph(GLYPH)));
        history.push(entry("🎵 título", Icon::Glyph(GLYPH)));
        history.push(entry("", Icon::Glyph(GLYPH)));
        draw(View::List, &history, 0)?;
        draw(View::List, &history, 2)?;
        let empty = History::new();
        for view in [View::NoIdentity, View::Denied, View::Empty] {
            draw(view, &empty, 0)?;
        }
        Ok(())
    }

    #[test]
    fn no_fixed_text_is_cut_in_any_language() -> Result<()> {
        let catalogues = [
            include_str!("../../strings/ar.rs"),
            include_str!("../../strings/bn.rs"),
            include_str!("../../strings/en.rs"),
            include_str!("../../strings/es.rs"),
            include_str!("../../strings/fr.rs"),
            include_str!("../../strings/hi.rs"),
            include_str!("../../strings/pt.rs"),
            include_str!("../../strings/zh.rs"),
        ];
        let message = 400.0 - 2.0 * MESSAGE_MARGIN;
        let line = 400.0 - 2.0 * MARGIN;
        let (_queue, gfx) = queue_and_gfx()?;
        gfx.canvas(1, 1, |c| {
            for source in catalogues {
                for (field, size, bold, room) in [
                    ("island_no_identity", 12.5, false, message),
                    ("island_no_identity_hint", 11.0, false, message),
                    ("island_access_denied", 12.5, false, message),
                    ("island_history_empty", 12.5, false, message),
                    ("island_history_empty_hint", 11.0, false, message),
                    ("island_limits_empty", 12.5, false, message),
                    // As wide as the area that answers to the click.
                    ("island_history_clear", 12.0, true, CLEAR_ZONE - MARGIN),
                    ("usage_loading", 12.0, false, line),
                    ("usage_sign_in", 12.0, false, line),
                    ("usage_claude_sign_in", 12.0, false, line),
                    ("usage_unavailable", 12.0, false, line),
                ] {
                    let text = source
                        .split_once(&format!("{field}:"))
                        .and_then(|(_, rest)| rest.split('"').nth(1))
                        .ok_or_else(|| anyhow::anyhow!("no {field}"))?;
                    let style = TextStyle {
                        size,
                        bold,
                        mono: false,
                        color: white(255),
                    };
                    let (needed, _) = c.measure(text, style, 10_000.0)?;
                    assert!(needed <= room, "{text}: {needed} > {room}");
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn a_fractional_scale_draws_at_its_exact_size() -> Result<()> {
        let (_queue, gfx) = queue_and_gfx()?;
        let mut history = History::new();
        history.push(entry("Ana", Icon::Glyph(GLYPH)));
        draw_at(&gfx, View::List, &history, 0, 1.59)?;
        draw_at(&gfx, View::Empty, &History::new(), 0, 1.25)
    }

    fn module_with_history(gfx: Gfx) -> (Notifications, Shared) {
        let mut history = History::new();
        history.push(entry("Ana", Icon::Glyph(GLYPH)));
        let shared = Shared {
            hwnd: HWND::default(),
            gfx,
            config: IslandConfig::default(),
            scale: 1.0,
            cover: Default::default(),
            history,
            shelf: Default::default(),
            clipboard: Default::default(),
            agents: Default::default(),
            tiles: Default::default(),
            timer: None,
        };
        let mut module = Notifications::new();
        (module.width, module.scale, module.can_clear) = (400.0, 1.0, true);
        (module, shared)
    }

    #[test]
    fn only_a_press_that_began_on_clear_clears_the_history() -> Result<()> {
        let (_queue, gfx) = queue_and_gfx()?;
        let (mut module, mut shared) = module_with_history(gfx);
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let (on, off) = (390.0, 100.0);

        // Pressed on a row (which is clickable to open), released over «Vaciar»: nothing is lost.
        assert!(module.pointer(Pointer::Down { x: off, y: 40.0 }, &mut cx)?);
        assert!(!module.pointer(Pointer::Up { x: on, y: 10.0 }, &mut cx)?);
        assert_eq!(cx.shared.history.len(), 1);

        // Pressed on «Vaciar», pointer left, released over it again: nothing.
        assert!(module.pointer(Pointer::Down { x: on, y: 10.0 }, &mut cx)?);
        assert!(!module.pointer(Pointer::Leave, &mut cx)?);
        assert!(!module.pointer(Pointer::Up { x: on, y: 10.0 }, &mut cx)?);
        assert_eq!(cx.shared.history.len(), 1);

        // Pressed and released on «Vaciar»: cleared.
        assert!(module.pointer(Pointer::Down { x: on, y: 10.0 }, &mut cx)?);
        assert!(!module.pointer(Pointer::Move { x: on, y: 12.0 }, &mut cx)?);
        assert!(module.pointer(Pointer::Up { x: on, y: 10.0 }, &mut cx)?);
        assert_eq!(cx.shared.history.len(), 0);
        Ok(())
    }

    #[test]
    fn dismiss_button_and_delete_command_remove_single_entry() -> Result<()> {
        let (_queue, gfx) = queue_and_gfx()?;
        let (mut module, mut shared) = module_with_history(gfx);
        shared.history.push(entry("Segundo", Icon::Glyph(GLYPH)));
        assert_eq!(shared.history.len(), 2);
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        // Click ✕ on the first row (y = HEADER + 12 = 34, x = 370).
        assert!(module.pointer(Pointer::Down { x: 370.0, y: 34.0 }, &mut cx)?);
        assert!(module.pointer(Pointer::Up { x: 370.0, y: 34.0 }, &mut cx)?);
        assert_eq!(cx.shared.history.len(), 1);
        // DeleteSelected command (Supr) removes the remaining item.
        assert!(module.command(Command::DeleteSelected, &mut cx)?);
        assert!(cx.shared.history.is_empty());
        assert!(is_valid_aumid("Microsoft.Windows.Explorer"));
        assert!(is_valid_aumid(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"
        ));
        assert!(!is_valid_aumid("..\\cmd.exe"));
        assert!(!is_valid_aumid("foo/bar"));
        assert!(!is_valid_aumid("foo\\bar"));
        assert!(!is_valid_aumid(""));
        Ok(())
    }
}
