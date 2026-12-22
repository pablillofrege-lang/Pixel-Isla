//! Monitor brightness reader and event-driven watcher.
//!
//! - On laptops / internal panels, subscribes to WMI `WmiMonitorBrightnessEvent`
//!   asynchronously on a background thread (0 ms idle CPU, instant notifications).
//! - On external monitors (DDC/CI via `Dxva2`), never polls on the UI thread;
//!   reads only on initial baseline (off-thread) and when explicitly triggered
//!   via `request_refresh()` (e.g. after a display change or native OSD event).

use std::{
    sync::{
        Arc,
        atomic::{AtomicIsize, AtomicU8, Ordering},
    },
    thread::{self, JoinHandle},
};

use windows::{
    Win32::{
        Devices::Display::{
            DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
            GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
        },
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, WAIT_OBJECT_0, WPARAM},
        Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
            },
            Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
            Variant::{VARIANT, VT_UI1},
            Wmi::{
                IWbemClassObject, IWbemLocator, IWbemObjectSink, IWbemObjectSink_Impl,
                IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
                WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE, WbemLocator,
            },
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{BSTR, HRESULT, Ref, Result as WinResult, implement, w},
};

/// Sentinel in `AtomicU8` indicating no baseline brightness has been observed yet.
const UNSET: u8 = u8::MAX;

/// `LPARAM` flag indicating a baseline reading (update state silently, no HUD toast).
pub const LPARAM_BASELINE: isize = 1;
/// `LPARAM` flag indicating a live brightness change (show HUD toast).
pub const LPARAM_CHANGE: isize = 0;

/// Active watcher's refresh event handle (`0` when no watcher is running) so
/// external triggers (like a native OSD show) can request an off-thread DDC read.
static ACTIVE_REFRESH: AtomicIsize = AtomicIsize::new(0);

/// Requests an off-thread DDC/CI brightness re-read if a `BrightnessWatch` is active.
/// Non-blocking and safe to call from the UI thread.
pub fn request_refresh() {
    let raw = ACTIVE_REFRESH.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: Handle is cleared in `BrightnessWatch::drop` before closing.
        unsafe {
            let _ = SetEvent(HANDLE(raw as *mut _));
        }
    }
}

/// Pure transition filter shared by WMI events and DDC/CI refreshes.
/// Returns `Some(LPARAM_BASELINE)` for the first reading, `Some(LPARAM_CHANGE)`
/// when the level actually changed, or `None` when unchanged.
#[must_use]
pub fn classify_reading(last: &AtomicU8, level: u8) -> Option<isize> {
    let clamped = level.min(100);
    let prev = last.swap(clamped, Ordering::AcqRel);
    if prev == UNSET {
        Some(LPARAM_BASELINE)
    } else if prev != clamped {
        Some(LPARAM_CHANGE)
    } else {
        None
    }
}

/// Reads the primary monitor's current brightness percentage (`0..=100`), if
/// supported via DDC/CI. Returns `None` on unsupported displays.
///
/// **Must only be called from a background thread** (I2C takes 40-200 ms).
#[must_use]
pub fn read_primary_percent() -> Option<u8> {
    read_percent_at(None)
}

/// Like [`read_primary_percent`] for the monitor that holds `at` (a screen
/// pixel); `None` means the primary one. Same rule: only off the UI thread.
#[must_use]
pub fn read_percent_at(at: Option<(i32, i32)>) -> Option<u8> {
    let point = at.map_or(POINT { x: 0, y: 0 }, |(x, y)| POINT { x, y });
    // SAFETY: Standard Win32 Dxva2 physical monitor brightness query;
    // `DestroyPhysicalMonitors` is always called when handles are acquired.
    unsafe {
        let hmon = MonitorFromPoint(point, MONITOR_DEFAULTTOPRIMARY);
        if hmon.is_invalid() {
            return None;
        }
        let mut count = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return None;
        }
        let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut monitors).is_err() {
            return None;
        }
        let mut min = 0u32;
        let mut cur = 0u32;
        let mut max = 0u32;
        let ok = GetMonitorBrightness(monitors[0].hPhysicalMonitor, &mut min, &mut cur, &mut max);
        let _ = DestroyPhysicalMonitors(&monitors);
        if ok == 0 {
            return None;
        }
        percent_in_range(min, cur, max)
    }
}

