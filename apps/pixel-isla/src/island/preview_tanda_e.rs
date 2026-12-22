//! Off-screen visual previews of Tanda E features (Music 6 progress styles +
//! palette + hover time bubble + Bars visualizer, Notifications with clock time
//! & individual dismiss, Surface themes Sakura/PureWhite/Chroma, Widgets 2x2 +
//! Reminders + Pomodoro pill, Game Strip, Web pins, and Calls tab).
//! Uses synthetic wallpaper and mock data — no windows, no focus, no personal data.
//!
//! Run:
//! `ISLA_OUT=vista-previa/tanda_e ISLA_FONDO=<bgra 819x440> cargo test -p pixel-isla render_tanda_e_island -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use pixel_config::{
    AccentColor, IslandConfig, IslandProgress, Language, SurfaceTheme, VisualizerStyle,
};
use pixel_core::island::{
    Shape,
    agents::AgentStore,
    clipboard::ClipboardStore,
    game_strip::GameStripSnapshot,
    geometry::{CARD_WIDTH, Metrics, NOTCH_PILL_HEIGHT, TAB_BAR_HEIGHT, Target, window_size},
    history::History,
    motion::Spring,
    shelf::ShelfStore,
    tiles::TileStore,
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
    module::{Cx, Icon, LogEntry, Module, Shared, TabId, TabInfo},
    modules::{
        calls::Calls, game_strip::GameStrip, music::pill::Pill, notifications::Notifications,
        web::WebSites, widgets::Widgets,
    },
    preview_tanda_a::Camera,
    scene::{Fade, Layer, Scene},
    tabbar,
};
use crate::{gfx::Gfx, strings};

const STAGE: (u32, u32) = (819, 440);
const NO_FADE: Fade = Fade { delay_ms: 0, ms: 0 };
const SNAP: Spring = Spring {
    period_ms: 0.0,
    damping: 1.0,
};

