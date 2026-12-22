//! Followers and views for the bar: the number of followers of a GitHub user
//! (public API, no key) or of subscribers and views of a YouTube channel
//! (YouTube Data API, with the user's own key).
//!
//! Network use is strictly opt-in: nothing here runs unless the widget is on and
//! an account is set, and a fetch is one request every 30 minutes (5 after a
//! failure), done by Windows' own `curl.exe`. The YouTube key goes to `curl` by
//! its standard input, never on the command line.

use std::{
    io::Write,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_ANSWER_BYTES: usize = 200_000;

/// Which number a widget follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Followers,
    Views,
}

/// Where the number comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Github(String),
    /// A channel handle, with its `@`.
    Youtube(String),
}

impl Source {
    /// Only YouTube asks for a key.
    #[must_use]
    pub fn needs_key(&self) -> bool {
        matches!(self, Source::Youtube(_))
    }

    /// A short, file-name-safe label of the account (for the daily baseline).
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Source::Github(user) => format!("github-{user}"),
            Source::Youtube(handle) => format!("youtube-{}", handle.trim_start_matches('@')),
        }
    }
}

/// `github:user` or `youtube:@channel`. Anything else gives `None`, so only
/// well-formed names are ever put in a URL.
#[must_use]
pub fn parse_account(text: &str) -> Option<Source> {
    let (kind, name) = text.trim().split_once(':')?;
    let name = name.trim();
    match kind.trim().to_ascii_lowercase().as_str() {
        "github" => {
            let ok = !name.is_empty()
                && name.len() <= 39
                && !name.starts_with('-')
                && !name.ends_with('-')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            ok.then(|| Source::Github(name.to_owned()))
        }
        "youtube" => {
            let handle = name.trim_start_matches('@');
            let ok = (3..=30).contains(&handle.len())
                && handle
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            ok.then(|| Source::Youtube(format!("@{handle}")))
        }
        _ => None,
    }
}

/// An API key is letters, digits, `-` and `_`; nothing else may reach `curl`.
#[must_use]
pub fn valid_key(key: &str) -> bool {
    (20..=80).contains(&key.len())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `followers` of GitHub's `GET /users/{user}`.
#[must_use]
pub fn parse_github_followers(json: &str) -> Option<u64> {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()?
        .get("followers")?
        .as_u64()
}

/// A statistic of YouTube's `channels?part=statistics` (the numbers come as text).
#[must_use]
pub fn parse_youtube_stat(json: &str, field: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let stats = value.get("items")?.get(0)?.get("statistics")?;
    if field == "subscriberCount" && stats.get("hiddenSubscriberCount")?.as_bool() == Some(true) {
        return None;
    }
    stats.get(field)?.as_str()?.parse().ok()
}

/// `950`, `1.2K`, `34K`, `1.5M`: what fits a small widget.
#[must_use]
pub fn compact(n: u64) -> String {
    fn scaled(n: u64, unit: u64, suffix: &str) -> String {
        let tenths = n * 10 / unit;
        if tenths >= 100 {
            format!("{}{suffix}", tenths / 10)
        } else {
            format!("{}.{}{suffix}", tenths / 10, tenths % 10)
        }
    }
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => scaled(n, 1_000, "K"),
        1_000_000..=999_999_999 => scaled(n, 1_000_000, "M"),
        _ => scaled(n, 1_000_000_000, "B"),
    }
}

/// How many arrived today. The first number seen on a day is that day's
/// baseline; a smaller one later (someone left) shows as a negative gain.
/// `stored` is the file's text (`YYYY-MM-DD base`); the new text is returned
/// when the baseline changed and must be saved.
#[must_use]
pub fn gain_today(stored: Option<&str>, today: &str, now: u64) -> (i64, Option<String>) {
    let base = stored.and_then(|text| {
        let (date, base) = text.trim().split_once(' ')?;
        (date == today).then(|| base.parse::<u64>().ok()).flatten()
    });
    match base {
        Some(base) => (now as i64 - base as i64, None),
        None => (0, Some(format!("{today} {now}"))),
    }
}

fn baseline_path(source: &Source, metric: Metric) -> PathBuf {
    let kind = match metric {
        Metric::Followers => "followers",
        Metric::Views => "views",
    };
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("PixelIsla")
        .join("social")
        .join(format!("{}-{kind}.txt", source.label()))
}

/// A number and how many of it arrived today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub count: u64,
    pub gain: i64,
}

/// Looks up the number of `source` and works out today's gain with the baseline
/// file. `None` when there is no answer (offline, wrong name, wrong key).
#[must_use]
pub fn fetch(source: &Source, metric: Metric, key: &str) -> Option<Reading> {
    let count = fetch_count(source, metric, key)?;
    let path = baseline_path(source, metric);
    let stored = std::fs::read_to_string(&path).ok();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let (gain, save) = gain_today(stored.as_deref(), &today, count);
    if let Some(text) = save {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, text);
    }
    Some(Reading { count, gain })
}

/// Reads the number out of a service's answer.
type Parser = Box<dyn Fn(&str) -> Option<u64>>;