/// Converts a `(min, current, max)` DDC/CI reading into `0..=100`.
#[must_use]
pub fn percent_in_range(min: u32, current: u32, max: u32) -> Option<u8> {
    let span = max.checked_sub(min)?;
    if span == 0 {
        return None;
    }
    let clamped = current.clamp(min, max) - min;
    let pct = ((f64::from(clamped) / f64::from(span)) * 100.0).round() as u32;
    Some(pct.min(100) as u8)
}

/// Sets the primary monitor's brightness percentage (`0..=100`) via DDC/CI.
/// Returns `Some(clamped)` if the monitor accepted the value, or `None` if unsupported.
#[must_use]
pub fn set_primary_percent(percent: u8) -> Option<u8> {
    let clamped = percent.min(100);
    // SAFETY: Standard Win32 Dxva2 physical monitor brightness query & update.
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if hmon.is_invalid() {
            return None;
        }
        let mut count = 0u32;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count).is_err() || count == 0 {
            return None;
        }
        let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(hmon, &mut monitors).is_err() {
            return None;
        }
        let mut min = 0u32;
        let mut cur = 0u32;
        let mut max = 0u32;
        let mut result = None;
        if GetMonitorBrightness(monitors[0].hPhysicalMonitor, &mut min, &mut cur, &mut max) != 0
            && max >= min
        {
            let target = min + ((f64::from(max - min) * f64::from(clamped)) / 100.0).round() as u32;
            if SetMonitorBrightness(monitors[0].hPhysicalMonitor, target.clamp(min, max)) != 0 {
                result = Some(clamped);
            }
        }
        let _ = DestroyPhysicalMonitors(&monitors);
        result
    }
}

fn post_level(window: isize, message: u32, level: u8, lparam: isize) {
    // SAFETY: Posts an app message to our live UI window handle.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut _)),
            message,
            WPARAM(usize::from(level.min(100))),
            LPARAM(lparam),
        );
    }
}

fn variant_to_percent(val: &VARIANT) -> Option<u8> {
    if let Ok(v) = i32::try_from(val) {
        return u8::try_from(v).ok().map(|p| p.min(100));
    }
    if let Ok(v) = u32::try_from(val) {
        return u8::try_from(v).ok().map(|p| p.min(100));
    }
    // WMI `uint8` (`VT_UI1`): read `bVal` directly from the raw `VARIANT`.
    // SAFETY: Checking `vt == VT_UI1` before reading the matching union field.
    unsafe {
        let raw = &val.Anonymous.Anonymous;
        if raw.vt == VT_UI1 {
            return Some(raw.Anonymous.bVal.min(100));
        }
    }
    None
}

#[implement(IWbemObjectSink)]
struct BrightnessSink {
    window: isize,
    message: u32,
    last: Arc<AtomicU8>,
}

impl IWbemObjectSink_Impl for BrightnessSink_Impl {
    fn Indicate(
        &self,
        lobjectcount: i32,
        apobjarray: *const Option<IWbemClassObject>,
    ) -> WinResult<()> {
        if lobjectcount <= 0 || apobjarray.is_null() {
            return Ok(());
        }
        // SAFETY: WMI guarantees `apobjarray` has `lobjectcount` entries for the duration of the call.
        let slice = unsafe { std::slice::from_raw_parts(apobjarray, lobjectcount as usize) };
        for obj in slice.iter().flatten() {
            let mut val = VARIANT::default();
            // SAFETY: Reading the standard `Brightness` property from `WmiMonitorBrightnessEvent`.
            if unsafe { obj.Get(w!("Brightness"), 0, &mut val, None, None) }.is_ok()
                && let Some(level) = variant_to_percent(&val)
                && let Some(kind) = classify_reading(&self.last, level)
            {
                post_level(self.window, self.message, level, kind);
            }
        }
        Ok(())
    }

