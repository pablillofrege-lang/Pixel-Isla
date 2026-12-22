use std::mem::size_of;

mod displays;
pub use displays::{DesktopDisplay, desktop_displays, monitors_with_ids, selected_monitor};

use windows::{
    Win32::{
        Foundation::{LPARAM, POINT, RECT},
        Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL,
            MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
        },
        System::Com::CoTaskMemFree,
        System::Registry::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
            WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW},
        },
    },
    core::{BOOL, PCWSTR, w},
};

/// Returns `true` if Windows uses the light theme for the taskbar and shell.
///
/// Assumes the dark theme on read failure (the Windows 11 shell default).
#[must_use]
pub fn uses_light_theme() -> bool {
    personalize(w!("SystemUsesLightTheme")).is_some_and(|value| value != 0)
}

/// Returns `true` while Windows draws see-through surfaces: "Transparency
/// effects" is on and energy saver is off (it turns them off). Otherwise the
/// system backdrop brush stops blurring and shows up black, so glass has to
/// be drawn solid.
///
/// On Windows 10 there is no backdrop brush for desktop windows at all
/// (`DWMWA_USE_HOSTBACKDROPBRUSH` arrived with Windows 11), so it is always
/// `false` there.
#[must_use]
pub fn transparency_enabled() -> bool {
    if !is_windows_11() {
        return false;
    }
    // Missing means never changed, and the default is on.
    !energy_saver_on() && personalize(w!("EnableTransparency")) != Some(0)
}

/// `true` while energy saver (battery saver on Windows 10) is on.
#[must_use]
pub fn energy_saver_on() -> bool {
    if let Some(on) = crate::power::notified_saver_state() {
        return on;
    }
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const SAVER_ON: u8 = 1;
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid structure the call fills in.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag & SAVER_ON != 0
}

/// The input language of the window in front as two capital letters
/// ("ES", "EN"), or `None` with a single language installed: the Windows
/// taskbar only shows its language indicator when there is a choice.
#[must_use]
pub fn input_language() -> Option<String> {
    use windows::Win32::{
        Globalization::LCIDToLocaleName, UI::Input::KeyboardAndMouse::GetKeyboardLayoutList,
    };
    // SAFETY: Read-only queries; `name` is a valid buffer for the locale name.
    unsafe {
        if GetKeyboardLayoutList(None) < 2 {
            return None;
        }
        // Each thread has its own layout: the one that matters is in front.
        let language = (crate::keyboard::Context::current()?.layout as usize & 0xFFFF) as u32;
        let mut name = [0u16; 85];
        let len = usize::try_from(LCIDToLocaleName(language, Some(&mut name), 0)).ok()?;
        let tag = String::from_utf16_lossy(name.get(..len.checked_sub(1)?)?);
        let code = tag.split('-').next()?.to_uppercase();
        (!code.is_empty()).then_some(code)
    }
}

/// `true` on Windows 11 (build 22000 or later), `false` on Windows 10.
/// Read once: the version does not change while the dock runs.
#[must_use]
pub fn is_windows_11() -> bool {
    static WINDOWS_11: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WINDOWS_11.get_or_init(|| windows_build().is_none_or(|build| build >= 22000))
}

/// The Windows build number, e.g. 26100. Windows reports "10.0" for both
/// Windows 10 and 11; only the build tells them apart.
fn windows_build() -> Option<u32> {
    let mut buffer = [0u16; 16];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `buffer` and `size` describe a valid buffer for the string.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len]).parse().ok()
}

/// A DWORD from the user's personalization settings.
/// The accent color chosen in Settings → Personalization → Colors, as
/// red, green and blue.
#[must_use]
pub fn accent_color() -> Option<[u8; 3]> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    // Stored as 0xAABBGGRR.
    let [r, g, b, _] = value.to_le_bytes();
    Some([r, g, b])
}

/// The «Text size» of Windows (Settings → Accessibility) in percent, 100..=225.
/// 100 when it was never changed.
#[must_use]
pub fn text_scale_percent() -> u32 {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Accessibility"),
            w!("TextScaleFactor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    if read.is_ok() {
        value.clamp(100, 225)
    } else {
        100
    }
}

fn personalize(name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    }
    .is_ok()
    .then_some(value)
}

