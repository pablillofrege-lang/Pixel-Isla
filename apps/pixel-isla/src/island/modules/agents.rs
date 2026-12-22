//! AI coding agents in the island: the resting pill with what an agent is
//! doing, the persistent «needs you» toast, and the Agents tab with a row per
//! session. The events come from the local API (`/agent`, see `api.rs`); the
//! sessions live in `Shared::agents`.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use pixel_config::IslandAgents;
use pixel_core::island::{
    agents::{
        AgentActivity, AgentSession, AgentSource, AgentStatus, RawAgentPayload, ToolKind,
        classify_agent_event, format_elapsed,
    },
    geometry::CARD_WIDTH,
    toast::PRIORITY_NOTICE,
};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
    },
};

use super::notifications::scrolled;
use crate::{
    gfx::{Canvas, TextStyle},
    island::{
        face::{agent_logo, agent_pill, painted},
        ids::{KEY_AGENT, TIMER_AGENTS, next_notice_key},
        module::{
            AgentIcon, Badge, Cx, Effect, Icon, Module, Part, PillFace, Pointer, Seen, Shared,
            TabId, TabInfo, Toast, ToastSize, Zone,
        },
    },
    strings::{self, Strings},
};

const GLYPH: char = '\u{E756}';
const CONTENT_HEIGHT: f32 = 199.0;
const MARGIN: f32 = 22.0;
const HEADER: f32 = 30.0;
const ROW: f32 = 52.0;
const ROW_GAP: f32 = 3.0;
const LOGO: f32 = 30.0;
/// The «needs you» toast stays until the agent is answered: ten minutes at most.
const PERSISTENT_MS: u32 = 600_000;
/// Finished sessions stay in the tab for an hour.
const KEEP_DONE_SECS: u64 = 3600;
/// A working session with no news for ten minutes is given up (a closed
/// terminal or an Esc sends no `Stop`); one waiting for an answer, after half an hour.
const WORKING_IDLE_SECS: u64 = 600;
const NEEDS_IDLE_SECS: u64 = 1800;
const AMBER: Color = Color {
    A: 255,
    R: 255,
    G: 159,
    B: 10,
};
const BLUE: Color = Color {
    A: 255,
    R: 76,
    G: 194,
    B: 255,
};
const GREEN: Color = Color {
    A: 255,
    R: 48,
    G: 209,
    B: 88,
};

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn icon_of(source: &AgentSource) -> AgentIcon {
    match source {
        AgentSource::Claude => AgentIcon::Claude,
        AgentSource::Codex => AgentIcon::Codex,
        AgentSource::Antigravity => AgentIcon::Antigravity,
        AgentSource::Custom(_) => AgentIcon::Custom,
    }
}

fn colour_of(status: AgentStatus) -> Color {
    match status {
        AgentStatus::NeedsYou => AMBER,
        AgentStatus::Working => BLUE,
        AgentStatus::Done => GREEN,
    }
}

/// The words for what a session is doing, in the language of the interface.
pub fn activity_text(activity: &AgentActivity, text: &Strings) -> String {
    let a = &text.activity;
    let fill = |template: &str, file: Option<&str>, name: &str| {
        template
            .replace("{file}", file.unwrap_or_default())
            .replace("{name}", name)
    };
    match activity {
        AgentActivity::Text(own) => own.clone(),
        AgentActivity::Working => a.working.to_owned(),
        AgentActivity::Thinking => a.thinking.to_owned(),
        AgentActivity::Finished => a.finished.to_owned(),
        AgentActivity::PermissionDenied => a.denied.to_owned(),
        AgentActivity::NeedsPermission => a.needs_permission.to_owned(),
        AgentActivity::Allow(kind) => match kind {
            ToolKind::Command => a.allow_command.to_owned(),
            ToolKind::Read => a.allow_read.to_owned(),
            ToolKind::Edit => a.allow_edit.to_owned(),
            ToolKind::Search => a.allow_search.to_owned(),
            ToolKind::Other(name) => fill(a.allow_tool, None, name),
            ToolKind::Unknown => a.allow_action.to_owned(),
        },
        AgentActivity::Tool(kind, file) => {
            let file = file.as_deref();
            match (kind, file) {
                (ToolKind::Command, _) => a.command.to_owned(),
                (ToolKind::Read, Some(_)) => fill(a.reading_file, file, ""),
                (ToolKind::Read, None) => a.reading.to_owned(),
                (ToolKind::Edit, Some(_)) => fill(a.editing_file, file, ""),
                (ToolKind::Edit, None) => a.editing.to_owned(),
                (ToolKind::Search, _) => a.searching.to_owned(),
                (ToolKind::Other(name), _) => fill(a.using, None, name),
                (ToolKind::Unknown, _) => a.working.to_owned(),
            }
        }
    }
}

