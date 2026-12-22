//! Windows clipboard I/O, DPAPI encryption, OLE file drag-out, media metadata,
//! and native `Windows.Media.Ocr` text recognition (no external downloads).

use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use pixel_core::island::shelf::MediaMeta;
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    Win32::{
        Foundation::{GlobalFree, HGLOBAL, HWND, LocalFree, POINT, S_OK},
        Graphics::Gdi::BITMAPINFOHEADER,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL},
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
                IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
                SetClipboardData,
            },
            Memory::{
                GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
            },
            Ole::{
                DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, IDropSource,
                IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize,
                RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::{
            DROPFILES, DragQueryFileW, HDROP, ILCreateFromPathW, ILFree, SHCreateDataObject,
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, implement, w},
};

const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;
const CF_HDROP: u32 = 15;
const CLIPBOARD_RETRIES: usize = 5;
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(20);

/// Encrypts `plain` with Windows DPAPI scoped to the current user account.
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    if plain.is_empty() {
        return Ok(Vec::new());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Standard Win32 DPAPI call; output buffer is freed with `LocalFree`.
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI protect: {e}"))?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            output.pbData.cast(),
        )));
        Ok(slice)
    }
}

/// Decrypts a DPAPI blob created by `dpapi_protect` for the current user.
pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    if cipher.is_empty() {
        return Ok(Vec::new());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Standard Win32 DPAPI call; output buffer is freed with `LocalFree`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("DPAPI unprotect: {e}"))?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            output.pbData.cast(),
        )));
        Ok(slice)
    }
}

/// Content read from the Windows clipboard.
#[derive(Debug)]
pub enum ClipboardPayload {
    Text(String),
    Files(Vec<String>),
    Image {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
}

/// Selected clipboard format priority: files > text > image.
/// Office apps (Excel, PowerPoint, Word) place both `CF_UNICODETEXT` and `CF_DIB`;
/// preferring text avoids saving copied spreadsheet cells as images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardFormatChoice {
    Files,
    Text,
    Image,
}

#[must_use]
pub fn choose_clipboard_format(
    has_hdrop: bool,
    has_dib: bool,
    has_text: bool,
) -> Option<ClipboardFormatChoice> {
    if has_hdrop {
        Some(ClipboardFormatChoice::Files)
    } else if has_text {
        Some(ClipboardFormatChoice::Text)
    } else if has_dib {
        Some(ClipboardFormatChoice::Image)
    } else {
        None
    }
}

/// Evaluates password-manager / privacy clipboard exclusion markers.
#[must_use]
pub fn is_excluded_by_flags(
    has_exclude_monitor: bool,
    has_viewer_ignore: bool,
    can_include_history: Option<u32>,
    can_upload_cloud: Option<u32>,
) -> bool {
    has_exclude_monitor
        || has_viewer_ignore
        || can_include_history == Some(0)
        || can_upload_cloud == Some(0)
}

unsafe fn read_u32_format(fmt: u32) -> Option<u32> {
    if fmt == 0 {
        return None;
    }
    // SAFETY: Caller holds the open clipboard lock.
    unsafe {
        if IsClipboardFormatAvailable(fmt).is_err() {
            return None;
        }
        let handle = GetClipboardData(fmt).ok()?;
        let hmem = HGLOBAL(handle.0);
        let size = GlobalSize(hmem);
        let ptr = GlobalLock(hmem);
        let val = if !ptr.is_null() && size >= 4 {
            Some(ptr::read_unaligned(ptr.cast::<u32>()))
        } else {
            None
        };
        if !ptr.is_null() {
            let _ = GlobalUnlock(hmem);
        }
        val
    }
}

unsafe fn is_open_clipboard_excluded() -> bool {
    // SAFETY: Caller holds the open clipboard lock.
    unsafe {
        let exclude_fmt =
            RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let ignore_fmt = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
        let can_include_fmt = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        let can_upload_fmt = RegisterClipboardFormatW(w!("CanUploadToCloudClipboard"));

        let has_exclude = exclude_fmt != 0 && IsClipboardFormatAvailable(exclude_fmt).is_ok();
        let has_ignore = ignore_fmt != 0 && IsClipboardFormatAvailable(ignore_fmt).is_ok();
        let can_include = read_u32_format(can_include_fmt);
        let can_upload = read_u32_format(can_upload_fmt);

        is_excluded_by_flags(has_exclude, has_ignore, can_include, can_upload)
    }
}