fn synthetic_cover() -> Arc<IconImage> {
    let side = 64u32;
    let mut bgra = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let r = (40 + (x * 180 / side)) as u8;
            let g = (30 + (y * 120 / side)) as u8;
            let b = (110 + ((side - x) * 110 / side)) as u8;
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
    }
    Arc::new(IconImage {
        width: side,
        height: side,
        bgra,
    })
}

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_e_island() -> Result<()> {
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

    let m = Metrics {
        shape: Shape::Notch,
        dpi: 1.25,
        zoom: 1.06,
        top_gap: 6.0,
        roundness: 1.0,
        open_zoom: 1.0,
    };
    let window = window_size(m, 230.0);
    let s = m.scale();

    let all_tabs = [
        TabInfo {
            id: TabId::Music,
            glyph: '\u{E8D6}',
            height: 139.0,
        },
        TabInfo {
            id: TabId::Web,
            glyph: '\u{E774}',
            height: super::modules::web::CONTENT_HEIGHT,
        },
        TabInfo {
            id: TabId::Notifications,
            glyph: '\u{EA8F}',
            height: 199.0,
        },
        TabInfo {
            id: TabId::Widgets,
            glyph: '\u{F0E2}',
            height: super::modules::widgets::CONTENT_HEIGHT,
        },
        TabInfo {
            id: TabId::Call,
            glyph: '\u{E7F6}',
            height: super::modules::calls::CONTENT_HEIGHT,
        },
    ];

    let shoot_themed = |name: &str,
                        surface: SurfaceTheme,
                        accent: AccentColor,
                        build: &mut dyn FnMut(&mut Scene) -> Result<Target>,
                        crop: u32|
     -> Result<()> {
        crate::gfx::set_ui_theme(surface, accent);
        let mut scene = Scene::build_themed(&gfx, m, window, surface)?;
        let x = ((STAGE.0 as i32 - window.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        let target = build(&mut scene)?;
        scene.morph(target, SNAP, None)?;
        cam.run(450)?;
        cam.save(&out.join(format!("{name}.png")), crop)
    };

    let render_tab = |name: &str,
                      surface: SurfaceTheme,
                      accent: AccentColor,
                      active_idx: usize,
                      content_h: f32,
                      module: &mut dyn Module,
                      shared: &mut Shared|
     -> Result<()> {
        crate::gfx::set_ui_theme(surface, accent);
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared,
            effects: &mut effects,
        };
        let body = module
            .render(CARD_WIDTH * s, content_h * s, &mut cx)?
            .context("tab body")?;
        let bar = tabbar::render(&gfx, &all_tabs, active_idx, m)?;
        let total_h = TAB_BAR_HEIGHT + content_h;
        shoot_themed(
            name,
            surface,
            accent,
            &mut |scene| {
                scene.set_tabs(Some(&bar))?;
                scene.set_content(Some(&body), NO_FADE)?;
                scene.fade(Layer::Face, false, NO_FADE)?;
                scene.fade(Layer::Card, true, NO_FADE)?;
                Ok(Target::Card { height: total_h })
            },
            330,
        )
    };

    let make_shared = || Shared {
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

    // 1-3. Surface themes & Bars visualizer pill (Sakura, PureWhite, Chroma).
    let cover = synthetic_cover();
    for (name, surface, accent, style) in [
        (
            "01_pildora_barras_sakura",
            SurfaceTheme::Sakura,
            AccentColor::White,
            VisualizerStyle::Bars,
        ),
        (
            "02_superficie_blanco_puro",
            SurfaceTheme::PureWhite,
            AccentColor::WinBlue,
            VisualizerStyle::Pixels,
        ),
        (
            "03_superficie_chroma",
            SurfaceTheme::Chroma,
            AccentColor::Violet,
            VisualizerStyle::Bars,
        ),
    ] {
        crate::gfx::set_ui_theme(surface, accent);
        let mut pill = Pill::build_styled(
            &gfx,
            Some(&cover),
            Some(("Lluvia de marzo", "Nadia Corral")),
            pixel_core::island::Shape::Notch,
            NOTCH_PILL_HEIGHT * s,
            s,
            true,
            style,
            None,
            None,
        )?;
        pill.show([4, 2, 3, 1], true)?;
        let width_dip = pill.width_dip();
        shoot_themed(
            name,
            surface,
            accent,
            &mut |scene| {
                scene.set_face(Some(pill.root()), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                Ok(Target::Pill { width: width_dip })
            },
            110,
        )?;
    }

    // 4. Notifications tab with clock timestamps (14:32) and individual dismiss buttons.
    {
        let mut shared = make_shared();
        shared.config.notifications.clock_time = true;
        shared.history.push(LogEntry {
            icon: Icon::Image(cover.clone()),
            title: "Correo · Entrega confirmada".into(),
            body: "Tu pedido llegará mañana antes de las 14:00".into(),
            at_unix: 1_766_320_320,
            app_id: String::new(),
        });
        shared.history.push(LogEntry {
            icon: Icon::Glyph('\u{EA8F}'),
            title: "Calendario · Reunión de diseño".into(),
            body: "Empieza en 10 minutos".into(),
            at_unix: 1_766_318_400,
            app_id: String::new(),
        });
        let mut notif = Notifications::new();
        render_tab(
            "04_notificaciones_hora_reloj",
            SurfaceTheme::Black,
            AccentColor::White,
            2,
            199.0,
            &mut notif,
            &mut shared,
        )?;
    }

    // 5-7. Widgets 2x2 grid, Reminders panel, and active Pomodoro pill.
    {
        let mut shared = make_shared();
        let mut widgets = Widgets::new();
        widgets.set_preview_data(
            true,
            1497,
            &[6, 12, 9, 18, 14, 11],
            &[51, 52, 53, 53, 54, 54],
        );
        render_tab(
            "05_widgets_rejilla_2x2",
            SurfaceTheme::Black,
            AccentColor::Cyan,
            3,
            super::modules::widgets::CONTENT_HEIGHT,
            &mut widgets,
            &mut shared,
        )?;

        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let pill_face = widgets.pill(NOTCH_PILL_HEIGHT * s, &mut cx)?.unwrap();
        shoot_themed(
            "06_pildora_pomodoro",
            SurfaceTheme::Black,
            AccentColor::Cyan,
            &mut |scene| {
                scene.set_face(Some(&pill_face.visual), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                Ok(Target::Pill {
                    width: pill_face.width,
                })
            },
            110,
        )?;

        widgets.set_reminders_open(true);
        render_tab(
            "07_widgets_recordatorios",
            SurfaceTheme::Black,
            AccentColor::Cyan,
            3,
            super::modules::widgets::CONTENT_HEIGHT,
            &mut widgets,
            &mut shared,
        )?;
    }

    // 8. Game Strip (Superposición gamer).
    {
        let mut shared = make_shared();
        shared.config.games.gamer_overlay = true;
        shared.config.games.everywhere = true;
        shared.config.games.show_bars = true;
        let mut strip = GameStrip::new();
        strip.set_preview_snapshot(GameStripSnapshot {
            // What Windows gives without an injected overlay: no FPS and no GPU reading.
            fps: None,
            frametime_ms: None,
            cpu_percent: 14,
            gpu_percent: None,
            gpu_temp_c: None,
            ram_percent: 51,
            down_bps: 142_000,
            up_bps: 8_400,
            clock: "14:32".into(),
        });
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let face = strip.pill(NOTCH_PILL_HEIGHT * s, &mut cx)?.unwrap();
        let wide_window = ((face.width * s + 40.0).ceil() as i32, window.1);
        crate::gfx::set_ui_theme(SurfaceTheme::Black, AccentColor::Green);
        let mut scene = Scene::build_themed(&gfx, m, wide_window, SurfaceTheme::Black)?;
        let x = ((STAGE.0 as i32 - wide_window.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        scene.set_face(Some(&face.visual), NO_FADE)?;
        scene.fade(Layer::Face, true, NO_FADE)?;
        scene.morph(Target::Pill { width: face.width }, SNAP, None)?;
        cam.run(450)?;
        cam.save(&out.join("08_franja_juegos.png"), 110)?;
    }

    // 9. Pinned Web sites tab.
    {
        let mut shared = make_shared();
        shared.config.web.enabled = true;
        let mut web = WebSites::new();
        // Flat stand-in logos: the preview makes no network request, so it has no real favicons.
        web.set_preview_logos(&[
            ("https://music.youtube.com", [200, 30, 40]),
            ("https://www.youtube.com", [230, 30, 30]),
            ("https://open.spotify.com", [30, 215, 96]),
        ]);
        render_tab(
            "09_pestana_web",
            SurfaceTheme::Black,
            AccentColor::White,
            1,
            super::modules::web::CONTENT_HEIGHT,
            &mut web,
            &mut shared,
        )?;
    }

    // 10. Calls tab.
    {
        let mut shared = make_shared();
        let mut calls = Calls::new();
        render_tab(
            "10_pestana_llamadas",
            SurfaceTheme::Black,
            AccentColor::White,
            4,
            super::modules::calls::CONTENT_HEIGHT,
            &mut calls,
            &mut shared,
        )?;
    }

    // Reset theme to default at end of test.
    let _ = (IslandProgress::Comet, Duration::from_secs(87));
    crate::gfx::set_ui_theme(SurfaceTheme::Black, AccentColor::White);
    Ok(())
}
