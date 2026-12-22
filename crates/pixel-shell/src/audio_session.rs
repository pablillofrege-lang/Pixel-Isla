//! Per-session audio volume control for the active media player.

use std::path::Path;
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS},
        Media::Audio::{
            IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
            MMDeviceEnumerator, eConsole, eRender,
        },
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    },
    core::{Interface, PWSTR},
};

/// The name without its `.exe`, when it has one.
fn exe_stem(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(4)?;
    name.get(at..)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(".exe"))
        .then(|| name.get(..at))
        .flatten()
}

#[must_use]
pub fn matches(source_app: &str, exe_name: &str, process_app_id: Option<&str>) -> bool {
    if source_app.is_empty() {
        return false;
    }
    let app_id = process_app_id.filter(|id| !id.is_empty());
    if app_id.is_some_and(|id| id.eq_ignore_ascii_case(source_app)) {
        return true;
    }
    // Two packaged apps with different ids are different apps, whatever their
    // executables are called.
    if app_id.is_some() && source_app.contains('!') {
        return false;
    }
    let exe = Path::new(exe_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(exe_name);
    if exe.is_empty() {
        return false;
    }
    if exe_stem(source_app).is_some() && source_app.eq_ignore_ascii_case(exe) {
        return true;
    }
    let stem = exe_stem(exe).unwrap_or(exe);
    if stem.is_empty() {
        return false;
    }
    if source_app.eq_ignore_ascii_case(stem) {
        return true;
    }
    if let Some((_, app_part)) = source_app.rsplit_once('!')
        && !app_part.is_empty()
        // Most packages use this id: it says nothing about which app it is.
        && !app_part.eq_ignore_ascii_case("App")
        && app_part.eq_ignore_ascii_case(stem)
    {
        return true;
    }
    false
}

fn process_identity(pid: u32) -> Option<(String, Option<String>)> {
    if pid == 0 {
        return None;
    }
    // SAFETY: The handle is closed before returning; both buffers live for the calls.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path_buf = [0u16; 1024];
        let mut path_len = path_buf.len() as u32;
        let exe = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path_buf.as_mut_ptr()),
            &mut path_len,
        )
        .ok()
        .map(|()| String::from_utf16_lossy(path_buf.get(..path_len as usize).unwrap_or_default()));

        let mut aumid_buf = [0u16; 256];
        let mut aumid_len = aumid_buf.len() as u32;
        let app_id = if GetApplicationUserModelId(
            process,
            &mut aumid_len,
            Some(PWSTR(aumid_buf.as_mut_ptr())),
        ) == ERROR_SUCCESS
            && aumid_len > 1
        {
            Some(String::from_utf16_lossy(
                aumid_buf
                    .get(..(aumid_len - 1) as usize)
                    .unwrap_or_default(),
            ))
        } else {
            None
        };

        let _ = CloseHandle(process);
        Some((exe.unwrap_or_default(), app_id))
    }
}

fn matching_sessions(source_app: &str) -> Vec<ISimpleAudioVolume> {
    if source_app.is_empty() {
        return Vec::new();
    }
    // SAFETY: Called on a COM-initialized thread; all COM objects are managed by RAII.
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return Vec::new();
        };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return Vec::new();
        };
        let Ok(sessions) = manager.GetSessionEnumerator() else {
            return Vec::new();
        };
        let Ok(count) = sessions.GetCount() else {
            return Vec::new();
        };

        let mut found = Vec::new();
        for i in 0..count {
            let Ok(control) = sessions.GetSession(i) else {
                continue;
            };
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(pid) = control2.GetProcessId() else {
                continue;
            };
            let Some((exe, app_id)) = process_identity(pid) else {
                continue;
            };
            if matches(source_app, &exe, app_id.as_deref())
                && let Ok(volume) = control.cast::<ISimpleAudioVolume>()
            {
                found.push(volume);
            }
        }
        found
    }
}

#[must_use]
pub fn volume(source_app: &str) -> Option<u8> {
    let sessions = matching_sessions(source_app);
    for session in sessions {
        // SAFETY: Read-only query on a live COM object.
        if let Ok(level) = unsafe { session.GetMasterVolume() } {
            return Some((level.clamp(0.0, 1.0) * 100.0).round() as u8);
        }
    }
    None
}

#[must_use]
pub fn set_volume(source_app: &str, percent: u8) -> bool {
    let sessions = matching_sessions(source_app);
    if sessions.is_empty() {
        return false;
    }
    let scalar = f32::from(percent.min(100)) / 100.0;
    let mut updated = false;
    for session in sessions {
        // SAFETY: Live COM object on its apartment; event context is optional.
        unsafe {
            if session.SetMasterVolume(scalar, std::ptr::null()).is_ok() {
                if percent > 0 && session.GetMute().is_ok_and(|muted| muted.as_bool()) {
                    let _ = session.SetMute(false, std::ptr::null());
                }
                updated = true;
            }
        }
    }
    updated
}

/// Toggles mute on matching audio sessions via `ISimpleAudioVolume::SetMute`,
/// preserving the user's volume level across restarts. Returns the new mute state.
#[must_use]
pub fn toggle_mute(source_app: &str) -> Option<bool> {
    let sessions = matching_sessions(source_app);
    if sessions.is_empty() {
        return None;
    }
    // SAFETY: Live COM objects on the apartment.
    unsafe {
        let was_muted = sessions
            .iter()
            .any(|s| s.GetMute().is_ok_and(|m| m.as_bool()));
        let next = !was_muted;
        let mut any_ok = false;
        for s in &sessions {
            if s.SetMute(next, std::ptr::null()).is_ok() {
                any_ok = true;
            }
        }
        any_ok.then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_packaged_app_never_matches() {
        let source = "Contoso.Player_abc!App";
        assert!(matches(source, "App.exe", Some(source)));
        assert!(!matches(source, "App.exe", Some("Other.Tool_xyz!App")));
        assert!(!matches(source, "App.exe", None));
        assert!(!matches("", "App.exe", None));
    }

    #[test]
    fn a_player_is_matched_by_its_app_id_or_its_executable() {
        assert!(matches("Spotify.exe", "Spotify.exe", None));
        assert!(matches("Chrome", "chrome.exe", None));
        assert!(matches(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "Spotify.exe",
            None
        ));
        assert!(matches(
            "Contoso.Player_abc!App",
            "host.exe",
            Some("contoso.player_abc!app")
        ));
        assert!(!matches("308046B0AF4A39CB", "firefox.exe", None));
        assert!(!matches("", "x.exe", None));
    }
}