/// Reads the current clipboard payload (files > text > image), returning `None`
/// if empty, busy (cannot open), or marked excluded by a password manager.
pub fn read_clipboard_payload(owner: Option<isize>) -> Option<ClipboardPayload> {
    let hwnd = owner.filter(|&raw| raw != 0).map(|raw| HWND(raw as *mut _));
    // SAFETY: Standard Win32 clipboard lock/read/close sequence.
    unsafe {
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
            return None;
        }
        let result = if is_open_clipboard_excluded() {
            None
        } else {
            read_open_clipboard()
        };
        let _ = CloseClipboard();
        result
    }
}

unsafe fn read_open_clipboard() -> Option<ClipboardPayload> {
    // SAFETY: Caller holds the open clipboard lock.
    unsafe {
        let has_hdrop = IsClipboardFormatAvailable(CF_HDROP).is_ok();
        let has_dib = IsClipboardFormatAvailable(CF_DIB).is_ok();
        let has_text = IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok();

        match choose_clipboard_format(has_hdrop, has_dib, has_text)? {
            ClipboardFormatChoice::Files => {
                if let Ok(handle) = GetClipboardData(CF_HDROP) {
                    let hdrop = HDROP(handle.0);
                    let count = DragQueryFileW(hdrop, u32::MAX, None);
                    let mut files = Vec::new();
                    for i in 0..count {
                        let len = DragQueryFileW(hdrop, i, None);
                        if len == 0 {
                            continue;
                        }
                        let mut buf = vec![0u16; len as usize + 1];
                        let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                        if copied > 0 {
                            files.push(String::from_utf16_lossy(&buf[..copied as usize]));
                        }
                    }
                    if !files.is_empty() {
                        return Some(ClipboardPayload::Files(files));
                    }
                }
                None
            }
            ClipboardFormatChoice::Text => {
                if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
                    let hmem = HGLOBAL(handle.0);
                    let total = GlobalSize(hmem);
                    let ptr = GlobalLock(hmem).cast::<u16>();
                    let text = if !ptr.is_null() && total >= 2 {
                        let max_units = total / 2;
                        let slice = std::slice::from_raw_parts(ptr, max_units);
                        let len = slice.iter().position(|&c| c == 0).unwrap_or(max_units);
                        Some(String::from_utf16_lossy(&slice[..len]))
                    } else {
                        None
                    };
                    if !ptr.is_null() {
                        let _ = GlobalUnlock(hmem);
                    }
                    if let Some(t) = text.filter(|s| !s.is_empty()) {
                        return Some(ClipboardPayload::Text(t));
                    }
                }
                None
            }
            ClipboardFormatChoice::Image => {
                if let Ok(handle) = GetClipboardData(CF_DIB) {
                    let hmem = HGLOBAL(handle.0);
                    let total = GlobalSize(hmem);
                    let ptr = GlobalLock(hmem).cast::<u8>();
                    let img = if !ptr.is_null() && total >= size_of::<BITMAPINFOHEADER>() {
                        decode_dib_to_bgra(std::slice::from_raw_parts(ptr, total))
                    } else {
                        None
                    };
                    if !ptr.is_null() {
                        let _ = GlobalUnlock(hmem);
                    }
                    if let Some((width, height, bgra)) = img {
                        return Some(ClipboardPayload::Image {
                            width,
                            height,
                            bgra,
                        });
                    }
                }
                None
            }
        }
    }
}

