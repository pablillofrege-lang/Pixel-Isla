//! Custom right-click context menu for the bottom bar (DirectComposition + Direct2D)
//! with a gelatin morph animation rising from the bar.

use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicI32, AtomicIsize, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use anyhow::Result;
use pixel_config::BarPosition;
use pixel_core::bar::MENU_GELATIN_MS;
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionDrawingSurface, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Direct2D::{
            Common::{D2D_RECT_F, D2D1_COLOR_F},
            D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ROUNDED_RECT,
        },
        System::{
            LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId,
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
                GetMessageW, GetWindowLongPtrW, GetWindowRect, HHOOK, HTCLIENT, HTTRANSPARENT,
                HWND_TOPMOST, IDC_ARROW, LoadCursorW, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
                PeekMessageW, PostMessageW, PostThreadMessageW, RegisterClassW, SW_HIDE, SW_SHOW,
                SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
                SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, WA_INACTIVE, WH_MOUSE_LL,
                WM_ACTIVATE, WM_APP, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
                WM_MOUSEMOVE, WM_NCHITTEST, WM_QUIT, WM_RBUTTONDOWN, WNDCLASSW,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::gfx::themed;
use crate::{
    gfx::{Canvas, Gfx, TextStyle},
    strings,
};

const MENU_CLASS: PCWSTR = w!("PixelIsla.BarMenu");
const WM_MOUSELEAVE: u32 = 0x02A3;
pub const MSG_MENU_COMMAND: u32 = WM_APP + 24;
pub const MSG_MENU_CLOSE: u32 = WM_APP + 25;
const MSG_MENU_HOVER: u32 = WM_APP + 27;

pub const CMD_OPEN: u32 = 1;
pub const CMD_TOGGLE_PIN: u32 = 2;
pub const CMD_CLOSE_WINDOW: u32 = 3;
pub const CMD_CLOSE_ALL: u32 = 4;
pub const CMD_RUN_AS_ADMIN: u32 = 5;
pub const CMD_OPEN_LOCATION: u32 = 6;
pub const CMD_SETTINGS: u32 = 10;
pub const CMD_SHOW_DESKTOP: u32 = 11;
pub const CMD_TASK_MANAGER: u32 = 12;
pub const CMD_DISABLE_BAR: u32 = 13;
pub const CMD_QUIT: u32 = 14;

/// Context menu metrics in DIPs.
pub const MENU_RADIUS: f32 = 8.0;
pub const MENU_ROW_H: f32 = 30.4;
pub const MENU_SEP_H: f32 = 10.4;
pub const MENU_PAD_Y: f32 = 6.4;
pub const MENU_PAD_X: f32 = 6.0;
pub const MENU_TEXT_PAD_X: f32 = 11.6; // MENU_PAD_X + MENU_TEXT_PAD_X = 17.6 DIP per side
pub const MENU_FONT_SIZE: f32 = 13.0;
pub const MENU_MIN_W: f32 = 140.0;
/// Final vertical gap between the menu bottom and the pill top (glued to the bulge).
pub const MENU_GAP_ABOVE_BAR: f32 = 3.0;
/// Separator inset beyond `MENU_PAD_X` (14.4 DIP from each side).
pub const MENU_SEP_INSET: f32 = 8.4;

const MENU_BG: Color = Color {
    A: 255,
    R: 11,
    G: 11,
    B: 12,
};
const MENU_BORDER: Color = Color {
    A: 255,
    R: 58,
    G: 58,
    B: 64,
};
const MENU_HOVER: Color = Color {
    A: 255,
    R: 40,
    G: 40,
    B: 41,
};
const MENU_SEP: Color = Color {
    A: 255,
    R: 34,
    G: 34,
    B: 35,
};
const MENU_TEXT: Color = Color {
    A: 245,
    R: 243,
    G: 243,
    B: 243,
};

const MENU_TEXT_DISABLED: Color = Color {
    A: 255,
    R: 182,
    G: 179,
    B: 170,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    Item(u32, String),
    /// A dimmed row that takes neither the hover nor the click.
    Disabled(String),
    Separator,
}

/// Strips Win32 `&` accelerator markers from localized strings for custom menu
/// rendering, including CJK parenthesized mnemonics like `(&C)`.
#[must_use]
pub fn clean_label(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < chars.len() {
        // Strip CJK-style parenthesized mnemonic `(&X)` (or `（&X）`).
        if i + 3 < chars.len()
            && matches!(chars[i], '(' | '（')
            && chars[i + 1] == '&'
            && chars[i + 2].is_ascii_alphanumeric()
            && matches!(chars[i + 3], ')' | '）')
        {
            i += 4;
            continue;
        }
        if chars[i] == '&' {
            if i + 1 < chars.len() && chars[i + 1] == '&' {
                out.push('&');
                i += 2;
            } else {
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out.trim_end().to_owned()
}

/// Returns `true` for classic Win32 file-backed apps (e.g. `C:\...\app.exe`)
/// and `false` for Store / UWP / shell AUMID apps (`shell:AppsFolder\...`).
#[must_use]
pub fn is_classic_app(app_id: &str) -> bool {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("shell:") || lower.contains('!') {
        return false;
    }
    trimmed.contains('\\') || trimmed.contains('/') || lower.ends_with(".exe")
}

/// Builds the right-click menu entries for an app slot using the active UI
/// language:
/// - Closed app: «Abrir»; open app: «Nueva ventana».
/// - Classic Win32: adds «Ejecutar como administrador» and «Abrir ubicación del archivo».
/// - «Anclar/Desanclar de la barra de tareas».
/// - If open: separator + «Cerrar ventana» / «Cerrar todas las ventanas».
pub fn app_menu_entries(app_id: &str, pinned: bool, window_count: usize) -> Vec<MenuEntry> {
    let t = strings::text();
    let mut entries = Vec::new();
    let open_label = if window_count > 0 {
        t.new_window
    } else {
        t.open
    };
    entries.push(MenuEntry::Item(CMD_OPEN, clean_label(open_label)));
    if is_classic_app(app_id) {
        entries.push(MenuEntry::Item(
            CMD_RUN_AS_ADMIN,
            clean_label(t.run_as_admin),
        ));
        entries.push(MenuEntry::Item(
            CMD_OPEN_LOCATION,
            clean_label(t.bar_open_file_location),
        ));
    }
    entries.push(MenuEntry::Item(
        CMD_TOGGLE_PIN,
        clean_label(if pinned { t.bar_unpin } else { t.bar_pin }),
    ));
    if window_count > 0 {
        entries.push(MenuEntry::Separator);
        if window_count > 1 {
            entries.push(MenuEntry::Item(CMD_CLOSE_ALL, clean_label(t.bar_close_all)));
        } else {
            entries.push(MenuEntry::Item(
                CMD_CLOSE_WINDOW,
                clean_label(t.bar_close_window),
            ));
        }
    }
    entries
}

/// Builds the exact 2-item right-click menu for the clock / system area:
/// - «Administrador de tareas»
/// - «Configuración de la barra de tareas...»
pub fn clock_menu_entries() -> Vec<MenuEntry> {
    let t = strings::text();
    let mut settings_label = clean_label(t.taskbar_settings);
    if !settings_label.ends_with("...") && !settings_label.ends_with('…') {
        settings_label.push_str("...");
    }
    vec![
        MenuEntry::Item(CMD_TASK_MANAGER, clean_label(t.task_manager)),
        MenuEntry::Item(CMD_SETTINGS, settings_label),
    ]
}

/// Builds the right-click menu entries for the bar background / fallback area.
pub fn bar_menu_entries() -> Vec<MenuEntry> {
    let t = strings::text();
    vec![
        MenuEntry::Item(CMD_SETTINGS, clean_label(t.settings)),
        MenuEntry::Separator,
        MenuEntry::Item(CMD_SHOW_DESKTOP, clean_label(t.show_desktop)),
        MenuEntry::Item(CMD_TASK_MANAGER, clean_label(t.task_manager)),
        MenuEntry::Separator,
        MenuEntry::Item(CMD_DISABLE_BAR, clean_label(t.bar_restore_taskbar)),
        MenuEntry::Item(CMD_QUIT, clean_label(t.quit_dock)),
    ]
}

fn menu_body_height_dip(entries: &[MenuEntry]) -> f32 {
    let body_h: f32 = entries
        .iter()
        .map(|e| match e {
            MenuEntry::Item(..) | MenuEntry::Disabled(_) => MENU_ROW_H,
            MenuEntry::Separator => MENU_SEP_H,
        })
        .sum();
    MENU_PAD_Y * 2.0 + body_h
}

/// Measures the exact menu size `(width, height)` in DIPs using DirectWrite
/// text measurement + 17.6 DIP padding on each side.
#[must_use]
pub fn menu_size_dip_measured(gfx: &Gfx, entries: &[MenuEntry]) -> (f32, f32) {
    menu_size_dip(entries, |label, style| {
        gfx.measure_text(label, style, 320.0)
            .map_or(0.0, |(w, _)| w)
    })
}

/// The same size, with `measure` giving the width in DIPs of a label.
#[must_use]
pub fn menu_size_dip(
    entries: &[MenuEntry],
    measure: impl Fn(&str, TextStyle) -> f32,
) -> (f32, f32) {
    let style = TextStyle {
        size: MENU_FONT_SIZE,
        bold: false,
        mono: false,
        color: themed(MENU_TEXT),
    };
    let mut max_text_w = 0.0_f32;
    for entry in entries {
        if let MenuEntry::Item(_, label) | MenuEntry::Disabled(label) = entry {
            max_text_w = max_text_w.max(measure(label, style));
        }
    }
    let side_pad = MENU_PAD_X + MENU_TEXT_PAD_X; // 17.6 DIP each side
    let w = (max_text_w + side_pad * 2.0)
        .ceil()
        .clamp(MENU_MIN_W, 340.0);
    let h = menu_body_height_dip(entries);
    (w, h)
}

/// Returns the entry index and command under window-local DIP `y`.
#[must_use]
pub fn hit_test_menu_row(entries: &[MenuEntry], y_dip: f32) -> Option<(usize, u32)> {
    let mut cursor = MENU_PAD_Y;
    for (idx, entry) in entries.iter().enumerate() {
        match entry {
            MenuEntry::Item(cmd, _) => {
                if y_dip >= cursor && y_dip < cursor + MENU_ROW_H {
                    return Some((idx, *cmd));
                }
                cursor += MENU_ROW_H;
            }
            MenuEntry::Disabled(_) => cursor += MENU_ROW_H,
            MenuEntry::Separator => {
                cursor += MENU_SEP_H;
            }
        }
    }
    None
}

/// Shape of the menu while it is born from the bar:
/// the pill's top bulge rises and turns into the menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gelatin {
    /// Fraction of the final width (starts as a wide, shallow bulge).
    pub width: f32,
    /// Growth of the height from the bulge height to the final height
    /// (slightly over `1.0` while it overshoots).
    pub height: f32,
    /// `0.0` = bottom edge on the pill's top edge, `1.0` = final position
    /// (`MENU_GAP_ABOVE_BAR` above the bar).
    pub rise: f32,
    pub radius: f32,
    pub content_alpha: f32,
}

/// Height in DIPs of the bulge the menu starts from (same as the dock bulge).
pub const GELATIN_START_H: f32 = pixel_core::bar::BASE_BULGE_HEIGHT;

/// Evaluates the liquid/gelatin morph at linear progress `p` in `0.0..=1.0`:
/// the menu grows from a drop between 30 and 150 ms.
#[must_use]
pub fn gelatin_morph(progress: f32) -> Gelatin {
    let p = progress.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - p).powi(2);
    let inv = 1.0 - ease;
    let bounce = (std::f32::consts::PI * p).sin() * (1.0 - p) * 0.05;
    Gelatin {
        width: (0.58 + 0.42 * ease).clamp(0.0, 1.0),
        height: (ease + bounce).clamp(0.0, 1.04),
        rise: ease,
        // Starts as a tall rounded teardrop/capsule (~44 DIP radius at t=0,
        // ~30 DIP at 30 ms) and sharpens into MENU_RADIUS by 150 ms.
        radius: MENU_RADIUS + inv * inv * 36.0,
        content_alpha: ((p - 0.14) / 0.56).clamp(0.0, 1.0),
    }
}

/// Paints the context menu onto `canvas` at gelatin `progress` (`0.0..=1.0`).
/// The canvas is `width_dip` wide and `height_dip + gap_dip` tall: the final
/// menu fills the top `height_dip`; the last `gap_dip` is the strip between
/// the menu and the bar, where the bulge is born (its bottom starts on the
/// bar's top edge, i.e. the bottom of the canvas).
#[allow(clippy::too_many_arguments)]
pub fn paint_context_menu(
    canvas: &Canvas<'_>,
    entries: &[MenuEntry],
    hovered_idx: Option<usize>,
    width_dip: f32,
    height_dip: f32,
    gap_dip: f32,
    position: BarPosition,
    progress: f32,
    dpi: f32,
) -> Result<()> {
    let g = gelatin_morph(progress);
    let cur_w = (width_dip * g.width).min(width_dip) * dpi;
    let mut cur_h = (GELATIN_START_H + (height_dip - GELATIN_START_H) * g.height) * dpi;
    let (box_x, box_y);
    if position == BarPosition::Bottom {
        let box_bottom = (height_dip + gap_dip * (1.0 - g.rise)) * dpi;
        box_x = 0.0_f32;
        box_y = (box_bottom - cur_h).max(0.0);
        cur_h = box_bottom - box_y;
    } else {
        // Beside a column the menu is born against the bar and grows from the
        // middle of its height; the gap to the bar opens as it settles.
        let near_gap = gap_dip * g.rise * dpi;
        box_x = match position {
            BarPosition::Left => near_gap,
            _ => (width_dip * dpi + gap_dip * dpi) - near_gap - cur_w,
        }
        .max(0.0);
        cur_h = cur_h.min(height_dip * dpi);
        box_y = (height_dip * dpi - cur_h) * 0.5;
    }
    let radius = (g.radius * dpi).min(cur_h * 0.5).min(cur_w * 0.5);
    paint_menu_box(
        canvas,
        entries,
        hovered_idx,
        [box_x, box_y, cur_w, cur_h],
        radius,
        width_dip,
        g.content_alpha,
        dpi,
    )
}

/// Paints the menu's box and rows in `rect` (`[x, y, width, height]`, pixels). The
/// text is laid out for the final `width_dip` whatever the box measures now.
#[allow(clippy::too_many_arguments)]
pub fn paint_menu_box(
    canvas: &Canvas<'_>,
    entries: &[MenuEntry],
    hovered_idx: Option<usize>,
    [box_x, box_y, cur_w, cur_h]: [f32; 4],
    radius: f32,
    width_dip: f32,
    content_alpha: f32,
    dpi: f32,
) -> Result<()> {
    canvas.fill_panel(box_x, box_y, cur_w, cur_h, radius, dpi, themed(MENU_BG))?;

    let stroke = (1.0 * dpi).max(1.0);
    let border_f = D2D1_COLOR_F {
        r: f32::from(themed(MENU_BORDER).R) / 255.0,
        g: f32::from(themed(MENU_BORDER).G) / 255.0,
        b: f32::from(themed(MENU_BORDER).B) / 255.0,
        a: f32::from(themed(MENU_BORDER).A) / 255.0,
    };
    let border_rect = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: box_x + stroke * 0.5,
            top: box_y + stroke * 0.5,
            right: box_x + cur_w - stroke * 0.5,
            bottom: box_y + cur_h - stroke * 0.5,
        },
        radiusX: (radius - stroke * 0.5).max(0.0),
        radiusY: (radius - stroke * 0.5).max(0.0),
    };
    // SAFETY: Direct2D brush lives for the duration of DrawRoundedRectangle.
    unsafe {
        let brush = canvas.dc().CreateSolidColorBrush(&border_f, None)?;
        canvas
            .dc()
            .DrawRoundedRectangle(&border_rect, &brush, stroke, None);
    }

    if content_alpha <= 0.02 {
        return Ok(());
    }

    let faded = |color: Color| Color {
        A: (f32::from(color.A) * content_alpha).round() as u8,
        ..themed(color)
    };
    let text_color = faded(MENU_TEXT);
    let sep_color = Color {
        A: (f32::from(themed(MENU_SEP).A) * content_alpha).round() as u8,
        ..themed(MENU_SEP)
    };
    let style = TextStyle {
        size: MENU_FONT_SIZE * dpi,
        bold: false,
        mono: false,
        color: text_color,
    };

    let mut y = box_y + MENU_PAD_Y * dpi;
    // Text is laid out for the final width so it never truncates mid-animation.
    let max_text_w = (width_dip - (MENU_PAD_X + MENU_TEXT_PAD_X) * 2.0).max(20.0) * dpi;
    // Rows outside the growing box are clipped.
    let clip = D2D_RECT_F {
        left: box_x,
        top: box_y,
        right: box_x + cur_w,
        bottom: box_y + cur_h,
    };
    // SAFETY: Paired push/pop on the canvas device context.
    unsafe {
        canvas
            .dc()
            .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
    }
    for (idx, entry) in entries.iter().enumerate() {
        match entry {
            MenuEntry::Item(_, label) | MenuEntry::Disabled(label) => {
                let style = match entry {
                    MenuEntry::Disabled(_) => TextStyle {
                        color: faded(MENU_TEXT_DISABLED),
                        ..style
                    },
                    _ => style,
                };
                let row_h = MENU_ROW_H * dpi;
                if hovered_idx == Some(idx) && content_alpha > 0.7 {
                    canvas.fill_rounded(
                        box_x + MENU_PAD_X * dpi,
                        y + 1.0 * dpi,
                        (cur_w - MENU_PAD_X * 2.0 * dpi).max(2.0),
                        (row_h - 2.0 * dpi).max(2.0),
                        5.0 * dpi,
                        themed(MENU_HOVER),
                    )?;
                }
                let (_, th) = canvas.measure(label, style, max_text_w)?;
                canvas.text(
                    label,
                    style,
                    box_x + (MENU_PAD_X + MENU_TEXT_PAD_X) * dpi,
                    y + (row_h - th) * 0.5 - dpi,
                    max_text_w,
                )?;
                y += row_h;
            }
            MenuEntry::Separator => {
                let sep_h = MENU_SEP_H * dpi;
                // One crisp physical pixel, 14.4 DIP in from each side.
                let line_y = (y + sep_h * 0.5).round();
                let inset = (MENU_PAD_X + MENU_SEP_INSET) * dpi;
                canvas.fill_rounded(
                    box_x + inset,
                    line_y,
                    (cur_w - inset * 2.0).max(2.0),
                    (1.0 * dpi).round().max(1.0),
                    0.0,
                    sep_color,
                )?;
                y += sep_h;
            }
        }
    }
    // SAFETY: Matches the push above.
    unsafe {
        canvas.dc().PopAxisAlignedClip();
    }
    Ok(())
}

