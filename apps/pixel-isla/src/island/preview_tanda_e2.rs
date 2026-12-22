//! Off-screen previews of the second E batch: OBS pill (REC and LIVE), the
//! game strip with this PC's real GPU numbers (and «–» for FPS, which needs a
//! permission Windows keeps), the chat panel over a game, and the island on
//! two screens of different scale. Synthetic wallpaper, mock chat lines, no
//! windows and no network.
//!
//! Run:
//! `ISLA_OUT=vista-previa/tanda_e2 ISLA_FONDO=<bgra 819x440> cargo test -p pixel-isla render_tanda_e2 -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use anyhow::{Context, Result};
use pixel_config::{AccentColor, IslandConfig, Language, SurfaceTheme};
use pixel_core::{
    island::{
        Shape,
        agents::AgentStore,
        clipboard::ClipboardStore,
        game_strip::GameStripSnapshot,
        geometry::{Metrics, NOTCH_PILL_HEIGHT, Target, window_size},
        history::History,
        motion::Spring,
        shelf::ShelfStore,
        tiles::TileStore,
    },
    stream::{
        chat::{ChatMessage, ChatSource},
        obs::Label,
    },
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
    module::{Cx, Module, Shared},
    modules::{chat, game_strip::GameStrip, obs::Obs},
    preview_tanda_a::Camera,
    scene::{Fade, Layer, Scene},
};
use crate::{gfx::Gfx, strings};

const STAGE: (u32, u32) = (819, 440);
const NO_FADE: Fade = Fade { delay_ms: 0, ms: 0 };
const SNAP: Spring = Spring {
    period_ms: 0.0,
    damping: 1.0,
};

