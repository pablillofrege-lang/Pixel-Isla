//! Platform-independent state machine and event parser for AI coding agents
//! (Claude Code, Codex, Antigravity and custom agents) reporting to `/agent`.

use std::path::Path;

/// Which AI agent harness sent the event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentSource {
    Claude,
    Codex,
    Antigravity,
    Custom(String),
}

impl AgentSource {
    #[must_use]
    pub fn from_query(raw: &str, custom_allowed: &[String]) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("claude") || trimmed.eq_ignore_ascii_case("claude-code") {
            return Some(Self::Claude);
        }
        if trimmed.eq_ignore_ascii_case("codex") {
            return Some(Self::Codex);
        }
        if trimmed.eq_ignore_ascii_case("antigravity") || trimmed.eq_ignore_ascii_case("gemini") {
            return Some(Self::Antigravity);
        }
        custom_allowed
            .iter()
            .find(|name| name.eq_ignore_ascii_case(trimmed))
            .map(|name| Self::Custom(name.clone()))
    }

    #[must_use]
    pub fn display_name(&self) -> &str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Custom(name) => name.as_str(),
        }
    }

    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Claude => "claude".into(),
            Self::Codex => "codex".into(),
            Self::Antigravity => "antigravity".into(),
            Self::Custom(name) => name.to_ascii_lowercase(),
        }
    }
}

/// Lifecycle state of an agent session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentStatus {
    /// Waiting for user approval / permission (`PermissionRequest`, `Elicitation`).
    NeedsYou = 0,
    /// Actively executing a prompt or tool (`UserPromptSubmit`, `PreToolUse`, `PostToolUse`).
    Working = 1,
    /// Finished its turn (`Stop`, `StopFailure`, `PermissionDenied`).
    Done = 2,
}

/// Parsed event received from `/agent?source=...`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentEvent {
    pub source: AgentSource,
    pub session_id: String,
    pub cwd: String,
    pub project: String,
    pub hook_event: String,
    pub status: AgentStatus,
    /// `None` leaves the session's last activity as it was.
    pub action: Option<AgentActivity>,
    pub ended: bool,
    /// A notice that says nothing about the state (`auth_success`…): it must
    /// neither move a session nor start one.
    pub keeps_status: bool,
}

/// One tracked agent session shown in the island pill and Agents tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSession {
    pub id: String,
    pub source: AgentSource,
    pub project: String,
    pub cwd: String,
    pub action: AgentActivity,
    pub status: AgentStatus,
    pub started_unix: u64,
    pub updated_unix: u64,
}

/// Result of applying an event to [`AgentStore`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentTransition {
    /// Session just entered `NeedsYou` (show persistent permission toast).
    pub needs_permission: Option<AgentSession>,
    /// Session just transitioned from `Working`/`NeedsYou` to `Done`.
    pub finished: Option<AgentSession>,
    /// A previously active `NeedsYou` state was resolved (clear persistent toast if none remain).
    pub cleared_permission: bool,
    /// Visual state changed.
    pub changed: bool,
}

/// Summary counts shown in the Agents tab header chips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentSummary {
    pub needs_you: usize,
    pub working: usize,
    pub done: usize,
}

/// Extracts the project folder name from a `cwd` path.
#[must_use]
pub fn project_name_from_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return String::new();
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| trimmed.to_owned())
}

/// What kind of tool an agent uses. The words are the app's: this crate only
/// says *what* is happening and the interface writes it in the user's language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Command,
    Read,
    Edit,
    Search,
    Other(String),
    Unknown,
}

impl ToolKind {
    #[must_use]
    pub fn from_tool_name(tool_name: &str) -> Self {
        let clean = tool_name.trim();
        match clean.to_ascii_lowercase().as_str() {
            "bash" | "run_command" | "shell" | "terminal" | "exec" => Self::Command,
            "read" | "read_file" | "view_file" => Self::Read,
            "edit" | "write" | "edit_file" | "write_file" | "notebookedit" => Self::Edit,
            "grep" | "glob" | "find" | "search" | "search_web" => Self::Search,
            "" => Self::Unknown,
            _ => Self::Other(clean.to_owned()),
        }
    }
}

