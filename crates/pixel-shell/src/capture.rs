//! Virtual-desktop screenshot capture and clipboard bitmap helper.

use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::ErrorKind,
    mem::size_of,
    path::{Path, PathBuf},
    ptr, thread,
    time::Duration,
};

use windows::Win32::{
    Foundation::{GlobalFree, HGLOBAL, HWND},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY,
        SelectObject,
    },
    System::{
        Com::CoTaskMemFree,
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
            SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
    UI::{
        Shell::{FOLDERID_Pictures, FOLDERID_Screenshots, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
        WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        },
    },
};

const CF_DIB: u32 = 8;
const CLIPBOARD_RETRIES: usize = 5;
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(20);

/// Raw captured desktop image in top-down BGRA format.
pub struct CapturedDesktop {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Captures the entire virtual desktop (all monitors) as a top-down 32-bit BGRA buffer.
pub fn capture_virtual_screen() -> Result<CapturedDesktop, String> {
    // SAFETY: Standard Win32 virtual screen metrics and GDI BitBlt into a
    // freshly allocated top-down DIB section; every GDI handle is released.
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err("dimensiones de pantalla virtual inválidas".into());
        }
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
                // Negative height requests a top-down DIB.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let bitmap = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let Ok(bitmap) = bitmap else {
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
            return Err("falló la captura de pantalla (BitBlt)".into());
        }
        Ok(CapturedDesktop {
            width: width as u32,
            height: height as u32,
            bgra,
        })
    }
}

/// Returns the user's Windows Screenshots folder (`FOLDERID_Screenshots`),
/// falling back to `FOLDERID_Pictures\Screenshots` if unavailable.
/// With an export folder chosen in Settings, that folder instead.
#[must_use]
pub fn screenshots_dir() -> Option<PathBuf> {
    if let Some(folder) = export_folder() {
        return Some(folder);
    }
    // SAFETY: `SHGetKnownFolderPath` allocates a CoTaskMem UTF-16 string freed below.
    unsafe {
        if let Ok(raw) = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_DEFAULT, None) {
            let text = raw.to_string().ok();
            CoTaskMemFree(Some(raw.0.cast()));
            if let Some(path) = text.filter(|p| !p.is_empty()) {
                return Some(PathBuf::from(path));
            }
        }
        let raw = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text.map(|p| PathBuf::from(p).join("Screenshots"))
    }
}

/// Formats the last two components of `dir` for concise display in the toast
/// (e.g. `Pictures\Screenshots` or `Imágenes\Capturas de pantalla`).
#[must_use]
pub fn folder_display_name(dir: &Path) -> String {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Screenshots");
    if let Some(parent) = dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    {
        format!(r"{parent}\{name}")
    } else {
        name.to_owned()
    }
}

/// Atomically creates a non-colliding `Screenshot YYYY-MM-DD HH-MM-SS.png` file
/// inside `dir` using `create_new(true)` so concurrent captures can never
/// overwrite each other.
pub fn create_unique_screenshot_file(dir: &Path, stamp: &str) -> Result<(PathBuf, File), String> {
    let base = format!("Screenshot {stamp}");
    let first = dir.join(format!("{base}.png"));
    match OpenOptions::new().write(true).create_new(true).open(&first) {
        Ok(file) => return Ok((first, file)),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(format!("no se pudo crear el PNG: {err}")),
    }
    for n in 2..=9999 {
        let candidate = dir.join(format!("{base} ({n}).png"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("no se pudo crear el PNG: {err}")),
        }
    }
    Err("demasiadas capturas en el mismo segundo".into())
}

