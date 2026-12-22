//! Local HTTP API module for the island: `/notify` (a line in the island),
//! `/tile` (a live tile in the card) and `/agent` (hooks of the AI coding agents).
//!
//! A tiny server on `std::net`, listening on loopback only. It trusts nothing
//! it receives: every read is bounded in size and time, a request from a
//! browser is refused (any `Origin`, or a `Sec-Fetch-Site` other than `none`,
//! which also catches the no-cors GETs that carry no `Origin`), and a slow or
//! hostile client can neither block the interface nor keep the thread alive
//! after the module is dropped.

use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::Result;
use pixel_core::island::{
    agents::{AgentSource, RawAgentPayload},
    tiles::{TileCommand, TileItem, TileState},
    toast::PRIORITY_NOTICE,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::{
    island::{
        ids::{MSG_API, next_notice_key},
        module::{Cx, Effect, Icon, Module, TabId, Toast, ToastSize},
    },
    strings,
};

/// Headers up to 8 KiB, body up to 16 KiB.
const MAX_HEAD: usize = 8 * 1024;
const MAX_BODY: usize = 16 * 1024;
/// Agent hooks send the whole tool result: they get a larger body, and are
/// answered `204` whatever they say.
const MAX_AGENT_BODY: usize = 256 * 1024;
const MAX_TITLE: usize = 120;
const MAX_TILE_ID: usize = 64;
const MAX_TILE_TEXT: usize = 80;
const MAX_AGENT_TEXT: usize = 120;
const MAX_BODY_TEXT: usize = 300;
/// Notices waiting for the interface thread; the oldest one is dropped.
const QUEUE: usize = 16;
/// Total time one connection may take to deliver its request, and to take the answer.
const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// A read waits at most this long, so a stop request is noticed quickly.
const SLICE: Duration = Duration::from_millis(50);
/// After a 413 the unread body is drained for this long so the client still gets the answer.
const DRAIN: Duration = Duration::from_millis(500);
const BELL: char = '\u{E756}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    NoContent,
    BadRequest,
    Forbidden,
    NotFound,
    MethodNotAllowed,
    TooLarge,
}

impl Reply {
    fn status(self) -> &'static str {
        match self {
            Self::NoContent => "204 No Content",
            Self::BadRequest => "400 Bad Request",
            Self::Forbidden => "403 Forbidden",
            Self::NotFound => "404 Not Found",
            Self::MethodNotAllowed => "405 Method Not Allowed",
            Self::TooLarge => "413 Payload Too Large",
        }
    }

    fn bytes(self) -> Vec<u8> {
        format!(
            "HTTP/1.1 {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            self.status()
        )
        .into_bytes()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub title: String,
    pub body: String,
}

/// What a request asks of the island.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Incoming {
    Notice(Notice),
    Tile(TileCommand),
    Shelf(Vec<String>),
    Agent {
        source: AgentSource,
        raw: RawAgentPayload,
    },
}

/// What a request header block says, already split. Borrows the request.
struct Head<'a> {
    method: &'a str,
    target: &'a str,
    host: Option<&'a str>,
    origin: bool,
    /// The request comes from a page (`Sec-Fetch-Site` is present and not
    /// `none`, which is a URL the user typed). Browsers send that header to
    /// loopback, and a page cannot remove or forge it.
    browser: bool,
    chunked: bool,
    /// `Content-Length`, when declared and valid.
    length: Option<usize>,
    /// `Content-Length` was repeated with another value or is not a number.
    bad_length: bool,
}

/// Index of the blank line that ends the headers.
fn head_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_head(head: &[u8]) -> Result<Head<'_>, Reply> {
    let text = std::str::from_utf8(head).map_err(|_| Reply::BadRequest)?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or(Reply::BadRequest)?;
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Reply::BadRequest);
    };
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/1.") {
        return Err(Reply::BadRequest);
    }
    let mut parsed = Head {
        method,
        target,
        host: None,
        origin: false,
        browser: false,
        chunked: false,
        length: None,
        bad_length: false,
    };
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Reply::BadRequest)?;
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("origin") {
            parsed.origin = true;
        } else if name.eq_ignore_ascii_case("sec-fetch-site") {
            parsed.browser = !value.eq_ignore_ascii_case("none");
        } else if name.eq_ignore_ascii_case("host") {
            parsed.host = Some(value);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            parsed.chunked = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            match (value.parse::<usize>(), parsed.length) {
                (Ok(new), None) => parsed.length = Some(new),
                (Ok(new), Some(old)) if new == old => {}
                _ => parsed.bad_length = true,
            }
        }
    }
    Ok(parsed)
}

/// Only loopback names may address the server. A page that made the browser
/// resolve its own name to 127.0.0.1 sends no `Origin` on a plain GET, but it
/// does send that name in `Host`.
fn host_is_local(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(name, _)| name)
    };
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

/// Answers one raw request. Checks, in order: shape (400), `Origin` and
/// `Sec-Fetch-Site` (403),
/// path (404), method (405), declared size (413), content (400).
#[cfg(test)]
pub(crate) fn respond(request: &[u8]) -> (Reply, Option<Incoming>) {
    respond_with(request, &[])
}