/// Whether a click at screen point `(x, y)` is outside `rect` (`[l, t, r, b]`).
#[must_use]
pub fn click_is_outside(x: i32, y: i32, rect: [i32; 4]) -> bool {
    x < rect[0] || x >= rect[2] || y < rect[1] || y >= rect[3]
}

/// Screen rectangle of the open menu (or widget card) and the coordinator window,
/// shared with the low-level mouse hook (which runs as a plain callback).
static HOOK_RECT: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];
static HOOK_HOST: AtomicIsize = AtomicIsize::new(0);
static HOOK_GEN: AtomicU64 = AtomicU64::new(0);
static HOOK_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(MSG_MENU_CLOSE);
const MSG_MOUSE_HOOK_REINSTALL: u32 = WM_APP + 2;

/// Low-level mouse hook that only exists while a popup (menu, Start, tray or
/// widget card) is open, running on its own dedicated message-loop thread
/// (`pixel-isla-mousehook`) so UI rendering never delays pointer input.
pub(crate) struct MouseHook {
    thread_id: u32,
    generation: u64,
    handle: Option<JoinHandle<()>>,
}

impl MouseHook {
    pub(crate) fn install(host: HWND, rect: [i32; 4], close_msg: u32) -> Option<Self> {
        let generation = HOOK_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        for (slot, value) in HOOK_RECT.iter().zip(rect) {
            slot.store(value, Ordering::Release);
        }
        HOOK_MSG.store(close_msg, Ordering::Release);
        HOOK_HOST.store(host.0 as isize, Ordering::Release);

        let (tx, rx) = mpsc::sync_channel::<Option<u32>>(1);
        let handle = thread::Builder::new()
            .name("pixel-isla-mousehook".to_string())
            .spawn(move || {
                let mut msg = MSG::default();
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                let tid = unsafe { GetCurrentThreadId() };
                let Some(mut hook) = install_ll_mouse_hook() else {
                    let _ = tx.send(None);
                    return;
                };
                let _ = tx.send(Some(tid));

                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    if msg.message == MSG_MOUSE_HOOK_REINSTALL {
                        unsafe {
                            let _ = UnhookWindowsHookEx(hook);
                        }
                        if let Some(new_hook) = install_ll_mouse_hook() {
                            hook = new_hook;
                        } else {
                            return;
                        }
                    }
                }
                unsafe {
                    let _ = UnhookWindowsHookEx(hook);
                }
            })
            .ok()?;

