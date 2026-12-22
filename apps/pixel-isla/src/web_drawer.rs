//! The pinned sites open inside a drawer that hangs under the
//! island: a WebView2 browser of 660 × 950 with its own persistent
//! profile (sessions stay signed in), a thin bar with back, the address,
//! «open in the browser», «pin this site» and close. Nothing exists until a
//! site is opened, and closing the drawer frees the whole browser. If the
//! WebView2 runtime is missing, `open` says so and the caller opens the
//! default browser instead.

use std::cell::RefCell;

use pixel_config::{WebPin, is_valid_web_url};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DocumentTitleChangedEventHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, SourceChangedEventHandler,
    take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
            Gdi::{
                BeginPaint, CreateFontW, CreateSolidBrush, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE,
                DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
                PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, HWND_TOPMOST,
                RegisterClassW, SW_SHOWNORMAL, SWP_NOACTIVATE, SetForegroundWindow, SetWindowPos,
                ShowWindow, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
                WM_PAINT, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP,
            },
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

use crate::bar::webs::open_web_url;

/// The drawer's size, in device-independent pixels (a tall phone-shaped page).
const SIZE_DIP: (f32, f32) = (660.0, 950.0);
const BAR_DIP: f32 = 38.0;
const BUTTON_DIP: f32 = 38.0;
const GAP_DIP: f32 = 8.0;
const BAR: u32 = 0x001C_1C1E;
const INK: u32 = 0x00F7_F5F5;
const DIM: u32 = 0x00A0_A0A0;
const CLASS: PCWSTR = w!("PixelIslaWebDrawer");
/// Segoe Fluent glyphs: back, open in a window, add, close.
const BACK: &str = "\u{E72B}";
const OPEN: &str = "\u{E8A7}";
const ADD: &str = "\u{E710}";
const CLOSE: &str = "\u{E711}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    Back,
    Open,
    Add,
    Close,
}

struct Drawer {
    hwnd: HWND,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    /// Where the page is now, for the bar and the buttons.
    url: String,
    title: String,
    /// Asked for before the browser was ready.
    pending: Option<String>,
}

thread_local! {
    static DRAWER: RefCell<Option<Drawer>> = const { RefCell::new(None) };
}

/// Whether the WebView2 runtime is installed.
#[must_use]
pub fn available() -> bool {
    let mut version = PWSTR::null();
    // SAFETY: Asks the loader for the installed runtime's version string.
    let found =
        unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    found.is_ok() && !version.is_null() && {
        // SAFETY: The loader allocated the string; this frees it once.
        drop(take_pwstr(version));
        true
    }
}

fn data_folder() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(
        std::path::Path::new(&base)
            .join("PixelIsla")
            .join("webplayer"),
    )
}

/// Opens `url` in the drawer under `anchor` (the island's pill: its horizontal
/// centre and bottom edge in screen pixels). Falls back to the default browser
/// if the drawer cannot start.
pub fn open(url: &str, anchor_x: i32, anchor_bottom: i32) {
    if !is_valid_web_url(url) {
        return;
    }
    if !available() || start(url, anchor_x, anchor_bottom).is_err() {
        open_web_url(url);
    }
}

/// Whether the drawer is on screen.
#[cfg(test)]
#[must_use]
pub fn is_open() -> bool {
    DRAWER.with(|slot| slot.try_borrow().is_ok_and(|drawer| drawer.is_some()))
}

fn start(url: &str, anchor_x: i32, anchor_bottom: i32) -> windows::core::Result<()> {
    let reuse = DRAWER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let drawer = slot.as_mut()?;
        match &drawer.webview {
            Some(webview) => {
                // SAFETY: A live page of this thread.
                let _ = unsafe { webview.Navigate(&HSTRING::from(url)) };
            }
            None => drawer.pending = Some(url.to_owned()),
        }
        // SAFETY: Our own window.
        let _ = unsafe { SetForegroundWindow(drawer.hwnd) };
        Some(())
    });
    if reuse.is_some() {
        return Ok(());
    }
    register_class();
    // SAFETY: Creates a popup of this UI thread; sized and placed right after.
    let hwnd = unsafe {
        let module = GetModuleHandleW(None)?;
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            w!("Pixel Isla Web"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            100,
            100,
            None,
            None,
            Some(module.into()),
            None,
        )?
    };
    place(hwnd, anchor_x, anchor_bottom);
    // SAFETY: Our own window; rounded corners are a DWM hint that may be ignored.
    unsafe {
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const round).cast(),
            size_of_val(&round) as u32,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
    }
    DRAWER.with(|slot| {
        *slot.borrow_mut() = Some(Drawer {
            hwnd,
            controller: None,
            webview: None,
            url: url.to_owned(),
            title: String::new(),
            pending: Some(url.to_owned()),
        });
    });
    if let Err(error) = create_browser(hwnd) {
        close();
        return Err(error);
    }
    Ok(())
}