/// Monitor bounds, work area, and scale in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    /// Full-screen bounds.
    pub screen: RECT,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
    /// 1.0 = 96 DPI (100%).
    pub scale: f32,
}

/// Primary monitor. `None` only if Windows cannot describe it.
#[must_use]
pub fn primary_monitor() -> Option<Monitor> {
    // SAFETY: The origin is on the primary monitor in virtual screen coordinates.
    monitor_info(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
}

/// The monitor containing a screen point, with no fallback for gaps or disconnected displays.
#[must_use]
pub fn monitor_at(point: POINT) -> Option<Monitor> {
    // SAFETY: Read-only monitor lookup.
    monitor_info(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) })
}

/// Physical bounds of the connected displays, including negative coordinates.
#[must_use]
pub fn monitor_rects() -> Vec<RECT> {
    unsafe extern "system" fn append(_: HMONITOR, _: HDC, rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: EnumDisplayMonitors runs synchronously and supplies the
        // current monitor bounds. The caller owns the vector for that call.
        unsafe {
            (&mut *(data.0 as *mut Vec<RECT>)).push(*rect);
        }
        BOOL(1)
    }
    let mut screens = Vec::new();
    // SAFETY: The callback's vector lives through the synchronous enumeration.
    if unsafe {
        !EnumDisplayMonitors(
            None,
            None,
            Some(append),
            LPARAM((&raw mut screens) as isize),
        )
        .as_bool()
    } {
        screens.clear();
    }
    screens
}

fn monitor_info(handle: HMONITOR) -> Option<Monitor> {
    // SAFETY: Read-only queries using correctly sized structures.
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(handle, &mut info).as_bool() {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        // Fall back to 96 DPI.
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        Some(Monitor {
            screen: info.rcMonitor,
            work_left: info.rcWork.left,
            work_top: info.rcWork.top,
            work_right: info.rcWork.right,
            work_bottom: info.rcWork.bottom,
            scale: dpi_x as f32 / 96.0,
        })
    }
}

/// Path to the user's Downloads folder, which may be on another drive.
#[must_use]
pub fn downloads_folder() -> Option<String> {
    // SAFETY: The returned string is copied and freed with the allocator that created it.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        path
    }
}

fn find_dynamic_tz(
    windows_tz_key: &str,
) -> Option<windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION> {
    use windows::Win32::System::Time::{
        DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation,
    };
    let target = windows_tz_key.trim();
    if target.is_empty() {
        return None;
    }
    // SAFETY: Read-only Win32 time zone enumeration.
    unsafe {
        let mut idx = 0u32;
        loop {
            let mut dtzi = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if EnumDynamicTimeZoneInformation(idx, &mut dtzi) != 0 {
                return None;
            }
            let end = dtzi
                .TimeZoneKeyName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dtzi.TimeZoneKeyName.len());
            let name = String::from_utf16_lossy(&dtzi.TimeZoneKeyName[..end]);
            if name.eq_ignore_ascii_case(target) {
                return Some(dtzi);
            }
            idx += 1;
        }
    }
}

/// Formats the current wall-clock time in a Windows Time Zone (e.g.
/// `"Eastern Standard Time"`, `"Romance Standard Time"`) with full Windows DST rules.
#[must_use]
pub fn city_time_hhmm(windows_tz_key: &str, hour_12: bool) -> Option<String> {
    use windows::Win32::{
        Foundation::SYSTEMTIME,
        System::{SystemInformation::GetSystemTime, Time::SystemTimeToTzSpecificLocalTimeEx},
    };
    let dtzi = find_dynamic_tz(windows_tz_key)?;
    // SAFETY: Read-only Win32 UTC time query and UTC-to-TZ conversion.
    unsafe {
        let utc = GetSystemTime();
        let mut local = SYSTEMTIME::default();
        if SystemTimeToTzSpecificLocalTimeEx(Some(&dtzi), &utc, &mut local).is_ok() {
            return Some(format_hhmm(local.wHour, local.wMinute, hour_12));
        }
    }
    None
}

type UcalGetWindowsTzFn = unsafe extern "C" fn(
    id: *const u16,
    len: i32,
    winid: *mut u16,
    winid_capacity: i32,
    status: *mut i32,
) -> i32;

