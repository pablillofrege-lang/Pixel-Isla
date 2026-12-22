//! Pixel Isla settings: a separate process that exists only while its window
//! is open. It edits the configuration file and tells the island to reload it.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod palette;
mod tools;

use std::{env, io, path::PathBuf, process::Command};

use pixel_config::{Config, TodoItem, TodoOp};
use pixel_shell::{
    agent_hooks::{self, Agent, Status},
    autostart, clipboard_io, island_link, launcher,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindowBuilder};

/// Pixel Isla is installed next to this app.
fn app_exe() -> io::Result<PathBuf> {
    Ok(env::current_exe()?.with_file_name("pixel-isla.exe"))
}

/// What the window gets instead of the settings when the file is damaged (`App.tsx`).
const DAMAGED: &str = "damaged";

fn load_error(error: &pixel_config::ConfigError) -> String {
    if error.is_damaged_file() {
        DAMAGED.to_owned()
    } else {
        error.to_string()
    }
}

#[tauri::command]
fn get_config() -> Result<Config, String> {
    pixel_config::load(&pixel_config::default_path())
        .map(Option::unwrap_or_default)
        .map_err(|error| load_error(&error))
}

/// Starts again from the defaults if the file is damaged; a copy of it is kept.
#[tauri::command]
async fn repair_config() -> Result<Config, String> {
    blocking(|| {
        let config = pixel_config::replace_damaged(&pixel_config::default_path())
            .map_err(|error| error.to_string())?;
        island_link::notify_config_changed();
        Ok(config)
    })
    .await?
}

/// The Settings window, for a dialog to open in front of it.
fn owner_of(window: &tauri::WebviewWindow) -> isize {
    window.hwnd().map_or(0, |hwnd| hwnd.0 as isize)
}

/// The defaults live in `pixel-config`; the window asks for them to reset.
#[tauri::command]
fn default_config() -> Config {
    pixel_config::reset_defaults()
}

fn strip_todos_from_patch(patch: &mut serde_json::Map<String, serde_json::Value>) {
    if let Some(widgets) = patch
        .get_mut("island")
        .and_then(serde_json::Value::as_object_mut)
        .and_then(|island| island.get_mut("widgets"))
        .and_then(serde_json::Value::as_object_mut)
    {
        widgets.remove("todos");
    }
}

