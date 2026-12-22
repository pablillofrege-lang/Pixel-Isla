//! Windows UserNotificationListener bridge for the island.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use windows::{
    Foundation::TypedEventHandler,
    UI::Notifications::{
        KnownNotificationBindings,
        Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
        NotificationKinds, UserNotification,
    },
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::RuntimeType,
};
use windows_future::{AsyncOperationCompletedHandler, IAsyncOperation};

const TITLE_LIMIT: usize = 120;
const BODY_LIMIT: usize = 300;
const MAX_QUEUED: usize = 32;
const ASYNC_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_WAIT: Duration = Duration::from_secs(2);
const MAX_RETRIES: u8 = 5;

const ACCESS_NO_IDENTITY: u8 = 0;
const ACCESS_UNSPECIFIED: u8 = 1;
const ACCESS_DENIED: u8 = 2;
const ACCESS_ALLOWED: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    NoIdentity,
    Unspecified,
    Denied,
    Allowed,
}

impl Access {
    fn to_u8(self) -> u8 {
        match self {
            Self::NoIdentity => ACCESS_NO_IDENTITY,
            Self::Unspecified => ACCESS_UNSPECIFIED,
            Self::Denied => ACCESS_DENIED,
            Self::Allowed => ACCESS_ALLOWED,
        }
    }