/// `custom`: the names of the user's own agents, the only ones besides the three
/// known that `/agent` listens to.
pub(crate) fn respond_with(request: &[u8], custom: &[String]) -> (Reply, Option<Incoming>) {
    let Some(end) = head_end(request) else {
        // Headers that never end within the limit are too large, not just broken.
        let reply = if request.len() > MAX_HEAD {
            Reply::TooLarge
        } else {
            Reply::BadRequest
        };
        return (reply, None);
    };
    if end > MAX_HEAD {
        return (Reply::TooLarge, None);
    }
    let Some(head_bytes) = request.get(..end) else {
        return (Reply::BadRequest, None);
    };
    let head = match parse_head(head_bytes) {
        Ok(head) => head,
        Err(reply) => return (reply, None),
    };
    if head.origin || head.browser || head.host.is_some_and(|host| !host_is_local(host)) {
        return (Reply::Forbidden, None);
    }
    let (path, query) = head
        .target
        .split_once('?')
        .map_or((head.target, ""), |(path, query)| (path, query));
    if !matches!(path, "/notify" | "/tile" | "/agent" | "/shelf") {
        return (Reply::NotFound, None);
    }
    let is_post = head.method == "POST";
    if !is_post && head.method != "GET" {
        return (Reply::MethodNotAllowed, None);
    }
    if head.length.is_some_and(|length| length > body_limit(path)) {
        return (Reply::TooLarge, None);
    }
    let body = if is_post {
        request.get(end + 4..).unwrap_or_default()
    } else {
        &[]
    };
    match path {
        "/notify" => {
            let notice = if is_post {
                post_notice(&head, body)
            } else {
                get_notice(query)
            };
            reply_with(notice.map(Incoming::Notice))
        }
        "/tile" => {
            let tile = if is_post {
                post_tile(&head, body)
            } else {
                get_tile(query)
            };
            reply_with(tile.map(Incoming::Tile))
        }
        "/shelf" => {
            let paths = if is_post {
                post_shelf(&head, body)
            } else {
                get_shelf(query)
            };
            reply_with(paths.map(Incoming::Shelf))
        }
        // Always 204: a hook that gets an error shows it to the user.
        _ => (
            Reply::NoContent,
            is_post
                .then(|| agent_request(&head, query, body, custom))
                .flatten(),
        ),
    }
}

fn body_limit(path: &str) -> usize {
    if path == "/agent" {
        MAX_AGENT_BODY
    } else {
        MAX_BODY
    }
}

fn reply_with(incoming: Option<Incoming>) -> (Reply, Option<Incoming>) {
    match incoming {
        Some(incoming) => (Reply::NoContent, Some(incoming)),
        None => (Reply::BadRequest, None),
    }
}

/* ------------------------------------------------------------------- Shelf */

fn get_shelf(query: &str) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    for pair in query.split('&') {
        let (key, text) = pair.split_once('=').unwrap_or((pair, ""));
        if decode(key) == "path" {
            let clean = single_line(&decode(text), 400);
            if pixel_shell::clipboard_io::is_safe_local_shelf_path(&clean) {
                paths.push(clean);
            }
        }
    }
    (!paths.is_empty()).then_some(paths)
}

fn post_shelf(head: &Head<'_>, body: &[u8]) -> Option<Vec<String>> {
    let serde_json::Value::Object(object) = json_body(head, body)? else {
        return None;
    };
    let mut paths = Vec::new();
    if let Some(serde_json::Value::String(p)) = object.get("path") {
        let clean = single_line(p, 400);
        if pixel_shell::clipboard_io::is_safe_local_shelf_path(&clean) {
            paths.push(clean);
        }
    }
    if let Some(serde_json::Value::Array(arr)) = object.get("paths") {
        for item in arr {
            if let serde_json::Value::String(p) = item {
                let clean = single_line(p, 400);
                if pixel_shell::clipboard_io::is_safe_local_shelf_path(&clean) {
                    paths.push(clean);
                }
            }
        }
    }
    (!paths.is_empty()).then_some(paths)
}

/* ------------------------------------------------------------------- Tiles */

fn truthy(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// A tile needs an id, and either to be removed or to have a title or a value.
fn tile(
    id: Option<String>,
    title: Option<String>,
    value: Option<String>,
    state: Option<String>,
    remove: bool,
) -> Option<TileCommand> {
    let id = single_line(&id?, MAX_TILE_ID);
    if id.is_empty() {
        return None;
    }
    if remove {
        return Some(TileCommand::Remove { id });
    }
    let title = single_line(&title.unwrap_or_default(), MAX_TILE_TEXT);
    let value = single_line(&value.unwrap_or_default(), MAX_TILE_TEXT);
    if title.is_empty() && value.is_empty() {
        return None;
    }
    Some(TileCommand::Upsert(TileItem {
        id,
        title,
        value,
        state: TileState::parse(&state.unwrap_or_default()),
    }))
}

fn get_tile(query: &str) -> Option<TileCommand> {
    let (mut id, mut title, mut value, mut state, mut remove) = (None, None, None, None, false);
    for pair in query.split('&') {
        let (key, text) = pair.split_once('=').unwrap_or((pair, ""));
        match decode(key).as_str() {
            "id" if id.is_none() => id = Some(decode(text)),
            "title" if title.is_none() => title = Some(decode(text)),
            "value" if value.is_none() => value = Some(decode(text)),
            "state" if state.is_none() => state = Some(decode(text)),
            "remove" => remove = truthy(&decode(text)),
            _ => {}
        }
    }
    tile(id, title, value, state, remove)
}

fn post_tile(head: &Head<'_>, body: &[u8]) -> Option<TileCommand> {
    let serde_json::Value::Object(object) = json_body(head, body)? else {
        return None;
    };
    let field = |name: &str| match object.get(name) {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        // A number or a boolean is a perfectly good value: `{"value": 3}`.
        Some(serde_json::Value::Number(number)) => Some(Some(number.to_string())),
        Some(serde_json::Value::Bool(flag)) => Some(Some(flag.to_string())),
        Some(_) => None,
    };
    let remove = match object.get("remove") {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::String(text)) => truthy(text),
        _ => false,
    };
    tile(
        field("id")?,
        field("title")?,
        field("value")?,
        field("state")?,
        remove,
    )
}

