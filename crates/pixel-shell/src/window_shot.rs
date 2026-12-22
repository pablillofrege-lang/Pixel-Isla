//! A still picture of a window for the own Alt+Tab.
//!
//! The live thumbnails of DWM cannot be tilted, and the switcher fans its cards
//! out, so each window is photographed once with `PrintWindow` (it asks DWM for
//! the window's own picture: nothing behind or over it gets in), cropped to its
//! visible frame and shrunk. `PrintWindow` is synchronous and can block on an
//! unresponsive window, so hung windows are skipped via `IsHungAppWindow`.
//! Nothing is kept on disk.

use windows::Win32::{
    Foundation::{CloseHandle, FILETIME, HWND, RECT},
    Graphics::{
        Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HALFTONE, HBITMAP, HDC,
            MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ReleaseDC, SRCCOPY,
            SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt,
        },
    },
    Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
    System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    UI::WindowsAndMessaging::{
        GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
        IsWindow, WINDOWPLACEMENT,
    },
};

use crate::icons::IconImage;

/// Stable key for a live window so a reused `HWND` never hits a cached photo
/// from an earlier window or process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowIdentity {
    pub hwnd: isize,
    pub pid: u32,
    pub creation_time: u64,
}

/// Returns `(hwnd, pid, process_creation_time)` for a live window, or `None`
/// if the window no longer exists.
#[must_use]
pub fn window_identity(hwnd: isize) -> Option<WindowIdentity> {
    let window = HWND(hwnd as *mut _);
    // SAFETY: Read-only Win32 queries; process handle is closed before returning.
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let creation_time = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .ok()
            .map_or(0, |process| {
                let mut created = FILETIME::default();
                let mut exit = FILETIME::default();
                let mut kernel = FILETIME::default();
                let mut user = FILETIME::default();
                let ok = GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user)
                    .is_ok();
                let _ = CloseHandle(process);
                if ok {
                    (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
                } else {
                    0
                }
            });
        Some(WindowIdentity {
            hwnd,
            pid,
            creation_time,
        })
    }
}

/// `PW_RENDERFULLCONTENT`: the picture DWM has of the window, also for apps
/// drawn by the graphics card (browsers, games in a window).
const RENDER_FULL_CONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
/// Hard upper bound on a photographed window side so a bogus rect can never
/// request a gigabyte DIB; further capped to the window's monitor size in `snapshot`.
const MAX_SIDE: i32 = 8_192;
/// Small margin above the monitor side so maximized windows with invisible
/// resize borders (~16 px) are still accepted.
const MONITOR_BORDER_MARGIN: i32 = 64;

/// Maximum bitmap side allowed for a window on a `monitor_w` × `monitor_h`
/// monitor, bounded by [`MAX_SIDE`].
#[must_use]
pub fn max_shot_side_for_monitor(monitor_w: i32, monitor_h: i32) -> i32 {
    monitor_w
        .max(monitor_h)
        .saturating_add(MONITOR_BORDER_MARGIN)
        .clamp(1024, MAX_SIDE)
}

fn monitor_side_cap(window: HWND) -> i32 {
    // SAFETY: Read-only monitor lookup with a properly sized `MONITORINFO`.
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let w = info.rcMonitor.right - info.rcMonitor.left;
            let h = info.rcMonitor.bottom - info.rcMonitor.top;
            max_shot_side_for_monitor(w, h)
        } else {
            MAX_SIDE
        }
    }
}

/// Width / height of a window as the user sees it; a minimized one answers
/// with the size it will have when restored. `None` for a window that is gone.
#[must_use]
pub fn aspect(hwnd: isize) -> Option<f32> {
    let window = HWND(hwnd as *mut _);
    // SAFETY: Read-only queries with valid, sized outputs.
    let rect = unsafe {
        if !IsWindow(Some(window)).as_bool() {
            return None;
        }
        if IsIconic(window).as_bool() {
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            GetWindowPlacement(window, &mut placement).ok()?;
            placement.rcNormalPosition
        } else {
            visible_frame(window)?
        }
    };
    aspect_of(rect.right - rect.left, rect.bottom - rect.top)
}

/// Pure part of [`aspect`]: sizes that are not a window give `None`.
#[must_use]
pub fn aspect_of(width: i32, height: i32) -> Option<f32> {
    (width >= 8 && height >= 8 && width <= MAX_SIDE && height <= MAX_SIDE)
        .then(|| width as f32 / height as f32)
}

/// The size a `width` × `height` picture is shrunk to so it fits in
/// `max_w` × `max_h` keeping its proportions; it is never enlarged.
#[must_use]
pub fn shrunk_size(width: i32, height: i32, max_w: u32, max_h: u32) -> (i32, i32) {
    let scale = (max_w as f32 / width.max(1) as f32)
        .min(max_h as f32 / height.max(1) as f32)
        .min(1.0);
    (
        ((width as f32 * scale).round() as i32).max(1),
        ((height as f32 * scale).round() as i32).max(1),
    )
}

/// The frame the user sees: the window without the invisible resize border.
///
/// # Safety
/// `window` must be a window handle (a stale one just fails).
unsafe fn visible_frame(window: HWND) -> Option<RECT> {
    let mut frame = RECT::default();
    // SAFETY: `frame` is a valid output of the size given.
    let extended = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut frame).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if extended.is_err() || frame.right <= frame.left || frame.bottom <= frame.top {
        // SAFETY: `frame` is a valid output.
        unsafe { GetWindowRect(window, &mut frame) }.ok()?;
    }
    Some(frame)
}

