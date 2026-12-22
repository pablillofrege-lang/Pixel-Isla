//! The server behind «Enviar al teléfono»: plain HTTP on the home network, only
//! while the user has the QR open. It listens on this PC's private address (never
//! on every interface) and only on a network Windows marks as private, serves a
//! page only under a random 16-character code, refuses clients outside the home
//! network and closes the port by itself after 15 minutes.
//!
//! The code is checked on the request head, before any body is read: a wrong
//! code never makes the server read or keep a byte. Uploads go to a temporary
//! file (never to memory) and are cut into their files from there; downloads go
//! out in chunks. At most four connections at a time, each with a time limit.
//! What the phone sends (files, text) waits in an inbox the island collects.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use pixel_core::island::phone::{
    self, EXPIRES_SECS, MAX_TEXT, MAX_UPLOAD, PageData, PageText, Route, TOKEN_LEN,
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

/// Longest wait for one read or write.
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// The whole request head must arrive within this time.
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// A whole upload must arrive within this time (a slow phone, a big video).
const BODY_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MAX_HEAD: usize = 16 * 1024;
/// Connections served at once; the others are closed without a word.
pub const MAX_CONNECTIONS: usize = 4;
/// The mark of the web: SmartScreen warns before running what carries it.
const ZONE_IDENTIFIER: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// No private address (offline).
    NoHomeNetwork,
    /// The network is a public one (café, hotel, university): Windows says so.
    PublicNetwork,
    Bind,
}

#[derive(Debug, Default)]
pub struct Received {
    pub files: Vec<PathBuf>,
    pub texts: Vec<String>,
}

struct Shared {
    token: String,
    files: Mutex<Vec<PathBuf>>,
    texts: Mutex<Vec<String>>,
    show_texts: AtomicBool,
    page: PageText,
    inbox: Mutex<Received>,
    save_dir: PathBuf,
    window: isize,
    message: u32,
    created: Instant,
    ttl: Duration,
    stop: AtomicBool,
    /// Connections being served now.
    active: AtomicUsize,
    /// Wakes the clock thread early when the share is dropped.
    gate: (Mutex<bool>, Condvar),
    /// Numbers the temporary files of uploads.
    uploads: AtomicU64,
}

impl Shared {
    fn expired(&self) -> bool {
        self.created.elapsed() >= self.ttl
    }

    /// Time to give up on whatever is running: expired or being closed.
    fn finished(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.expired()
    }

    fn notify(&self) {
        if self.window != 0 {
            // SAFETY: Posting an app message to the island's live window.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(windows::Win32::Foundation::HWND(self.window as *mut _)),
                    self.message,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }
}

pub struct PhoneShare {
    shared: Arc<Shared>,
    addr: SocketAddrV4,
    threads: Vec<JoinHandle<()>>,
}

/// The QR code of `text`: its side in modules and the dark ones, row by row.
#[must_use]
pub fn qr_modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let qr = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let size = usize::try_from(qr.size()).ok()?;
    let mut modules = Vec::with_capacity(size * size);
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            modules.push(qr.get_module(x, y));
        }
    }
    Some((size, modules))
}

/// This PC's address on the home network (the one that reaches the router).
/// No packet is sent: a UDP «connect» only picks the route.
#[must_use]
pub fn home_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(v4) if phone::is_private(*v4.ip()) && !v4.ip().is_loopback() => {
            Some(*v4.ip())
        }
        _ => None,
    }
}

fn random_token() -> Option<String> {
    let mut bytes = [0u8; TOKEN_LEN];
    // SAFETY: Fills a buffer we own with system randomness.
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status.is_ok().then(|| phone::token_from(&bytes))
}

impl PhoneShare {
    /// Starts on this PC's home address, if Windows calls that network private.
    pub fn start(
        window: isize,
        message: u32,
        save_dir: PathBuf,
        show_texts: bool,
        page: PageText,
    ) -> Result<Self, StartError> {
        let ip = home_address().ok_or(StartError::NoHomeNetwork)?;
        if !crate::net_category::is_private_network(ip) {
            return Err(StartError::PublicNetwork);
        }
        Self::start_on(
            ip,
            window,
            message,
            save_dir,
            show_texts,
            page,
            Duration::from_secs(EXPIRES_SECS),
        )
    }

