//! Off-screen pictures of the Tanda C pieces of the island: the agent pill, the
//! «needs you» toast and the Agents and Tiles tabs. No window, no focus, no input.
//! `ISLA_OUT=<folder> ISLA_FONDO=<bgra 819x440> cargo test -p pixel-isla preview_tanda_c -- --ignored`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use anyhow::{Context, Result};
use pixel_config::{IslandConfig, Language};
use pixel_core::island::{
    Shape,
    agents::{AgentActivity, AgentSession, AgentSource, AgentStatus, AgentStore, ToolKind},
    clipboard::ClipboardStore,
    geometry::{
        CARD_WIDTH, Metrics, NOTCH_PILL_HEIGHT, NOTICE_HEIGHT, NOTICE_WIDTH, TAB_BAR_HEIGHT,
        Target, window_size,
    },
    history::History,
    motion::Spring,
    shelf::ShelfStore,
    tiles::{TileCommand, TileItem, TileState, TileStore},
};
use pixel_shell::icons::IconImage;
use windows::Win32::{
    Foundation::HWND,
    System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    },
};
use windows_numerics::{Vector2, Vector3};

use super::{
    face,
    module::{Cx, Module, Shared, TabId, TabInfo},
    modules::{agents::Agents, tiles::Tiles},
    preview_tanda_a::Camera,
    scene::{Fade, Layer, Scene},
    tabbar,
};
use crate::{gfx::Gfx, strings::text_in};

const STAGE: (u32, u32) = (819, 440);
const NO_FADE: Fade = Fade { delay_ms: 0, ms: 0 };
const SNAP: Spring = Spring {
    period_ms: 0.0,
    damping: 1.0,
};