/// Decodes a 24-bit or 32-bit uncompressed `CF_DIB` into top-down BGRA pixels.
fn decode_dib_to_bgra(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if bytes.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    // SAFETY: Reading an unaligned POD `BITMAPINFOHEADER` from a validated slice.
    let hdr = unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<BITMAPINFOHEADER>()) };
    if hdr.biWidth <= 0 || hdr.biHeight == 0 || hdr.biWidth > 8192 || hdr.biHeight.abs() > 8192 {
        return None;
    }
    let width = hdr.biWidth as u32;
    let height = hdr.biHeight.unsigned_abs();
    let top_down = hdr.biHeight < 0;
    let bpp = hdr.biBitCount;
    if bpp != 24 && bpp != 32 {
        return None;
    }
    // Offset to pixel data: header + optional 3-DWORD bitfield masks when BI_BITFIELDS (3).
    let mask_bytes =
        if hdr.biCompression == 3 && hdr.biSize as usize == size_of::<BITMAPINFOHEADER>() {
            12usize
        } else {
            0usize
        };
    let palette_bytes = (hdr.biClrUsed as usize).saturating_mul(4);
    let offset = (hdr.biSize as usize)
        .saturating_add(mask_bytes)
        .saturating_add(palette_bytes);
    let src_stride = (width as usize * usize::from(bpp)).div_ceil(32) * 4;
    let needed = offset.checked_add(src_stride.checked_mul(height as usize)?)?;
    if bytes.len() < needed {
        return None;
    }
    let pixels = &bytes[offset..needed];
    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    for row in 0..height as usize {
        let src_row = if top_down {
            row
        } else {
            height as usize - 1 - row
        };
        let src = &pixels[src_row * src_stride..(src_row + 1) * src_stride];
        let dst = &mut bgra[row * (width as usize) * 4..(row + 1) * (width as usize) * 4];
        if bpp == 32 {
            for x in 0..width as usize {
                dst[x * 4] = src[x * 4];
                dst[x * 4 + 1] = src[x * 4 + 1];
                dst[x * 4 + 2] = src[x * 4 + 2];
                dst[x * 4 + 3] = 255;
            }
        } else {
            for x in 0..width as usize {
                dst[x * 4] = src[x * 3];
                dst[x * 4 + 1] = src[x * 3 + 1];
                dst[x * 4 + 2] = src[x * 3 + 2];
                dst[x * 4 + 3] = 255;
            }
        }
    }
    Some((width, height, bgra))
}

/// Copies UTF-8 text to the Windows clipboard (`CF_UNICODETEXT`), returning the
/// new sequence number on success.
pub fn write_text_to_clipboard(owner: Option<isize>, text: &str) -> Result<u32, String> {
    let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(Some(0)).collect();
    let byte_len = wide.len() * 2;
    // SAFETY: Standard Win32 clipboard allocation and ownership transfer.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
            .map_err(|_| "no se pudo reservar memoria para el portapapeles".to_owned())?;
        let ptr = GlobalLock(hmem).cast::<u16>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo bloquear memoria del portapapeles".into());
        }
        ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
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
            return Err("el portapapeles está ocupado".into());
        }
        let _ = EmptyClipboard();
        let set = SetClipboardData(
            CF_UNICODETEXT,
            Some(windows::Win32::Foundation::HANDLE(hmem.0)),
        );
        let seq = GetClipboardSequenceNumber();
        let _ = CloseClipboard();
        if set.is_err() {
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo copiar el texto al portapapeles".into());
        }
        Ok(seq)
    }
}

/// Copies a list of file paths to the Windows clipboard as `CF_HDROP`.
pub fn write_files_to_clipboard(owner: Option<isize>, paths: &[String]) -> Result<u32, String> {
    if paths.is_empty() {
        return Err("lista de archivos vacía".into());
    }
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(OsStr::new(path).encode_wide());
        wide.push(0);
    }
    wide.push(0); // Double NUL terminator.
    let header_size = size_of::<DROPFILES>();
    let total = header_size + wide.len() * 2;
    // SAFETY: Standard `CF_HDROP` clipboard transfer.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total)
            .map_err(|_| "no se pudo reservar memoria para los archivos".to_owned())?;
        let ptr = GlobalLock(hmem).cast::<u8>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("no se pudo bloquear memoria para los archivos".into());
        }
        let df = DROPFILES {
            pFiles: header_size as u32,
            pt: POINT::default(),
            fNC: false.into(),
            fWide: true.into(),
        };
        ptr::copy_nonoverlapping((&raw const df).cast::<u8>(), ptr, header_size);
        ptr::copy_nonoverlapping(
            wide.as_ptr().cast::<u8>(),
            ptr.add(header_size),
            wide.len() * 2,
        );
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
            return Err("No se pudo copiar".into());
        }
        let _ = EmptyClipboard();
        let set = SetClipboardData(CF_HDROP, Some(windows::Win32::Foundation::HANDLE(hmem.0)));
        let seq = GetClipboardSequenceNumber();
        let _ = CloseClipboard();
        if set.is_err() {
            let _ = GlobalFree(Some(hmem));
            return Err("No se pudo copiar".into());
        }
        Ok(seq)
    }
}

