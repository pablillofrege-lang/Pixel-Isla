//! Live chat of Twitch and YouTube, read-only and without signing in: Twitch
//! as an anonymous guest of its IRC server (over TLS), YouTube from the same
//! feed its own chat page uses. One thread per channel, started only while
//! the chat is on; both stop on `Drop`. Neither ticks: Twitch blocks in a socket
//! read until a line arrives, and both rest on a condition variable between
//! attempts (a channel that is not live is looked at again after 20 s, then
//! 40 s… up to 5 minutes: YouTube offers no way to be told when a stream starts). Nothing is ever sent but the guest
//! login and the requests that read.

use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{Arc, Mutex, PoisonError},
    thread::JoinHandle,
    time::Duration,
};

use pixel_core::stream::chat::{
    ChatMessage, TWITCH_HOST, TWITCH_TLS_PORT, TwitchLine, YoutubeFeed, YoutubeTarget,
    find_live_video_id, parse_chat_page, parse_live_chat, parse_twitch_line, twitch_channel,
    twitch_login, youtube_live_url, youtube_target,
};

use super::{Notify, StopGate};

/// Most messages waiting to be read by the island; older ones are dropped.
const INBOX_CAP: usize = 300;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatSettings {
    /// What the user typed: a name or a twitch.tv link; empty = off.
    pub twitch: String,
    /// A handle, a channel or a live-stream link; empty = off.
    pub youtube: String,
}

struct Shared {
    inbox: Mutex<Vec<ChatMessage>>,
    gate: StopGate,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn push(&self, message: ChatMessage, notify: Notify) {
        let mut inbox = lock(&self.inbox);
        if inbox.len() >= INBOX_CAP {
            inbox.remove(0);
        }
        inbox.push(message);
        drop(inbox);
        notify.post();
    }
}

pub struct ChatClient {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl ChatClient {
    /// Starts a reader for each channel that is set. With none set no thread exists.
    ///
    /// # Errors
    /// If a thread cannot start.
    pub fn start(settings: &ChatSettings, notify: Notify) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Vec::new()),
            gate: StopGate::default(),
        });
        let mut client = Self {
            shared: Arc::clone(&shared),
            threads: Vec::new(),
        };
        if let Some(channel) = twitch_channel(&settings.twitch) {
            let shared = Arc::clone(&shared);
            client.threads.push(
                std::thread::Builder::new()
                    .name("pixel-isla-twitch".into())
                    .spawn(move || twitch_loop(&shared, &channel, notify))?,
            );
        }
        if let Some(target) = youtube_target(&settings.youtube) {
            let shared = Arc::clone(&shared);
            client.threads.push(
                std::thread::Builder::new()
                    .name("pixel-isla-youtube".into())
                    .spawn(move || {
                        if let Ok(http) = ReqwestHttp::new() {
                            youtube_loop(&shared, &http, &target, notify);
                        }
                    })?,
            );
        }
        Ok(client)
    }

    /// The messages that arrived since the last call, oldest first.
    #[must_use]
    pub fn drain(&self) -> Vec<ChatMessage> {
        std::mem::take(&mut *lock(&self.shared.inbox))
    }

    #[cfg(test)]
    #[must_use]
    pub fn is_reading(&self) -> bool {
        !self.threads.is_empty()
    }
}

impl Drop for ChatClient {
    fn drop(&mut self) {
        self.shared.gate.stop_and_join(self.threads.drain(..));
    }
}

// ------------------------------------------------------------------ Twitch

fn twitch_loop(shared: &Shared, channel: &str, notify: Notify) {
    let mut wait_ms = 5_000;
    while !shared.gate.stopped() {
        if let Ok(mut stream) = connect_tls() {
            wait_ms = 5_000;
            // Declared after the stream: dropped first (see `Registered`).
            let _registered = shared.gate.watch(&stream.sock);
            let _ = twitch_session(shared, &mut stream, channel, notify);
        }
        shared.gate.wait(wait_ms);
        wait_ms = (wait_ms * 2).min(60_000);
    }
}