/// Copies a top-down BGRA image to the Windows clipboard as `CF_DIB` (bottom-up 32-bit BGRX).
/// Retries opening a busy clipboard up to 5 times every 20 ms.
/// Returns the new clipboard sequence number on success so callers can suppress self-notifications.
pub fn copy_bgra_to_clipboard(
    owner: Option<isize>,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<u32, String> {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || bgra.len() < expected {
        return Err("imagen inválida para el portapapeles".into());
    }
    let header_size = size_of::<BITMAPINFOHEADER>();
    let total = header_size + expected;
    // SAFETY: Standard Win32 clipboard ownership transfer of a `GMEM_MOVEABLE` DIB block.
    unsafe {
        let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, total)
            .map_err(|_| "no se pudo reservar memoria para el portapapeles".to_owned())?;
        let ptr = GlobalLock(hmem).cast::<u8>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo bloquear memoria del portapapeles".into());
        }
        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: width as i32,
            // Positive height = standard bottom-up DIB expected by most Windows apps.
            biHeight: height as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: expected as u32,
            ..Default::default()
        };
        ptr::copy_nonoverlapping((&raw const header).cast::<u8>(), ptr, header_size);
        let row_bytes = (width as usize) * 4;
        let dst_pixels = ptr.add(header_size);
        for row in 0..(height as usize) {
            let src_row = (height as usize - 1 - row) * row_bytes;
            let dst_row = row * row_bytes;
            ptr::copy_nonoverlapping(
                bgra.as_ptr().add(src_row),
                dst_pixels.add(dst_row),
                row_bytes,
            );
        }
        let _ = GlobalUnlock(hmem);

        let hwnd = owner.filter(|&raw| raw != 0).map(|raw| HWND(raw as *mut _));
        let mut opened = false;
        for attempt in 0..CLIPBOARD_RETRIES {
            if OpenClipboard(hwnd).is_ok() {
                opened = true;
                break;
            }
            if attempt + 1 < CLIPBOARD_RETRIES {
                thread::sleep(CLIPBOARD_RETRY_DELAY);
            }
        }
        if !opened {
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo abrir el portapapeles".into());
        }
        if EmptyClipboard().is_err() {
            let _ = CloseClipboard();
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo vaciar el portapapeles".into());
        }
        let placed = SetClipboardData(CF_DIB, Some(windows::Win32::Foundation::HANDLE(hmem.0)));
        let _ = CloseClipboard();
        if placed.is_err() {
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo copiar la captura al portapapeles".into());
        }
        Ok(GetClipboardSequenceNumber())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_unique_file_creates_distinct_files_in_same_second() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let (first, f1) = create_unique_screenshot_file(&dir, "2026-12-21 10-00-00")?;
        drop(f1);
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some("Screenshot 2026-12-21 10-00-00.png")
        );
        let (second, f2) = create_unique_screenshot_file(&dir, "2026-12-21 10-00-00")?;
        drop(f2);
        assert_eq!(
            second.file_name().and_then(|n| n.to_str()),
            Some("Screenshot 2026-12-21 10-00-00 (2).png")
        );
        assert_ne!(first, second);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn folder_display_name_uses_last_two_components() {
        assert_eq!(
            folder_display_name(Path::new(r"C:\Users\demo\Pictures\Screenshots")),
            r"Pictures\Screenshots"
        );
        assert_eq!(
            folder_display_name(Path::new(
                r"C:\Users\demo\OneDrive\Imágenes\Capturas de pantalla"
            )),
            r"Imágenes\Capturas de pantalla"
        );
    }

    #[test]
    fn screenshots_dir_returns_some_path() {
        assert!(screenshots_dir().is_some());
    }
}

static EXPORT_FOLDER: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// A folder the user may choose for exports: a full path with no `..` steps.
#[must_use]
pub fn export_folder_ok(text: &str) -> Option<PathBuf> {
    let path = PathBuf::from(text.trim());
    let plain = path.is_absolute()
        && path
            .components()
            .all(|part| !matches!(part, std::path::Component::ParentDir));
    plain.then_some(path)
}

/// Sets (or, when empty or unusable, clears) the folder where recordings and
/// captures are saved instead of Videos and Screenshots.
pub fn set_export_folder(text: &str) {
    let chosen = export_folder_ok(text);
    *EXPORT_FOLDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = chosen;
}

/// The export folder chosen in Settings, if any.
#[must_use]
pub fn export_folder() -> Option<PathBuf> {
    EXPORT_FOLDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn only_full_paths_without_parent_steps_are_accepted() {
        assert!(export_folder_ok(r"D:\Directos\Grabaciones").is_some());
        assert!(export_folder_ok(r"  D:\Directos  ").is_some());
        assert!(export_folder_ok(r"Directos").is_none());
        assert!(export_folder_ok(r"D:\Directos\..\..\Windows").is_none());
        assert!(export_folder_ok("").is_none());
    }
}