#[implement(IDropSource)]
struct ShelfDropSource;

impl IDropSource_Impl for ShelfDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: windows::core::BOOL,
        grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() {
            // DRAGDROP_S_CANCEL
            return HRESULT(0x0004_0101);
        }
        if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            // DRAGDROP_S_DROP
            return HRESULT(0x0004_0100);
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        // DRAGDROP_S_USEDEFAULTCURSORS
        HRESULT(0x0004_0102)
    }
}

/// Starts a real OLE file drag-out operation (`DROPEFFECT_COPY`) for `paths` so
/// the user can drag files from the Shelf into Explorer or any other app while
/// keeping them in the Shelf.
pub fn start_file_drag(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    // SAFETY: Standard Shell PIDL + `SHCreateDataObject` + `DoDragDrop` sequence.
    unsafe {
        let _ole = OleInitialize(None);
        let mut pidls = Vec::with_capacity(paths.len());
        for p in paths {
            let wide: Vec<u16> = OsStr::new(p).encode_wide().chain(Some(0)).collect();
            let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
            if !pidl.is_null() {
                pidls.push(pidl.cast_const());
            }
        }
        if pidls.is_empty() {
            OleUninitialize();
            return Err("ninguna ruta válida para arrastrar".into());
        }
        let data_obj: Result<IDataObject, _> = SHCreateDataObject(None, Some(&pidls), None);
        let result = match data_obj {
            Ok(data_object) => {
                let source: IDropSource = ShelfDropSource.into();
                let mut effect = DROPEFFECT(0);
                let _ = DoDragDrop(&data_object, &source, DROPEFFECT_COPY, &mut effect);
                Ok(())
            }
            Err(e) => Err(format!("SHCreateDataObject: {e}")),
        };
        for pidl in pidls {
            ILFree(Some(pidl));
        }
        OleUninitialize();
        result
    }
}

/// Validates that a shelf path is a safe local absolute Windows path (e.g. `C:\...`),
/// rejecting UNC network paths (`\\server\share`), extended device prefixes (`\\?\`, `\\.\`),
/// and relative paths so local API callers cannot trigger NTLM auth or 20-30 s UI hangs.
#[must_use]
pub fn is_safe_local_shelf_path(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() < 3 {
        return false;
    }
    if s.starts_with(r"\\") || s.starts_with("//") {
        return false;
    }
    let bytes = s.as_bytes();
    bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Events delivered by the OLE `IDropTarget` registered on the island window.
#[derive(Clone, Debug)]
pub enum DropTargetEvent {
    Enter,
    Leave,
    Drop(Vec<String>),
}

#[implement(IDropTarget)]
struct ShelfDropTarget {
    /// What is being dragged has files. Windows only shows it on the way in.
    has_files: AtomicBool,
    on_event: Box<dyn Fn(DropTargetEvent) + Send + Sync>,
}

fn data_object_has_hdrop(data: Option<&IDataObject>) -> bool {
    let Some(obj) = data else {
        return false;
    };
    let fmt = FORMATETC {
        cfFormat: CF_HDROP as u16,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: Standard OLE format query.
    unsafe { obj.QueryGetData(&fmt).is_ok() }
}

fn extract_hdrop_paths(data: Option<&IDataObject>) -> Vec<String> {
    let Some(obj) = data else {
        return Vec::new();
    };
    let fmt = FORMATETC {
        cfFormat: CF_HDROP as u16,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: Standard OLE `IDataObject::GetData` for `CF_HDROP`, released with `ReleaseStgMedium`.
    unsafe {
        let Ok(mut medium) = obj.GetData(&fmt) else {
            return Vec::new();
        };
        let mut files = Vec::new();
        let hglobal = medium.u.hGlobal;
        if !hglobal.is_invalid() {
            let hdrop = HDROP(hglobal.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len as usize + 1];
                let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                if copied > 0 {
                    files.push(String::from_utf16_lossy(&buf[..copied as usize]));
                }
            }
        }
        ReleaseStgMedium(&mut medium);
        files
    }
}

impl IDropTarget_Impl for ShelfDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: windows::core::Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &windows::Win32::Foundation::POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let ok = data_object_has_hdrop(pdataobj.as_ref());
        // SAFETY: Caller passes a valid `pdweffect` out-pointer.
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
            }
        }
        self.has_files.store(ok, Ordering::Relaxed);
        if ok {
            (self.on_event)(DropTargetEvent::Enter);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &windows::Win32::Foundation::POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // SAFETY: Caller passes a valid `pdweffect` out-pointer.
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = if self.has_files.load(Ordering::Relaxed) {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        (self.on_event)(DropTargetEvent::Leave);
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: windows::core::Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &windows::Win32::Foundation::POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let files = extract_hdrop_paths(pdataobj.as_ref());
        // SAFETY: Caller passes a valid `pdweffect` out-pointer.
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = if files.is_empty() {
                    DROPEFFECT_NONE
                } else {
                    DROPEFFECT_COPY
                };
            }
        }
        (self.on_event)(if files.is_empty() {
            DropTargetEvent::Leave
        } else {
            DropTargetEvent::Drop(files)
        });
        Ok(())
    }
}

