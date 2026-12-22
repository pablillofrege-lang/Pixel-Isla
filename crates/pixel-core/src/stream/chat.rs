//! Live chat of Twitch (anonymous IRC) and YouTube (the page's own chat
//! feed): what to ask for and how to read the answers. Pure parsing; the
//! sockets and requests live in the app.

use std::collections::VecDeque;

use serde_json::Value;

const MAX_TEXT: usize = 400;
const MAX_NAME: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatSource {
    Twitch,
    YouTube,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    pub source: ChatSource,
    pub author: String,
    pub text: String,
    /// The author's colour as the platform sends it (Twitch).
    pub color: Option<[u8; 3]>,
}

/// Control characters out and a length cap: the text comes from strangers.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `#RRGGBB` or `RRGGBB`.
#[must_use]
pub fn parse_hex_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

// ------------------------------------------------------------------ Twitch

pub const TWITCH_HOST: &str = "irc.chat.twitch.tv";
pub const TWITCH_TLS_PORT: u16 = 6697;

/// A channel name from what the user typed: the name, `#name` or a twitch.tv link.
#[must_use]
pub fn twitch_channel(input: &str) -> Option<String> {
    let input = input.trim();
    let name = match input.split_once("twitch.tv/") {
        Some((_, rest)) => rest.split(['/', '?', '#']).next().unwrap_or_default(),
        None => input.trim_start_matches('#'),
    };
    let name = name.to_ascii_lowercase();
    let valid = (1..=25).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    valid.then_some(name)
}

/// What to send after connecting: anonymous read-only access (`justinfan…`), with tags for the colours.
#[must_use]
pub fn twitch_login(channel: &str, guest_number: u32) -> String {
    format!(
        "CAP REQ :twitch.tv/tags\r\nPASS SCHMOOCHIES\r\nNICK justinfan{guest_number}\r\nJOIN #{channel}\r\n"
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum TwitchLine {
    Message(ChatMessage),
    /// Answer with `PONG` and this text.
    Ping(String),
    Other,
}

fn unescape_tag(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some(':') => out.push(';'),
            Some('\\') => out.push('\\'),
            Some('r' | 'n') | None => {}
            Some(other) => out.push(other),
        }
    }
    out
}

#[must_use]
pub fn parse_twitch_line(line: &str) -> TwitchLine {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("PING") {
        return TwitchLine::Ping(rest.trim_start_matches(' ').to_owned());
    }
    let (tags, rest) = match line.strip_prefix('@') {
        Some(tagged) => tagged.split_once(' ').unwrap_or((tagged, "")),
        None => ("", line),
    };
    let Some(rest) = rest.strip_prefix(':') else {
        return TwitchLine::Other;
    };
    let mut parts = rest.splitn(4, ' ');
    let (Some(prefix), Some("PRIVMSG"), Some(_channel), Some(trailing)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return TwitchLine::Other;
    };
    let Some(text) = trailing.strip_prefix(':') else {
        return TwitchLine::Other;
    };
    let tag = |name: &str| {
        tags.split(';')
            .find_map(|pair| pair.split_once('=').filter(|(key, _)| *key == name))
            .map(|(_, value)| unescape_tag(value))
            .filter(|value| !value.is_empty())
    };
    let nick = prefix.split('!').next().unwrap_or_default();
    let author = clean(
        &tag("display-name").unwrap_or_else(|| nick.to_owned()),
        MAX_NAME,
    );
    let text = text
        .strip_prefix("\u{1}ACTION ")
        .map_or(text, |action| action.trim_end_matches('\u{1}'));
    let text = clean(text, MAX_TEXT);
    if author.is_empty() || text.is_empty() {
        return TwitchLine::Other;
    }
    TwitchLine::Message(ChatMessage {
        source: ChatSource::Twitch,
        author,
        text,
        color: tag("color").and_then(|color| parse_hex_color(&color)),
    })
}

// ----------------------------------------------------------------- YouTube

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YoutubeTarget {
    Video(String),
    Handle(String),
    Channel(String),
}