fn session(
    id: &str,
    source: AgentSource,
    project: &str,
    action: AgentActivity,
    status: AgentStatus,
    started: u64,
) -> AgentSession {
    AgentSession {
        id: id.into(),
        source,
        project: project.into(),
        cwd: format!(r"C:\Users\demo\proyectos\{project}"),
        action,
        status,
        started_unix: started,
        updated_unix: started,
    }
}

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_c_island() -> Result<()> {
    use super::module::{Badge, Icon, Toast, ToastSize};
    // SAFETY: A private dispatcher on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let out = PathBuf::from(std::env::var("ISLA_OUT").context("ISLA_OUT")?);
    std::fs::create_dir_all(&out)?;
    let bgra = std::fs::read(std::env::var("ISLA_FONDO").context("ISLA_FONDO")?)?;
    let gfx = Gfx::new()?;
    let c = &gfx.compositor;
    let (w, h) = (STAGE.0 as f32, STAGE.1 as f32);
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(w, h))?;
    let image = IconImage {
        width: STAGE.0,
        height: STAGE.1,
        bgra,
    };
    let wall = c.CreateSpriteVisual()?;
    wall.SetSize(Vector2::new(w, h))?;
    wall.SetBrush(&gfx.canvas(STAGE.0, STAGE.1, |k| k.image(&image, 0.0, 0.0, w, h, 0.0))?)?;
    root.Children()?.InsertAtTop(&wall)?;
    let slot = c.CreateContainerVisual()?;
    slot.SetSize(Vector2::new(w, h))?;
    root.Children()?.InsertAtTop(&slot)?;
    let cam = Camera::new(&root, STAGE)?;

    let m = Metrics {
        shape: Shape::Notch,
        dpi: 1.25,
        zoom: 1.06,
        top_gap: 6.0,
        roundness: 1.0,
        open_zoom: 1.0,
    };
    let window = window_size(m, 227.0);
    let s = m.scale();
    let es = text_in(Language::Es);

    let mut agents = AgentStore::default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    for item in [
        session(
            "a",
            AgentSource::Claude,
            "mi-proyecto",
            AgentActivity::Tool(ToolKind::Command, None),
            AgentStatus::Working,
            now - 125,
        ),
        session(
            "b",
            AgentSource::Codex,
            "proyecto-prueba",
            AgentActivity::Allow(ToolKind::Edit),
            AgentStatus::NeedsYou,
            now - 40,
        ),
        session(
            "c",
            AgentSource::Antigravity,
            "pixel-isla",
            AgentActivity::Finished,
            AgentStatus::Done,
            now - 400,
        ),
    ] {
        agents.apply(
            pixel_core::island::agents::classify_agent_event(
                item.source.clone(),
                pixel_core::island::agents::RawAgentPayload {
                    session_id: item.id.clone(),
                    cwd: item.cwd.clone(),
                    hook_event: match item.status {
                        AgentStatus::Working => "PreToolUse".into(),
                        AgentStatus::NeedsYou => "PermissionRequest".into(),
                        AgentStatus::Done => "Stop".into(),
                    },
                    tool_name: if matches!(item.action, AgentActivity::Allow(_)) {
                        "Edit".into()
                    } else {
                        "Bash".into()
                    },
                    ..Default::default()
                },
            ),
            now - 125,
        );
    }
    let mut tiles = TileStore::default();
    for (id, title, value, state) in [
        ("ci", "main", "passing", TileState::Ok),
        ("build", "release", "failed", TileState::Error),
        ("deploy", "staging", "2 min", TileState::Normal),
    ] {
        tiles.apply(TileCommand::Upsert(TileItem {
            id: id.into(),
            title: title.into(),
            value: value.into(),
            state,
        }));
    }
    let mut shared = Shared {
        hwnd: HWND::default(),
        gfx: gfx.clone(),
        config: IslandConfig::default(),
        scale: s,
        cover: Default::default(),
        history: History::new(),
        shelf: ShelfStore::default(),
        clipboard: ClipboardStore::default(),
        agents,
        tiles,
        timer: None,
    };
    let mut effects = Vec::new();

    let shoot = |name: &str,
                 build: &mut dyn FnMut(&mut Scene) -> Result<Target>,
                 crop: u32|
     -> Result<()> {
        let mut scene = Scene::build(&gfx, m, window)?;
        let x = ((STAGE.0 as i32 - window.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        let target = build(&mut scene)?;
        scene.morph(target, SNAP, None)?;
        cam.run(500)?;
        cam.save(&out.join(format!("{name}.png")), crop)
    };

    // 1. The resting pill: an agent working, then one that needs the user.
    for (name, source, project, hook, tool) in [
        (
            "01_pildora_agente_trabajando",
            AgentSource::Claude,
            "mi-proyecto",
            "PreToolUse",
            "Bash",
        ),
        (
            "01b_pildora_agente_nombre_largo",
            AgentSource::Claude,
            "proyecto-con-un-nombre-muy-largo-para-la-pildora",
            "PreToolUse",
            "Bash",
        ),
        (
            "01c_pildora_codex_pide_permiso",
            AgentSource::Codex,
            "proyecto-prueba",
            "PermissionRequest",
            "Edit",
        ),
    ] {
        let mut only = Shared {
            hwnd: HWND::default(),
            gfx: gfx.clone(),
            config: IslandConfig::default(),
            scale: s,
            cover: Default::default(),
            history: History::new(),
            shelf: ShelfStore::default(),
            clipboard: ClipboardStore::default(),
            agents: AgentStore::default(),
            tiles: TileStore::default(),
            timer: None,
        };
        only.agents.apply(
            pixel_core::island::agents::classify_agent_event(
                source,
                pixel_core::island::agents::RawAgentPayload {
                    session_id: "x".into(),
                    cwd: format!(r"C:\Users\demo\{project}"),
                    hook_event: hook.into(),
                    tool_name: tool.into(),
                    ..Default::default()
                },
            ),
            now - 125,
        );
        let mut cx = Cx {
            shared: &mut only,
            effects: &mut effects,
        };
        let pill = Agents::new()
            .pill(NOTCH_PILL_HEIGHT * s, &mut cx)?
            .context("no pill")?;
        shoot(
            name,
            &mut |scene| {
                scene.set_face(Some(&pill.visual), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                Ok(Target::Pill { width: pill.width })
            },
            120,
        )?;
    }
    // 2. The permission toast.
    {
        let toast = Toast {
            key: 1,
            priority: 1,
            duration_ms: 60_000,
            size: ToastSize::Notice,
            icon: Icon::Badge(Badge::Agent(super::module::AgentIcon::Claude)),
            title: es.agent_needs_you.replace("{name}", "Claude Code"),
            body: format!(
                "proyecto-prueba · {}",
                super::modules::agents::activity_text(&AgentActivity::Allow(ToolKind::Edit), es)
            ),
            meter: None,
            indicator: None,
            open_tab: Some(TabId::Agents),
            log: false,
        };
        let visual = face::toast(&gfx, &toast, m)?;
        shoot(
            "02_aviso_permiso",
            &mut |scene| {
                scene.set_face(Some(&visual), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                Ok(Target::Toast {
                    width: NOTICE_WIDTH,
                    height: NOTICE_HEIGHT,
                })
            },
            130,
        )?;
    }
    // 3 and 4. The tabs.
    for (name, id, height) in [
        ("03_pestana_agentes", TabId::Agents, 199.0_f32),
        ("04_pestana_mosaicos", TabId::Tiles, 175.0),
    ] {
        let tab = |id, glyph| TabInfo { id, glyph, height };
        let tabs = [
            tab(TabId::Notifications, '\u{EA8F}'),
            tab(TabId::Agents, '\u{E756}'),
            tab(TabId::Limits, '\u{E9D9}'),
            tab(TabId::Tiles, '\u{E80A}'),
        ];
        let active = tabs.iter().position(|t| t.id == id).unwrap_or(0);
        let bar = tabbar::render(&gfx, &tabs, active, m)?;
        let card_w = CARD_WIDTH * s;
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let content = if id == TabId::Agents {
            Agents::new().render(card_w, height * s, &mut cx)?
        } else {
            Tiles::new().render(card_w, height * s, &mut cx)?
        }
        .context("no content")?;
        shoot(
            name,
            &mut |scene| {
                scene.set_tabs(Some(&bar))?;
                scene.set_content(Some(&content), NO_FADE)?;
                scene.fade(Layer::Card, true, NO_FADE)?;
                Ok(Target::Card {
                    height: TAB_BAR_HEIGHT + height,
                })
            },
            window.1 as u32,
        )?;
    }
    Ok(())
}
