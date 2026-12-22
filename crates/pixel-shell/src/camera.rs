//! Camera mirror: a small window that shows the default webcam flipped like a mirror.
//!
//! The camera is opened only while the window exists. Closing the window stops the
//! capture thread and releases the device, so nothing runs (0 ms CPU) in the background.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BITMAPINFO, BITMAPINFOHEADER, BeginPaint, DIB_RGB_COLORS, EndPaint, InvalidateRect,
            PAINTSTRUCT, SRCCOPY, StretchDIBits,
        },
        Media::MediaFoundation::{
            IMFActivate, IMFAttributes, IMFMediaSource, IMFSourceReader,
            MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
            MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            MF_VERSION, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromMediaSource,
            MFEnumDeviceSources, MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup,
            MFVideoFormat_RGB32,
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
        },
        UI::WindowsAndMessaging::{
            AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
            DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, IDC_ARROW, LoadCursorW,
            MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE,
            WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_CAPTION,
            WS_EX_TOPMOST, WS_MINIMIZEBOX, WS_SYSMENU, WS_VISIBLE,
        },
    },
    core::w,
};

const WM_FRAME: u32 = WM_APP + 7;
const CLIENT_WIDTH: i32 = 360;

/// Why the mirror could not be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraError {
    /// No camera is connected or the system hides it.
    NoCamera,
    /// Windows or another app does not let this app use the camera.
    Unavailable,
    /// The mirror is already open.
    AlreadyOpen,
}

struct Frame {
    width: usize,
    height: usize,
    /// Top-down BGRA.
    pixels: Vec<u8>,
}

static FRAME: Mutex<Option<Frame>> = Mutex::new(None);
static OPEN: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Whether the mirror window is currently open.
#[must_use]
pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

/// Opens the mirror window. Returns once the camera is delivering or has failed.
/// `notify_on_close` is a window and message to post when the mirror ends.
///
/// # Errors
/// [`CameraError`] when there is no camera, it is not available or the mirror is open.
pub fn open_mirror(notify_on_close: Option<(isize, u32)>) -> Result<(), CameraError> {
    if OPEN.swap(true, Ordering::AcqRel) {
        return Err(CameraError::AlreadyOpen);
    }
    STOP.store(false, Ordering::Release);
    WINDOW.store(0, Ordering::Release);
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("pixel-isla-camera".into())
        .spawn(move || {
            capture_thread(&tx);
            OPEN.store(false, Ordering::Release);
            if let Some((window, message)) = notify_on_close {
                // SAFETY: Value-only message; a destroyed window ignores it.
                unsafe {
                    let _ =
                        PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
                }
            }
        })
        .is_ok();
    if !spawned {
        OPEN.store(false, Ordering::Release);
        return Err(CameraError::Unavailable);
    }
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(_) => {
            STOP.store(true, Ordering::Release);
            Err(CameraError::Unavailable)
        }
    }
}

/// Closes the mirror window if it is open.
pub fn close_mirror() {
    STOP.store(true, Ordering::Release);
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd != 0 {
        // SAFETY: Value-only message; a window that is already gone ignores it.
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Copies a frame of `stride` bytes per row (negative = bottom-up) into top-down BGRA.
#[must_use]
pub fn to_top_down(data: &[u8], width: usize, height: usize, stride: i32) -> Option<Vec<u8>> {
    let row = width.checked_mul(4)?;
    let step = stride.unsigned_abs() as usize;
    if row == 0 || height == 0 || step < row || data.len() < step * (height - 1) + row {
        return None;
    }
    let mut out = Vec::with_capacity(row * height);
    for y in 0..height {
        let src_row = if stride < 0 { height - 1 - y } else { y };
        let start = src_row * step;
        out.extend_from_slice(&data[start..start + row]);
        // The camera conversion leaves alpha at 0: make the picture opaque.
    }
    for px in out.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    Some(out)
}

fn capture_thread(tx: &mpsc::Sender<Result<(), CameraError>>) {
    // SAFETY: Balanced with MFShutdown/CoUninitialize at the end of this function.
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            let _ = tx.send(Err(CameraError::Unavailable));
            if com {
                CoUninitialize();
            }
            return;
        }
        match open_reader() {
            Ok((reader, width, height, stride)) => {
                run_mirror(tx, &reader, width, height, stride);
            }
            Err(error) => {
                let _ = tx.send(Err(error));
            }
        }
        let _ = MFShutdown();
        if com {
            CoUninitialize();
        }
    }
}