    /// Starts on `ip` (a private address) with a lifetime of `ttl`. It does not
    /// ask Windows about the network: [`PhoneShare::start`] does.
    pub fn start_on(
        ip: Ipv4Addr,
        window: isize,
        message: u32,
        save_dir: PathBuf,
        show_texts: bool,
        page: PageText,
        ttl: Duration,
    ) -> Result<Self, StartError> {
        if !phone::is_private(ip) {
            return Err(StartError::NoHomeNetwork);
        }
        let token = random_token().ok_or(StartError::Bind)?;
        let listener = TcpListener::bind(SocketAddrV4::new(ip, 0)).map_err(|_| StartError::Bind)?;
        let SocketAddr::V4(addr) = listener.local_addr().map_err(|_| StartError::Bind)? else {
            return Err(StartError::Bind);
        };
        let shared = Arc::new(Shared {
            token,
            files: Mutex::new(Vec::new()),
            texts: Mutex::new(Vec::new()),
            show_texts: AtomicBool::new(show_texts),
            page,
            inbox: Mutex::new(Received::default()),
            save_dir,
            window,
            message,
            created: Instant::now(),
            ttl,
            stop: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            gate: (Mutex::new(false), Condvar::new()),
            uploads: AtomicU64::new(0),
        });
        let for_listener = Arc::clone(&shared);
        let listening = thread::Builder::new()
            .name("pixel-isla-phone".into())
            .spawn(move || accept_loop(&listener, &for_listener))
            .map_err(|_| StartError::Bind)?;
        // The clock: at expiry it closes the port (waking the blocked `accept`
        // so the listener is dropped) and tells the island. It sleeps on a
        // condition variable, not on a timer tick.
        let for_clock = Arc::clone(&shared);
        let clock = thread::Builder::new()
            .name("pixel-isla-phone-clock".into())
            .spawn(move || run_clock(&for_clock, addr))
            .map_err(|_| StartError::Bind)?;
        Ok(Self {
            shared,
            addr,
            threads: vec![listening, clock],
        })
    }

    /// The address the QR holds.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}/{}/", self.addr, self.shared.token)
    }

    #[must_use]
    pub fn expired(&self) -> bool {
        self.shared.expired()
    }

    /// Seconds left before the code stops working.
    #[must_use]
    pub fn seconds_left(&self) -> u64 {
        self.shared
            .ttl
            .saturating_sub(self.shared.created.elapsed())
            .as_secs()
    }

    /// The files the phone may download (the Shelf's).
    pub fn set_files(&self, files: Vec<PathBuf>) {
        if let Ok(mut guard) = self.shared.files.lock() {
            *guard = files;
        }
    }

    /// The last texts copied on the PC (shown only if the setting is on).
    pub fn set_texts(&self, texts: Vec<String>) {
        if let Ok(mut guard) = self.shared.texts.lock() {
            *guard = texts;
        }
    }

    /// What the phone sent since the last call.
    #[must_use]
    pub fn take_received(&self) -> Received {
        self.shared
            .inbox
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }
}

/// Sleeps until the share expires or is dropped; then closes the port.
fn run_clock(shared: &Shared, addr: SocketAddrV4) {
    let (lock, signal) = &shared.gate;
    let Ok(mut closed) = lock.lock() else { return };
    while !*closed {
        let left = shared.ttl.saturating_sub(shared.created.elapsed());
        if left.is_zero() {
            break;
        }
        match signal.wait_timeout(closed, left) {
            Ok((guard, _)) => closed = guard,
            Err(_) => return,
        }
    }
    let by_drop = *closed;
    drop(closed);
    shared.stop.store(true, Ordering::Release);
    wake_accept(addr);
    if !by_drop {
        // Expired by itself: the island must hide the QR.
        shared.notify();
    }
}

/// Connects to ourselves so the blocked `accept` returns and sees `stop`.
fn wake_accept(addr: SocketAddrV4) {
    let _ = TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_millis(500));
}