/// Maps an IANA time zone identifier to a Windows Time Zone key via Windows'
/// built-in `icu.dll` (`ucal_getWindowsTimeZoneID`, Windows 10 1903+).
/// Returns `None` if `icu.dll` is unavailable or does not recognize `iana`.
fn icu_iana_to_windows_tz(iana: &str) -> Option<String> {
    use std::sync::OnceLock;
    use windows::{
        Win32::System::LibraryLoader::{
            GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        },
        core::{s, w},
    };

    static FN_PTR: OnceLock<Option<UcalGetWindowsTzFn>> = OnceLock::new();
    let func = (*FN_PTR.get_or_init(|| {
        // SAFETY: Loads `icu.dll` (from System32 only) once for process lifetime and resolves
        // `ucal_getWindowsTimeZoneID` with its documented C ABI signature.
        unsafe {
            let module = LoadLibraryExW(w!("icu.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let proc = GetProcAddress(module, s!("ucal_getWindowsTimeZoneID"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                UcalGetWindowsTzFn,
            >(proc))
        }
    }))?;

    let utf16: Vec<u16> = iana.encode_utf16().collect();
    let len = i32::try_from(utf16.len()).ok()?;
    if len == 0 {
        return None;
    }
    let mut out = [0u16; 128];
    let mut status: i32 = 0;
    // SAFETY: `utf16` and `out` are valid buffers for the call.
    let written = unsafe {
        func(
            utf16.as_ptr(),
            len,
            out.as_mut_ptr(),
            out.len() as i32,
            &mut status,
        )
    };
    if status > 0 || written <= 0 {
        return None;
    }
    let written = usize::try_from(written).ok()?.min(out.len());
    let name = String::from_utf16_lossy(&out[..written]);
    (!name.is_empty()).then_some(name)
}

enum CachedTz {
    Utc,
    Windows(Box<windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION>),
}

fn resolve_tz_uncached(raw: &str) -> Option<CachedTz> {
    use pixel_core::island::widgets::{canonical_iana_tzid, ics_tzid_to_windows_tz};

    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let canonical = canonical_iana_tzid(trimmed);
    if matches!(
        canonical.to_ascii_lowercase().as_str(),
        "utc" | "gmt" | "etc/utc" | "etc/gmt" | "etc/uct" | "z"
    ) {
        return Some(CachedTz::Utc);
    }
    if let Some(win_key) = icu_iana_to_windows_tz(canonical)
        && let Some(dtzi) = find_dynamic_tz(&win_key)
    {
        return Some(CachedTz::Windows(Box::new(dtzi)));
    }
    if let Some(win_key) = ics_tzid_to_windows_tz(trimmed) {
        if win_key.eq_ignore_ascii_case("UTC") {
            return Some(CachedTz::Utc);
        }
        if let Some(dtzi) = find_dynamic_tz(win_key) {
            return Some(CachedTz::Windows(Box::new(dtzi)));
        }
    }
    find_dynamic_tz(trimmed).map(|dtzi| CachedTz::Windows(Box::new(dtzi)))
}

fn convert_civil_with_cached_tz(
    dt: pixel_core::island::widgets::CivilDateTime,
    tz: Option<&CachedTz>,
) -> Option<u64> {
    use pixel_core::island::widgets::{CivilDateTime, civil_utc_unix};
    use windows::Win32::{Foundation::SYSTEMTIME, System::Time::TzSpecificLocalTimeToSystemTimeEx};

    if dt.year < 1601 || dt.year > 30_827 || dt.hour > 23 || dt.minute > 59 || dt.second > 60 {
        return None;
    }
    let dtzi = match tz {
        Some(CachedTz::Utc) => return civil_utc_unix(dt),
        Some(CachedTz::Windows(dtzi)) => Some(dtzi.as_ref()),
        None => None,
    };
    let local = SYSTEMTIME {
        wYear: u16::try_from(dt.year).ok()?,
        wMonth: u16::try_from(dt.month).ok()?,
        wDay: u16::try_from(dt.day).ok()?,
        wHour: u16::try_from(dt.hour).ok()?,
        wMinute: u16::try_from(dt.minute).ok()?,
        wSecond: u16::try_from(dt.second.min(59)).ok()?,
        ..Default::default()
    };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: Read-only Win32 local-to-UTC conversion using Windows dynamic TZ data.
    unsafe {
        TzSpecificLocalTimeToSystemTimeEx(dtzi.map(|d| d as *const _), &local, &mut utc).ok()?;
    }
    civil_utc_unix(CivilDateTime {
        year: i64::from(utc.wYear),
        month: u32::from(utc.wMonth),
        day: u32::from(utc.wDay),
        hour: u32::from(utc.wHour),
        minute: u32::from(utc.wMinute),
        second: u32::from(utc.wSecond),
    })
}

/// Per-calendar-read `TZID` cache. Each distinct `TZID` (including unrecognized
/// ones) is resolved against Windows at most once per instance.
#[derive(Default)]
pub struct TzCache {
    zones: std::collections::HashMap<String, Option<CachedTz>>,
    #[cfg(test)]
    windows_lookups: usize,
}

impl TzCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn civil_to_unix(
        &mut self,
        dt: pixel_core::island::widgets::CivilDateTime,
        tzid: Option<&str>,
    ) -> Option<u64> {
        let Some(raw) = tzid else {
            return convert_civil_with_cached_tz(dt, None);
        };
        let key = raw.trim().trim_matches('"');
        if !self.zones.contains_key(key) {
            #[cfg(test)]
            {
                self.windows_lookups += 1;
            }
            let value = resolve_tz_uncached(key);
            self.zones.insert(key.to_owned(), value);
        }
        let resolved = self.zones.get(key).and_then(Option::as_ref)?;
        convert_civil_with_cached_tz(dt, Some(resolved))
    }

    #[cfg(test)]
    #[must_use]
    pub fn windows_lookups(&self) -> usize {
        self.windows_lookups
    }
}