fn template(text: &str, name: &str) -> String {
    text.replace("{name}", name)
}

/// The persistent toast of a session that waits for an answer.
fn permission_toast(session: &AgentSession, text: &Strings) -> Toast {
    Toast {
        key: KEY_AGENT,
        priority: PRIORITY_NOTICE,
        duration_ms: PERSISTENT_MS,
        size: ToastSize::Notice,
        icon: Icon::Badge(Badge::Agent(icon_of(&session.source))),
        title: template(text.agent_needs_you, session.source.display_name()),
        body: format!(
            "{} · {}",
            session.project,
            activity_text(&session.action, text)
        ),
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Agents),
        log: false,
    }
}

fn finished_toast(session: &AgentSession, seconds: u32, text: &Strings) -> Toast {
    Toast {
        key: next_notice_key(),
        priority: PRIORITY_NOTICE,
        duration_ms: seconds.saturating_mul(1000),
        size: ToastSize::Notice,
        icon: Icon::Badge(Badge::Agent(icon_of(&session.source))),
        title: template(text.agent_finished_title, session.source.display_name()),
        body: session.project.clone(),
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Agents),
        log: false,
    }
}

/// An event from `/agent`: updates the sessions and asks for what changed.
pub fn apply(source: AgentSource, raw: RawAgentPayload, cx: &mut Cx) {
    let IslandAgents {
        enabled,
        notify_done,
        ..
    } = cx.shared.config.agents;
    if !enabled {
        return;
    }
    let text = strings::text();
    let event = classify_agent_event(source, raw);
    let now = now_unix();
    cx.shared.agents.prune_done(now, KEEP_DONE_SECS);
    // The ones that went quiet are given up first, so they do not keep the
    // pill «working» and the notice up.
    let expired = cx
        .shared
        .agents
        .expire(now, WORKING_IDLE_SECS, NEEDS_IDLE_SECS);
    let mut transition = cx.shared.agents.apply(event, now);
    transition.cleared_permission |= expired.cleared_permission;
    transition.changed |= expired.changed;
    if !transition.changed {
        return;
    }
    if let Some(session) = &transition.needs_permission {
        cx.effects
            .push(Effect::Toast(permission_toast(session, text)));
    } else if transition.cleared_permission {
        // Another agent may still wait: its toast takes the place.
        let waiting = cx
            .shared
            .agents
            .ordered()
            .into_iter()
            .find(|s| s.status == AgentStatus::NeedsYou)
            .map(|s| permission_toast(s, text));
        cx.effects.push(match waiting {
            Some(toast) => Effect::Toast(toast),
            None => Effect::Dismiss(KEY_AGENT),
        });
    }
    if notify_done && let Some(session) = &transition.finished {
        let seconds = cx.shared.config.notifications.seconds;
        cx.effects
            .push(Effect::Toast(finished_toast(session, seconds, text)));
    }
    cx.effects.push(Effect::Invalidate(Part::Tabs));
    cx.effects.push(Effect::Invalidate(Part::Pill));
    cx.effects
        .push(Effect::Invalidate(Part::Card(TabId::Agents)));
}

/// What the resting pill shows for a session.
fn pill_texts(session: &AgentSession, now: u64, text: &Strings) -> (String, String, String, Color) {
    (
        session.project.clone(),
        activity_text(&session.action, text),
        format_elapsed(session.elapsed_secs(now)),
        colour_of(session.status),
    )
}