impl Drop for PhoneShare {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Ok(mut closed) = self.shared.gate.0.lock() {
            *closed = true;
        }
        self.shared.gate.1.notify_all();
        wake_accept(self.addr);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Counts a connection while it is served.
struct Slot<'a>(&'a AtomicUsize);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    for stream in listener.incoming() {
        if shared.finished() {
            break;
        }
        let Ok(stream) = stream else { continue };
        if shared.active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            // Too many at once: close without a word.
            shared.active.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let shared = Arc::clone(shared);
        let spawned = thread::Builder::new()
            .name("pixel-isla-phone-conn".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    let _slot = Slot(&shared.active);
                    let _ = handle(stream, &shared);
                }
            });
        if spawned.is_err() {
            shared.active.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// The request line and headers; the body, if any, is still in the socket
/// (`early` holds what arrived together with the head).
struct Head {
    method: String,
    path: String,
    content_type: String,
    length: Option<u64>,
    early: Vec<u8>,
}

fn respond(stream: &mut TcpStream, status: &str, kind: &str, extra: &str, body: &[u8]) {
    respond_head(stream, status, kind, extra, body.len() as u64);
    let _ = stream.write_all(body);
}

fn respond_head(stream: &mut TcpStream, status: &str, kind: &str, extra: &str, length: u64) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; form-action 'self'\r\nConnection: close\r\n{extra}\r\n"
    );
    let _ = stream.write_all(head.as_bytes());
}

/// Sets the read limit to what is left of `deadline` (at most `IO_TIMEOUT`).
/// `false` if there is nothing left.
fn arm_read(stream: &TcpStream, deadline: Instant) -> bool {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return false;
    }
    stream.set_read_timeout(Some(left.min(IO_TIMEOUT))).is_ok()
}

fn read_head(stream: &mut TcpStream) -> Option<Head> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if !arm_read(stream, deadline) {
            return None;
        }
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&buf[..n]);
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if data.len() > MAX_HEAD {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&data[..head_end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let (mut length, mut content_type) = (None, String::new());
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            length = Some(v.trim().parse().ok()?);
        } else if lower.starts_with("content-type:") {
            content_type = line[13..].trim().to_owned();
        }
    }
    Some(Head {
        method,
        path,
        content_type,
        length,
        early: data[head_end + 4..].to_vec(),
    })
}

/// Reads exactly `length` bytes of a small body.
fn read_small_body(stream: &mut TcpStream, head: &Head, length: usize) -> Option<Vec<u8>> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut body = head.early.clone();
    body.truncate(length);
    let mut buf = [0u8; 4096];
    while body.len() < length {
        if !arm_read(stream, deadline) {
            return None;
        }
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        let take = n.min(length - body.len());
        body.extend_from_slice(&buf[..take]);
    }
    Some(body)
}

/// Removes a temporary file when it goes out of scope.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Writes the body of an upload to a temporary file, never to memory. `None` if
/// it is cut short, too slow, or the share closes meanwhile.
fn spool_body(
    stream: &mut TcpStream,
    head: &Head,
    length: u64,
    shared: &Shared,
) -> Option<(File, TempFile)> {
    fs::create_dir_all(&shared.save_dir).ok()?;
    let name = format!(
        ".subida-{}-{}.tmp",
        std::process::id(),
        shared.uploads.fetch_add(1, Ordering::Relaxed)
    );
    let path = shared.save_dir.join(name);
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()?;
    let guard = TempFile(path);
    let early = &head.early[..head.early.len().min(usize::try_from(length).ok()?)];
    file.write_all(early).ok()?;
    let mut written = early.len() as u64;
    let deadline = Instant::now() + BODY_TIMEOUT;
    let mut buf = vec![0u8; 64 * 1024];
    while written < length {
        if shared.finished() || !arm_read(stream, deadline) {
            return None;
        }
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        let take = usize::try_from(length - written).map_or(n, |left| n.min(left));
        file.write_all(&buf[..take]).ok()?;
        written += take as u64;
    }
    Some((file, guard))
}