/// RAII guard that registers an OLE `IDropTarget` on `hwnd` and revokes it on drop.
pub struct DropTargetGuard {
    hwnd: HWND,
    ole_inited: bool,
}

impl DropTargetGuard {
    pub fn register(
        hwnd: HWND,
        on_event: impl Fn(DropTargetEvent) + Send + Sync + 'static,
    ) -> Option<Self> {
        if hwnd.is_invalid() {
            return None;
        }
        // SAFETY: Standard OLE drag-drop registration on the UI STA thread.
        unsafe {
            let ole_inited = OleInitialize(None).is_ok();
            let target: IDropTarget = ShelfDropTarget {
                has_files: AtomicBool::new(false),
                on_event: Box::new(on_event),
            }
            .into();
            match RegisterDragDrop(hwnd, &target) {
                Ok(()) => Some(Self { hwnd, ole_inited }),
                Err(error) => {
                    crate::log::line(&format!(
                        "No se pueden recibir archivos arrastrados: {error}"
                    ));
                    if ole_inited {
                        OleUninitialize();
                    }
                    None
                }
            }
        }
    }
}

impl Drop for DropTargetGuard {
    fn drop(&mut self) {
        // SAFETY: Matches `RegisterDragDrop` / `OleInitialize`.
        unsafe {
            let _ = RevokeDragDrop(self.hwnd);
            if self.ole_inited {
                OleUninitialize();
            }
        }
    }
}

/// Recognizes text in a top-down BGRA image using the built-in Windows OCR engine
/// (`Windows.Media.Ocr.OcrEngine`, no external downloads).
pub fn ocr_bgra_image(width: u32, height: u32, bgra: &[u8]) -> Option<String> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || bgra.len() < expected {
        return None;
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&stream).ok()?;
    writer.WriteBytes(&bgra[..expected]).ok()?;
    let buffer = writer.DetachBuffer().ok()?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )
    .ok()?;
    let result = engine.RecognizeAsync(&bitmap).ok()?.join().ok()?;
    let text: HSTRING = result.Text().ok()?;
    let text = text.to_string_lossy().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Inspects basic media metadata (dimensions for PNG/JPEG + file size) without
/// decoding the full file.
#[must_use]
pub fn inspect_media_meta(path: &Path) -> Option<MediaMeta> {
    let meta = fs::metadata(path).ok()?;
    if meta.is_dir() {
        return None;
    }
    let bytes = meta.len();
    let dims = read_image_dimensions(path);
    Some(MediaMeta {
        width: dims.map(|d| d.0),
        height: dims.map(|d| d.1),
        duration_secs: None,
        bytes,
    })
}

fn read_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 32];
    let n = file.read(&mut head).ok()?;
    if n >= 24 && &head[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([head[16], head[17], head[18], head[19]]);
        let h = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    None
}

