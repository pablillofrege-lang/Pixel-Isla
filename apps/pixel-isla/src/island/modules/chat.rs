//! Live chat of Twitch and YouTube over the game: its own click-through
//! window with the panel colour, opacity, text colour and size of the
//! settings, placed at `chatBounds`. The hotkey cycles shown → editing (drag
//! to move, corner to resize) → hidden. With «mensajes nuevos en la isla» each
//! message also shows briefly in the island. Off (and nothing created) unless
//! the overlay is on and a channel is set.

use std::time::{Duration, Instant};

use anyhow::Result;
use pixel_config::{ChatBounds, IslandStreaming};
use pixel_core::{
    island::toast::PRIORITY_NOTICE,
    stream::chat::{
        ChatLog, ChatMessage, ChatSource, parse_hex_color, twitch_channel, youtube_target,
    },
};
use windows::{
    UI::{
        Color,
        Composition::{ContainerVisual, Desktop::DesktopWindowTarget},
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetWindowLongPtrW,
                GetWindowRect, HTBOTTOMRIGHT, HTCAPTION, HWND_TOPMOST, KillTimer, MA_NOACTIVATE,
                PostMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                WM_EXITSIZEMOVE, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_TIMER, WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{Interface, PCWSTR, w},
};

use crate::{
    gfx::{Gfx, TextStyle},
    island::{
        face::painted,
        ids::{KEY_CHAT, MSG_CHAT, MSG_CHAT_MOVED, TIMER_CHAT},
        module::{
            Command, Cx, Effect, Icon, Module, Part, Seen, Shared, TabId, TabInfo, Toast, ToastSize,
        },
    },
    stream::{
        Notify,
        chat::{ChatClient, ChatSettings},
    },
};

const CLASS: PCWSTR = w!("PixelIslaChat");
/// Redraws wait at least this long: a busy chat does not repaint per line.
const MIN_REDRAW: Duration = Duration::from_millis(150);
const KEEP_LINES: usize = 60;
const POPUP_MS: u32 = 4000;
const DEFAULT_SIZE: (u32, u32) = (360, 420);
const GRIP: f32 = 18.0;
/// Height of the Chat tab of the card, in DIPs.
const TAB_HEIGHT: f32 = 200.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Shown,
    Editing,
    Hidden,
}

impl View {
    fn next(self) -> Self {
        match self {
            View::Shown => View::Editing,
            View::Editing => View::Hidden,
            View::Hidden => View::Shown,
        }
    }
}

/// Whether the settings ask for a chat: the overlay on and a channel that parses.
#[must_use]
pub fn wanted(streaming: &IslandStreaming) -> bool {
    streaming.chat_overlay
        && (twitch_channel(&streaming.chat_twitch).is_some()
            || youtube_target(&streaming.chat_youtube).is_some())
}

struct ChatWindow {
    hwnd: HWND,
    target: DesktopWindowTarget,
}

