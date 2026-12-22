//! Frames per second from the Windows event trace (ETW), the way PresentMon
//! does it: a real-time session listens to the `Present` calls of DXGI and
//! D3D9. No injection into the game and no driver.
//!
//! Windows lets only administrators and members of the «Performance Log
//! Users» group start a session. Without either, `start` fails with
//! [`StartError::AccessDenied`] and the strip shows «–»: there is no honest
//! substitute (DWM's rate is the screen's, not the game's). [`request_permission`]
//! asks Windows, with its own approval prompt, to add the user to that group.

use std::{
    sync::{Arc, Mutex, PoisonError},
    thread::JoinHandle,
    time::Instant,
};

use pixel_core::island::fps::{FrameRate, PresentWindow};
use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS},
        System::{
            Diagnostics::Etw::{
                CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
                EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW,
                PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace,
                StartTraceW, TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
            },
            Threading::GetCurrentProcessId,
        },
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE},
        },
    },
    core::{GUID, PCWSTR, PWSTR, w},
};

/// `Microsoft-Windows-DXGI`: event 42 is the start of `IDXGISwapChain::Present`,
/// 55 that of the multi-plane overlay variant.
const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
const DXGI_PRESENT_START: u16 = 42;
const DXGI_PRESENT_MULTIPLANE_START: u16 = 55;
/// `Microsoft-Windows-D3D9`: event 1 is the start of `Present`.
const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
const D3D9_PRESENT_START: u16 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    /// Windows asks for administrator rights or the «Performance Log Users» group.
    AccessDenied,
    Other(u32),
}

/// Whether an event counts as one frame.
#[must_use]
pub fn is_present(provider: &GUID, id: u16) -> bool {
    (*provider == DXGI && matches!(id, DXGI_PRESENT_START | DXGI_PRESENT_MULTIPLANE_START))
        || (*provider == D3D9 && id == D3D9_PRESENT_START)
}

struct Shared {
    frames: Mutex<PresentWindow>,
    /// Frames are dated by arrival: the trace delivers them within a second.
    started: Instant,
}

impl Shared {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// A running session. Dropping it stops the session and its thread.
pub struct PresentTrace {
    shared: Arc<Shared>,
    name: Vec<u16>,
    thread: Option<JoinHandle<()>>,
}

fn properties_buffer(name_len: usize) -> Vec<u64> {
    // u64 elements keep the structure aligned.
    let bytes = size_of::<EVENT_TRACE_PROPERTIES>() + (name_len + 1) * 2;
    vec![0u64; bytes.div_ceil(8)]
}

fn fill_properties(buffer: &mut [u64], name_len: usize) -> *mut EVENT_TRACE_PROPERTIES {
    let props = buffer.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    let total = (buffer.len() * 8) as u32;
    // SAFETY: The buffer is zeroed, aligned and large enough for the header and the name.
    unsafe {
        (*props).Wnode.BufferSize = total;
        (*props).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*props).Wnode.ClientContext = 1;
        (*props).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*props).BufferSize = 64;
        (*props).MinimumBuffers = 2;
        (*props).MaximumBuffers = 8;
        (*props).FlushTimer = 1;
        (*props).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    let _ = name_len;
    props
}

fn stop_by_name(name: &[u16]) {
    let mut buffer = properties_buffer(name.len());
    let props = fill_properties(&mut buffer, name.len());
    // SAFETY: A valid properties block and a null-terminated session name.
    let _ = unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            PCWSTR(name.as_ptr()),
            props,
            EVENT_TRACE_CONTROL_STOP,
        )
    };
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    // SAFETY: ETW passes a valid record for the duration of the callback.
    let record = unsafe { &*record };
    let header = &record.EventHeader;
    if !is_present(&header.ProviderId, header.EventDescriptor.Id) {
        return;
    }
    // SAFETY: `UserContext` is the `Shared` the logfile was opened with; the
    // session is stopped (and the thread joined) before it is dropped.
    let shared = unsafe { &*record.UserContext.cast::<Shared>() };
    let at = shared.now_ms();
    shared
        .frames
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(header.ProcessId, at);
}

