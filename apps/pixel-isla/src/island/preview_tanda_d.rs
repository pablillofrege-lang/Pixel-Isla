//! Off-screen visual previews of Tanda D tabs & toasts (Shelf, Clipboard Cards/List,
//! Quick Controls normal/night-light/subpanel, Launcher Home/Gallery, Eyedropper toast,
//! and Recording pill). Uses synthetic wallpaper and mock data — no windows, no focus,
//! no personal data, and never touches real OS toggles.
//!
//! Run:
//! `ISLA_OUT=vista-previa/tanda_d ISLA_FONDO=<bgra 819x440> cargo test -p pixel-isla render_tanda_d_island -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use anyhow::{Context, Result};
use pixel_config::{IslandConfig, Language};
use pixel_core::island::{
    Shape,
    agents::AgentStore,
    clipboard::ClipboardStore,
    controls::{ControlsSubpanel, MockControlsBackend, PowerMode},
    geometry::{
        CARD_WIDTH, HUD_WIDTH, Metrics, NOTCH_PILL_HEIGHT, TAB_BAR_HEIGHT, Target, window_size,
    },
    history::History,
    launcher::{EyedropperColor, GalleryItem, GalleryTab, LauncherView},
    motion::Spring,
    shelf::{MediaMeta, ShelfItem, ShelfStore},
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
    face,
    module::{Cx, Module, Shared, TabId, TabInfo},
    modules::{
        clipboard::ClipboardPeek,
        controls::QuickControls,
        launcher::{self, Launcher},
        shelf::Shelf,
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

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_d_island() -> Result<()> {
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
            id: TabId::Notifications,
            glyph: '\u{EA8F}',
            height: 175.0,
        },
        TabInfo {
            id: TabId::Shelf,
            glyph: '\u{E8B7}',
            height: super::modules::shelf::CONTENT_HEIGHT,
        },
        TabInfo {
            id: TabId::Clipboard,
            glyph: '\u{F0E3}',
            height: super::modules::clipboard::CONTENT_HEIGHT,
        },
        TabInfo {
            id: TabId::Controls,
            glyph: '\u{E9E9}',
            height: super::modules::controls::CONTENT_HEIGHT,
        },
        TabInfo {
            id: TabId::Launcher,
            glyph: '\u{E80A}',
            height: super::modules::launcher::CONTENT_HEIGHT,
        },
    ];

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
        cam.run(450)?;
        cam.save(&out.join(format!("{name}.png")), crop)
    };

    let render_tab = |name: &str,
                      active_idx: usize,
                      content_h: f32,
                      module: &mut dyn Module,
                      shared: &mut Shared|
     -> Result<()> {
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
        shoot(
            name,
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

    // 1. Shelf empty & with sample files.
    {
        let mut shared = make_shared();
        let mut shelf_mod = Shelf::new();
        render_tab(
            "01_estante_vacio",
            2,
            super::modules::shelf::CONTENT_HEIGHT,
            &mut shelf_mod,
            &mut shared,
        )?;

        shelf_mod.set_drag_over_for_preview(true);
        render_tab(
            "01b_estante_arrastre",
            2,
            super::modules::shelf::CONTENT_HEIGHT,
            &mut shelf_mod,
            &mut shared,
        )?;
        shelf_mod.set_drag_over_for_preview(false);

        shared.shelf.push(ShelfItem::from_path(
            r"C:\demo\prueba_documento.txt",
            false,
            Some(MediaMeta {
                width: None,
                height: None,
                duration_secs: None,
                bytes: 14_336,
            }),
        ));
        shared.shelf.push(ShelfItem::from_path(
            r"C:\demo\captura_pantalla.png",
            false,
            Some(MediaMeta {
                width: Some(1920),
                height: Some(1080),
                duration_secs: None,
                bytes: 2_400_000,
            }),
        ));
        shared.shelf.push(ShelfItem::from_path(
            r"C:\demo\clip_demo.mp4",
            false,
            Some(MediaMeta {
                width: Some(1920),
                height: Some(1080),
                duration_secs: Some(32),
                bytes: 18_500_000,
            }),
        ));
        render_tab(
            "02_estante_archivos",
            2,
            super::modules::shelf::CONTENT_HEIGHT,
            &mut shelf_mod,
            &mut shared,
        )?;
    }

    // 2. Clipboard Cards view & List view.
    {
        let mut shared = make_shared();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let (pin_id, _) = shared.clipboard.push_text("#FF8800".into(), now - 10, 20);
        let pin_id = pin_id.ok_or_else(|| anyhow::anyhow!("push color"))?;
        shared.clipboard.toggle_pin(pin_id);
        let _ = shared
            .clipboard
            .push_text("https://example.com/prueba".into(), now - 5, 20);
        let _ =
            shared
                .clipboard
                .push_text("fn main() { println!(\"hola\"); }".into(), now - 120, 20);
        let _ = shared
            .clipboard
            .push_files(vec![r"C:\demo\notas.txt".into()], now - 240, 20);
        let _ = shared.clipboard.push_text(
            "Texto copiado de ejemplo para la vista".into(),
            now - 2,
            20,
        );

        let mut clip_mod = ClipboardPeek::new();
        clip_mod.set_list_view(false);
        render_tab(
            "03_portapapeles_tarjetas",
            3,
            super::modules::clipboard::CONTENT_HEIGHT,
            &mut clip_mod,
            &mut shared,
        )?;

        clip_mod.set_list_view(true);
        render_tab(
            "04_portapapeles_lista",
            3,
            super::modules::clipboard::CONTENT_HEIGHT,
            &mut clip_mod,
            &mut shared,
        )?;
    }

    // 3. Quick Controls: normal, Night Light + Performance, and Audio Output subpanel.
    {
        let mut shared = make_shared();
        let mut mock = MockControlsBackend::with_sample_data();
        let mut ctrl = QuickControls::with_backend(Box::new(mock.clone()));
        ctrl.refresh();
        render_tab(
            "05_controles_normal",
            4,
            super::modules::controls::CONTENT_HEIGHT,
            &mut ctrl,
            &mut shared,
        )?;

        mock.state.night_light_on = true;
        mock.state.muted = true;
        mock.state.power_mode = PowerMode::Performance;
        let mut ctrl2 = QuickControls::with_backend(Box::new(mock.clone()));
        ctrl2.refresh();
        render_tab(
            "06_controles_luz_nocturna",
            4,
            super::modules::controls::CONTENT_HEIGHT,
            &mut ctrl2,
            &mut shared,
        )?;

        ctrl2.set_subpanel(ControlsSubpanel::AudioOutput);
        render_tab(
            "07_controles_subpanel_sonido",
            4,
            super::modules::controls::CONTENT_HEIGHT,
            &mut ctrl2,
            &mut shared,
        )?;
    }

    // 4. Launcher Home & Gallery.
    {
        let mut shared = make_shared();
        shared.config.launcher.apps[0] = r"C:\Apps\Spotify.exe".into();
        shared.config.launcher.apps[1] = r"C:\Apps\Terminal.exe".into();
        let mut launch_mod = Launcher::new();
        render_tab(
            "08_lanzador_inicio",
            5,
            super::modules::launcher::CONTENT_HEIGHT,
            &mut launch_mod,
            &mut shared,
        )?;

        launch_mod.set_view_for_preview(
            LauncherView::Gallery(GalleryTab::Screenshots),
            vec![
                GalleryItem {
                    path: r"C:\demo\Screenshot 2026-12-21 10-00-00.png".into(),
                    name: "Screenshot 2026-12-21 10-00-00.png".into(),
                    kind: GalleryTab::Screenshots,
                    bytes: 2_500_000,
                    modified_unix: 1000,
                },
                GalleryItem {
                    path: r"C:\demo\Screenshot 2026-12-21 09-45-00.png".into(),
                    name: "Screenshot 2026-12-21 09-45-00.png".into(),
                    kind: GalleryTab::Screenshots,
                    bytes: 1_900_000,
                    modified_unix: 900,
                },
            ],
        );
        render_tab(
            "09_lanzador_galeria",
            5,
            super::modules::launcher::GALLERY_CONTENT_HEIGHT,
            &mut launch_mod,
            &mut shared,
        )?;
    }

    // 5. Eyedropper toast (`#E90012 rgb(233,0,18) copiado`) & Recording pill (`● REC 0:05`).
    {
        let toast = launcher::eyedropper_toast(
            EyedropperColor {
                r: 233,
                g: 0,
                b: 18,
            },
            strings::tanda_d().launch_color_copied,
        );
        let visual = face::toast(&gfx, &toast, m)?;
        shoot(
            "10_aviso_cuentagotas",
            &mut |scene| {
                scene.set_face(Some(&visual), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                Ok(Target::Toast {
                    width: HUD_WIDTH,
                    height: NOTCH_PILL_HEIGHT,
                })
            },
            110,
        )?;

        let rec = launcher::render_rec_pill(&gfx, NOTCH_PILL_HEIGHT * s, s, 5)?;
        shoot(
            "11_pildora_grabando",
            &mut |scene| {
                scene.set_face(Some(&rec), NO_FADE)?;
                scene.fade(Layer::Face, true, NO_FADE)?;
                Ok(Target::Pill { width: 166.0 })
            },
            110,
        )?;
    }

    Ok(())
}
