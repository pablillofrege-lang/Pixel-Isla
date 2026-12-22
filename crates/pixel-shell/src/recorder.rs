//! Eyedropper color picker, interactive region snip overlay, thin red recording
//! top-edge indicator bar, and GPU-accelerated MP4 screen recorder (`Media Foundation`
//! H.264 + AAC 48 kHz audio mixed from WASAPI loopback and microphone).

use std::{
    ffi::OsStr,
    fs,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CAPTUREBLT,
            CreateCompatibleDC, CreateDIBSection, CreatePen, CreateSolidBrush, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, EndPaint, FillRect, GetDC, GetPixel, GetStockObject,
            InvalidateRect, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, Rectangle, ReleaseDC, SRCCOPY,
            SelectObject,
        },
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient,
                IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture,
                eConsole, eRender,
            },
            MediaFoundation::{
                IMFAttributes, IMFSinkWriter, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
                MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
                MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO,
                MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_VERSION,
                MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
                MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio,
                MFMediaType_Video, MFSTARTUP_LITE, MFShutdown, MFStartup, MFVideoFormat_H264,
                MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
            },
        },
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE},
            Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
                GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, IDC_CROSS,
                LWA_ALPHA, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
                SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN, SW_SHOW, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes,
                SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow, TranslateMessage,
                WDA_EXCLUDEFROMCAPTURE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

use crate::capture::CapturedDesktop;

/// Maximum automatic screen recording duration (2 hours).
pub const MAX_RECORD_SECS: u64 = 2 * 3600;
/// Minimum required free disk space to start/continue recording (2 GB).
pub const MIN_FREE_DISK_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
const AUDIO_BITS_PER_SAMPLE: u16 = 16;

/// Why a screen recording ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordStopReason {
    UserStopped,
    MaxDuration,
    LowDiskSpace,
}

/// Asynchronous lifecycle events sent from the recording worker thread.
#[derive(Clone, Debug)]
pub enum RecordEvent {
    Started {
        mic_missing: bool,
    },
    Finished {
        result: Result<PathBuf, String>,
        reason: RecordStopReason,
    },
}

/// Converts a `Duration` to Media Foundation 100-nanosecond timestamp units.
#[must_use]
pub fn elapsed_100ns(elapsed: Duration) -> i64 {
    (elapsed.as_nanos() / 100).min(i64::MAX as u128) as i64
}

/// Checks whether a recording has exceeded its maximum duration or minimum free disk space.
#[must_use]
pub fn check_recording_limits(
    elapsed_secs: u64,
    free_bytes: Option<u64>,
) -> Option<RecordStopReason> {
    if elapsed_secs >= MAX_RECORD_SECS {
        return Some(RecordStopReason::MaxDuration);
    }
    if let Some(free) = free_bytes
        && free < MIN_FREE_DISK_BYTES
    {
        return Some(RecordStopReason::LowDiskSpace);
    }
    None
}

/// Mixes two 16-bit stereo PCM buffers with saturating addition (handles unequal lengths).
#[must_use]
pub fn mix_pcm_i16(pc: &[i16], mic: &[i16]) -> Vec<i16> {
    let len = pc.len().max(mic.len());
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let a = pc.get(i).copied().unwrap_or(0);
        let b = mic.get(i).copied().unwrap_or(0);
        out.push(a.saturating_add(b));
    }
    out
}

/// Normalizes a dragged screen rectangle into `(x, y, width, height)`, rejecting tiny clicks (< 4 px).
#[must_use]
pub fn normalize_selection(x0: i32, y0: i32, x1: i32, y1: i32) -> Option<(i32, i32, i32, i32)> {
    let left = x0.min(x1);
    let top = y0.min(y1);
    let width = (x1 - x0).abs();
    let height = (y1 - y0).abs();
    if width < 4 || height < 4 {
        return None;
    }
    Some((left, top, width, height))
}

/// Queries available free bytes on the volume containing `path`.
#[must_use]
pub fn free_disk_bytes(path: &Path) -> Option<u64> {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let wide: Vec<u16> = OsStr::new(dir).encode_wide().chain(Some(0)).collect();
    let mut free_avail = 0u64;
    // SAFETY: Standard Win32 disk free space query.
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free_avail), None, None).ok()?;
    }
    Some(free_avail)
}

