//! Animated wallpaper: a video behind the desktop icons, one window per
//! screen, decoded by the GPU through Media Foundation's media engine.
//!
//! One thread (`Wallpaper::start`) owns everything. Each screen has a child
//! window of the desktop's wallpaper host (`WorkerW`), so the icons stay on
//! top and the original wallpaper comes back when the window goes away, also
//! if the program dies. The engine decodes into a Direct3D texture; Direct2D
//! draws it (with the colour matrix) into the window's swap chain.
//!
//! Playing follows [`pixel_core::wallpaper::Playback`]: only while the desktop
//! shows, paused under maximized windows and games, released after a minute.

use std::{
    cell::Cell,
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread::JoinHandle,
    time::Instant,
};

use pixel_config::LiveWallpaperConfig;
use pixel_core::wallpaper::{
    Action, Playback, Rect as CoreRect, color_matrix, cover_crop, hides_desktop, is_untouched,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Direct2D::{
                CLSID_D2D1ColorMatrix,
                Common::{
                    D2D1_ALPHA_MODE_IGNORE, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE,
                D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
                D2D1_COLORMATRIX_PROP_COLOR_MATRIX, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_PROPERTY_TYPE_MATRIX_5X4, D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext,
                ID2D1Effect, ID2D1Factory1,
            },
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice,
                ID3D11Device, ID3D11Multithread, ID3D11Texture2D,
            },
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Dxgi::{
                Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_EFFECT_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice,
                IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
            },
            Gdi::{
                InvalidateRect, MapWindowPoints, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE,
                RDW_UPDATENOW, RedrawWindow,
            },
        },
        Media::MediaFoundation::{
            CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
            IMFMediaEngineClassFactory, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
            MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_CANPLAY,
            MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY,
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
            MFCreateAttributes, MFCreateDXGIDeviceManager, MFSTARTUP_FULL, MFShutdown, MFStartup,
            MFVideoNormalizedRect,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Threading::GetCurrentThreadId,
        },
        UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_CLOAKED,
            EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW,
            EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
            EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EnumWindows, FindWindowExW,
            FindWindowW, GWL_STYLE, GetClassNameW, GetMessageW, GetWindowLongPtrW, GetWindowRect,
            HTTRANSPARENT, HWND_BOTTOM, IsIconic, IsWindowVisible, KillTimer, MSG, OBJID_WINDOW,
            PM_NOREMOVE, PeekMessageW, PostThreadMessageW, RegisterClassW, SMTO_NORMAL,
            SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE,
            SendMessageTimeoutW, SetParent, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
            SystemParametersInfoW, TranslateMessage, WINEVENT_OUTOFCONTEXT,
            WINEVENT_SKIPOWNPROCESS, WM_APP, WM_ERASEBKGND, WM_NCHITTEST, WM_QUIT, WM_TIMER,
            WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
            WS_VISIBLE,
        },
    },
    core::{BOOL, BSTR, Interface, implement, w},
};

/// To the log; tests also see it.
fn note(text: &str) {
    crate::log::line(text);
    #[cfg(test)]
    eprintln!("{text}");
}

const WM_ENGINE: u32 = WM_APP + 1;
const WM_CONFIG: u32 = WM_APP + 2;
/// Window events (a window moved, shown, hidden, minimised, a new one in front)
/// make the wallpaper look at the desktop again, once per burst: this long after
/// the first event. With no events nothing wakes the thread.
const DEBOUNCE_MS: u32 = 120;
const WM_WATCH: u32 = WM_APP + 3;
/// Frame polling; the engine only hands over a frame when a new one is ready.
const FRAME_MS: u32 = 16;

/// Handle of the wallpaper thread. Dropping it ends the wallpaper and the
/// original comes back.
pub struct Wallpaper {
    thread_id: u32,
    config: Arc<Mutex<LiveWallpaperConfig>>,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    wakeups: Arc<std::sync::atomic::AtomicU64>,
}

impl Wallpaper {
    /// Starts the thread; no windows exist until a video is chosen.
    ///
    /// # Errors
    /// If the thread or the graphics device cannot start.
    pub fn start(config: &LiveWallpaperConfig) -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(config.clone()));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = Arc::clone(&shared);
        #[cfg(test)]
        let wakeups = Arc::new(std::sync::atomic::AtomicU64::new(0));
        #[cfg(test)]
        let thread_wakeups = Arc::clone(&wakeups);
        let thread = std::thread::Builder::new()
            .name("pixel-isla-wallpaper".into())
            .spawn(move || {
                run(
                    &thread_shared,
                    &ready_tx,
                    #[cfg(test)]
                    &thread_wakeups,
                )
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                config: shared,
                thread: Some(thread),
                #[cfg(test)]
                wakeups,
            }),
            Ok(Err(reason)) => {
                let _ = thread.join();
                Err(reason)
            }
            Err(_) => Err("el hilo del fondo animado terminó al arrancar".into()),
        }
    }

    /// New settings (video, screens or colours).
    pub fn apply(&self, config: &LiveWallpaperConfig) {
        *self.config.lock().unwrap_or_else(PoisonError::into_inner) = config.clone();
        // SAFETY: Posting a plain message to a live thread of this process.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_CONFIG, WPARAM(0), LPARAM(0)) };
    }
}