pub struct Agents {
    window: Option<windows::Win32::Foundation::HWND>,
    /// Period the timer is set to now; it follows the next visible change.
    period_ms: u32,
    /// What the screen last showed of the times, to repaint only on a change.
    shown: String,
    offset: usize,
    visible_rows: usize,
}

/// The times the sessions show right now; the screen is repainted only when
/// this changes.
fn times_shown(sessions: &[&AgentSession], now: u64) -> String {
    sessions
        .iter()
        .map(|s| {
            let secs = if s.status == AgentStatus::Done {
                now.saturating_sub(s.updated_unix)
            } else {
                s.elapsed_secs(now)
            };
            format_elapsed(secs)
        })
        .collect::<Vec<_>>()
        .join("|")
}

impl Agents {
    pub fn new() -> Self {
        Self {
            window: None,
            period_ms: 0,
            shown: String::new(),
            offset: 0,
            visible_rows: 3,
        }
    }

    /// Sets the timer to `period_ms` (restarting it only when that changes), or
    /// stops it with `None`.
    fn set_timer(&mut self, period_ms: Option<u32>, cx: &Cx) {
        let hwnd = cx.shared.hwnd;
        if let Some(ms) = period_ms {
            if self.window.is_none() || self.period_ms != ms {
                // SAFETY: A timer on the island's own window, killed in `drop`.
                unsafe {
                    SetTimer(Some(hwnd), TIMER_AGENTS, ms, None);
                }
                self.window = Some(hwnd);
                self.period_ms = ms;
            }
        } else if let Some(hwnd) = self.window.take() {
            self.period_ms = 0;
            // SAFETY: Kills the timer this module set.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_AGENTS) };
        }
    }
}

impl Agents {
    /// Gives up the quiet sessions, repaints if what is shown changed, and
    /// sleeps until the next change (a second under a minute, then a minute).
    fn wake(&mut self, cx: &mut Cx) {
        let now = now_unix();
        let expired = cx
            .shared
            .agents
            .expire(now, WORKING_IDLE_SECS, NEEDS_IDLE_SECS);
        let pruned = cx.shared.agents.prune_done(now, KEEP_DONE_SECS);
        if expired.changed || pruned {
            cx.effects.push(Effect::Invalidate(Part::Tabs));
        }
        if expired.cleared_permission {
            let text = strings::text();
            let waiting = cx
                .shared
                .agents
                .ordered()
                .into_iter()
                .find(|s| s.status == AgentStatus::NeedsYou)
                .map(|s| permission_toast(s, text));
            cx.effects.push(match waiting {
                Some(toast) => Effect::Toast(toast),
                None => Effect::Dismiss(KEY_AGENT),
            });
        }
        let shown = times_shown(&cx.shared.agents.ordered(), now);
        if expired.changed || pruned || shown != self.shown {
            self.shown = shown;
            cx.effects.push(Effect::Invalidate(Part::Pill));
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Agents)));
        }
        let next = cx.shared.agents.next_change_in(
            now,
            WORKING_IDLE_SECS,
            NEEDS_IDLE_SECS,
            KEEP_DONE_SECS,
        );
        // A little late rather than early, never a busy loop.
        self.set_timer(
            next.map(|secs| (secs.saturating_mul(1000) + 50).clamp(50, 3_600_000) as u32),
            cx,
        );
    }
}