    fn SetStatus(
        &self,
        _lflags: i32,
        _hresult: HRESULT,
        _strparam: &BSTR,
        _pobjparam: Ref<'_, IWbemClassObject>,
    ) -> WinResult<()> {
        Ok(())
    }
}

fn connect_wmi() -> Option<IWbemServices> {
    // SAFETY: Standard WMI COM connection to `ROOT\WMI` on an MTA worker thread.
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let services = locator
            .ConnectServer(
                &BSTR::from(r"ROOT\WMI"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )
            .ok()?;
        let _ = CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );
        Some(services)
    }
}

fn read_wmi_current(services: &IWbemServices) -> Option<u8> {
    // SAFETY: Standard read-only WMI query for `WmiMonitorBrightness.CurrentBrightness`.
    unsafe {
        let enumerator = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let mut objects: [Option<IWbemClassObject>; 1] = [None];
        let mut returned = 0u32;
        let _ = enumerator.Next(WBEM_INFINITE, &mut objects, &mut returned);
        if returned == 0 {
            return None;
        }
        let obj = objects[0].as_ref()?;
        let mut val = VARIANT::default();
        obj.Get(w!("CurrentBrightness"), 0, &mut val, None, None)
            .ok()?;
        variant_to_percent(&val)
    }
}

/// Event-driven background watcher for monitor brightness (WMI push events on
/// laptops + on-demand off-thread DDC/CI refresh on desktop monitors).
pub struct BrightnessWatch {
    stop: isize,
    refresh: isize,
    thread: Option<JoinHandle<()>>,
}

impl BrightnessWatch {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Option<Self> {
        Self::start_at(window, message, None)
    }