fn json_body(head: &Head<'_>, body: &[u8]) -> Option<serde_json::Value> {
    if head.bad_length || head.chunked {
        return None;
    }
    let length = head.length.unwrap_or(0);
    serde_json::from_slice(body.get(..length)?).ok()
}

/* ------------------------------------------------------------------ Agents */

/// The hook payload of an agent, whatever its harness calls the fields.
fn agent_request(head: &Head<'_>, query: &str, body: &[u8], custom: &[String]) -> Option<Incoming> {
    let source = query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (decode(key) == "source").then(|| decode(value))
    })?;
    let source = AgentSource::from_query(&source, custom)?;
    let serde_json::Value::Object(object) = json_body(head, body)? else {
        return None;
    };
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| object.get(*key).and_then(serde_json::Value::as_str))
            .map(|text| single_line(text, MAX_AGENT_TEXT))
            .unwrap_or_default()
    };
    let input = object.get("tool_input").or_else(|| object.get("toolInput"));
    let file_hint = input
        .and_then(|input| {
            ["file_path", "filePath", "path", "notebook_path"]
                .iter()
                .find_map(|key| input.get(*key).and_then(serde_json::Value::as_str))
        })
        .map(|path| single_line(path, 260));
    let raw = RawAgentPayload {
        hook_event: text(&["hook_event_name", "hookEventName", "event", "type"]),
        session_id: text(&[
            "session_id",
            "sessionId",
            "conversation_id",
            "conversationId",
        ]),
        cwd: text(&["cwd", "workspace", "project_dir", "projectDir"]),
        project: text(&["project"]),
        tool_name: text(&["tool_name", "toolName", "tool"]),
        file_hint,
        message: text(&["message"]),
        notification_type: text(&["notification_type", "notificationType"]),
        status: text(&["status"]),
    };
    // An empty event says nothing worth a session.
    (!raw.hook_event.is_empty() || !raw.status.is_empty())
        .then_some(Incoming::Agent { source, raw })
}

fn get_notice(query: &str) -> Option<Notice> {
    let (mut title, mut body) = (None, None);
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match decode(key).as_str() {
            "title" if title.is_none() => title = Some(decode(value)),
            "body" if body.is_none() => body = Some(decode(value)),
            _ => {}
        }
    }
    notice(title, body)
}

fn post_notice(head: &Head<'_>, body: &[u8]) -> Option<Notice> {
    if head.bad_length || head.chunked {
        return None;
    }
    let length = head.length.unwrap_or(0);
    let body = body.get(..length)?;
    let serde_json::Value::Object(object) = serde_json::from_slice(body).ok()? else {
        return None;
    };
    let field = |name: &str| match object.get(name) {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        Some(_) => None,
    };
    notice(field("title")?, field("body")?)
}

/// A notice needs a title or a body; both are one bounded line.
fn notice(title: Option<String>, body: Option<String>) -> Option<Notice> {
    let title = single_line(&title.unwrap_or_default(), MAX_TITLE);
    let body = single_line(&body.unwrap_or_default(), MAX_BODY_TEXT);
    (!title.is_empty() || !body.is_empty()).then_some(Notice { title, body })
}

/// Bidirectional overrides are dropped (as the Windows notification path
/// does); control characters and line separators become spaces; then the text
/// is cut to `max` characters and trimmed.
fn single_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .take(max)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    flat.trim().to_owned()
}

/// Percent-decoding of a query component; `+` is a space and a malformed
/// escape stays literal.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let pair = bytes
                    .get(at + 1)
                    .zip(bytes.get(at + 2))
                    .and_then(|(&high, &low)| Some((hex(high)? << 4) | hex(low)?));
                if let Some(decoded) = pair {
                    out.push(decoded);
                    at += 3;
                    continue;
                }
                out.push(b'%');
            }
            other => out.push(other),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

/// The toast for one notice. An empty title falls back to `fallback`.
fn toast_for(notice: Notice, seconds: u32, fallback: &str) -> Toast {
    let title = if notice.title.is_empty() {
        fallback.to_owned()
    } else {
        notice.title
    };
    Toast {
        key: next_notice_key(),
        priority: PRIORITY_NOTICE,
        duration_ms: seconds.saturating_mul(1000),
        size: ToastSize::Notice,
        icon: Icon::Glyph(BELL),
        title,
        body: notice.body,
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Notifications),
        log: true,
    }
}

/* ------------------------------------------------------------------ Server */

struct Shared {
    queue: Mutex<VecDeque<Incoming>>,
    /// Names of the user's own agents, the only extra ones `/agent` listens to.
    custom: Vec<String>,
    stop: AtomicBool,
    window: isize,
    message: u32,
}