struct MemoryDc {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    size: (i32, i32),
}

impl MemoryDc {
    /// A 32-bit top-down bitmap selected into its own device context.
    fn new(screen: HDC, width: i32, height: i32) -> Option<Self> {
        let info = BITMAPINFO {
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
        // SAFETY: Creates GDI objects owned by `Self` and released in `Drop`.
        unsafe {
            let dc = CreateCompatibleDC(Some(screen));
            if dc.is_invalid() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            }
            SelectObject(dc, bitmap.into());
            Some(Self {
                dc,
                bitmap,
                bits: bits.cast(),
                size: (width, height),
            })
        }
    }

    fn pixels(&self) -> Vec<u8> {
        let len = self.size.0 as usize * self.size.1 as usize * 4;
        // SAFETY: The DIB section holds exactly `len` bytes while `self` lives.
        unsafe { std::slice::from_raw_parts(self.bits, len) }.to_vec()
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: Both objects were created in `new` and are released once.
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// Photographs a window, shrunk to fit `max_w` × `max_h`. `None` for a
/// minimized or vanished window, or when Windows gives no picture.
#[must_use]
pub fn snapshot(hwnd: isize, max_w: u32, max_h: u32) -> Option<IconImage> {
    let window = HWND(hwnd as *mut _);
    // SAFETY: Read-only window queries and GDI objects released before returning.
    unsafe {
        if !IsWindow(Some(window)).as_bool()
            || IsIconic(window).as_bool()
            || IsHungAppWindow(window).as_bool()
        {
            return None;
        }
        let mut full = RECT::default();
        GetWindowRect(window, &mut full).ok()?;
        let (full_w, full_h) = (full.right - full.left, full.bottom - full.top);
        aspect_of(full_w, full_h)?;
        let side_cap = monitor_side_cap(window);
        if full_w > side_cap || full_h > side_cap {
            return None;
        }
        let frame = visible_frame(window)?;
        // The visible frame inside the photographed rectangle.
        let (crop_x, crop_y) = (
            (frame.left - full.left).clamp(0, full_w - 1),
            (frame.top - full.top).clamp(0, full_h - 1),
        );
        let crop_w = (frame.right - frame.left).min(full_w - crop_x);
        let crop_h = (frame.bottom - frame.top).min(full_h - crop_y);
        aspect_of(crop_w, crop_h)?;

        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let result = (|| {
            let shot = MemoryDc::new(screen, full_w, full_h)?;
            if !PrintWindow(window, shot.dc, RENDER_FULL_CONTENT).as_bool() {
                return None;
            }
            let (out_w, out_h) = shrunk_size(crop_w, crop_h, max_w.max(1), max_h.max(1));
            let small = MemoryDc::new(screen, out_w, out_h)?;
            SetStretchBltMode(small.dc, HALFTONE);
            let _ = SetBrushOrgEx(small.dc, 0, 0, None);
            if !StretchBlt(
                small.dc,
                0,
                0,
                out_w,
                out_h,
                Some(shot.dc),
                crop_x,
                crop_y,
                crop_w,
                crop_h,
                SRCCOPY,
            )
            .as_bool()
            {
                return None;
            }
            let mut bgra = small.pixels();
            opaque(&mut bgra);
            Some(IconImage {
                width: out_w as u32,
                height: out_h as u32,
                bgra,
            })
        })();
        ReleaseDC(None, screen);
        result
    }
}

/// GDI leaves the alpha byte at zero: the picture is fully opaque.
fn opaque(bgra: &mut [u8]) {
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proportions_come_from_real_sizes_only() {
        assert_eq!(aspect_of(1600, 1000), Some(1.6));
        assert_eq!(aspect_of(0, 600), None);
        assert_eq!(aspect_of(800, -3), None);
        assert_eq!(aspect_of(9_000, 600), None);
        assert_eq!(aspect(0), None);
    }

    #[test]
    fn temp_bitmap_side_is_capped_to_monitor_and_hard_limit() {
        assert_eq!(max_shot_side_for_monitor(2560, 1440), 2624);
        assert_eq!(max_shot_side_for_monitor(1920, 1080), 1984);
        assert_eq!(max_shot_side_for_monitor(12_000, 4000), MAX_SIDE);
        assert_eq!(max_shot_side_for_monitor(640, 480), 1024);
    }

    #[test]
    fn pictures_shrink_to_the_box_and_never_grow() {
        assert_eq!(shrunk_size(2560, 1440, 920, 640), (920, 518));
        assert_eq!(shrunk_size(800, 1400, 920, 640), (366, 640));
        assert_eq!(shrunk_size(400, 300, 920, 640), (400, 300));
        assert_eq!(shrunk_size(1, 5000, 920, 640), (1, 640));
    }

    #[test]
    fn the_alpha_byte_is_filled() {
        let mut bgra = vec![1, 2, 3, 0, 4, 5, 6, 0];
        opaque(&mut bgra);
        assert_eq!(bgra, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn a_window_that_does_not_exist_gives_no_picture() {
        assert!(snapshot(0, 100, 100).is_none());
        assert!(snapshot(0x7FFF_FFF0, 100, 100).is_none());
    }
}