type Opened = (IMFSourceReader, usize, usize, i32);

fn open_reader() -> Result<Opened, CameraError> {
    // SAFETY: Media Foundation is started on this thread; every pointer is checked and freed.
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(|_| CameraError::Unavailable)?;
        let attrs = attrs.ok_or(CameraError::Unavailable)?;
        attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .map_err(|_| CameraError::Unavailable)?;
        let mut devices: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut devices, &mut count)
            .map_err(|_| CameraError::Unavailable)?;
        if devices.is_null() || count == 0 {
            if !devices.is_null() {
                CoTaskMemFree(Some(devices.cast()));
            }
            return Err(CameraError::NoCamera);
        }
        let list = std::slice::from_raw_parts_mut(devices, count as usize);
        let first = list[0].take();
        for slot in list.iter_mut() {
            drop(slot.take());
        }
        CoTaskMemFree(Some(devices.cast()));
        let activate = first.ok_or(CameraError::NoCamera)?;
        let source: IMFMediaSource = activate
            .ActivateObject()
            .map_err(|_| CameraError::Unavailable)?;

        let mut reader_attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut reader_attrs, 1).map_err(|_| CameraError::Unavailable)?;
        let reader_attrs = reader_attrs.ok_or(CameraError::Unavailable)?;
        reader_attrs
            .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
            .map_err(|_| CameraError::Unavailable)?;
        let reader = MFCreateSourceReaderFromMediaSource(&source, &reader_attrs)
            .map_err(|_| CameraError::Unavailable)?;

        let wanted = MFCreateMediaType().map_err(|_| CameraError::Unavailable)?;
        wanted
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|_| CameraError::Unavailable)?;
        wanted
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
            .map_err(|_| CameraError::Unavailable)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader
            .SetCurrentMediaType(stream, None, &wanted)
            .map_err(|_| CameraError::Unavailable)?;
        let current = reader
            .GetCurrentMediaType(stream)
            .map_err(|_| CameraError::Unavailable)?;
        let packed = current
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .map_err(|_| CameraError::Unavailable)?;
        let (width, height) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
        if width == 0 || height == 0 {
            return Err(CameraError::Unavailable);
        }
        // RGB32 from Media Foundation is bottom-up unless it says otherwise.
        let stride = current
            .GetUINT32(&windows::Win32::Media::MediaFoundation::MF_MT_DEFAULT_STRIDE)
            .map_or(-((width * 4) as i32), |s| s as i32);
        Ok((reader, width, height, stride))
    }
}

