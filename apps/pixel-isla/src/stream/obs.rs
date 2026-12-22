//! The link to OBS Studio: a WebSocket on this PC (127.0.0.1 only) that gives
//! the state (recording, live, scene) and toggles recording and streaming.
//! Nothing connects unless the option is on; while OBS is not running the
//! client retries every few seconds without making noise.
//!
//! The thread never ticks: connected, it blocks in `read` until OBS says
//! something (shortcuts write to the socket themselves, `Drop` shuts it); not
//! connected, it rests on a condition variable between attempts.

use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::{Arc, Mutex, PoisonError},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use pixel_core::stream::{
    hash::base64_encode,
    obs::{self, Message, ObsState},
    websocket::{self, FrameReader, Incoming, Opcode},
};

use super::{Notify, StopGate};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObsSettings {
    pub port: u16,
    pub password: String,
    /// Use the port and password OBS itself keeps.
    pub auto: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Trying to reach OBS.
    Connecting,
    Connected,
    /// Nothing answers on the port: OBS is closed or its server is off.
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Record,
    Stream,
}

impl Toggle {
    fn request(self) -> &'static str {
        match self {
            Toggle::Record => "ToggleRecord",
            Toggle::Stream => "ToggleStream",
        }
    }
}

struct Shared {
    state: Mutex<ObsState>,
    link: Mutex<Link>,
    /// Toggles asked while OBS was not connected: sent on connecting if still fresh.
    pending: Mutex<VecDeque<(Toggle, Instant)>>,
    /// The connected socket, for shortcuts to write to.
    writer: Mutex<Option<TcpStream>>,
    gate: StopGate,
    started: Instant,
}