fn connect_tls() -> Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>, String> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let address = (TWITCH_HOST, TWITCH_TLS_PORT)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("sin dirección")?;
    let tcp =
        TcpStream::connect_timeout(&address, Duration::from_secs(8)).map_err(|e| e.to_string())?;
    // No read timeout: the thread sleeps in `read` until a line arrives (Twitch
    // pings every few minutes) or `stop` shuts this socket.
    tcp.set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| e.to_string())?
    .with_platform_verifier()
    .map_err(|e| e.to_string())?
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(TWITCH_HOST).map_err(|e| e.to_string())?;
    let connection =
        rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
    Ok(rustls::StreamOwned::new(connection, tcp))
}

/// One IRC session on any stream: logs in as a guest, joins and reads until the end.
fn twitch_session<S: Read + Write>(
    shared: &Shared,
    mut stream: S,
    channel: &str,
    notify: Notify,
) -> std::io::Result<()> {
    let guest = 10_000
        + std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() % 80_000);
    stream.write_all(twitch_login(channel, guest).as_bytes())?;
    let mut pending = String::new();
    let mut buffer = [0u8; 4096];
    while !shared.gate.stopped() {
        let read = stream.read(&mut buffer);
        shared.gate.woke();
        match read {
            Ok(0) => return Ok(()),
            Ok(n) => pending.push_str(&String::from_utf8_lossy(&buffer[..n])),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error),
        }
        if pending.len() > 64 * 1024 {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        while let Some(end) = pending.find('\n') {
            let line: String = pending.drain(..=end).collect();
            match parse_twitch_line(&line) {
                TwitchLine::Message(message) => shared.push(message, notify),
                TwitchLine::Ping(rest) => {
                    stream.write_all(format!("PONG {rest}\r\n").as_bytes())?;
                    stream.flush()?;
                }
                TwitchLine::Other => {}
            }
        }
    }
    Ok(())
}

// ----------------------------------------------------------------- YouTube

/// The two requests the YouTube reader makes; a stand-in in the tests.
trait Http {
    fn get(&self, url: &str) -> Result<String, String>;
    fn post_json(&self, url: &str, body: &str) -> Result<String, String>;
}

struct ReqwestHttp {
    client: reqwest::blocking::Client,
}

/// Most a page of YouTube may weigh; more is cut off.
const MAX_PAGE_BYTES: u64 = 8 * 1024 * 1024;

/// The text of an answer, never more than [`MAX_PAGE_BYTES`] of it.
fn read_capped(answer: reqwest::blocking::Response) -> Result<String, String> {
    let mut text = String::new();
    answer
        .take(MAX_PAGE_BYTES)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text)
}

impl ReqwestHttp {
    fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            client: reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(20))
                // A redirect may only lead to another page of YouTube itself.
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() < 5 && is_youtube_url(attempt.url().as_str()) {
                        attempt.follow()
                    } else {
                        attempt.stop()
                    }
                }))
                .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36")
                .build()?,
        })
    }
}

/// Only the video and chat pages of YouTube itself are ever asked for.
fn is_youtube_url(url: &str) -> bool {
    url.starts_with("https://www.youtube.com/")
}

impl Http for ReqwestHttp {
    fn get(&self, url: &str) -> Result<String, String> {
        if !is_youtube_url(url) {
            return Err("dirección no permitida".into());
        }
        self.client
            .get(url)
            .header("Cookie", "SOCS=CAI")
            .header("Accept-Language", "en-US,en;q=0.8")
            .send()
            .map_err(|e| e.to_string())
            .and_then(read_capped)
    }

    fn post_json(&self, url: &str, body: &str) -> Result<String, String> {
        if !is_youtube_url(url) {
            return Err("dirección no permitida".into());
        }
        self.client
            .post(url)
            .header("Content-Type", "application/json")
            .header("Cookie", "SOCS=CAI")
            .body(body.to_owned())
            .send()
            .map_err(|e| e.to_string())
            .and_then(read_capped)
    }
}