impl Default for Agents {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Agents {
    fn drop(&mut self) {
        if let Some(hwnd) = self.window.take() {
            // SAFETY: Kills the timer this module set.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_AGENTS) };
        }
    }
}

impl Module for Agents {
    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == WM_TIMER && w.0 == TIMER_AGENTS {
            self.wake(cx);
        }
        Ok(())
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        (!shared.agents.is_empty()).then_some(TabInfo {
            id: TabId::Agents,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        // The times only move while someone looks, and only when they change.
        if seen.pill || seen.card {
            self.wake(cx);
        } else {
            self.set_timer(None, cx);
        }
        if !seen.card {
            self.offset = 0;
        }
        Ok(())
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        let Some(session) = cx.shared.agents.pill_session() else {
            return Ok(None);
        };
        let (project, action, elapsed, colour) = pill_texts(session, now_unix(), strings::text());
        let icon = icon_of(&session.source);
        agent_pill(
            &cx.shared.gfx,
            icon,
            &project,
            &action,
            &elapsed,
            colour,
            height,
            cx.shared.scale,
        )
        .map(Some)
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let (width, height) = (width.max(1.0), height.max(1.0));
        let s = cx.shared.scale.max(0.01);
        let text = strings::text();
        let now = now_unix();
        let ordered = cx.shared.agents.ordered();
        let summary = cx.shared.agents.summary();
        let rows =
            (((CONTENT_HEIGHT - HEADER - 4.0 + ROW_GAP) / (ROW + ROW_GAP)).floor() as usize).max(1);
        self.visible_rows = rows;
        let total = ordered.len();
        self.offset = self.offset.min(total.saturating_sub(rows));
        let offset = self.offset;
        let visual = painted(&cx.shared.gfx, width, height, |k| {
            paint_header(k, summary, offset, rows, total, width, s, text)?;
            for (slot, session) in ordered.iter().skip(offset).take(rows).enumerate() {
                let top = (HEADER + slot as f32 * (ROW + ROW_GAP)) * s;
                paint_row(k, session, now, top, width, s, text)?;
            }
            Ok(())
        })?;
        Ok(Some(visual))
    }

    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        if !matches!(zone, Zone::Card { .. }) {
            return Ok(false);
        }
        let total = cx.shared.agents.ordered().len();
        let next = scrolled(self.offset, notches, total, self.visible_rows);
        if next == self.offset {
            return Ok(false);
        }
        self.offset = next;
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Agents)));
        Ok(true)
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        let Pointer::Up { x, y } = event else {
            return Ok(false);
        };
        let s = cx.shared.scale.max(0.01);
        // «Vaciar»: the right end of the header.
        if y < HEADER * s {
            if x > (CARD_WIDTH - MARGIN - 60.0) * s && cx.shared.agents.clear_done() {
                cx.effects.push(Effect::Invalidate(Part::Tabs));
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Agents)));
                return Ok(true);
            }
            return Ok(false);
        }
        let slot = ((y / s - HEADER) / (ROW + ROW_GAP)).floor();
        if slot < 0.0 {
            return Ok(false);
        }
        let ordered = cx.shared.agents.ordered();
        let Some(session) = ordered.get(self.offset + slot as usize) else {
            return Ok(false);
        };
        focus_terminal(&session.project);
        Ok(true)
    }
}

/// Brings forward the window that is about that project: the terminal or the
/// editor whose title carries its name.
fn focus_terminal(project: &str) {
    let wanted = project.to_lowercase();
    if wanted.is_empty() {
        return;
    }
    let found = pixel_shell::switcher::list()
        .into_iter()
        .find(|w| w.title.to_lowercase().contains(&wanted));
    if let Some(window) = found {
        pixel_shell::launcher::activate(&[window.hwnd]);
    }
}

fn ink(alpha: u8) -> Color {
    crate::gfx::ui_text_alpha(alpha)
}