impl Drop for Wallpaper {
    fn drop(&mut self) {
        // SAFETY: As above.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// ------------------------------------------------------------------ engine

/// Receives the media engine's events and hands them to the wallpaper thread.
#[implement(IMFMediaEngineNotify)]
struct Notify {
    thread_id: u32,
    /// The screen's serial number, not its place in the list.
    screen: usize,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        // SAFETY: Posting to the wallpaper thread; if it is gone, the post fails harmlessly.
        let _ = unsafe {
            PostThreadMessageW(
                self.thread_id,
                WM_ENGINE,
                WPARAM(self.screen),
                LPARAM(event as isize),
            )
        };
        Ok(())
    }
}

/// Direct3D, Direct2D and Media Foundation objects every screen shares.
struct Gpu {
    device: ID3D11Device,
    manager: IMFDXGIDeviceManager,
    d2d: ID2D1DeviceContext,
    factory: IDXGIFactory2,
    class: IMFMediaEngineClassFactory,
}

impl Gpu {
    fn new() -> windows::core::Result<Self> {
        let mut device = None;
        // SAFETY: Out parameter for a new device; the flags only add features.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        let device = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        // The media engine uses the device from its own threads.
        if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
            // SAFETY: Plain setter on a live interface.
            let _ = unsafe { multithread.SetMultithreadProtected(true) };
        }
        let mut token = 0u32;
        let mut manager = None;
        // SAFETY: Out parameters for a new manager, then bound to our device.
        let manager = unsafe {
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            manager.ResetDevice(&device, token)?;
            manager
        };
        let dxgi: IDXGIDevice = device.cast()?;
        // SAFETY: Standard Direct2D setup on the device above.
        let (d2d, factory) = unsafe {
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi)?;
            let context = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let adapter = dxgi.GetAdapter()?;
            (context, adapter.GetParent::<IDXGIFactory2>()?)
        };
        // SAFETY: Creates the engine factory in this process.
        let class = unsafe {
            CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?
        };
        Ok(Self {
            device,
            manager,
            d2d,
            factory,
            class,
        })
    }
}

/// What a screen holds only while it plays or is paused.
struct Surface {
    swap: IDXGISwapChain1,
    target: ID2D1Bitmap1,
    texture: ID3D11Texture2D,
    frame: ID2D1Bitmap1,
    effect: Option<ID2D1Effect>,
}

struct Screen {
    serial: usize,
    id: String,
    rect: RECT,
    file: String,
    hwnd: HWND,
    playback: Playback,
    engine: Option<IMFMediaEngine>,
    ready: bool,
    /// The decoder has a real first picture: earlier ticks would draw black.
    first_frame: bool,
    surface: Option<Surface>,
    video_size: (u32, u32),
    last_pts: i64,
    /// Where the video was when it was released, to resume close to it.
    resume_at: f64,
    shown: bool,
}

struct App {
    gpu: Gpu,
    thread_id: u32,
    started: Instant,
    screens: Vec<Screen>,
    colors: LiveWallpaperConfig,
    /// Ids Windows gave the window-less timers (0 = not running).
    frame_timer: usize,
    /// One-shot: look at the desktop soon after a burst of window events.
    debounce_timer: usize,
    /// One-shot: the moment a paused video is due to be released.
    release_timer: usize,
    /// Numbers the screens: an engine's events name a screen by its serial,
    /// never by its place in the list (which moves when a screen is removed).
    next_serial: usize,
    /// Global window-event hooks, installed ONLY while at least one screen has
    /// an active wallpaper window so the idle thread never wakes on OS window churn.
    hooks: Option<WindowEventHooks>,
}