        match rx.recv().ok().flatten() {
            Some(thread_id) => Some(Self {
                thread_id,
                generation,
                handle: Some(handle),
            }),
            None => {
                let _ = handle.join();
                None
            }
        }
    }
}

fn install_ll_mouse_hook() -> Option<HHOOK> {
    // SAFETY: Installs a low-level mouse hook on the calling dedicated thread.
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        SetWindowsHookExW(WH_MOUSE_LL, Some(menu_mouse_hook), Some(module.into()), 0).ok()
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        if HOOK_GEN.load(Ordering::Acquire) == self.generation {
            HOOK_HOST.store(0, Ordering::Release);
        }
        // SAFETY: Signals the dedicated mouse hook thread to exit and unhook.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

unsafe extern "system" fn menu_mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            wparam.0 as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        )
    {
        let host = HOOK_HOST.load(Ordering::Acquire);
        if host != 0 && lparam.0 != 0 {
            // SAFETY: For WH_MOUSE_LL `lparam` points to a valid MSLLHOOKSTRUCT.
            let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            let rect = [
                HOOK_RECT[0].load(Ordering::Acquire),
                HOOK_RECT[1].load(Ordering::Acquire),
                HOOK_RECT[2].load(Ordering::Acquire),
                HOOK_RECT[3].load(Ordering::Acquire),
            ];
            if click_is_outside(info.pt.x, info.pt.y, rect) {
                let msg = HOOK_MSG.load(Ordering::Acquire);
                // SAFETY: Scalar notification to our coordinator window; the
                // click itself is not swallowed.
                unsafe {
                    let _ = PostMessageW(Some(HWND(host as *mut _)), msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
    // SAFETY: Standard hook chaining.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

struct MenuCallback {
    host_hwnd: HWND,
    entries: Vec<MenuEntry>,
    dpi: f32,
    /// Height of the final menu in physical pixels (the rest of the window is
    /// the transparent strip down to the bar).
    menu_h_px: i32,
    /// Where the menu is across its window, in pixels from the window's left edge;
    /// the rest of a column menu's window (toward the bar) is click-through.
    box_x_px: (i32, i32),
    tracking_leave: bool,
    hovered_idx: Option<usize>,
    closing: bool,
}

struct CachedMenuChrome {
    width: u32,
    height: u32,
    surface: CompositionDrawingSurface,
    visual: SpriteVisual,
}

/// Custom DirectComposition right-click menu popup with gelatin birth animation.
pub struct ContextMenuPopup {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    cached_chrome: Option<CachedMenuChrome>,
    state: Box<RefCell<MenuCallback>>,
    mouse_hook: Option<MouseHook>,
    visible: bool,
    /// Linear elapsed time in ms (`0.0..=MENU_GELATIN_MS`). `gelatin_morph`
    /// applies the easing curve itself; previously wrapping it in `EaseAnim`
    /// applied a double cubic ease-out (`1-(1-t)^9`, 99.8% done at 100 ms).
    anim_elapsed_ms: f32,
    /// Guards the very first tick right after `show()` so a slow `show()` frame
    /// does not eat half the birth animation on tick 1.
    anim_just_opened: bool,
    size_dip: (f32, f32),
    position: BarPosition,
}

impl ContextMenuPopup {
    pub fn new(gfx: &Gfx, host_hwnd: HWND) -> Result<Self> {
        register_class();
        // SAFETY: Registers a lightweight popup window owned by this UI thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None)?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                MENU_CLASS,
                w!("Pixel Isla Menu"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )?
        };
        // SAFETY: `hwnd` is a live window created on the compositor's thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        let state = Box::new(RefCell::new(MenuCallback {
            host_hwnd,
            entries: Vec::new(),
            dpi: 1.0,
            menu_h_px: 1,
            box_x_px: (0, i32::MAX),
            tracking_leave: false,
            hovered_idx: None,
            closing: false,
        }));
        // SAFETY: `state` lives inside `Self` behind a `RefCell` and the pointer
        // is cleared before `DestroyWindow`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *state) as isize);
        }
        Ok(Self {
            hwnd,
            _target: target,
            root,
            cached_chrome: None,
            state,
            mouse_hook: None,
            visible: false,
            anim_elapsed_ms: 0.0,
            anim_just_opened: false,
            size_dip: (1.0, 1.0),
            position: BarPosition::Bottom,
        })
    }

    pub fn hide(&mut self) {
        // Drop the hook first: no click may be reported once the menu is closed.
        self.mouse_hook = None;
        if !self.visible {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            st.closing = true;
            st.entries.clear();
            st.hovered_idx = None;
            st.tracking_leave = false;
        }
        self.visible = false;
        self.anim_elapsed_ms = 0.0;
        self.anim_just_opened = false;
        // SAFETY: Hides our own popup window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.state.borrow_mut().closing = false;
    }

    /// Shows the custom menu beside the bar edge and returns the menu's centre along
    /// the bar in screen pixels (so the bar pill bulge aligns with it).
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        gfx: &Gfx,
        entries: Vec<MenuEntry>,
        bar_pos: BarPosition,
        anchor_px: (i32, i32),
        bar_edge_px: i32,
        screen: RECT,
        dpi: f32,
    ) -> Result<i32> {
        if entries.is_empty() {
            self.hide();
            return Ok(match bar_pos {
                BarPosition::Bottom => anchor_px.0,
                BarPosition::Left | BarPosition::Right => anchor_px.1,
            });
        }
        let (w_dip, h_dip) = menu_size_dip_measured(gfx, &entries);
        let w_px = (w_dip * dpi).ceil() as i32;
        let h_px = (h_dip * dpi).ceil() as i32;
        let gap_px = (MENU_GAP_ABOVE_BAR * dpi).round() as i32;

        // The window of a bottom bar's menu is as wide as the menu and reaches down to
        // the bar; the one of a column is as tall as the menu and reaches across to the
        // bar. `box_x_px` is where the menu itself is inside that window.
        let (x, y, win_w_px, total_h_px, box_x_px) = match bar_pos {
            BarPosition::Bottom => {
                let x = (anchor_px.0 - w_px / 2)
                    .clamp(screen.left + 8, (screen.right - w_px - 8).max(screen.left));
                let y = (bar_edge_px - h_px - gap_px).max(screen.top + 8);
                (x, y, w_px, (bar_edge_px - y).max(h_px), (0, w_px))
            }
            BarPosition::Left => {
                let x = bar_edge_px.min((screen.right - w_px - gap_px - 8).max(screen.left + 8));
                let y = (anchor_px.1 - h_px / 2)
                    .clamp(screen.top + 8, (screen.bottom - h_px - 8).max(screen.top));
                (x, y, w_px + gap_px, h_px, (gap_px, gap_px + w_px))
            }
            BarPosition::Right => {
                let x = (bar_edge_px - w_px - gap_px).max(screen.left + 8);
                let y = (anchor_px.1 - h_px / 2)
                    .clamp(screen.top + 8, (screen.bottom - h_px - 8).max(screen.top));
                (x, y, w_px + gap_px, h_px, (0, w_px))
            }
        };

        {
            let mut st = self.state.borrow_mut();
            st.closing = false;
            st.entries = entries;
            st.dpi = dpi;
            st.menu_h_px = h_px;
            st.box_x_px = box_x_px;
            st.hovered_idx = None;
            st.tracking_leave = false;
        }
        self.position = bar_pos;
        self.size_dip = (w_dip, h_dip);
        self.visible = true;
        self.anim_elapsed_ms = 0.0;
        self.anim_just_opened = true;

        self.repaint(gfx)?;

        // SAFETY: Positions and activates our own popup window.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                win_w_px,
                total_h_px,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            // Windows may refuse the foreground; the mouse hook below closes
            // the menu on any outside click regardless (Esc is ignored).
            let _ = SetForegroundWindow(self.hwnd);
        }
        let host = self.state.borrow().host_hwnd;
        // Drop any previous hook first: its Drop clears the shared host.
        self.mouse_hook = None;
        let box_left = x + box_x_px.0;
        self.mouse_hook = MouseHook::install(
            host,
            [box_left, y, box_left + w_px, y + h_px],
            MSG_MENU_CLOSE,
        );
        // The menu's centre along the bar: x beside a bottom bar, y beside a column.
        Ok(match bar_pos {
            BarPosition::Bottom => x + w_px / 2,
            BarPosition::Left | BarPosition::Right => y + h_px / 2,
        })
    }

    /// Advances gelatin morph animation linearly over `MENU_GELATIN_MS` (~200 ms).
    /// Returns `true` if still animating.
    pub fn step_anim(&mut self, gfx: &Gfx, dt_ms: f32) -> bool {
        if !self.visible {
            return false;
        }
        if self.anim_elapsed_ms >= MENU_GELATIN_MS {
            return false;
        }
        // Cap the very first step to one 60 Hz frame so `show()` window setup
        // latency never jumps past the birth frames.
        let step = if self.anim_just_opened {
            self.anim_just_opened = false;
            dt_ms.clamp(0.0, 16.0)
        } else {
            dt_ms.max(0.0)
        };
        let prev = self.anim_elapsed_ms;
        self.anim_elapsed_ms = (self.anim_elapsed_ms + step).min(MENU_GELATIN_MS);
        if (self.anim_elapsed_ms - prev).abs() > 1e-4 {
            let _ = self.repaint(gfx);
        }
        self.anim_elapsed_ms < MENU_GELATIN_MS
    }

    pub fn repaint(&mut self, gfx: &Gfx) -> Result<()> {
        if !self.visible {
            return Ok(());
        }
        let (w_dip, h_dip) = self.size_dip;
        let (dpi, menu_h_px) = {
            let st = self.state.borrow();
            (st.dpi, st.menu_h_px)
        };
        let gap_dip = MENU_GAP_ABOVE_BAR;
        let column = self.position != BarPosition::Bottom;
        let w_px = (((w_dip + if column { gap_dip } else { 0.0 }) * dpi)
            .ceil()
            .max(1.0)) as u32;
        let h_px = if column {
            menu_h_px.max(1) as u32
        } else {
            (((h_dip + gap_dip) * dpi).ceil() as i32)
                .max(menu_h_px)
                .max(1) as u32
        };
        let size = Vector2::new(w_px as f32, h_px as f32);
        self.root.SetSize(size)?;
        let need_new = self
            .cached_chrome
            .as_ref()
            .is_none_or(|c| c.width != w_px || c.height != h_px);
        if need_new {
            let (surface, brush) = gfx.create_drawing_surface(w_px, h_px)?;
            let visual = gfx.compositor.CreateSpriteVisual()?;
            visual.SetBrush(&brush)?;
            visual.SetSize(size)?;
            let children = self.root.Children()?;
            children.RemoveAll()?;
            children.InsertAtTop(&visual)?;
            self.cached_chrome = Some(CachedMenuChrome {
                width: w_px,
                height: h_px,
                surface,
                visual,
            });
        }
        let progress = (self.anim_elapsed_ms / MENU_GELATIN_MS).clamp(0.0, 1.0);
        let position = self.position;
        if let Some(chrome) = &self.cached_chrome {
            chrome.visual.SetSize(size)?;
            let st = self.state.borrow();
            let entries = &st.entries;
            let hovered = st.hovered_idx;
            gfx.redraw_canvas(&chrome.surface, |canvas| {
                paint_context_menu(
                    canvas, entries, hovered, w_dip, h_dip, gap_dip, position, progress, dpi,
                )
            })?;
        }
        Ok(())
    }
}