/// The window under the pill, as large as fits the screen.
fn place(hwnd: HWND, anchor_x: i32, anchor_bottom: i32) {
    // SAFETY: Read-only monitor query and a move of our own window.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let point = windows::Win32::Foundation::POINT {
            x: anchor_x,
            y: anchor_bottom,
        };
        let work = pixel_shell::system::monitor_at(point)
            .or_else(pixel_shell::system::primary_monitor)
            .map_or(
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                },
                |m| RECT {
                    left: m.work_left,
                    top: m.work_top,
                    right: m.work_right,
                    bottom: m.work_bottom,
                },
            );
        let margin = (GAP_DIP * 2.0 * dpi) as i32;
        let width = ((SIZE_DIP.0 * dpi) as i32).min(work.right - work.left - margin);
        let top = (anchor_bottom + (GAP_DIP * dpi) as i32).max(work.top);
        let height = ((SIZE_DIP.1 * dpi) as i32).min(work.bottom - top - margin / 2);
        let left = (anchor_x - width / 2).clamp(
            work.left + margin / 2,
            (work.right - width - margin / 2).max(work.left),
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            left,
            top,
            width.max(320),
            height.max(320),
            SWP_NOACTIVATE,
        );
    }
}

fn create_browser(hwnd: HWND) -> windows::core::Result<()> {
    let folder = data_folder().map(|path| {
        let _ = std::fs::create_dir_all(&path);
        HSTRING::from(path.as_os_str())
    });
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            result?;
            let Some(environment) = environment else {
                return Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_POINTER,
                ));
            };
            let controller_done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |result, controller| {
                    result?;
                    if let Some(controller) = controller {
                        attach(hwnd, controller)?;
                    }
                    Ok(())
                },
            ));
            // SAFETY: The environment is live; the handler runs on this thread.
            unsafe { environment.CreateCoreWebView2Controller(hwnd, &controller_done) }
        },
    ));
    let user_data = folder
        .as_ref()
        .map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr()));
    // Extensions need the browser to be started with them enabled.
    let options = webview2_com::CoreWebView2EnvironmentOptions::default();
    // SAFETY: The options object is ours and not shared yet.
    unsafe { options.set_are_browser_extensions_enabled(true) };
    let options: ICoreWebView2EnvironmentOptions = options.into();
    // SAFETY: All strings and the options live through the call; the handler is kept by COM until it runs.
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), user_data, &options, &handler)
    }
}

/// Wires the page: size, events (address, title, links that open windows) and the first address.
fn attach(hwnd: HWND, controller: ICoreWebView2Controller) -> windows::core::Result<()> {
    // SAFETY: Live objects of this thread; the handlers are kept alive by the page.
    let webview = unsafe { controller.CoreWebView2()? };
    unsafe {
        let mut token = Default::default();
        let source = SourceChangedEventHandler::create(Box::new(|webview, _| {
            if let Some(webview) = webview {
                let mut uri = PWSTR::null();
                if webview.Source(&mut uri).is_ok() {
                    let text = take_pwstr(uri);
                    DRAWER.with(|slot| {
                        if let Ok(mut slot) = slot.try_borrow_mut()
                            && let Some(drawer) = slot.as_mut()
                        {
                            drawer.url = text;
                            invalidate(drawer.hwnd);
                        }
                    });
                }
            }
            Ok(())
        }));
        webview.add_SourceChanged(&source, &mut token)?;
        let title = DocumentTitleChangedEventHandler::create(Box::new(|webview, _| {
            if let Some(webview) = webview {
                let mut text = PWSTR::null();
                if webview.DocumentTitle(&mut text).is_ok() {
                    let text = take_pwstr(text);
                    DRAWER.with(|slot| {
                        if let Ok(mut slot) = slot.try_borrow_mut()
                            && let Some(drawer) = slot.as_mut()
                        {
                            drawer.title = text;
                        }
                    });
                }
            }
            Ok(())
        }));
        webview.add_DocumentTitleChanged(&title, &mut token)?;
        // Only web addresses are ever loaded.
        let starting = NavigationStartingEventHandler::create(Box::new(|_, args| {
            if let Some(args) = args {
                let mut uri = PWSTR::null();
                if args.Uri(&mut uri).is_ok() {
                    let address = take_pwstr(uri);
                    if !address.starts_with("https://") && !address.starts_with("http://") {
                        let _ = args.SetCancel(true);
                    }
                }
            }
            Ok(())
        }));
        webview.add_NavigationStarting(&starting, &mut token)?;
        // A link that wants a new window opens in the same drawer.
        let popup = NewWindowRequestedEventHandler::create(Box::new(|webview, args| {
            if let (Some(webview), Some(args)) = (webview, args) {
                let mut uri = PWSTR::null();
                if args.Uri(&mut uri).is_ok() {
                    let address = take_pwstr(uri);
                    let _ = args.SetHandled(true);
                    if is_valid_web_url(&address) {
                        let _ = webview.Navigate(&HSTRING::from(address));
                    }
                }
            }
            Ok(())
        }));
        webview.add_NewWindowRequested(&popup, &mut token)?;
        // No developer tools in the drawer: it is for reading pages, and a page's
        // own scripts or extensions get nothing more from them.
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetAreDevToolsEnabled(false);
        }
    }
    load_extensions(&webview);
    let first = DRAWER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let drawer = slot.as_mut()?;
        drawer.controller = Some(controller.clone());
        drawer.webview = Some(webview.clone());
        drawer.pending.take()
    });
    resize(hwnd);
    // SAFETY: Live objects of this thread.
    unsafe {
        controller.SetIsVisible(true)?;
        if let Some(url) = first {
            webview.Navigate(&HSTRING::from(url))?;
        }
    }
    Ok(())
}