/// Converts a wall-clock civil date/time in `tzid` (IANA name, Windows TZ key,
/// or `None` for the PC's local time zone) to Unix UTC seconds, respecting DST
/// rules for that exact date. Returns `None` if `tzid` is `Some(...)` and not
/// recognized by Windows.
#[must_use]
pub fn tz_civil_to_unix(
    dt: pixel_core::island::widgets::CivilDateTime,
    tzid: Option<&str>,
) -> Option<u64> {
    let cached = match tzid {
        Some(raw) => Some(resolve_tz_uncached(raw)?),
        None => None,
    };
    convert_civil_with_cached_tz(dt, cached.as_ref())
}

/// Returns the local `(weekday_mon0, month, day)` (`0` = Monday .. `6` = Sunday,
/// `month` in `1..=12`, `day` in `1..=31`) for a Unix UTC timestamp.
#[must_use]
pub fn unix_to_local_date(unix_secs: u64) -> Option<(usize, u32, u32)> {
    use pixel_core::island::widgets::{civil_from_days, weekday_mon0};
    use windows::Win32::{Foundation::SYSTEMTIME, System::Time::SystemTimeToTzSpecificLocalTimeEx};
    let days = (unix_secs / 86_400) as i64;
    let rem = (unix_secs % 86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let utc = SYSTEMTIME {
        wYear: u16::try_from(year).ok()?,
        wMonth: u16::try_from(month).ok()?,
        wDay: u16::try_from(day).ok()?,
        wHour: (rem / 3600) as u16,
        wMinute: ((rem % 3600) / 60) as u16,
        wSecond: (rem % 60) as u16,
        ..Default::default()
    };
    let mut local = SYSTEMTIME::default();
    // SAFETY: Read-only Win32 UTC-to-local conversion using the PC's current time zone.
    unsafe {
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
    }
    let m = u32::from(local.wMonth);
    let d = u32::from(local.wDay);
    let wd = weekday_mon0(i64::from(local.wYear), m, d) as usize;
    Some((wd, m, d))
}

/// Returns the local weekday (`0` = Monday .. `6` = Sunday) for a Unix UTC timestamp.
#[must_use]
pub fn unix_to_local_weekday_mon0(unix_secs: u64) -> Option<usize> {
    unix_to_local_date(unix_secs).map(|(wd, _, _)| wd)
}

/// Formats `(hour, minute)` in 24h or 12h AM/PM notation.
#[must_use]
pub fn format_hhmm(hour: u16, minute: u16, hour_12: bool) -> String {
    if hour_12 {
        let (h, suffix) = match hour % 24 {
            0 => (12, "AM"),
            1..=11 => (hour % 24, "AM"),
            12 => (12, "PM"),
            h => (h - 12, "PM"),
        };
        format!("{h}:{minute:02} {suffix}")
    } else {
        format!("{:02}:{:02}", hour % 24, minute % 60)
    }
}

/// Sends a single real ICMP Echo request to an IPv4 address or hostname and
/// returns the round-trip time in milliseconds, or `None` on failure/timeout.
/// Always call from a background thread (never on the UI thread).
#[must_use]
pub fn icmp_ping_ms(host: &str, timeout_ms: u32) -> Option<u32> {
    use std::net::{IpAddr, ToSocketAddrs};
    use windows::Win32::NetworkManagement::IpHelper::{
        ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
    };

    let clean = host
        .trim()
        .strip_prefix("https://")
        .or_else(|| host.trim().strip_prefix("http://"))
        .unwrap_or(host.trim())
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    if clean.is_empty() {
        return None;
    }
    let ipv4 = if let Ok(addr) = clean.parse::<std::net::Ipv4Addr>() {
        addr
    } else {
        (clean, 80)
            .to_socket_addrs()
            .ok()?
            .find_map(|sa| match sa.ip() {
                IpAddr::V4(v4) => Some(v4),
                IpAddr::V6(_) => None,
            })?
    };
    let dest_u32 = u32::from_ne_bytes(ipv4.octets());
    let payload = b"pixel-isla-ping";
    let mut reply_buf = vec![0u8; size_of::<ICMP_ECHO_REPLY>() + payload.len() + 32];
    // SAFETY: Standard Win32 IcmpSendEcho with properly sized reply buffer.
    unsafe {
        let handle = IcmpCreateFile().ok()?;
        let count = IcmpSendEcho(
            handle,
            dest_u32,
            payload.as_ptr().cast(),
            payload.len() as u16,
            None,
            reply_buf.as_mut_ptr().cast(),
            reply_buf.len() as u32,
            timeout_ms.clamp(200, 5000),
        );
        let _ = IcmpCloseHandle(handle);
        if count == 0 {
            return None;
        }
        let reply = &*(reply_buf.as_ptr().cast::<ICMP_ECHO_REPLY>());
        if reply.Status == 0 {
            Some(reply.RoundTripTime)
        } else {
            None
        }
    }
}

/// The languages Pixel Isla's text comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiLanguage {
    Spanish,
    English,
    French,
    Chinese,
    Hindi,
    Arabic,
    Bengali,
    Portuguese,
}