fn video_id(text: &str) -> Option<&str> {
    (text.len() == 11
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(text)
}

/// The live stream the user means: a video link or id, an `@handle`, or a channel link.
#[must_use]
pub fn youtube_target(input: &str) -> Option<YoutubeTarget> {
    let input = input.trim();
    if let Some(id) = video_id(input) {
        return Some(YoutubeTarget::Video(id.to_owned()));
    }
    if let Some(handle) = input.strip_prefix('@') {
        return handle_ok(handle).then(|| YoutubeTarget::Handle(handle.to_owned()));
    }
    let (host, path) = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input)
        .split_once('/')?;
    let host = host.trim_start_matches("www.").trim_start_matches("m.");
    match host {
        "youtu.be" => video_id(path.split(['?', '#', '/']).next()?)
            .map(|id| YoutubeTarget::Video(id.to_owned())),
        "youtube.com" => {
            if let Some(query) = path.strip_prefix("watch?") {
                let id = query.split('&').find_map(|pair| pair.strip_prefix("v="))?;
                return video_id(id).map(|id| YoutubeTarget::Video(id.to_owned()));
            }
            let mut segments = path.split(['?', '#']).next()?.split('/');
            match (segments.next()?, segments.next()) {
                (first, _) if first.starts_with('@') => {
                    let handle = &first[1..];
                    handle_ok(handle).then(|| YoutubeTarget::Handle(handle.to_owned()))
                }
                ("channel", Some(id))
                    if id.starts_with("UC")
                        && id.len() == 24
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') =>
                {
                    Some(YoutubeTarget::Channel(id.to_owned()))
                }
                ("live" | "embed", Some(id)) => {
                    video_id(id).map(|id| YoutubeTarget::Video(id.to_owned()))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn handle_ok(handle: &str) -> bool {
    (1..=60).contains(&handle.len())
        && handle
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The page that shows what is live for the target.
#[must_use]
pub fn youtube_live_url(target: &YoutubeTarget) -> String {
    match target {
        YoutubeTarget::Video(id) => format!("https://www.youtube.com/live_chat?is_popout=1&v={id}"),
        YoutubeTarget::Handle(handle) => format!("https://www.youtube.com/@{handle}/live"),
        YoutubeTarget::Channel(id) => format!("https://www.youtube.com/channel/{id}/live"),
    }
}

/// The id of the stream that is live now, from a channel's `/live` page.
#[must_use]
pub fn find_live_video_id(html: &str) -> Option<String> {
    let live = html.contains("\"isLiveNow\":true") || html.contains("\"isLive\":true");
    if !live {
        return None;
    }
    let marker = "rel=\"canonical\" href=\"https://www.youtube.com/watch?v=";
    let start = html.find(marker)? + marker.len();
    video_id(html.get(start..start + 11)?).map(str::to_owned)
}

/// What the chat page gives to read the feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YoutubeFeed {
    pub api_key: String,
    pub client_version: String,
    pub continuation: String,
}

fn quoted_after<'a>(html: &'a str, marker: &str) -> Option<&'a str> {
    let start = html.find(marker)? + marker.len();
    let end = html[start..].find('"')?;
    Some(&html[start..start + end])
}

#[must_use]
pub fn parse_chat_page(html: &str) -> Option<YoutubeFeed> {
    Some(YoutubeFeed {
        api_key: quoted_after(html, "\"INNERTUBE_API_KEY\":\"")?.to_owned(),
        client_version: quoted_after(html, "\"INNERTUBE_CONTEXT_CLIENT_VERSION\":\"")
            .unwrap_or("2.20240101.00.00")
            .to_owned(),
        continuation: quoted_after(html, "\"continuation\":\"")?.to_owned(),
    })
}

/// The messages of one answer, and where to ask next and how long to wait.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct YoutubeUpdate {
    pub messages: Vec<ChatMessage>,
    pub next: Option<(String, u64)>,
}

#[must_use]
pub fn parse_live_chat(json: &str) -> YoutubeUpdate {
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return YoutubeUpdate::default();
    };
    let Some(chat) = value.pointer("/continuationContents/liveChatContinuation") else {
        return YoutubeUpdate::default();
    };
    let messages = chat
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|action| {
            let item = action.pointer("/addChatItemAction/item/liveChatTextMessageRenderer")?;
            let author = clean(item.pointer("/authorName/simpleText")?.as_str()?, MAX_NAME);
            let text: String = item
                .pointer("/message/runs")?
                .as_array()?
                .iter()
                .map(|run| {
                    run.get("text").and_then(Value::as_str).map_or_else(
                        || {
                            run.pointer("/emoji/shortcuts/0")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned()
                        },
                        str::to_owned,
                    )
                })
                .collect();
            let text = clean(&text, MAX_TEXT);
            (!author.is_empty() && !text.is_empty()).then_some(ChatMessage {
                source: ChatSource::YouTube,
                author,
                text,
                color: None,
            })
        })
        .collect();
    let next = chat
        .get("continuations")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .and_then(|first| {
            let data = first
                .get("invalidationContinuationData")
                .or_else(|| first.get("timedContinuationData"))?;
            Some((
                data.get("continuation")?.as_str()?.to_owned(),
                data.get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(5000),
            ))
        });
    YoutubeUpdate { messages, next }
}