#[tauri::command]
async fn set_config(
    mut patch: serde_json::Map<String, serde_json::Value>,
) -> Result<Config, String> {
    strip_todos_from_patch(&mut patch);
    tauri::async_runtime::spawn_blocking(move || {
        let config = pixel_config::update_preferences(&pixel_config::default_path(), patch)
            .map_err(|error| load_error(&error))?;
        island_link::notify_config_changed();
        Ok(config)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn todo_op(op: TodoOp) -> Result<Vec<TodoItem>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let todos = pixel_config::apply_todo_op(&pixel_config::default_path(), op)
            .map_err(|error| load_error(&error))?;
        island_link::notify_config_changed();
        Ok(todos)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Read-only system values for the Settings view.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowsPreferences {
    animations: bool,
}

#[tauri::command]
fn windows_preferences() -> WindowsPreferences {
    WindowsPreferences {
        animations: pixel_shell::system::animations_enabled(),
    }
}

/// The page of Windows Settings with that switch: "Animation effects" on
/// Windows 11, "Show animations in Windows" on Windows 10.
#[tauri::command]
fn open_animation_settings() -> Result<(), String> {
    let page = if pixel_shell::system::is_windows_11() {
        "ms-settings:easeofaccess-visualeffects"
    } else {
        "ms-settings:easeofaccess-display"
    };
    launcher::open(page).map_err(|error| error.to_string())
}

#[tauri::command]
fn open_taskbar_settings() -> Result<(), String> {
    launcher::open("ms-settings:taskbar").map_err(|error| error.to_string())
}

/// Runs a blocking job off the UI thread.
async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(job)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn pick_file(
    window: tauri::WebviewWindow,
    kind: String,
    title: String,
) -> Result<Option<String>, String> {
    let owner = owner_of(&window);
    blocking(move || tools::pick_file(owner, &kind, &title)).await
}

#[tauri::command]
async fn pick_folder(
    window: tauri::WebviewWindow,
    title: String,
) -> Result<Option<String>, String> {
    let owner = owner_of(&window);
    blocking(move || tools::pick_folder(owner, &title)).await
}

#[tauri::command]
fn list_profiles() -> Vec<String> {
    tools::list_profiles(&data_dir())
}

#[tauri::command]
async fn save_profile(name: String) -> Result<Vec<String>, String> {
    blocking(move || {
        let config = serde_json::to_value(get_config()?).map_err(|e| e.to_string())?;
        tools::save_profile(&data_dir(), &name, &config)?;
        Ok(tools::list_profiles(&data_dir()))
    })
    .await?
}

#[tauri::command]
async fn load_profile(name: String) -> Result<Config, String> {
    blocking(move || {
        let profile = tools::read_profile(&data_dir(), &name)?;
        let config = pixel_config::update_preferences(
            &pixel_config::default_path(),
            tools::patch_of(profile),
        )
        .map_err(|error| error.to_string())?;
        island_link::notify_config_changed();
        Ok(config)
    })
    .await?
}

#[tauri::command]
async fn delete_profile(name: String) -> Result<Vec<String>, String> {
    blocking(move || {
        tools::delete_profile(&data_dir(), &name)?;
        Ok(tools::list_profiles(&data_dir()))
    })
    .await?
}

/// Saves every setting and profile in one file the user picks. `None` if cancelled.
#[tauri::command]
async fn backup_save(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    let owner = owner_of(&window);
    blocking(move || {
        // Never offer to save a copy of settings that cannot be read.
        let config = serde_json::to_value(get_config()?).map_err(|e| e.to_string())?;
        let Some(path) = tools::pick_save(
            owner,
            "json",
            "Pixel Isla - copia de los ajustes.json",
            "Guardar una copia de los ajustes",
        ) else {
            return Ok(None);
        };
        let document = tools::backup_document(&data_dir(), &config);
        let text = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(Some(path))
    })
    .await?
}

/// Puts a backup back: settings and profiles. `None` if cancelled.
#[tauri::command]
async fn backup_restore(window: tauri::WebviewWindow) -> Result<Option<Config>, String> {
    let owner = owner_of(&window);
    blocking(move || {
        let Some(path) = tools::pick_file(owner, "json", "Abrir una copia de los ajustes") else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let (config, profiles) = tools::read_backup(&text)?;
        let mut patch = tools::patch_of(config);
        patch.remove("pinned");
        tools::without_extensions(&mut patch);
        let restored = pixel_config::update_preferences(&pixel_config::default_path(), patch)
            .map_err(|error| error.to_string())?;
        let dir = tools::profiles_dir(&data_dir());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (name, profile) in profiles {
            if let Some(file) = tools::profile_file(&name) {
                let text = serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?;
                std::fs::write(dir.join(format!("{file}.json")), text)
                    .map_err(|e| e.to_string())?;
            }
        }
        island_link::notify_config_changed();
        Ok(Some(restored))
    })
    .await?
}

#[tauri::command]
async fn save_report(version: String) -> Result<String, String> {
    blocking(move || {
        // The report is for when something is wrong: it goes out even without them.
        let config =
            serde_json::to_value(get_config().unwrap_or_default()).map_err(|e| e.to_string())?;
        tools::save_report(&data_dir(), &config, &version)
    })
    .await?
}

#[tauri::command]
async fn process_stats() -> Result<tools::ProcessStats, String> {
    blocking(tools::process_stats).await
}

#[tauri::command]
async fn obs_installed() -> Result<bool, String> {
    blocking(tools::obs_installed).await
}

#[tauri::command]
async fn fps_counter_allowed() -> Result<bool, String> {
    blocking(tools::fps_counter_allowed).await
}

#[tauri::command]
async fn allow_fps_counter() -> Result<bool, String> {
    blocking(|| tools::allow_fps_counter().map(|()| tools::fps_counter_allowed())).await?
}

#[tauri::command]
fn open_notification_settings() -> Result<(), String> {
    launcher::open("ms-settings:notifications").map_err(|error| error.to_string())
}

/// A screen the island or the wallpaper can use.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Screen {
    id: String,
    name: String,
}

/// "Pantalla 2 · 3840 × 2160"; the main one first.
fn screen_label(number: usize, width: i32, height: i32) -> String {
    format!("Pantalla {number} · {width} × {height}")
}

#[tauri::command]
fn screens() -> Vec<Screen> {
    let primary = pixel_shell::system::primary_monitor();
    let mut all = pixel_shell::system::monitors_with_ids();
    // The main screen leads; the rest keep Windows' order.
    all.sort_by_key(|(_, monitor)| Some(*monitor) != primary);
    all.into_iter()
        .enumerate()
        .map(|(index, (id, monitor))| Screen {
            id,
            name: screen_label(
                index + 1,
                monitor.screen.right - monitor.screen.left,
                monitor.screen.bottom - monitor.screen.top,
            ),
        })
        .collect()
}

#[tauri::command]
async fn get_autostart() -> Result<bool, String> {
    let exe = app_exe().map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        Ok(
            autostart::enabled_for(&exe.to_string_lossy()).unwrap_or_else(|error| {
                pixel_shell::log::line(&format!(
                    "no se pudo consultar el inicio automático: {error}"
                ));
                // The cached choice still lets Settings open if the scheduler
                // service is unavailable. An explicit change reports its error.
                autostart::is_enabled()
            }),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn set_autostart(enabled: bool) -> Result<(), String> {
    let exe = app_exe().map_err(|error| error.to_string())?;
    let target = enabled.then(|| exe.to_string_lossy().into_owned());
    tauri::async_runtime::spawn_blocking(move || {
        autostart::set(target.as_deref()).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// What Settings shows for one agent: its state and the file the hooks go in.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct AgentLink {
    agent: &'static str,
    state: &'static str,
    path: String,
    /// Copies of the file made before each change, newest first.
    backups: Vec<BackupLink>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
struct BackupLink {
    name: String,
    stamp: String,
}

fn agent_links(home: &std::path::Path, port: u16) -> Vec<AgentLink> {
    Agent::ALL
        .into_iter()
        .map(|agent| AgentLink {
            agent: agent.source(),
            state: match agent_hooks::status(agent, home, port) {
                Status::Connected => "connected",
                Status::NotConnected => "notConnected",
                Status::NotFound => "notFound",
                Status::Unreadable => "unreadable",
            },
            path: agent.file(home).display().to_string(),
            backups: agent_hooks::backups(agent, home)
                .into_iter()
                .map(|copy| BackupLink {
                    name: copy.name,
                    stamp: copy.stamp,
                })
                .collect(),
        })
        .collect()
}

fn user_home() -> Result<PathBuf, String> {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .ok_or_else(|| "no se encontró la carpeta personal".to_owned())
}

fn api_port() -> u16 {
    pixel_config::load(&pixel_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default()
        .island
        .api
        .port
}

fn parse_agent(name: &str) -> Result<Agent, String> {
    Agent::ALL
        .into_iter()
        .find(|agent| agent.source() == name)
        .ok_or_else(|| format!("agente desconocido: {name}"))
}

/// Whether each agent's file carries the island's hooks. Reads only.
#[tauri::command]
async fn agent_hooks_status() -> Result<Vec<AgentLink>, String> {
    let home = user_home()?;
    tauri::async_runtime::spawn_blocking(move || agent_links(&home, api_port()))
        .await
        .map_err(|error| error.to_string())
}

/// Writes the island's hooks into one agent's file (after saving a copy of it).
/// Only the Settings button calls this.
#[tauri::command]
async fn agent_hooks_connect(agent: String) -> Result<Vec<AgentLink>, String> {
    change_agent(agent, true).await
}

#[tauri::command]
async fn agent_hooks_disconnect(agent: String) -> Result<Vec<AgentLink>, String> {
    change_agent(agent, false).await
}

/// Puts one of the saved copies back as the agent's file.
#[tauri::command]
async fn agent_hooks_restore(agent: String, name: String) -> Result<Vec<AgentLink>, String> {
    let agent = parse_agent(&agent)?;
    let home = user_home()?;
    tauri::async_runtime::spawn_blocking(move || {
        agent_hooks::restore(agent, &home, &name).map_err(|error| error.to_string())?;
        Ok(agent_links(&home, api_port()))
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn change_agent(agent: String, connect: bool) -> Result<Vec<AgentLink>, String> {
    let agent = parse_agent(&agent)?;
    let home = user_home()?;
    tauri::async_runtime::spawn_blocking(move || {
        let port = api_port();
        if connect {
            agent_hooks::connect(agent, &home, port)
        } else {
            agent_hooks::disconnect(agent, &home, port)
        }
        .map_err(|error| error.to_string())?;
        Ok(agent_links(&home, port))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StartApp {
    name: String,
    path: String,
}

fn collect_lnk_files(dir: &std::path::Path, out: &mut Vec<StartApp>, depth: usize) {
    if depth > 4 || out.len() >= 200 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 200 {
            break;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_lnk_files(&path, out, depth + 1);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            let name = stem.trim().to_owned();
            if !name.is_empty() && !out.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) {
                out.push(StartApp {
                    name,
                    path: path.to_string_lossy().into_owned(),
                });
            }
        }
    }
}

#[tauri::command]
fn list_start_menu_apps() -> Vec<StartApp> {
    let mut apps = Vec::new();
    for var in ["ProgramData", "APPDATA"] {
        if let Some(base) = env::var_os(var) {
            let programs = PathBuf::from(base)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs");
            collect_lnk_files(&programs, &mut apps, 0);
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

fn data_dir() -> PathBuf {
    pixel_config::default_path()
        .parent()
        .map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf)
}

#[tauri::command]
fn get_snippets() -> Vec<String> {
    clipboard_io::load_encrypted_snippets(&data_dir().join("snippets.dat"))
}

#[tauri::command]
async fn set_snippets(snippets: Vec<String>) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut clean = Vec::new();
        for s in snippets {
            let t = s.trim().to_owned();
            if !t.is_empty() && !clean.contains(&t) {
                clean.push(t);
            }
        }
        clipboard_io::save_encrypted_snippets(&data_dir().join("snippets.dat"), &clean)?;
        island_link::notify_config_changed();
        Ok(clean)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn clear_clipboard_history() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = data_dir();
        clipboard_io::delete_all_clipboard_data(
            &dir.join("clipboard.dat"),
            &dir.join("clipboard-images"),
        );
        island_link::notify_config_changed();
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Opens the Settings window, or brings it forward if it is open.
fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let Some(config) = app.config().app.windows.first() else {
        return;
    };
    if let Err(error) =
        WebviewWindowBuilder::from_config(app, config).and_then(|window| window.build())
    {
        eprintln!("pixel-isla-ajustes: {error}");
    }
}

/// Opens Pixel Isla when Settings is launched directly and the island is not running.
fn should_open_island(island_running: bool) -> bool {
    !island_running
}

/// Watches the configuration directory via OS change notifications (no polling)
/// and notifies the Settings window when `config.json` changes on disk.
fn spawn_config_watcher(app: AppHandle) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::{
        Foundation::WAIT_OBJECT_0,
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
            FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::Threading::{INFINITE, WaitForSingleObject},
    };
    use windows::core::PCWSTR;

    let config_path = pixel_config::default_path();
    let dir = data_dir();
    let _ = std::thread::Builder::new()
        .name("pixel-settings-watch".into())
        .spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let wide: Vec<u16> = dir
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut last_bytes = std::fs::read(&config_path).ok();
            // SAFETY: `wide` is NUL-terminated for the duration of the call; handle is closed on exit.
            let Ok(handle) = (unsafe {
                FindFirstChangeNotificationW(
                    PCWSTR(wide.as_ptr()),
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
                )
            }) else {
                return;
            };
            loop {
                // SAFETY: `handle` is a valid change notification handle owned by this thread.
                let status = unsafe { WaitForSingleObject(handle, INFINITE) };
                if status != WAIT_OBJECT_0 {
                    break;
                }
                let current_bytes = std::fs::read(&config_path).ok();
                if current_bytes != last_bytes {
                    last_bytes = current_bytes;
                    let _ = app.emit("config-changed", ());
                }
                // SAFETY: Re-arms the same valid notification handle.
                if unsafe { FindNextChangeNotification(handle) }.is_err() {
                    break;
                }
            }
            // SAFETY: Closes the handle acquired above.
            let _ = unsafe { FindCloseChangeNotification(handle) };
        });
}

fn main() {
    if should_open_island(island_link::bar_is_running() || island_link::island_is_running())
        && let Err(error) = app_exe().and_then(|exe| Command::new(exe).spawn())
    {
        eprintln!("pixel-isla-ajustes: no se pudo abrir Pixel Isla: {error}");
    }
    let result = tauri::Builder::default()
        // First, so a second launch exits before doing anything else.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _| {
            show_window(app);
        }))
        .setup(move |app| {
            show_window(app.handle());
            spawn_config_watcher(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            repair_config,
            default_config,
            set_config,
            todo_op,
            get_autostart,
            set_autostart,
            windows_preferences,
            palette::settings_palette,
            open_animation_settings,
            open_taskbar_settings,
            agent_hooks_status,
            agent_hooks_connect,
            agent_hooks_disconnect,
            agent_hooks_restore,
            list_start_menu_apps,
            get_snippets,
            set_snippets,
            clear_clipboard_history,
            pick_file,
            pick_folder,
            list_profiles,
            save_profile,
            load_profile,
            delete_profile,
            backup_save,
            backup_restore,
            save_report,
            process_stats,
            obs_installed,
            fps_counter_allowed,
            allow_fps_counter,
            open_notification_settings,
            screens
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("pixel-isla-ajustes: {error}");
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::{
        agent_links, parse_agent, screen_label, should_open_island, strip_todos_from_patch,
    };

    #[test]
    fn strip_todos_removes_only_todos_from_general_patch() {
        let mut patch = serde_json::Map::from_iter([(
            "island".into(),
            serde_json::json!({
                "widgets": {
                    "todos": [{ "text": "Vieja", "done": false }],
                    "focusMinutes": 30
                }
            }),
        )]);
        strip_todos_from_patch(&mut patch);
        let widgets = &patch["island"]["widgets"];
        assert!(widgets.get("todos").is_none());
        assert_eq!(widgets["focusMinutes"], 30);
    }

    #[test]
    fn screens_are_named_by_number_and_size() {
        assert_eq!(screen_label(2, 3840, 2160), "Pantalla 2 · 3840 × 2160");
    }

    #[test]
    fn settings_start_the_island_only_when_it_is_not_running() {
        assert!(should_open_island(false));
        assert!(!should_open_island(true));
    }

    #[test]
    fn the_agent_rows_report_each_file_and_state_without_touching_anything() {
        let home = std::env::temp_dir().join(format!("pixel-isla-ajustes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".claude")).expect("dir");
        let links = agent_links(&home, 47824);
        let states: Vec<_> = links.iter().map(|l| (l.agent, l.state)).collect();
        assert_eq!(
            states,
            [
                ("claude", "notConnected"),
                ("codex", "notFound"),
                ("antigravity", "notFound")
            ]
        );
        assert!(links[0].path.ends_with("settings.json"));
        // Looking never creates a file.
        assert!(!home.join(".claude").join("settings.json").exists());
        assert!(parse_agent("codex").is_ok() && parse_agent("hermes").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }
}