/// What a session is doing, language-free. `Text` is the agent's own sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentActivity {
    Text(String),
    Working,
    Thinking,
    Finished,
    PermissionDenied,
    NeedsPermission,
    /// «Allow …?» for a tool.
    Allow(ToolKind),
    /// A tool in use, with the file name when there is one.
    Tool(ToolKind, Option<String>),
}

/// Describes a tool in use or awaiting permission, from its name and optional file.
#[must_use]
pub fn describe_tool(tool_name: &str, file_hint: Option<&str>, permission: bool) -> AgentActivity {
    let kind = ToolKind::from_tool_name(tool_name);
    if permission {
        return AgentActivity::Allow(kind);
    }
    if kind == ToolKind::Unknown {
        return AgentActivity::Working;
    }
    let short_file = file_hint
        .and_then(|p| Path::new(p.trim()).file_name().and_then(|n| n.to_str()))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    AgentActivity::Tool(kind, short_file)
}

/// Deserialized fields from an agent hook payload (JSON decoded by the API layer).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawAgentPayload {
    pub hook_event: String,
    pub session_id: String,
    pub cwd: String,
    pub project: String,
    pub tool_name: String,
    pub file_hint: Option<String>,
    pub message: String,
    pub notification_type: String,
    pub status: String,
}

/// Converts a decoded hook payload into an [`AgentEvent`].
#[must_use]
pub fn classify_agent_event(source: AgentSource, raw: RawAgentPayload) -> AgentEvent {
    let hook_event = raw.hook_event.trim().to_owned();
    let cwd = raw.cwd.trim().to_owned();
    let explicit_project = raw.project.trim();
    let project = if !explicit_project.is_empty() {
        explicit_project.to_owned()
    } else {
        let from_cwd = project_name_from_cwd(&cwd);
        if from_cwd.is_empty() {
            source.display_name().to_owned()
        } else {
            from_cwd
        }
    };

    let raw_session = raw.session_id.trim();
    let session_id = if raw_session.is_empty() {
        format!("{}:{}", source.key(), project)
    } else {
        format!("{}:{raw_session}", source.key())
    };

    let tool_name = raw.tool_name.trim();
    let file_hint = raw.file_hint.as_deref();
    let message = raw.message.trim().to_owned();
    let notif_type = raw.notification_type.trim();

    // What the agent itself wrote wins over our own wording.
    let text = |own: AgentActivity| {
        Some(if message.is_empty() {
            own
        } else {
            AgentActivity::Text(message.clone())
        })
    };
    let ev_lower = hook_event.to_ascii_lowercase();
    let mut keeps_status = false;
    let (status, action, ended) = match ev_lower.as_str() {
        "sessionend" | "session_end" => (AgentStatus::Done, None, true),
        "permissionrequest" | "permission_request" | "elicitation" => (
            AgentStatus::NeedsYou,
            text(describe_tool(tool_name, file_hint, true)),
            false,
        ),
        "notification" => match notif_type.to_ascii_lowercase().as_str() {
            "permission_prompt" | "elicitation_dialog" => (
                AgentStatus::NeedsYou,
                text(AgentActivity::NeedsPermission),
                false,
            ),
            // Claude sends this about a minute after finishing a turn, when
            // nobody answers: the agent is idle, not working.
            "idle_prompt" => (AgentStatus::Done, Some(AgentActivity::Finished), false),
            // `auth_success` and anything new: only the sentence, never the state.
            _ => {
                keeps_status = true;
                (AgentStatus::Working, text(AgentActivity::Working), false)
            }
        },
        "stop" | "stopfailure" | "stop_failure" | "interrupt" | "done" | "finished" => {
            (AgentStatus::Done, text(AgentActivity::Finished), false)
        }
        "permissiondenied" | "permission_denied" => (
            AgentStatus::Done,
            text(AgentActivity::PermissionDenied),
            false,
        ),
        "pretooluse" | "pre_tool_use" | "posttooluse" | "post_tool_use" | "posttoolusefailure" => (
            AgentStatus::Working,
            text(describe_tool(tool_name, file_hint, false)),
            false,
        ),
        "userpromptsubmit" | "user_prompt_submit" | "elicitationresult" | "working" => {
            (AgentStatus::Working, text(AgentActivity::Thinking), false)
        }
        _ => {
            let raw_status = raw.status.trim().to_ascii_lowercase();
            let status = match raw_status.as_str() {
                "needs_you" | "permission" | "waiting" => AgentStatus::NeedsYou,
                "done" | "finished" | "ok" | "error" => AgentStatus::Done,
                _ => AgentStatus::Working,
            };
            let own = if tool_name.is_empty() {
                AgentActivity::Working
            } else {
                describe_tool(tool_name, file_hint, status == AgentStatus::NeedsYou)
            };
            (status, text(own), false)
        }
    };

    AgentEvent {
        source,
        session_id,
        cwd,
        project,
        hook_event,
        status,
        action,
        ended,
        keeps_status,
    }
}
/// Formats elapsed seconds concisely (`22s`, `3m`, `1h`).
#[must_use]
pub fn format_elapsed(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h", seconds / 3600)
    }
}