fn run_mirror(
    tx: &mpsc::Sender<Result<(), CameraError>>,
    reader: &IMFSourceReader,
    width: usize,
    height: usize,
    stride: i32,
) {
    let (ready_tx, ready_rx) = mpsc::channel();
    let window = thread::Builder::new()
        .name("pixel-isla-camera-window".into())
        .spawn(move || window_thread(width, height, &ready_tx));
    let Ok(window) = window else {
        let _ = tx.send(Err(CameraError::Unavailable));
        return;
    };
    if ready_rx.recv_timeout(Duration::from_secs(5)).ok() != Some(true) {
        let _ = tx.send(Err(CameraError::Unavailable));
        let _ = window.join();
        return;
    }
    let _ = tx.send(Ok(()));
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    while !STOP.load(Ordering::Acquire) {
        let mut sample = None;
        let mut flags = 0u32;
        // SAFETY: Synchronous read on the thread that owns the reader.
        let read = unsafe {
            reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
        };
        if read.is_err() {
            break;
        }
        let Some(sample) = sample else {
            thread::sleep(Duration::from_millis(10));
            continue;
        };
        // SAFETY: The buffer is locked only while it is copied.
        let pixels = unsafe {
            let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
                continue;
            };
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            if buffer.Lock(&mut ptr, None, Some(&mut len)).is_err() || ptr.is_null() {
                continue;
            }
            let data = std::slice::from_raw_parts(ptr, len as usize);
            let out = to_top_down(data, width, height, stride);
            let _ = buffer.Unlock();
            out
        };
        if let Some(pixels) = pixels {
            if let Ok(mut frame) = FRAME.lock() {
                *frame = Some(Frame {
                    width,
                    height,
                    pixels,
                });
            }
            let hwnd = WINDOW.load(Ordering::Acquire);
            if hwnd != 0 {
                // SAFETY: Value-only message to a window that may already be gone.
                unsafe {
                    let _ =
                        PostMessageW(Some(HWND(hwnd as *mut _)), WM_FRAME, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
    close_mirror();
    let _ = window.join();
    if let Ok(mut frame) = FRAME.lock() {
        *frame = None;
    }
}

fn window_thread(width: usize, height: usize, ready: &mpsc::Sender<bool>) {
    // SAFETY: Plain Win32 window owned by this thread; it ends with the message loop.
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            let _ = ready.send(false);
            return;
        };
        let class = w!("PixelIslaCameraMirror");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let client_h = (CLIENT_WIDTH as usize * height / width.max(1)).max(1) as i32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: CLIENT_WIDTH,
            bottom: client_h,
        };
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE;
        let _ = AdjustWindowRectEx(&mut rect, style, false, WS_EX_TOPMOST);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_TOPMOST.0),
            class,
            w!("Cámara"),
            style,
            120,
            120,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        );
        let Ok(hwnd) = hwnd else {
            let _ = ready.send(false);
            return;
        };
        WINDOW.store(hwnd.0 as isize, Ordering::Release);
        let _ = ready.send(true);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        WINDOW.store(0, Ordering::Release);
        STOP.store(true, Ordering::Release);
    }
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Called by Windows on the window's own thread with valid arguments.
    unsafe {
        match msg {
            WM_FRAME => {
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Ok(guard) = FRAME.lock()
                    && let Some(frame) = guard.as_ref()
                {
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let (cw, ch) = (client.right - client.left, client.bottom - client.top);
                    let info = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: frame.width as i32,
                            // Negative: the rows are stored top-down.
                            biHeight: -(frame.height as i32),
                            biPlanes: 1,
                            biBitCount: 32,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    // A negative destination width draws the picture mirrored.
                    StretchDIBits(
                        hdc,
                        cw,
                        0,
                        -cw,
                        ch,
                        0,
                        0,
                        frame.width as i32,
                        frame.height as i32,
                        Some(frame.pixels.as_ptr().cast()),
                        &info,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_up_frames_are_flipped_and_made_opaque() {
        // 2x2 image, bottom-up: first stored row is the bottom row.
        let data = [
            1, 1, 1, 0, 2, 2, 2, 0, // bottom
            3, 3, 3, 0, 4, 4, 4, 0, // top
        ];
        let out = to_top_down(&data, 2, 2, -8).unwrap_or_default();
        assert_eq!(out.len(), 16);
        assert_eq!(&out[0..4], &[3, 3, 3, 255]);
        assert_eq!(&out[8..12], &[1, 1, 1, 255]);
        let same = to_top_down(&data, 2, 2, 8).unwrap_or_default();
        assert_eq!(same.len(), 16);
        assert_eq!(&same[0..4], &[1, 1, 1, 255]);
    }

    #[test]
    fn a_short_buffer_is_refused() {
        assert!(to_top_down(&[0; 8], 2, 2, 8).is_none());
        assert!(to_top_down(&[0; 16], 0, 2, 8).is_none());
    }
}