fn fetch_count(source: &Source, metric: Metric, key: &str) -> Option<u64> {
    let (config, parse): (String, Parser) = match (source, metric) {
        (Source::Github(user), Metric::Followers) => (
            format!(
                "url = \"https://api.github.com/users/{user}\"\nheader = \"Accept: application/vnd.github+json\"\n"
            ),
            Box::new(parse_github_followers),
        ),
        (Source::Youtube(handle), metric) => {
            if !valid_key(key) {
                return None;
            }
            let field = match metric {
                Metric::Followers => "subscriberCount",
                Metric::Views => "viewCount",
            };
            (
                format!(
                    "url = \"https://www.googleapis.com/youtube/v3/channels?part=statistics&forHandle=%40{}\"\nheader = \"x-goog-api-key: {key}\"\n",
                    handle.trim_start_matches('@')
                ),
                Box::new(move |json| parse_youtube_stat(json, field)),
            )
        }
        // GitHub has no views to show.
        (Source::Github(_), Metric::Views) => return None,
    };
    let curl = PathBuf::from(std::env::var_os("SystemRoot")?)
        .join("System32")
        .join("curl.exe");
    let mut child = Command::new(curl)
        .args(["-sS", "--max-time", "15", "-A", "PixelIsla", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(config.as_bytes()).ok()?;
    let output = child.wait_with_output().ok()?;
    if !output.status.success() || output.stdout.len() > MAX_ANSWER_BYTES {
        return None;
    }
    parse(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_parsed_and_anything_odd_is_refused() {
        assert_eq!(
            parse_account("github:octocat"),
            Some(Source::Github("octocat".into()))
        );
        assert_eq!(
            parse_account(" YouTube : @ejemplo "),
            Some(Source::Youtube("@ejemplo".into()))
        );
        assert_eq!(
            parse_account("youtube:ejemplo"),
            Some(Source::Youtube("@ejemplo".into()))
        );
        for bad in [
            "",
            "github",
            "github:",
            "github:-x",
            "github:a/b",
            "youtube:@a",
            "youtube:@a b c",
            "youtube:@x\"; rm",
            "tiktok:@x",
        ] {
            assert_eq!(parse_account(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_clean_keys_reach_curl() {
        assert!(valid_key("AIzaSyA-1234567890_abcdefghijklmnopqrs"));
        assert!(!valid_key("short"));
        assert!(!valid_key("AIzaSyA-1234567890_abcdefghijklmn\"opqrs"));
        assert!(!valid_key("AIzaSyA-1234567890 abcdefghijklmnopqrs"));
    }

    #[test]
    fn the_answers_of_both_services_are_read() {
        assert_eq!(
            parse_github_followers(r#"{"login":"x","followers":1234,"following":3}"#),
            Some(1234)
        );
        assert_eq!(parse_github_followers(r#"{"message":"Not Found"}"#), None);
        let youtube = r#"{"items":[{"statistics":{"viewCount":"987654","subscriberCount":"4321","hiddenSubscriberCount":false,"videoCount":"10"}}]}"#;
        assert_eq!(parse_youtube_stat(youtube, "viewCount"), Some(987_654));
        assert_eq!(parse_youtube_stat(youtube, "subscriberCount"), Some(4321));
        let hidden = r#"{"items":[{"statistics":{"viewCount":"5","subscriberCount":"0","hiddenSubscriberCount":true}}]}"#;
        assert_eq!(parse_youtube_stat(hidden, "subscriberCount"), None);
        assert_eq!(parse_youtube_stat(hidden, "viewCount"), Some(5));
        assert_eq!(parse_youtube_stat(r#"{"items":[]}"#, "viewCount"), None);
        assert_eq!(parse_youtube_stat("no es json", "viewCount"), None);
    }

    #[test]
    fn big_numbers_are_shortened() {
        for (n, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1.0K"),
            (1_234, "1.2K"),
            (34_900, "34K"),
            (123_456, "123K"),
            (1_500_000, "1.5M"),
            (2_345_678_901, "2.3B"),
        ] {
            assert_eq!(compact(n), text, "{n}");
        }
    }

    #[test]
    fn the_first_number_of_the_day_is_the_baseline() {
        // No file yet: today starts at zero and the baseline is saved.
        assert_eq!(
            gain_today(None, "2026-12-21", 100),
            (0, Some("2026-12-21 100".into()))
        );
        // Same day: the difference, nothing to save.
        assert_eq!(
            gain_today(Some("2026-12-21 100"), "2026-12-21", 107),
            (7, None)
        );
        assert_eq!(
            gain_today(Some("2026-12-21 100"), "2026-12-21", 98),
            (-2, None)
        );
        // A new day starts again.
        assert_eq!(
            gain_today(Some("2026-12-20 100"), "2026-12-21", 107),
            (0, Some("2026-12-21 107".into()))
        );
        // A broken file is ignored.
        assert_eq!(
            gain_today(Some("basura"), "2026-12-21", 5),
            (0, Some("2026-12-21 5".into()))
        );
    }
}
