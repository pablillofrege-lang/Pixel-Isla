//! Off-screen pictures of the own Alt+Tab (no window, no focus, no input),
//! frame by frame to check the motion. Run with
//! `ISLA_OUT=<folder> cargo test -p pixel-isla alt_tab::preview -- --ignored`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use anyhow::{Context, Result};
use pixel_core::alt_tab::{AltTabStyle, enter_progress, full_size, layout};
use pixel_shell::icons::IconImage;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows_numerics::{Vector2, Vector3};

use super::scene::{Item, SwitcherScene};
use crate::{gfx::Gfx, island::preview_tanda_a::Camera};

const SCREEN: (u32, u32) = (2560, 1440);
const DPI: f32 = 1.25;
/// Proportions of the invented windows (width / height); `0.0` is a window
/// without a picture, as a minimized one.
const ASPECTS: [f32; 10] = [
    1.6,
    1.086,
    16.0 / 9.0,
    0.82,
    0.0,
    1.45,
    16.0 / 9.0,
    0.0,
    1.3,
    1.6,
];

/// A made-up desktop: a soft blue background and a few invented windows.
/// Nothing here comes from a real screen, so the pictures hold no personal data.
fn synthetic_desktop() -> IconImage {
    let (w, h) = SCREEN;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let mut put = |x: u32, y: u32, [r, g, b]: [u8; 3]| {
        let at = ((y * w + x) * 4) as usize;
        bgra[at..at + 4].copy_from_slice(&[b, g, r, 255]);
    };
    // Background: pale blue at the top, deeper blue below, with two soft blobs.
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let blob = |cx: f32, cy: f32, r: f32| {
                (1.0 - ((fx - cx).powi(2) * 1.8 + (fy - cy).powi(2)).sqrt() / r).clamp(0.0, 1.0)
            };
            let k = (fy * 0.7 + blob(0.5, 0.95, 0.7) * 0.8 + blob(0.2, 1.0, 0.5) * 0.4).min(1.0);
            let mix = |a: f32, b: f32| (a + (b - a) * k) as u8;
            put(
                x,
                y,
                [mix(170.0, 20.0), mix(200.0, 90.0), mix(225.0, 235.0)],
            );
        }
    }
    // Invented windows: (x, y, w, h, dark?).
    for (wx, wy, ww, wh, dark) in [
        (590, 330, 1400, 790, true),
        (970, 440, 1400, 790, true),
        (1620, 520, 620, 400, false),
    ] {
        let (body, bar, line): ([u8; 3], [u8; 3], [u8; 3]) = if dark {
            ([32, 32, 32], [44, 44, 44], [70, 70, 70])
        } else {
            ([246, 246, 248], [232, 234, 240], [200, 204, 214])
        };
        for y in wy..(wy + wh).min(h) {
            for x in wx..(wx + ww).min(w) {
                let top = y < wy + 52;
                let side = x < wx + 190 && y > wy + 110;
                let colour = if top {
                    bar
                } else if side {
                    [
                        body[0].saturating_sub(6),
                        body[1].saturating_sub(6),
                        body[2].saturating_sub(6),
                    ]
                } else {
                    body
                };
                put(x, y, colour);
            }
        }
        // Rows of a list: grey bars of different lengths.
        for row in 0..((wh - 160) / 56) {
            let y = wy + 130 + row * 56;
            let length = [420, 300, 520, 360, 460][(row % 5) as usize];
            for dy in 0..14 {
                for dx in 0..length.min(ww - 260) {
                    if y + dy < h && wx + 230 + dx < w {
                        put(wx + 230 + dx, y + dy, line);
                    }
                }
            }
        }
    }
    IconImage {
        width: w,
        height: h,
        bgra,
    }
}

/// A rectangle of `image` shrunk to `out_w` pixels wide (nearest neighbour).
fn crop(image: &IconImage, x: u32, y: u32, w: u32, h: u32, out_w: u32) -> IconImage {
    let out_h = (out_w as f32 * h as f32 / w as f32) as u32;
    let mut bgra = Vec::with_capacity((out_w * out_h * 4) as usize);
    for oy in 0..out_h {
        for ox in 0..out_w {
            let sx = (x + ox * w / out_w).min(image.width - 1);
            let sy = (y + oy * h / out_h).min(image.height - 1);
            let at = ((sy * image.width + sx) * 4) as usize;
            bgra.extend_from_slice(&image.bgra[at..at + 4]);
        }
    }
    IconImage {
        width: out_w,
        height: out_h,
        bgra,
    }
}

fn solid_icon(r: u8, g: u8, b: u8) -> IconImage {
    let mut bgra = Vec::new();
    for y in 0..32u32 {
        for x in 0..32u32 {
            let inside = (3..29).contains(&x) && (3..29).contains(&y);
            bgra.extend_from_slice(&if inside { [b, g, r, 255] } else { [0, 0, 0, 0] });
        }
    }
    IconImage {
        width: 32,
        height: 32,
        bgra,
    }
}