/// Brings the drawer's profile in line with the settings: every extension it
/// holds is removed first (WebView2 keeps them in its data folder between runs,
/// so one taken out of Settings would otherwise stay with access to every page),
/// then the listed ones are added. One that the browser refuses is skipped; the
/// drawer works without it.
fn load_extensions(webview: &ICoreWebView2) {
    use std::{cell::Cell, rc::Rc};

    use windows::core::Interface;
    // Store extensions older than a week are downloaded again, in the background.
    crate::web_extensions::refresh_stale();
    let profile = webview
        .cast::<ICoreWebView2_13>()
        // SAFETY: Live object of this thread.
        .and_then(|w| unsafe { w.Profile() })
        .and_then(|p| p.cast::<ICoreWebView2Profile7>());
    let Ok(profile) = profile else {
        return;
    };
    let wanted = crate::web_extensions::loaded();
    let listed = {
        let profile = profile.clone();
        webview2_com::ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(
            move |_result, list| {
                let mut held = Vec::new();
                if let Some(list) = list {
                    let mut count = 0u32;
                    // SAFETY: A live list of this thread.
                    unsafe {
                        let _ = list.Count(&mut count);
                        for index in 0..count {
                            if let Ok(item) = list.GetValueAtIndex(index) {
                                held.push(item);
                            }
                        }
                    }
                }
                if held.is_empty() {
                    add_extensions(&profile, &wanted);
                    return Ok(());
                }
                // Add the listed ones once every removal has finished.
                let left = Rc::new(Cell::new(held.len()));
                let finish = {
                    let (left, profile, wanted) =
                        (Rc::clone(&left), profile.clone(), wanted.clone());
                    Rc::new(move || {
                        left.set(left.get() - 1);
                        if left.get() == 0 {
                            add_extensions(&profile, &wanted);
                        }
                    })
                };
                for item in held {
                    let done = Rc::clone(&finish);
                    let removed = webview2_com::BrowserExtensionRemoveCompletedHandler::create(
                        Box::new(move |_result| {
                            done();
                            Ok(())
                        }),
                    );
                    // SAFETY: A live extension; the handler is kept by COM until it runs.
                    if unsafe { item.Remove(&removed) }.is_err() {
                        // The handler will not run: count this one as finished.
                        finish();
                    }
                }
                Ok(())
            },
        ))
    };
    // SAFETY: The handler is kept by COM until it runs.
    if unsafe { profile.GetBrowserExtensions(&listed) }.is_err() {
        add_extensions(&profile, &crate::web_extensions::loaded());
    }
}

fn add_extensions(profile: &ICoreWebView2Profile7, folders: &[std::path::PathBuf]) {
    for folder in folders {
        let done = webview2_com::ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
            |_result, _extension| Ok(()),
        ));
        // SAFETY: The path lives through the call; the handler is kept by COM until it runs.
        unsafe {
            let _ = profile.AddBrowserExtension(&HSTRING::from(folder.as_os_str()), &done);
        }
    }
}

fn bar_height(hwnd: HWND) -> i32 {
    // SAFETY: Read-only query.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
    (BAR_DIP * dpi).round() as i32
}

