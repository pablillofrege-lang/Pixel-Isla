//! Module trait and shared data types between the island host and its modules.

use std::sync::Arc;

use anyhow::Result;
use pixel_config::IslandConfig;
use pixel_core::island::{
    agents::AgentStore, clipboard::ClipboardStore, history::History, shelf::ShelfStore,
    tiles::TileStore,
};
use pixel_shell::icons::IconImage;
use windows::{
    UI::Composition::ContainerVisual,
    Win32::Foundation::{HWND, LPARAM, WPARAM},
};

use super::scene::Tint;
use crate::gfx::Gfx;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabId {
    Music,
    Web,
    Notifications,
    Shelf,
    Clipboard,
    Widgets,
    Controls,
    Launcher,
    Call,
    Agents,
    Limits,
    Tiles,
    Chat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabInfo {
    pub id: TabId,
    pub glyph: char,
    pub height: f32,
}

/// Whose logo an agent badge draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentIcon {
    Claude,
    Codex,
    Antigravity,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Agent(AgentIcon),
    CapsLock,
    NumLock,
    ScrollLock,
    CopiedCheck,
    CameraBox,
}

#[derive(Clone)]
pub enum Icon {
    Glyph(char),
    Image(Arc<IconImage>),
    Badge(Badge),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indicator {
    /// Filled white circle on the right of a HUD pill (active state).
    Dot,
    /// Hollow circle on the right of a HUD pill (inactive state).
    Ring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastSize {
    Hud,
    Notice,
}

pub struct Toast {
    pub key: u32,
    pub priority: u8,
    pub duration_ms: u32,
    pub size: ToastSize,
    pub icon: Icon,
    pub title: String,
    pub body: String,
    pub meter: Option<f32>,
    pub indicator: Option<Indicator>,
    pub open_tab: Option<TabId>,
    pub log: bool,
}

pub struct LogEntry {
    pub icon: Icon,
    pub title: String,
    pub body: String,
    pub at_unix: u64,
    pub app_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Card(TabId),
    Pill,
    Backdrop,
    Tabs,
}

pub enum Effect {
    Toast(Toast),
    /// A persistent toast ends when its cause does.
    Dismiss(u32),
    Invalidate(Part),
    /// Opens the card (if closed) and switches directly to `TabId`.
    OpenTab(TabId),
    /// Files are dragged over the island (`true`), or stopped being.
    FileDrag(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    PlayPause,
    SyncMicMuted(bool),
    ColorPick,
    ToggleRecording,
    CycleAudioOutput,
    LaunchSlot(usize),
    DeleteSelected,
    ObsRecord,
    ObsStream,
    ToggleChat,
    ToggleTimer,
    CyclePowerMode,
    NewReminder,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub pill: bool,
    pub card: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Down { x: f32, y: f32 },
    Move { x: f32, y: f32 },
    Up { x: f32, y: f32 },
    Leave,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Pill,
    Card { x: f32, y: f32 },
}

pub struct PillFace {
    pub visual: ContainerVisual,
    pub width: f32,
}

pub struct Shared {
    pub hwnd: HWND,
    pub gfx: Gfx,
    pub config: IslandConfig,
    pub scale: f32,
    pub cover: pixel_core::island::Cover,
    pub history: History<LogEntry>,
    /// Files held in the session Shelf.
    pub shelf: ShelfStore,
    /// DPAPI-persisted clipboard history.
    pub clipboard: ClipboardStore,
    /// AI agent sessions reported to `/agent`.
    pub agents: AgentStore,
    /// Live tiles pushed to `/tile`.
    pub tiles: TileStore,
    /// The timer while it counts or waits, for the pill of another module.
    pub timer: Option<PillTimer>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PillTimer {
    pub label: String,
    /// 0..1.
    pub progress: f32,
}

pub struct Cx<'a> {
    pub shared: &'a mut Shared,
    pub effects: &'a mut Vec<Effect>,
}

#[allow(unused_variables)]
pub trait Module {
    /// Called before `start` on the island of an extra screen, which must not own
    /// what exists once per desktop (like the widgets fixed to it).
    fn set_secondary(&mut self, secondary: bool) {}
    /// The settings changed and this module was kept (it is rebuilt only when
    /// its own block changed): the place for what the rebuild must not reset.
    fn config_changed(&mut self, cx: &mut Cx) -> Result<()> {
        Ok(())
    }
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        Ok(())
    }
    /// Island messages (§10.5), WM_INPUT and WM_TIMER (the timer id is in `w`).
    fn message(&mut self, msg: u32, w: WPARAM, l: LPARAM, cx: &mut Cx) -> Result<()> {
        Ok(())
    }
    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        Ok(false)
    }
    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        None
    }
    /// Tab content of `width` × `height` px. Requested when opening and after `Invalidate(Card)`.
    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        Ok(None)
    }
    /// Which parts of this module are currently visible. All `false` releases surfaces and stops timers.
    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        Ok(())
    }
    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        Ok(false)
    }
    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        Ok(false)
    }
    /// Pill content of `height` px. Requested after `Invalidate(Pill)`.
    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        Ok(None)
    }
    /// The timer this module counts, if it is not at rest.
    fn timer(&self) -> Option<PillTimer> {
        None
    }
    fn backdrop(&mut self, cx: &mut Cx) -> Result<Option<Tint>> {
        Ok(None)
    }
}