fn run(
    shared: &Arc<Mutex<LiveWallpaperConfig>>,
    ready: &mpsc::Sender<Result<u32, String>>,
    #[cfg(test)] wakeups: &std::sync::atomic::AtomicU64,
) {
    // SAFETY: Initializes COM and Media Foundation for this thread; undone at the end.
    let started = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)
    };
    let gpu = started.and_then(|()| Gpu::new());
    let gpu = match gpu {
        Ok(gpu) => gpu,
        Err(error) => {
            let _ = ready.send(Err(format!("no se pudo preparar el vídeo: {error}")));
            // SAFETY: Balances the calls above.
            unsafe {
                let _ = MFShutdown();
                CoUninitialize();
            }
            return;
        }
    };
    // SAFETY: Always safe to read the thread id.
    let thread_id = unsafe { GetCurrentThreadId() };
    register_class();
    let mut app = App {
        gpu,
        thread_id,
        started: Instant::now(),
        screens: Vec::new(),
        colors: LiveWallpaperConfig::default(),
        frame_timer: 0,
        debounce_timer: 0,
        release_timer: 0,
        next_serial: 0,
        hooks: None,
    };
    // Creates this thread's message queue before anyone can post to it.
    let mut msg = MSG::default();
    // SAFETY: Peeking without removing; the range is a message that never arrives.
    let _ = unsafe { PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_NOREMOVE) };
    let _ = ready.send(Ok(thread_id));
    let config = shared
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    app.reconcile(&config);
    // SAFETY: Standard message loop of this thread.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        #[cfg(test)]
        wakeups.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match msg.message {
            WM_WATCH => app.arm_debounce(),
            WM_CONFIG => {
                let config = shared
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                app.reconcile(&config);
            }
            WM_ENGINE => app.engine_event(msg.wParam.0, msg.lParam.0 as u32),
            WM_TIMER
                if msg.hwnd.0.is_null()
                    && app.frame_timer != 0
                    && msg.wParam.0 == app.frame_timer =>
            {
                app.draw_frames();
            }
            WM_TIMER if msg.hwnd.0.is_null() && msg.wParam.0 == app.debounce_timer => {
                kill_thread_timer(&mut app.debounce_timer);
                WATCH_PENDING.set(false);
                app.watch();
            }
            WM_TIMER if msg.hwnd.0.is_null() && msg.wParam.0 == app.release_timer => {
                kill_thread_timer(&mut app.release_timer);
                app.watch();
            }
            _ => {
                // SAFETY: Standard dispatch.
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
    app.teardown();
    kill_thread_timer(&mut app.debounce_timer);
    kill_thread_timer(&mut app.release_timer);
    drop(app);
    // SAFETY: Balances the setup above.
    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
    refresh_desktop();
}

impl App {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Brings screens, videos and colours in line with the settings.
    fn reconcile(&mut self, config: &LiveWallpaperConfig) {
        self.colors = config.clone();
        let wanted: Vec<(String, RECT, String)> = if config.enabled {
            crate::system::monitors_with_ids()
                .into_iter()
                .filter_map(|(id, monitor)| {
                    let file = video_for(config, &id);
                    (!file.is_empty() && std::path::Path::new(&file).is_file()).then_some((
                        id,
                        monitor.screen,
                        file,
                    ))
                })
                .collect()
        } else {
            Vec::new()
        };
        // Screens that are gone or changed are closed.
        let mut index = 0;
        while index < self.screens.len() {
            let screen = &self.screens[index];
            let keep = wanted.iter().any(|(id, rect, file)| {
                *id == screen.id && same_rect(*rect, screen.rect) && *file == screen.file
            });
            if keep {
                index += 1;
            } else {
                let mut gone = self.screens.remove(index);
                gone.close();
            }
        }
        for (id, rect, file) in wanted {
            if self.screens.iter().any(|screen| screen.id == id) {
                continue;
            }
            let Some(hwnd) = attach_window(rect) else {
                note("fondo animado: no se encontró dónde colgar la ventana del escritorio");
                continue;
            };
            let serial = self.next_serial;
            self.next_serial += 1;
            self.screens.push(Screen {
                serial,
                id,
                rect,
                file,
                hwnd,
                playback: Playback::default(),
                engine: None,
                ready: false,
                first_frame: false,
                surface: None,
                video_size: (0, 0),
                last_pts: -1,
                resume_at: 0.0,
                shown: false,
            });
        }
        // New colours take effect with the next frame.
        for screen in &mut self.screens {
            if let Some(surface) = &mut screen.surface {
                surface.effect = None;
            }
        }
        self.sync_window_hooks();
        self.watch();
    }

    /// Installs global WinEvent hooks only when there is at least one active
    /// wallpaper screen; drops them when idle so desktop window activity never
    /// wakes this thread.
    fn sync_window_hooks(&mut self) {
        if self.screens.is_empty() {
            self.hooks = None;
            kill_thread_timer(&mut self.debounce_timer);
            WATCH_PENDING.set(false);
        } else if self.hooks.is_none() {
            self.hooks = Some(WindowEventHooks::install());
        }
    }

    /// Looks at the desktop: which screens are covered. Called when a window
    /// event settles, when a paused video is due, and after a settings change.
    fn watch(&mut self) {
        let now = self.now_ms();
        let covered = covered_screens(self.screens.iter().map(|screen| to_core(screen.rect)));
        let game = crate::cover::exclusive_d3d_fullscreen();
        for index in 0..self.screens.len() {
            let hidden = covered.get(index).copied().unwrap_or(false) || game;
            #[cfg(test)]
            let hidden =
                hidden && !tests::ASSUME_VISIBLE.load(std::sync::atomic::Ordering::Relaxed);
            match self.screens[index].playback.update(hidden, now) {
                Action::Play => self.play(index),
                Action::Pause => self.pause(index),
                Action::Release => self.screens[index].release(),
                Action::Nothing => {}
            }
        }
        self.sync_frame_timer();
        self.arm_release();
    }

    /// A window event came: look at the desktop once the burst has settled.
    fn arm_debounce(&mut self) {
        if self.debounce_timer == 0 {
            // SAFETY: Thread timer; Windows picks the id.
            self.debounce_timer = unsafe { SetTimer(None, 0, DEBOUNCE_MS, None) };
        }
    }

    /// Wakes the thread at the one moment a paused video is due to be freed;
    /// with nothing paused there is no timer at all.
    fn arm_release(&mut self) {
        kill_thread_timer(&mut self.release_timer);
        let due = self
            .screens
            .iter()
            .filter_map(|screen| screen.playback.release_due_ms())
            .min();
        if let Some(due) = due {
            // SAFETY: Thread timer; Windows picks the id.
            self.release_timer =
                unsafe { SetTimer(None, 0, release_delay(due, self.now_ms()), None) };
        }
    }

    /// Frames are polled only while some screen is playing.
    fn sync_frame_timer(&mut self) {
        let want = self.screens.iter().any(|screen| {
            screen.ready
                && screen.engine.as_ref().is_some_and(|engine| {
                    // SAFETY: A live engine.
                    !unsafe { engine.IsPaused() }.as_bool()
                })
        });
        if want && self.frame_timer == 0 {
            // SAFETY: Thread timer; Windows picks the id.
            self.frame_timer = unsafe { SetTimer(None, 0, FRAME_MS, None) };
        } else if !want && self.frame_timer != 0 {
            // SAFETY: Kills the timer set above.
            unsafe {
                let _ = KillTimer(None, self.frame_timer);
            }
            self.frame_timer = 0;
        }
    }

    fn play(&mut self, index: usize) {
        if let Some(engine) = &self.screens[index].engine {
            // SAFETY: A live engine.
            let _ = unsafe { engine.Play() };
        } else if let Err(error) = self.load(index) {
            note(&format!(
                "fondo animado: no se pudo abrir el vídeo: {error}"
            ));
        }
    }

    fn load(&mut self, index: usize) -> windows::core::Result<()> {
        let notify: IMFMediaEngineNotify = Notify {
            thread_id: self.thread_id,
            screen: self.screens[index].serial,
        }
        .into();
        let mut attributes: Option<IMFAttributes> = None;
        // SAFETY: Out parameter for a new attribute store, filled with live interfaces.
        let engine = unsafe {
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &self.gpu.manager)?;
            attributes.SetUINT32(
                &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            )?;
            let engine = self.gpu.class.CreateInstance(0, &attributes)?;
            engine.SetMuted(true)?;
            engine.SetLoop(true)?;
            engine.SetSource(&BSTR::from(self.screens[index].file.as_str()))?;
            engine
        };
        let screen = &mut self.screens[index];
        screen.engine = Some(engine);
        screen.ready = false;
        screen.first_frame = false;
        screen.last_pts = -1;
        Ok(())
    }

    fn pause(&mut self, index: usize) {
        if let Some(engine) = &self.screens[index].engine {
            // SAFETY: A live engine.
            let _ = unsafe { engine.Pause() };
        }
    }

    fn engine_event(&mut self, serial: usize, event: u32) {
        let Some(screen) = self
            .screens
            .iter_mut()
            .find(|screen| screen.serial == serial)
        else {
            return;
        };
        let Some(engine) = screen.engine.clone() else {
            return;
        };
        if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32 {
            let (mut w, mut h) = (0u32, 0u32);
            // SAFETY: Out parameters of a live engine.
            let _ = unsafe { engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)) };
            screen.video_size = (w, h);
            if screen.resume_at > 0.0 {
                // SAFETY: A live engine.
                let _ = unsafe { engine.SetCurrentTime(screen.resume_at) };
            }
        } else if event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32 {
            screen.ready = true;
            // SAFETY: A live engine.
            let _ = unsafe { engine.Play() };
            self.sync_frame_timer();
        } else if event == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 as u32 {
            screen.first_frame = true;
        } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
            note("fondo animado: el motor de vídeo no pudo reproducir el archivo");
            screen.release();
            self.sync_frame_timer();
        }
    }

    fn draw_frames(&mut self) {
        let mut lost = false;
        for index in 0..self.screens.len() {
            if self.screens[index].engine.is_none() || !self.screens[index].first_frame {
                continue;
            }
            if self.screens[index].surface.is_none() {
                match Surface::new(&self.gpu, &self.screens[index]) {
                    Ok(surface) => self.screens[index].surface = Some(surface),
                    Err(error) => {
                        note(&format!("fondo animado: sin superficie: {error}"));
                        self.screens[index].release();
                        continue;
                    }
                }
            }
            let colors = self.colors.clone();
            if let Err(error) = self.screens[index].draw(&self.gpu, &colors) {
                // A removed or reset device needs everything rebuilt.
                lost = true;
                note(&format!("fondo animado: fallo al dibujar: {error}"));
            }
        }
        if lost {
            let config = self.colors.clone();
            self.teardown();
            match Gpu::new() {
                Ok(gpu) => self.gpu = gpu,
                Err(error) => note(&format!("fondo animado: sin GPU: {error}")),
            }
            self.reconcile(&config);
        }
    }

    fn teardown(&mut self) {
        for mut screen in self.screens.drain(..) {
            screen.close();
        }
        self.sync_window_hooks();
        self.sync_frame_timer();
    }
}