/// Downscales a top-down BGRA image to fit within `(max_w, max_h)` preserving aspect ratio.
/// Uses area/box sampling so thumbnails stay crisp and fast even for 4K screenshots.
#[must_use]
pub fn downscale_bgra(
    width: u32,
    height: u32,
    bgra: &[u8],
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || bgra.len() < expected || max_w == 0 || max_h == 0 {
        return (width, height, bgra.to_vec());
    }
    if width <= max_w && height <= max_h {
        return (width, height, bgra[..expected].to_vec());
    }
    let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    let dst_w = ((f64::from(width) * scale).round() as u32).clamp(1, max_w);
    let dst_h = ((f64::from(height) * scale).round() as u32).clamp(1, max_h);
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let src_w = width as usize;
    let src_h = height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    for dy in 0..dh {
        let y0 = dy * src_h / dh;
        let y1 = ((dy + 1) * src_h / dh).max(y0 + 1).min(src_h);
        for dx in 0..dw {
            let x0 = dx * src_w / dw;
            let x1 = ((dx + 1) * src_w / dw).max(x0 + 1).min(src_w);
            let mut sb = 0u64;
            let mut sg = 0u64;
            let mut sr = 0u64;
            let mut sa = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row = sy * src_w * 4;
                for sx in x0..x1 {
                    let i = row + sx * 4;
                    sb += u64::from(bgra[i]);
                    sg += u64::from(bgra[i + 1]);
                    sr += u64::from(bgra[i + 2]);
                    sa += u64::from(bgra[i + 3]);
                    count += 1;
                }
            }
            let di = (dy * dw + dx) * 4;
            let div = count.max(1);
            out[di] = (sb / div) as u8;
            out[di + 1] = (sg / div) as u8;
            out[di + 2] = (sr / div) as u8;
            out[di + 3] = (sa / div) as u8;
        }
    }
    (dst_w, dst_h, out)
}

/// Loads DPAPI-encrypted snippets from `path`.
#[must_use]
pub fn load_encrypted_snippets(path: &Path) -> Vec<String> {
    let Ok(cipher) = fs::read(path) else {
        return Vec::new();
    };
    let Ok(plain) = dpapi_unprotect(&cipher) else {
        return Vec::new();
    };
    serde_json::from_slice(&plain).unwrap_or_default()
}

/// Serializes and DPAPI-encrypts snippets atomically to `path`.
pub fn save_encrypted_snippets(path: &Path, snippets: &[String]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    }
    let json = serde_json::to_vec(snippets).map_err(|e| format!("json: {e}"))?;
    let cipher = dpapi_protect(&json)?;
    let tmp = path.with_extension("dat.tmp");
    fs::write(&tmp, &cipher).map_err(|e| format!("write: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

/// Companion thumbnail filename for a stored clipboard image name.
#[must_use]
pub fn thumb_name_for(image_file: &str) -> String {
    let stem = image_file
        .strip_suffix(".png.dat")
        .or_else(|| image_file.strip_suffix(".png"))
        .unwrap_or(image_file);
    format!("{stem}.thumb.dat")
}

/// Deletes files inside `dir` that are not referenced by `referenced` (nor their thumbnails).
pub fn prune_orphan_files(dir: &Path, referenced: &HashSet<String>) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut keep = HashSet::with_capacity(referenced.len() * 2);
    for name in referenced {
        keep.insert(name.clone());
        keep.insert(thumb_name_for(name));
    }
    let mut deleted = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !keep.contains(name) && fs::remove_file(&path).is_ok() {
            deleted += 1;
        }
    }
    deleted
}