/// Maximum number of tracked sessions kept in memory.
const MAX_SESSIONS: usize = 16;

/// Store of active and recently finished AI agent sessions.
#[derive(Clone, Debug, Default)]
pub struct AgentStore {
    sessions: Vec<AgentSession>,
}

impl AgentStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, event: AgentEvent, now_unix: u64) -> AgentTransition {
        let mut tr = AgentTransition::default();

        if event.ended {
            let before = self.sessions.len();
            let was_needing = self
                .sessions
                .iter()
                .any(|s| s.id == event.session_id && s.status == AgentStatus::NeedsYou);
            self.sessions.retain(|s| s.id != event.session_id);
            tr.changed = self.sessions.len() != before;
            tr.cleared_permission = was_needing && !self.has_needs_you();
            return tr;
        }

        if event.keeps_status {
            // A notice about nothing: at most the sentence of a session we know.
            if let Some(AgentActivity::Text(text)) = event.action
                && let Some(existing) = self.sessions.iter_mut().find(|s| s.id == event.session_id)
                && existing.action != AgentActivity::Text(text.clone())
            {
                existing.action = AgentActivity::Text(text);
                tr.changed = true;
            }
            return tr;
        }

        if let Some(existing) = self.sessions.iter_mut().find(|s| s.id == event.session_id) {
            let prev_status = existing.status;
            existing.status = event.status;
            if let Some(action) = event.action {
                existing.action = action;
            }
            if !event.cwd.is_empty() {
                existing.cwd = event.cwd;
            }
            if !event.project.is_empty() {
                existing.project = event.project;
            }
            if prev_status == AgentStatus::Done && event.status != AgentStatus::Done {
                existing.started_unix = now_unix;
            }
            existing.updated_unix = now_unix;

            let snap = existing.clone();
            tr.changed = true;
            if snap.status == AgentStatus::NeedsYou {
                tr.needs_permission = Some(snap);
            } else if prev_status != AgentStatus::Done && snap.status == AgentStatus::Done {
                tr.finished = Some(snap);
            }
            if prev_status == AgentStatus::NeedsYou && !self.has_needs_you() {
                tr.cleared_permission = true;
            }
            return tr;
        }