fn message(author: &str, text: &str, color: Option<[u8; 3]>, source: ChatSource) -> ChatMessage {
    ChatMessage {
        source,
        author: author.into(),
        text: text.into(),
        color,
    }
}

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_e2() -> Result<()> {
    strings::set_language(Language::Es);
    // SAFETY: Private dispatcher queue for this off-screen test thread.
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

    let metrics = |dpi: f32| Metrics {
        shape: Shape::Notch,
        dpi,
        zoom: 1.06,
        top_gap: 6.0,
        roundness: 1.0,
        open_zoom: 1.0,
    };
    let make_shared = |scale: f32| Shared {
        hwnd: HWND::default(),
        gfx: gfx.clone(),
        config: IslandConfig::default(),
        scale,
        cover: Default::default(),
        history: History::new(),
        shelf: ShelfStore::default(),
        clipboard: ClipboardStore::default(),
        agents: AgentStore::default(),
        tiles: TileStore::default(),
        timer: None,
    };

    // A pill face of `width` DIP on the island of `dpi`, shot as `name`.
    let shoot_pill = |name: &str,
                      dpi: f32,
                      visual: &windows::UI::Composition::ContainerVisual,
                      width_dip: f32,
                      crop: u32|
     -> Result<()> {
        let m = metrics(dpi);
        let window = window_size(m, 230.0);
        let wide = (
            window.0.max((width_dip * m.scale() + 60.0).ceil() as i32),
            window.1,
        );
        crate::gfx::set_ui_theme(SurfaceTheme::Black, AccentColor::White);
        let mut scene = Scene::build_themed(&gfx, m, wide, SurfaceTheme::Black)?;
        let x = ((STAGE.0 as i32 - wide.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        scene.set_face(Some(visual), NO_FADE)?;
        scene.fade(Layer::Face, true, NO_FADE)?;
        scene.morph(Target::Pill { width: width_dip }, SNAP, None)?;
        cam.run(450)?;
        cam.save(&out.join(format!("{name}.png")), crop)
    };

    // 1-2. OBS: recording and live.
    for (name, live, time) in [
        ("01_obs_grabando", false, "12:34"),
        ("02_obs_en_directo", true, "1:02:09"),
    ] {
        let s = 1.25;
        let mut shared = make_shared(s);
        let mut obs = Obs::new();
        obs.set_preview_label(Label {
            live,
            paused: false,
            time: time.into(),
            scene: "Juego".into(),
        });
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let face = obs.pill(NOTCH_PILL_HEIGHT * s, &mut cx)?.context("pill")?;
        shoot_pill(name, 1.25, &face.visual, face.width, 110)?;
    }

    // 3. The game strip with this PC's real readings; FPS needs the permission.
    {
        let s = 1.25;
        let mut sampler = pixel_shell::monitor::Sampler::default();
        let _ = sampler.sample();
        std::thread::sleep(std::time::Duration::from_millis(600));
        let reading = sampler.sample();
        let mut shared = make_shared(s);
        shared.config.games.gamer_overlay = true;
        shared.config.games.everywhere = true;
        shared.config.games.show_bars = true;
        let mut strip = GameStrip::new();
        strip.set_preview_snapshot(GameStripSnapshot {
            fps: None,
            frametime_ms: None,
            cpu_percent: reading.cpu.unwrap_or(0),
            gpu_percent: reading.gpu,
            gpu_temp_c: pixel_shell::gpu::temperature(),
            ram_percent: reading.memory.unwrap_or(0),
            down_bps: reading.down.unwrap_or(0),
            up_bps: reading.up.unwrap_or(0),
            clock: "14:32".into(),
        });
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let face = strip
            .pill(NOTCH_PILL_HEIGHT * s, &mut cx)?
            .context("pill")?;
        shoot_pill(
            "03_franja_juegos_datos_reales",
            1.25,
            &face.visual,
            face.width,
            110,
        )?;
    }

    // 4. The chat panel: default look, without panel (outlined letters), and in editing.
    let lines = [
        message(
            "Rosa_Gamer",
            "¡esa jugada ha sido increíble!",
            Some([255, 99, 71]),
            ChatSource::Twitch,
        ),
        message("Nico", "ggg", None, ChatSource::YouTube),
        message(
            "LuzDelSur",
            "alguien sabe qué skin lleva?",
            Some([100, 149, 237]),
            ChatSource::Twitch,
        ),
        message(
            "Pau",
            "hola desde Sevilla 👋 llevo una hora viendo el directo y todavía no me lo creo",
            None,
            ChatSource::YouTube,
        ),
        message("mar_t", "clip!!", Some([154, 205, 50]), ChatSource::Twitch),
    ];
    let refs: Vec<&ChatMessage> = lines.iter().collect();
    for (name, opacity, editing) in [
        ("04_chat_por_defecto", 92u32, false),
        ("05_chat_sin_fondo", 0, false),
        ("06_chat_editando", 92, true),
    ] {
        let s = 1.0f32;
        let (pw, ph) = (360u32, 250u32);
        let mut cfg = IslandConfig::default().streaming;
        cfg.chat_opacity = opacity;
        let brush = gfx.canvas(pw, ph, |canvas| {
            chat::paint(canvas, pw as f32, ph as f32, s, &cfg, &refs, editing)
        })?;
        let panel = c.CreateSpriteVisual()?;
        panel.SetSize(Vector2::new(pw as f32, ph as f32))?;
        panel.SetBrush(&brush)?;
        panel.SetOffset(Vector3::new(40.0, 150.0, 0.0))?;
        let holder = c.CreateContainerVisual()?;
        holder.SetSize(Vector2::new(w, h))?;
        holder.Children()?.InsertAtTop(&panel)?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(&holder)?;
        cam.run(250)?;
        cam.save(&out.join(format!("{name}.png")), 440)?;
    }

    // 5. One island per screen: the same style sized for each screen's scale.
    for (name, dpi) in [
        ("07_pantalla_1_escala_150", 1.5f32),
        ("08_pantalla_2_escala_100", 1.0),
    ] {
        let s = dpi;
        let mut shared = make_shared(s);
        shared.config.games.gamer_overlay = true;
        shared.config.games.everywhere = true;
        let mut strip = GameStrip::new();
        strip.set_preview_snapshot(GameStripSnapshot {
            cpu_percent: 12,
            ram_percent: 48,
            clock: "14:32".into(),
            ..GameStripSnapshot::default()
        });
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let face = strip
            .pill(NOTCH_PILL_HEIGHT * s, &mut cx)?
            .context("pill")?;
        shoot_pill(name, dpi, &face.visual, face.width, 110)?;
    }
    crate::gfx::set_ui_theme(SurfaceTheme::Black, AccentColor::White);
    Ok(())
}
