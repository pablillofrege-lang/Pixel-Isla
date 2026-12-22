//! Off-screen previews of the thin strip and of the music pill, drawn by the
//! music module itself (cover, dots and the gradient of the album colours) at
//! two scales. No windows.
//!
//! Run, with an optional cover picture in `ISLA_COVER`:
//! With `ISLA_EN_VIVO=1`, «sonando» shows what this PC plays at that moment.
//! `ISLA_OUT=vista-previa/franja_musica cargo test -p pixel-isla render_franja_musica -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use pixel_config::{IslandConfig, IslandShape};
use pixel_core::island::{
    Shape,
    geometry::{
        CARD_WIDTH, Metrics, NOTCH_PILL_HEIGHT, PILL_HEIGHT, TAB_BAR_HEIGHT, Target, window_size,
    },
    history::History,
    motion::Spring,
};
use pixel_shell::{icons::IconImage, imagery};
use windows::{
    UI::Color,
    Win32::{
        Foundation::HWND,
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    },
};
use windows_numerics::{Vector2, Vector3};

use super::{
    module::{Cx, Module, PillTimer, Shared},
    modules::music::Music,
    preview_tanda_a::Camera,
    scene::{Fade, Layer, Scene},
};
use crate::{
    gfx::Gfx,
    media::{Track, playing_now},
};

const STAGE: (u32, u32) = (620, 260);
const NO_FADE: Fade = Fade { delay_ms: 0, ms: 0 };
const SNAP: Spring = Spring {
    period_ms: 0.0,
    damping: 1.0,
};