/// A toggle asked this long ago is no longer what the user wants.
const PENDING_MAX: Duration = Duration::from_secs(5);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct ObsClient {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl ObsClient {
    /// Starts the client thread.
    ///
    /// # Errors
    /// If the thread cannot start.
    pub fn start(settings: ObsSettings, notify: Notify) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(ObsState::default()),
            link: Mutex::new(Link::Connecting),
            pending: Mutex::new(VecDeque::new()),
            writer: Mutex::new(None),
            gate: StopGate::default(),
            started: Instant::now(),
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("pixel-isla-obs".into())
            .spawn(move || run(&worker, &settings, notify))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn state(&self) -> ObsState {
        lock(&self.shared.state).clone()
    }

    #[cfg(test)]
    #[must_use]
    pub fn link(&self) -> Link {
        *lock(&self.shared.link)
    }

    /// Milliseconds on the clock `ObsState::label` expects.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.shared.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Asks OBS to toggle recording or streaming. Connected, it is written to
    /// the socket right now; otherwise it waits (briefly) for the connection.
    pub fn toggle(&self, what: Toggle) {
        if *lock(&self.shared.link) == Link::Connected && send_now(&self.shared, what) {
            return;
        }
        let mut queue = lock(&self.shared.pending);
        queue.retain(|(_, at)| at.elapsed() < PENDING_MAX);
        if queue.len() < 4 {
            queue.push_back((what, Instant::now()));
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn wakeups(&self) -> u64 {
        self.shared.gate.wakeups()
    }
}

impl Drop for ObsClient {
    fn drop(&mut self) {
        self.shared.gate.stop_and_join(self.thread.take());
    }
}

/// Where OBS keeps its WebSocket server settings.
fn obs_config_path() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        std::path::Path::new(&appdata)
            .join("obs-studio")
            .join("plugin_config")
            .join("obs-websocket")
            .join("config.json"),
    )
}

/// The port and password to use: OBS's own when asked and readable, else the saved ones.
fn resolve(settings: &ObsSettings) -> (u16, String) {
    if settings.auto
        && let Some(path) = obs_config_path()
        && let Ok(text) = std::fs::read_to_string(path)
        && let Some(found) = obs::parse_obs_server_config(&text)
    {
        return found;
    }
    (settings.port, settings.password.clone())
}

/// Whether OBS Studio seems to be installed (for the settings' status chip).
#[must_use]
pub fn installed() -> bool {
    let program_files = std::env::var_os("ProgramFiles");
    let local = std::env::var_os("LOCALAPPDATA");
    [program_files, local].into_iter().flatten().any(|base| {
        std::path::Path::new(&base)
            .join("obs-studio")
            .join("bin")
            .join("64bit")
            .join("obs64.exe")
            .is_file()
    }) || obs_config_path().is_some_and(|path| path.is_file())
}

fn run(shared: &Shared, settings: &ObsSettings, notify: Notify) {
    let mut wait_ms = 3_000;
    while !shared.gate.stopped() {
        let (port, password) = resolve(settings);
        *lock(&shared.link) = Link::Connecting;
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        match TcpStream::connect_timeout(&address, Duration::from_millis(1500)) {
            Ok(mut stream) => {
                wait_ms = 3_000;
                {
                    // Declared after the stream: dropped first (see `Registered`).
                    let _registered = shared.gate.watch(&stream);
                    let _ = session(shared, &mut stream, port, &password, notify);
                    *lock(&shared.writer) = None;
                }
                *lock(&shared.state) = ObsState::default();
                notify.post();
            }
            Err(_) => {
                *lock(&shared.link) = Link::Unreachable;
                // OBS closed: look again, slower each time up to half a minute.
                shared.gate.wait(wait_ms);
                wait_ms = (wait_ms * 2).min(30_000);
            }
        }
    }
}

fn now_ms(shared: &Shared) -> u64 {
    u64::try_from(shared.started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn mask() -> [u8; 4] {
    // The mask only has to differ between frames, not be secret (RFC 6455 §10.3 asks for
    // unpredictability against proxies; loopback has none), so the clock is enough.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    nanos.to_le_bytes()
}

/// Writes a toggle to the connected socket; `false` if there is none.
fn send_now(shared: &Shared, what: Toggle) -> bool {
    let mut writer = lock(&shared.writer);
    writer.as_mut().is_some_and(|stream| {
        send_text(stream, &obs::request(what.request(), what.request())).is_ok()
    })
}

fn send_text(stream: &mut TcpStream, text: &str) -> std::io::Result<()> {
    stream.write_all(&websocket::encode_client_frame(
        Opcode::Text,
        text.as_bytes(),
        mask(),
    ))
}

/// One connection, from the handshake to the end. Errors just end it.
fn session(
    shared: &Shared,
    stream: &mut TcpStream,
    port: u16,
    password: &str,
    notify: Notify,
) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_millis(1500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(1500)))?;
    let key = base64_encode(&mask().repeat(4));
    stream.write_all(
        websocket::handshake_request("127.0.0.1", port, &key, Some("obswebsocket.json")).as_bytes(),
    )?;
    // The answer's head, then possibly the first frames in the same read.
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 4096 || stream.read(&mut byte)? == 0 {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        head.push(byte[0]);
    }
    if !websocket::upgrade_accepted(&String::from_utf8_lossy(&head), &key) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    // From here the thread blocks in `read` until OBS speaks or `stop` shuts the
    // socket: no timeout, no tick.
    stream.set_read_timeout(None)?;
    *lock(&shared.writer) = Some(stream.try_clone()?);
    let mut reader = FrameReader::default();
    let mut buffer = [0u8; 4096];
    loop {
        let read = stream.read(&mut buffer);
        shared.gate.woke();
        if shared.gate.stopped() {
            let _ = stream.write_all(&websocket::encode_client_frame(Opcode::Close, &[], mask()));
            return Ok(());
        }
        match read {
            Ok(0) => return Ok(()),
            Ok(n) => reader.push(&buffer[..n]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error),
        }
        loop {
            let incoming = reader
                .next_message()
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
            let Some(incoming) = incoming else { break };
            match incoming {
                Incoming::Text(text) => {
                    if handle(shared, stream, &text, password)? {
                        notify.post();
                    }
                }
                Incoming::Ping(payload) => {
                    stream.write_all(&websocket::encode_client_frame(
                        Opcode::Pong,
                        &payload,
                        mask(),
                    ))?;
                }
                Incoming::Close => return Ok(()),
                Incoming::Pong | Incoming::Binary(_) => {}
            }
        }
    }
}

/// Reacts to one message of OBS; `true` if what the island shows changed.
fn handle(
    shared: &Shared,
    stream: &mut TcpStream,
    text: &str,
    password: &str,
) -> std::io::Result<bool> {
    match obs::parse(text) {
        Message::Hello(auth) => {
            let auth = auth.as_ref().map(|(c, s)| (c.as_str(), s.as_str()));
            send_text(stream, &obs::identify(auth, password))?;
            Ok(false)
        }
        Message::Identified => {
            *lock(&shared.link) = Link::Connected;
            for kind in [
                "GetStreamStatus",
                "GetRecordStatus",
                "GetCurrentProgramScene",
            ] {
                send_text(stream, &obs::request(kind, kind))?;
            }
            // What was asked while OBS was away, if still fresh.
            let waiting: Vec<Toggle> = lock(&shared.pending)
                .drain(..)
                .filter(|(_, at)| at.elapsed() < PENDING_MAX)
                .map(|(what, _)| what)
                .collect();
            for what in waiting {
                send_text(stream, &obs::request(what.request(), what.request()))?;
            }
            Ok(true)
        }
        Message::Response { id, ok: true, data } => {
            lock(&shared.state).apply_response(&id, &data, now_ms(shared));
            Ok(true)
        }
        Message::Event { kind, data } => {
            lock(&shared.state).apply_event(&kind, &data, now_ms(shared));
            Ok(true)
        }
        Message::Response { .. } | Message::Other => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    /// One frame from the client (masked): its text.
    fn read_client_text(stream: &mut TcpStream) -> String {
        let mut header = [0u8; 2];
        stream.read_exact(&mut header).unwrap_or_default();
        let mut len = usize::from(header[1] & 0x7F);
        if len == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).unwrap_or_default();
            len = usize::from(u16::from_be_bytes(ext));
        }
        let mut key = [0u8; 4];
        stream.read_exact(&mut key).unwrap_or_default();
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).unwrap_or_default();
        let bytes: Vec<u8> = payload
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ key[i % 4])
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn send(stream: &mut TcpStream, text: &str) {
        let _ = stream.write_all(&websocket::encode_server_frame(
            Opcode::Text,
            text.as_bytes(),
        ));
    }

    /// A stand-in OBS on this PC's loopback, with a password, that records what it is asked.
    fn fake_obs(listener: TcpListener, asked: Arc<Mutex<Vec<String>>>) {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap_or(0) == 0 {
                return;
            }
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let key = head
            .lines()
            .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap_or_default()
            .to_owned();
        let _ = write!(
            stream,
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: obswebsocket.json\r\n\r\n",
            websocket::accept_for(&key)
        );
        send(
            &mut stream,
            r#"{"op":0,"d":{"obsWebSocketVersion":"5.4.0","rpcVersion":1,"authentication":{"challenge":"reto","salt":"sal"}}}"#,
        );
        let identify = read_client_text(&mut stream);
        lock(&asked).push(identify);
        send(&mut stream, r#"{"op":2,"d":{"negotiatedRpcVersion":1}}"#);
        for _ in 0..3 {
            let request = read_client_text(&mut stream);
            let kind = request.split('"').nth(7).unwrap_or_default().to_owned();
            lock(&asked).push(kind.clone());
            let data = match kind.as_str() {
                "GetRecordStatus" => {
                    r#"{"outputActive":true,"outputPaused":false,"outputDuration":5000}"#
                }
                "GetCurrentProgramScene" => r#"{"currentProgramSceneName":"Juego"}"#,
                _ => r#"{"outputActive":false}"#,
            };
            send(
                &mut stream,
                &format!(
                    r#"{{"op":7,"d":{{"requestType":"{kind}","requestId":"{kind}","requestStatus":{{"result":true,"code":100}},"responseData":{data}}}}}"#
                ),
            );
        }
        send(
            &mut stream,
            r#"{"op":5,"d":{"eventType":"StreamStateChanged","eventData":{"outputActive":true,"outputState":"OBS_WEBSOCKET_OUTPUT_STARTED"}}}"#,
        );
        // Then wait for the toggle the test asks for.
        let toggle = read_client_text(&mut stream);
        lock(&asked).push(toggle);
        std::thread::sleep(Duration::from_millis(300));
    }

    fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if ready() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("tiempo agotado esperando: {what}");
    }

    #[test]
    fn the_client_logs_in_reads_the_state_and_sends_toggles() {
        let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
            return;
        };
        let port = listener.local_addr().map_or(0, |a| a.port());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let server = {
            let asked = Arc::clone(&asked);
            std::thread::spawn(move || fake_obs(listener, asked))
        };
        let client = ObsClient::start(
            ObsSettings {
                port,
                password: "clave".into(),
                auto: false,
            },
            Notify { hwnd: 0, msg: 0 },
        );
        let Ok(client) = client else {
            panic!("el cliente no arrancó");
        };
        wait_until("estado de OBS", || {
            let state = client.state();
            state.recording && state.streaming && state.scene == "Juego"
        });
        assert_eq!(client.link(), Link::Connected);
        let label = client.state().label(client.now_ms());
        assert!(label.is_some_and(|l| l.live && l.scene == "Juego"));
        // Connected and idle: the thread sleeps in `read`, it does not tick.
        let before = client.wakeups();
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(client.wakeups(), before, "el hilo se despertó sin motivo");
        client.toggle(Toggle::Record);
        wait_until("el pedido de grabar", || {
            lock(&asked).iter().any(|a| a.contains("\"ToggleRecord\""))
        });
        let asked_now = lock(&asked).clone();
        // The login carries the proof of the password, never the password.
        let proof = obs::authentication("clave", "sal", "reto");
        assert!(asked_now[0].contains(&proof), "{}", asked_now[0]);
        assert!(!asked_now[0].contains("clave"));
        drop(client);
        let _ = server.join();
    }

    #[test]
    fn with_nothing_listening_the_client_says_so_and_stops_on_drop() {
        // A port that just closed: connecting is refused at once.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .ok()
            .and_then(|l| l.local_addr().ok())
            .map_or(0, |a| a.port());
        let Ok(client) = ObsClient::start(
            ObsSettings {
                port,
                password: String::new(),
                auto: false,
            },
            Notify { hwnd: 0, msg: 0 },
        ) else {
            panic!("el cliente no arrancó");
        };
        wait_until("no encontrado", || client.link() == Link::Unreachable);
        // Resting between attempts: no wake-up while the back-off lasts.
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(client.wakeups(), 0, "sondeó antes de tiempo");
        assert!(!client.state().is_live_or_recording());
        let started = Instant::now();
        drop(client);
        assert!(started.elapsed() < Duration::from_secs(2), "tardó en parar");
    }
}