// -------------------------------------------------------------------- log

/// The latest messages, oldest first, bounded.
#[derive(Debug)]
pub struct ChatLog {
    messages: VecDeque<ChatMessage>,
    capacity: usize,
}

impl ChatLog {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            messages: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn push(&mut self, message: ChatMessage) {
        if self.messages.len() == self.capacity {
            self.messages.pop_front();
        }
        self.messages.push_back(message);
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &ChatMessage> {
        self.messages.iter()
    }

    pub fn clear(&mut self) {
        self.messages.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_names_come_from_names_and_links() {
        assert_eq!(twitch_channel("Ibai"), Some("ibai".into()));
        assert_eq!(twitch_channel("#ibai"), Some("ibai".into()));
        assert_eq!(
            twitch_channel("https://www.twitch.tv/Ibai?sr=a"),
            Some("ibai".into())
        );
        assert_eq!(twitch_channel("twitch.tv/ibai/videos"), Some("ibai".into()));
        assert_eq!(twitch_channel(""), None);
        assert_eq!(twitch_channel("dos palabras"), None);
        assert_eq!(twitch_channel("a\r\nJOIN #otro"), None);
        assert_eq!(twitch_channel(&"a".repeat(26)), None);
        let login = twitch_login("ibai", 4242);
        assert!(login.contains("NICK justinfan4242\r\n") && login.ends_with("JOIN #ibai\r\n"));
    }

    #[test]
    fn a_twitch_message_gives_name_colour_and_text() {
        let line = "@badge-info=;color=#1E90FF;display-name=Ana\\sP;emotes=;id=1 :ana!ana@ana.tmi.twitch.tv PRIVMSG #ibai :hola a todos\r\n";
        let TwitchLine::Message(message) = parse_twitch_line(line) else {
            panic!("no es un mensaje");
        };
        assert_eq!(message.author, "Ana P");
        assert_eq!(message.text, "hola a todos");
        assert_eq!(message.color, Some([0x1E, 0x90, 0xFF]));
        assert_eq!(message.source, ChatSource::Twitch);
    }

    #[test]
    fn pings_actions_and_noise_are_told_apart() {
        assert_eq!(
            parse_twitch_line("PING :tmi.twitch.tv\r\n"),
            TwitchLine::Ping(":tmi.twitch.tv".into())
        );
        assert_eq!(
            parse_twitch_line(":tmi.twitch.tv 001 justinfan1 :Welcome, GLHF!"),
            TwitchLine::Other
        );
        assert_eq!(parse_twitch_line("@a=b :x!x@x JOIN #c"), TwitchLine::Other);
        let action = parse_twitch_line(":bo!bo@bo PRIVMSG #c :\u{1}ACTION salta\u{1}");
        assert!(
            matches!(action, TwitchLine::Message(ref m) if m.text == "salta" && m.author == "bo" && m.color.is_none())
        );
        // Control characters are dropped and long text is cut.
        let long = format!(":bo!bo@bo PRIVMSG #c :{}\u{7}fin", "x".repeat(900));
        assert!(
            matches!(parse_twitch_line(&long), TwitchLine::Message(ref m) if m.text.len() == 400)
        );
    }

    #[test]
    fn youtube_targets_come_from_links_handles_and_ids() {
        let video = Some(YoutubeTarget::Video("dQw4w9WgXcQ".into()));
        assert_eq!(youtube_target("dQw4w9WgXcQ"), video);
        assert_eq!(
            youtube_target("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=3"),
            video
        );
        assert_eq!(youtube_target("https://youtu.be/dQw4w9WgXcQ?si=x"), video);
        assert_eq!(
            youtube_target("https://www.youtube.com/live/dQw4w9WgXcQ"),
            video
        );
        assert_eq!(
            youtube_target("@ibai"),
            Some(YoutubeTarget::Handle("ibai".into()))
        );
        assert_eq!(
            youtube_target("https://www.youtube.com/@ibai/streams"),
            Some(YoutubeTarget::Handle("ibai".into()))
        );
        assert_eq!(
            youtube_target("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"),
            Some(YoutubeTarget::Channel("UCabcdefghijklmnopqrstuv".into()))
        );
        assert_eq!(
            youtube_target("https://evil.example/watch?v=dQw4w9WgXcQ"),
            None
        );
        assert_eq!(youtube_target("https://www.youtube.com/channel/otra"), None);
        assert_eq!(youtube_target(""), None);
        assert_eq!(
            youtube_live_url(&YoutubeTarget::Handle("ibai".into())),
            "https://www.youtube.com/@ibai/live"
        );
    }

    #[test]
    fn the_live_page_and_the_chat_page_give_what_is_needed() {
        let live = "<link rel=\"canonical\" href=\"https://www.youtube.com/watch?v=dQw4w9WgXcQ\"> {\"isLiveNow\":true}";
        assert_eq!(find_live_video_id(live), Some("dQw4w9WgXcQ".into()));
        let offline = "<link rel=\"canonical\" href=\"https://www.youtube.com/watch?v=dQw4w9WgXcQ\"> {\"isLiveNow\":false}";
        assert_eq!(find_live_video_id(offline), None);
        let page = "{\"INNERTUBE_API_KEY\":\"AIza123\",\"INNERTUBE_CONTEXT_CLIENT_VERSION\":\"2.2024\"} {\"continuation\":\"0ofMy\"}";
        assert_eq!(
            parse_chat_page(page),
            Some(YoutubeFeed {
                api_key: "AIza123".into(),
                client_version: "2.2024".into(),
                continuation: "0ofMy".into()
            })
        );
        assert_eq!(parse_chat_page("sin datos"), None);
    }

    #[test]
    fn a_youtube_answer_gives_messages_emoji_and_the_next_request() {
        let json = r#"{"continuationContents":{"liveChatContinuation":{
            "continuations":[{"timedContinuationData":{"continuation":"sig2","timeoutMs":2500}}],
            "actions":[
              {"addChatItemAction":{"item":{"liveChatTextMessageRenderer":{
                 "authorName":{"simpleText":"Luz"},
                 "message":{"runs":[{"text":"hola "},{"emoji":{"shortcuts":[":sol:"]}}]}}}}},
              {"addChatItemAction":{"item":{"liveChatViewerEngagementMessageRenderer":{}}}}
            ]}}}"#;
        let update = parse_live_chat(json);
        assert_eq!(update.messages.len(), 1);
        assert_eq!(update.messages[0].author, "Luz");
        assert_eq!(update.messages[0].text, "hola :sol:");
        assert_eq!(update.next, Some(("sig2".into(), 2500)));
        assert_eq!(parse_live_chat("{}"), YoutubeUpdate::default());
        assert_eq!(parse_live_chat("no json"), YoutubeUpdate::default());
    }

    #[test]
    fn colours_parse_and_the_log_keeps_only_the_latest() {
        assert_eq!(parse_hex_color("#F5F5F7"), Some([245, 245, 247]));
        assert_eq!(parse_hex_color("0b0b0c"), Some([11, 11, 12]));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#GGGGGG"), None);
        assert_eq!(parse_hex_color("#ñññ"), None);
        let mut log = ChatLog::new(2);
        for n in 0..3 {
            log.push(ChatMessage {
                source: ChatSource::Twitch,
                author: "a".into(),
                text: n.to_string(),
                color: None,
            });
        }
        assert_eq!(log.len(), 2);
        assert_eq!(
            log.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["1", "2"]
        );
        log.clear();
        assert!(log.is_empty());
    }
}