/// Samples the RGB pixel directly underneath the current cursor position.
#[must_use]
pub fn sample_cursor_color() -> Option<(u8, u8, u8)> {
    // SAFETY: Read-only Win32 cursor and screen pixel query; DC is always released.
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        let dc = GetDC(None);
        if dc.is_invalid() {
            return None;
        }
        let raw: COLORREF = GetPixel(dc, pt.x, pt.y);
        ReleaseDC(None, dc);
        if raw.0 == u32::MAX {
            return None;
        }
        let r = (raw.0 & 0xFF) as u8;
        let g = ((raw.0 >> 8) & 0xFF) as u8;
        let b = ((raw.0 >> 16) & 0xFF) as u8;
        Some((r, g, b))
    }
}

/// Captures a specific screen rectangle `(x, y, width, height)` in virtual-screen coordinates.
pub fn capture_region(x: i32, y: i32, width: i32, height: i32) -> Result<CapturedDesktop, String> {
    if width <= 0 || height <= 0 {
        return Err("región de recorte inválida".into());
    }
    // SAFETY: Standard Win32 BitBlt of the selected region into a top-down 32-bit DIB.
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("no se pudo abrir el contexto de pantalla".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("no se pudo crear el contexto de memoria".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("no se pudo reservar el mapa de bits".into());
        };
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("puntero nulo en CreateDIBSection".into());
        }
        let prev = SelectObject(mem_dc, bitmap.into());
        let blt = BitBlt(
            mem_dc,
            0,
            0,
            width,
            height,
            Some(screen_dc),
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        );
        let byte_len = (width as usize) * (height as usize) * 4;
        let bgra = if blt.is_ok() {
            std::slice::from_raw_parts(bits.cast::<u8>(), byte_len).to_vec()
        } else {
            Vec::new()
        };
        SelectObject(mem_dc, prev);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        if blt.is_err() {
            return Err("falló la captura de región (BitBlt)".into());
        }
        Ok(CapturedDesktop {
            width: width as u32,
            height: height as u32,
            bgra,
        })
    }
}

/// Returns `Videos\Pixel Isla` (creating the folder path without touching disk),
/// or the export folder chosen in Settings.
#[must_use]
pub fn videos_dir() -> Option<PathBuf> {
    if let Some(folder) = crate::capture::export_folder() {
        return Some(folder);
    }
    // SAFETY: Standard `SHGetKnownFolderPath` freed with `CoTaskMemFree`.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text.map(|p| PathBuf::from(p).join("Pixel Isla"))
    }
}

/* ------------------------------------------- Thin red recording top bar */

/// Topmost 3-px red indicator line at the very top edge of the primary screen.
pub struct RecordingIndicatorBar {
    hwnd: HWND,
}

unsafe extern "system" fn rec_bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Standard Win32 default window procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl RecordingIndicatorBar {
    pub fn show() -> Option<Self> {
        // SAFETY: Standard Win32 topmost non-activating click-through bar window.
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class_name = w!("PixelIslaRecBar");
            let brush = CreateSolidBrush(COLORREF(0x0030_3BFF)); // #FF3B30 in BGR
            let wc = WNDCLASSW {
                lpfnWndProc: Some(rec_bar_wnd_proc),
                hInstance: instance.into(),
                hbrBackground: brush,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let width = GetSystemMetrics(SM_CXSCREEN).max(1);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                class_name,
                w!(""),
                WS_POPUP,
                0,
                0,
                width,
                3,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .ok()?;
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Some(Self { hwnd })
        }
    }
}