impl Drop for ContextMenuPopup {
    fn drop(&mut self) {
        self.mouse_hook = None;
        // SAFETY: Clear user pointer before destroying our own window.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn register_class() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: Static class registration with a valid wndproc.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(menu_wndproc),
                hInstance: module.into(),
                lpszClassName: MENU_CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

/// Shared state of the popup window, if it is alive and not already borrowed.
///
/// # Safety
/// `hwnd` must be the popup window created in `ContextMenuPopup::new`.
unsafe fn callback<'a>(hwnd: HWND) -> Option<&'a RefCell<MenuCallback>> {
    // SAFETY: `GWLP_USERDATA` holds a `RefCell<MenuCallback>` while the window lives.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<MenuCallback>;
    // SAFETY: Non-null pointers are cleared before the owner drops.
    unsafe { ptr.as_ref() }
}

unsafe extern "system" fn menu_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            // The strip between the menu and the bar is click-through.
            // SAFETY: `hwnd` is the popup window.
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(state) = cell.try_borrow()
            {
                let x_screen = (lparam.0 & 0xFFFF) as i16 as i32;
                let y_screen = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rect = RECT::default();
                // SAFETY: Valid out-parameter for our own window.
                if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok()
                    && (y_screen - rect.top >= state.menu_h_px
                        || x_screen - rect.left < state.box_x_px.0
                        || x_screen - rect.left >= state.box_x_px.1)
                {
                    return LRESULT(HTTRANSPARENT as isize);
                }
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_KEYDOWN => {
            // By design, Esc does NOT close the bar's app context menu.
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let state_code = (wparam.0 & 0xFFFF) as u32;
            if state_code == WA_INACTIVE
                // SAFETY: `hwnd` is the popup window.
                && let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(state) = cell.try_borrow()
                && !state.closing
            {
                // SAFETY: Scalar notification to the coordinator window.
                unsafe {
                    let _ =
                        PostMessageW(Some(state.host_hwnd), MSG_MENU_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // SAFETY: `hwnd` is the popup window.
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut state) = cell.try_borrow_mut()
            {
                if !state.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    state.tracking_leave = true;
                }
                let y_dip = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi;
                let next_hover = hit_test_menu_row(&state.entries, y_dip).map(|(i, _)| i);
                if next_hover != state.hovered_idx {
                    state.hovered_idx = next_hover;
                    unsafe {
                        let _ = PostMessageW(
                            Some(state.host_hwnd),
                            MSG_MENU_HOVER,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            // SAFETY: `hwnd` is the popup window.
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(mut state) = cell.try_borrow_mut()
            {
                state.tracking_leave = false;
                if state.hovered_idx.take().is_some() {
                    unsafe {
                        let _ = PostMessageW(
                            Some(state.host_hwnd),
                            MSG_MENU_HOVER,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // SAFETY: `hwnd` is the popup window.
            if let Some(cell) = unsafe { callback(hwnd) }
                && let Ok(state) = cell.try_borrow()
            {
                let y_dip = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / state.dpi;
                if let Some((_, cmd)) = hit_test_menu_row(&state.entries, y_dip) {
                    unsafe {
                        let _ = PostMessageW(
                            Some(state.host_hwnd),
                            MSG_MENU_COMMAND,
                            WPARAM(cmd as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub const MSG_MENU_HOVER_REFRESH: u32 = MSG_MENU_HOVER;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_app_detection_distinguishes_exe_from_store_apps() {
        assert!(is_classic_app(r"C:\Windows\System32\cmd.exe"));
        assert!(is_classic_app("notepad.exe"));
        assert!(!is_classic_app(
            "shell:AppsFolder\\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"
        ));
        assert!(!is_classic_app("Microsoft.WindowsStore_8wekyb3d8bbwe!App"));
        assert!(!is_classic_app(""));
    }

    #[test]
    fn app_menu_uses_options_for_store_and_classic_apps() {
        // Store app, 1 window: New window, Pin, Separator, Close window (no admin / location).
        let store = app_menu_entries("shell:AppsFolder\\App!Main", false, 1);
        assert!(
            store
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_OPEN, _)))
        );
        assert!(
            store
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_TOGGLE_PIN, _)))
        );
        assert!(
            store
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_CLOSE_WINDOW, _)))
        );
        assert!(
            !store
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_CLOSE_ALL, _)))
        );
        assert!(
            !store
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_RUN_AS_ADMIN, _)))
        );
        assert!(
            !store
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_OPEN_LOCATION, _)))
        );

