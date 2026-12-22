//! Connects and disconnects the hooks of the AI coding agents (Claude Code,
//! Codex, Antigravity) to the local API of the island (`/agent`).
//!
//! Nothing here runs by itself: the Settings buttons call [`connect`] and
//! [`disconnect`]. Both touch only the entries that carry this island's own
//! address (`127.0.0.1:<port>/agent?source=<agent>`), keep everything else in
//! the file as it was (key order, indentation, line endings, BOM), and save a
//! dated copy of the file next to it (`<name>.pixelisla-backup-<date>`) before
//! writing. A symbolic link is followed, never replaced.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};
use thiserror::Error;

/// Name of the copy kept next to a file before it is changed (older versions
/// wrote exactly this; now a date follows: `.pixelisla-backup-20261221-153000`).
pub const BACKUP_SUFFIX: &str = ".pixelisla-backup";
/// How many copies are kept: the first one ever (the file as the user had it)
/// and the most recent ones.
const KEEP_BACKUPS: usize = 3;
/// Port of another island that writes the same kind of entries: they are never ours.
const OTHER_ISLAND_PORT: u16 = 47823;
/// How many times a change is retried when the file moves under it.
const TRIES: usize = 3;
/// Key of the hook set Antigravity reads (its file is grouped by name).
const ANTIGRAVITY_SET: &str = "pixelisla";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
}