/// Fits the page under the bar.
fn resize(hwnd: HWND) {
    let mut client = RECT::default();
    // SAFETY: Read-only query of our window.
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let bar = bar_height(hwnd);
    DRAWER.with(|slot| {
        if let Ok(slot) = slot.try_borrow()
            && let Some(drawer) = slot.as_ref()
            && let Some(controller) = &drawer.controller
        {
            // SAFETY: A live controller of this thread.
            let _ = unsafe {
                controller.SetBounds(RECT {
                    left: 0,
                    top: bar,
                    right: client.right,
                    bottom: client.bottom,
                })
            };
        }
    });
}

fn invalidate(hwnd: HWND) {
    // SAFETY: Repaints our own window.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

/// Closes the drawer and frees the browser.
pub fn close() {
    let drawer = DRAWER.with(|slot| slot.borrow_mut().take());
    if let Some(drawer) = drawer {
        if let Some(controller) = &drawer.controller {
            // SAFETY: Closes the browser once.
            let _ = unsafe { controller.Close() };
        }
        // SAFETY: Our own window.
        let _ = unsafe { DestroyWindow(drawer.hwnd) };
    }
}

/// Pins the page that is open (its title and address) in the Web tab.
fn pin_current() {
    let page = DRAWER.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|slot| slot.as_ref().map(|d| (d.url.clone(), d.title.clone())))
    });
    let Some((url, title)) = page else {
        return;
    };
    if !is_valid_web_url(&url) {
        return;
    }
    let name = if title.trim().is_empty() {
        url.clone()
    } else {
        title.trim().chars().take(40).collect()
    };
    let _ = pixel_config::update(&pixel_config::default_path(), |saved| {
        let mut config = saved.unwrap_or_default();
        let pins = &mut config.island.web.pins;
        if !pins.iter().any(|pin| pin.url == url) && pins.len() < 12 {
            pins.push(WebPin {
                name,
                url,
                color: String::new(),
            });
        }
        Ok(config)
    });
}

fn go_back() {
    DRAWER.with(|slot| {
        if let Ok(slot) = slot.try_borrow()
            && let Some(webview) = slot.as_ref().and_then(|d| d.webview.as_ref())
        {
            // SAFETY: A live page of this thread.
            let _ = unsafe { webview.GoBack() };
        }
    });
}

/// Which button is at the client point `x`, given the bar layout.
fn button_at(x: i32, width: i32, side: i32) -> Option<Button> {
    let from_right = width - x;
    match from_right {
        r if r < 0 => None,
        r if r <= side => Some(Button::Close),
        r if r <= 2 * side => Some(Button::Add),
        r if r <= 3 * side => Some(Button::Open),
        _ if x < side => Some(Button::Back),
        _ => None,
    }
}