/// Milliseconds from `now` until `due` (plus a margin so it is really past).
fn release_delay(due: u64, now: u64) -> u32 {
    u32::try_from(due.saturating_sub(now).saturating_add(50))
        .unwrap_or(u32::MAX)
        .max(50)
}

fn kill_thread_timer(timer: &mut usize) {
    if *timer != 0 {
        // SAFETY: Kills a thread timer this module set.
        unsafe {
            let _ = KillTimer(None, *timer);
        }
        *timer = 0;
    }
}

thread_local! {
    /// A window event is already waiting to be looked at (set by the hook, which
    /// runs on the wallpaper thread itself, cleared when the debounce fires).
    static WATCH_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// The window events that can change what covers the desktop.
struct WindowEventHooks([HWINEVENTHOOK; 6]);

impl WindowEventHooks {
    fn install() -> Self {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        let mut hooks = [HWINEVENTHOOK::default(); 6];
        for (slot, (low, high)) in hooks.iter_mut().zip(ranges) {
            // SAFETY: `on_window_event` matches `WINEVENTPROC`; it runs on this thread.
            *slot = unsafe { SetWinEventHook(low, high, None, Some(on_window_event), 0, 0, flags) };
        }
        Self(hooks)
    }
}

impl Drop for WindowEventHooks {
    fn drop(&mut self) {
        for hook in self.0 {
            if !hook.is_invalid() {
                // SAFETY: A hook made by `install` on this same thread.
                let _ = unsafe { UnhookWinEvent(hook) };
            }
        }
    }
}

unsafe extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only whole windows; a moved window only matters when it is the one in front.
    if id_object != OBJID_WINDOW.0 || id_child != 0 || hwnd.is_invalid() {
        return;
    }
    if event == EVENT_OBJECT_LOCATIONCHANGE
        && (hwnd.0 as isize) != crate::tracker::foreground_window()
    {
        return;
    }
    if WATCH_PENDING.replace(true) {
        return;
    }
    // SAFETY: Posting a plain message to this very thread.
    let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_WATCH, WPARAM(0), LPARAM(0)) };
}

fn dimensions(rect: RECT) -> (u32, u32) {
    (
        u32::try_from(rect.right - rect.left).unwrap_or(1).max(1),
        u32::try_from(rect.bottom - rect.top).unwrap_or(1).max(1),
    )
}

impl Surface {
    fn new(gpu: &Gpu, screen: &Screen) -> windows::core::Result<Self> {
        let (width, height) = dimensions(screen.rect);
        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        let texture_description = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let format = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        };
        let properties = |options| D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: format,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: Direct3D and Direct2D calls on live objects with matching descriptions.
        unsafe {
            let swap = gpu.factory.CreateSwapChainForHwnd(
                &gpu.device,
                screen.hwnd,
                &description,
                None,
                None,
            )?;
            let back: IDXGISurface = swap.GetBuffer(0)?;
            let target = gpu.d2d.CreateBitmapFromDxgiSurface(
                &back,
                Some(&properties(
                    D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                )),
            )?;
            let mut texture = None;
            gpu.device
                .CreateTexture2D(&texture_description, None, Some(&mut texture))?;
            let texture = texture.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let surface: IDXGISurface = texture.cast()?;
            let frame = gpu.d2d.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&properties(D2D1_BITMAP_OPTIONS_NONE)),
            )?;
            Ok(Self {
                swap,
                target,
                texture,
                frame,
                effect: None,
            })
        }
    }
}