impl Agent {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Antigravity];

    /// The value of `?source=` in the address of its hooks.
    #[must_use]
    pub const fn source(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    /// File of the agent under the user's home folder, or under the folder its
    /// own variable names (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`).
    #[must_use]
    pub fn file(self, home: &Path) -> PathBuf {
        self.file_with(home, |name| std::env::var_os(name))
    }

    /// [`Self::file`] with the environment given.
    #[must_use]
    pub fn file_with(
        self,
        home: &Path,
        var: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> PathBuf {
        let own_folder = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        match self {
            Self::Claude => own_folder("CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| home.join(".claude"))
                .join("settings.json"),
            Self::Codex => own_folder("CODEX_HOME")
                .unwrap_or_else(|| home.join(".codex"))
                .join("hooks.json"),
            Self::Antigravity => home.join(".gemini").join("config").join("hooks.json"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Connected,
    NotConnected,
    /// The agent's folder does not exist: it is not installed here.
    NotFound,
    /// The file is there but is not valid JSON (comments, half written): it is
    /// not touched, and it must not look «not installed».
    Unreadable,
}

#[derive(Debug, Error)]
pub enum HookError {
    #[error("no se pudo leer `{0}`")]
    Read(PathBuf, #[source] io::Error),
    #[error("`{0}` no es un JSON válido: no se toca")]
    Invalid(PathBuf),
    #[error("`{0}` no tiene la forma esperada: no se toca")]
    Shape(PathBuf),
    #[error("no se pudo guardar `{0}`")]
    Write(PathBuf, #[source] io::Error),
    #[error("`{0}` cambiaba mientras se guardaba: vuelve a intentarlo")]
    Busy(PathBuf),
    #[error("no hay esa copia de seguridad de `{0}`")]
    NoBackup(PathBuf),
}

/// The address the hooks of `source` report to.
#[must_use]
pub fn hook_url(port: u16, source: &str) -> String {
    format!("http://127.0.0.1:{port}/agent?source={source}")
}

/// The line that a custom agent adds to its own script.
#[must_use]
pub fn custom_agent_line(port: u16, name: &str) -> String {
    format!(
        "curl.exe -s -m 2 --data-binary \"@-\" \"{}\"",
        hook_url(port, name)
    )
}

fn curl(url: &str) -> String {
    format!("curl.exe -s -m 2 --data-binary \"@-\" \"{url}\"")
}

/// Events with `matcher: "*"` and events without, per agent.
const CLAUDE_EVENTS: [(&str, bool); 12] = [
    ("UserPromptSubmit", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
    ("PostToolUseFailure", true),
    ("PermissionRequest", true),
    ("PermissionDenied", true),
    ("Notification", false),
    ("Elicitation", false),
    ("ElicitationResult", false),
    ("Stop", false),
    ("StopFailure", false),
    ("SessionEnd", false),
];
const CODEX_EVENTS: [(&str, bool); 7] = [
    ("UserPromptSubmit", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
    ("PermissionRequest", true),
    ("Stop", false),
    ("Interrupt", false),
    ("SessionEnd", false),
];

fn group(entry: &Value, matcher: bool) -> Value {
    let mut group = Map::new();
    if matcher {
        group.insert("matcher".into(), json!("*"));
    }
    group.insert("hooks".into(), json!([entry]));
    Value::Object(group)
}

/// Which entries count as the island's.
#[derive(Clone, Copy)]
enum Mine {
    /// Exactly this port: what is written, and what «connected» means.
    Port(u16),
    /// Any port but the other island's: also the entries left by an earlier port.
    AnyOfOurs,
}

impl Mine {
    fn accepts(self, port: u16) -> bool {
        match self {
            Self::Port(wanted) => port == wanted,
            Self::AnyOfOurs => port != OTHER_ISLAND_PORT,
        }
    }
}

/// The ports of the addresses `http://127.0.0.1:<port>/agent?source=<source>`
/// found in `text`. The address must end right there (end of text, a quote or
/// a space): `?source=claude-worker` is another agent, not `claude`.
fn ports_in(text: &str, source: &str) -> Vec<u16> {
    const START: &str = "http://127.0.0.1:";
    let path = format!("/agent?source={source}");
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(START) {
        rest = &rest[at + START.len()..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(port) = rest[..digits].parse::<u16>() else {
            continue;
        };
        if let Some(after) = rest[digits..].strip_prefix(path.as_str())
            && after
                .chars()
                .next()
                .is_none_or(|c| matches!(c, '"' | '\'' | ' ' | '\t' | '\r' | '\n'))
        {
            found.push(port);
        }
    }
    found
}

fn ours(entry: &Value, source: &str, mine: Mine) -> bool {
    let at = |key: &str| entry.get(key).and_then(Value::as_str);
    ["url", "command"]
        .into_iter()
        .filter_map(at)
        .any(|text| ports_in(text, source).into_iter().any(|p| mine.accepts(p)))
}

fn object<'a>(value: &'a mut Value, key: &str) -> Option<&'a mut Map<String, Value>> {
    let root = value.as_object_mut()?;
    root.entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
}

/// Whether any entry of the `hooks` tree is the island's.
fn contains(value: &Value, source: &str, mine: Mine) -> bool {
    match value {
        Value::Object(map) => {
            map.values().any(|child| contains(child, source, mine)) || ours(value, source, mine)
        }
        Value::Array(items) => items.iter().any(|child| contains(child, source, mine)),
        _ => false,
    }
}

/// Adds the island's entries to `root`. `None` when the file has the wrong shape.
fn add(agent: Agent, root: &mut Value, port: u16) -> Option<()> {
    if !root.is_object() {
        return None;
    }
    let url = hook_url(port, agent.source());
    match agent {
        Agent::Claude => {
            let entry = json!({"type": "http", "url": url, "timeout": 3});
            let hooks = object(root, "hooks")?;
            for (event, matcher) in CLAUDE_EVENTS {
                push_group(hooks, event, agent.source(), port, group(&entry, matcher))?;
            }
        }
        Agent::Codex => {
            let entry = json!({"type": "command", "command": curl(&url), "timeout": 3});
            let hooks = object(root, "hooks")?;
            for (event, matcher) in CODEX_EVENTS {
                push_group(hooks, event, agent.source(), port, group(&entry, matcher))?;
            }
        }
        Agent::Antigravity => {
            let entry = json!({"type": "command", "command": curl(&url), "timeout": 3});
            let set = Map::from_iter([
                ("PreInvocation".to_owned(), json!([entry])),
                ("PostToolUse".to_owned(), json!([group(&entry, true)])),
                ("Stop".to_owned(), json!([entry])),
            ]);
            root.as_object_mut()?
                .insert(ANTIGRAVITY_SET.to_owned(), Value::Object(set));
        }
    }
    Some(())
}

fn push_group(
    hooks: &mut Map<String, Value>,
    event: &str,
    source: &str,
    port: u16,
    new: Value,
) -> Option<()> {
    let list = hooks
        .entry(event.to_owned())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()?;
    // Connecting twice adds nothing.
    if !list
        .iter()
        .any(|existing| contains(existing, source, Mine::Port(port)))
    {
        list.push(new);
    }
    Some(())
}

/// Removes exactly the island's entries; what is left empty because of it goes too.
fn remove(agent: Agent, root: &mut Value, _port: u16) -> Option<()> {
    let source = agent.source();
    let root = root.as_object_mut()?;
    match agent {
        Agent::Antigravity => {
            root.remove(ANTIGRAVITY_SET);
        }
        Agent::Claude | Agent::Codex => {
            let hooks = root.get_mut("hooks").and_then(Value::as_object_mut);
            if let Some(hooks) = hooks {
                for list in hooks.values_mut() {
                    if let Some(list) = list.as_array_mut() {
                        for group in list.iter_mut() {
                            if let Some(inner) =
                                group.get_mut("hooks").and_then(Value::as_array_mut)
                            {
                                inner.retain(|entry| !ours(entry, source, Mine::AnyOfOurs));
                            }
                        }
                        list.retain(|group| {
                            group
                                .get("hooks")
                                .and_then(Value::as_array)
                                .is_none_or(|inner| !inner.is_empty())
                        });
                    }
                }
                hooks.retain(|_, list| list.as_array().is_none_or(|items| !items.is_empty()));
            }
            if root
                .get("hooks")
                .and_then(Value::as_object)
                .is_some_and(Map::is_empty)
            {
                root.remove("hooks");
            }
        }
    }
    Some(())
}

/// How a file is laid out, so that it is written back the same way.
struct Layout {
    indent: String,
    crlf: bool,
    final_newline: bool,
    /// The file began with a byte order mark.
    bom: bool,
}

fn layout_of(text: &str) -> Layout {
    let bom = text.starts_with('\u{feff}');
    let indent = text
        .lines()
        .find_map(|line| {
            let trimmed = line.trim_start_matches([' ', '\t']);
            (trimmed.len() < line.len() && trimmed.starts_with('"'))
                .then(|| line[..line.len() - trimmed.len()].to_owned())
        })
        .unwrap_or_else(|| "  ".to_owned());
    Layout {
        indent,
        crlf: text.contains("\r\n"),
        final_newline: text.ends_with('\n'),
        bom,
    }
}

fn render(value: &Value, layout: &Layout) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(layout.indent.as_bytes());
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    if serde::Serialize::serialize(value, &mut serializer).is_err() {
        return String::new();
    }
    let mut text = String::from_utf8(out).unwrap_or_default();
    if layout.bom {
        text.insert(0, '\u{feff}');
    }
    if layout.final_newline {
        text.push('\n');
    }
    if layout.crlf {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    text
}

fn read(path: &Path) -> Result<Option<(String, Value)>, HookError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(HookError::Read(path.to_owned(), error)),
    };
    let stripped = text.trim_start_matches('\u{feff}');
    if stripped.trim().is_empty() {
        return Ok(Some((text, Value::Object(Map::new()))));
    }
    serde_json::from_str(stripped)
        .map(|value| Some((text.clone(), value)))
        .map_err(|_| HookError::Invalid(path.to_owned()))
}

/// The state of `agent`'s file under `home`.
#[must_use]
pub fn status(agent: Agent, home: &Path, port: u16) -> Status {
    let path = agent.file(home);
    let folder_exists = path.parent().is_some_and(Path::is_dir);
    match read(&path) {
        Ok(Some((_, value))) => {
            if contains(&value, agent.source(), Mine::Port(port)) {
                Status::Connected
            } else {
                Status::NotConnected
            }
        }
        Ok(None) if folder_exists => Status::NotConnected,
        Err(HookError::Invalid(_)) => Status::Unreadable,
        _ => Status::NotFound,
    }
}

/// Where the bytes really go: the file a symbolic link points at, so the link
/// itself survives the swap.
fn real_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

fn save(path: &Path, text: &str) -> Result<(), HookError> {
    let write = |error| HookError::Write(path.to_owned(), error);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(write)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".pixelisla-tmp");
    let temp = PathBuf::from(temp);
    fs::write(&temp, text).map_err(write)?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        write(error)
    })
}

/// Seconds since 1970 as `YYYYMMDD-HHMMSS` (UTC), for the name of a copy.
fn stamp(unix: u64) -> String {
    let (days, secs) = (unix / 86_400, unix % 86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The copies of `path`, oldest first (the names carry the date).
fn backups_of(path: &Path) -> Vec<PathBuf> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}{BACKUP_SUFFIX}", name.to_string_lossy());
    let mut found: Vec<PathBuf> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|candidate| {
            candidate
                .file_name()
                .map(|n| n.to_string_lossy())
                .is_some_and(|n| n == prefix || n.starts_with(&format!("{prefix}-")))
        })
        .collect();
    found.sort();
    found
}

/// Saves `text` (what the file held) as a new dated copy, never over another.
/// Keeps the first copy ever and the latest ones.
fn backup(path: &Path, text: &str) -> Result<(), HookError> {
    let write = |error| HookError::Write(path.to_owned(), error);
    let existing = backups_of(path);
    // The same content as the newest copy needs no copy.
    if let Some(last) = existing.last()
        && fs::read_to_string(last).is_ok_and(|old| old == text)
    {
        return Ok(());
    }
    let base = format!("{}{BACKUP_SUFFIX}-{}", path.display(), stamp(now_unix()));
    let mut target = PathBuf::from(&base);
    let mut n = 1;
    while target.exists() {
        target = PathBuf::from(format!("{base}-{n}"));
        n += 1;
    }
    fs::write(&target, text).map_err(write)?;
    let mut all = backups_of(path);
    while all.len() > KEEP_BACKUPS {
        // Never the first one: the file as the user had it.
        let _ = fs::remove_file(all.remove(1));
    }
    Ok(())
}

/// Some copy of the agent's file that can be restored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    /// File name of the copy (what [`restore`] takes).
    pub name: String,
    /// The date part of the name (`20261221-153000`), empty for an old copy.
    pub stamp: String,
}

/// The copies of `agent`'s file, newest first.
#[must_use]
pub fn backups(agent: Agent, home: &Path) -> Vec<Backup> {
    let path = real_path(&agent.file(home));
    let mut list: Vec<Backup> = backups_of(&path)
        .into_iter()
        .filter_map(|copy| {
            let name = copy.file_name()?.to_string_lossy().into_owned();
            let stamp = name
                .split_once(&format!("{BACKUP_SUFFIX}-"))
                .map(|(_, rest)| rest.chars().take(15).collect::<String>())
                .unwrap_or_default();
            Some(Backup { name, stamp })
        })
        .collect();
    list.reverse();
    list
}

/// Puts the copy called `name` back as the agent's file. The file as it is now
/// is saved first as a copy of its own, so nothing is lost by restoring.
pub fn restore(agent: Agent, home: &Path, name: &str) -> Result<(), HookError> {
    let path = real_path(&agent.file(home));
    let copy = backups_of(&path)
        .into_iter()
        .find(|candidate| {
            candidate
                .file_name()
                .is_some_and(|n| n.to_string_lossy() == name)
        })
        .ok_or_else(|| HookError::NoBackup(path.clone()))?;
    let text = fs::read_to_string(&copy).map_err(|error| HookError::Read(copy.clone(), error))?;
    if let Ok(now) = fs::read_to_string(&path) {
        backup(&path, &now)?;
    }
    save(&path, &text)
}

fn change(
    agent: Agent,
    home: &Path,
    port: u16,
    edit: fn(Agent, &mut Value, u16) -> Option<()>,
    create: bool,
) -> Result<(), HookError> {
    change_with(agent, home, port, edit, create, &mut |_| {})
}

/// [`change`], calling `between(attempt)` after the new text is ready and
/// before it is swapped in (a test makes the file move there).
fn change_with(
    agent: Agent,
    home: &Path,
    port: u16,
    edit: fn(Agent, &mut Value, u16) -> Option<()>,
    create: bool,
    between: &mut dyn FnMut(usize),
) -> Result<(), HookError> {
    // A link is followed: the real file is what changes.
    let path = real_path(&agent.file(home));
    for attempt in 0..TRIES {
        let found = read(&path)?;
        let original = found.as_ref().map(|(text, _)| text.clone());
        let (text, mut value) = match found {
            Some(found) => found,
            None if create => (String::new(), Value::Object(Map::new())),
            None => return Ok(()),
        };
        let before = value.clone();
        edit(agent, &mut value, port).ok_or_else(|| HookError::Shape(path.clone()))?;
        if value == before && path.exists() {
            return Ok(());
        }
        let layout = if text.is_empty() {
            Layout {
                indent: "  ".into(),
                crlf: false,
                final_newline: true,
                bom: false,
            }
        } else {
            layout_of(&text)
        };
        let new = render(&value, &layout);
        between(attempt);
        // Someone (the agent itself saving its settings) wrote in the meantime:
        // start again from what is there now, so that their change is not lost.
        if fs::read_to_string(&path).ok() != original {
            continue;
        }
        if !text.is_empty() {
            backup(&path, &text)?;
        }
        return save(&path, &new);
    }
    Err(HookError::Busy(path))
}

/// Writes the island's hooks into the agent's file (created if it is missing).
pub fn connect(agent: Agent, home: &Path, port: u16) -> Result<(), HookError> {
    change(agent, home, port, add, true)
}

/// Takes the island's hooks out of the agent's file, and nothing else.
pub fn disconnect(agent: Agent, home: &Path, port: u16) -> Result<(), HookError> {
    change(agent, home, port, remove, false)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const PORT: u16 = 47824;

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pixel-isla-hooks-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    const CLAUDE_FILE: &str = "{\n  \"model\": \"opus\",\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"echo listo\"\n          }\n        ]\n      }\n    ],\n    \"SessionStart\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"echo hola\"\n          }\n        ]\n      }\n    ]\n  },\n  \"theme\": \"dark\"\n}\n";

    #[test]
    fn claude_connect_adds_twelve_events_keeps_the_rest_and_disconnect_restores_the_file() {
        let home = home("claude");
        let path = Agent::Claude.file(&home);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(&path, CLAUDE_FILE).expect("write");
        assert_eq!(status(Agent::Claude, &home, PORT), Status::NotConnected);

        connect(Agent::Claude, &home, PORT).expect("connect");
        assert_eq!(status(Agent::Claude, &home, PORT), Status::Connected);
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read"))
            .expect("still valid JSON");
        let hooks = value["hooks"].as_object().expect("hooks");
        assert_eq!(hooks.len(), 13, "12 events + the user's SessionStart");
        // The user's own entry stays first in its event; ours is added after it.
        assert_eq!(hooks["Stop"].as_array().expect("stop").len(), 2);
        assert_eq!(
            hooks["Stop"][1]["hooks"][0]["url"],
            "http://127.0.0.1:47824/agent?source=claude"
        );
        assert_eq!(hooks["PreToolUse"][0]["matcher"], "*");
        assert!(hooks["Notification"][0].get("matcher").is_none());
        assert_eq!(value["model"], "opus");
        // The backup is the file as it was.
        let copies = backups(Agent::Claude, &home);
        assert_eq!(copies.len(), 1);
        assert_eq!(
            fs::read_to_string(path.with_file_name(&copies[0].name)).expect("backup"),
            CLAUDE_FILE
        );

        // Connecting again adds nothing.
        let once = fs::read_to_string(&path).expect("read");
        connect(Agent::Claude, &home, PORT).expect("connect again");
        assert_eq!(fs::read_to_string(&path).expect("read"), once);

        disconnect(Agent::Claude, &home, PORT).expect("disconnect");
        assert_eq!(fs::read_to_string(&path).expect("read"), CLAUDE_FILE);
        assert_eq!(status(Agent::Claude, &home, PORT), Status::NotConnected);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn the_other_islands_entries_on_another_port_are_never_touched() {
        let home = home("coexist");
        let path = Agent::Claude.file(&home);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        let theirs = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"http\",\n            \"url\": \"http://127.0.0.1:47823/agent?source=claude\",\n            \"timeout\": 3\n          }\n        ]\n      }\n    ]\n  }\n}\n";
        fs::write(&path, theirs).expect("write");
        assert_eq!(status(Agent::Claude, &home, PORT), Status::NotConnected);
        connect(Agent::Claude, &home, PORT).expect("connect");
        disconnect(Agent::Claude, &home, PORT).expect("disconnect");
        assert_eq!(fs::read_to_string(&path).expect("read"), theirs);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn codex_and_antigravity_create_missing_files_and_leave_an_empty_object() {
        let home = home("others");
        for agent in [Agent::Codex, Agent::Antigravity] {
            assert_eq!(status(agent, &home, PORT), Status::NotFound);
            connect(agent, &home, PORT).expect("connect");
            assert_eq!(status(agent, &home, PORT), Status::Connected);
            let text = fs::read_to_string(agent.file(&home)).expect("read");
            assert!(text.contains("curl.exe -s -m 2"), "{text}");
            assert!(text.contains(&format!("source={}", agent.source())));
            disconnect(agent, &home, PORT).expect("disconnect");
            assert_eq!(fs::read_to_string(agent.file(&home)).expect("read"), "{}\n");
            assert_eq!(status(agent, &home, PORT), Status::NotConnected);
        }
        let codex: Value =
            serde_json::from_str(&fs::read_to_string(Agent::Codex.file(&home)).expect("read"))
                .expect("json");
        assert_eq!(codex, json!({}));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_broken_file_is_not_touched_and_reports_why() {
        let home = home("broken");
        let path = Agent::Claude.file(&home);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(&path, "{ esto no es JSON").expect("write");
        assert!(matches!(
            connect(Agent::Claude, &home, PORT),
            Err(HookError::Invalid(_))
        ));
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "{ esto no es JSON"
        );
        fs::write(&path, "[1, 2]").expect("write");
        assert!(matches!(
            connect(Agent::Claude, &home, PORT),
            Err(HookError::Shape(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), "[1, 2]");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn crlf_and_tab_files_keep_their_layout() {
        let home = home("crlf");
        let path = Agent::Codex.file(&home);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        let original = "{\r\n\t\"otro\": 1\r\n}\r\n";
        fs::write(&path, original).expect("write");
        connect(Agent::Codex, &home, PORT).expect("connect");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("\r\n\t\"hooks\""), "{text:?}");
        assert!(text.ends_with("}\r\n"));
        assert!(!text.replace("\r\n", "").contains('\n'));
        disconnect(Agent::Codex, &home, PORT).expect("disconnect");
        assert_eq!(fs::read_to_string(&path).expect("read"), original);
        let _ = fs::remove_dir_all(&home);
    }

    fn claude_file(home: &Path, text: &str) -> PathBuf {
        let path = Agent::Claude.file(home);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(&path, text).expect("write");
        path
    }

    #[test]
    fn another_agent_whose_name_starts_the_same_is_not_ours() {
        let home = home("prefix");
        let theirs = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"curl.exe -s -m 2 --data-binary \\\"@-\\\" \\\"http://127.0.0.1:47824/agent?source=claude-worker\\\"\"\n          },\n          {\n            \"type\": \"http\",\n            \"url\": \"http://127.0.0.1:47824/agent?source=claude2\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
        let path = claude_file(&home, theirs);
        // Not connected: those are other agents.
        assert_eq!(status(Agent::Claude, &home, PORT), Status::NotConnected);
        connect(Agent::Claude, &home, PORT).expect("connect");
        disconnect(Agent::Claude, &home, PORT).expect("disconnect");
        assert_eq!(fs::read_to_string(&path).expect("read"), theirs);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn entries_left_on_an_earlier_port_go_with_disconnect_but_the_others_stay() {
        let home = home("oldport");
        claude_file(&home, "{}\n");
        connect(Agent::Claude, &home, 47999).expect("connect on the old port");
        // The port changed: connected on the new one is false, yet disconnecting cleans up.
        assert_eq!(status(Agent::Claude, &home, PORT), Status::NotConnected);
        disconnect(Agent::Claude, &home, PORT).expect("disconnect");
        let text = fs::read_to_string(Agent::Claude.file(&home)).expect("read");
        assert_eq!(text, "{}\n", "{text}");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn copies_are_dated_never_overwritten_and_the_first_one_is_kept() {
        let home = home("copies");
        let path = claude_file(&home, CLAUDE_FILE);
        for _ in 0..4 {
            connect(Agent::Claude, &home, PORT).expect("connect");
            disconnect(Agent::Claude, &home, PORT).expect("disconnect");
            // Another edit in between so each change has something new to save.
            let text = fs::read_to_string(&path).expect("read") + "\n";
            fs::write(&path, text).expect("edit");
        }
        let copies = backups(Agent::Claude, &home);
        assert_eq!(copies.len(), KEEP_BACKUPS);
        // The oldest copy is the file as the user had it, not a later state.
        let oldest = path.with_file_name(&copies.last().expect("oldest").name);
        assert_eq!(fs::read_to_string(oldest).expect("read"), CLAUDE_FILE);
        assert!(copies[0].stamp.len() == 15, "{copies:?}");
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn restoring_a_copy_brings_it_back_and_keeps_what_was_there() {
        let home = home("restore");
        let path = claude_file(&home, CLAUDE_FILE);
        connect(Agent::Claude, &home, PORT).expect("connect");
        let connected = fs::read_to_string(&path).expect("read");
        let copy = backups(Agent::Claude, &home).remove(0);
        restore(Agent::Claude, &home, &copy.name).expect("restore");
        assert_eq!(fs::read_to_string(&path).expect("read"), CLAUDE_FILE);
        // The connected version was saved before being replaced.
        assert!(backups(Agent::Claude, &home).iter().any(|b| {
            fs::read_to_string(path.with_file_name(&b.name)).is_ok_and(|t| t == connected)
        }));
        assert!(matches!(
            restore(Agent::Claude, &home, "otra.cosa"),
            Err(HookError::NoBackup(_))
        ));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_write_that_lands_while_we_save_is_not_lost() {
        let home = home("race");
        let path = claude_file(&home, "{\n  \"a\": 1\n}\n");
        let mut moved = false;
        change_with(Agent::Claude, &home, PORT, add, true, &mut |_| {
            if !moved {
                moved = true;
                fs::write(&path, "{\n  \"a\": 1,\n  \"concurrente\": true\n}\n").expect("write");
            }
        })
        .expect("change");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("concurrente"), "{text}");
        assert!(text.contains("47824"), "{text}");
        // A file that keeps moving gives up instead of overwriting.
        let busy = claude_file(&home, "{}\n");
        let mut n = 0;
        let result = change_with(Agent::Claude, &home, PORT, add, true, &mut |_| {
            n += 1;
            fs::write(&busy, format!("{{\"n\": {n}}}\n")).expect("write");
        });
        assert!(matches!(result, Err(HookError::Busy(_))));
        assert!(
            fs::read_to_string(&busy)
                .expect("read")
                .starts_with("{\"n\"")
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_symbolic_link_is_followed_not_replaced() {
        let home = home("link");
        let real = home.join("real-settings.json");
        fs::write(&real, "{\n  \"a\": 1\n}\n").expect("write");
        let link = Agent::Claude.file(&home);
        fs::create_dir_all(link.parent().expect("parent")).expect("dir");
        if std::os::windows::fs::symlink_file(&real, &link).is_err() {
            // Creating links needs a privilege this machine may not give.
            let _ = fs::remove_dir_all(&home);
            return;
        }
        connect(Agent::Claude, &home, PORT).expect("connect");
        assert!(
            fs::symlink_metadata(&link)
                .expect("meta")
                .file_type()
                .is_symlink()
        );
        assert!(fs::read_to_string(&real).expect("read").contains("47824"));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn the_byte_order_mark_survives() {
        let home = home("bom");
        let path = claude_file(&home, "\u{feff}{\r\n  \"a\": 1\r\n}\r\n");
        connect(Agent::Claude, &home, PORT).expect("connect");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.starts_with('\u{feff}'), "{text:?}");
        disconnect(Agent::Claude, &home, PORT).expect("disconnect");
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "\u{feff}{\r\n  \"a\": 1\r\n}\r\n"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_broken_file_is_unreadable_not_missing() {
        let home = home("unreadable");
        claude_file(&home, "{ // un comentario\n}");
        assert_eq!(status(Agent::Claude, &home, PORT), Status::Unreadable);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn the_agents_own_variables_choose_the_folder() {
        let home = Path::new("C:\\Users\\demo");
        let none = |_: &str| None;
        assert_eq!(
            Agent::Claude.file_with(home, none),
            home.join(".claude").join("settings.json")
        );
        let vars = |name: &str| match name {
            "CLAUDE_CONFIG_DIR" => Some("D:\\cfg\\claude".into()),
            "CODEX_HOME" => Some("relativa".into()),
            _ => None,
        };
        assert_eq!(
            Agent::Claude.file_with(home, vars),
            Path::new("D:\\cfg\\claude").join("settings.json")
        );
        // A relative value is not trusted.
        assert_eq!(
            Agent::Codex.file_with(home, vars),
            home.join(".codex").join("hooks.json")
        );
    }

    #[test]
    fn a_copy_is_named_by_its_utc_date() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_800_000_000), "20270115-080000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
    }

    #[test]
    fn disconnecting_a_file_that_does_not_exist_does_nothing() {
        let home = home("nothing");
        disconnect(Agent::Claude, &home, PORT).expect("disconnect");
        assert!(!Agent::Claude.file(&home).exists());
        assert_eq!(
            custom_agent_line(PORT, "mi-bot"),
            "curl.exe -s -m 2 --data-binary \"@-\" \"http://127.0.0.1:47824/agent?source=mi-bot\""
        );
        let _ = fs::remove_dir_all(&home);
    }
}
