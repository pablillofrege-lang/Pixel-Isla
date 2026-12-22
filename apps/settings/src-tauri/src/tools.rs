//! Helpers of the Settings window that are not plain preferences: file
//! pickers, saved profiles, whole-settings backups, the problem report, the
//! resource meter and a few checks of the PC.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Instant,
};

use pixel_shell::folder::{Choose, choose};
use serde::Serialize;
use serde_json::{Map, Value};
use windows::Win32::{
    Foundation::{CloseHandle, FILETIME},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        },
        SystemInformation::{GetSystemInfo, SYSTEM_INFO},
        Threading::{
            GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Runs a PowerShell script without a window and returns what it prints.
fn powershell(script: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    // Windows PowerShell prints in the console's old code page unless told
    // otherwise, which breaks every path with an accent or an ñ.
    let script = format!("[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); {script}");
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Escapes a value for a single-quoted PowerShell string.
fn ps_quote(value: &str) -> String {
    value.replace('\'', "''")
}

/// The windows file filter of a kind of file.
fn filter_for(kind: &str) -> &'static str {
    match kind {
        "video" => {
            "Vídeo (*.mp4;*.mov;*.mkv;*.webm;*.wmv;*.avi)|*.mp4;*.mov;*.mkv;*.webm;*.wmv;*.avi"
        }
        "app" => {
            "Programas y accesos (*.exe;*.lnk;*.bat;*.cmd)|*.exe;*.lnk;*.bat;*.cmd|Todos los archivos|*.*"
        }
        "json" => "Copia de Pixel Isla (*.json)|*.json",
        "gif" => "Imagen GIF (*.gif)|*.gif",
        _ => "Todos los archivos|*.*",
    }
}

/// Asks for a file. `None` when the user cancels.
pub fn pick_file(owner: isize, kind: &str, title: &str) -> Option<String> {
    // Programs start in the Start menu and keep a shortcut as the shortcut itself.
    let programs = (kind == "app")
        .then(|| std::env::var("ProgramData").ok())
        .flatten()
        .map(|data| format!(r"{data}\Microsoft\Windows\Start Menu\Programs"));
    let what = Choose::Open {
        keep_shortcuts: kind == "app",
    };
    choose(owner, what, title, filter_for(kind), programs.as_deref())
}

/// Asks for a folder. `None` when the user cancels.
pub fn pick_folder(owner: isize, title: &str) -> Option<String> {
    choose(owner, Choose::Folder, title, "", None)
}

/// Asks where to save a file. `None` when the user cancels.
pub fn pick_save(owner: isize, kind: &str, name: &str, title: &str) -> Option<String> {
    choose(owner, Choose::Save { name }, title, filter_for(kind), None)
}

// ---------------------------------------------------------------- profiles

/// The only text settings that leave this PC in a profile or in the report:
/// choices from a closed list (look, positions, shortcuts). Array positions are
/// left out of the path. Everything else that is text (keys, passwords, URLs,
/// accounts, places, folders, lists the user typed) is dropped.
const SHAREABLE_TEXT: &[&str] = &[
    "language",
    "island.shape",
    "island.surface",
    "island.accent",
    "island.font",
    "island.motion",
    "island.position",
    "island.speed",
    "island.idle",
    "island.openOn",
    "island.accessibility.higherContrast",
    "island.accessibility.reduceMotion",
    "island.music.visualizerStyle",
    "island.music.progress",
    "island.music.mediaSourceMode",
    "island.music.lyricsDrawerLook",
    "island.controls.powerRow",
    "island.widgets.chosen",
    "island.widgets.timeFormat",
    "island.widgets.reminderSound",
    "island.widgets.weatherLook",
    "island.widgets.desktop.kind",
    "island.widgets.desktop.tint",
    "island.games.background",
    "island.streaming.chatBackground",
    "island.streaming.chatTextColor",
    "bar.style",
    "bar.position",
    "bar.background",
    "bar.slideSpeed",
    "bar.appsMode",
    "bar.altTabStyle",
];

/// Lists the user typed in: they never go into a profile or a report.
const USER_LISTS: &[&str] = &[
    "island.widgets.todos",
    "island.widgets.reminders",
    "island.web.pins",
    "island.clipboard.snippets",
    "island.launcher.apps",
    "island.games.appRules",
    "island.liveWallpaper.screens",
    "bar.widgets.webs",
];

/// Shortcuts are plain key combinations: every key of `island.hotkeys` is fine.
fn is_shareable_text(path: &str) -> bool {
    SHAREABLE_TEXT.contains(&path)
        || path
            .strip_prefix("island.hotkeys.")
            .is_some_and(|key| !key.contains('.'))
}

/// Keeps numbers, switches and the closed-list choices of `value`; drops all
/// other text and any list or object left empty by that.
fn keep_shareable(value: &Value, path: &str) -> Option<Value> {
    match value {
        Value::Bool(_) | Value::Number(_) => Some(value.clone()),
        Value::String(_) => is_shareable_text(path).then(|| value.clone()),
        Value::Array(_) if USER_LISTS.contains(&path) => None,
        Value::Array(items) => Some(Value::Array(
            items
                .iter()
                .filter_map(|item| keep_shareable(item, path))
                .collect(),
        )),
        Value::Object(map) => Some(Value::Object(
            map.iter()
                .filter_map(|(key, item)| {
                    let child = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    keep_shareable(item, &child).map(|kept| (key.clone(), kept))
                })
                .collect(),
        )),
        Value::Null => None,
    }
}

/// The settings that make a profile: the look, the bar, the widgets and every
/// switch and number. Never a key, password, URL, account, place or folder, nor
/// the lists the user typed in (see [`SHAREABLE_TEXT`]).
pub fn profile_of(config: &Value) -> Value {
    let mut profile = keep_shareable(config, "").unwrap_or(Value::Null);
    if let Some(root) = profile.as_object_mut() {
        for key in ["pinned", "taskbarPins", "version"] {
            root.remove(key);
        }
        // Lists made of text only (pins, apps, snippets, cities) came out empty.
        strip_empty_lists(root);
    }
    profile
}

/// Removes the lists that kept nothing, so applying a profile does not wipe
/// the user's own lists.
fn strip_empty_lists(map: &mut Map<String, Value>) {
    map.retain(|_, value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(inner) => {
            strip_empty_lists(inner);
            true
        }
        _ => true,
    });
}