impl Screen {
    fn draw(&mut self, gpu: &Gpu, colors: &LiveWallpaperConfig) -> windows::core::Result<()> {
        if self.render(gpu, colors)? {
            self.present()?;
        }
        Ok(())
    }

    fn present(&mut self) -> windows::core::Result<()> {
        if let Some(surface) = &self.surface {
            // SAFETY: A live swap chain.
            unsafe { surface.swap.Present(0, DXGI_PRESENT(0)) }.ok()?;
        }
        if !self.shown {
            self.shown = true;
            // SAFETY: Our own window.
            let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNA) };
        }
        Ok(())
    }

    /// Draws the newest frame into the back buffer; `false` if there was none.
    fn render(&mut self, gpu: &Gpu, colors: &LiveWallpaperConfig) -> windows::core::Result<bool> {
        let (Some(engine), Some(surface)) = (&self.engine, &mut self.surface) else {
            return Ok(false);
        };
        // SAFETY: A live engine; the time only tells whether a new frame came.
        let pts = unsafe { engine.OnVideoStreamTick() }.unwrap_or(-1);
        if pts == self.last_pts {
            return Ok(false);
        }
        self.last_pts = pts;
        let (width, height) = dimensions(self.rect);
        let (left, top, right, bottom) = cover_crop(self.video_size, (width, height));
        let source = MFVideoNormalizedRect {
            left,
            top,
            right,
            bottom,
        };
        let destination = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        // SAFETY: Direct2D drawing on live objects, on the thread that owns the context.
        unsafe {
            engine.TransferVideoFrame(&surface.texture, Some(&source), &destination, None)?;
            let context = &gpu.d2d;
            context.SetTarget(&surface.target);
            context.BeginDraw();
            if is_untouched(colors) {
                context.DrawBitmap(
                    &surface.frame,
                    None,
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            } else {
                if surface.effect.is_none() {
                    let effect = context.CreateEffect(&CLSID_D2D1ColorMatrix)?;
                    effect.SetInput(0, &surface.frame, true);
                    let bytes: Vec<u8> = color_matrix(colors)
                        .iter()
                        .flatten()
                        .flat_map(|value| value.to_le_bytes())
                        .collect();
                    effect.SetValue(
                        D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_MATRIX_5X4,
                        &bytes,
                    )?;
                    surface.effect = Some(effect);
                }
                if let Some(effect) = &surface.effect {
                    let output = effect.GetOutput()?;
                    context.DrawImage(
                        &output,
                        None,
                        None,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                }
            }
            let drawn = context.EndDraw(None, None);
            context.SetTarget(None);
            drawn?;
        }
        Ok(true)
    }

    /// Frees the decoder, the textures and the swap chain; the original wallpaper shows again.
    fn release(&mut self) {
        if let Some(engine) = self.engine.take() {
            // SAFETY: A live engine, shut down once.
            unsafe {
                self.resume_at = engine.GetCurrentTime();
                let _ = engine.Shutdown();
            }
        }
        self.surface = None;
        self.ready = false;
        self.first_frame = false;
        self.shown = false;
        // SAFETY: Our own window.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    fn close(&mut self) {
        self.release();
        // SAFETY: Our own window, destroyed once.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

// ----------------------------------------------------------------- desktop

fn video_for(config: &LiveWallpaperConfig, monitor_id: &str) -> String {
    config
        .screens
        .iter()
        .find(|screen| screen.monitor.eq_ignore_ascii_case(monitor_id) && !screen.file.is_empty())
        .map_or_else(|| config.file.clone(), |screen| screen.file.clone())
}

fn same_rect(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

fn to_core(rect: RECT) -> CoreRect {
    CoreRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

/// For each screen, whether some visible window hides its desktop.
fn covered_screens(screens: impl Iterator<Item = CoreRect>) -> Vec<bool> {
    let screens: Vec<CoreRect> = screens.collect();
    let mut covered = vec![false; screens.len()];
    let mut state = (screens.as_slice(), &mut covered);
    // SAFETY: EnumWindows runs the callback synchronously; `state` outlives the call.
    unsafe {
        let _ = EnumWindows(Some(visit_window), LPARAM((&raw mut state) as isize));
    }
    covered
}

type CoverState<'a> = (&'a [CoreRect], &'a mut Vec<bool>);

unsafe extern "system" fn visit_window(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` points to the tuple `covered_screens` keeps alive during the call.
    let (screens, covered) = unsafe { &mut *(data.0 as *mut CoverState) };
    if !counts_as_cover(hwnd) {
        return true.into();
    }
    let mut rect = RECT::default();
    // SAFETY: Read-only query of a window.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return true.into();
    }
    let window = to_core(rect);
    for (screen, flag) in screens.iter().zip(covered.iter_mut()) {
        if hides_desktop(window, *screen) {
            *flag = true;
        }
    }
    true.into()
}

/// A visible, normal window; shell surfaces and our own do not hide anything.
fn counts_as_cover(hwnd: HWND) -> bool {
    // SAFETY: Read-only queries.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        let mut name = [0u16; 64];
        let len = usize::try_from(GetClassNameW(hwnd, &mut name)).unwrap_or(0);
        !matches!(
            String::from_utf16_lossy(&name[..len]).as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "PixelIslaWallpaper"
        )
    }
}

fn register_class() {
    let class = WNDCLASSW {
        lpfnWndProc: Some(wallpaper_proc),
        lpszClassName: w!("PixelIslaWallpaper"),
        ..Default::default()
    };
    // SAFETY: A class with a plain window procedure; registering twice just fails.
    let _ = unsafe { RegisterClassW(&class) };
}

unsafe extern "system" fn wallpaper_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        // SAFETY: Default handling of the remaining messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// The window that holds the wallpaper: asks Progman to make one and finds it.
fn desktop_host() -> Option<HWND> {
    // SAFETY: Read-only lookups and one message to the shell's own window.
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok()?;
        let mut result = 0usize;
        let _ = SendMessageTimeoutW(
            progman,
            0x052C,
            WPARAM(0xD),
            LPARAM(1),
            SMTO_NORMAL,
            1000,
            Some(&mut result),
        );
        // Windows 11 24H2 and later: the host is a child of Progman.
        if let Ok(host) = FindWindowExW(Some(progman), None, w!("WorkerW"), None) {
            return Some(host);
        }
        // Before: the WorkerW after the one that holds the icons.
        unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> BOOL {
            // SAFETY: `data` is the `Option<HWND>` of the caller, alive during the walk.
            let found = unsafe { &mut *(data.0 as *mut Option<HWND>) };
            // SAFETY: Read-only lookups.
            unsafe {
                if FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_ok()
                    && let Ok(next) = FindWindowExW(None, Some(hwnd), w!("WorkerW"), None)
                {
                    *found = Some(next);
                }
            }
            true.into()
        }
        let mut found: Option<HWND> = None;
        let _ = EnumWindows(Some(find), LPARAM((&raw mut found) as isize));
        found
    }
}

/// A hidden child window of the wallpaper host, sized to `rect` (screen pixels).
fn attach_window(rect: RECT) -> Option<HWND> {
    let host = desktop_host()?;
    let (width, height) = dimensions(rect);
    // SAFETY: Creates and configures our own window, then parents it to the desktop host.
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("PixelIslaWallpaper"),
            w!("Pixel Isla fondo"),
            WS_POPUP,
            rect.left,
            rect.top,
            width as i32,
            height as i32,
            None,
            None,
            None,
            None,
        )
        .ok()?;
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let child = (style & !(WS_POPUP.0 as isize))
            | (WS_CHILD.0 | WS_CLIPSIBLINGS.0 | WS_VISIBLE.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, child);
        if SetParent(hwnd, Some(host)).is_err() {
            let _ = DestroyWindow(hwnd);
            return None;
        }
        // Coordinates are relative to the host.
        let mut origin = [POINT {
            x: rect.left,
            y: rect.top,
        }];
        MapWindowPoints(None, Some(host), &mut origin);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            origin[0].x,
            origin[0].y,
            width as i32,
            height as i32,
            SWP_NOACTIVATE,
        );
        // Shown with the first frame, so the desktop does not flash black.
        let _ = ShowWindow(hwnd, SW_HIDE);
        Some(hwnd)
    }
}

/// Makes the desktop repaint its own wallpaper after ours is gone.
fn refresh_desktop() {
    // SAFETY: Repaints the shell's windows; nothing of ours is touched.
    unsafe {
        if let Ok(progman) = FindWindowW(w!("Progman"), None) {
            let _ = InvalidateRect(Some(progman), None, true);
            let _ = RedrawWindow(
                Some(progman),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
        }
        // Windows 10 and Windows 11 before 24H2 keep the wallpaper in a WorkerW
        // that is not Progman's child, so repainting Progman can leave it black or
        // frozen. A «set the wallpaper» with no path makes the shell reload the
        // one in the registry and repaint it (nothing is saved: no
        // `SPIF_UPDATEINIFILE`).
        let _ = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, None, SPIF_SENDCHANGE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::{
        Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
        },
        UI::WindowsAndMessaging::{PM_REMOVE, PeekMessageW},
    };
    use windows::core::PCWSTR;

    #[test]
    fn a_paused_video_is_released_at_its_due_moment_not_by_polling() {
        // 20 s due, 5 s in: wake in 15 s plus a small margin; never earlier than 50 ms.
        assert_eq!(release_delay(20_000, 5_000), 15_050);
        assert_eq!(release_delay(5_000, 5_000), 50);
        assert_eq!(release_delay(1_000, 9_000), 50);
        let mut playback = Playback::default();
        assert_eq!(playback.release_due_ms(), None, "nothing loaded: no timer");
        assert_eq!(playback.update(false, 0), Action::Play);
        assert_eq!(playback.release_due_ms(), None, "playing: no timer");
        assert_eq!(playback.update(true, 1_000), Action::Pause);
        let due = playback.release_due_ms().unwrap_or(0);
        assert!(due > 1_000, "paused: one due moment");
        assert_eq!(playback.update(true, due - 1), Action::Nothing);
        assert_eq!(playback.update(true, due), Action::Release);
        assert_eq!(playback.release_due_ms(), None, "released: no timer");
    }

    #[test]
    fn with_nothing_to_show_the_wallpaper_thread_sleeps_until_a_real_event() {
        let Ok(wallpaper) = Wallpaper::start(&LiveWallpaperConfig::default()) else {
            println!("sin GPU con vídeo: prueba omitida");
            return;
        };
        std::thread::sleep(std::time::Duration::from_millis(600));
        let before = wallpaper.wakeups.load(Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(2500));
        let after = wallpaper.wakeups.load(Ordering::Relaxed);
        drop(wallpaper);
        assert!(
            after - before <= 1,
            "el hilo se despertó {} veces en reposo",
            after - before
        );
    }

    /// Lets a test play the video although real windows cover the desktop.
    pub(super) static ASSUME_VISIBLE: AtomicBool = AtomicBool::new(false);

    /// The middle pixel (B, G, R, A) of the swap chain's back buffer.
    fn centre_pixel(gpu: &Gpu, surface: &Surface) -> windows::core::Result<[u8; 4]> {
        // SAFETY: A live swap chain.
        let back: ID3D11Texture2D = unsafe { surface.swap.GetBuffer(0)? };
        texture_centre(gpu, &back)
    }

    fn texture_centre(gpu: &Gpu, back: &ID3D11Texture2D) -> windows::core::Result<[u8; 4]> {
        // SAFETY: Copies a live texture into a staging one of the same size and reads one pixel.
        unsafe {
            let mut description = D3D11_TEXTURE2D_DESC::default();
            back.GetDesc(&mut description);
            description.Usage = D3D11_USAGE_STAGING;
            description.BindFlags = 0;
            description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            description.MiscFlags = 0;
            let mut staging = None;
            gpu.device
                .CreateTexture2D(&description, None, Some(&mut staging))?;
            let staging = staging.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let context = gpu.device.GetImmediateContext()?;
            context.CopyResource(&staging, back);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let row = mapped.pData.cast::<u8>().add(
                (description.Height / 2) as usize * mapped.RowPitch as usize
                    + (description.Width / 2) as usize * 4,
            );
            let pixel = [*row, *row.add(1), *row.add(2), *row.add(3)];
            context.Unmap(&staging, 0);
            Ok(pixel)
        }
    }

    /// Pumps this thread's messages until `done` or the time is up.
    fn pump(app: &mut App, seconds: u64, mut done: impl FnMut(&mut App) -> bool) -> bool {
        let end = Instant::now() + std::time::Duration::from_secs(seconds);
        let mut msg = MSG::default();
        while Instant::now() < end {
            // SAFETY: Standard non-blocking message pump on this thread.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_ENGINE {
                    app.engine_event(msg.wParam.0, msg.lParam.0 as u32);
                } else {
                    // SAFETY: Standard dispatch.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            if done(app) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_synthetic_video_decodes_and_the_colour_matrix_reaches_the_pixels()
    -> windows::core::Result<()> {
        // SAFETY: Initializes COM and Media Foundation for this test thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        let Ok(gpu) = Gpu::new() else {
            println!("sin GPU con vídeo: prueba omitida");
            return Ok(());
        };
        register_class();
        // A window of ours, not on the desktop: the test never touches the real wallpaper.
        // SAFETY: Creates a hidden window of this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("PixelIslaWallpaper"),
                w!("prueba"),
                WS_POPUP,
                -32000,
                -32000,
                320,
                180,
                None,
                None,
                None,
                None,
            )?
        };
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rojo.mp4").to_owned();
        let mut app = App {
            gpu,
            // SAFETY: Always safe to read the thread id.
            thread_id: unsafe { GetCurrentThreadId() },
            started: Instant::now(),
            screens: vec![Screen {
                serial: 0,
                id: "prueba".into(),
                rect: RECT {
                    left: 0,
                    top: 0,
                    right: 320,
                    bottom: 180,
                },
                file,
                hwnd,
                playback: Playback::default(),
                engine: None,
                ready: false,
                first_frame: false,
                surface: None,
                video_size: (0, 0),
                last_pts: -1,
                resume_at: 0.0,
                shown: true,
            }],
            colors: LiveWallpaperConfig::default(),
            frame_timer: 0,
            debounce_timer: 0,
            release_timer: 0,
            next_serial: 1,
            hooks: None,
        };
        app.load(0)?;
        assert!(
            pump(&mut app, 10, |app| app.screens[0].ready
                && app.screens[0].first_frame),
            "el vídeo no llegó a estar listo"
        );
        assert_eq!(app.screens[0].video_size, (640, 360));
        // SAFETY: A live engine.
        unsafe {
            app.screens[0]
                .engine
                .as_ref()
                .map(|e| e.Play())
                .transpose()?
        };
        app.screens[0].surface = Some(Surface::new(&app.gpu, &app.screens[0])?);

        let mut rendered = false;
        let colors = app.colors.clone();
        let gpu_ref = &app.gpu as *const Gpu;
        let got = pump(&mut app, 10, |app| {
            // SAFETY: `gpu_ref` points at the GPU owned by `app`, which outlives the pump.
            let gpu = unsafe { &*gpu_ref };
            rendered = app.screens[0].render(gpu, &colors).unwrap_or(false);
            rendered
        });
        assert!(got, "el motor no entregó ningún fotograma");
        let surface = app.screens[0]
            .surface
            .as_ref()
            .ok_or(windows::core::Error::from(E_FAIL))?;
        let [b, g, r, _] = centre_pixel(&app.gpu, surface)?;
        println!("fotograma sin ajustes: r={r} g={g} b={b}");
        println!(
            "textura del vídeo: {:?}",
            texture_centre(&app.gpu, &surface.texture)?
        );
        // The video is 0xE02020 (a red): the decoder's colours are within a few levels.
        assert!(r > 200 && g < 70 && b < 70, "{r} {g} {b}");

        // Half a turn of hue plus saturation 0 -> grey: the effect really reaches the pixels.
        let mut grey = app.colors.clone();
        grey.saturation = 0;
        app.screens[0].last_pts = -1;
        let gpu = &app.gpu as *const Gpu;
        let got = pump(&mut app, 10, |app| {
            // SAFETY: As above.
            let gpu = unsafe { &*gpu };
            app.screens[0].render(gpu, &grey).unwrap_or(false)
        });
        assert!(got);
        let surface = app.screens[0]
            .surface
            .as_ref()
            .ok_or(windows::core::Error::from(E_FAIL))?;
        let [b, g, r, _] = centre_pixel(&app.gpu, surface)?;
        println!("fotograma en gris: r={r} g={g} b={b}");
        assert!(r.abs_diff(g) < 6 && g.abs_diff(b) < 6, "{r} {g} {b}");

        // Released: nothing stays loaded.
        app.screens[0].release();
        assert!(app.screens[0].engine.is_none() && app.screens[0].surface.is_none());
        app.teardown();
        // SAFETY: Balances the setup above.
        unsafe {
            let _ = MFShutdown();
        }
        Ok(())
    }

    /// Read-only look at the desktop's window tree (run with `--ignored --nocapture`).
    #[test]
    #[ignore = "Read-only probe of the connected Windows desktop"]
    fn inspect_the_desktop_window_tree() {
        unsafe extern "system" fn show(hwnd: HWND, _: LPARAM) -> BOOL {
            let mut name = [0u16; 64];
            // SAFETY: Read-only queries.
            let (len, has_view, visible) = unsafe {
                (
                    usize::try_from(GetClassNameW(hwnd, &mut name)).unwrap_or(0),
                    FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_ok(),
                    IsWindowVisible(hwnd).as_bool(),
                )
            };
            let class = String::from_utf16_lossy(&name[..len]);
            if class == "WorkerW" || class == "Progman" || has_view {
                println!("{class} {:?} visible={visible} defview={has_view}", hwnd.0);
            }
            true.into()
        }
        // SAFETY: Synchronous enumeration with no data.
        unsafe {
            let _ = EnumWindows(Some(show), LPARAM(0));
            if let Ok(progman) = FindWindowW(w!("Progman"), None) {
                let mut child =
                    FindWindowExW(Some(progman), None, PCWSTR::null(), PCWSTR::null()).ok();
                while let Some(window) = child {
                    let mut name = [0u16; 64];
                    let len = usize::try_from(GetClassNameW(window, &mut name)).unwrap_or(0);
                    let mut rect = RECT::default();
                    let _ = GetWindowRect(window, &mut rect);
                    println!(
                        "  hijo de Progman: {} {:?} visible={} rect={},{},{},{}",
                        String::from_utf16_lossy(&name[..len]),
                        window.0,
                        IsWindowVisible(window).as_bool(),
                        rect.left,
                        rect.top,
                        rect.right,
                        rect.bottom
                    );
                    child =
                        FindWindowExW(Some(progman), Some(window), PCWSTR::null(), PCWSTR::null())
                            .ok();
                }
                let mut rect = RECT::default();
                let _ = GetWindowRect(progman, &mut rect);
                println!(
                    "Progman rect={},{},{},{}",
                    rect.left, rect.top, rect.right, rect.bottom
                );
            }
        }
    }

    /// Puts the synthetic video behind the real icons for about four seconds and
    /// reads the colour back from Progman's own rendering (not from the screen).
    #[test]
    #[ignore = "Briefly paints the real desktop wallpaper; run by hand"]
    fn live_smoke_the_video_shows_behind_the_icons() {
        use windows::Win32::{
            Graphics::Gdi::{GetDC, GetPixel, ReleaseDC},
            UI::HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
            },
        };
        // SAFETY: Process-wide setting made once at the start of the test.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        ASSUME_VISIBLE.store(true, Ordering::Relaxed);
        let config = LiveWallpaperConfig {
            enabled: true,
            file: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/rojo.mp4").to_owned(),
            ..Default::default()
        };
        let Ok(wallpaper) = Wallpaper::start(&config) else {
            println!("no arrancó");
            return;
        };
        std::thread::sleep(std::time::Duration::from_millis(3500));
        // SAFETY: Read-only capture of the shell's own window into a bitmap of ours.
        unsafe {
            let progman = FindWindowW(w!("Progman"), None).unwrap_or_default();
            // The composited screen, sampled on a grid: how many points show the video's red.
            let screen = GetDC(None);
            let (mut red, mut total) = (0, 0);
            for monitor in crate::system::monitor_rects() {
                for gx in 1..24 {
                    for gy in 1..14 {
                        let x = monitor.left + (monitor.right - monitor.left) * gx / 24;
                        let y = monitor.top + (monitor.bottom - monitor.top) * gy / 14;
                        // Only points where the desktop itself is the window under the cursor.
                        let under =
                            windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(POINT {
                                x,
                                y,
                            });
                        let root = windows::Win32::UI::WindowsAndMessaging::GetAncestor(
                            under,
                            windows::Win32::UI::WindowsAndMessaging::GA_ROOT,
                        );
                        if root != progman {
                            continue;
                        }
                        let pixel = GetPixel(screen, x, y).0;
                        let (r, g, b) = (pixel & 0xFF, (pixel >> 8) & 0xFF, (pixel >> 16) & 0xFF);
                        total += 1;
                        if r > 190 && g < 70 && b < 70 {
                            red += 1;
                        }
                    }
                }
            }
            ReleaseDC(None, screen);
            println!("puntos del escritorio a la vista: {total}; con el rojo del vídeo: {red}");
            assert!(total == 0 || red > 0, "el vídeo no se ve en el escritorio");
            let mut child = FindWindowExW(Some(progman), None, PCWSTR::null(), PCWSTR::null()).ok();
            while let Some(window) = child {
                let mut name = [0u16; 64];
                let len = usize::try_from(GetClassNameW(window, &mut name)).unwrap_or(0);
                println!(
                    "  hijo: {} visible={}",
                    String::from_utf16_lossy(&name[..len]),
                    IsWindowVisible(window).as_bool()
                );
                if let Ok(host) = FindWindowExW(Some(window), None, PCWSTR::null(), PCWSTR::null())
                {
                    let mut n2 = [0u16; 64];
                    let l2 = usize::try_from(GetClassNameW(host, &mut n2)).unwrap_or(0);
                    println!(
                        "    nieto: {} visible={}",
                        String::from_utf16_lossy(&n2[..l2]),
                        IsWindowVisible(host).as_bool()
                    );
                }
                child =
                    FindWindowExW(Some(progman), Some(window), PCWSTR::null(), PCWSTR::null()).ok();
            }
        }
        drop(wallpaper);
        crate::log::flush();
        std::thread::sleep(std::time::Duration::from_millis(300));
        // SAFETY: Read-only lookup.
        let gone = unsafe { FindWindowW(w!("PixelIslaWallpaper"), None) }.is_err();
        println!(
            "ventanas del fondo tras cerrar: {}",
            if gone { "ninguna" } else { "SIGUEN" }
        );
        assert!(gone);
    }
}
