//! Serialized background persistence for lightweight island UI state
//! (last panel, task checkmarks, calculator result, clipboard list view).
//!
//! All four writes share one FIFO worker thread so the UI thread never blocks
//! on file locks, concurrent writes never reorder, failed writes retry once,
//! only confirmed writes count as persisted, and shutdown flushes pending work
//! with a short bounded wait.

use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Sender},
    },
    time::Duration,
};

#[cfg(not(test))]
const RETRY_DELAY: Duration = Duration::from_millis(120);
pub const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_millis(600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveOp {
    LastPanel(String),
    TodoToggle {
        index: usize,
        text: String,
        done: bool,
        /// Raw HWND (as `isize`) of the originating island window, or `0` if none.
        origin_hwnd: isize,
        /// Monotonic click sequence number in the originating Widgets module.
        seq: u64,
    },
    CalcState {
        line: String,
        answer: String,
    },
    ClipboardListView(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoSaveFailure {
    pub index: usize,
    pub text: String,
    pub failed_done: bool,
    /// What the file still says: what the mark goes back to.
    pub saved_done: bool,
    pub seq: u64,
}

static TODO_SAVE_FAILURES: OnceLock<Mutex<Vec<(isize, TodoSaveFailure)>>> = OnceLock::new();

fn todo_failures_slot() -> &'static Mutex<Vec<(isize, TodoSaveFailure)>> {
    TODO_SAVE_FAILURES.get_or_init(|| Mutex::new(Vec::new()))
}

fn record_todo_save_failure(origin_hwnd: isize, failure: TodoSaveFailure) {
    if origin_hwnd == 0 {
        return;
    }
    if let Ok(mut queue) = todo_failures_slot().lock() {
        queue.push((origin_hwnd, failure));
    }
    #[cfg(not(test))]
    // SAFETY: `origin_hwnd` is the HWND of the originating island window; if it
    // closed meanwhile, `PostMessageW` safely fails and is ignored.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(windows::Win32::Foundation::HWND(
                origin_hwnd as *mut std::ffi::c_void,
            )),
            crate::island::ids::MSG_TODO_SAVE_FAILED,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
}

/// Drains pending todo save failures addressed to `hwnd`.
pub fn take_todo_save_failures(hwnd: isize) -> Vec<TodoSaveFailure> {
    let Ok(mut queue) = todo_failures_slot().lock() else {
        return Vec::new();
    };
    let mut mine = Vec::new();
    let mut rest = Vec::with_capacity(queue.len());
    for (target, item) in queue.drain(..) {
        if target == hwnd {
            mine.push(item);
        } else {
            rest.push((target, item));
        }
    }
    *queue = rest;
    mine
}

enum Msg {
    Op(SaveOp),
    Flush(Sender<()>),
}

pub struct ConfigSaver {
    tx: Sender<Msg>,
    confirmed_panel: std::sync::Arc<Mutex<Option<String>>>,
}

impl ConfigSaver {
    pub fn spawn_for(path: PathBuf, retry_delay: Duration, notify_on_todo: bool) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<Msg>();
        let confirmed_panel = std::sync::Arc::new(Mutex::new(None));
        let panel_slot = std::sync::Arc::clone(&confirmed_panel);
        std::thread::Builder::new()
            .name("pixel-config-save".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    match msg {
                        Msg::Op(op) => {
                            let ok = run_with_retry(retry_delay, || execute_op(&path, &op));
                            if ok {
                                match &op {
                                    SaveOp::LastPanel(key) => {
                                        if let Ok(mut guard) = panel_slot.lock() {
                                            *guard = Some(key.clone());
                                        }
                                    }
                                    SaveOp::TodoToggle { .. } if notify_on_todo => {
                                        #[cfg(not(test))]
                                        pixel_shell::island_link::notify_config_changed();
                                    }
                                    _ => {}
                                }
                            } else {
                                pixel_shell::log::line(match &op {
                                    SaveOp::LastPanel(_) => {
                                        "isla, no se pudo guardar la última pestaña tras reintento"
                                    }
                                    SaveOp::TodoToggle { .. } => {
                                        "isla, no se pudo guardar la marca de tarea tras reintento"
                                    }
                                    SaveOp::CalcState { .. } => {
                                        "isla, no se pudo guardar la calculadora tras reintento"
                                    }
                                    SaveOp::ClipboardListView(_) => {
                                        "isla, no se pudo guardar la vista del portapapeles tras reintento"
                                    }
                                });
                                if let SaveOp::TodoToggle {
                                    index,
                                    text,
                                    done,
                                    origin_hwnd,
                                    seq,
                                } = op
                                {
                                    let saved_done =
                                        saved_todo_done(&path, index, &text).unwrap_or(!done);
                                    record_todo_save_failure(
                                        origin_hwnd,
                                        TodoSaveFailure {
                                            index,
                                            text,
                                            failed_done: done,
                                            saved_done,
                                            seq,
                                        },
                                    );
                                }
                            }
                        }
                        Msg::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            tx,
            confirmed_panel,
        })
    }

    pub fn enqueue(&self, op: SaveOp) {
        let _ = self.tx.send(Msg::Op(op));
    }

    pub fn confirmed_last_panel(&self) -> Option<String> {
        self.confirmed_panel.lock().ok()?.clone()
    }

    pub fn sync_confirmed_last_panel(&self, key: Option<String>) {
        if let Ok(mut guard) = self.confirmed_panel.lock() {
            *guard = key;
        }
    }

    pub fn flush_and_wait(&self, timeout: Duration) -> bool {
        let (done_tx, done_rx) = mpsc::channel();
        if self.tx.send(Msg::Flush(done_tx)).is_err() {
            return false;
        }
        done_rx.recv_timeout(timeout).is_ok()
    }
}