impl Drop for RecordingIndicatorBar {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            // SAFETY: Destroying our own indicator window.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/* ------------------------------------- Fullscreen interactive snip overlay */

struct SnipOverlayState {
    origin_x: i32,
    origin_y: i32,
    dragging: bool,
    start_x: i32,
    start_y: i32,
    cur_x: i32,
    cur_y: i32,
    result: Option<(i32, i32, i32, i32)>,
}

unsafe extern "system" fn snip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Pointer stored in GWLP_USERDATA lives for the duration of `select_screen_region`.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SnipOverlayState;
        let x = (lparam.0 & 0xFFFF) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        match msg {
            WM_KEYDOWN if wparam.0 == usize::from(VK_ESCAPE.0) => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                if let Some(st) = ptr.as_mut() {
                    st.dragging = true;
                    st.start_x = x;
                    st.start_y = y;
                    st.cur_x = x;
                    st.cur_y = y;
                    SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                if let Some(st) = ptr.as_mut()
                    && st.dragging
                {
                    st.cur_x = x;
                    st.cur_y = y;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if let Some(st) = ptr.as_mut()
                    && st.dragging
                {
                    st.dragging = false;
                    let _ = ReleaseCapture();
                    if let Some((rx, ry, rw, rh)) =
                        normalize_selection(st.start_x, st.start_y, x, y)
                    {
                        st.result = Some((rx + st.origin_x, ry + st.origin_y, rw, rh));
                    }
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let bg = CreateSolidBrush(COLORREF(0x0010_1014));
                FillRect(hdc, &ps.rcPaint, bg);
                let _ = DeleteObject(bg.into());
                if let Some(st) = ptr.as_ref()
                    && st.dragging
                    && let Some((rx, ry, rw, rh)) =
                        normalize_selection(st.start_x, st.start_y, st.cur_x, st.cur_y)
                {
                    let inner = RECT {
                        left: rx,
                        top: ry,
                        right: rx + rw,
                        bottom: ry + rh,
                    };
                    let fill = CreateSolidBrush(COLORREF(0x0050_5060));
                    FillRect(hdc, &inner, fill);
                    let _ = DeleteObject(fill.into());
                    let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FF_FFFF));
                    let old_pen = SelectObject(hdc, pen.into());
                    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                    let _ = Rectangle(hdc, rx, ry, rx + rw, ry + rh);
                    SelectObject(hdc, old_brush);
                    SelectObject(hdc, old_pen);
                    let _ = DeleteObject(pen.into());
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Opens a fullscreen semi-transparent crosshair overlay so the user can drag-select
/// a screen region (`Esc` or right-click cancels). Returns virtual-screen `(x, y, w, h)`.
pub fn select_screen_region() -> Option<(i32, i32, i32, i32)> {
    // SAFETY: Self-contained modal Win32 overlay running on its own worker thread.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class_name = w!("PixelIslaSnipOverlay");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(snip_wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

        let mut state = Box::new(SnipOverlayState {
            origin_x: vx,
            origin_y: vy,
            dragging: false,
            start_x: 0,
            start_y: 0,
            cur_x: 0,
            cur_y: 0,
            result: None,
        });

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class_name,
            w!("Pixel Isla Recorte"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw mut *state) as isize);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 115, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        state.result
    }
}

/* ------------------------------------------- WASAPI audio capture helper */

struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl WasapiCapture {
    unsafe fn open(loopback: bool) -> Option<Self> {
        // SAFETY: Caller initialized COM on this thread.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let flow = if loopback { eRender } else { eCapture };
            let device = enumerator.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).ok()?;
            let block_align = AUDIO_CHANNELS * (AUDIO_BITS_PER_SAMPLE / 8);
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: AUDIO_CHANNELS,
                nSamplesPerSec: AUDIO_SAMPLE_RATE,
                nAvgBytesPerSec: AUDIO_SAMPLE_RATE * u32::from(block_align),
                nBlockAlign: block_align,
                wBitsPerSample: AUDIO_BITS_PER_SAMPLE,
                cbSize: 0,
            };
            let mut flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            // 100 ms buffer (in 100-ns units).
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)
                .ok()?;
            let capture: IAudioCaptureClient = client.GetService().ok()?;
            client.Start().ok()?;
            Some(Self { client, capture })
        }
    }

    unsafe fn drain_pcm(&self) -> Vec<i16> {
        let mut out = Vec::new();
        // SAFETY: Standard WASAPI capture packet drain loop.
        unsafe {
            loop {
                let Ok(packet_frames) = self.capture.GetNextPacketSize() else {
                    break;
                };
                if packet_frames == 0 {
                    break;
                }
                let mut data_ptr: *mut u8 = ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                if self
                    .capture
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                let sample_count = (num_frames as usize) * usize::from(AUDIO_CHANNELS);
                if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null() {
                    out.resize(out.len() + sample_count, 0);
                } else {
                    let slice = std::slice::from_raw_parts(data_ptr.cast::<i16>(), sample_count);
                    out.extend_from_slice(slice);
                }
                let _ = self.capture.ReleaseBuffer(num_frames);
            }
        }
        out
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        // SAFETY: Matches `IAudioClient::Start`.
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/* ----------------------------------------------------- Screen Recorder */

#[derive(Clone, Debug)]
pub struct RecordOptions {
    pub output_path: PathBuf,
    pub fps: u32,
    pub record_pc_sound: bool,
    pub record_microphone: bool,
}

/// Handle to a running background MP4 screen recording session.
pub struct ScreenRecorder {
    stop: Arc<AtomicBool>,
    output_path: PathBuf,
    started_at: Instant,
    thread: Option<JoinHandle<()>>,
}

impl ScreenRecorder {
    /// Starts recording the primary screen to MP4 via Media Foundation H.264 + AAC
    /// (hardware encoder enabled via `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`).
    /// Lifecycle events (`Started`, `Finished`) are delivered via `on_event`.
    pub fn start(
        options: RecordOptions,
        on_event: impl Fn(RecordEvent) + Send + 'static,
    ) -> Result<Self, String> {
        if let Some(parent) = options.output_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("no se pudo crear {}: {e}", parent.display()))?;
        }
        if let Some(RecordStopReason::LowDiskSpace) =
            check_recording_limits(0, free_disk_bytes(&options.output_path))
        {
            return Err("espacio libre insuficiente (se requieren al menos 2 GB)".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let out_path = options.output_path.clone();
        let fps = options.fps.clamp(15, 60);
        let rec_pc = options.record_pc_sound;
        let rec_mic = options.record_microphone;
        let thread = thread::Builder::new()
            .name("pixel-isla-recorder".into())
            .spawn(move || {
                let (result, reason) =
                    record_loop(&out_path, fps, rec_pc, rec_mic, &stop_flag, &on_event);
                on_event(RecordEvent::Finished { result, reason });
            })
            .map_err(|e| format!("no se pudo iniciar el hilo de grabación: {e}"))?;
        Ok(Self {
            stop,
            output_path: options.output_path,
            started_at: Instant::now(),
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn elapsed_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    #[must_use]
    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    /// Signals the recorder to stop and finalize asynchronously (never blocks the UI thread).
    /// Detaches the worker thread so it completes `Finalize` and fires `RecordEvent::Finished`.
    pub fn request_stop(mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.take();
    }

    /// Signals the recorder to finalize synchronously (used only on `WM_ENDSESSION`/shutdown).
    pub fn stop_sync(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ScreenRecorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Never block UI thread on Drop if already detached; if still attached, join on shutdown.
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

fn record_loop(
    path: &Path,
    fps: u32,
    record_pc_sound: bool,
    record_microphone: bool,
    stop: &AtomicBool,
    on_event: &dyn Fn(RecordEvent),
) -> (Result<PathBuf, String>, RecordStopReason) {
    // SAFETY: Standard Media Foundation SinkWriter lifecycle on a dedicated MTA thread.
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let mf_ok = MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok();
        let result = if mf_ok {
            record_mf(
                path,
                fps,
                record_pc_sound,
                record_microphone,
                stop,
                on_event,
            )
        } else {
            (
                Err("no se pudo inicializar Media Foundation".into()),
                RecordStopReason::UserStopped,
            )
        };
        if mf_ok {
            let _ = MFShutdown();
        }
        if com_ok {
            CoUninitialize();
        }
        result
    }
}

unsafe fn record_mf(
    path: &Path,
    fps: u32,
    record_pc_sound: bool,
    record_microphone: bool,
    stop: &AtomicBool,
    on_event: &dyn Fn(RecordEvent),
) -> (Result<PathBuf, String>, RecordStopReason) {
    // SAFETY: Caller initialized COM and Media Foundation on this thread.
    unsafe {
        let raw_w = GetSystemMetrics(SM_CXSCREEN).max(2);
        let raw_h = GetSystemMetrics(SM_CYSCREEN).max(2);
        let width = (raw_w as u32) & !1;
        let height = (raw_h as u32) & !1;

        let mut attrs: Option<IMFAttributes> = None;
        if let Err(e) = MFCreateAttributes(&mut attrs, 1) {
            return (
                Err(format!("MFCreateAttributes: {e}")),
                RecordStopReason::UserStopped,
            );
        }
        let Some(attrs) = attrs else {
            return (
                Err("sin atributos MF".into()),
                RecordStopReason::UserStopped,
            );
        };
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

        let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
        let writer: IMFSinkWriter =
            match MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, &attrs) {
                Ok(w) => w,
                Err(e) => {
                    return (
                        Err(format!("MFCreateSinkWriterFromURL: {e}")),
                        RecordStopReason::UserStopped,
                    );
                }
            };

        // Video stream (H.264 GPU).
        let video_stream = match setup_video_stream(&writer, width, height, fps) {
            Ok(idx) => idx,
            Err(e) => return (Err(e), RecordStopReason::UserStopped),
        };

        // Optional WASAPI audio capture (PC loopback + microphone mixed at 48 kHz stereo PCM -> AAC).
        let pc_cap = if record_pc_sound {
            WasapiCapture::open(true)
        } else {
            None
        };
        let mic_cap = if record_microphone {
            WasapiCapture::open(false)
        } else {
            None
        };
        let mic_missing = record_microphone && mic_cap.is_none();
        let audio_stream = if pc_cap.is_some() || mic_cap.is_some() {
            setup_audio_stream(&writer).ok()
        } else {
            None
        };

        if let Err(e) = writer.BeginWriting() {
            return (
                Err(format!("BeginWriting: {e}")),
                RecordStopReason::UserStopped,
            );
        }

        // Notify UI that recording actually started cleanly (and whether mic was missing).
        on_event(RecordEvent::Started { mic_missing });

        let min_frame_dur_100ns = 10_000_000i64 / i64::from(fps);
        let frame_interval = Duration::from_nanos(1_000_000_000 / u64::from(fps));
        let frame_bytes = (width as usize) * (height as usize) * 4;
        let started_at = Instant::now();
        let mut last_video_ts: i64 = -min_frame_dur_100ns;
        let mut audio_frames_written: u64 = 0;
        let mut last_limit_check = Instant::now();
        let mut stop_reason = RecordStopReason::UserStopped;

        // Reusable GDI capture surface (bottom-up DIB matches MFVideoFormat_RGB32).
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: height as i32, // Bottom-up for RGB32.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            Ok(b) => b,
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return (
                    Err(format!("CreateDIBSection: {e}")),
                    RecordStopReason::UserStopped,
                );
            }
        };
        let prev = SelectObject(mem_dc, bitmap.into());

        while !stop.load(Ordering::Acquire) {
            let tick = Instant::now();

            // Check duration and free disk space every 5 seconds.
            if last_limit_check.elapsed() >= Duration::from_secs(5) {
                last_limit_check = Instant::now();
                if let Some(reason) =
                    check_recording_limits(started_at.elapsed().as_secs(), free_disk_bytes(path))
                {
                    stop_reason = reason;
                    break;
                }
            }

            // Capture video frame with real monotonic timestamp (never speeds up if PC drops frames).
            let ts = elapsed_100ns(started_at.elapsed()).max(last_video_ts + 10_000);
            if BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                Some(screen_dc),
                0,
                0,
                SRCCOPY,
            )
            .is_ok()
                && !bits.is_null()
                && let Ok(buffer) = MFCreateMemoryBuffer(frame_bytes as u32)
            {
                let mut dst: *mut u8 = ptr::null_mut();
                if buffer.Lock(&mut dst, None, None).is_ok() && !dst.is_null() {
                    ptr::copy_nonoverlapping(bits.cast::<u8>(), dst, frame_bytes);
                    let _ = buffer.Unlock();
                    let _ = buffer.SetCurrentLength(frame_bytes as u32);
                    if let Ok(sample) = MFCreateSample() {
                        let dur = (ts - last_video_ts).max(min_frame_dur_100ns);
                        let _ = sample.AddBuffer(&buffer);
                        let _ = sample.SetSampleTime(ts);
                        let _ = sample.SetSampleDuration(dur);
                        let _ = writer.WriteSample(video_stream, &sample);
                        last_video_ts = ts;
                    }
                }
            }

            // Drain and mix WASAPI audio buffers into the AAC stream.
            if let Some(a_stream) = audio_stream {
                let pc_pcm = pc_cap.as_ref().map(|c| c.drain_pcm()).unwrap_or_default();
                let mic_pcm = mic_cap.as_ref().map(|c| c.drain_pcm()).unwrap_or_default();
                let mixed = mix_pcm_i16(&pc_pcm, &mic_pcm);
                if !mixed.is_empty() {
                    let frames = (mixed.len() / usize::from(AUDIO_CHANNELS)) as u64;
                    let byte_len = (mixed.len() * size_of::<i16>()) as u32;
                    if let Ok(buffer) = MFCreateMemoryBuffer(byte_len) {
                        let mut dst: *mut u8 = ptr::null_mut();
                        if buffer.Lock(&mut dst, None, None).is_ok() && !dst.is_null() {
                            ptr::copy_nonoverlapping(
                                mixed.as_ptr().cast::<u8>(),
                                dst,
                                byte_len as usize,
                            );
                            let _ = buffer.Unlock();
                            let _ = buffer.SetCurrentLength(byte_len);
                            if let Ok(sample) = MFCreateSample() {
                                let a_ts = (audio_frames_written * 10_000_000)
                                    / u64::from(AUDIO_SAMPLE_RATE);
                                let a_dur = (frames * 10_000_000) / u64::from(AUDIO_SAMPLE_RATE);
                                let _ = sample.AddBuffer(&buffer);
                                let _ = sample.SetSampleTime(a_ts as i64);
                                let _ = sample.SetSampleDuration(a_dur as i64);
                                let _ = writer.WriteSample(a_stream, &sample);
                                audio_frames_written += frames;
                            }
                        }
                    }
                }
            }

            if let Some(rem) = frame_interval.checked_sub(tick.elapsed()) {
                thread::sleep(rem);
            }
        }

        drop(pc_cap);
        drop(mic_cap);
        SelectObject(mem_dc, prev);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        let _ = writer.Finalize();
        (Ok(path.to_path_buf()), stop_reason)
    }
}

unsafe fn setup_video_stream(
    writer: &IMFSinkWriter,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<u32, String> {
    // SAFETY: Caller initialized Media Foundation on this thread.
    unsafe {
        let out_type = MFCreateMediaType().map_err(|e| format!("out MFCreateMediaType: {e}"))?;
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("out major: {e}"))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
            .map_err(|e| format!("out subtype: {e}"))?;
        let bitrate = if width >= 2560 { 12_000_000 } else { 8_000_000 };
        out_type
            .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
            .map_err(|e| format!("out bitrate: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("out interlace: {e}"))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
            .map_err(|e| format!("out size: {e}"))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
            .map_err(|e| format!("out fps: {e}"))?;
        out_type
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| format!("out par: {e}"))?;

        let stream_index = writer
            .AddStream(&out_type)
            .map_err(|e| format!("AddStream video: {e}"))?;

        let in_type = MFCreateMediaType().map_err(|e| format!("in MFCreateMediaType: {e}"))?;
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("in major: {e}"))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|e| format!("in subtype: {e}"))?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("in interlace: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
            .map_err(|e| format!("in size: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
            .map_err(|e| format!("in fps: {e}"))?;
        in_type
            .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
            .map_err(|e| format!("in par: {e}"))?;

        writer
            .SetInputMediaType(stream_index, &in_type, None)
            .map_err(|e| format!("SetInputMediaType video: {e}"))?;
        Ok(stream_index)
    }
}

unsafe fn setup_audio_stream(writer: &IMFSinkWriter) -> Result<u32, String> {
    // SAFETY: Caller initialized Media Foundation on this thread.
    unsafe {
        let out_type = MFCreateMediaType().map_err(|e| format!("audio out type: {e}"))?;
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("audio out major: {e}"))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
            .map_err(|e| format!("audio out subtype: {e}"))?;
        out_type
            .SetUINT32(
                &MF_MT_AUDIO_BITS_PER_SAMPLE,
                u32::from(AUDIO_BITS_PER_SAMPLE),
            )
            .map_err(|e| format!("audio out bps: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
            .map_err(|e| format!("audio out rate: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(AUDIO_CHANNELS))
            .map_err(|e| format!("audio out ch: {e}"))?;
        out_type
            .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000) // 192 kbps AAC
            .map_err(|e| format!("audio out bitrate: {e}"))?;

        let stream_index = writer
            .AddStream(&out_type)
            .map_err(|e| format!("AddStream audio: {e}"))?;

        let block_align = u32::from(AUDIO_CHANNELS) * u32::from(AUDIO_BITS_PER_SAMPLE / 8);
        let in_type = MFCreateMediaType().map_err(|e| format!("audio in type: {e}"))?;
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .map_err(|e| format!("audio in major: {e}"))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
            .map_err(|e| format!("audio in subtype: {e}"))?;
        in_type
            .SetUINT32(
                &MF_MT_AUDIO_BITS_PER_SAMPLE,
                u32::from(AUDIO_BITS_PER_SAMPLE),
            )
            .map_err(|e| format!("audio in bps: {e}"))?;
        in_type
            .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)
            .map_err(|e| format!("audio in rate: {e}"))?;
        in_type
            .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(AUDIO_CHANNELS))
            .map_err(|e| format!("audio in ch: {e}"))?;
        in_type
            .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)
            .map_err(|e| format!("audio in align: {e}"))?;
        in_type
            .SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                AUDIO_SAMPLE_RATE * block_align,
            )
            .map_err(|e| format!("audio in bytes/s: {e}"))?;

        writer
            .SetInputMediaType(stream_index, &in_type, None)
            .map_err(|e| format!("SetInputMediaType audio: {e}"))?;
        Ok(stream_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn videos_dir_ends_with_pixel_isla() {
        if let Some(dir) = videos_dir() {
            assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("Pixel Isla"));
        }
    }

    #[test]
    fn capture_region_rejects_empty_rect() {
        assert!(capture_region(0, 0, 0, 10).is_err());
        assert!(capture_region(0, 0, 10, -5).is_err());
    }

    #[test]
    fn mix_pcm_saturates_and_handles_unequal_lengths() {
        let pc = [30_000i16, -30_000, 100];
        let mic = [10_000i16, -10_000, 50, 77];
        assert_eq!(mix_pcm_i16(&pc, &mic), vec![i16::MAX, i16::MIN, 150, 77]);
    }

    #[test]
    fn recording_limits_detect_max_duration_and_low_disk() {
        assert_eq!(check_recording_limits(60, Some(MIN_FREE_DISK_BYTES)), None);
        assert_eq!(
            check_recording_limits(MAX_RECORD_SECS, Some(MIN_FREE_DISK_BYTES * 4)),
            Some(RecordStopReason::MaxDuration)
        );
        assert_eq!(
            check_recording_limits(10, Some(MIN_FREE_DISK_BYTES - 1)),
            Some(RecordStopReason::LowDiskSpace)
        );
    }

    #[test]
    fn elapsed_100ns_matches_real_clock() {
        assert_eq!(elapsed_100ns(Duration::from_millis(500)), 5_000_000);
        assert_eq!(elapsed_100ns(Duration::from_secs(2)), 20_000_000);
    }

    #[test]
    fn normalize_selection_handles_reverse_drag_and_rejects_clicks() {
        assert_eq!(normalize_selection(100, 200, 102, 201), None);
        assert_eq!(
            normalize_selection(300, 250, 100, 50),
            Some((100, 50, 200, 200))
        );
    }
}