impl Shared {
    fn push(&self, incoming: Incoming) {
        {
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            while queue.len() >= QUEUE {
                // A burst of tool events must not push out a permission request
                // or a «finished»: the chatter goes first, then the oldest.
                let at = queue.iter().position(is_chatter).unwrap_or(0);
                queue.remove(at);
            }
            queue.push_back(incoming);
        }
        if self.window != 0 && self.message != 0 {
            // One message per accepted notice, never coalesced: the host may
            // drop a message while it is busy, and a flag waiting for it would
            // then silence the API for good. An extra message only finds the
            // queue empty. A dead window only makes the call fail.
            // SAFETY: Asynchronous scalar message to the island window.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(self.window as *mut _)),
                    self.message,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
    }
}

/// What can be lost in a full queue without the user missing it: an agent's
/// tool-use news (the next one says the same) and tile updates.
fn is_chatter(incoming: &Incoming) -> bool {
    match incoming {
        Incoming::Agent { raw, .. } => matches!(
            raw.hook_event.trim().to_ascii_lowercase().as_str(),
            "pretooluse" | "pre_tool_use" | "posttooluse" | "post_tool_use" | "posttoolusefailure"
        ),
        Incoming::Tile(_) => true,
        Incoming::Notice(_) | Incoming::Shelf(_) => false,
    }
}

/// How many clients are served at the same time.
const WORKERS: usize = 4;

/// The listener and its thread. Dropping it stops and joins the thread.
pub(crate) struct Server {
    shared: Arc<Shared>,
    address: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Binds `127.0.0.1:port` (0 asks the system for a free one). With a
    /// `window` and a `message`, notices post `message` to the window.
    pub(crate) fn start(
        port: u16,
        window: isize,
        message: u32,
        custom: Vec<String>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            custom,
            stop: AtomicBool::new(false),
            window,
            message,
        });
        let background = shared.clone();
        let thread = thread::Builder::new()
            .name("pixel-isla-api".into())
            .spawn(move || serve(&listener, &background))?;
        Ok(Self {
            shared,
            address,
            thread: Some(thread),
        })
    }

    #[cfg(test)]
    pub(crate) fn port(&self) -> u16 {
        self.address.port()
    }

    /// The notices received since the last call, oldest first.
    pub(crate) fn take(&self) -> Vec<Incoming> {
        self.shared
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // `accept` sleeps until a connection arrives: make one to wake it up.
        let woke = TcpStream::connect_timeout(&self.address, Duration::from_millis(500)).is_ok();
        if let Some(thread) = self.thread.take() {
            // Without the wake-up the thread may sleep in `accept` for good:
            // joining it would hang the interface. `stop` is set, so it ends
            // by itself at the next connection.
            if woke || thread.is_finished() {
                let _ = thread.join();
            } else {
                pixel_shell::log::line(
                    "No se pudo despertar el servidor de la API local de la isla al cerrarlo",
                );
            }
        }
    }
}