/// The picture in `ISLA_COVER`, or a dark blue one with a lighter band.
fn cover() -> Result<IconImage> {
    if let Ok(path) = std::env::var("ISLA_COVER") {
        let bytes = std::fs::read(&path).with_context(|| path.clone())?;
        return imagery::decode(&bytes, 128, 1_000_000).context("ISLA_COVER is not a picture");
    }
    let side = 32_u32;
    let bgra = (0..side)
        .flat_map(|y| {
            let band = (12..22).contains(&y);
            let pixel: [u8; 4] = if band {
                [215, 66, 1, 255]
            } else {
                [70, 8, 0, 255]
            };
            std::iter::repeat_n(pixel, side as usize).flatten()
        })
        .collect();
    Ok(IconImage {
        width: side,
        height: side,
        bgra,
    })
}

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_franja_musica() -> Result<()> {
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
    let gfx = Gfx::new()?;
    let c = &gfx.compositor;
    let (w, h) = (STAGE.0 as f32, STAGE.1 as f32);
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(w, h))?;
    // The wallpaper colour behind the island in the photos.
    let wall = c.CreateSpriteVisual()?;
    wall.SetSize(Vector2::new(w, h))?;
    wall.SetBrush(&c.CreateColorBrushWithColor(Color {
        A: 255,
        R: 157,
        G: 191,
        B: 216,
    })?)?;
    root.Children()?.InsertAtTop(&wall)?;
    let slot = c.CreateContainerVisual()?;
    slot.SetSize(Vector2::new(w, h))?;
    root.Children()?.InsertAtTop(&slot)?;
    let cam = Camera::new(&root, STAGE)?;

    // The notch as this PC has it (125 % screen, size 96 %), and the
    // island at 150 %.
    let notch = Metrics {
        shape: Shape::Notch,
        dpi: 1.25,
        zoom: 0.96,
        top_gap: 6.0,
        roundness: 1.0,
        open_zoom: 1.0,
    };
    let island = Metrics {
        shape: Shape::Island,
        dpi: 1.5,
        zoom: 1.0,
        ..notch
    };
    let shoot = |name: &str, m: Metrics, music: Option<(&mut Music, &mut Cx)>| -> Result<()> {
        let window = window_size(m, 227.0);
        let mut scene = Scene::build(&gfx, m, window)?;
        let x = ((STAGE.0 as i32 - window.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        let target = match music {
            None => Target::Strip,
            Some((music, cx)) => {
                let height = match m.shape {
                    Shape::Notch => NOTCH_PILL_HEIGHT,
                    Shape::Island => PILL_HEIGHT,
                };
                let face = music.pill(height * m.scale(), cx)?.context("no pill")?;
                scene.set_face(Some(&face.visual), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                // As the host does: the album colours behind the face.
                scene.set_tint(music.backdrop(cx)?.as_ref(), 0)?;
                Target::Pill { width: face.width }
            }
        };
        scene.morph(target, SNAP, None)?;
        cam.run(450)?;
        cam.save(&out.join(format!("{name}.png")), 80)
    };
    let shoot_card = |name: &str, m: Metrics, music: &mut Music, cx: &mut Cx| -> Result<()> {
        let mut scene = Scene::build(&gfx, m, window_size(m, 227.0))?;
        let window = scene.root().Size()?.X;
        let x = ((w - window) / 2.0).floor();
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        let info = music.tab(cx.shared).context("no tab")?;
        let scale = m.card_scale();
        let content = music.render(CARD_WIDTH * scale, info.height * scale, cx)?;
        scene.set_content(content.as_ref(), NO_FADE)?;
        scene.fade(Layer::Card, true, NO_FADE)?;
        scene.set_tint(music.backdrop(cx)?.as_ref(), 0)?;
        let height = TAB_BAR_HEIGHT + info.height;
        scene.morph(Target::Card { height }, SNAP, None)?;
        cam.run(450)?;
        cam.save(&out.join(format!("{name}.png")), STAGE.1)
    };

    shoot("franja", notch, None)?;

    let cover = Arc::new(cover()?);
    let mut effects = Vec::new();
    let live = std::env::var_os("ISLA_EN_VIVO").and_then(|_| playing_now());
    for (shape, m) in [("muesca", notch), ("isla", island)] {
        let config = IslandConfig {
            shape: match m.shape {
                Shape::Notch => IslandShape::Notch,
                Shape::Island => IslandShape::Island,
            },
            ..Default::default()
        };
        let mut shared = Shared {
            hwnd: HWND::default(),
            gfx: gfx.clone(),
            config,
            scale: m.scale(),
            cover: Default::default(),
            history: History::new(),
            shelf: Default::default(),
            clipboard: Default::default(),
            agents: Default::default(),
            tiles: Default::default(),
            timer: None,
        };
        for (name, title, artist, with_title, playing, colours) in [
            ("pausa", "ME JALO", "Fuerza Regida", true, false, true),
            ("sonando", "ME JALO", "Fuerza Regida", true, true, true),
            (
                "sin_titulo_pausa",
                "ME JALO",
                "Fuerza Regida",
                false,
                false,
                true,
            ),
            (
                "sin_titulo_sonando",
                "ME JALO",
                "Fuerza Regida",
                false,
                true,
                true,
            ),
            ("liso", "ME JALO", "Fuerza Regida", true, true, false),
            (
                "larga",
                "PERO NO TE ENAMORES (En vivo desde el estadio)",
                "Fuerza Regida y Grupo Frontera",
                true,
                false,
                true,
            ),
            ("sin_artista", "ME JALO", "", true, false, true),
            ("temporizador", "Netflix", "", true, true, true),
        ] {
            shared.timer = (name == "temporizador").then(|| PillTimer {
                label: "24:58".into(),
                progress: 0.0013,
            });
            shared.config.music.title_in_pill = with_title;
            shared.config.music.album_colors = colours;
            let mut track = Track::test_fixture();
            track.title = title.into();
            track.artist = artist.into();
            track.playing = playing;
            track.cover = Some(cover.clone());
            if name == "sonando"
                && let Some(live) = &live
            {
                track = live.clone();
            }
            let mut music = Music::with_track(track, [4, 3, 3, 2]);
            let mut cx = Cx {
                shared: &mut shared,
                effects: &mut effects,
            };
            shoot(&format!("{shape}_{name}"), m, Some((&mut music, &mut cx)))?;
            if ["sonando", "liso", "pausa"].contains(&name) {
                let name = format!("{shape}_tarjeta_{name}");
                shoot_card(&name, m, &mut music, &mut cx)?;
            }
        }
    }
    Ok(())
}