/// The Windows display language, or English when Pixel Isla has no text in it.
#[must_use]
pub fn ui_language() -> UiLanguage {
    // SAFETY: Read-only query.
    let language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    ui_language_from_id(language)
}

fn ui_language_from_id(language: u16) -> UiLanguage {
    // PRIMARYLANGID: regional variants share the low ten bits.
    match language & 0x3FF {
        0x0A => UiLanguage::Spanish,
        0x0C => UiLanguage::French,
        0x04 => UiLanguage::Chinese,
        0x39 => UiLanguage::Hindi,
        0x01 => UiLanguage::Arabic,
        0x45 => UiLanguage::Bengali,
        0x16 => UiLanguage::Portuguese,
        _ => UiLanguage::English,
    }
}

/// `false` if the user turned off "Animation effects" in Windows settings.
#[must_use]
pub fn animations_enabled() -> bool {
    let mut enabled = BOOL::from(true);
    // SAFETY: `enabled` is a valid BOOL the call writes to.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            Default::default(),
        );
    }
    enabled.as_bool()
}

/// Enables or disables the DWM transitions (minimize, maximize, close
/// animations) of one window. It works across processes.
pub fn set_window_transitions(hwnd: isize, enabled: bool) {
    let disabled = BOOL::from(!enabled);
    // SAFETY: The value outlives the call; a window that has closed makes it fail harmlessly.
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            windows::Win32::Foundation::HWND(hwnd as *mut _),
            windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const disabled).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    /// 0..=100.
    pub percent: u8,
    pub charging: bool,
    pub saver: bool,
}

/// Battery state, or `None` on a computer without a battery.
#[must_use]
pub fn battery() -> Option<Battery> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid structure the call fills in.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    let saver = energy_saver_on();
    (status.BatteryFlag & NO_BATTERY == 0
        && status.BatteryFlag != UNKNOWN
        && status.BatteryLifePercent <= 100)
        .then_some(Battery {
            percent: status.BatteryLifePercent,
            charging: status.ACLineStatus == 1,
            saver,
        })
}