/// A profile's name as a safe file name: letters, digits, spaces, `.`, `_`, `-`.
pub fn profile_file(name: &str) -> Option<String> {
    let clean: String = name
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
        .take(40)
        .collect();
    let clean = clean.trim().trim_matches('.').to_owned();
    (!clean.is_empty()).then_some(clean)
}

pub fn profiles_dir(data: &Path) -> PathBuf {
    data.join("profiles")
}

pub fn list_profiles(data: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(profiles_dir(data))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension()? == "json")
                .then(|| {
                    path.file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                })
                .flatten()
        })
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

pub fn save_profile(data: &Path, name: &str, config: &Value) -> Result<(), String> {
    let file = profile_file(name).ok_or("El perfil necesita un nombre.")?;
    let dir = profiles_dir(data);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&profile_of(config)).map_err(|e| e.to_string())?;
    fs::write(dir.join(format!("{file}.json")), text).map_err(|e| e.to_string())
}

pub fn read_profile(data: &Path, name: &str) -> Result<Value, String> {
    let file = profile_file(name).ok_or("Perfil no válido.")?;
    let text = fs::read_to_string(profiles_dir(data).join(format!("{file}.json")))
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn delete_profile(data: &Path, name: &str) -> Result<(), String> {
    let file = profile_file(name).ok_or("Perfil no válido.")?;
    fs::remove_file(profiles_dir(data).join(format!("{file}.json"))).map_err(|e| e.to_string())
}

/// Turns a saved profile into a patch `update_preferences` accepts.
pub fn patch_of(profile: Value) -> Map<String, Value> {
    let mut map = profile.as_object().cloned().unwrap_or_default();
    for key in ["version", "pinned", "taskbarPins"] {
        map.remove(key);
    }
    map
}

// ------------------------------------------------------------------ backup

/// Takes out of a restored copy what would run code from outside on its own:
/// the web extensions (they would be downloaded and loaded without asking).
/// The user adds them again from Settings.
pub fn without_extensions(patch: &mut Map<String, Value>) {
    if let Some(web) = patch
        .get_mut("island")
        .and_then(Value::as_object_mut)
        .and_then(|island| island.get_mut("web"))
        .and_then(Value::as_object_mut)
    {
        web.remove("extensions");
        web.remove("extensionFolders");
    }
}

/// Every setting, profile and list in one document.
pub fn backup_document(data: &Path, config: &Value) -> Value {
    let mut profiles = Map::new();
    for name in list_profiles(data) {
        if let Ok(profile) = read_profile(data, &name) {
            profiles.insert(name, profile);
        }
    }
    serde_json::json!({ "app": "pixel-isla", "format": 1, "config": config, "profiles": profiles })
}

/// The settings and the profiles inside a backup; an error if it is not one.
pub fn read_backup(text: &str) -> Result<(Value, Map<String, Value>), String> {
    let document: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if document.get("app").and_then(Value::as_str) != Some("pixel-isla") {
        return Err("Este archivo no es una copia de Pixel Isla.".into());
    }
    let config = document
        .get("config")
        .cloned()
        .ok_or("La copia no tiene ajustes.")?;
    let profiles = document
        .get("profiles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Ok((config, profiles))
}

// ------------------------------------------------------------------ report

/// Hides what identifies the person: the Windows user name and the addresses
/// of the home network.
pub fn redact(text: &str, user: &str) -> String {
    let mut out = if user.len() >= 2 {
        replace_ignore_case(text, user, "<usuario>")
    } else {
        text.to_owned()
    };
    out = redact_ipv4(&out);
    out
}

fn replace_ignore_case(text: &str, needle: &str, with: &str) -> String {
    let (lower, needle_lower) = (text.to_lowercase(), needle.to_lowercase());
    // Lowercasing can change byte lengths for some letters: then leave it as is.
    if lower.len() != text.len() {
        return text.replace(needle, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (index, _) in lower.match_indices(&needle_lower) {
        if index < last {
            continue;
        }
        out.push_str(&text[last..index]);
        out.push_str(with);
        last = index + needle.len();
    }
    out.push_str(&text[last..]);
    out
}

fn is_private_ipv4(parts: [u32; 4]) -> bool {
    matches!(
        parts,
        [10, ..] | [192, 168, ..] | [172, 16..=31, ..] | [169, 254, ..]
    )
}

fn redact_ipv4(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_digit()
            && (index == 0 || !bytes[index - 1].is_ascii_digit() && bytes[index - 1] != b'.')
        {
            let mut end = index;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                end += 1;
            }
            let candidate = &text[index..end];
            let numbers: Vec<u32> = candidate
                .split('.')
                .filter_map(|p| p.parse().ok())
                .collect();
            if candidate.split('.').count() == 4
                && numbers.len() == 4
                && numbers.iter().all(|n| *n <= 255)
                && is_private_ipv4([numbers[0], numbers[1], numbers[2], numbers[3]])
            {
                out.push_str("<red local>");
            } else {
                out.push_str(candidate);
            }
            index = end;
        } else {
            let ch = text[index..].chars().next().unwrap_or(' ');
            out.push(ch);
            index += ch.len_utf8();
        }
    }
    out
}

/// What the report keeps of the settings: the same allowed list as a profile,
/// so no key, password, URL, account, place or folder can reach the zip.
pub fn report_config(config: &Value) -> Value {
    profile_of(config)
}

/// Writes `Pixel Isla - informe.zip` on the desktop and answers its path.
pub fn save_report(data: &Path, config: &Value, version: &str) -> Result<String, String> {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let desktop =
        PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Desktop");
    let work = std::env::temp_dir().join(format!("pixel-isla-informe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let config_text =
        serde_json::to_string_pretty(&report_config(config)).map_err(|e| e.to_string())?;
    fs::write(work.join("ajustes.json"), redact(&config_text, &user)).map_err(|e| e.to_string())?;
    for name in ["pixel-isla.log", "pixel-isla.old.log"] {
        if let Ok(text) = fs::read_to_string(data.join(name)) {
            fs::write(work.join(name), redact(&text, &user)).map_err(|e| e.to_string())?;
        }
    }
    let system = format!("Pixel Isla {version}\nWindows {}\n", std::env::consts::ARCH);
    fs::write(work.join("sistema.txt"), system).map_err(|e| e.to_string())?;
    let target = desktop.join("Pixel Isla - informe.zip");
    let script = format!(
        "Compress-Archive -Path '{}\\*' -DestinationPath '{}' -Force; 'ok'",
        ps_quote(&work.to_string_lossy()),
        ps_quote(&target.to_string_lossy()),
    );
    let done = powershell(&script);
    let _ = fs::remove_dir_all(&work);
    if done.as_deref() == Some("ok") && target.exists() {
        Ok(target.to_string_lossy().into_owned())
    } else {
        Err("No se pudo crear el informe.".into())
    }
}

// ------------------------------------------------------------------- stats

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProcessStats {
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

fn process_name(entry: &PROCESSENTRY32W) -> String {
    let len = entry
        .szExeFile
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(entry.szExeFile.len());
    String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase()
}

/// This window, its web view and the island: what Pixel Isla costs now.
fn own_processes() -> Vec<u32> {
    let mut all: Vec<(u32, u32, String)> = Vec::new();
    // SAFETY: the snapshot handle is closed below; the entry size is set before use.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                all.push((
                    entry.th32ProcessID,
                    entry.th32ParentProcessID,
                    process_name(&entry),
                ));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    // SAFETY: no arguments; reads this process's id.
    let me = unsafe { GetCurrentProcessId() };
    let mut mine = vec![me];
    // Children of this process, however deep (the web view hosts several).
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, parent, _) in &all {
            if mine.contains(parent) && !mine.contains(pid) {
                mine.push(*pid);
                grew = true;
            }
        }
    }
    for (pid, _, name) in &all {
        if name == "pixel-isla.exe" && !mine.contains(pid) {
            mine.push(*pid);
        }
    }
    mine
}

fn filetime(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

static LAST_CPU: Mutex<Option<(Instant, u64)>> = Mutex::new(None);

/// Memory in use and the share of the whole CPU used since the last call.
pub fn process_stats() -> ProcessStats {
    let mut memory = 0u64;
    let mut cpu_time = 0u64;
    for pid in own_processes() {
        // SAFETY: the handle is closed before the loop continues; the counters are plain data.
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                continue;
            };
            let mut counters = PROCESS_MEMORY_COUNTERS_EX {
                cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                ..Default::default()
            };
            if GetProcessMemoryInfo(
                handle,
                std::ptr::from_mut(&mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
                counters.cb,
            )
            .is_ok()
            {
                memory += counters.PrivateUsage as u64;
            }
            let (mut created, mut exited, mut kernel, mut user) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            if GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user).is_ok() {
                cpu_time += filetime(kernel) + filetime(user);
            }
            let _ = CloseHandle(handle);
        }
    }
    let now = Instant::now();
    let mut cpu_percent = 0.0;
    if let Ok(mut last) = LAST_CPU.lock() {
        if let Some((then, before)) = *last {
            let wall = now.duration_since(then).as_secs_f64() * 10_000_000.0;
            let mut info = SYSTEM_INFO::default();
            // SAFETY: `info` is writable.
            unsafe { GetSystemInfo(&mut info) };
            let cores = f64::from(info.dwNumberOfProcessors.max(1));
            if wall > 0.0 && cpu_time >= before {
                cpu_percent = (((cpu_time - before) as f64 / (wall * cores)) * 100.0) as f32;
            }
        }
        *last = Some((now, cpu_time));
    }
    ProcessStats {
        memory_bytes: memory,
        cpu_percent,
    }
}