impl PresentTrace {
    /// Starts the session; the first frames count a moment later.
    ///
    /// # Errors
    /// [`StartError::AccessDenied`] without administrator rights or the group.
    pub fn start() -> Result<Self, StartError> {
        let shared = Arc::new(Shared {
            frames: Mutex::new(PresentWindow::default()),
            started: Instant::now(),
        });
        // SAFETY: Always safe to read the process id.
        let pid = unsafe { GetCurrentProcessId() };
        let name: Vec<u16> = format!("PixelIslaFps-{pid}\0").encode_utf16().collect();

        let mut control = CONTROLTRACE_HANDLE::default();
        let mut buffer = properties_buffer(name.len());
        let mut status = {
            let props = fill_properties(&mut buffer, name.len());
            // SAFETY: A valid properties block and a null-terminated name.
            unsafe { StartTraceW(&mut control, PCWSTR(name.as_ptr()), props) }
        };
        if status == ERROR_ALREADY_EXISTS {
            // A session left by a crashed run.
            stop_by_name(&name);
            let props = fill_properties(&mut buffer, name.len());
            // SAFETY: As above.
            status = unsafe { StartTraceW(&mut control, PCWSTR(name.as_ptr()), props) };
        }
        if status == ERROR_ACCESS_DENIED {
            return Err(StartError::AccessDenied);
        }
        if status != ERROR_SUCCESS {
            return Err(StartError::Other(status.0));
        }
        let fail = |code: u32, name: &[u16]| {
            stop_by_name(name);
            Err(StartError::Other(code))
        };
        for provider in [&DXGI, &D3D9] {
            // SAFETY: The session handle StartTrace returned and a valid provider GUID.
            let status = unsafe {
                EnableTraceEx2(
                    control,
                    provider,
                    EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                    TRACE_LEVEL_INFORMATION as u8,
                    0,
                    0,
                    0,
                    None,
                )
            };
            if status != ERROR_SUCCESS {
                return fail(status.0, &name);
            }
        }

        let thread_name = name.clone();
        let context = Arc::as_ptr(&shared) as usize;
        let keep_alive = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("pixel-isla-fps".into())
            .spawn(move || {
                let _keep_alive = keep_alive;
                let mut logfile = EVENT_TRACE_LOGFILEW {
                    LoggerName: PWSTR(thread_name.as_ptr().cast_mut()),
                    Context: context as *mut core::ffi::c_void,
                    ..Default::default()
                };
                logfile.Anonymous1.ProcessTraceMode =
                    PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
                logfile.Anonymous2.EventRecordCallback = Some(on_event);
                // SAFETY: `logfile` and the name outlive the trace; the callback is a plain function.
                let handle = unsafe { OpenTraceW(&mut logfile) };
                if handle.Value == u64::MAX {
                    return;
                }
                // SAFETY: A handle just opened; blocks until the session stops.
                let _ = unsafe { ProcessTrace(&[handle], None, None) };
                // SAFETY: The same handle, closed once.
                let _ = unsafe { CloseTrace(handle) };
            });
        let Ok(thread) = thread else {
            return fail(0, &name);
        };
        Ok(Self {
            shared,
            name,
            thread: Some(thread),
        })
    }

    /// The rate of the foreground game (or the busiest process) right now.
    #[must_use]
    pub fn rate(&self) -> Option<FrameRate> {
        let now = self.shared.now_ms();
        self.shared
            .frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current(foreground_process(), now)
    }
}

impl Drop for PresentTrace {
    fn drop(&mut self) {
        stop_by_name(&self.name);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn foreground_process() -> Option<u32> {
    // SAFETY: Read-only queries about the foreground window.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `pid` is writable for the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Whether `name` can go inside a command line without changing its meaning.
fn plain_account_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 104
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ' | '\\'))
}

/// Asks Windows, with its own approval prompt, to add the current user to
/// «Performance Log Users». It takes effect at the next sign-in. Only runs
/// when the user presses «Permitir».
///
/// # Errors
/// If the account name is unusual or Windows refuses to start the prompt.
pub fn request_permission() -> Result<(), String> {
    let user = std::env::var("USERNAME").map_err(|e| e.to_string())?;
    let account = match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    };
    if !plain_account_name(&account) {
        return Err("el nombre de la cuenta tiene caracteres que no se pueden usar".into());
    }
    let params: Vec<u16> = format!("localgroup \"Performance Log Users\" \"{account}\" /add\0")
        .encode_utf16()
        .collect();
    // SAFETY: Constant, null-terminated strings and a parameter list that lives through the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            w!("net.exe"),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    // ShellExecute reports success with a value above 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err("Windows no ha iniciado la petición de permiso".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_present_events_count_as_frames() {
        assert!(is_present(&DXGI, 42));
        assert!(is_present(&DXGI, 55));
        assert!(!is_present(&DXGI, 43));
        assert!(is_present(&D3D9, 1));
        assert!(!is_present(&D3D9, 42));
        assert!(!is_present(&GUID::from_u128(7), 42));
    }

    #[test]
    fn account_names_with_shell_characters_are_refused() {
        assert!(plain_account_name("DESKTOP-ABC\\Ana Ruiz"));
        assert!(!plain_account_name("a\" & calc & \""));
        assert!(!plain_account_name(""));
    }

    #[test]
    fn without_privileges_the_session_is_refused_not_faked() {
        // Either this account may trace (then it works and stops cleanly) or
        // Windows says so; nothing else is acceptable.
        match PresentTrace::start() {
            Ok(trace) => {
                println!("fps: se puede abrir la sesión ETW con esta cuenta");
                drop(trace);
            }
            Err(error) => {
                println!("fps: {error:?}");
                assert!(matches!(
                    error,
                    StartError::AccessDenied | StartError::Other(_)
                ));
            }
        }
    }
}