/// Current date with weekday, day and month in the user's language.
pub fn date_text() -> String {
    format_date(windows::core::PCWSTR::null(), None, w!("ddd d MMM"))
}

/// Current date in the Windows short date format for the user's locale
/// (e.g. `21/12/2026` in es-ES or `12/21/2026` in en-US), matching the
/// native taskbar clock.
#[must_use]
pub fn short_date_text() -> String {
    short_date_for(PCWSTR::null(), None)
}

/// Day and short month in the user's language («22 dic»), for the narrow clock of a
/// bar at one side of the screen.
#[must_use]
pub fn day_month_text() -> String {
    format_date(PCWSTR::null(), None, w!("d MMM"))
        .trim_end_matches('.')
        .to_owned()
}

fn short_date_for(locale: PCWSTR, when: Option<&windows::Win32::Foundation::SYSTEMTIME>) -> String {
    use windows::Win32::Globalization::{DATE_SHORTDATE, GetDateFormatEx};
    let mut date = [0u16; 64];
    // SAFETY: Buffer lives through the synchronous Windows API call.
    let len = unsafe {
        GetDateFormatEx(
            locale,
            DATE_SHORTDATE,
            when.map(std::ptr::from_ref),
            PCWSTR::null(),
            Some(&mut date),
            None,
        )
    };
    String::from_utf16_lossy(&date[..(len - 1).max(0) as usize])
}

/// Long date without the year, in Pixel Isla's selected desktop clock language.
pub fn long_date_text(date: &windows::Win32::Foundation::SYSTEMTIME, spanish: bool) -> String {
    let (locale, pattern) = if spanish {
        (w!("es-ES"), w!("dddd, d 'de' MMMM"))
    } else {
        (w!("en-US"), w!("dddd, MMMM d"))
    };
    format_date(locale, Some(date), pattern)
}

/// Full long date including weekday and year in `lang`, e.g.
/// "viernes, 18 de diciembre de 2026" (Spanish) or "Friday, December 18, 2026" (English).
#[must_use]
pub fn long_date_with_year(lang: UiLanguage) -> String {
    use windows::Win32::Globalization::{DATE_LONGDATE, GetDateFormatEx};
    let (locale, pattern): (PCWSTR, Option<PCWSTR>) = match lang {
        UiLanguage::Spanish => (w!("es-ES"), Some(w!("dddd, d 'de' MMMM 'de' yyyy"))),
        UiLanguage::English => (w!("en-US"), Some(w!("dddd, MMMM d, yyyy"))),
        UiLanguage::French => (w!("fr-FR"), Some(w!("dddd d MMMM yyyy"))),
        UiLanguage::Portuguese => (w!("pt-PT"), Some(w!("dddd, d 'de' MMMM 'de' yyyy"))),
        UiLanguage::Chinese => (w!("zh-CN"), None),
        UiLanguage::Hindi => (w!("hi-IN"), None),
        UiLanguage::Arabic => (w!("ar-SA"), None),
        UiLanguage::Bengali => (w!("bn-BD"), None),
    };
    if let Some(pat) = pattern {
        return format_date(locale, None, pat);
    }
    let mut date = [0u16; 96];
    // SAFETY: Buffer lives through the synchronous Windows API call.
    let len = unsafe {
        GetDateFormatEx(
            locale,
            DATE_LONGDATE,
            None,
            PCWSTR::null(),
            Some(&mut date),
            None,
        )
    };
    String::from_utf16_lossy(&date[..(len - 1).max(0) as usize])
}

fn format_date(
    locale: windows::core::PCWSTR,
    when: Option<&windows::Win32::Foundation::SYSTEMTIME>,
    pattern: windows::core::PCWSTR,
) -> String {
    use windows::Win32::Globalization::GetDateFormatEx;
    let mut date = [0u16; 64];
    // SAFETY: The buffer lives for the call. The returned length includes the terminator.
    let len = unsafe {
        GetDateFormatEx(
            locale,
            Default::default(),
            when.map(std::ptr::from_ref),
            pattern,
            Some(&mut date),
            None,
        )
    };
    String::from_utf16_lossy(&date[..(len - 1).max(0) as usize])
}