// ------------------------------------------------------------------ checks

/// Whether OBS Studio is installed in the usual places.
pub fn obs_installed() -> bool {
    ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .any(|var| {
            std::env::var_os(var).is_some_and(|base| {
                PathBuf::from(base)
                    .join("obs-studio")
                    .join("bin")
                    .join("64bit")
                    .join("obs64.exe")
                    .exists()
            })
        })
}

/// Whether the user can read the performance counters the FPS counter needs.
pub fn fps_counter_allowed() -> bool {
    use std::os::windows::process::CommandExt;
    Command::new("whoami")
        .arg("/groups")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .to_lowercase()
                .contains("performance log users")
        })
        .unwrap_or(false)
}

/// Adds the user to Performance Log Users, with the one way the island also uses
/// (`pixel_shell::present_trace::request_permission`, with the account's domain):
/// Windows asks for an administrator once and it counts from the next sign-in.
pub fn allow_fps_counter() -> Result<(), String> {
    pixel_shell::present_trace::request_permission()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A config whose every private text field holds a recognisable fake.
    fn config_with_fakes() -> Value {
        use pixel_config::{Config, DesktopWidget, ReminderItem, TodoItem, WebPin, WebShortcut};
        let mut config = Config {
            pinned: vec!["FAKE-pinned".into()],
            ..Config::default()
        };
        config.bar.widgets.weather_city = "FAKE-ciudad".into();
        config.bar.widgets.webs = vec![WebShortcut {
            name: "FAKE-web".into(),
            url: "https://FAKE-web.example".into(),
        }];
        config.bar.widgets.github_name = "FAKE-github".into();
        config.bar.widgets.gif_file = "C:\\FAKE\\gif.gif".into();
        config.bar.widgets.followers_account = "FAKE-seguidores".into();
        config.bar.widgets.views_account = "FAKE-visitas".into();
        config.bar.widgets.youtube_api_key = "AIzaFAKE-clave".into();
        let island = &mut config.island;
        island.monitor = "FAKE-monitor".into();
        island.last_panel = "FAKE-panel".into();
        island.music.media_source_apps = vec!["FAKE-app.exe".into()];
        island.clipboard.snippets = vec!["FAKE-snippet".into()];
        island.launcher.apps = std::array::from_fn(|_| "C:\\FAKE\\app.exe".to_owned());
        island.widgets.calendar_ics_url = "https://FAKE-calendario.example/secret.ics".into();
        island.widgets.weather_location = "FAKE-lugar".into();
        island.widgets.world_clock_cities = ["FAKE-c1".into(), "FAKE-c2".into(), "FAKE-c3".into()];
        island.widgets.note_text = "FAKE-nota".into();
        island.widgets.text_widget = "FAKE-texto".into();
        island.widgets.countdown_title = "FAKE-cuenta".into();
        island.widgets.countdown_date = "FAKE-fecha".into();
        island.widgets.currency_watch = "FAKE-divisas".into();
        island.widgets.sites_watch = "FAKE-sitios".into();
        island.widgets.ping_host = "FAKE-host".into();
        island.widgets.todos = vec![TodoItem {
            text: "FAKE-tarea".into(),
            done: false,
        }];
        island.widgets.reminders = vec![ReminderItem {
            title: "FAKE-recordatorio".into(),
            at_unix: 1,
            done: false,
        }];
        island.widgets.photos_folder = "C:\\FAKE\\fotos".into();
        island.widgets.tickers = vec!["FAKE-ticker".into()];
        island.widgets.desktop = vec![DesktopWidget::default()];
        island.web.pins = vec![WebPin {
            name: "FAKE-pin".into(),
            url: "https://FAKE-pin.example".into(),
            color: "FAKE-color".into(),
        }];
        island.web.extensions = vec!["FAKE-extension".into()];
        island.web.extension_folders = vec!["C:\\FAKE\\ext".into()];
        island.live_wallpaper.file = "C:\\FAKE\\fondo.mp4".into();
        island.streaming.obs_password = "FAKE-obs".into();
        island.streaming.chat_twitch = "FAKE-twitch".into();
        island.streaming.chat_youtube = "FAKE-youtube".into();
        island.streaming.export_folder = "C:\\FAKE\\export".into();
        island.agents.custom_agents = vec!["FAKE-agente".into()];
        island.ignore_sensor_apps = vec!["FAKE-sensor.exe".into()];
        island.tools.export_folders = "C:\\FAKE\\carpetas".into();
        serde_json::to_value(&config).unwrap()
    }

    #[test]
    fn paths_with_accents_come_back_whole_from_powershell() {
        assert_eq!(
            super::powershell("Write-Output 'C:\\Imágenes\\año.gif'").as_deref(),
            Some(r"C:\Imágenes\año.gif")
        );
    }

    #[test]
    fn profile_and_report_carry_no_key_url_account_place_or_folder() {
        let config = config_with_fakes();
        // The fakes are really in the input (so the test cannot pass by accident).
        assert!(config.to_string().contains("AIzaFAKE-clave"));
        for kept in [profile_of(&config), report_config(&config)] {
            let text = kept.to_string();
            assert!(!text.contains("FAKE"), "se coló un dato privado: {text}");
            assert!(!text.contains("AIza") && !text.contains("secret.ics"));
            // The look, the switches and the numbers are still there.
            assert_eq!(kept["island"]["shape"], "notch");
            assert_eq!(kept["bar"]["style"], "floating");
            assert!(kept["island"]["widgets"]["focusMinutes"].is_number());
            assert_eq!(kept["island"]["hotkeys"]["toggle"], "Ctrl+Alt+I");
        }
    }

    #[test]
    fn every_text_the_default_config_has_is_either_shareable_or_dropped_on_purpose() {
        // A new free-text field added to `Config` is dropped by default (the list
        // is closed). This pins the closed list against the real defaults.
        let defaults = serde_json::to_value(pixel_config::Config::default()).unwrap();
        let kept = profile_of(&defaults);
        fn texts(value: &Value, path: &str, out: &mut Vec<String>) {
            match value {
                Value::String(_) => out.push(path.to_owned()),
                Value::Array(items) => items.iter().for_each(|i| texts(i, path, out)),
                Value::Object(map) => map.iter().for_each(|(k, v)| {
                    texts(
                        v,
                        &if path.is_empty() {
                            k.clone()
                        } else {
                            format!("{path}.{k}")
                        },
                        out,
                    )
                }),
                _ => {}
            }
        }
        let mut paths = Vec::new();
        texts(&kept, "", &mut paths);
        for path in paths {
            assert!(
                is_shareable_text(&path),
                "{path} no está en la lista blanca"
            );
        }
    }

    #[test]
    fn a_profile_leaves_out_the_users_own_lists() {
        let config = json!({
            "version": 1, "pinned": ["a"], "language": "es",
            "island": { "shape": "notch", "widgets": { "todos": [{"text": "t"}], "reminders": [2], "noteText": "x", "focusMinutes": 25 },
                        "web": { "enabled": true, "pins": [{"name": "n", "url": "u"}] }, "clipboard": { "snippets": ["s"], "enabled": true } },
            "bar": { "style": "notch", "widgets": { "webs": [{"name": "n"}], "limits": true } }
        });
        let profile = profile_of(&config);
        assert_eq!(profile["island"]["widgets"], json!({ "focusMinutes": 25 }));
        assert_eq!(profile["island"]["web"], json!({ "enabled": true }));
        assert_eq!(profile["island"]["clipboard"], json!({ "enabled": true }));
        assert_eq!(profile["bar"]["widgets"], json!({ "limits": true }));
        assert!(profile.get("pinned").is_none() && profile.get("version").is_none());
        assert_eq!(profile["language"], "es");
    }

    #[test]
    fn profile_names_become_safe_file_names() {
        assert_eq!(profile_file("  Trabajo  ").as_deref(), Some("Trabajo"));
        assert_eq!(profile_file("..\\..\\evil").as_deref(), Some("evil"));
        assert_eq!(profile_file("a/b:c*d").as_deref(), Some("abcd"));
        assert_eq!(profile_file("   "), None);
        assert_eq!(profile_file("..."), None);
    }

    #[test]
    fn profiles_save_list_read_and_delete() {
        let dir = std::env::temp_dir().join(format!("pixel-isla-profiles-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        save_profile(
            &dir,
            "Directo",
            &json!({ "language": "en", "island": { "shape": "island" } }),
        )
        .unwrap();
        save_profile(&dir, "Casa", &json!({ "language": "es" })).unwrap();
        assert_eq!(list_profiles(&dir), vec!["Casa", "Directo"]);
        assert_eq!(
            read_profile(&dir, "Directo").unwrap()["island"]["shape"],
            "island"
        );
        let backup = backup_document(&dir, &json!({ "language": "es" }));
        assert_eq!(backup["profiles"].as_object().unwrap().len(), 2);
        delete_profile(&dir, "Casa").unwrap();
        assert_eq!(list_profiles(&dir), vec!["Directo"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restoring_a_copy_never_brings_extensions() {
        let mut patch = serde_json::json!({
            "island": { "web": { "enabled": true, "extensions": ["abc"], "extensionFolders": ["C:\\x"] } }
        })
        .as_object()
        .cloned()
        .unwrap();
        without_extensions(&mut patch);
        assert_eq!(patch["island"]["web"], json!({ "enabled": true }));
    }

    #[test]
    fn a_backup_must_be_ours_and_have_settings() {
        assert!(read_backup("{\"a\":1}").is_err());
        assert!(read_backup("not json").is_err());
        assert!(read_backup("{\"app\":\"pixel-isla\"}").is_err());
        let (config, profiles) = read_backup(
            "{\"app\":\"pixel-isla\",\"config\":{\"language\":\"es\"},\"profiles\":{\"A\":{}}}",
        )
        .unwrap();
        assert_eq!(config["language"], "es");
        assert_eq!(profiles.len(), 1);
    }

    #[test]
    fn the_report_hides_the_user_and_the_home_network() {
        let text = "C:\\Users\\Maria\\x led by MARIA at 192.168.1.20, 10.0.0.5 and 8.8.8.8 v1.2.3.4.5 172.20.1.1 172.32.1.1";
        let out = redact(text, "maria");
        assert!(!out.to_lowercase().contains("maria"));
        assert!(
            out.contains("<red local>") && !out.contains("192.168") && !out.contains("10.0.0.5")
        );
        assert!(!out.contains("172.20.1.1"));
        assert!(out.contains("8.8.8.8") && out.contains("172.32.1.1") && out.contains("1.2.3.4.5"));
    }

    #[test]
    fn the_resource_meter_sees_this_process() {
        let first = process_stats();
        assert!(first.memory_bytes > 0);
        let second = process_stats();
        assert!(second.cpu_percent >= 0.0);
    }
}
