//! Off-screen visual captures for Tanda A before/after comparison.
//! Uses `GraphicsCaptureItem::CreateFromVisual` (no window, no focus, no input).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_arguments)]

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use pixel_core::island::{
    Shape,
    geometry::{
        HUD_WIDTH, Metrics, NOTCH_PILL_HEIGHT, NOTICE_HEIGHT, NOTICE_WIDTH, PILL_HEIGHT, Target,
        window_size,
    },
    motion::Spring,
};
use pixel_shell::icons::IconImage;
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    UI::Composition::ContainerVisual,
    Win32::{
        Foundation::HMODULE,
        Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*, Dxgi::IDXGIDevice},
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            DispatcherQueueOptions,
        },
        UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        },
    },
    core::Interface,
};
use windows_numerics::{Vector2, Vector3};

use super::{
    face,
    module::{Icon, Toast, ToastSize},
    scene::{Fade, Layer, Scene},
};
use crate::gfx::{Gfx, glyph};

const STAGE: (u32, u32) = (819, 440);
const NO_FADE: Fade = Fade { delay_ms: 0, ms: 0 };
const SNAP: Spring = Spring {
    period_ms: 0.0,
    damping: 1.0,
};

pub(crate) struct Camera {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    _session: GraphicsCaptureSession,
    size: (u32, u32),
    last: RefCell<Vec<u8>>,
}