fn format_time(format: windows::core::PCWSTR) -> String {
    use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
    let mut time = [0u16; 32];
    let flags = if format.is_null() {
        TIME_NOSECONDS
    } else {
        Default::default()
    };
    // SAFETY: The buffer and any explicit format live for the call.
    let len = unsafe { GetTimeFormatEx(None, flags, None, format, Some(&mut time)) };
    String::from_utf16_lossy(&time[..(len - 1).max(0) as usize])
}

/// Returns `true` when Windows is configured for a 12-hour clock (`LOCALE_ITIME == "0"`).
#[must_use]
pub fn uses_12h_clock() -> bool {
    uses_12h_clock_for(PCWSTR::null())
}

fn uses_12h_clock_for(locale: PCWSTR) -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_ITIME};
    let mut mode = [0u16; 2];
    // SAFETY: The buffer lives for the call and fits the one-digit setting and terminator.
    let len = unsafe { GetLocaleInfoEx(locale, LOCALE_ITIME, Some(&mut mode)) };
    len == 2 && mode[0] == u16::from(b'0')
}

/// Regional time, optionally padded to HH:mm when Windows uses a 24-hour clock.
pub fn time_text(pad_24_hour: bool) -> String {
    if !pad_24_hour {
        return format_time(windows::core::PCWSTR::null());
    }
    format_time(if !uses_12h_clock() {
        w!("HH':'mm")
    } else {
        windows::core::PCWSTR::null()
    })
}

/// Current date and time in the regional format of the user, e.g. "vie 13 nov  19:42".
#[must_use]
pub fn clock_text() -> String {
    format!("{}  {}", date_text(), time_text(false))
}

#[cfg(test)]
mod language_tests {
    use super::{
        UiLanguage, short_date_for, short_date_text, ui_language_from_id, uses_12h_clock_for,
    };
    use windows::{Win32::Foundation::SYSTEMTIME, core::w};

    #[test]
    fn windows_clock_12h_reads_locale_itime() {
        assert!(uses_12h_clock_for(w!("en-US")));
        assert!(!uses_12h_clock_for(w!("es-ES")));
    }