fn paint(hwnd: HWND) {
    // SAFETY: Standard painting of our own window with GDI objects freed right after.
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let dpi = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let bar = (BAR_DIP * dpi).round() as i32;
        let side = (BUTTON_DIP * dpi).round() as i32;
        let brush = CreateSolidBrush(COLORREF(BAR));
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: client.right,
                bottom: bar,
            },
            brush,
        );
        let _ = DeleteObject(brush.into());
        SetBkMode(dc, TRANSPARENT);
        let icons = CreateFontW(
            -((15.0 * dpi) as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            w!("Segoe Fluent Icons"),
        );
        let text = CreateFontW(
            -((12.0 * dpi) as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            w!("Segoe UI"),
        );
        let old = SelectObject(dc, icons.into());
        SetTextColor(dc, COLORREF(INK));
        let glyph = |dc, glyph: &str, left: i32| {
            let mut wide: Vec<u16> = glyph.encode_utf16().collect();
            let mut rect = RECT {
                left,
                top: 0,
                right: left + side,
                bottom: bar,
            };
            DrawTextW(
                dc,
                &mut wide,
                &mut rect,
                windows::Win32::Graphics::Gdi::DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        };
        glyph(dc, BACK, 0);
        glyph(dc, OPEN, client.right - 3 * side);
        glyph(dc, ADD, client.right - 2 * side);
        glyph(dc, CLOSE, client.right - side);
        SelectObject(dc, text.into());
        SetTextColor(dc, COLORREF(DIM));
        let address = DRAWER.with(|slot| {
            slot.try_borrow()
                .ok()
                .and_then(|slot| slot.as_ref().map(|d| d.url.clone()))
                .unwrap_or_default()
        });
        let mut wide: Vec<u16> = address.encode_utf16().collect();
        let mut rect = RECT {
            left: side + (4.0 * dpi) as i32,
            top: 0,
            right: client.right - 3 * side - (4.0 * dpi) as i32,
            bottom: bar,
        };
        DrawTextW(
            dc,
            &mut wide,
            &mut rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(dc, old);
        let _ = DeleteObject(icons.into());
        let _ = DeleteObject(text.into());
        let _ = EndPaint(hwnd, &ps);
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
                lpfnWndProc: Some(drawer_proc),
                hInstance: module.into(),
                lpszClassName: CLASS,
                hbrBackground: CreateSolidBrush(COLORREF(BAR)),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn drawer_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            resize(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if w.0 == 0x1B => {
            close();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = i32::from(l.0 as i16);
            let y = i32::from((l.0 >> 16) as i16);
            let mut client = RECT::default();
            // SAFETY: Read-only query of our window.
            let (dpi, _) = unsafe {
                let _ = GetClientRect(hwnd, &mut client);
                (GetDpiForWindow(hwnd).max(96) as f32 / 96.0, 0)
            };
            let side = (BUTTON_DIP * dpi).round() as i32;
            if y < bar_height(hwnd) {
                match button_at(x, client.right, side) {
                    Some(Button::Back) => go_back(),
                    Some(Button::Open) => {
                        let url = DRAWER.with(|slot| {
                            slot.try_borrow()
                                .ok()
                                .and_then(|slot| slot.as_ref().map(|d| d.url.clone()))
                        });
                        if let Some(url) = url {
                            open_web_url(&url);
                            close();
                        }
                    }
                    Some(Button::Add) => pin_current(),
                    Some(Button::Close) => close(),
                    None => {}
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close();
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        // SAFETY: Default handling of the remaining messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_buttons_sit_at_the_edges() {
        let (width, side) = (660, 38);
        assert_eq!(button_at(10, width, side), Some(Button::Back));
        assert_eq!(button_at(width - 10, width, side), Some(Button::Close));
        assert_eq!(button_at(width - side - 10, width, side), Some(Button::Add));
        assert_eq!(
            button_at(width - 2 * side - 10, width, side),
            Some(Button::Open)
        );
        assert_eq!(button_at(300, width, side), None);
        assert_eq!(button_at(width + 5, width, side), None);
    }

    #[test]
    fn only_valid_web_addresses_are_ever_opened() {
        // Nothing opens, not even the browser, for anything but http(s).
        open("file:///C:/Windows/notepad.exe", 100, 100);
        open("javascript:alert(1)", 100, 100);
        assert!(!is_open());
    }

    #[test]
    fn the_runtime_probe_does_not_crash() {
        println!("WebView2 disponible: {}", available());
    }

    /// Opens the drawer on a page served by this PC's loopback (no network), checks that
    /// the browser loads it, and closes everything. Briefly shows a real window.
    #[test]
    #[ignore = "Briefly opens a real browser window; run by hand"]
    fn live_smoke_the_drawer_loads_a_local_page_and_closes() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            time::{Duration, Instant},
        };
        use windows::Win32::{
            System::WinRT::{
                CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
            },
            UI::WindowsAndMessaging::{
                DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
            },
        };
        if !available() {
            println!("sin WebView2: prueba omitida");
            return;
        }
        // SAFETY: A private dispatcher queue (and COM apartment) for this test thread.
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })
        };
        let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
            return;
        };
        let port = listener.local_addr().map_or(0, |a| a.port());
        let server = std::thread::spawn(move || {
            // Answers whatever arrives (the page, then maybe a favicon) until the listener is dropped.
            listener.set_nonblocking(false).ok();
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let body =
                    "<html><head><title>Pagina de prueba</title></head><body>hola</body></html>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let url = format!("http://127.0.0.1:{port}/");
        // Near the top-left, away from anything of the user's.
        if let Err(error) = start(&url, 700, 60) {
            panic!("el cajón no arrancó: {error}");
        }
        let end = Instant::now() + Duration::from_secs(20);
        let mut loaded = false;
        let mut msg = MSG::default();
        while Instant::now() < end && !loaded {
            // SAFETY: Standard message pump of this thread.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            loaded = DRAWER.with(|slot| {
                slot.borrow().as_ref().is_some_and(|d| {
                    d.title == "Pagina de prueba" && d.url.starts_with("http://127.0.0.1")
                })
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("página cargada en el cajón: {loaded}");
        assert!(loaded, "la página local no llegó a cargarse");
        assert!(is_open());
        close();
        assert!(!is_open());
        drop(server);
    }
}