    /// Watches the monitor that holds the screen pixel `at` (an island on an
    /// extra screen). Only the primary monitor can have a laptop panel with WMI
    /// events; any other one is read by DDC/CI, once and after each display change.
    #[must_use]
    pub fn start_at(window: isize, message: u32, at: Option<(i32, i32)>) -> Option<Self> {
        // SAFETY: Creating two Win32 events closed in `Drop`.
        let stop_handle = unsafe { CreateEventW(None, true, false, None).ok()? };
        let refresh_handle = unsafe { CreateEventW(None, false, false, None).ok()? };
        let stop_raw = stop_handle.0 as isize;
        let refresh_raw = refresh_handle.0 as isize;

        ACTIVE_REFRESH.store(refresh_raw, Ordering::Release);

        let thread = thread::Builder::new()
            .name("pixel-isla-brightness".into())
            .spawn(move || {
                watch_loop(stop_raw, refresh_raw, window, message, at);
            })
            .ok();

        let Some(thread) = thread else {
            let _ = ACTIVE_REFRESH.compare_exchange(
                refresh_raw,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            // SAFETY: Closing handles that were never handed to a thread.
            unsafe {
                let _ = CloseHandle(stop_handle);
                let _ = CloseHandle(refresh_handle);
            }
            return None;
        };

        Some(Self {
            stop: stop_raw,
            refresh: refresh_raw,
            thread: Some(thread),
        })
    }

    /// Triggers an off-thread brightness re-read (used after display changes).
    pub fn request_refresh(&self) {
        // SAFETY: `self.refresh` is valid until `Drop`.
        unsafe {
            let _ = SetEvent(HANDLE(self.refresh as *mut _));
        }
    }
}

impl Drop for BrightnessWatch {
    fn drop(&mut self) {
        let _ =
            ACTIVE_REFRESH.compare_exchange(self.refresh, 0, Ordering::AcqRel, Ordering::Acquire);
        let stop = HANDLE(self.stop as *mut _);
        let refresh = HANDLE(self.refresh as *mut _);
        // SAFETY: Signals the stop event so the background thread exits immediately.
        unsafe {
            let _ = SetEvent(stop);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // SAFETY: Handles are no longer referenced after the thread has joined.
        unsafe {
            let _ = CloseHandle(stop);
            let _ = CloseHandle(refresh);
        }
    }
}

fn watch_loop(
    stop_raw: isize,
    refresh_raw: isize,
    window: isize,
    message: u32,
    at: Option<(i32, i32)>,
) {
    // SAFETY: MTA COM initialization balanced by `CoUninitialize` before returning.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let last = Arc::new(AtomicU8::new(UNSET));

    let services = (com_ok && at.is_none()).then(connect_wmi).flatten();
    let mut active_sink: Option<IWbemObjectSink> = None;

    if let Some(ref svc) = services {
        if let Some(level) = read_wmi_current(svc)
            && let Some(kind) = classify_reading(&last, level)
        {
            post_level(window, message, level, kind);
        }
        let sink: IWbemObjectSink = BrightnessSink {
            window,
            message,
            last: Arc::clone(&last),
        }
        .into();
        // SAFETY: Async WMI event subscription; cancelled before `services` is dropped.
        let sub = unsafe {
            svc.ExecNotificationQueryAsync(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT * FROM WmiMonitorBrightnessEvent"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                &sink,
            )
        };
        if sub.is_ok() {
            active_sink = Some(sink);
        }
    }

    // If WMI didn't yield a baseline (typical desktop monitor), read DDC/CI once off-thread.
    if last.load(Ordering::Acquire) == UNSET
        && let Some(level) = read_percent_at(at)
        && let Some(kind) = classify_reading(&last, level)
    {
        post_level(window, message, level, kind);
    }

    let handles = [HANDLE(stop_raw as *mut _), HANDLE(refresh_raw as *mut _)];
    loop {
        // SAFETY: Waiting on our two live Win32 events (0 ms idle CPU).
        let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if waited == WAIT_OBJECT_0 {
            break;
        }
        let reading = services
            .as_ref()
            .and_then(read_wmi_current)
            .or_else(|| read_percent_at(at));
        if let Some(level) = reading
            && let Some(kind) = classify_reading(&last, level)
        {
            post_level(window, message, level, kind);
        }
    }

    if let (Some(svc), Some(sink)) = (&services, &active_sink) {
        // SAFETY: Cancels the async WMI notification sink before releasing COM.
        unsafe {
            let _ = svc.CancelAsyncCall(sink);
        }
    }
    drop(active_sink);
    drop(services);
    if com_ok {
        // SAFETY: Balanced with `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_in_range_normalizes_ddc_bounds() {
        assert_eq!(percent_in_range(0, 50, 100), Some(50));
        assert_eq!(percent_in_range(10, 10, 110), Some(0));
        assert_eq!(percent_in_range(10, 110, 110), Some(100));
        assert_eq!(percent_in_range(20, 45, 70), Some(50));
        assert_eq!(percent_in_range(50, 50, 50), None);
        assert_eq!(percent_in_range(100, 50, 10), None);
    }

    #[test]
    fn classify_reading_marks_first_as_baseline_and_only_changes_as_live() {
        let last = AtomicU8::new(UNSET);
        assert_eq!(classify_reading(&last, 70), Some(LPARAM_BASELINE));
        assert_eq!(classify_reading(&last, 70), None);
        assert_eq!(classify_reading(&last, 85), Some(LPARAM_CHANGE));
        assert_eq!(classify_reading(&last, 85), None);
        assert_eq!(classify_reading(&last, 150), Some(LPARAM_CHANGE));
        assert_eq!(last.load(Ordering::Acquire), 100);
    }
}