fn items(desktop: &IconImage, count: usize, style: AltTabStyle) -> (Vec<Item>, Vec<f32>) {
    let titles = [
        ("Notas del proyecto / Tareas pendientes", (235, 235, 240)),
        ("Pixel Isla - Ajustes", (90, 140, 255)),
        (
            "carpeta-de-trabajo - Explorador de archivos",
            (250, 200, 60),
        ),
        ("Terminal", (60, 60, 70)),
        ("Reproductor de vídeo", (170, 90, 220)),
        ("Bloc de notas", (120, 200, 230)),
        ("Google Chrome", (230, 90, 70)),
        ("Calculadora", (110, 110, 120)),
        ("Visor de fotos", (80, 190, 120)),
        ("app - Explorador de archivos", (250, 200, 60)),
    ];
    let screen = (SCREEN.0 as f32, SCREEN.1 as f32);
    let mut aspects = Vec::new();
    let list = (0..count)
        .map(|i| {
            let (title, (r, g, b)) = titles[i % titles.len()];
            let wanted = ASPECTS[i % ASPECTS.len()];
            let aspect = if wanted > 0.0 { wanted } else { 1.5 };
            aspects.push(aspect);
            // A different part of the desktop for each card.
            let (x, y) = (200 + (i as u32 % 4) * 380, 160 + (i as u32 % 3) * 200);
            let height = 760;
            let width = ((height as f32 * aspect) as u32).min(SCREEN.0 - x);
            Item {
                title: title.to_owned(),
                icon: Some(solid_icon(r, g, b)),
                image: (wanted > 0.0).then(|| crop(desktop, x, y, width, height, width.min(900))),
                size: full_size(style, aspect, screen),
            }
        })
        .collect();
    (list, aspects)
}

fn dispatcher() -> Result<windows::System::DispatcherQueueController> {
    // SAFETY: A private dispatcher on this test thread.
    Ok(unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    })
}

#[test]
#[ignore = "generates off-screen PNGs into ISLA_OUT"]
fn render_alt_tab_frames() -> Result<()> {
    let _queue = dispatcher()?;
    let out = PathBuf::from(std::env::var("ISLA_OUT").context("ISLA_OUT")?);
    std::fs::create_dir_all(&out)?;
    let desktop = synthetic_desktop();
    let gfx = Gfx::new()?;
    let c = &gfx.compositor;
    let (w, h) = (SCREEN.0 as f32, SCREEN.1 as f32);
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(w, h))?;
    let wall = c.CreateSpriteVisual()?;
    wall.SetSize(Vector2::new(w, h))?;
    wall.SetBrush(&gfx.canvas(SCREEN.0, SCREEN.1, |k| {
        k.image(&desktop, 0.0, 0.0, w, h, 0.0)
    })?)?;
    root.Children()?.InsertAtTop(&wall)?;
    let slot = c.CreateContainerVisual()?;
    slot.SetSize(Vector2::new(w, h))?;
    root.Children()?.InsertAtTop(&slot)?;
    let cam = Camera::new(&root, SCREEN)?;

    let shoot =
        |name: &str, style: AltTabStyle, count: usize, selected: usize, pos: f32, ms: f32| {
            let (list, aspects) = items(&desktop, count, style);
            let enter = enter_progress(style, ms);
            let l = layout(style, &aspects, selected, pos, enter, (w, h));
            let mut scene = SwitcherScene::new(&gfx, style, DPI)?;
            scene.set_window(l.window.w, l.window.h)?;
            scene.set_items(&list)?;
            scene.apply(&l, &list, selected)?;
            scene.root().SetOffset(Vector3::new(0.0, 0.0, 0.0))?;
            let children = slot.Children()?;
            children.RemoveAll()?;
            children.InsertAtTop(scene.root())?;
            cam.run(450)?;
            cam.save(&out.join(format!("{name}.png")), SCREEN.1)?;
            anyhow::Ok(())
        };

    for (tag, style) in [
        ("fan", AltTabStyle::Fan),
        ("ring", AltTabStyle::Ring),
        ("flip3d", AltTabStyle::Flip3d),
    ] {
        // At rest with nine windows, the second chosen (as in the recordings).
        shoot(&format!("{tag}_reposo"), style, 9, 1, 1.0, 1000.0)?;
        // The entrance, the glide to the next window and that one at rest.
        shoot(&format!("{tag}_entra_100"), style, 9, 1, 1.0, 100.0)?;
        shoot(&format!("{tag}_paso_medio"), style, 9, 2, 1.5, 1000.0)?;
        shoot(&format!("{tag}_siguiente"), style, 9, 2, 2.0, 1000.0)?;
        // Few windows.
        shoot(&format!("{tag}_3_ventanas"), style, 3, 0, 0.0, 1000.0)?;
        shoot(&format!("{tag}_1_ventana"), style, 1, 0, 0.0, 1000.0)?;
    }
    Ok(())
}