impl Camera {
    pub(crate) fn new(visual: &ContainerVisual, size: (u32, u32)) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device: ID3D11Device = device.context("d3d")?;
        let dxgi: IDXGIDevice = device.cast()?;
        let rt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let item = GraphicsCaptureItem::CreateFromVisual(visual)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &rt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            3,
            SizeInt32 {
                Width: size.0 as i32,
                Height: size.1 as i32,
            },
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        session.StartCapture()?;
        Ok(Self {
            device,
            context: context.context("ctx")?,
            pool,
            _session: session,
            size,
            last: RefCell::default(),
        })
    }

    pub(crate) fn pump(&self) -> Result<()> {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            unsafe {
                let texture: ID3D11Texture2D = access.GetInterface()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut desc);
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.MiscFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                let mut staging = None;
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut staging))?;
                let staging = staging.context("staging")?;
                self.context.CopyResource(&staging, &texture);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                let mut pixels = Vec::with_capacity((self.size.0 * self.size.1 * 4) as usize);
                for y in 0..self.size.1 as usize {
                    let row = std::slice::from_raw_parts(
                        (map.pData as *const u8).add(y * map.RowPitch as usize),
                        self.size.0 as usize * 4,
                    );
                    pixels.extend_from_slice(row);
                }
                self.context.Unmap(&staging, 0);
                *self.last.borrow_mut() = pixels;
            }
        }
        Ok(())
    }

    pub(crate) fn run(&self, ms: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            self.pump()?;
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    pub(crate) fn save(&self, path: &PathBuf, height: u32) -> Result<()> {
        let pixels = self.last.borrow();
        anyhow::ensure!(!pixels.is_empty(), "no frame for {path:?}");
        let height = height.min(self.size.1);
        let file = std::fs::File::create(path)?;
        let mut encoder = png::Encoder::new(file, self.size.0, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let rgb: Vec<u8> = pixels[..(self.size.0 * height * 4) as usize]
            .chunks(4)
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        encoder.write_header()?.write_image_data(&rgb)?;
        Ok(())
    }
}

fn shoot_toast(
    gfx: &Gfx,
    slot: &ContainerVisual,
    cam: &Camera,
    out: &Path,
    m: Metrics,
    window: (i32, i32),
    name: &str,
    toast: &Toast,
    height_crop: u32,
) -> Result<()> {
    let mut scene = Scene::build(gfx, m, window)?;
    let x = ((STAGE.0 as i32 - window.0) / 2) as f32;
    scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
    let children = slot.Children()?;
    children.RemoveAll()?;
    children.InsertAtTop(scene.root())?;

    let visual = face::toast(gfx, toast, m)?;
    let pill_h = match m.shape {
        Shape::Island => PILL_HEIGHT,
        Shape::Notch => NOTCH_PILL_HEIGHT,
    };
    let target = match toast.size {
        ToastSize::Hud => Target::Toast {
            width: HUD_WIDTH,
            height: pill_h,
        },
        ToastSize::Notice => Target::Toast {
            width: NOTICE_WIDTH,
            height: NOTICE_HEIGHT,
        },
    };
    scene.set_face(Some(&visual), NO_FADE)?;
    scene.fade(Layer::Face, true, NO_FADE)?;
    scene.morph(target, SNAP, None)?;
    cam.run(500)?;
    let path = out.join(format!("{name}.png"));
    cam.save(&path, height_crop)?;
    Ok(())
}

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_a_antes() -> Result<()> {
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let out = PathBuf::from(std::env::var("ISLA_OUT").context("ISLA_OUT")?);
    std::fs::create_dir_all(&out)?;
    let wallpaper = std::env::var("ISLA_FONDO").context("ISLA_FONDO")?;
    let bgra = std::fs::read(&wallpaper)?;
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
    let brush = gfx.canvas(STAGE.0, STAGE.1, |k| k.image(&image, 0.0, 0.0, w, h, 0.0))?;
    let wall = c.CreateSpriteVisual()?;
    wall.SetSize(Vector2::new(w, h))?;
    wall.SetBrush(&brush)?;
    root.Children()?.InsertAtTop(&wall)?;
    let slot = c.CreateContainerVisual()?;
    slot.SetSize(Vector2::new(w, h))?;
    root.Children()?.InsertAtTop(&slot)?;
    let cam = Camera::new(&root, STAGE)?;

    let m = Metrics {
        shape: Shape::Notch,
        dpi: 1.25,
        zoom: 1.0,
        top_gap: 6.0,
        roundness: 1.0,
        open_zoom: 1.0,
    };
    let window = window_size(m, 227.0);

    let hud = |icon: char, title: &str, meter: Option<f32>| Toast {
        key: 1,
        priority: 1,
        duration_ms: 1500,
        size: ToastSize::Hud,
        icon: Icon::Glyph(icon),
        title: title.into(),
        body: String::new(),
        meter,
        indicator: None,
        open_tab: None,
        log: false,
    };

    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "01_volumen",
        &hud(glyph::VOLUME[2], "42 %", Some(0.42)),
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "02_silencio",
        &hud(glyph::MUTE, "Silencio", Some(0.0)),
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "03_caps_on",
        &hud('\u{E765}', "Bloq Mayús activado", None),
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "04_caps_off",
        &hud('\u{E765}', "Bloq Mayús desactivado", None),
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "05_num_off",
        &hud('\u{E765}', "Bloq Num desactivado", None),
        120,
    )?;

    // Idle clock
    {
        let mut scene = Scene::build(&gfx, m, window)?;
        let x = ((STAGE.0 as i32 - window.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        let clock = face::clock(&gfx, "0:40", m)?;
        scene.set_face(Some(&clock.visual), NO_FADE)?;
        scene.fade(Layer::Face, true, NO_FADE)?;
        scene.morph(Target::Pill { width: clock.width }, SNAP, None)?;
        cam.run(500)?;
        cam.save(&out.join("06_reposo_hora.png"), 120)?;
    }

    Ok(())
}

#[test]
#[ignore = "generates off-screen visual preview PNGs into ISLA_OUT"]
fn render_tanda_a_despues() -> Result<()> {
    use pixel_config::Language;
    use pixel_shell::{battery::BatteryEvent, downloads::CompletedDownload};

    use super::{
        module::{Badge, Indicator},
        modules::{
            battery, brightness, clipboard, downloads, mic,
            music::pill::Pill,
            screenshot::{self, SavedScreenshot},
        },
    };
    use crate::strings::text_in;

    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let out = PathBuf::from(std::env::var("ISLA_OUT").context("ISLA_OUT")?);
    std::fs::create_dir_all(&out)?;
    let wallpaper = std::env::var("ISLA_FONDO").context("ISLA_FONDO")?;
    let bgra = std::fs::read(&wallpaper)?;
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
    let brush = gfx.canvas(STAGE.0, STAGE.1, |k| k.image(&image, 0.0, 0.0, w, h, 0.0))?;
    let wall = c.CreateSpriteVisual()?;
    wall.SetSize(Vector2::new(w, h))?;
    wall.SetBrush(&brush)?;
    root.Children()?.InsertAtTop(&wall)?;
    let slot = c.CreateContainerVisual()?;
    slot.SetSize(Vector2::new(w, h))?;
    root.Children()?.InsertAtTop(&slot)?;
    let cam = Camera::new(&root, STAGE)?;

    let m = Metrics {
        shape: Shape::Notch,
        dpi: 1.25,
        zoom: 1.0,
        top_gap: 6.0,
        roundness: 1.0,
        open_zoom: 1.0,
    };
    let window = window_size(m, 227.0);
    let es = text_in(Language::Es);

    let vol = Toast {
        key: 1,
        priority: 1,
        duration_ms: 1500,
        size: ToastSize::Hud,
        icon: Icon::Glyph(glyph::VOLUME[2]),
        title: String::new(),
        body: String::new(),
        meter: Some(0.24),
        indicator: None,
        open_tab: None,
        log: false,
    };
    let mute = Toast {
        icon: Icon::Glyph(glyph::MUTE),
        meter: Some(0.0),
        ..vol
    };
    let caps_on = Toast {
        key: 2,
        priority: 1,
        duration_ms: 1600,
        size: ToastSize::Hud,
        icon: Icon::Badge(Badge::CapsLock),
        title: es.island_caps_on.into(),
        body: String::new(),
        meter: None,
        indicator: Some(Indicator::Dot),
        open_tab: None,
        log: false,
    };
    let caps_off = Toast {
        title: es.island_caps_off.into(),
        indicator: Some(Indicator::Ring),
        ..caps_on
    };
    let num_off = Toast {
        icon: Icon::Badge(Badge::NumLock),
        title: es.island_num_off.into(),
        indicator: Some(Indicator::Ring),
        ..caps_off
    };
    let vol_ref = Toast {
        key: 1,
        priority: 1,
        duration_ms: 1500,
        size: ToastSize::Hud,
        icon: Icon::Glyph(glyph::VOLUME[2]),
        title: String::new(),
        body: String::new(),
        meter: Some(0.24),
        indicator: None,
        open_tab: None,
        log: false,
    };
    let caps_on_ref = Toast {
        key: 2,
        priority: 1,
        duration_ms: 1600,
        size: ToastSize::Hud,
        icon: Icon::Badge(Badge::CapsLock),
        title: es.island_caps_on.into(),
        body: String::new(),
        meter: None,
        indicator: Some(Indicator::Dot),
        open_tab: None,
        log: false,
    };
    let caps_off_ref = Toast {
        key: 2,
        priority: 1,
        duration_ms: 1600,
        size: ToastSize::Hud,
        icon: Icon::Badge(Badge::CapsLock),
        title: es.island_caps_off.into(),
        body: String::new(),
        meter: None,
        indicator: Some(Indicator::Ring),
        open_tab: None,
        log: false,
    };
    let copied = clipboard::toast_for(es);
    let shot = screenshot::toast_for(
        &SavedScreenshot {
            width: 6400,
            height: 2160,
            bytes: (2.6 * 1_048_576.0) as u64,
            folder_display: r"Pictures\Screenshots".into(),
            path: PathBuf::from("shot.png"),
        },
        es,
        Language::Es,
    );
    let bright = brightness::toast_for(68);
    let mic_muted = mic::toast_for(true, es);
    let bat = battery::toast_for(BatteryEvent::PluggedIn { percent: 82 }, true, es);
    let dl_done = downloads::completed_toast(
        &CompletedDownload {
            name: "instalador.exe".into(),
            bytes: 24_500_000,
        },
        es,
        Language::Es,
    );

    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "01_volumen",
        &vol_ref,
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "02_silencio",
        &mute,
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "03_caps_on",
        &caps_on_ref,
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "04_caps_off",
        &caps_off_ref,
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "05_num_off",
        &num_off,
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "06_copiado",
        &copied,
        120,
    )?;
    shoot_toast(&gfx, &slot, &cam, &out, m, window, "07_captura", &shot, 160)?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "08_brillo",
        &bright,
        120,
    )?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "09_micro_silenciado",
        &mic_muted,
        120,
    )?;
    shoot_toast(&gfx, &slot, &cam, &out, m, window, "10_bateria", &bat, 120)?;
    shoot_toast(
        &gfx,
        &slot,
        &cam,
        &out,
        m,
        window,
        "11_descarga_completada",
        &dl_done,
        160,
    )?;

    let shoot_pill = |name: &str, visual: &ContainerVisual, width_dip: f32| -> Result<()> {
        let mut scene = Scene::build(&gfx, m, window)?;
        let x = ((STAGE.0 as i32 - window.0) / 2) as f32;
        scene.root().SetOffset(Vector3::new(x, 0.0, 0.0))?;
        let children = slot.Children()?;
        children.RemoveAll()?;
        children.InsertAtTop(scene.root())?;
        scene.set_face(Some(visual), NO_FADE)?;
        scene.fade(Layer::Face, true, NO_FADE)?;
        scene.morph(Target::Pill { width: width_dip }, SNAP, None)?;
        cam.run(450)?;
        cam.save(&out.join(format!("{name}.png")), 120)?;
        Ok(())
    };

    let pill_h = NOTCH_PILL_HEIGHT * m.scale();
    let priv_pill = face::privacy_pill(&gfx, false, "Discord", pill_h, m.scale())?;
    shoot_pill("12_privacidad_micro", &priv_pill.visual, priv_pill.width)?;

    let mut music_pill = Pill::build_with_label(
        &gfx,
        None,
        Some(("Lluvia de marzo", "Nadia Corral")),
        pill_h,
        m.scale(),
        true,
    )?;
    music_pill.show([2, 4, 3, 1], true)?;
    shoot_pill(
        "13_musica_titulo_pildora",
        music_pill.root(),
        music_pill.width_dip(),
    )?;

    let date_pill = face::idle_date(&gfx, "LUN 21 DE DIC", m)?;
    shoot_pill("14_reposo_fecha", &date_pill.visual, date_pill.width)?;

    let sys_pill = face::idle_system(&gfx, Some(4), Some(51), m)?;
    shoot_pill("15_reposo_cpu_ram", &sys_pill.visual, sys_pill.width)?;

    Ok(())
}