/// Creates `name` in `dir` without overwriting anything: if it exists (even if
/// another upload takes it a moment ago), the next numbered name is tried.
fn create_unique(dir: &Path, name: &str) -> Option<(File, PathBuf)> {
    for n in 1..1000 {
        let path = dir.join(phone::numbered_name(name, n));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Some((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

/// Marks a received file as coming from the web, as a browser does.
fn mark_from_the_web(path: &Path) {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let _ = fs::write(PathBuf::from(stream), ZONE_IDENTIFIER);
}

/// Cuts the files of an upload out of its temporary file into the folder.
fn save_upload(mut spool: File, boundary: &str, dir: &Path) -> Vec<PathBuf> {
    let Ok(spans) = phone::multipart_spans(&mut spool, boundary) else {
        return Vec::new();
    };
    let mut saved = Vec::new();
    for span in spans {
        let Some((mut out, path)) = create_unique(dir, &span.name) else {
            continue;
        };
        let copied = spool
            .seek(SeekFrom::Start(span.start))
            .and_then(|_| std::io::copy(&mut (&mut spool).take(span.len), &mut out));
        drop(out);
        if copied.is_ok_and(|n| n == span.len) {
            mark_from_the_web(&path);
            saved.push(path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    saved
}

/// Sends a file of the Shelf in chunks, never loading it whole.
fn send_file(stream: &mut TcpStream, shared: &Shared, path: &Path) -> Option<()> {
    let mut file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let name = phone::safe_file_name(&path.file_name()?.to_string_lossy());
    let extra = format!(
        "Content-Disposition: {}\r\n",
        phone::content_disposition(&name)
    );
    respond_head(
        stream,
        "200 OK",
        "application/octet-stream",
        &extra,
        meta.len(),
    );
    let mut buf = vec![0u8; 64 * 1024];
    let mut sent = 0u64;
    while sent < meta.len() {
        if shared.finished() {
            return None;
        }
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            // The file shrank while sending: the length promised cannot be kept.
            let _ = stream.shutdown(Shutdown::Both);
            return None;
        }
        stream.write_all(&buf[..n]).ok()?;
        sent += n as u64;
    }
    Some(())
}

fn handle(mut stream: TcpStream, shared: &Shared) -> Option<()> {
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    // Only the home network: a client from anywhere else gets silence.
    match stream.peer_addr().ok()? {
        SocketAddr::V4(peer) if phone::is_private(*peer.ip()) => {}
        _ => return None,
    }
    let head = read_head(&mut stream)?;
    // The code is judged on the head alone, before any body is read.
    let route = if shared.expired() {
        Route::NotFound
    } else {
        phone::route(&head.method, &head.path, &shared.token)
    };
    let text = &shared.page;
    let page = |done: bool| -> String {
        let files: Vec<(String, u64)> = shared
            .files
            .lock()
            .map(|g| {
                g.iter()
                    .map(|p| {
                        (
                            p.file_name()
                                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                            fs::metadata(p).map_or(0, |m| m.len()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let texts = shared.texts.lock().map(|g| g.clone()).unwrap_or_default();
        phone::render_page(
            &PageData {
                token: &shared.token,
                files: &files,
                texts: shared
                    .show_texts
                    .load(Ordering::Relaxed)
                    .then_some(&texts[..]),
                done,
            },
            text,
        )
    };
    match route {
        Route::Page => respond(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            "",
            page(false).as_bytes(),
        ),
        Route::File(index) => {
            let path = shared.files.lock().ok()?.get(index).cloned();
            match path {
                Some(path) if path.is_file() => {
                    send_file(&mut stream, shared, &path);
                }
                _ => respond(&mut stream, "404 Not Found", "text/plain", "", b""),
            }
        }
        Route::Upload => {
            let boundary = phone::boundary_of(&head.content_type)?;
            let length = match head.length {
                Some(0) | None => {
                    respond(&mut stream, "411 Length Required", "text/plain", "", b"");
                    return None;
                }
                Some(length) if length > MAX_UPLOAD as u64 => {
                    respond(&mut stream, "413 Payload Too Large", "text/plain", "", b"");
                    return None;
                }
                Some(length) => length,
            };
            let (spool, _temp) = spool_body(&mut stream, &head, length, shared)?;
            let saved = save_upload(spool, &boundary, &shared.save_dir);
            if !saved.is_empty() {
                shared.inbox.lock().ok()?.files.extend(saved);
                shared.notify();
            }
            respond(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                "",
                page(true).as_bytes(),
            );
        }
        Route::Text => {
            let length = head.length.unwrap_or(0);
            if length > MAX_TEXT as u64 {
                respond(&mut stream, "413 Payload Too Large", "text/plain", "", b"");
                return None;
            }
            let body = read_small_body(&mut stream, &head, usize::try_from(length).ok()?)?;
            if let Some(text) = phone::form_text(&String::from_utf8_lossy(&body)) {
                shared.inbox.lock().ok()?.texts.push(text);
                shared.notify();
            }
            respond(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                "",
                page(true).as_bytes(),
            );
        }
        // Nothing says that a server is here.
        Route::NotFound => respond(&mut stream, "404 Not Found", "text/plain", "", b""),
    }
    Some(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ask(addr: SocketAddrV4, request: &[u8]) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        stream.write_all(request).expect("write");
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    fn start(dir: &std::path::Path, ttl: Duration) -> PhoneShare {
        PhoneShare::start_on(
            Ipv4Addr::LOCALHOST,
            0,
            0,
            dir.to_path_buf(),
            true,
            phone::PAGE_EN,
            ttl,
        )
        .expect("start")
    }

    #[test]
    fn it_serves_the_page_files_and_inbox_only_under_the_code() {
        let dir = std::env::temp_dir().join(format!("pixel-phone-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("hola.txt");
        fs::write(&file, "contenido").expect("file");
        let server = start(&dir.join("in"), Duration::from_secs(60));
        server.set_files(vec![file]);
        server.set_texts(vec!["copiado en el PC".into()]);
        let url = server.url();
        let token = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .expect("token")
            .to_owned();
        let addr: SocketAddrV4 = url["http://".len()..]
            .split('/')
            .next()
            .expect("addr")
            .parse()
            .expect("addr");
        assert_eq!(token.len(), 16);

        let page = ask(
            addr,
            format!("GET /{token}/ HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes(),
        );
        assert!(
            page.starts_with("HTTP/1.1 200")
                && page.contains("hola.txt")
                && page.contains("copiado en el PC")
        );
        assert!(!page.contains("<script"));
        let download = ask(
            addr,
            format!("GET /{token}/f/0 HTTP/1.1\r\n\r\n").as_bytes(),
        );
        assert!(download.ends_with("contenido") && download.contains("attachment"));
        assert!(ask(addr, b"GET / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        assert!(ask(addr, b"GET /aaaaaaaaaaaaaaaa/ HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));

        let text = "text=desde+el+m%C3%B3vil";
        let post = format!(
            "POST /{token}/text HTTP/1.1\r\nContent-Length: {}\r\n\r\n{text}",
            text.len()
        );
        assert!(ask(addr, post.as_bytes()).starts_with("HTTP/1.1 200"));
        let body = "--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"../foto.jpg\"\r\n\r\nDATOS\r\n--B--\r\n";
        let post = format!(
            "POST /{token}/up HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert!(ask(addr, post.as_bytes()).starts_with("HTTP/1.1 200"));
        let got = server.take_received();
        assert_eq!(got.texts, ["desde el móvil"]);
        assert_eq!(got.files.len(), 1);
        assert_eq!(fs::read_to_string(&got.files[0]).expect("saved"), "DATOS");
        assert!(
            got.files[0].starts_with(dir.join("in")),
            "saved in its folder, never outside"
        );
        assert!(server.take_received().files.is_empty());
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_qr_of_an_address_is_a_square_with_the_finder_corners() {
        let (size, modules) =
            qr_modules("http://192.168.1.20:50000/abcdefgh23456789/").expect("qr");
        assert!(size >= 21 && modules.len() == size * size);
        // The top-left finder pattern: a dark ring around a dark centre.
        assert!(modules[0] && modules[6] && modules[3 * size + 3]);
        assert!(!modules[size + 1]);
    }

    fn parts_of(server: &PhoneShare) -> (SocketAddrV4, String) {
        let url = server.url();
        let token = url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .expect("token")
            .to_owned();
        let addr: SocketAddrV4 = url["http://".len()..]
            .split('/')
            .next()
            .expect("addr")
            .parse()
            .expect("addr");
        (addr, token)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pixel-phone-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn a_huge_upload_without_the_code_is_refused_before_any_body_is_read() {
        let dir = scratch("nocode");
        let server = start(&dir.join("in"), Duration::from_secs(60));
        let (addr, token) = parts_of(&server);
        let began = Instant::now();
        // No body is ever sent: a server that waited for it would stall for the timeout.
        let reply = ask(
            addr,
            b"POST /aaaaaaaaaaaaaaaa/up HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: 536870912\r\n\r\n",
        );
        assert!(reply.starts_with("HTTP/1.1 404"), "{reply}");
        assert!(
            began.elapsed() < Duration::from_secs(3),
            "waited for a body"
        );
        // With the code but over the limit: 413, still without reading it.
        let reply = ask(
            addr,
            format!("POST /{token}/up HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: 536870913\r\n\r\n").as_bytes(),
        );
        assert!(reply.starts_with("HTTP/1.1 413"), "{reply}");
        assert!(
            !dir.join("in").exists() || fs::read_dir(dir.join("in")).expect("dir").next().is_none()
        );
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_big_upload_goes_through_a_temporary_file_and_arrives_whole_marked_from_the_web() {
        let dir = scratch("big");
        let server = start(&dir.join("in"), Duration::from_secs(60));
        let (addr, token) = parts_of(&server);
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
        let mut body =
            b"--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"video.mp4\"\r\n\r\n"
                .to_vec();
        body.extend_from_slice(&data);
        body.extend_from_slice(b"\r\n--B--\r\n");
        let mut request = format!(
            "POST /{token}/up HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=B\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        request.extend_from_slice(&body);
        assert!(ask(addr, &request).starts_with("HTTP/1.1 200"));
        // The same name again must not overwrite the first one.
        assert!(ask(addr, &request).starts_with("HTTP/1.1 200"));
        let got = server.take_received();
        assert_eq!(got.files.len(), 2);
        assert_ne!(got.files[0], got.files[1]);
        for file in &got.files {
            assert_eq!(fs::read(file).expect("saved"), data);
            let mark = fs::read_to_string(format!("{}:Zone.Identifier", file.display()))
                .expect("zone identifier");
            assert!(mark.contains("ZoneId=3"), "{mark}");
        }
        // No temporary file is left behind.
        let leftovers: Vec<_> = fs::read_dir(dir.join("in"))
            .expect("dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_big_download_comes_in_chunks_with_its_exact_length() {
        let dir = scratch("down");
        let file = dir.join("Canción grande.bin");
        let data: Vec<u8> = (0..5_000_000u32).map(|i| (i % 241) as u8).collect();
        fs::write(&file, &data).expect("file");
        let server = start(&dir.join("in"), Duration::from_secs(60));
        server.set_files(vec![file]);
        let (addr, token) = parts_of(&server);
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
        stream
            .write_all(format!("GET /{token}/f/0 HTTP/1.1\r\n\r\n").as_bytes())
            .expect("write");
        let mut out = Vec::new();
        stream.read_to_end(&mut out).expect("read");
        let split = out.windows(4).position(|w| w == b"\r\n\r\n").expect("head");
        let head = String::from_utf8_lossy(&out[..split]).into_owned();
        assert!(
            head.contains(&format!("Content-Length: {}", data.len())),
            "{head}"
        );
        assert!(
            head.contains("filename*=UTF-8''Canci%C3%B3n%20grande.bin"),
            "{head}"
        );
        assert_eq!(&out[split + 4..], &data[..]);
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_few_connections_are_served_at_once() {
        let dir = scratch("limit");
        let server = start(&dir.join("in"), Duration::from_secs(60));
        let (addr, token) = parts_of(&server);
        // Four connections that say nothing hold the four places.
        let silent: Vec<TcpStream> = (0..MAX_CONNECTIONS)
            .map(|_| TcpStream::connect(addr).expect("connect"))
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        let began = Instant::now();
        let reply = ask(addr, format!("GET /{token}/ HTTP/1.1\r\n\r\n").as_bytes());
        assert!(
            reply.is_empty(),
            "the fifth must be closed without a word: {reply}"
        );
        assert!(began.elapsed() < Duration::from_secs(3));
        drop(silent);
        // Places free up once they are gone.
        std::thread::sleep(Duration::from_millis(300));
        let reply = ask(addr, format!("GET /{token}/ HTTP/1.1\r\n\r\n").as_bytes());
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_port_closes_by_itself_when_the_time_is_up() {
        let dir = scratch("ttl");
        let server = start(&dir.join("in"), Duration::from_millis(400));
        let (addr, _) = parts_of(&server);
        assert!(TcpStream::connect(addr).is_ok());
        std::thread::sleep(Duration::from_millis(1200));
        assert!(
            TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_millis(500)).is_err(),
            "the port must be closed after expiry"
        );
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn public_addresses_are_refused() {
        let dir = scratch("public");
        assert_eq!(
            PhoneShare::start_on(
                Ipv4Addr::new(8, 8, 8, 8),
                0,
                0,
                dir.clone(),
                true,
                phone::PAGE_ES,
                Duration::from_secs(5)
            )
            .err(),
            Some(StartError::NoHomeNetwork)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