#[allow(clippy::too_many_arguments)]
fn paint_header(
    k: &Canvas<'_>,
    summary: pixel_core::island::agents::AgentSummary,
    offset: usize,
    rows: usize,
    total: usize,
    width: f32,
    s: f32,
    text: &Strings,
) -> Result<()> {
    let style = |color: Color| TextStyle {
        size: 11.5 * s,
        bold: true,
        mono: false,
        color,
    };
    let mut x = MARGIN * s;
    let y = 7.0 * s;
    for (count, label, colour) in [
        (summary.needs_you, text.agent_chip_needs, AMBER),
        (summary.working, text.agent_chip_working, BLUE),
        (summary.done, text.agent_chip_done, GREEN),
    ] {
        if count == 0 {
            continue;
        }
        k.fill_circle(x + 3.0 * s, y + 7.0 * s, 3.0 * s, colour)?;
        let label = if count == 1 && label == text.agent_chip_done {
            text.agent_chip_done_one
        } else {
            label
        };
        let chip = format!("{count} {label}");
        let (w, _) = k.text(&chip, style(colour), x + 10.0 * s, y, width)?;
        x += (10.0 + 14.0) * s + w;
    }
    let right = width - MARGIN * s;
    let clear = TextStyle {
        size: 11.5 * s,
        bold: false,
        mono: false,
        color: ink(150),
    };
    let (cw, _) = k.measure(text.agent_clear, clear, width)?;
    if summary.done > 0 {
        k.text(text.agent_clear, clear, right - cw, y, cw + 2.0)?;
    }
    if total > rows {
        let range = format!("{}–{} / {}", offset + 1, (offset + rows).min(total), total);
        let (rw, _) = k.measure(&range, clear, width)?;
        let at = if summary.done > 0 {
            right - cw - 14.0 * s - rw
        } else {
            right - rw
        };
        k.text(&range, clear, at, y, rw + 2.0)?;
    }
    Ok(())
}

fn paint_row(
    k: &Canvas<'_>,
    session: &AgentSession,
    now: u64,
    top: f32,
    width: f32,
    s: f32,
    text: &Strings,
) -> Result<()> {
    let colour = colour_of(session.status);
    let left = MARGIN * s;
    let (row_w, row_h) = (width - 2.0 * left, ROW * s);
    // The row takes a tint of its state.
    k.fill_rounded(left, top, row_w, row_h, 10.0 * s, Color { A: 30, ..colour })?;
    let logo = LOGO * s;
    let logo_x = left + 9.0 * s;
    let middle = top + row_h * 0.5;
    agent_logo(k, icon_of(&session.source), logo_x, middle, logo, 8.0 * s)?;
    // Status badge on the logo's corner.
    let badge = 7.0 * s;
    let (bx, by) = (
        logo_x + logo - badge * 0.4,
        middle + logo * 0.5 - badge * 0.6,
    );
    k.fill_circle(
        bx,
        by,
        badge,
        Color {
            A: 255,
            R: 14,
            G: 14,
            B: 15,
        },
    )?;
    k.fill_circle(bx, by, badge * 0.78, colour)?;
    let mark = match session.status {
        AgentStatus::NeedsYou => "!",
        AgentStatus::Done => "✓",
        AgentStatus::Working => "",
    };
    if !mark.is_empty() {
        let st = TextStyle {
            size: 8.5 * s,
            bold: true,
            mono: false,
            color: Color {
                A: 255,
                R: 14,
                G: 14,
                B: 15,
            },
        };
        let (mw, mh) = k.measure(mark, st, badge * 3.0)?;
        k.text(mark, st, bx - mw * 0.5, by - mh * 0.5, mw + 2.0)?;
    }
    let text_x = logo_x + logo + 12.0 * s;
    let time = format_elapsed(session.elapsed_secs(now));
    let time_style = TextStyle {
        size: 11.5 * s,
        bold: false,
        mono: false,
        color: ink(150),
    };
    let (tw, _) = k.measure(&time, time_style, width)?;
    let right = left + row_w - 12.0 * s;
    k.text(&time, time_style, right - tw, top + 6.0 * s, tw + 2.0)?;
    let room = (right - tw - 10.0 * s - text_x).max(10.0);
    let title = TextStyle {
        size: 12.5 * s,
        bold: true,
        mono: false,
        color: ink(245),
    };
    k.text(&session.project, title, text_x, top + 5.0 * s, room)?;
    let status_line = match session.status {
        AgentStatus::NeedsYou => format!("🔔 {}", activity_text(&session.action, text)),
        AgentStatus::Working => format!(">_ {}", activity_text(&session.action, text)),
        AgentStatus::Done => format!("✓ {}", done_text(session, now, text)),
    };
    let line = TextStyle {
        size: 11.0 * s,
        bold: false,
        mono: false,
        color: Color { A: 235, ..colour },
    };
    k.text(&status_line, line, text_x, top + 21.5 * s, right - text_x)?;
    let folder = TextStyle {
        size: 9.5 * s,
        bold: false,
        mono: false,
        color: ink(95),
    };
    k.text(&session.cwd, folder, text_x, top + 35.0 * s, right - text_x)?;
    // A fine progress line at the bottom of the row.
    let line_h = (2.0 * s).max(1.0);
    let line_y = top + row_h - 3.5 * s;
    k.fill_rounded(
        left + 10.0 * s,
        line_y,
        row_w - 20.0 * s,
        line_h,
        line_h * 0.5,
        ink(20),
    )?;
    let fill = match session.status {
        AgentStatus::Working => 0.35,
        _ => 1.0,
    };
    k.fill_rounded(
        left + 10.0 * s,
        line_y,
        (row_w - 20.0 * s) * fill,
        line_h,
        line_h * 0.5,
        Color { A: 200, ..colour },
    )?;
    Ok(())
}

