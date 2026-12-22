//! Full virtual-desktop screenshot (`Ctrl+Alt+S`) with its card.
//!
//! Hides the island only for the ~80 ms needed to capture (`BitBlt`), immediately
//! posts `MSG_SCREENSHOT_CAPTURED` so the island returns right away, and then
//! streams the PNG to disk row-by-row with `Compression::Fast` and copies the
//! image to the clipboard off-thread.

use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use chrono::Local;
use pixel_config::Language;
use pixel_core::island::toast::PRIORITY_NOTICE;
use pixel_shell::{capture, log};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::{
    island::{
        ids::{MSG_SCREENSHOT, MSG_SCREENSHOT_CAPTURED, next_notice_key},
        module::{Badge, Icon, TabId, Toast, ToastSize},
        modules::clipboard,
    },
    strings::{self, Strings},
};

const TOAST_MS: u32 = 5000;
/// Short pause after hiding the island so DWM finishes compositing without it.
const HIDE_SETTLE_MS: u64 = 70;
/// Window during which clipboard updates from our own screenshot copy are ignored.
const CLIPBOARD_SUPPRESS_MS: u64 = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedScreenshot {
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub folder_display: String,
    pub path: PathBuf,
}

static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static PENDING_RESULT: Mutex<Option<SavedScreenshot>> = Mutex::new(None);

struct InFlightGuard {
    hwnd_raw: isize,
    restored: bool,
}

impl InFlightGuard {
    fn notify_captured(&mut self) {
        if !self.restored {
            self.restored = true;
            post(self.hwnd_raw, MSG_SCREENSHOT_CAPTURED);
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.notify_captured();
        IN_FLIGHT.store(false, Ordering::Release);
    }
}

fn post(hwnd_raw: isize, msg: u32) {
    if hwnd_raw != 0 {
        // SAFETY: Posting an app message to our own live window handle.
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Returns `true` if a screenshot capture is already running.
#[must_use]
pub fn is_in_flight() -> bool {
    IN_FLIGHT.load(Ordering::Acquire)
}

/// Starts capturing the virtual desktop on a worker thread after the host has
/// hidden the island window.
///
/// Returns `false` if a capture is already running or if the worker thread
/// could not be spawned (the caller must immediately restore the island when
/// `false` is returned after hiding it).
#[must_use]
pub fn trigger_async(hwnd: HWND) -> bool {
    if IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let raw = hwnd.0 as isize;
    let spawned = thread::Builder::new()
        .name("pixel-isla-capture".into())
        .spawn(move || {
            let mut guard = InFlightGuard {
                hwnd_raw: raw,
                restored: false,
            };
            thread::sleep(Duration::from_millis(HIDE_SETTLE_MS));
            let shot = capture::capture_virtual_screen();
            // Restore the island immediately after BitBlt—never keep it hidden
            // while encoding the PNG or copying to the clipboard.
            guard.notify_captured();

            match shot.and_then(|s| finish_capture(raw, s)) {
                Ok(saved) => {
                    if let Ok(mut slot) = PENDING_RESULT.lock() {
                        *slot = Some(saved);
                    }
                    post(raw, MSG_SCREENSHOT);
                }
                Err(error) => {
                    log::line(&format!("isla, captura de pantalla: {error}"));
                }
            }
        });
    if spawned.is_err() {
        IN_FLIGHT.store(false, Ordering::Release);
        return false;
    }
    true
}

pub fn take_result() -> Option<SavedScreenshot> {
    PENDING_RESULT.lock().ok().and_then(|mut slot| slot.take())
}

fn finish_capture(
    owner_raw: isize,
    shot: capture::CapturedDesktop,
) -> Result<SavedScreenshot, String> {
    let dir = capture::screenshots_dir()
        .ok_or_else(|| "no se pudo localizar la carpeta de capturas".to_owned())?;
    fs::create_dir_all(&dir).map_err(|e| format!("no se pudo crear {}: {e}", dir.display()))?;

    let stamp = Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
    let (path, file) = capture::create_unique_screenshot_file(&dir, &stamp)?;
    let bytes = match save_bgra_as_png_streaming(file, &path, shot.width, shot.height, &shot.bgra) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_file(&path);
            return Err(err);
        }
    };

    // Suppress "Copiado" *before* touching the clipboard to avoid racing with WM_CLIPBOARDUPDATE.
    clipboard::suppress_for(Duration::from_millis(CLIPBOARD_SUPPRESS_MS));
    if let Ok(seq) =
        capture::copy_bgra_to_clipboard(Some(owner_raw), shot.width, shot.height, &shot.bgra)
    {
        clipboard::suppress_sequence(seq);
    }

    Ok(SavedScreenshot {
        width: shot.width,
        height: shot.height,
        bytes,
        folder_display: capture::folder_display_name(&dir),
        path,
    })
}

/// Streams BGRA rows directly into a `png::StreamWriter` using `Compression::Fast`
/// and a single reusable RGB row buffer (avoids allocating a full RGB frame copy).
fn save_bgra_as_png_streaming(
    file: File,
    path: &Path,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<u64, String> {
    let row_bgra = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| "ancho de captura inválido".to_owned())?;
    let expected = row_bgra
        .checked_mul(height as usize)
        .ok_or_else(|| "tamaño de captura inválido".to_owned())?;
    if bgra.len() < expected {
        return Err("búfer BGRA incompleto".into());
    }

    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("error al escribir cabecera PNG: {e}"))?;
    {
        let mut stream = writer
            .stream_writer()
            .map_err(|e| format!("error al iniciar escritura PNG: {e}"))?;
        let mut rgb_row = vec![0u8; (width as usize) * 3];
        for row in 0..(height as usize) {
            let src = &bgra[row * row_bgra..(row + 1) * row_bgra];
            for (px, dst) in src
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgb_row.as_chunks_mut::<3>().0.iter_mut())
            {
                dst[0] = px[2];
                dst[1] = px[1];
                dst[2] = px[0];
            }
            stream
                .write_all(&rgb_row)
                .map_err(|e| format!("error al escribir fila PNG: {e}"))?;
        }
        stream
            .finish()
            .map_err(|e| format!("error al cerrar flujo PNG: {e}"))?;
    }
    drop(writer);
    fs::metadata(path)
        .map(|m| m.len())
        .map_err(|e| format!("no se pudo leer el tamaño del PNG: {e}"))
}