        let session = AgentSession {
            id: event.session_id,
            source: event.source,
            project: event.project,
            cwd: event.cwd,
            action: event.action.unwrap_or(AgentActivity::Working),
            status: event.status,
            started_unix: now_unix,
            updated_unix: now_unix,
        };
        let mut evicted_waiting = false;
        if self.sessions.len() >= MAX_SESSIONS {
            // Evict oldest finished session, or oldest overall.
            if let Some(pos) = self
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, s)| s.status == AgentStatus::Done)
                .min_by_key(|(_, s)| s.updated_unix)
                .map(|(i, _)| i)
                .or_else(|| {
                    self.sessions
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, s)| s.updated_unix)
                        .map(|(i, _)| i)
                })
            {
                evicted_waiting = self.sessions.remove(pos).status == AgentStatus::NeedsYou;
            }
        }
        if session.status == AgentStatus::NeedsYou {
            tr.needs_permission = Some(session.clone());
        } else if session.status == AgentStatus::Done {
            tr.finished = Some(session.clone());
        }
        self.sessions.push(session);
        tr.changed = true;
        // A waiting session was pushed out by the limit: its notice must go too.
        tr.cleared_permission = tr.cleared_permission || (evicted_waiting && !self.has_needs_you());
        tr
    }

    /// Seconds until the next thing a screen showing the sessions would have to
    /// redraw or forget: the next change of an elapsed time (`22s` -> `3m` only
    /// moves each second under a minute, each minute under an hour), or the
    /// moment a session expires or is pruned. `None` with no sessions. Lets the
    /// interface sleep until then instead of ticking every second.
    #[must_use]
    pub fn next_change_in(
        &self,
        now_unix: u64,
        working_secs: u64,
        needs_secs: u64,
        keep_done_secs: u64,
    ) -> Option<u64> {
        let step = |secs: u64| {
            if secs < 60 {
                1
            } else if secs < 3600 {
                60 - secs % 60
            } else {
                3600 - secs % 3600
            }
        };
        self.sessions
            .iter()
            .map(|s| {
                let idle = now_unix.saturating_sub(s.updated_unix);
                let (shown, limit) = match s.status {
                    AgentStatus::Working => (s.elapsed_secs(now_unix), working_secs),
                    AgentStatus::NeedsYou => (s.elapsed_secs(now_unix), needs_secs),
                    AgentStatus::Done => (idle, keep_done_secs),
                };
                step(shown).min(limit.saturating_sub(idle).max(1))
            })
            .min()
    }

    /// Sessions that went quiet are given up: a `Working` one with no event for
    /// `working_secs` (the terminal was closed, Esc interrupted it: Claude
    /// sends no `Stop`) and a `NeedsYou` one for `needs_secs`. Both become
    /// `Done`, without a «finished» notice.
    pub fn expire(&mut self, now_unix: u64, working_secs: u64, needs_secs: u64) -> AgentTransition {
        let mut tr = AgentTransition::default();
        let mut was_waiting = false;
        for s in &mut self.sessions {
            let idle = now_unix.saturating_sub(s.updated_unix);
            let limit = match s.status {
                AgentStatus::Working => working_secs,
                AgentStatus::NeedsYou => needs_secs,
                AgentStatus::Done => continue,
            };
            if idle >= limit {
                was_waiting |= s.status == AgentStatus::NeedsYou;
                s.status = AgentStatus::Done;
                s.action = AgentActivity::Finished;
                tr.changed = true;
            }
        }
        tr.cleared_permission = was_waiting && !self.has_needs_you();
        tr
    }

    #[must_use]
    pub fn has_needs_you(&self) -> bool {
        self.sessions
            .iter()
            .any(|s| s.status == AgentStatus::NeedsYou)
    }

    #[must_use]
    pub fn summary(&self) -> AgentSummary {
        let mut s = AgentSummary::default();
        for item in &self.sessions {
            match item.status {
                AgentStatus::NeedsYou => s.needs_you += 1,
                AgentStatus::Working => s.working += 1,
                AgentStatus::Done => s.done += 1,
            }
        }
        s
    }

    /// Returns sessions ordered with `NeedsYou` first, then `Working`, then `Done`,
    /// most recently updated first within each group.
    #[must_use]
    pub fn ordered(&self) -> Vec<&AgentSession> {
        let mut list: Vec<&AgentSession> = self.sessions.iter().collect();
        list.sort_by(|a, b| {
            a.status
                .cmp(&b.status)
                .then_with(|| b.updated_unix.cmp(&a.updated_unix))
        });
        list
    }

    /// Best session to display on the idle island pill (`NeedsYou` > `Working`).
    #[must_use]
    pub fn pill_session(&self) -> Option<&AgentSession> {
        self.ordered()
            .into_iter()
            .find(|s| s.status != AgentStatus::Done)
    }

    /// Whether any session is working or waiting for the user.
    #[must_use]
    pub fn has_active(&self) -> bool {
        self.sessions.iter().any(|s| s.status != AgentStatus::Done)
    }

    /// Forgets finished sessions that nobody looked at for `max_age_secs`.
    /// Returns whether any went.
    pub fn prune_done(&mut self, now_unix: u64, max_age_secs: u64) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|s| {
            s.status != AgentStatus::Done || now_unix.saturating_sub(s.updated_unix) < max_age_secs
        });
        self.sessions.len() != before
    }

    /// «Vaciar»: drops the finished sessions and keeps the live ones.
    pub fn clear_done(&mut self) -> bool {
        let before = self.sessions.len();
        self.sessions.retain(|s| s.status != AgentStatus::Done);
        self.sessions.len() != before
    }

    #[must_use]
    pub fn session(&self, id: &str) -> Option<&AgentSession> {
        self.sessions.iter().find(|s| s.id == id)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn clear(&mut self) {
        self.sessions.clear();
    }
}