fn run_with_retry<E>(retry_delay: Duration, mut op: impl FnMut() -> Result<(), E>) -> bool {
    if op().is_ok() {
        return true;
    }
    if !retry_delay.is_zero() {
        std::thread::sleep(retry_delay);
    }
    op().is_ok()
}

fn execute_op(path: &Path, op: &SaveOp) -> Result<(), pixel_config::ConfigError> {
    match op {
        SaveOp::LastPanel(key) => persist_last_panel_key(path, key),
        SaveOp::TodoToggle {
            index, text, done, ..
        } => persist_todo_toggle(path, *index, text, *done),
        SaveOp::CalcState { line, answer } => persist_calc_state(path, line, answer),
        SaveOp::ClipboardListView(list_view) => persist_clipboard_list_view(path, *list_view),
    }
}

pub fn persist_last_panel_key(path: &Path, key: &str) -> Result<(), pixel_config::ConfigError> {
    let patch =
        serde_json::Map::from_iter([("island".into(), serde_json::json!({ "lastPanel": key }))]);
    pixel_config::update_preferences(path, patch).map(|_| ())
}

/// Toggles only the clicked task identified by `(index, text)`, without
/// overwriting other tasks modified concurrently on another screen or in Settings.
/// If indices shifted, falls back to a text match only when that text is unique.
/// The mark a task has on disk. With two failed clicks in a row it is not
/// simply the opposite of the last one.
fn saved_todo_done(path: &Path, index: usize, text: &str) -> Option<bool> {
    let todos = pixel_config::load(path).ok()??.island.widgets.todos;
    let at = pixel_config::resolve_todo_index(&todos, index, text)?;
    todos.get(at).map(|item| item.done)
}

pub fn persist_todo_toggle(
    path: &Path,
    index: usize,
    text: &str,
    done: bool,
) -> Result<(), pixel_config::ConfigError> {
    pixel_config::update(path, |saved| {
        let mut config = saved.unwrap_or_default();
        let todos = &mut config.island.widgets.todos;
        if let Some(item) = todos.get_mut(index).filter(|t| t.text == text) {
            item.done = done;
        } else {
            let mut matches = todos.iter_mut().filter(|t| t.text == text);
            if let Some(only) = matches.next()
                && matches.next().is_none()
            {
                only.done = done;
            }
        }
        Ok(config)
    })
    .map(|_| ())
}

pub fn persist_calc_state(
    path: &Path,
    line: &str,
    answer: &str,
) -> Result<(), pixel_config::ConfigError> {
    let patch = serde_json::Map::from_iter([(
        "island".into(),
        serde_json::json!({
            "widgets": {
                "calcLine": line,
                "calcAnswer": answer,
            }
        }),
    )]);
    pixel_config::update_preferences(path, patch).map(|_| ())
}

pub fn persist_clipboard_list_view(
    path: &Path,
    list_view: bool,
) -> Result<(), pixel_config::ConfigError> {
    let patch = serde_json::Map::from_iter([(
        "island".into(),
        serde_json::json!({ "clipboard": { "listView": list_view } }),
    )]);
    pixel_config::update_preferences(path, patch).map(|_| ())
}

static GLOBAL_SAVER: OnceLock<Option<ConfigSaver>> = OnceLock::new();

#[cfg(not(test))]
fn global() -> Option<&'static ConfigSaver> {
    GLOBAL_SAVER
        .get_or_init(|| ConfigSaver::spawn_for(pixel_config::default_path(), RETRY_DELAY, true))
        .as_ref()
}

#[cfg(test)]
fn global() -> Option<&'static ConfigSaver> {
    GLOBAL_SAVER.get().and_then(Option::as_ref)
}

#[cfg(not(test))]
pub fn enqueue(op: SaveOp) {
    if let Some(saver) = global() {
        saver.enqueue(op);
    }
}

pub fn confirmed_last_panel() -> Option<String> {
    global().and_then(ConfigSaver::confirmed_last_panel)
}

pub fn sync_confirmed_last_panel(key: Option<String>) {
    if let Some(saver) = global() {
        saver.sync_confirmed_last_panel(key);
    }
}