/// Removes persisted `clipboard.dat` and all cached clipboard images.
pub fn delete_all_clipboard_data(dat_path: &Path, images_dir: &Path) {
    let _ = fs::remove_file(dat_path);
    let _ = fs::remove_dir_all(images_dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_encrypts_and_decrypts_round_trip() -> Result<(), String> {
        let secret = b"historial-portapapeles-pixel-isla-2026";
        let encrypted = dpapi_protect(secret)?;
        assert_ne!(encrypted, secret);
        assert!(encrypted.len() > secret.len());
        let decrypted = dpapi_unprotect(&encrypted)?;
        assert_eq!(decrypted, secret);
        Ok(())
    }

    #[test]
    fn dpapi_empty_round_trip() -> Result<(), String> {
        assert!(dpapi_protect(&[])?.is_empty());
        assert!(dpapi_unprotect(&[])?.is_empty());
        Ok(())
    }

    #[test]
    fn excel_text_plus_dib_prefers_text() {
        assert_eq!(
            choose_clipboard_format(false, true, true),
            Some(ClipboardFormatChoice::Text)
        );
        assert_eq!(
            choose_clipboard_format(false, true, false),
            Some(ClipboardFormatChoice::Image)
        );
        assert_eq!(
            choose_clipboard_format(true, true, true),
            Some(ClipboardFormatChoice::Files)
        );
        assert_eq!(choose_clipboard_format(false, false, false), None);
    }

    #[test]
    fn password_manager_exclusion_flags_are_respected() {
        assert!(!is_excluded_by_flags(false, false, None, None));
        assert!(!is_excluded_by_flags(false, false, Some(1), Some(1)));
        assert!(is_excluded_by_flags(true, false, None, None));
        assert!(is_excluded_by_flags(false, true, None, None));
        assert!(is_excluded_by_flags(false, false, Some(0), None));
        assert!(is_excluded_by_flags(false, false, None, Some(0)));
    }

    #[test]
    fn downscale_bgra_preserves_aspect_ratio_within_bounds() {
        let bgra = vec![128u8; 400 * 200 * 4];
        let (w, h, out) = downscale_bgra(400, 200, &bgra, 200, 190);
        assert_eq!((w, h), (200, 100));
        assert_eq!(out.len(), 200 * 100 * 4);
        assert_eq!(out[0], 128);

        let small = vec![64u8; 50 * 40 * 4];
        let (sw, sh, sout) = downscale_bgra(50, 40, &small, 330, 190);
        assert_eq!((sw, sh), (50, 40));
        assert_eq!(sout.len(), 50 * 40 * 4);
    }

    #[test]
    fn encrypted_snippets_round_trip_without_plaintext() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-snip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("snippets.dat");
        let snippets = vec!["clave-secreta-123".to_owned(), "hola mundo".to_owned()];
        save_encrypted_snippets(&path, &snippets)?;

        let raw = fs::read(&path).map_err(|e| e.to_string())?;
        assert!(!String::from_utf8_lossy(&raw).contains("clave-secreta-123"));
        assert_eq!(load_encrypted_snippets(&path), snippets);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn prune_orphan_files_removes_unreferenced_images() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("pixel-isla-orph-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        fs::write(dir.join("clip_1.png.dat"), b"keep").map_err(|e| e.to_string())?;
        fs::write(dir.join("clip_1.thumb.dat"), b"keep").map_err(|e| e.to_string())?;
        fs::write(dir.join("clip_2.png.dat"), b"orphan").map_err(|e| e.to_string())?;
        fs::write(dir.join("clip_2.thumb.dat"), b"orphan").map_err(|e| e.to_string())?;
        fs::write(dir.join("legacy.png"), b"orphan").map_err(|e| e.to_string())?;

        let referenced = HashSet::from(["clip_1.png.dat".to_owned()]);
        let removed = prune_orphan_files(&dir, &referenced);
        assert_eq!(removed, 3);
        assert!(dir.join("clip_1.png.dat").exists());
        assert!(dir.join("clip_1.thumb.dat").exists());
        assert!(!dir.join("clip_2.png.dat").exists());
        assert!(!dir.join("legacy.png").exists());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn shelf_path_validator_rejects_unc_extended_and_relative_paths() {
        assert!(is_safe_local_shelf_path(r"C:\renders\final.mp4"));
        assert!(is_safe_local_shelf_path(r"D:/Fotos/imagen.png"));
        assert!(!is_safe_local_shelf_path(r"\\servidor\recurso\a.txt"));
        assert!(!is_safe_local_shelf_path(r"//servidor/recurso/a.txt"));
        assert!(!is_safe_local_shelf_path(r"\\?\C:\archivo.txt"));
        assert!(!is_safe_local_shelf_path(r"\\.\PhysicalDrive0"));
        assert!(!is_safe_local_shelf_path(r"carpeta\relativa.txt"));
        assert!(!is_safe_local_shelf_path(""));
    }
}