fn done_text(session: &AgentSession, now: u64, text: &Strings) -> String {
    let age = now.saturating_sub(session.updated_unix);
    if age < 60 {
        text.agent_done_just_now.to_owned()
    } else {
        text.agent_done_ago.replace("{t}", &format_elapsed(age))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use pixel_core::island::agents::AgentStatus;

    use super::*;
    use crate::{gfx::Gfx, island::module::Badge, strings::text_in};
    use pixel_config::{IslandConfig, Language};
    use pixel_core::island::history::History;
    use windows::Win32::{
        Foundation::HWND,
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    };

    fn shared(
        enabled: bool,
        notify_done: bool,
    ) -> Result<(windows::System::DispatcherQueueController, Shared)> {
        // SAFETY: A private dispatcher on this test thread.
        let queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut config = IslandConfig::default();
        config.agents.enabled = enabled;
        config.agents.notify_done = notify_done;
        let shared = Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new()?,
            config,
            scale: 1.0,
            cover: Default::default(),
            history: History::new(),
            shelf: Default::default(),
            clipboard: Default::default(),
            agents: Default::default(),
            tiles: Default::default(),
            timer: None,
        };
        Ok((queue, shared))
    }

    fn hook(event: &str, tool: &str) -> RawAgentPayload {
        RawAgentPayload {
            session_id: "s1".into(),
            cwd: r"C:\p\proyecto-prueba".into(),
            hook_event: event.into(),
            tool_name: tool.into(),
            ..Default::default()
        }
    }

    fn kinds(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .map(|effect| match effect {
                Effect::Toast(toast) => format!("toast:{}", toast.key == KEY_AGENT),
                Effect::Dismiss(key) => format!("dismiss:{}", *key == KEY_AGENT),
                Effect::Invalidate(part) => format!("{part:?}"),
                Effect::OpenTab(tab) => format!("open:{tab:?}"),
                Effect::FileDrag(over) => format!("files:{over}"),
            })
            .collect()
    }

    #[test]
    fn a_permission_request_raises_the_toast_and_the_next_tool_use_takes_it_down() -> Result<()> {
        let (_queue, mut shared) = shared(true, true)?;
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        apply(
            AgentSource::Claude,
            hook("PermissionRequest", "Edit"),
            &mut cx,
        );
        let seen = kinds(cx.effects);
        assert_eq!(seen.first().map(String::as_str), Some("toast:true"));
        assert!(seen.contains(&"Pill".to_owned()) && seen.contains(&"Tabs".to_owned()));
        assert_eq!(cx.shared.agents.summary().needs_you, 1);

        cx.effects.clear();
        apply(AgentSource::Claude, hook("PreToolUse", "Bash"), &mut cx);
        assert_eq!(
            kinds(cx.effects).first().map(String::as_str),
            Some("dismiss:true")
        );
        assert_eq!(cx.shared.agents.summary().working, 1);

        // The turn ends: «finished» toast (a new key, not the persistent one).
        cx.effects.clear();
        apply(AgentSource::Claude, hook("Stop", ""), &mut cx);
        assert_eq!(
            kinds(cx.effects).first().map(String::as_str),
            Some("toast:false")
        );
        Ok(())
    }

    #[test]
    fn nothing_happens_while_agents_are_off_and_done_notices_can_be_silenced() -> Result<()> {
        let (_queue, mut off) = shared(false, true)?;
        let mut effects = Vec::new();
        apply(
            AgentSource::Claude,
            hook("PermissionRequest", "Edit"),
            &mut Cx {
                shared: &mut off,
                effects: &mut effects,
            },
        );
        assert!(effects.is_empty() && off.agents.is_empty());

        // The same dispatcher serves the second case: turn it on, silence «finished».
        off.config.agents.enabled = true;
        off.config.agents.notify_done = false;
        let mut cx = Cx {
            shared: &mut off,
            effects: &mut effects,
        };
        apply(AgentSource::Claude, hook("PreToolUse", "Bash"), &mut cx);
        cx.effects.clear();
        apply(AgentSource::Claude, hook("Stop", ""), &mut cx);
        assert!(!kinds(cx.effects).iter().any(|k| k.starts_with("toast")));
        Ok(())
    }

    #[test]
    fn the_tab_exists_only_while_there_are_sessions() -> Result<()> {
        let (_queue, mut shared) = shared(true, true)?;
        let module = Agents::new();
        assert!(module.tab(&shared).is_none());
        let mut effects = Vec::new();
        apply(
            AgentSource::Codex,
            hook("PreToolUse", "Bash"),
            &mut Cx {
                shared: &mut shared,
                effects: &mut effects,
            },
        );
        assert_eq!(module.tab(&shared).map(|t| t.id), Some(TabId::Agents));
        Ok(())
    }

    fn session(status: AgentStatus) -> AgentSession {
        AgentSession {
            id: "claude:a".into(),
            source: AgentSource::Claude,
            project: "proyecto-prueba".into(),
            cwd: r"C:\p\proyecto-prueba".into(),
            action: AgentActivity::Allow(ToolKind::Edit),
            status,
            started_unix: 100,
            updated_unix: 100,
        }
    }

    #[test]
    fn the_permission_toast_is_persistent_and_opens_the_agents_tab() {
        let toast = permission_toast(&session(AgentStatus::NeedsYou), text_in(Language::Es));
        assert_eq!(toast.title, "Claude Code te necesita");
        assert_eq!(toast.body, "proyecto-prueba · ¿Permitir editar?");
        assert_eq!(toast.key, KEY_AGENT);
        assert_eq!(toast.duration_ms, PERSISTENT_MS);
        assert!(matches!(toast.size, ToastSize::Notice));
        assert!(matches!(
            toast.icon,
            Icon::Badge(Badge::Agent(AgentIcon::Claude))
        ));
        assert_eq!(toast.open_tab, Some(TabId::Agents));
        assert!(!toast.log);
    }

    #[test]
    fn the_finished_toast_names_the_agent_and_the_project() {
        let toast = finished_toast(&session(AgentStatus::Done), 5, text_in(Language::En));
        assert_eq!(toast.title, "Claude Code finished");
        assert_eq!(toast.body, "proyecto-prueba");
        assert_eq!(toast.duration_ms, 5000);
        assert_ne!(toast.key, KEY_AGENT);
    }

    #[test]
    fn done_sessions_say_how_long_ago() {
        let mut done = session(AgentStatus::Done);
        done.updated_unix = 1000;
        let es = text_in(Language::Es);
        assert_eq!(done_text(&done, 1020, es), "Terminó hace un momento");
        assert_eq!(done_text(&done, 1000 + 185, es), "Terminó hace 3m");
    }

    #[test]
    fn the_pill_texts_follow_the_state() {
        let working = session(AgentStatus::Working);
        let (project, action, elapsed, colour) = pill_texts(&working, 122, text_in(Language::Es));
        assert_eq!(
            (project.as_str(), action.as_str(), elapsed.as_str()),
            ("proyecto-prueba", "¿Permitir editar?", "22s")
        );
        assert_eq!(colour, BLUE);
        assert_eq!(colour_of(AgentStatus::NeedsYou), AMBER);
        assert_eq!(colour_of(AgentStatus::Done), GREEN);
    }
}