    #[test]
    fn short_date_uses_windows_short_date_format() {
        let sample = SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 21,
            ..Default::default()
        };
        assert_eq!(short_date_for(w!("es-ES"), Some(&sample)), "21/12/2026");
        assert_eq!(short_date_for(w!("en-US"), Some(&sample)), "12/21/2026");
        assert!(!short_date_text().is_empty());
    }

    #[test]
    fn windows_display_languages_include_regional_variants() {
        for (id, expected) in [
            (0x0409, UiLanguage::English),
            (0x080A, UiLanguage::Spanish),
            (0x0C0C, UiLanguage::French),
            (0x0804, UiLanguage::Chinese),
            (0x1004, UiLanguage::Chinese),
            (0x0439, UiLanguage::Hindi),
            (0x0401, UiLanguage::Arabic),
            (0x0C01, UiLanguage::Arabic),
            (0x0445, UiLanguage::Bengali),
            (0x0845, UiLanguage::Bengali),
            (0x0416, UiLanguage::Portuguese),
            (0x0816, UiLanguage::Portuguese),
            (0x0407, UiLanguage::English),
        ] {
            assert_eq!(ui_language_from_id(id), expected, "LANGID {id:04x}");
        }
    }

    #[test]
    fn windows_tz_conversion_respects_madrid_dst_utc_and_unknown() {
        use pixel_core::island::widgets::{CivilDateTime, civil_utc_unix};

        let winter = CivilDateTime {
            year: 2026,
            month: 1,
            day: 15,
            hour: 10,
            minute: 0,
            second: 0,
        };
        let summer = CivilDateTime {
            year: 2026,
            month: 7,
            day: 15,
            hour: 10,
            minute: 0,
            second: 0,
        };
        let Some(winter_utc) = civil_utc_unix(winter) else {
            panic!("valid winter UTC");
        };
        let Some(summer_utc) = civil_utc_unix(summer) else {
            panic!("valid summer UTC");
        };

        // Europe/Madrid winter (CET = UTC+1) -> 10:00 Madrid == 09:00 UTC.
        assert_eq!(
            super::tz_civil_to_unix(winter, Some("Europe/Madrid")),
            Some(winter_utc - 3600)
        );
        // Europe/Madrid summer (CEST = UTC+2) -> 10:00 Madrid == 08:00 UTC.
        assert_eq!(
            super::tz_civil_to_unix(summer, Some("Europe/Madrid")),
            Some(summer_utc - 7200)
        );
        // Windows TZ name directly.
        assert_eq!(
            super::tz_civil_to_unix(summer, Some("Romance Standard Time")),
            Some(summer_utc - 7200)
        );
        // UTC.
        assert_eq!(
            super::tz_civil_to_unix(winter, Some("UTC")),
            Some(winter_utc)
        );
        // Unknown time zone returns None (caller must not show fake local time).
        assert_eq!(super::tz_civil_to_unix(winter, Some("Mars/Olympus")), None);

        // Zones previously missing from the static table resolve via icu.dll on Windows 10 1903+.
        // Asia/Dhaka is UTC+6 year-round: 10:00 Dhaka == 04:00 UTC.
        assert_eq!(
            super::tz_civil_to_unix(winter, Some("Asia/Dhaka")),
            Some(winter_utc - 6 * 3600)
        );
        // Asia/Karachi is UTC+5 year-round: 10:00 Karachi == 05:00 UTC.
        assert_eq!(
            super::tz_civil_to_unix(winter, Some("Asia/Karachi")),
            Some(winter_utc - 5 * 3600)
        );
        // Australia/Brisbane is UTC+10 year-round: 10:00 Brisbane == 00:00 UTC.
        assert_eq!(
            super::tz_civil_to_unix(winter, Some("Australia/Brisbane")),
            Some(winter_utc - 10 * 3600)
        );
        for zone in ["Africa/Casablanca", "America/Halifax", "Europe/Belgrade"] {
            assert!(
                super::tz_civil_to_unix(winter, Some(zone)).is_some(),
                "expected Windows/ICU to resolve {zone}"
            );
        }
    }

    #[test]
    fn tz_cache_resolves_each_zone_once_across_many_events_including_unknowns() {
        use pixel_core::island::widgets::{CivilDateTime, civil_utc_unix, parse_ics_with_tz};

        let mut ics = String::from("BEGIN:VCALENDAR\r\n");
        for i in 0..100 {
            ics.push_str("BEGIN:VEVENT\r\n");
            ics.push_str(&format!("SUMMARY:Madrid {i}\r\n"));
            ics.push_str("DTSTART;TZID=Europe/Madrid:20260115T100000\r\n");
            ics.push_str("DTEND;TZID=Europe/Madrid:20260115T110000\r\n");
            ics.push_str("END:VEVENT\r\n");

            ics.push_str("BEGIN:VEVENT\r\n");
            ics.push_str(&format!("SUMMARY:Dhaka {i}\r\n"));
            ics.push_str("DTSTART;TZID=Asia/Dhaka:20260115T100000\r\n");
            ics.push_str("DTEND;TZID=Asia/Dhaka:20260115T110000\r\n");
            ics.push_str("END:VEVENT\r\n");

            ics.push_str("BEGIN:VEVENT\r\n");
            ics.push_str(&format!("SUMMARY:Unknown {i}\r\n"));
            ics.push_str("DTSTART;TZID=Mars/Olympus:20260115T100000\r\n");
            ics.push_str("DTEND;TZID=Mars/Olympus:20260115T110000\r\n");
            ics.push_str("END:VEVENT\r\n");
        }
        ics.push_str("END:VCALENDAR\r\n");

        let mut cache = super::TzCache::new();
        let events = parse_ics_with_tz(&ics, |dt, tz| cache.civil_to_unix(dt, tz));

        // 300 events * 2 timestamps = 600 conversions, but only 3 distinct TZIDs!
        assert_eq!(cache.windows_lookups(), 3);
        // 100 Madrid + 100 Dhaka; the 100 Mars/Olympus events are dropped (no fake local time).
        assert_eq!(events.len(), 200);
        let expected_dhaka = civil_utc_unix(CivilDateTime {
            year: 2026,
            month: 1,
            day: 15,
            hour: 4,
            minute: 0,
            second: 0,
        });
        assert!(
            events
                .iter()
                .filter(|e| e.summary.starts_with("Dhaka "))
                .all(|e| Some(e.start_unix) == expected_dhaka)
        );
    }
}