#[must_use]
pub fn uses_comma(language: Language) -> bool {
    matches!(language, Language::Es | Language::Fr | Language::Pt)
}

#[must_use]
pub fn format_decimal_1(value: f64, comma: bool) -> String {
    let formatted = format!("{value:.1}");
    if comma {
        formatted.replace('.', ",")
    } else {
        formatted
    }
}

/// Formats a byte size in KB/MB respecting the active UI language's decimal separator.
#[must_use]
pub fn format_bytes_localized(bytes: u64, language: Language) -> String {
    if bytes >= 1_073_741_824 {
        format!(
            "{} GB",
            format_decimal_1(bytes as f64 / 1_073_741_824.0, uses_comma(language))
        )
    } else if bytes >= 1_048_576 {
        format!(
            "{} MB",
            format_decimal_1(bytes as f64 / 1_048_576.0, uses_comma(language))
        )
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

/// Formats the second line of the screenshot card:
/// `6400x2160, 13,8 MP, 2,6 MB, en Pictures\Screenshots`.
#[must_use]
pub fn format_summary(saved: &SavedScreenshot, text: &Strings, language: Language) -> String {
    let comma = uses_comma(language);
    let mp = (f64::from(saved.width) * f64::from(saved.height)) / 1_000_000.0;
    let mp_str = format_decimal_1(mp, comma);
    let size_str = format_bytes_localized(saved.bytes, language);
    format!(
        "{}x{}, {} MP, {}, {} {}",
        saved.width, saved.height, mp_str, size_str, text.island_in_folder, saved.folder_display
    )
}

pub fn toast_for(saved: &SavedScreenshot, text: &Strings, language: Language) -> Toast {
    Toast {
        key: next_notice_key(),
        priority: PRIORITY_NOTICE,
        duration_ms: TOAST_MS,
        size: ToastSize::Notice,
        icon: Icon::Badge(Badge::CameraBox),
        title: text.island_screenshot_saved.to_owned(),
        body: format_summary(saved, text, language),
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Notifications),
        log: true,
    }
}

/// Convenience helper using the active UI language.
pub fn toast_for_active(saved: &SavedScreenshot) -> Toast {
    toast_for(saved, strings::text(), strings::language())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::text_in;

    #[test]
    fn screenshot_summary_uses_s1_in_spanish_and_english() {
        let saved = SavedScreenshot {
            width: 6400,
            height: 2160,
            bytes: (2.6 * 1_048_576.0) as u64,
            folder_display: r"Pictures\Screenshots".into(),
            path: PathBuf::from("test.png"),
        };
        let es = toast_for(&saved, text_in(Language::Es), Language::Es);
        assert_eq!(es.title, "Captura guardado");
        assert_eq!(
            es.body,
            r"6400x2160, 13,8 MP, 2,6 MB, en Pictures\Screenshots"
        );
        assert_eq!(es.duration_ms, 5000);
        assert!(matches!(es.size, ToastSize::Notice));
        assert!(matches!(es.icon, Icon::Badge(Badge::CameraBox)));
        assert!(es.log);

        let en = toast_for(&saved, text_in(Language::En), Language::En);
        assert_eq!(en.title, "Screenshot saved");
        assert_eq!(
            en.body,
            r"6400x2160, 13.8 MP, 2.6 MB, in Pictures\Screenshots"
        );
    }

    #[test]
    fn streaming_png_encoder_writes_valid_file_from_bgra() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-png-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let (path, file) = capture::create_unique_screenshot_file(&dir, "2026-12-21 11-00-00")?;
        let bgra = vec![255u8; 4 * 4 * 4];
        let bytes = save_bgra_as_png_streaming(file, &path, 4, 4, &bgra)?;
        assert!(bytes > 20);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn format_bytes_localized_uses_comma_only_for_comma_locales() {
        assert_eq!(format_bytes_localized(12_582_912, Language::Es), "12,0 MB");
        assert_eq!(format_bytes_localized(12_582_912, Language::En), "12.0 MB");
        assert_eq!(format_bytes_localized(12_582_912, Language::Zh), "12.0 MB");
        assert_eq!(
            format_bytes_localized(1_288_490_189, Language::Es),
            "1,2 GB"
        );
        assert_eq!(
            format_bytes_localized(1_288_490_189, Language::En),
            "1.2 GB"
        );
        assert_eq!(
            format_bytes_localized(1_072_693_248, Language::En),
            "1023.0 MB"
        );
    }
}