    fn from_u8(raw: u8) -> Self {
        match raw {
            ACCESS_NO_IDENTITY => Self::NoIdentity,
            ACCESS_UNSPECIFIED => Self::Unspecified,
            ACCESS_ALLOWED => Self::Allowed,
            _ => Self::Denied,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub id: u32,
    pub app: String,
    pub app_id: String,
    pub title: String,
    pub body: String,
    pub at_unix: u64,
}

#[must_use]
pub fn notice_text(lines: &[String]) -> (String, String) {
    let mut cleaned = lines
        .iter()
        .map(|line| clean_line(line))
        .filter(|line| !line.is_empty());
    let Some(first) = cleaned.next() else {
        return (String::new(), String::new());
    };
    let title = truncate(&first, TITLE_LIMIT);
    let body_raw: Vec<String> = cleaned.collect();
    let body = if body_raw.is_empty() {
        String::new()
    } else {
        truncate(&body_raw.join(" — "), BODY_LIMIT)
    };
    (title, body)
}

fn clean_line(text: &str) -> String {
    text.chars()
        // Bidirectional overrides can visually reorder someone else's text.
        .filter(|ch| !matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .map(|ch| {
            if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                ch
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn access_from(raw: i32) -> Access {
    match raw {
        0 => Access::Unspecified,
        1 => Access::Allowed,
        _ => Access::Denied,
    }
}

struct Seen {
    ids: HashSet<u32>,
}

impl Seen {
    fn baseline(ids: &[u32]) -> Self {
        Self {
            ids: ids.iter().copied().collect(),
        }
    }

    fn fresh(&mut self, current: &[u32]) -> Vec<u32> {
        let mut next = HashSet::with_capacity(current.len());
        let mut added = Vec::new();
        for &id in current {
            if next.insert(id) && !self.ids.contains(&id) {
                added.push(id);
            }
        }
        self.ids = next;
        added
    }
}

/// The first successful read is the baseline: what was already in the Action
/// Center is never announced.
fn newly_seen(seen: &mut Option<Seen>, current: &[u32]) -> Vec<u32> {
    match seen {
        Some(seen) => seen.fresh(current),
        None => {
            *seen = Some(Seen::baseline(current));
            Vec::new()
        }
    }
}

struct State {
    access: AtomicU8,
    window: AtomicIsize,
    message: u32,
    stop: AtomicBool,
    notices: Mutex<Vec<Notice>>,
}

impl State {
    fn load_access(&self) -> Access {
        Access::from_u8(self.access.load(Ordering::Acquire))
    }

    fn store_access(&self, access: Access) -> Access {
        Access::from_u8(self.access.swap(access.to_u8(), Ordering::AcqRel))
    }
}

struct Active {
    state: Arc<State>,
    wake: SyncSender<()>,
    requesting: Arc<AtomicBool>,
}

pub struct Listener {
    active: Option<Active>,
}

impl Listener {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Self {
        if !crate::identity::has_package_identity() {
            return Self { active: None };
        }

        let state = Arc::new(State {
            access: AtomicU8::new(Access::Unspecified.to_u8()),
            window: AtomicIsize::new(window),
            message,
            stop: AtomicBool::new(false),
            notices: Mutex::new(Vec::new()),
        });
        let (wake, inbox) = mpsc::sync_channel(1);
        let worker_state = state.clone();
        let worker_wake = wake.clone();

        if let Err(error) = thread::Builder::new()
            .name("pixel-isla-notify".into())
            .spawn(move || {
                crate::power::set_thread_efficiency(true);
                // SAFETY: Dedicated worker thread; all WinRT objects are dropped
                // inside `run` before `RoUninitialize` runs.
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok() {
                    run(&worker_state, &worker_wake, &inbox);
                    unsafe { RoUninitialize() };
                } else {
                    crate::log::line("isla: no se pudo iniciar WinRT para notificaciones");
                }
            })
        {
            crate::log::line(&format!(
                "isla: no se pudo crear el hilo de notificaciones: {error}"
            ));
            return Self { active: None };
        }

        Self {
            active: Some(Active {
                state,
                wake,
                requesting: Arc::new(AtomicBool::new(false)),
            }),
        }
    }

    #[must_use]
    pub fn access(&self) -> Access {
        self.active
            .as_ref()
            .map_or(Access::NoIdentity, |active| active.state.load_access())
    }

    pub fn request_access(&self) {
        let Some(active) = &self.active else {
            return;
        };
        if active.state.load_access() == Access::Allowed {
            return;
        }
        if active.requesting.swap(true, Ordering::AcqRel) {
            return;
        }

        let operation = match UserNotificationListener::Current()
            .and_then(|listener| listener.RequestAccessAsync())
        {
            Ok(operation) => operation,
            Err(error) => {
                active.requesting.store(false, Ordering::Release);
                crate::log::line(&format!(
                    "isla: no se pudo pedir permiso de notificaciones: {error}"
                ));
                return;
            }
        };

        let state = active.state.clone();
        let wake = active.wake.clone();
        let requesting = active.requesting.clone();
        let attached = operation.SetCompleted(&AsyncOperationCompletedHandler::<
            UserNotificationListenerAccessStatus,
        >::new(move |op, _| {
            requesting.store(false, Ordering::Release);
            if let Some(op) = op.as_ref()
                && let Ok(status) = op.GetResults()
            {
                state.store_access(access_from(status.0));
                let _ = wake.try_send(());
                post_message(&state);
            }
            Ok(())
        }));

        if let Err(error) = attached {
            active.requesting.store(false, Ordering::Release);
            crate::log::line(&format!(
                "isla: no se pudo esperar el permiso de notificaciones: {error}"
            ));
        }
    }

    #[must_use]
    pub fn take(&self) -> Vec<Notice> {
        let Some(active) = &self.active else {
            return Vec::new();
        };
        let mut queue = active
            .state
            .notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *queue)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(active) = &self.active {
            // Never join here: the worker may be waiting on a 3 s WinRT async call.
            active.state.window.store(0, Ordering::Release);
            active.state.stop.store(true, Ordering::Release);
            let _ = active.wake.try_send(());
        }
    }
}

fn run(state: &State, wake: &SyncSender<()>, inbox: &Receiver<()>) {
    let listener = match UserNotificationListener::Current() {
        Ok(listener) => listener,
        Err(error) => {
            crate::log::line(&format!(
                "isla: no se pudo abrir el lector de notificaciones: {error}"
            ));
            return;
        }
    };

    let mut token: Option<i64> = None;
    let mut seen: Option<Seen> = None;
    let mut failed_subscribe = false;
    let mut retries = 0u8;

    while !state.stop.load(Ordering::Acquire) {
        // Read on every wake: the user can change it in Windows Settings.
        if let Ok(status) = listener.GetAccessStatus() {
            let next = access_from(status.0);
            if state.store_access(next) != next {
                post_message(state);
            }
        }

        let mut read_failed = false;
        if state.load_access() != Access::Allowed {
            seen = None;
        } else if !failed_subscribe {
            // Subscribe before the first read, so nothing falls between the two.
            if token.is_none() {
                let wake_cb = wake.clone();
                match listener.NotificationChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = wake_cb.try_send(());
                    Ok(())
                })) {
                    Ok(registered) => token = Some(registered),
                    Err(error) => {
                        crate::log::line(&format!(
                            "isla: no se pudo suscribir a las notificaciones de Windows: {error}"
                        ));
                        failed_subscribe = true;
                    }
                }
            }
            if token.is_some() {
                match fetch_notifications(&listener) {
                    Some(items) => {
                        retries = 0;
                        announce(state, &mut seen, items);
                    }
                    None => read_failed = true,
                }
            }
        }

        if read_failed && retries < MAX_RETRIES {
            retries += 1;
            if inbox.recv_timeout(RETRY_WAIT) == Err(RecvTimeoutError::Disconnected) {
                break;
            }
        } else if inbox.recv().is_err() {
            break;
        }
    }

    if let Some(token) = token {
        let _ = listener.RemoveNotificationChanged(token);
    }
}

fn announce(state: &State, seen: &mut Option<Seen>, items: Vec<(u32, UserNotification)>) {
    let ids: Vec<u32> = items.iter().map(|(id, _)| *id).collect();
    let fresh = newly_seen(seen, &ids);
    let mut by_id: HashMap<u32, UserNotification> = items.into_iter().collect();
    let incoming: Vec<Notice> = fresh
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .filter_map(|item| read_notice(&item))
        .collect();
    if incoming.is_empty() {
        return;
    }
    let mut queue = state.notices.lock().unwrap_or_else(PoisonError::into_inner);
    push_capped(&mut queue, incoming);
    drop(queue);
    post_message(state);
}

fn fetch_notifications(
    listener: &UserNotificationListener,
) -> Option<Vec<(u32, UserNotification)>> {
    let operation = listener
        .GetNotificationsAsync(NotificationKinds::Toast)
        .ok()?;
    let list = complete_with_timeout(operation, ASYNC_TIMEOUT)?;
    let mut items = Vec::new();
    for item in list {
        if let Ok(id) = item.Id() {
            items.push((id, item));
        }
    }
    Some(items)
}

fn read_notice(item: &UserNotification) -> Option<Notice> {
    let id = item.Id().ok()?;
    let app_info = item.AppInfo().ok();
    let app = app_info
        .as_ref()
        .and_then(|info| info.DisplayInfo().ok())
        .and_then(|display| display.DisplayName().ok())
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let app_id = app_info
        .as_ref()
        .and_then(|info| info.AppUserModelId().ok())
        .map(|id| id.to_string_lossy())
        .unwrap_or_default();

    let mut lines = Vec::new();
    if let Ok(binding_name) = KnownNotificationBindings::ToastGeneric()
        && let Ok(notification) = item.Notification()
        && let Ok(visual) = notification.Visual()
        && let Ok(binding) = visual.GetBinding(&binding_name)
        && let Ok(elements) = binding.GetTextElements()
    {
        for element in elements {
            if let Ok(text) = element.Text() {
                lines.push(text.to_string_lossy());
            }
        }
    }

    let (title, body) = notice_text(&lines);
    let at_unix = item
        .CreationTime()
        .map(|dt| filetime_to_unix(dt.UniversalTime))
        .unwrap_or_else(|_| current_unix());

    Some(Notice {
        id,
        app,
        app_id,
        title,
        body,
        at_unix,
    })
}

fn push_capped(queue: &mut Vec<Notice>, incoming: Vec<Notice>) {
    queue.extend(incoming);
    if queue.len() > MAX_QUEUED {
        let excess = queue.len() - MAX_QUEUED;
        queue.drain(..excess);
    }
}

fn filetime_to_unix(universal_time: i64) -> u64 {
    const UNIX_EPOCH_100NS: i64 = 116_444_736_000_000_000;
    if universal_time <= UNIX_EPOCH_100NS {
        return current_unix();
    }
    ((universal_time - UNIX_EPOCH_100NS) / 10_000_000) as u64
}

fn current_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn post_message(state: &State) {
    let raw = state.window.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: The owner zeroes `window` on Drop before the HWND is destroyed.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(raw as *mut _)),
                state.message,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

fn complete_with_timeout<T: RuntimeType>(
    operation: IAsyncOperation<T>,
    timeout: Duration,
) -> Option<T> {
    let (send, receive) = mpsc::channel();
    operation
        .SetCompleted(&AsyncOperationCompletedHandler::<T>::new(move |_, _| {
            let _ = send.send(());
            Ok(())
        }))
        .ok()?;
    match receive.recv_timeout(timeout) {
        Ok(()) => operation.GetResults().ok(),
        Err(_) => {
            let _ = operation.Cancel();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_text_is_single_line_and_bounded() {
        let text = |lines: &[&str]| {
            notice_text(&lines.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        assert_eq!(
            text(&["Ana", "Hola", "¿Vienes?"]),
            ("Ana".into(), "Hola — ¿Vienes?".into())
        );
        assert_eq!(text(&[]), (String::new(), String::new()));
        assert_eq!(text(&["", "  ", "Solo"]), ("Solo".into(), String::new()));
        let (title, body) = text(&[&"t".repeat(500), &"b\nb\t".repeat(200)]);
        assert!(title.chars().count() == 120 && title.ends_with('…'));
        assert!(body.chars().count() <= 300 && !body.contains(['\n', '\t']));
        assert_eq!(
            text(&["uno\u{2028}dos\u{2029}tres", "a\u{202E}b\u{2066}c"]),
            ("uno dos tres".into(), "abc".into())
        );
    }

    #[test]
    fn only_notifications_not_seen_before_are_new() {
        let mut seen = Seen::baseline(&[1, 2]);
        assert_eq!(seen.fresh(&[1, 2, 3]), [3]);
        assert!(seen.fresh(&[2, 3]).is_empty());
        assert_eq!(seen.fresh(&[2, 3, 1]), [1]);
    }

    #[test]
    fn the_first_successful_read_announces_nothing() {
        let mut seen = None;
        assert!(newly_seen(&mut seen, &[1, 2]).is_empty());
        assert_eq!(newly_seen(&mut seen, &[1, 2, 3]), [3]);
    }

    #[test]
    fn windows_access_status_is_mapped() {
        assert_eq!(access_from(0), Access::Unspecified);
        assert_eq!(access_from(1), Access::Allowed);
        assert_eq!(access_from(2), Access::Denied);
        assert_eq!(access_from(7), Access::Denied);
    }

    #[test]
    fn without_identity_nothing_starts() {
        if crate::identity::has_package_identity() {
            return;
        }
        let listener = Listener::start(0, 0);
        assert_eq!(listener.access(), Access::NoIdentity);
        assert!(listener.take().is_empty());
        listener.request_access();
    }

    #[test]
    fn queue_keeps_the_newest_32_notices() {
        let mut queue = Vec::new();
        let batch: Vec<Notice> = (0..40)
            .map(|id| Notice {
                id,
                app: "App".into(),
                app_id: String::new(),
                title: format!("Title {id}"),
                body: String::new(),
                at_unix: u64::from(id),
            })
            .collect();
        push_capped(&mut queue, batch);
        assert_eq!(queue.len(), MAX_QUEUED);
        assert_eq!(queue.first().map(|n| n.id), Some(8));
        assert_eq!(queue.last().map(|n| n.id), Some(39));
    }
}