fn youtube_loop(shared: &Shared, http: &dyn Http, target: &YoutubeTarget, notify: Notify) {
    let mut wait_ms = 20_000;
    while !shared.gate.stopped() {
        if let Some(feed) = youtube_feed(http, target) {
            wait_ms = 20_000;
            youtube_read(shared, http, feed, notify);
        }
        // Not live yet, or the stream ended: look again, never faster than every
        // 20 s and ever more slowly, up to every 5 minutes.
        shared.gate.wait(wait_ms);
        wait_ms = (wait_ms * 2).min(300_000);
    }
}

/// The feed of the stream that is live for `target`, if any.
fn youtube_feed(http: &dyn Http, target: &YoutubeTarget) -> Option<YoutubeFeed> {
    let video = match target {
        YoutubeTarget::Video(id) => id.clone(),
        other => find_live_video_id(&http.get(&youtube_live_url(other)).ok()?)?,
    };
    let page = http
        .get(&youtube_live_url(&YoutubeTarget::Video(video)))
        .ok()?;
    parse_chat_page(&page)
}

fn youtube_read(shared: &Shared, http: &dyn Http, mut feed: YoutubeFeed, notify: Notify) {
    // The first answer holds the messages already on screen: skip those.
    let mut first = true;
    while !shared.gate.stopped() {
        let body = serde_json::json!({
            "context": { "client": { "clientName": "WEB", "clientVersion": feed.client_version } },
            "continuation": feed.continuation,
        })
        .to_string();
        let url = format!(
            "https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?key={}",
            feed.api_key
        );
        let Ok(answer) = http.post_json(&url, &body) else {
            return;
        };
        let update = parse_live_chat(&answer);
        if !first {
            for message in update.messages {
                shared.push(message, notify);
            }
        }
        first = false;
        let Some((continuation, timeout_ms)) = update.next else {
            return;
        };
        feed.continuation = continuation;
        shared.gate.wait(timeout_ms.clamp(200, 10_000));
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::TcpListener,
        sync::atomic::{AtomicUsize, Ordering},
        time::Instant,
    };

    use pixel_core::stream::chat::ChatSource;

    use super::*;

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
    fn a_twitch_session_logs_in_as_a_guest_answers_pings_and_collects_messages() {
        let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
            return;
        };
        let port = listener.local_addr().map_or(0, |a| a.port());
        let server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return String::new();
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
            let mut got = String::new();
            let mut buffer = [0u8; 1024];
            // The login arrives first.
            std::thread::sleep(Duration::from_millis(100));
            if let Ok(n) = stream.read(&mut buffer) {
                got.push_str(&String::from_utf8_lossy(&buffer[..n]));
            }
            let _ = stream.write_all(
                b":tmi.twitch.tv 001 justinfan1 :Welcome\r\n@color=#FF4500;display-name=Rosa :rosa!rosa@rosa.tmi.twitch.tv PRIVMSG #canal :buenas\r\nPING :tmi.twitch.tv\r\n",
            );
            std::thread::sleep(Duration::from_millis(400));
            if let Ok(n) = stream.read(&mut buffer) {
                got.push_str(&String::from_utf8_lossy(&buffer[..n]));
            }
            got
        });
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Vec::new()),
            gate: StopGate::default(),
        });
        let worker = Arc::clone(&shared);
        let session = std::thread::spawn(move || {
            let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let _ = twitch_session(&worker, stream, "canal", Notify { hwnd: 0, msg: 0 });
        });
        wait_until("el mensaje de Rosa", || !lock(&shared.inbox).is_empty());
        shared.gate.stop();
        let _ = session.join();
        let seen = server.join().unwrap_or_default();
        assert!(
            seen.contains("NICK justinfan") && seen.contains("JOIN #canal"),
            "{seen}"
        );
        assert!(
            seen.contains("PONG :tmi.twitch.tv"),
            "no respondió al PING: {seen}"
        );
        let inbox = lock(&shared.inbox);
        assert_eq!(inbox.len(), 1);
        assert_eq!(
            (inbox[0].author.as_str(), inbox[0].text.as_str()),
            ("Rosa", "buenas")
        );
        assert_eq!(inbox[0].color, Some([255, 69, 0]));
        assert_eq!(inbox[0].source, ChatSource::Twitch);
    }

    /// Canned pages instead of the network.
    struct Canned {
        posts: AtomicUsize,
    }

    impl Http for Canned {
        fn get(&self, url: &str) -> Result<String, String> {
            if url.contains("/@canal/live") {
                Ok("<link rel=\"canonical\" href=\"https://www.youtube.com/watch?v=dQw4w9WgXcQ\"> {\"isLiveNow\":true}".into())
            } else if url.contains("live_chat?is_popout=1&v=dQw4w9WgXcQ") {
                Ok("{\"INNERTUBE_API_KEY\":\"clave\",\"INNERTUBE_CONTEXT_CLIENT_VERSION\":\"2.1\"} {\"continuation\":\"c0\"}".into())
            } else {
                Err(format!("no esperaba {url}"))
            }
        }

        fn post_json(&self, url: &str, body: &str) -> Result<String, String> {
            assert!(url.starts_with(
                "https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?key=clave"
            ));
            let n = self.posts.fetch_add(1, Ordering::Relaxed);
            let (continuation, text) = match n {
                0 => {
                    assert!(body.contains("\"c0\""));
                    ("c1", "ya estaba")
                }
                1 => {
                    assert!(body.contains("\"c1\""));
                    ("c2", "mensaje nuevo")
                }
                _ => return Err("fin de la prueba".into()),
            };
            Ok(format!(
                r#"{{"continuationContents":{{"liveChatContinuation":{{"continuations":[{{"timedContinuationData":{{"continuation":"{continuation}","timeoutMs":1}}}}],"actions":[{{"addChatItemAction":{{"item":{{"liveChatTextMessageRenderer":{{"authorName":{{"simpleText":"Nico"}},"message":{{"runs":[{{"text":"{text}"}}]}}}}}}}}}}]}}}}}}"#
            ))
        }
    }

    #[test]
    fn a_youtube_channel_resolves_to_its_live_chat_and_only_new_messages_come_out() {
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Vec::new()),
            gate: StopGate::default(),
        });
        let http = Canned {
            posts: AtomicUsize::new(0),
        };
        let target = youtube_target("@canal");
        let Some(target) = target else {
            panic!("no entendió el @canal");
        };
        let feed = youtube_feed(&http, &target);
        assert_eq!(feed.as_ref().map(|f| f.api_key.as_str()), Some("clave"));
        let Some(feed) = feed else { return };
        youtube_read(&shared, &http, feed, Notify { hwnd: 0, msg: 0 });
        let inbox = lock(&shared.inbox);
        assert_eq!(inbox.len(), 1, "{inbox:?}");
        assert_eq!(inbox[0].text, "mensaje nuevo");
        assert_eq!(inbox[0].author, "Nico");
        // A channel that is not live gives no feed.
        struct Offline;
        impl Http for Offline {
            fn get(&self, _: &str) -> Result<String, String> {
                Ok("<html>sin directo</html>".into())
            }
            fn post_json(&self, _: &str, _: &str) -> Result<String, String> {
                Err("no".into())
            }
        }
        assert!(youtube_feed(&Offline, &YoutubeTarget::Handle("canal".into())).is_none());
    }

    #[test]
    fn only_youtube_itself_is_ever_asked_for() {
        assert!(is_youtube_url("https://www.youtube.com/@x/live"));
        assert!(!is_youtube_url(
            "https://evil.example/https://www.youtube.com/"
        ));
        assert!(!is_youtube_url("http://www.youtube.com/"));
        assert!(!is_youtube_url("https://www.youtube.com.evil.example/"));
    }

    #[test]
    fn with_no_channel_no_thread_exists_and_drop_is_instant() {
        let client = ChatClient::start(&ChatSettings::default(), Notify { hwnd: 0, msg: 0 });
        let Ok(client) = client else {
            panic!("no arrancó");
        };
        assert!(!client.is_reading());
        assert!(client.drain().is_empty());
    }
}
