//! Off-screen previews of the H batch: widgets fixed to the desktop (glass over a
//! synthetic wallpaper, in several sizes and colours) and the monitor button of
//! the Widgets tab. No windows, no network, no desktop.
//!
//! Run:
//! `ISLA_OUT=vista-previa/tanda_h ISLA_FONDO=<bgra 819x440> cargo test -p pixel-isla render_tanda_h -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use anyhow::{Context, Result};
use pixel_config::{DeskTint, IslandConfig, Language, WidgetKind};
use pixel_core::island::{
    agents::AgentStore, clipboard::ClipboardStore, desktop, history::History, shelf::ShelfStore,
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
    face::painted,
    module::{Cx, Module, Shared},
    modules::{desktop_widgets::glass_visual, shelf_phone::Phone, widgets::Widgets},
    preview_tanda_a::Camera,
};
use crate::{gfx::Gfx, strings};

const STAGE: (u32, u32) = (819, 440);

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_h() -> Result<()> {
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

    let mut shared = Shared {
        hwnd: HWND::default(),
        gfx: gfx.clone(),
        config: IslandConfig::default(),
        scale: 1.0,
        cover: Default::default(),
        history: History::new(),
        shelf: ShelfStore::default(),
        clipboard: ClipboardStore::default(),
        agents: AgentStore::default(),
        tiles: TileStore::default(),
        timer: None,
    };
    let mut effects = Vec::new();
    let mut cx = Cx {
        shared: &mut shared,
        effects: &mut effects,
    };
    let mut widgets = Widgets::new();
    widgets.set_preview_data(
        true,
        1497,
        &[4, 8, 6, 12, 9, 14, 11, 7, 10],
        &[52, 53, 54, 54, 55, 55, 56, 55, 54],
    );
    widgets.start(&mut cx)?;
    let cfg = cx.shared.config.widgets.clone();

    // Several widgets on the desktop: kind, place (DIP), size %, colour.
    let pinned = [
        (WidgetKind::Stats, (40.0, 40.0), 100, DeskTint::Glass),
        (WidgetKind::Date, (320.0, 40.0), 100, DeskTint::Dark),
        (WidgetKind::Timer, (580.0, 40.0), 80, DeskTint::Violet),
        (WidgetKind::WorldClock, (40.0, 190.0), 100, DeskTint::Blue),
        (
            WidgetKind::AnalogClock,
            (320.0, 190.0),
            120,
            DeskTint::Clear,
        ),
        (WidgetKind::Progress, (580.0, 190.0), 100, DeskTint::Green),
    ];
    let children = slot.Children()?;
    for (kind, (x, y), percent, tint) in pinned {
        let (ww, hh) = desktop::size_at(kind, percent);
        let scale = percent as f32 / 100.0;
        let visual = glass_visual(&gfx, tint, ww, hh, scale, false, |canvas| {
            widgets.paint_for_preview(canvas, kind, (ww, hh), scale, &cfg)
        })?;
        visual.SetOffset(Vector3::new(x, y, 0.0))?;
        children.InsertAtTop(&visual)?;
    }
    cam.run(450)?;
    cam.save(&out.join("01_widgets_en_el_escritorio.png"), STAGE.1)?;

    // «Enviar al teléfono»: the QR panel of the Shelf on a dark card (the page
    // is served on the loopback address only; nobody connects to it).
    children.RemoveAll()?;
    let share = pixel_shell::phone_share::PhoneShare::start_on(
        std::net::Ipv4Addr::LOCALHOST,
        0,
        0,
        std::env::temp_dir().join("pixel-isla-preview"),
        true,
        crate::strings_h::text().phone_page,
        std::time::Duration::from_secs(900),
    )
    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let phone = Phone::for_preview(share);
    let (cw, ch) = (480.0, 164.0);
    let card = painted(&gfx, cw, ch, |k| {
        k.fill_rounded(
            0.0,
            0.0,
            cw,
            ch,
            24.0,
            windows::UI::Color {
                A: 245,
                R: 10,
                G: 10,
                B: 12,
            },
        )?;
        phone
            .paint(k, (20.0, 28.0, cw - 40.0, ch - 46.0), 1.0)
            .map(|_| ())
    })?;
    card.SetOffset(Vector3::new(170.0, 120.0, 0.0))?;
    children.InsertAtTop(&card)?;
    cam.run(450)?;
    cam.save(&out.join("02_enviar_al_telefono_qr.png"), STAGE.1)?;
    Ok(())
}