fn serve(listener: &TcpListener, shared: &Shared) {
    let busy = AtomicUsize::new(0);
    // The scope ends (and joins the clients) when `stop` is set: each one gives
    // up within a slice.
    thread::scope(|scope| {
        for incoming in listener.incoming() {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            match incoming {
                // A silent client must not hold up the ones behind it: each
                // gets a thread, up to `WORKERS`; beyond that the accepter
                // serves in place (slower, but nothing is dropped).
                Ok(stream) if busy.load(Ordering::Acquire) < WORKERS => {
                    busy.fetch_add(1, Ordering::AcqRel);
                    let busy = &busy;
                    let spawned = thread::Builder::new()
                        .name("pixel-isla-api-client".into())
                        .spawn_scoped(scope, move || {
                            handle(stream, shared);
                            busy.fetch_sub(1, Ordering::AcqRel);
                        });
                    if spawned.is_err() {
                        busy.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                Ok(stream) => handle(stream, shared),
                // A failing `accept` must not spin the thread.
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
    });
}

/// Why `fill` returned.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fill {
    Done,
    Closed,
    TimedOut,
    Full,
}

/// Reads into `buf` until `done` says so, the buffer reaches `limit`, the
/// peer closes, `until` passes or the server is asked to stop.
fn fill(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    until: Instant,
    stop: &AtomicBool,
    limit: usize,
    done: impl Fn(&[u8]) -> bool,
) -> Fill {
    let mut chunk = [0_u8; 1024];
    loop {
        if done(buf) {
            return Fill::Done;
        }
        if buf.len() >= limit {
            return Fill::Full;
        }
        let now = Instant::now();
        if now >= until || stop.load(Ordering::Acquire) {
            return Fill::TimedOut;
        }
        if stream
            .set_read_timeout(Some((until - now).min(SLICE)))
            .is_err()
        {
            return Fill::Closed;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Fill::Closed,
            Ok(count) => buf.extend_from_slice(chunk.get(..count).unwrap_or_default()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return Fill::Closed,
        }
    }
}

fn handle(mut stream: TcpStream, shared: &Shared) {
    let until = Instant::now() + IO_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    if !read_request(&mut stream, &mut buf, until, &shared.stop) {
        return;
    }
    let (reply, incoming) = respond_with(&buf, &shared.custom);
    if let Some(incoming) = incoming {
        shared.push(incoming);
    }
    answer(&mut stream, reply, &shared.stop);
}

/// Reads the head and the declared body into `buf`. `false`: nothing arrived,
/// so there is nobody to answer. Anything else, even a broken or too slow
/// request, is left for `respond` to judge.
fn read_request(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    until: Instant,
    stop: &AtomicBool,
) -> bool {
    let head = fill(stream, buf, until, stop, MAX_HEAD + 4, |bytes| {
        head_end(bytes).is_some()
    });
    if buf.is_empty() {
        return false;
    }
    let (Fill::Done, Some(end)) = (head, head_end(buf)) else {
        return true;
    };
    // The body is only worth reading when the head is acceptable.
    let wanted = buf
        .get(..end)
        .and_then(|bytes| parse_head(bytes).ok())
        .filter(|head| head.method == "POST" && !head.bad_length)
        .and_then(|head| {
            let path = head.target.split('?').next().unwrap_or_default();
            head.length.filter(|&length| length <= body_limit(path))
        })
        .unwrap_or(0);
    let total = end + 4 + wanted;
    // A short body (timeout, closed) is a bad request for `respond`.
    let _ = fill(stream, buf, until, stop, total, |bytes| {
        bytes.len() >= total
    });
    true
}

fn answer(stream: &mut TcpStream, reply: Reply, stop: &AtomicBool) {
    if stream.set_write_timeout(Some(IO_TIMEOUT)).is_err() {
        return;
    }
    if stream.write_all(&reply.bytes()).is_err() || stream.flush().is_err() {
        return;
    }
    if reply == Reply::TooLarge {
        // Closing with unread data would reset the connection and the client
        // might never see the 413: stop sending, drain a little, then close.
        let _ = stream.shutdown(Shutdown::Write);
        let until = Instant::now() + DRAIN;
        let mut sink = Vec::new();
        let _ = fill(stream, &mut sink, until, stop, MAX_AGENT_BODY * 2, |_| {
            false
        });
    }
}

/* ------------------------------------------------------------------ Module */

/// The module: a loopback server whose notices become toasts.
pub struct Api {
    server: Option<Server>,
}

impl Api {
    pub fn new() -> Self {
        Self { server: None }
    }
}

impl Default for Api {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Api {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        let port = cx.shared.config.api.port;
        let custom = cx.shared.config.agents.custom_agents.clone();
        match Server::start(port, cx.shared.hwnd.0 as isize, MSG_API, custom) {
            Ok(server) => self.server = Some(server),
            // A busy port only turns this module off; the island goes on.
            Err(error) => pixel_shell::log::line(&format!(
                "No se pudo abrir la API local de la isla en el puerto {port}: {error}"
            )),
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg != MSG_API {
            return Ok(());
        }
        let Some(server) = &self.server else {
            return Ok(());
        };
        let seconds = cx.shared.config.notifications.seconds;
        let fallback = strings::text().island_notice;
        for incoming in server.take() {
            match incoming {
                Incoming::Notice(notice) => cx
                    .effects
                    .push(Effect::Toast(toast_for(notice, seconds, fallback))),
                Incoming::Tile(command) => super::tiles::apply(command, cx),
                Incoming::Shelf(paths) => {
                    super::shelf::add_paths(&paths, cx);
                }
                Incoming::Agent { source, raw } => super::agents::apply(source, raw, cx),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(target: &str) -> Vec<u8> {
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:47824\r\n\r\n").into_bytes()
    }

    fn post(body: &str) -> Vec<u8> {
        format!(
            "POST /notify HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn notice(title: &str, body: &str) -> Option<Incoming> {
        Some(Incoming::Notice(Notice {
            title: title.to_owned(),
            body: body.to_owned(),
        }))
    }

    fn only_notice(incoming: Option<Incoming>) -> Option<Notice> {
        match incoming {
            Some(Incoming::Notice(notice)) => Some(notice),
            _ => None,
        }
    }

    #[test]
    fn a_get_with_a_query_notifies() {
        assert_eq!(
            respond(&get("/notify?title=Build&body=failed")),
            (Reply::NoContent, notice("Build", "failed"))
        );
    }

    #[test]
    fn a_post_with_json_notifies() {
        assert_eq!(
            respond(&post(r#"{"title":"Build","body":"failed"}"#)),
            (Reply::NoContent, notice("Build", "failed"))
        );
    }

    #[test]
    fn percent_and_plus_are_decoded() {
        assert_eq!(
            respond(&get("/notify?title=Hola%20mundo&body=a+b%C3%B1")),
            (Reply::NoContent, notice("Hola mundo", "a bñ"))
        );
        assert_eq!(
            respond(&get("/notify?title=%zz&body=50%")),
            (Reply::NoContent, notice("%zz", "50%"))
        );
    }

    #[test]
    fn only_a_title_or_only_a_body_is_enough() {
        assert_eq!(
            respond(&get("/notify?body=listo")),
            (Reply::NoContent, notice("", "listo"))
        );
        assert_eq!(
            respond(&get("/notify?title=hecho")),
            (Reply::NoContent, notice("hecho", ""))
        );
    }

    #[test]
    fn a_browser_origin_is_refused() {
        for target in ["/notify?title=a", "/tile?id=1"] {
            let request = format!(
                "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\norigin: https://example.com\r\n\r\n"
            );
            assert_eq!(respond(request.as_bytes()), (Reply::Forbidden, None));
        }
        let post = "POST /notify HTTP/1.1\r\nOrigin: null\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(respond(post.as_bytes()), (Reply::Forbidden, None));
    }

    #[test]
    fn a_no_cors_get_from_a_page_is_refused_by_fetch_metadata() {
        // `<img src>` and `fetch(.., {mode: 'no-cors'})` send no `Origin`.
        for site in ["cross-site", "same-site", "same-origin", "Cross-Site", ""] {
            let request = format!(
                "GET /notify?title=Windows&body=locked HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nSec-Fetch-Site: {site}\r\n\r\n"
            );
            assert_eq!(
                respond(request.as_bytes()),
                (Reply::Forbidden, None),
                "{site:?}"
            );
        }
        // A URL the user typed, and curl or a script, still work.
        let typed =
            "GET /notify?title=a HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nsec-fetch-site: none\r\n\r\n";
        assert_eq!(respond(typed.as_bytes()).0, Reply::NoContent);
        assert_eq!(respond(&get("/notify?title=a")).0, Reply::NoContent);
    }

    #[test]
    fn a_foreign_host_name_is_refused() {
        let request = "GET /notify?title=a HTTP/1.1\r\nHost: evil.example:47824\r\n\r\n";
        assert_eq!(respond(request.as_bytes()), (Reply::Forbidden, None));
        for host in ["localhost:47824", "127.0.0.1", "[::1]:47824", "LOCALHOST"] {
            let request = format!("GET /notify?title=a HTTP/1.1\r\nHost: {host}\r\n\r\n");
            assert_eq!(respond(request.as_bytes()).0, Reply::NoContent, "{host}");
        }
        // HTTP/1.0 clients may omit Host.
        let bare = "GET /notify?title=a HTTP/1.0\r\n\r\n";
        assert_eq!(respond(bare.as_bytes()).0, Reply::NoContent);
    }

    #[test]
    fn other_paths_are_404() {
        for target in ["/", "/tiles?id=1", "/agents", "/notify/x", "/notifyx"] {
            assert_eq!(respond(&get(target)), (Reply::NotFound, None), "{target}");
        }
    }

    #[test]
    fn other_methods_are_405() {
        for method in ["PUT", "DELETE", "HEAD", "OPTIONS", "PATCH"] {
            let request = format!("{method} /notify?title=a HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            assert_eq!(
                respond(request.as_bytes()),
                (Reply::MethodNotAllowed, None),
                "{method}"
            );
        }
        // The path is checked before the method.
        let request = "PUT /other HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        assert_eq!(respond(request.as_bytes()).0, Reply::NotFound);
    }

    #[test]
    fn an_empty_notice_is_400() {
        for request in [
            get("/notify"),
            get("/notify?title=&body="),
            get("/notify?title=%0A%09"),
            post("{}"),
            post("no es json"),
            post(r#"{"title":7}"#),
            post(r#"{"title":"a","body":["x"]}"#),
            post("[1]"),
            post(""),
        ] {
            assert_eq!(
                respond(&request),
                (Reply::BadRequest, None),
                "{}",
                String::from_utf8_lossy(&request)
            );
        }
    }

    #[test]
    fn garbage_is_400_not_a_panic() {
        let garbage: [&[u8]; 9] = [
            b"",
            b"\xff\xfe\x00",
            b"GET",
            b"GET /notify HTTP/1.1\r\nHost: 127.0.0.1\r\n",
            b"\r\n\r\n",
            b"GET /notify\r\n\r\n",
            b"GET /notify HTTP/1.1 extra\r\n\r\n",
            b"GET /notify HTTP/1.1\r\nno colon here\r\n\r\n",
            b"GET /notify HTTP/1.1\r\n\xff: x\r\n\r\n",
        ];
        for request in garbage {
            assert_eq!(respond(request), (Reply::BadRequest, None), "{request:?}");
        }
    }

    #[test]
    fn a_post_shorter_than_declared_is_400() {
        let request = "POST /notify HTTP/1.1\r\nContent-Length: 40\r\n\r\n{\"title\":\"a\"}";
        assert_eq!(respond(request.as_bytes()), (Reply::BadRequest, None));
        let bad = "POST /notify HTTP/1.1\r\nContent-Length: abc\r\n\r\n{\"title\":\"a\"}";
        assert_eq!(respond(bad.as_bytes()), (Reply::BadRequest, None));
        let chunked = "POST /notify HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert_eq!(respond(chunked.as_bytes()), (Reply::BadRequest, None));
    }

    #[test]
    fn a_declared_body_over_the_limit_is_413() {
        let request = "POST /notify HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 20000\r\n\r\n{}";
        assert_eq!(respond(request.as_bytes()), (Reply::TooLarge, None));
        let huge = format!("GET /notify HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(9000));
        assert_eq!(respond(huge.as_bytes()), (Reply::TooLarge, None));
        let endless = format!("GET /notify HTTP/1.1\r\nX: {}", "a".repeat(9000));
        assert_eq!(respond(endless.as_bytes()), (Reply::TooLarge, None));
    }

    #[test]
    fn fields_are_single_line_and_bounded() {
        let title = "t\n\t\r".repeat(125);
        let body = "é\u{2028}x\u{7}".repeat(200);
        let request = post(&format!(
            "{{\"title\":{},\"body\":{}}}",
            serde_json::Value::String(title),
            serde_json::Value::String(body)
        ));
        let (reply, notice) = respond(&request);
        assert_eq!(reply, Reply::NoContent);
        let notice = only_notice(notice).unwrap_or(Notice {
            title: String::new(),
            body: String::new(),
        });
        assert!(notice.title.chars().count() <= 120 && !notice.title.is_empty());
        assert!(notice.body.chars().count() <= 300 && !notice.body.is_empty());
        for text in [&notice.title, &notice.body] {
            assert!(!text.chars().any(|c| c.is_control() || c == '\u{2028}'));
        }

        let long = format!("/notify?title={}", "x".repeat(500));
        let (_, notice) = respond(&get(&long));
        assert_eq!(
            only_notice(notice).map(|n| n.title.chars().count()),
            Some(120)
        );
    }

    #[test]
    fn bidirectional_overrides_are_dropped() {
        let target = "/notify?title=%E2%80%AEtxt.exe%E2%81%A6x&body=a%E2%80%AAb";
        let (_, notice) = respond(&get(target));
        assert_eq!(notice, self::notice("txt.exex", "ab"));
    }

    #[test]
    fn hostile_text_never_panics() {
        let weird = "\u{202E}مرحبا%00%ff%e2%82";
        let (reply, notice) = respond(&get(&format!("/notify?title={weird}&body={weird}")));
        assert_eq!(reply, Reply::NoContent);
        assert!(only_notice(notice).is_some_and(|n| {
            !n.title.chars().any(char::is_control) && !n.title.contains('\u{202E}')
        }));
    }

    #[test]
    fn a_notice_becomes_a_logged_toast() {
        let toast = toast_for(
            Notice {
                title: String::new(),
                body: "listo".to_owned(),
            },
            5,
            "Aviso",
        );
        assert_eq!(
            (toast.title.as_str(), toast.body.as_str()),
            ("Aviso", "listo")
        );
        assert_eq!((toast.priority, toast.duration_ms), (PRIORITY_NOTICE, 5000));
        assert!(matches!(toast.size, ToastSize::Notice));
        assert!(matches!(toast.icon, Icon::Glyph('\u{E756}')));
        assert_eq!(toast.open_tab, Some(TabId::Notifications));
        assert!(toast.log && toast.meter.is_none());

        let named = toast_for(
            Notice {
                title: "Build".to_owned(),
                body: String::new(),
            },
            u32::MAX,
            "Aviso",
        );
        assert_eq!(named.title, "Build");
        assert_eq!(named.duration_ms, u32::MAX);
        assert_ne!(named.key, toast.key);
    }

    /// Sends `request` to a local server and returns everything it answers.
    fn exchange(port: u16, request: &[u8]) -> io::Result<String> {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.write_all(request)?;
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        Ok(answer)
    }

    #[test]
    fn the_server_answers_on_loopback_and_stops_on_drop() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let port = server.port();
        assert!(server.address.ip().is_loopback());
        let answer = exchange(port, &get("/notify?title=a"))?;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        assert!(answer.contains("Content-Length: 0") && answer.contains("Connection: close"));
        assert_eq!(server.take().len(), 1);
        assert!(server.take().is_empty());

        let started = Instant::now();
        drop(server);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(
            TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                Duration::from_millis(500)
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn errors_come_back_over_the_wire() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let port = server.port();
        let cases: [(&[u8], &str); 5] = [
            (b"GET /nada HTTP/1.1\r\n\r\n", "HTTP/1.1 404"),
            (b"PUT /notify HTTP/1.1\r\n\r\n", "HTTP/1.1 405"),
            (b"GET /notify HTTP/1.1\r\n\r\n", "HTTP/1.1 400"),
            (
                b"GET /notify?title=a HTTP/1.1\r\nOrigin: x\r\n\r\n",
                "HTTP/1.1 403",
            ),
            (
                b"POST /notify HTTP/1.1\r\nContent-Length: 99999\r\n\r\n",
                "HTTP/1.1 413",
            ),
        ];
        for (request, expected) in cases {
            let answer = exchange(port, request)?;
            assert!(answer.starts_with(expected), "{answer}");
        }
        assert!(server.take().is_empty());
        Ok(())
    }

    #[test]
    fn a_post_split_in_pieces_is_assembled() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.write_all(b"POST /notify HTTP/1.1\r\nContent-Le")?;
        thread::sleep(Duration::from_millis(60));
        stream.write_all(b"ngth: 15\r\n\r\n{\"title\"")?;
        thread::sleep(Duration::from_millis(60));
        stream.write_all(b":\"abc\"}")?;
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        assert_eq!(
            server.take(),
            vec![Incoming::Notice(Notice {
                title: "abc".to_owned(),
                body: String::new()
            })]
        );
        Ok(())
    }

    #[test]
    fn an_oversized_head_is_413_without_reading_it_all() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let mut request = b"GET /notify HTTP/1.1\r\nX: ".to_vec();
        request.extend(std::iter::repeat_n(b'a', 12_000));
        let answer = exchange(server.port(), &request)?;
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
        Ok(())
    }

    #[test]
    fn dropping_the_server_does_not_wait_for_hostile_clients() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))?;
        // A client that sends one byte and then nothing.
        let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))?;
        slow.write_all(b"G")?;
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        drop(server);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "dropping waited {:?}",
            started.elapsed()
        );
        drop((silent, slow));
        Ok(())
    }

    #[test]
    fn a_silent_client_does_not_hold_up_the_next_one() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let port = server.port();
        let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        let started = Instant::now();
        let answer = exchange(port, &get("/notify?title=a"))?;
        assert!(answer.starts_with("HTTP/1.1 204"), "{answer}");
        let waited = started.elapsed();
        assert!(waited < Duration::from_millis(500), "{waited:?}");
        drop(silent);
        Ok(())
    }

    #[test]
    fn a_full_queue_drops_tool_chatter_before_a_permission_request() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        let agent = |hook: &str, id: usize| Incoming::Agent {
            source: AgentSource::Claude,
            raw: RawAgentPayload {
                hook_event: hook.into(),
                session_id: id.to_string(),
                ..Default::default()
            },
        };
        server.shared.push(agent("PermissionRequest", 0));
        for n in 1..60 {
            server.shared.push(agent("PreToolUse", n));
        }
        let taken = server.take();
        assert_eq!(taken.len(), QUEUE);
        let hooks: Vec<&str> = taken
            .iter()
            .filter_map(|i| match i {
                Incoming::Agent { raw, .. } => Some(raw.hook_event.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(hooks.first(), Some(&"PermissionRequest"), "{hooks:?}");
        Ok(())
    }

    #[test]
    fn a_burst_never_grows_the_queue_past_its_capacity() -> io::Result<()> {
        let server = Server::start(0, 0, 0, Vec::new())?;
        for n in 0..40 {
            server.shared.push(Incoming::Notice(Notice {
                title: n.to_string(),
                body: String::new(),
            }));
        }
        let taken = server.take();
        assert_eq!(taken.len(), QUEUE);
        let title = |incoming: Option<&Incoming>| match incoming {
            Some(Incoming::Notice(n)) => Some(n.title.clone()),
            _ => None,
        };
        assert_eq!(title(taken.last()).as_deref(), Some("39"));
        assert_eq!(title(taken.first()).as_deref(), Some("24"));
        Ok(())
    }

    #[test]
    fn a_busy_port_is_an_error_not_a_panic() -> io::Result<()> {
        let first = Server::start(0, 0, 0, Vec::new())?;
        assert!(Server::start(first.port(), 0, 0, Vec::new()).is_err());
        Ok(())
    }

    fn tile_post(body: &str) -> Vec<u8> {
        format!(
            "POST /tile HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn upsert(id: &str, title: &str, value: &str, state: TileState) -> Option<Incoming> {
        Some(Incoming::Tile(TileCommand::Upsert(TileItem {
            id: id.to_owned(),
            title: title.to_owned(),
            value: value.to_owned(),
            state,
        })))
    }

    #[test]
    fn a_tile_comes_by_get_or_post_and_goes_by_remove() {
        // The usual shapes of a tile.
        assert_eq!(
            respond(&get("/tile?id=ci&title=main&value=passing&state=ok")),
            (
                Reply::NoContent,
                upsert("ci", "main", "passing", TileState::Ok)
            )
        );
        assert_eq!(
            respond(&tile_post(r#"{"id":"ci","title":"main","value":3}"#)),
            (
                Reply::NoContent,
                upsert("ci", "main", "3", TileState::Normal)
            )
        );
        for request in [
            get("/tile?id=ci&remove=true"),
            tile_post(r#"{"id":"ci","remove":true}"#),
        ] {
            assert_eq!(
                respond(&request),
                (
                    Reply::NoContent,
                    Some(Incoming::Tile(TileCommand::Remove {
                        id: "ci".to_owned()
                    }))
                )
            );
        }
    }

    #[test]
    fn a_tile_needs_an_id_and_something_to_show() {
        for request in [
            get("/tile"),
            get("/tile?title=a"),
            get("/tile?id=ci"),
            get("/tile?id=%20&title=a"),
            tile_post("{}"),
            tile_post(r#"{"id":"x"}"#),
            tile_post(r#"{"id":["x"],"title":"a"}"#),
            tile_post("no es json"),
        ] {
            assert_eq!(
                respond(&request),
                (Reply::BadRequest, None),
                "{}",
                String::from_utf8_lossy(&request)
            );
        }
    }

    fn agent_post(source: &str, body: &str) -> Vec<u8> {
        format!(
            "POST /agent?source={source} HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn a_claude_hook_payload_becomes_an_agent_event() {
        let body = r#"{"session_id":"abc","cwd":"C:\\Users\\demo\\proyecto-prueba","hook_event_name":"PermissionRequest","tool_name":"Edit","tool_input":{"file_path":"C:\\x\\main.rs"}}"#;
        let (reply, incoming) = respond(&agent_post("claude", body));
        assert_eq!(reply, Reply::NoContent);
        let Some(Incoming::Agent { source, raw }) = incoming else {
            panic!("expected an agent event");
        };
        assert_eq!(source, AgentSource::Claude);
        assert_eq!(raw.hook_event, "PermissionRequest");
        assert_eq!(raw.session_id, "abc");
        assert_eq!(raw.tool_name, "Edit");
        assert_eq!(raw.file_hint.as_deref(), Some("C:\\x\\main.rs"));
        assert!(raw.cwd.ends_with("proyecto-prueba"));
    }

    #[test]
    fn agent_requests_are_always_204_but_only_known_agents_count() {
        // Unknown agent, no body, bad JSON, GET: the hook never sees an error.
        for request in [
            agent_post("desconocido", r#"{"hook_event_name":"Stop"}"#),
            agent_post("claude", "no es json"),
            agent_post("claude", "{}"),
            agent_post("", r#"{"hook_event_name":"Stop"}"#),
            get("/agent?source=claude"),
        ] {
            assert_eq!(
                respond(&request),
                (Reply::NoContent, None),
                "{}",
                String::from_utf8_lossy(&request)
            );
        }
        // A custom agent counts only when the user added it by name.
        let request = agent_post("mi-bot", r#"{"hook_event_name":"Stop"}"#);
        assert_eq!(respond_with(&request, &[]).1, None);
        let custom = ["Mi-Bot".to_owned()];
        assert!(matches!(
            respond_with(&request, &custom).1,
            Some(Incoming::Agent {
                source: AgentSource::Custom(_),
                ..
            })
        ));
    }

    #[test]
    fn a_big_tool_result_is_read_for_agents_but_refused_for_the_rest() {
        let big = format!(
            r#"{{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":"{}"}}"#,
            "x".repeat(100_000)
        );
        assert!(matches!(
            respond(&agent_post("codex", &big)).1,
            Some(Incoming::Agent { .. })
        ));
        let request = format!(
            "POST /notify HTTP/1.1\r\nContent-Length: {}\r\n\r\n{big}",
            big.len()
        );
        assert_eq!(respond(request.as_bytes()).0, Reply::TooLarge);
    }

    #[test]
    fn shelf_endpoint_accepts_get_and_post_and_rejects_empty() {
        let (reply, incoming) = respond(&get("/shelf?path=C%3A%5Crenders%5Cfinal.mp4"));
        assert_eq!(reply, Reply::NoContent);
        assert_eq!(
            incoming,
            Some(Incoming::Shelf(vec![r"C:\renders\final.mp4".into()]))
        );

        let body = r#"{"paths":["C:\\tmp\\a.png","C:\\tmp\\b.txt"]}"#;
        let req = format!(
            "POST /shelf HTTP/1.1\r\nHost: 127.0.0.1:47824\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (reply, incoming) = respond(req.as_bytes());
        assert_eq!(reply, Reply::NoContent);
        assert_eq!(
            incoming,
            Some(Incoming::Shelf(vec![
                r"C:\tmp\a.png".into(),
                r"C:\tmp\b.txt".into()
            ]))
        );

        assert_eq!(respond(&get("/shelf")).0, Reply::BadRequest);
        // Reject UNC network paths, extended prefixes, and relative paths (I7).
        assert_eq!(
            respond(&get("/shelf?path=%5C%5Cservidor%5Crecurso%5Cx.txt")).0,
            Reply::BadRequest
        );
        assert_eq!(
            respond(&get("/shelf?path=%5C%5C%3F%5CC%3A%5Cx.txt")).0,
            Reply::BadRequest
        );
        assert_eq!(
            respond(&get("/shelf?path=relativa%5Cx.txt")).0,
            Reply::BadRequest
        );
    }
}