pub fn flush_and_wait(timeout: Duration) {
    if let Some(saver) = global() {
        let _ = saver.flush_and_wait(timeout);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use pixel_config::{Config, TodoItem};

    use super::*;

    fn temp_config_path(name: &str) -> Result<(PathBuf, PathBuf), std::io::Error> {
        let dir =
            std::env::temp_dir().join(format!("pixel-isla-persist-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("config.json");
        Ok((dir, path))
    }

    #[test]
    fn retry_helper_retries_once_and_reports_outcome() {
        let attempts = AtomicUsize::new(0);
        assert!(run_with_retry(Duration::ZERO, || {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("locked")
            } else {
                Ok(())
            }
        }));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        let always_fail = AtomicUsize::new(0);
        assert!(!run_with_retry(Duration::ZERO, || {
            always_fail.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>("still locked")
        }));
        assert_eq!(always_fail.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn todo_toggle_updates_only_clicked_item_even_with_duplicate_text() -> anyhow::Result<()> {
        let (dir, path) = temp_config_path("todos")?;
        let mut cfg = Config::default();
        cfg.island.widgets.todos = vec![
            TodoItem {
                text: "Llamar".into(),
                done: false,
            },
            TodoItem {
                text: "Llamar".into(),
                done: false,
            },
            TodoItem {
                text: "Enviar".into(),
                done: false,
            },
        ];
        pixel_config::save(&path, &cfg)?;

        // Screen 1 toggles index 1 ("Llamar") -> index 0 ("Llamar") must stay unchecked.
        persist_todo_toggle(&path, 1, "Llamar", true)?;
        // Screen 2 toggles index 2 ("Enviar") -> index 1 must stay checked!
        persist_todo_toggle(&path, 2, "Enviar", true)?;

        let loaded = pixel_config::load(&path)?.ok_or_else(|| anyhow::anyhow!("config missing"))?;
        assert!(!loaded.island.widgets.todos[0].done);
        assert!(loaded.island.widgets.todos[1].done);
        assert!(loaded.island.widgets.todos[2].done);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn background_saver_serializes_all_ops_confirms_panel_and_flushes_on_shutdown()
    -> anyhow::Result<()> {
        let (dir, path) = temp_config_path("saver")?;
        let mut cfg = Config::default();
        cfg.island.widgets.todos = vec![TodoItem {
            text: "Probar".into(),
            done: false,
        }];
        pixel_config::save(&path, &cfg)?;

        let saver = ConfigSaver::spawn_for(path.clone(), Duration::ZERO, false)
            .ok_or_else(|| anyhow::anyhow!("spawn saver failed"))?;
        saver.enqueue(SaveOp::LastPanel("widgets".into()));
        saver.enqueue(SaveOp::TodoToggle {
            index: 0,
            text: "Probar".into(),
            done: true,
            origin_hwnd: 0,
            seq: 1,
        });
        saver.enqueue(SaveOp::CalcState {
            line: "6*7".into(),
            answer: "42".into(),
        });
        saver.enqueue(SaveOp::ClipboardListView(true));
        assert!(saver.flush_and_wait(Duration::from_secs(2)));

        assert_eq!(saver.confirmed_last_panel().as_deref(), Some("widgets"));
        let loaded = pixel_config::load(&path)?.ok_or_else(|| anyhow::anyhow!("config missing"))?;
        assert_eq!(loaded.island.last_panel, "widgets");
        assert!(loaded.island.widgets.todos[0].done);
        assert_eq!(loaded.island.widgets.calc_line, "6*7");
        assert_eq!(loaded.island.widgets.calc_answer, "42");
        assert!(loaded.island.clipboard.list_view);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn failed_last_panel_write_does_not_mark_panel_as_confirmed() -> anyhow::Result<()> {
        // Pointing at a directory path forces save to fail cleanly on Windows.
        let dir =
            std::env::temp_dir().join(format!("pixel-isla-persist-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;

        let saver = ConfigSaver::spawn_for(dir.clone(), Duration::ZERO, false)
            .ok_or_else(|| anyhow::anyhow!("spawn saver failed"))?;
        saver.enqueue(SaveOp::LastPanel("shelf".into()));
        saver.enqueue(SaveOp::TodoToggle {
            index: 1,
            text: "Enviar".into(),
            done: true,
            origin_hwnd: 0x1234,
            seq: 7,
        });
        assert!(saver.flush_and_wait(Duration::from_secs(2)));
        assert_eq!(saver.confirmed_last_panel(), None);
        assert_eq!(
            take_todo_save_failures(0x1234),
            vec![TodoSaveFailure {
                index: 1,
                text: "Enviar".into(),
                failed_done: true,
                saved_done: false,
                seq: 7,
            }]
        );
        assert!(take_todo_save_failures(0x1234).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_failed_mark_goes_back_to_what_the_file_says() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("pixel-saved-todo-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("config.json");
        let mut config = pixel_config::Config::default();
        config.island.widgets.todos = vec![pixel_config::TodoItem {
            text: "Enviar".into(),
            done: false,
        }];
        pixel_config::save(&path, &config)?;
        // On and off, both unsaved: the file still says "not done", also when
        // the task has moved.
        assert_eq!(saved_todo_done(&path, 0, "Enviar"), Some(false));
        assert_eq!(saved_todo_done(&path, 3, "Enviar"), Some(false));
        assert_eq!(saved_todo_done(&path, 0, "Otra"), None);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