impl ChatWindow {
    fn new(gfx: &Gfx, owner: HWND) -> Result<Self> {
        register_class();
        // SAFETY: A click-through popup owned by this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOREDIRECTIONBITMAP,
                CLASS,
                w!("Pixel Isla Chat"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(owner),
                None,
                Some(module.into()),
                None,
            )?
        };
        // SAFETY: A live window created on the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        Ok(Self { hwnd, target })
    }

    fn set_editing(&self, editing: bool) {
        // SAFETY: Our own window; only the click-through bit changes.
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let transparent = WS_EX_TRANSPARENT.0 as isize;
            let next = if editing {
                style & !transparent
            } else {
                style | transparent
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
        }
    }

    fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: Moves our own popup without taking the focus.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            );
        }
    }

    fn rect(&self) -> RECT {
        let mut rect = RECT::default();
        // SAFETY: Read-only query of our window.
        let _ = unsafe { GetWindowRect(self.hwnd, &mut rect) };
        rect
    }

    fn dpi_scale(&self) -> f32 {
        // SAFETY: Read-only query.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    fn show(&self, visible: bool) {
        // SAFETY: Our own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            if visible {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

impl Drop for ChatWindow {
    fn drop(&mut self) {
        // SAFETY: Destroys our own window.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with the procedure below.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(chat_proc),
                hInstance: module.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn chat_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => {
            // Only reached while editing (otherwise the window is click-through).
            let (x, y) = (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16));
            let mut rect = RECT::default();
            // SAFETY: Read-only queries of our window.
            let grip = unsafe {
                let _ = GetWindowRect(hwnd, &mut rect);
                let dpi = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                (GRIP * dpi) as i32
            };
            let corner = x > rect.right - grip && y > rect.bottom - grip;
            LRESULT(if corner { HTBOTTOMRIGHT } else { HTCAPTION } as isize)
        }
        WM_EXITSIZEMOVE => {
            // The owner (the island) is told to save the new place and redraw.
            // SAFETY: Posting a plain message to the owner window.
            unsafe {
                if let Ok(owner) = windows::Win32::UI::WindowsAndMessaging::GetWindow(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GW_OWNER,
                ) {
                    let _ = PostMessageW(Some(owner), MSG_CHAT_MOVED, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        // SAFETY: Default handling of the remaining messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

fn color(rgb: [u8; 3], alpha: u8) -> Color {
    Color {
        A: alpha,
        R: rgb[0],
        G: rgb[1],
        B: rgb[2],
    }
}

/// A steady colour for an author with none of their own (YouTube), from the name.
fn author_color(name: &str) -> [u8; 3] {
    const PALETTE: [[u8; 3]; 8] = [
        [255, 99, 71],
        [255, 165, 0],
        [154, 205, 50],
        [64, 224, 208],
        [100, 149, 237],
        [186, 130, 255],
        [255, 105, 180],
        [210, 180, 140],
    ];
    let sum = name.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(usize::from(b))
    });
    PALETTE[sum % PALETTE.len()]
}

/// Paints the chat panel into `canvas`: newest messages at the bottom, as many as fit.
pub(crate) fn paint(
    canvas: &crate::gfx::Canvas<'_>,
    width: f32,
    height: f32,
    scale: f32,
    cfg: &IslandStreaming,
    messages: &[&ChatMessage],
    editing: bool,
) -> Result<()> {
    let background = parse_hex_color(&cfg.chat_background).unwrap_or([11, 11, 12]);
    let ink = parse_hex_color(&cfg.chat_text_color).unwrap_or([245, 245, 247]);
    let alpha = (cfg.chat_opacity.min(100) * 255 / 100) as u8;
    let radius = 14.0 * scale;
    if alpha > 0 {
        canvas.fill_rounded(0.0, 0.0, width, height, radius, color(background, alpha))?;
    }
    if editing {
        canvas.stroke_rounded(
            1.0,
            1.0,
            width - 2.0,
            height - 2.0,
            radius,
            2.0 * scale,
            color([255, 255, 255], 170),
        )?;
        let grip = GRIP * scale;
        for step in 1..=3 {
            let offset = grip * step as f32 / 3.5;
            canvas.line(
                width - 4.0 * scale,
                height - offset,
                width - offset,
                height - 4.0 * scale,
                1.5 * scale,
                color([255, 255, 255], 190),
            )?;
        }
    }
    let size = cfg.chat_text_size.clamp(10, 24) as f32 * 96.0 / 72.0 * scale;
    let pad = 12.0 * scale;
    let gap = 5.0 * scale;
    let hollow = alpha < 24;
    let mut bottom = height - pad;
    for message in messages.iter().rev() {
        let author_style = TextStyle {
            size,
            bold: true,
            mono: false,
            color: color(
                message
                    .color
                    .unwrap_or_else(|| author_color(&message.author)),
                255,
            ),
        };
        let text_style = TextStyle {
            size,
            bold: false,
            mono: false,
            color: color(ink, 255),
        };
        let (author_w, author_h) = canvas.measure(&message.author, author_style, width)?;
        let indent = author_w + 6.0 * scale;
        let room = (width - 2.0 * pad - indent).max(40.0);
        let (_, text_h) = canvas.measure_wrapped(&message.text, text_style, room)?;
        let block = text_h.max(author_h);
        if bottom - block < pad {
            break;
        }
        let top = bottom - block;
        if hollow {
            // Without a panel the letters get an outline so they read over anything.
            let shadow = |style: TextStyle| TextStyle {
                color: color([0, 0, 0], 230),
                ..style
            };
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                let d = scale.max(1.0);
                canvas.text(
                    &message.author,
                    shadow(author_style),
                    pad + dx * d,
                    top + dy * d,
                    author_w + 2.0,
                )?;
                canvas.text_wrapped(
                    &message.text,
                    shadow(text_style),
                    pad + indent + dx * d,
                    top + dy * d,
                    room,
                )?;
            }
        }
        canvas.text(&message.author, author_style, pad, top, author_w + 2.0)?;
        canvas.text_wrapped(&message.text, text_style, pad + indent, top, room)?;
        bottom = top - gap;
    }
    Ok(())
}

pub struct Chat {
    client: Option<ChatClient>,
    window: Option<ChatWindow>,
    owner: HWND,
    log: ChatLog,
    view: View,
    last_draw: Option<Instant>,
    redraw_armed: bool,
    /// The Chat tab of the card is on screen.
    card_seen: bool,
}

impl Chat {
    pub fn new() -> Self {
        Self {
            client: None,
            window: None,
            owner: HWND::default(),
            log: ChatLog::new(KEEP_LINES),
            view: View::Shown,
            last_draw: None,
            redraw_armed: false,
            card_seen: false,
        }
    }

    fn bounds_px(window: &ChatWindow, saved: ChatBounds) -> (i32, i32, i32, i32) {
        let scale = window.dpi_scale();
        if saved.width == 0 || saved.height == 0 {
            let screen = pixel_shell::system::primary_monitor().map(|m| m.screen);
            let (w, h) = (
                (DEFAULT_SIZE.0 as f32 * scale) as i32,
                (DEFAULT_SIZE.1 as f32 * scale) as i32,
            );
            let (left, bottom) = screen.map_or((0, 1080), |s| (s.left, s.bottom));
            return (
                left + (24.0 * scale) as i32,
                bottom - h - (96.0 * scale) as i32,
                w,
                h,
            );
        }
        (
            (saved.x as f32 * scale) as i32,
            (saved.y as f32 * scale) as i32,
            (saved.width as f32 * scale) as i32,
            (saved.height as f32 * scale) as i32,
        )
    }

    fn redraw(&mut self, cx: &mut Cx) -> Result<()> {
        if self.card_seen {
            cx.effects.push(Effect::Invalidate(Part::Card(TabId::Chat)));
        }
        let Some(window) = &self.window else {
            return Ok(());
        };
        let rect = window.rect();
        let (width, height) = (
            (rect.right - rect.left).max(1) as f32,
            (rect.bottom - rect.top).max(1) as f32,
        );
        let scale = window.dpi_scale();
        let messages: Vec<&ChatMessage> = self.log.iter().collect();
        let cfg = cx.shared.config.streaming.clone();
        let editing = self.view == View::Editing;
        let visual = painted(&cx.shared.gfx, width, height, |canvas| {
            paint(canvas, width, height, scale, &cfg, &messages, editing)
        })?;
        window.target.SetRoot(&visual)?;
        self.last_draw = Some(Instant::now());
        Ok(())
    }

    fn schedule_redraw(&mut self, cx: &mut Cx) -> Result<()> {
        let due = self.last_draw.is_none_or(|at| at.elapsed() >= MIN_REDRAW);
        if due {
            return self.redraw(cx);
        }
        if !self.redraw_armed && !self.owner.is_invalid() {
            self.redraw_armed = true;
            // SAFETY: Island window on the UI thread; a one-shot timer.
            unsafe {
                SetTimer(
                    Some(self.owner),
                    TIMER_CHAT,
                    MIN_REDRAW.as_millis() as u32,
                    None,
                );
            }
        }
        Ok(())
    }

    fn apply_view(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        window.set_editing(self.view == View::Editing);
        window.show(self.view != View::Hidden);
    }

    fn save_bounds(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let rect = window.rect();
        let scale = window.dpi_scale();
        let bounds = ChatBounds {
            x: (rect.left as f32 / scale).round() as i32,
            y: (rect.top as f32 / scale).round() as i32,
            width: ((rect.right - rect.left) as f32 / scale).round() as u32,
            height: ((rect.bottom - rect.top) as f32 / scale).round() as u32,
        };
        let _ = pixel_config::update(&pixel_config::default_path(), |saved| {
            let mut config = saved.unwrap_or_default();
            config.island.streaming.chat_bounds = bounds;
            Ok(config)
        });
    }
}

impl Default for Chat {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        if self.redraw_armed && !self.owner.is_invalid() {
            // SAFETY: Island window on the UI thread.
            let _ = unsafe { KillTimer(Some(self.owner), TIMER_CHAT) };
        }
    }
}

impl Module for Chat {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.owner = cx.shared.hwnd;
        let streaming = cx.shared.config.streaming.clone();
        if !wanted(&streaming) || self.owner.is_invalid() {
            return Ok(());
        }
        let window = ChatWindow::new(&cx.shared.gfx, self.owner)?;
        let (x, y, w, h) = Self::bounds_px(&window, streaming.chat_bounds);
        window.place(x, y, w, h);
        self.client = ChatClient::start(
            &ChatSettings {
                twitch: streaming.chat_twitch.clone(),
                youtube: streaming.chat_youtube.clone(),
            },
            Notify {
                hwnd: self.owner.0 as isize,
                msg: MSG_CHAT,
            },
        )
        .ok();
        self.window = Some(window);
        self.view = View::Shown;
        self.apply_view();
        self.redraw(cx)
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        match msg {
            MSG_CHAT => {
                let Some(client) = &self.client else {
                    return Ok(());
                };
                let incoming = client.drain();
                if incoming.is_empty() {
                    return Ok(());
                }
                let popups = cx.shared.config.streaming.chat_popups;
                for message in incoming {
                    if popups {
                        cx.effects.push(Effect::Toast(popup(&message)));
                    }
                    self.log.push(message);
                }
                self.schedule_redraw(cx)?;
            }
            WM_TIMER if w.0 == TIMER_CHAT => {
                if self.redraw_armed {
                    self.redraw_armed = false;
                    // SAFETY: Island window on the UI thread.
                    let _ = unsafe { KillTimer(Some(self.owner), TIMER_CHAT) };
                    self.redraw(cx)?;
                }
            }
            MSG_CHAT_MOVED => {
                self.save_bounds();
                self.redraw(cx)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        if command != Command::ToggleChat || self.window.is_none() {
            return Ok(false);
        }
        let leaving_edit = self.view == View::Editing;
        self.view = self.view.next();
        self.apply_view();
        if leaving_edit {
            self.save_bounds();
        }
        self.redraw(cx)?;
        Ok(true)
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        // The same chat as the overlay, as a tab of the card: only while it runs.
        (self.client.is_some() && wanted(&shared.config.streaming)).then_some(TabInfo {
            id: TabId::Chat,
            glyph: '\u{E8BD}',
            height: TAB_HEIGHT,
        })
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let scale = cx.shared.scale;
        let mut cfg = cx.shared.config.streaming.clone();
        // On the card the lines sit on a quiet panel, whatever the overlay uses.
        cfg.chat_opacity = cfg.chat_opacity.max(40);
        let messages: Vec<&ChatMessage> = self.log.iter().collect();
        let visual = painted(&cx.shared.gfx, width, height, |canvas| {
            paint(canvas, width, height, scale, &cfg, &messages, false)
        })?;
        Ok(Some(visual))
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        self.card_seen = seen.card;
        Ok(())
    }
}

/// How a message shows briefly in the closed island.
fn popup(message: &ChatMessage) -> Toast {
    Toast {
        key: KEY_CHAT,
        priority: PRIORITY_NOTICE,
        duration_ms: POPUP_MS,
        size: ToastSize::Notice,
        icon: Icon::Glyph(match message.source {
            ChatSource::Twitch => '\u{E8BD}',
            ChatSource::YouTube => '\u{E8BD}',
        }),
        title: message.author.clone(),
        body: message.text.clone(),
        meter: None,
        indicator: None,
        open_tab: None,
        log: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cycle_goes_shown_editing_hidden() {
        assert_eq!(View::Shown.next(), View::Editing);
        assert_eq!(View::Editing.next(), View::Hidden);
        assert_eq!(View::Hidden.next(), View::Shown);
    }

    #[test]
    fn the_chat_tab_exists_only_while_a_chat_is_running() {
        // SAFETY: Private dispatcher queue for this test thread.
        let _queue = unsafe {
            windows::Win32::System::WinRT::CreateDispatcherQueueController(
                windows::Win32::System::WinRT::DispatcherQueueOptions {
                    dwSize: size_of::<windows::Win32::System::WinRT::DispatcherQueueOptions>()
                        as u32,
                    threadType: windows::Win32::System::WinRT::DQTYPE_THREAD_CURRENT,
                    apartmentType: windows::Win32::System::WinRT::DQTAT_COM_STA,
                },
            )
        };
        let chat = Chat::new();
        let mut shared_config = pixel_config::IslandConfig::default();
        shared_config.streaming.chat_overlay = true;
        shared_config.streaming.chat_twitch = "ibai".into();
        let shared = crate::island::module::Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new().unwrap_or_else(|e| panic!("gfx: {e}")),
            config: shared_config,
            scale: 1.0,
            cover: Default::default(),
            history: pixel_core::island::history::History::new(),
            shelf: Default::default(),
            clipboard: Default::default(),
            agents: Default::default(),
            tiles: Default::default(),
            timer: None,
        };
        assert!(chat.tab(&shared).is_none(), "no client, no tab");
    }

    #[test]
    fn the_chat_needs_the_switch_and_a_channel() {
        let mut cfg = IslandStreaming::default();
        assert!(!wanted(&cfg));
        cfg.chat_overlay = true;
        assert!(!wanted(&cfg));
        cfg.chat_twitch = "ibai".into();
        assert!(wanted(&cfg));
        cfg.chat_twitch = "dos palabras".into();
        assert!(!wanted(&cfg));
        cfg.chat_youtube = "@ibai".into();
        assert!(wanted(&cfg));
        cfg.chat_overlay = false;
        assert!(!wanted(&cfg));
    }

    #[test]
    fn authors_without_colour_keep_the_same_one() {
        assert_eq!(author_color("Nico"), author_color("Nico"));
        assert_ne!(author_color("Nico"), author_color("Nicolas Pérez"));
    }
}