impl AgentSession {
    /// Seconds since the current turn began.
    #[must_use]
    pub fn elapsed_secs(&self, now_unix: u64) -> u64 {
        now_unix.saturating_sub(self.started_unix)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_permission_request_and_transitions_store() {
        let ev = classify_agent_event(
            AgentSource::Claude,
            RawAgentPayload {
                session_id: "abc-1".into(),
                cwd: r"C:\Users\demo\proyecto-prueba".into(),
                hook_event: "PermissionRequest".into(),
                tool_name: "Edit".into(),
                ..Default::default()
            },
        );
        assert_eq!(ev.project, "proyecto-prueba");
        assert_eq!(ev.status, AgentStatus::NeedsYou);
        assert_eq!(ev.action, Some(AgentActivity::Allow(ToolKind::Edit)));

        let mut store = AgentStore::new();
        let tr = store.apply(ev, 100);
        assert!(tr.needs_permission.is_some());
        assert!(tr.changed);
        assert_eq!(store.summary().needs_you, 1);
        assert_eq!(
            store.pill_session().map(|s| s.project.as_str()),
            Some("proyecto-prueba")
        );

        // Next tool use clears permission and moves to Working.
        let working = classify_agent_event(
            AgentSource::Claude,
            RawAgentPayload {
                session_id: "abc-1".into(),
                cwd: r"C:\Users\demo\proyecto-prueba".into(),
                hook_event: "PreToolUse".into(),
                tool_name: "Bash".into(),
                ..Default::default()
            },
        );
        let tr2 = store.apply(working, 110);
        assert!(tr2.cleared_permission);
        assert_eq!(store.summary().working, 1);
        assert_eq!(
            store.pill_session().map(|s| s.action.clone()),
            Some(AgentActivity::Tool(ToolKind::Command, None))
        );

        // Stop marks Done and emits finished transition.
        let stop = classify_agent_event(
            AgentSource::Claude,
            RawAgentPayload {
                session_id: "abc-1".into(),
                hook_event: "Stop".into(),
                ..Default::default()
            },
        );
        let tr3 = store.apply(stop, 140);
        assert!(tr3.finished.is_some());
        assert_eq!(store.summary().done, 1);
        assert!(store.pill_session().is_none());
    }

    #[test]
    fn custom_agent_source_requires_allowlist() {
        assert_eq!(
            AgentSource::from_query("claude", &[]),
            Some(AgentSource::Claude)
        );
        assert_eq!(
            AgentSource::from_query("codex", &[]),
            Some(AgentSource::Codex)
        );
        assert_eq!(
            AgentSource::from_query("antigravity", &[]),
            Some(AgentSource::Antigravity)
        );
        assert_eq!(AgentSource::from_query("mi-bot", &[]), None);
        assert_eq!(
            AgentSource::from_query("mi-bot", &["Mi-Bot".to_owned()]),
            Some(AgentSource::Custom("Mi-Bot".to_owned()))
        );
    }

    #[test]
    fn finished_sessions_age_out_and_clear_but_live_ones_stay() {
        let mut store = AgentStore::new();
        let event = |id: &str, hook: &str| {
            classify_agent_event(
                AgentSource::Codex,
                RawAgentPayload {
                    session_id: id.into(),
                    hook_event: hook.into(),
                    cwd: "C:/p/uno".into(),
                    ..Default::default()
                },
            )
        };
        store.apply(event("a", "Stop"), 100);
        store.apply(event("b", "PreToolUse"), 100);
        assert!(store.has_active());
        assert!(!store.prune_done(150, 100));
        assert!(store.prune_done(250, 100));
        assert_eq!(store.summary().done, 0);
        store.apply(event("c", "Stop"), 300);
        assert!(store.clear_done());
        assert_eq!(store.summary().working, 1);
        assert_eq!(
            store.session("codex:b").map(|s| s.elapsed_secs(130)),
            Some(30)
        );
    }

    fn notice(session: &str, kind: &str, message: &str) -> AgentEvent {
        classify_agent_event(
            AgentSource::Claude,
            RawAgentPayload {
                session_id: session.into(),
                hook_event: "Notification".into(),
                notification_type: kind.into(),
                message: message.into(),
                ..Default::default()
            },
        )
    }

    fn plain(session: &str, hook: &str) -> AgentEvent {
        classify_agent_event(
            AgentSource::Claude,
            RawAgentPayload {
                session_id: session.into(),
                hook_event: hook.into(),
                cwd: "C:/p/uno".into(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn idle_prompt_does_not_reopen_a_finished_session_as_working() {
        let mut store = AgentStore::new();
        store.apply(plain("s", "Stop"), 100);
        // About a minute later Claude says it waits for input.
        let idle = notice("s", "idle_prompt", "Claude is waiting for your input");
        assert_eq!(idle.status, AgentStatus::Done);
        let tr = store.apply(idle, 160);
        assert!(tr.finished.is_none(), "no second «finished» notice");
        assert!(!store.has_active());
        assert_eq!(store.summary().working, 0);
    }

    #[test]
    fn an_unknown_notice_changes_no_state_and_starts_no_session() {
        let mut store = AgentStore::new();
        // Unknown notice with no session: nothing appears.
        let tr = store.apply(notice("s", "auth_success", "Signed in"), 100);
        assert!(!tr.changed);
        assert!(store.is_empty());
        // With a session that finished: it stays finished.
        store.apply(plain("s", "Stop"), 100);
        store.apply(notice("s", "auth_success", "Signed in"), 120);
        assert!(!store.has_active());
        // A permission notice does ask for the user.
        let ask = notice("s", "permission_prompt", "");
        assert_eq!(ask.status, AgentStatus::NeedsYou);
        assert_eq!(ask.action, Some(AgentActivity::NeedsPermission));
    }

    #[test]
    fn quiet_sessions_expire_and_clear_their_permission_notice() {
        let mut store = AgentStore::new();
        store.apply(plain("w", "PreToolUse"), 100);
        store.apply(
            classify_agent_event(
                AgentSource::Claude,
                RawAgentPayload {
                    session_id: "n".into(),
                    hook_event: "PermissionRequest".into(),
                    tool_name: "Bash".into(),
                    ..Default::default()
                },
            ),
            100,
        );
        assert!(!store.expire(100 + 599, 600, 1800).changed);
        // Working gives up at 10 minutes, the waiting one at 30.
        let tr = store.expire(100 + 600, 600, 1800);
        assert!(tr.changed);
        assert!(!tr.cleared_permission);
        assert_eq!(store.summary().working, 0);
        assert_eq!(store.summary().needs_you, 1);
        let tr = store.expire(100 + 1800, 600, 1800);
        assert!(tr.cleared_permission);
        assert!(!store.has_active());
    }

    #[test]
    fn pushing_a_waiting_session_out_clears_its_notice() {
        let mut store = AgentStore::new();
        let waiting = classify_agent_event(
            AgentSource::Claude,
            RawAgentPayload {
                session_id: "w".into(),
                hook_event: "PermissionRequest".into(),
                ..Default::default()
            },
        );
        store.apply(waiting, 1);
        for i in 0..MAX_SESSIONS {
            store.apply(plain(&format!("t{i}"), "PreToolUse"), 10 + i as u64);
        }
        // The waiting one was the oldest: it is gone, and so is its toast.
        assert!(store.session("claude:w").is_none());
        assert!(!store.has_needs_you());
    }

    #[test]
    fn the_screen_sleeps_until_the_next_visible_change() {
        let mut store = AgentStore::new();
        assert_eq!(store.next_change_in(0, 600, 1800, 3600), None);
        store.apply(plain("w", "PreToolUse"), 100);
        // Under a minute the seconds move every second.
        assert_eq!(store.next_change_in(110, 600, 1800, 3600), Some(1));
        // Past a minute only the next whole minute changes the text: 0 ticks in 30 s.
        assert_eq!(store.next_change_in(100 + 65, 600, 1800, 3600), Some(55));
        assert_eq!(store.next_change_in(100 + 120, 600, 1800, 3600), Some(60));
        // Until it expires at 10 minutes without news.
        assert_eq!(store.next_change_in(100 + 570, 600, 1800, 3600), Some(30));
    }

    #[test]
    fn elapsed_formatting() {
        assert_eq!(format_elapsed(22), "22s");
        assert_eq!(format_elapsed(185), "3m");
        assert_eq!(format_elapsed(7200), "2h");
    }
}