        // Classic app, 2 windows: adds Run as admin + Open file location, and Close all windows.
        let classic = app_menu_entries(r"C:\Windows\System32\cmd.exe", true, 2);
        assert!(
            classic
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_RUN_AS_ADMIN, _)))
        );
        assert!(
            classic
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_OPEN_LOCATION, _)))
        );
        assert!(
            classic
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_CLOSE_ALL, _)))
        );
        assert!(
            !classic
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_CLOSE_WINDOW, _)))
        );
    }

    #[test]
    fn app_menu_uses_open_when_closed_and_new_window_when_running() {
        let closed = app_menu_entries("shell:AppsFolder\\App!Main", true, 0);
        // «Abrir» (not «Nueva ventana»), pin toggle; nothing else.
        assert_eq!(closed.len(), 2);
        assert!(
            matches!(&closed[0], MenuEntry::Item(CMD_OPEN, label) if *label == clean_label(strings::text().open))
        );
        assert!(matches!(closed[1], MenuEntry::Item(CMD_TOGGLE_PIN, _)));

        let open = app_menu_entries("shell:AppsFolder\\App!Main", true, 1);
        assert!(
            matches!(&open[0], MenuEntry::Item(CMD_OPEN, label) if *label == clean_label(strings::text().new_window))
        );
    }

    #[test]
    fn clock_menu_uses_two_items() {
        let entries = clock_menu_entries();
        assert_eq!(entries.len(), 2);
        assert!(matches!(entries[0], MenuEntry::Item(CMD_TASK_MANAGER, _)));
        assert!(
            matches!(&entries[1], MenuEntry::Item(CMD_SETTINGS, label) if label.ends_with("..."))
        );
    }

    #[test]
    fn clean_label_strips_mnemonics_and_keeps_escaped_ampersands() {
        assert_eq!(clean_label("&Nueva ventana"), "Nueva ventana");
        assert_eq!(clean_label("A&&B"), "A&B");
        // CJK parenthesized mnemonics leave no «(C)» behind.
        assert_eq!(clean_label("关闭窗口(&C)"), "关闭窗口");
        assert_eq!(clean_label("关闭窗口（&C）"), "关闭窗口");
        assert_eq!(clean_label("Close (&W)"), "Close");
    }

    #[test]
    fn gelatin_morph_is_born_from_the_bar_and_settles_in_the_final_menu() {
        let start = gelatin_morph(0.0);
        let end = gelatin_morph(1.0);
        // Starts as a wide, shallow bulge on the bar's top edge ...
        assert!(start.width < 1.0);
        assert_eq!(start.height, 0.0);
        assert_eq!(start.rise, 0.0);
        assert_eq!(start.content_alpha, 0.0);
        assert!(start.radius > end.radius);
        // ... and ends exactly as the final menu.
        assert!((end.width - 1.0).abs() < 1e-4);
        assert!((end.height - 1.0).abs() < 1e-4);
        assert!((end.rise - 1.0).abs() < 1e-4);
        assert!((end.radius - MENU_RADIUS).abs() < 1e-4);
        assert!((end.content_alpha - 1.0).abs() < 1e-4);
        // It grows upward while rising and is visibly mid-flight at 50% (80 ms).
        let mid = gelatin_morph(0.5);
        assert!(mid.height > 0.5 && mid.height < 0.85);
        assert!(mid.rise > 0.5 && mid.rise < 0.85);
        assert!(mid.content_alpha > 0.3 && mid.content_alpha < 0.9);
        assert_eq!(MENU_GELATIN_MS, 160.0);
    }

    #[test]
    fn outside_click_is_detected_for_menu_and_bar_but_not_inside() {
        let rect = [100, 200, 300, 400];
        assert!(!click_is_outside(100, 200, rect));
        assert!(!click_is_outside(299, 399, rect));
        assert!(click_is_outside(300, 300, rect));
        assert!(click_is_outside(150, 400, rect));
        assert!(click_is_outside(99, 300, rect));
        // A click on the bar (below the menu) is outside.
        assert!(click_is_outside(200, 450, rect));
    }

    #[test]
    fn a_disabled_row_takes_its_place_but_no_click() {
        let entries = [
            MenuEntry::Item(1, "a".into()),
            MenuEntry::Disabled("b".into()),
            MenuEntry::Item(3, "c".into()),
        ];
        let row = |n: f32| MENU_PAD_Y + MENU_ROW_H * (n + 0.5);
        assert_eq!(hit_test_menu_row(&entries, row(0.0)), Some((0, 1)));
        assert_eq!(hit_test_menu_row(&entries, row(1.0)), None);
        assert_eq!(hit_test_menu_row(&entries, row(2.0)), Some((2, 3)));
        assert_eq!(
            menu_body_height_dip(&entries),
            MENU_PAD_Y * 2.0 + MENU_ROW_H * 3.0
        );
    }

    #[test]
    fn bar_menu_uses_localized_strings() {
        let entries = bar_menu_entries();
        assert!(
            entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_SETTINGS, s) if !s.is_empty()))
        );
        assert!(
            entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(CMD_DISABLE_BAR, s) if !s.is_empty()))
        );
    }
}
