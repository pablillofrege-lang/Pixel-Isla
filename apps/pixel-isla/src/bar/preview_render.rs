//! Off-screen visual preview renderer for the bottom bar (T8).
//!
//! Uses `GraphicsCaptureItem::CreateFromVisual` on a private DirectComposition
//! visual tree — zero desktop windows, zero focus changes, zero sound.

use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use pixel_config::{BarBackground, BarPosition, BarStyle};
use pixel_core::bar::{BarShape, BarSpec, layout_bar};
use pixel_shell::{
    icons::IconImage,
    status::{Network, Volume},
};
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    UI::{
        Color,
        Composition::{CompositionBrush, ContainerVisual},
    },
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::IDXGIDevice,
        },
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

use crate::{
    bar::{
        menu::{MENU_GAP_ABOVE_BAR, app_menu_entries, menu_size_dip_measured, paint_context_menu},
        scene::{BarRenderApp, BarRenderMedia, BarRenderState, BarRenderWeb, BarScene},
        thumbnails::{
            PREVIEW_GAP_ABOVE_BULGE, build_card_specs, paint_preview_surface,
            preview_frame_size_dip,
        },
        tooltip::{TOOLTIP_GAP_ABOVE_BAR, measure_tooltip_size, paint_tooltip},
        weather::{Condition, DayForecast, Forecast},
        widget_card::{
            BarLimitItem, BarLimitRow, BarLimitsData, BarWeatherData, CARD_GAP_ABOVE_BAR,
            WidgetCardKind, card_size_dip, paint_limits_card, paint_weather_card,
        },
    },
    gfx::{Gfx, add_visual},
    usage::Provider,
};

const STAGE_W: u32 = 1520;
const STAGE_H: u32 = 340;

struct Camera {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    _session: GraphicsCaptureSession,
    size: (u32, u32),
    last: RefCell<Vec<u8>>,
}

impl Camera {
    fn new(visual: &ContainerVisual, size: (u32, u32)) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        // SAFETY: Standard D3D11 hardware device creation for off-screen capture.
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
        let device: ID3D11Device = device.context("d3d11 device")?;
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
            context: context.context("d3d11 context")?,
            pool,
            _session: session,
            size,
            last: RefCell::new(Vec::new()),
        })
    }

    fn pump(&self) -> Result<()> {
        // SAFETY: Drains this test thread's message queue for WinRT capture callbacks.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            // SAFETY: Copies captured GPU texture to a CPU-readable staging texture.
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
                let staging = staging.context("staging texture")?;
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

    fn capture_to_png(&self, path: &PathBuf) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(220);
        while Instant::now() < end {
            self.pump()?;
            std::thread::sleep(Duration::from_millis(4));
        }
        let pixels = self.last.borrow();
        anyhow::ensure!(!pixels.is_empty(), "la cámara no recibió fotogramas");
        let file = fs::File::create(path)?;
        let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let rgb: Vec<u8> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        encoder.write_header()?.write_image_data(&rgb)?;
        Ok(())
    }
}

/// Generates a rich blue Windows-11-style wallpaper backdrop in BGRA.
fn wallpaper_backdrop(w: u32, h: u32) -> IconImage {
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let wave = ((fx * 3.8 + fy * 1.4).sin() * 0.5 + 0.5).powf(1.5);
            let ribbon = (((fx - 0.52) * 5.0 - fy * 1.2).cos() * 0.5 + 0.5).powf(2.2);
            let r = (6.0 + ribbon * 28.0 + wave * 12.0).clamp(0.0, 255.0) as u8;
            let g = (38.0 + ribbon * 98.0 + wave * 34.0).clamp(0.0, 255.0) as u8;
            let b = (118.0 + ribbon * 132.0 + wave * 42.0).clamp(0.0, 255.0) as u8;
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
    }
    IconImage {
        width: w,
        height: h,
        bgra,
    }
}

fn solid_tile(r: u8, g: u8, b: u8, accent: (u8, u8, u8)) -> IconImage {
    let size = 48u32;
    let mut bgra = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - 24.0;
            let dy = y as f32 - 24.0;
            let dist = (dx * dx + dy * dy).sqrt();
            let (cr, cg, cb) = if dist < 11.0 { accent } else { (r, g, b) };
            bgra.extend_from_slice(&[cb, cg, cr, 255]);
        }
    }
    IconImage {
        width: size,
        height: size,
        bgra,
    }
}

fn sample_apps() -> Vec<BarRenderApp> {
    vec![
        BarRenderApp {
            id: "chrome.exe".into(),
            label: "Chrome".into(),
            icon: Some(Arc::new(solid_tile(234, 67, 53, (66, 133, 244)))),
            running: true,
            active: false,
            attention: false,
            progress: None,
        },
        BarRenderApp {
            id: "notas.exe".into(),
            label: "T3".into(),
            icon: Some(Arc::new(solid_tile(20, 20, 24, (240, 240, 244)))),
            running: true,
            active: false,
            attention: false,
            progress: None,
        },
        BarRenderApp {
            id: "pixel.exe".into(),
            label: "Pixel".into(),
            icon: Some(Arc::new(solid_tile(28, 30, 38, (100, 210, 255)))),
            running: true,
            active: true,
            attention: false,
            progress: None,
        },
        BarRenderApp {
            id: "explorer.exe".into(),
            label: "Explorer".into(),
            icon: Some(Arc::new(solid_tile(244, 196, 48, (40, 128, 224)))),
            running: true,
            active: false,
            attention: false,
            progress: None,
        },
        BarRenderApp {
            id: "spotify.exe".into(),
            label: "Spotify".into(),
            icon: Some(Arc::new(solid_tile(30, 215, 96, (18, 18, 18)))),
            running: true,
            active: false,
            attention: false,
            progress: None,
        },
        BarRenderApp {
            id: "claude.exe".into(),
            label: "Claude".into(),
            icon: Some(Arc::new(solid_tile(217, 119, 87, (255, 245, 238)))),
            running: true,
            active: false,
            attention: true,
            progress: None,
        },
        BarRenderApp {
            id: "wt.exe".into(),
            label: "Terminal".into(),
            icon: Some(Arc::new(solid_tile(52, 54, 62, (230, 232, 238)))),
            running: true,
            active: false,
            attention: false,
            progress: None,
        },
    ]
}

fn with_progress(apps: &[BarRenderApp]) -> Vec<BarRenderApp> {
    use pixel_core::task_progress::TaskProgress::{Error, Indeterminate, Normal, Paused};
    let shown = [
        Some(Normal(60)),
        Some(Error(40)),
        None,
        Some(Indeterminate),
        Some(Paused(75)),
    ];
    let mut apps = apps.to_vec();
    for (app, progress) in apps.iter_mut().zip(shown) {
        app.progress = progress;
    }
    apps
}

#[test]
#[ignore = "Genera las capturas de vista previa T8 en vista-previa/barra/"]
fn render_bar_previews() -> Result<()> {
    // SAFETY: Private DispatcherQueue on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };

    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("vista-previa")
        .join("barra");
    fs::create_dir_all(&out_dir)?;

    let gfx = Gfx::new()?;
    let stage = gfx.compositor.CreateContainerVisual()?;
    stage.SetSize(Vector2::new(STAGE_W as f32, STAGE_H as f32))?;

    let bg_img = wallpaper_backdrop(STAGE_W, STAGE_H);
    let bg_brush: CompositionBrush = gfx
        .canvas(STAGE_W, STAGE_H, |canvas| {
            canvas.image(&bg_img, 0.0, 0.0, STAGE_W as f32, STAGE_H as f32, 0.0)
        })?
        .cast()?;
    add_visual(
        &gfx.compositor,
        &stage.Children()?,
        &bg_brush,
        0.0,
        0.0,
        STAGE_W as f32,
        STAGE_H as f32,
    )?;

    let mut bar_scene = BarScene::new(&gfx)?;
    stage.Children()?.InsertAtTop(bar_scene.root())?;

    let camera = Camera::new(&stage, (STAGE_W, STAGE_H))?;
    let apps = sample_apps();
    let album = Arc::new(solid_tile(245, 245, 247, (22, 24, 30)));

    struct Variant {
        name: &'static str,
        scale: u32,
        style: BarStyle,
        background: BarBackground,
        has_music: bool,
        hover_app: Option<usize>,
    }
    let variants = [
        Variant {
            name: "01_escala_100_flotante_cristal.png",
            scale: 100,
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            has_music: false,
            hover_app: None,
        },
        Variant {
            name: "02_escala_125_flotante_cristal.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            has_music: false,
            hover_app: None,
        },
        Variant {
            name: "03_escala_200_flotante_cristal.png",
            scale: 200,
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            has_music: false,
            hover_app: None,
        },
        Variant {
            name: "04_muesca_125_cristal.png",
            scale: 125,
            style: BarStyle::Notch,
            background: BarBackground::Glass,
            has_music: false,
            hover_app: None,
        },
        Variant {
            name: "05_flotante_125_transparente.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Transparent,
            has_music: false,
            hover_app: None,
        },
        Variant {
            name: "06_flotante_125_negro.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            has_music: false,
            hover_app: None,
        },
        Variant {
            name: "07_flotante_125_cristal_con_musica.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            has_music: true,
            hover_app: None,
        },
        Variant {
            name: "08_muesca_100_negro_con_musica.png",
            scale: 100,
            style: BarStyle::Notch,
            background: BarBackground::Black,
            has_music: true,
            hover_app: None,
        },
        Variant {
            name: "09_flotante_125_efecto_dock_146.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            has_music: true,
            hover_app: Some(2),
        },
        Variant {
            name: "10_muesca_125_cristal_con_musica.png",
            scale: 125,
            style: BarStyle::Notch,
            background: BarBackground::Glass,
            has_music: true,
            hover_app: None,
        },
        // The hump with the pointer at either end: the end cap must blend into it.
        Variant {
            name: "11_dock_bulto_primer_icono.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            has_music: false,
            hover_app: Some(0),
        },
        Variant {
            name: "12_dock_bulto_centro.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            has_music: false,
            hover_app: Some(3),
        },
        Variant {
            name: "13_dock_bulto_ultimo_icono.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            has_music: false,
            hover_app: Some(usize::MAX),
        },
    ];

    let dpi = 1.0_f32;
    for v in variants {
        let Variant {
            name,
            scale,
            style,
            background,
            has_music,
            hover_app,
        } = v;
        let spec = BarSpec {
            shape: match style {
                BarStyle::Floating => BarShape::Floating,
                BarStyle::Notch => BarShape::Notch,
            },
            scale_percent: scale,
            magnify_percent: 146,
            magnify_enabled: true,
            screen_width: STAGE_W as f32,
            app_count: apps.len(),
            web_count: 0,
            show_right_zone: true,
            has_music,
            limits_count: 0,
            show_weather: false,
            tray_icon_count: 0,
            ..BarSpec::default()
        };
        let rest = layout_bar(spec, None, 0.0);
        let (ptr_x, hover_str) = if let Some(idx) = hover_app {
            let slot = rest.apps[idx.min(rest.apps.len() - 1)].icon;
            (Some(slot.x + slot.width * 0.5), 1.0)
        } else {
            (None, 0.0)
        };
        let layout = layout_bar(spec, ptr_x, hover_str);
        let state = BarRenderState {
            pointer: None,
            style,
            background,
            apps: if name.starts_with("06") {
                with_progress(&apps)
            } else {
                apps.clone()
            },
            webs: Vec::new(),
            media: has_music.then(|| BarRenderMedia {
                cover: Some(Arc::clone(&album)),
                playing: true,
            }),
            limits: BarLimitsData::default(),
            weather: None,
            extras: Vec::new(),
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 3,
                percent: 85,
            },
            tray_icons: Vec::new(),
            input_language: None,
            battery_percent: None,
            time_text: "0:59".into(),
            date_text: "17/12/2026".into(),
            selected_app: None,
        };

        bar_scene.render(&gfx, &layout, &state, dpi, false)?;
        let x = ((STAGE_W as f32 - layout.window_width * dpi) * 0.5).round();
        let y = (STAGE_H as f32 - layout.window_height * dpi).round();
        bar_scene.root().SetOffset(Vector3::new(x, y, 0.0))?;

        let path = out_dir.join(name);
        camera.capture_to_png(&path)?;
        println!("rendered: {}", path.display());
    }

    // More apps than fit: the «…» button and its panel.
    {
        use crate::bar::tray_popup::{GridContent, TRAY_GAP_ABOVE_BAR, paint_tray_popup};
        let mut many = apps.clone();
        while many.len() < 32 {
            many.push(apps[many.len() % apps.len()].clone());
        }
        let spec = BarSpec {
            scale_percent: 100,
            screen_width: STAGE_W as f32,
            app_count: many.len(),
            ..BarSpec::default()
        };
        let layout = layout_bar(spec, None, 0.0);
        let button = layout.overflow.context("no caben todas")?;
        let state = BarRenderState {
            pointer: None,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            apps: many.clone(),
            webs: Vec::new(),
            media: None,
            limits: BarLimitsData::default(),
            weather: None,
            extras: Vec::new(),
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 2,
                percent: 34,
            },
            tray_icons: Vec::new(),
            input_language: None,
            battery_percent: None,
            time_text: "19:45".into(),
            date_text: "18/12/2026".into(),
            selected_app: None,
        };
        bar_scene.render(&gfx, &layout, &state, dpi, false)?;
        let x = ((STAGE_W as f32 - layout.window_width) * 0.5).round();
        let y = (STAGE_H as f32 - layout.window_height).round();
        bar_scene.root().SetOffset(Vector3::new(x, y, 0.0))?;
        let content = GridContent::Apps {
            apps: many[layout.apps.len()..].to_vec(),
            scale: 1.0,
        };
        let (w, h) = content.size_dip();
        let panel: CompositionBrush = gfx
            .canvas(w.ceil() as u32, h.ceil() as u32, |c| {
                paint_tray_popup(c, &content, Some(1), w, h, BarPosition::Bottom, 1.0, dpi)
            })?
            .cast()?;
        let shelf = gfx.compositor.CreateContainerVisual()?;
        stage.Children()?.InsertAtTop(&shelf)?;
        add_visual(
            &gfx.compositor,
            &shelf.Children()?,
            &panel,
            (x + button.icon.x + button.icon.width * 0.5 - w * 0.5).round(),
            y + layout.pill.y - TRAY_GAP_ABOVE_BAR - h.ceil(),
            w.ceil(),
            h.ceil(),
        )?;
        camera.capture_to_png(&out_dir.join("14_muchas_apps.png"))?;
        stage.Children()?.Remove(&shelf)?;
    }

    // Behavior visual verification shots:
    // reposo, dock con bulto, vista previa 1 y 2 ventanas, menú clic derecho, globo.
    let overlay = gfx.compositor.CreateContainerVisual()?;
    overlay.SetSize(Vector2::new(STAGE_W as f32, STAGE_H as f32))?;
    stage.Children()?.InsertAtTop(&overlay)?;

    let np_spec = BarSpec {
        shape: BarShape::Floating,
        scale_percent: 100,
        magnify_percent: 146,
        magnify_enabled: true,
        screen_width: STAGE_W as f32,
        app_count: apps.len(),
        web_count: 0,
        show_right_zone: true,
        has_music: true,
        limits_count: 0,
        show_weather: false,
        tray_icon_count: 0,
        ..BarSpec::default()
    };
    let rest_layout = layout_bar(np_spec, None, 0.0);
    let base_state = |selected_app: Option<usize>| BarRenderState {
        pointer: None,
        style: BarStyle::Floating,
        background: BarBackground::Black,
        apps: apps.clone(),
        webs: Vec::new(),
        media: Some(BarRenderMedia {
            cover: Some(Arc::clone(&album)),
            playing: true,
        }),
        limits: BarLimitsData::default(),
        weather: None,
        extras: Vec::new(),
        network: Network::Ethernet,
        volume: Volume {
            muted: false,
            level: 2,
            percent: 34,
        },
        tray_icons: Vec::new(),
        input_language: None,
        battery_percent: None,
        time_text: "19:45".into(),
        date_text: "18/12/2026".into(),
        selected_app,
    };

    // 1. Reposo
    overlay.Children()?.RemoveAll()?;
    bar_scene.render(&gfx, &rest_layout, &base_state(None), dpi, false)?;
    let bar_x = ((STAGE_W as f32 - rest_layout.window_width * dpi) * 0.5).round();
    let bar_y = (STAGE_H as f32 - rest_layout.window_height * dpi).round();
    bar_scene
        .root()
        .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
    let p = out_dir.join("np_01_reposo.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 2. Dock con puntero sobre icono (bulto visible)
    let hover_slot = rest_layout.apps[2].icon;
    let hover_layout = layout_bar(np_spec, Some(hover_slot.x + hover_slot.width * 0.5), 1.0);
    bar_scene.render(&gfx, &hover_layout, &base_state(None), dpi, false)?;
    let h_bar_x = ((STAGE_W as f32 - hover_layout.window_width * dpi) * 0.5).round();
    let h_bar_y = (STAGE_H as f32 - hover_layout.window_height * dpi).round();
    bar_scene
        .root()
        .SetOffset(Vector3::new(h_bar_x, h_bar_y, 0.0))?;
    let p = out_dir.join("np_02_dock_bulto.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 3. Vista previa de 1 ventana (dock recogido + recuadro #282829 en el icono)
    bar_scene.render(&gfx, &rest_layout, &base_state(Some(2)), dpi, false)?;
    bar_scene
        .root()
        .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
    let (pw1, ph1) = preview_frame_size_dip(1);
    let cards1 = build_card_specs(
        &[(1, "prueba_barra.txt: Bloc de notas".into(), true, false)],
        None,
    );
    let icon_ref = apps[2].icon.as_deref();
    let p1_brush: CompositionBrush = gfx
        .canvas(pw1 as u32, ph1 as u32, |c| {
            paint_preview_surface(c, &cards1, icon_ref, pw1, ph1, dpi)
        })?
        .cast()?;
    let anchor_x = bar_x + rest_layout.apps[2].icon.x + rest_layout.apps[2].icon.width * 0.5;
    let pill_top = bar_y + rest_layout.pill.y;
    overlay.Children()?.RemoveAll()?;
    add_visual(
        &gfx.compositor,
        &overlay.Children()?,
        &p1_brush,
        anchor_x - pw1 * 0.5,
        pill_top - 11.2 - PREVIEW_GAP_ABOVE_BULGE - ph1,
        pw1,
        ph1,
    )?;
    let p = out_dir.join("np_03_vista_previa_1_ventana.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 4. Vista previa de 2 ventanas en fila (activa #2E2E2F + segunda bajo puntero más clara)
    let (pw2, ph2) = preview_frame_size_dip(2);
    let cards2 = build_card_specs(
        &[
            (1, "Windows PowerShell (activa)".into(), true, false),
            (2, "Símbolo del sistema — proyecto".into(), false, false),
        ],
        Some(1),
    );
    let p2_brush: CompositionBrush = gfx
        .canvas(pw2 as u32, ph2 as u32, |c| {
            paint_preview_surface(c, &cards2, apps[6].icon.as_deref(), pw2, ph2, dpi)
        })?
        .cast()?;
    let anchor2_x = bar_x + rest_layout.apps[6].icon.x + rest_layout.apps[6].icon.width * 0.5;
    bar_scene.render(&gfx, &rest_layout, &base_state(Some(6)), dpi, false)?;
    overlay.Children()?.RemoveAll()?;
    add_visual(
        &gfx.compositor,
        &overlay.Children()?,
        &p2_brush,
        anchor2_x - pw2 * 0.5,
        pill_top - 11.2 - PREVIEW_GAP_ABOVE_BULGE - ph2,
        pw2,
        ph2,
    )?;
    let p = out_dir.join("np_04_vista_previa_2_ventanas.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 5. Menú de clic derecho propio (programa clásico con 2 ventanas), ya nacido
    //    y a mitad de la animación (el bulto de la píldora sube y se convierte en menú).
    bar_scene.render(&gfx, &rest_layout, &base_state(None), dpi, false)?;
    let entries = app_menu_entries(r"C:\Windows\System32\cmd.exe", true, 2);
    let (mw, mh) = menu_size_dip_measured(&gfx, &entries);
    for (progress, file) in [
        (1.0_f32, "np_05_menu_clic_derecho.png"),
        (0.4_f32, "np_05b_menu_naciendo.png"),
    ] {
        let total_h = mh + MENU_GAP_ABOVE_BAR;
        let menu_brush: CompositionBrush = gfx
            .canvas(mw.ceil() as u32, total_h.ceil() as u32, |c| {
                paint_context_menu(
                    c,
                    &entries,
                    Some(0),
                    mw,
                    mh,
                    MENU_GAP_ABOVE_BAR,
                    BarPosition::Bottom,
                    progress,
                    dpi,
                )
            })?
            .cast()?;
        overlay.Children()?.RemoveAll()?;
        add_visual(
            &gfx.compositor,
            &overlay.Children()?,
            &menu_brush,
            anchor_x,
            pill_top - total_h,
            mw.ceil(),
            total_h.ceil(),
        )?;
        let p = out_dir.join(file);
        camera.capture_to_png(&p)?;
        println!("rendered: {}", p.display());
    }

    // 6. Globo de texto propio sobre Red y volumen
    let tip_text = "Ethernet · Volumen 34 %";
    let (tw, th) = measure_tooltip_size(&gfx, tip_text, dpi);
    let tip_brush: CompositionBrush = gfx
        .canvas(tw as u32, th as u32, |c| {
            paint_tooltip(c, tip_text, tw, th, dpi)
        })?
        .cast()?;
    let Some(right) = rest_layout.right else {
        anyhow::bail!("right zone missing");
    };
    let qs = right.quick_settings;
    let qs_cx = bar_x + qs.x + qs.width * 0.5;
    overlay.Children()?.RemoveAll()?;
    add_visual(
        &gfx.compositor,
        &overlay.Children()?,
        &tip_brush,
        qs_cx - tw * 0.5,
        pill_top - TOOLTIP_GAP_ABOVE_BAR - th,
        tw,
        th,
    )?;
    let p = out_dir.join("np_06_globo.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 7. Recuadro al pulsar un icono: dock aumentado y congelado, recuadro #282829
    //    de 40x33,6 DIP centrado en el alto de la píldora.
    overlay.Children()?.RemoveAll()?;
    bar_scene.render(&gfx, &hover_layout, &base_state(Some(2)), dpi, false)?;
    bar_scene
        .root()
        .SetOffset(Vector3::new(h_bar_x, h_bar_y, 0.0))?;
    let p = out_dir.join("np_07_recuadro_al_pulsar.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // Y con el dock recogido (vista previa abierta): el mismo recuadro, sin icono aumentado.
    bar_scene.render(&gfx, &rest_layout, &base_state(Some(2)), dpi, false)?;
    bar_scene
        .root()
        .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
    let p = out_dir.join("np_07b_recuadro_dock_recogido.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // Keep compiler happy with Color import check.
    let _ = Color {
        A: 0,
        R: 0,
        G: 0,
        B: 0,
    };
    Ok(())
}

#[test]
#[ignore = "Genera las capturas de widgets, tarjetas y menú naciendo en vista-previa/barra/"]
fn render_widgets_and_menu_previews() -> Result<()> {
    // SAFETY: Private DispatcherQueue on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };

    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("vista-previa")
        .join("barra");
    fs::create_dir_all(&out_dir)?;

    let stage_w = 1560u32;
    let stage_h = 400u32;
    let dpi = 1.0_f32;

    let gfx = Gfx::new()?;
    let stage = gfx.compositor.CreateContainerVisual()?;
    stage.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;

    let bg_img = wallpaper_backdrop(stage_w, stage_h);
    let bg_brush: CompositionBrush = gfx
        .canvas(stage_w, stage_h, |canvas| {
            canvas.image(&bg_img, 0.0, 0.0, stage_w as f32, stage_h as f32, 0.0)
        })?
        .cast()?;
    add_visual(
        &gfx.compositor,
        &stage.Children()?,
        &bg_brush,
        0.0,
        0.0,
        stage_w as f32,
        stage_h as f32,
    )?;

    let mut bar_scene = BarScene::new(&gfx)?;
    stage.Children()?.InsertAtTop(bar_scene.root())?;
    let overlay = gfx.compositor.CreateContainerVisual()?;
    overlay.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
    stage.Children()?.InsertAtTop(&overlay)?;

    let camera = Camera::new(&stage, (stage_w, stage_h))?;
    let apps = sample_apps();
    let album = Arc::new(solid_tile(245, 130, 88, (255, 217, 138)));
    let webs = vec![BarRenderWeb {
        name: "GitHub".into(),
        url: "https://github.com".into(),
        icon: Some(Arc::new(solid_tile(140, 86, 255, (255, 255, 255)))),
    }];

    let sample_items = vec![
        BarLimitItem {
            provider: Provider::Claude,
            name: "Claude",
            percent_5h: Some(62),
            reset_5h_short: Some("21:40".into()),
            age_label: "hace 1 min".into(),
            card_rows: vec![
                BarLimitRow {
                    label: "5 h".into(),
                    percent: Some(62),
                    reset: Some("hoy 21:40".into()),
                },
                BarLimitRow {
                    label: "7 d".into(),
                    percent: Some(38),
                    reset: Some("lun. 09:00".into()),
                },
            ],
        },
        BarLimitItem {
            provider: Provider::Codex,
            name: "Codex",
            percent_5h: Some(84),
            reset_5h_short: Some("22:15".into()),
            age_label: "ahora".into(),
            card_rows: vec![
                BarLimitRow {
                    label: "5 h".into(),
                    percent: Some(84),
                    reset: Some("hoy 22:15".into()),
                },
                BarLimitRow {
                    label: "7 d".into(),
                    percent: Some(57),
                    reset: Some("sáb. 21:30".into()),
                },
            ],
        },
        BarLimitItem {
            provider: Provider::Antigravity,
            name: "Antigravity",
            percent_5h: Some(97),
            reset_5h_short: Some("20:55".into()),
            age_label: "hace 3 min".into(),
            card_rows: vec![
                BarLimitRow {
                    label: "5 h".into(),
                    percent: Some(97),
                    reset: Some("hoy 20:55".into()),
                },
                BarLimitRow {
                    label: "7 d".into(),
                    percent: Some(71),
                    reset: Some("dom. 12:00".into()),
                },
            ],
        },
    ];
    let sample_limits = BarLimitsData {
        bar_items: sample_items.clone(),
        card_items: sample_items,
    };

    let sample_weather = BarWeatherData {
        forecast: Some(Forecast {
            city: "Sevilla".into(),
            temperature: 9,
            condition: Some(Condition::Cloudy),
            is_day: false,
            days: vec![
                DayForecast {
                    date: "2026-12-19".into(),
                    condition: Some(Condition::Clear),
                    max: 15,
                    min: 6,
                },
                DayForecast {
                    date: "2026-12-20".into(),
                    condition: Some(Condition::Cloudy),
                    max: 14,
                    min: 7,
                },
                DayForecast {
                    date: "2026-12-21".into(),
                    condition: Some(Condition::Rain),
                    max: 11,
                    min: 8,
                },
                DayForecast {
                    date: "2026-12-22".into(),
                    condition: Some(Condition::Cloudy),
                    max: 13,
                    min: 5,
                },
            ],
        }),
        city_configured: true,
        loading: false,
        fahrenheit: false,
    };

    let spec = BarSpec {
        shape: BarShape::Floating,
        scale_percent: 100,
        magnify_percent: 146,
        magnify_enabled: true,
        screen_width: stage_w as f32,
        app_count: apps.len(),
        web_count: webs.len(),
        show_right_zone: true,
        has_music: true,
        limits_count: 3,
        show_weather: true,
        tray_icon_count: 0,
        ..BarSpec::default()
    };
    let layout = layout_bar(spec, None, 0.0);
    let bar_x = ((stage_w as f32 - layout.window_width * dpi) * 0.5).round();
    let bar_y = (stage_h as f32 - layout.window_height * dpi).round();
    let pill_top = bar_y + layout.pill.y;

    let make_state = |bg: BarBackground, limits: BarLimitsData, weather: Option<BarWeatherData>| {
        BarRenderState {
            pointer: None,
            style: BarStyle::Floating,
            background: bg,
            apps: apps.clone(),
            webs: webs.clone(),
            media: Some(BarRenderMedia {
                cover: Some(Arc::clone(&album)),
                playing: true,
            }),
            limits,
            weather,
            extras: Vec::new(),
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 2,
                percent: 50,
            },
            tray_icons: Vec::new(),
            input_language: None,
            battery_percent: None,
            time_text: "19:45".into(),
            date_text: "18/12/2026".into(),
            selected_app: None,
        }
    };

    // 1. Barra con widgets en negro, cristal y transparente.
    for (bg, file) in [
        (BarBackground::Black, "widgets_01_negro.png"),
        (BarBackground::Glass, "widgets_02_cristal.png"),
        (BarBackground::Transparent, "widgets_03_transparente.png"),
    ] {
        overlay.Children()?.RemoveAll()?;
        bar_scene.render(
            &gfx,
            &layout,
            &make_state(bg, sample_limits.clone(), Some(sample_weather.clone())),
            dpi,
            false,
        )?;
        bar_scene
            .root()
            .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
        let p = out_dir.join(file);
        camera.capture_to_png(&p)?;
        println!("rendered: {}", p.display());
    }

    // 2. Sin datos (anillos apagados y "—", tiempo "—").
    let no_data_limits = BarLimitsData {
        bar_items: vec![
            BarLimitItem {
                provider: Provider::Claude,
                name: "Claude",
                percent_5h: None,
                reset_5h_short: None,
                age_label: "Sin datos".into(),
                card_rows: Vec::new(),
            },
            BarLimitItem {
                provider: Provider::Codex,
                name: "Codex",
                percent_5h: None,
                reset_5h_short: None,
                age_label: "Sin datos".into(),
                card_rows: Vec::new(),
            },
            BarLimitItem {
                provider: Provider::Antigravity,
                name: "Antigravity",
                percent_5h: None,
                reset_5h_short: None,
                age_label: "Sin datos".into(),
                card_rows: Vec::new(),
            },
        ],
        card_items: Vec::new(),
    };
    let no_data_weather = BarWeatherData {
        forecast: None,
        city_configured: false,
        loading: false,
        fahrenheit: false,
    };
    overlay.Children()?.RemoveAll()?;
    bar_scene.render(
        &gfx,
        &layout,
        &make_state(BarBackground::Black, no_data_limits, Some(no_data_weather)),
        dpi,
        false,
    )?;
    bar_scene
        .root()
        .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
    let p = out_dir.join("widgets_04_sin_datos.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // Restore bar with full data for card shots.
    bar_scene.render(
        &gfx,
        &layout,
        &make_state(
            BarBackground::Black,
            sample_limits.clone(),
            Some(sample_weather.clone()),
        ),
        dpi,
        false,
    )?;
    bar_scene
        .root()
        .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
    let Some(right) = layout.right else {
        anyhow::bail!("right zone missing");
    };

    // 3. Tarjeta de límites centrada sobre el widget de límites.
    let (lw, lh) = card_size_dip(WidgetCardKind::Limits, &sample_limits);
    let lim_brush: CompositionBrush = gfx
        .canvas(lw.ceil() as u32, lh.ceil() as u32, |c| {
            paint_limits_card(c, &sample_limits, lw, lh, dpi)
        })?
        .cast()?;
    let lim_rect = right.limits_rect.context("limits rect")?;
    let lim_cx = bar_x + lim_rect.x + lim_rect.width * 0.5;
    overlay.Children()?.RemoveAll()?;
    add_visual(
        &gfx.compositor,
        &overlay.Children()?,
        &lim_brush,
        (lim_cx - lw * 0.5).clamp(8.0, stage_w as f32 - lw - 8.0),
        pill_top - CARD_GAP_ABOVE_BAR - lh,
        lw,
        lh,
    )?;
    let p = out_dir.join("widgets_05_tarjeta_limites.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 4. Tarjeta del tiempo centrada sobre el widget del tiempo.
    let (ww, wh) = card_size_dip(WidgetCardKind::Weather, &sample_limits);
    let wx_brush: CompositionBrush = gfx
        .canvas(ww.ceil() as u32, wh.ceil() as u32, |c| {
            paint_weather_card(c, &sample_weather, ww, wh, dpi)
        })?
        .cast()?;
    let wx_rect = right.weather_rect.context("weather rect")?;
    let wx_cx = bar_x + wx_rect.x + wx_rect.width * 0.5;
    overlay.Children()?.RemoveAll()?;
    add_visual(
        &gfx.compositor,
        &overlay.Children()?,
        &wx_brush,
        (wx_cx - ww * 0.5).clamp(8.0, stage_w as f32 - ww - 8.0),
        pill_top - CARD_GAP_ABOVE_BAR - wh,
        ww,
        wh,
    )?;
    let p = out_dir.join("widgets_06_tarjeta_tiempo.png");
    camera.capture_to_png(&p)?;
    println!("rendered: {}", p.display());

    // 5. Cuatro momentos del menú de clic derecho naciendo de la barra (0..200 ms lineales).
    let entries = app_menu_entries(r"C:\Windows\System32\cmd.exe", true, 2);
    let (mw, mh) = menu_size_dip_measured(&gfx, &entries);
    let total_h = mh + MENU_GAP_ABOVE_BAR;
    let menu_x = bar_x + layout.apps[2].icon.x;
    for (progress, file) in [
        (0.15_f32, "menu_naciendo_1_30ms.png"),
        (0.45_f32, "menu_naciendo_2_90ms.png"),
        (0.75_f32, "menu_naciendo_3_150ms.png"),
        (1.00_f32, "menu_naciendo_4_200ms.png"),
    ] {
        let menu_brush: CompositionBrush = gfx
            .canvas(mw.ceil() as u32, total_h.ceil() as u32, |c| {
                paint_context_menu(
                    c,
                    &entries,
                    Some(0),
                    mw,
                    mh,
                    MENU_GAP_ABOVE_BAR,
                    BarPosition::Bottom,
                    progress,
                    dpi,
                )
            })?
            .cast()?;
        overlay.Children()?.RemoveAll()?;
        add_visual(
            &gfx.compositor,
            &overlay.Children()?,
            &menu_brush,
            menu_x,
            pill_top - total_h,
            mw.ceil(),
            total_h.ceil(),
        )?;
        let p = out_dir.join(file);
        camera.capture_to_png(&p)?;
        println!("rendered: {}", p.display());
    }

    Ok(())
}

#[test]
#[ignore = "Dibuja el Inicio con las apps de este PC en PIXEL_ISLA_PREVIEW_OUT"]
fn render_start_previews() -> Result<()> {
    // SAFETY: Private DispatcherQueue on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let out_dir = PathBuf::from(
        std::env::var_os("PIXEL_ISLA_PREVIEW_OUT").context("falta PIXEL_ISLA_PREVIEW_OUT")?,
    );
    fs::create_dir_all(&out_dir)?;
    preview_theme()?;
    let (width, height) = (825u32, 900u32);
    let gfx = Gfx::new()?;
    let stage = gfx.compositor.CreateContainerVisual()?;
    let (w, h) = (width as f32, height as f32);
    stage.SetSize(Vector2::new(w, h))?;
    let camera = Camera::new(&stage, (width, height))?;
    crate::bar::start_menu::paint_samples(|name, scene, zones| {
        let brush: CompositionBrush = gfx
            .canvas(width, height, |canvas| {
                crate::bar::start_menu::paint_start_menu(canvas, scene, zones)
            })?
            .cast()?;
        stage.Children()?.RemoveAll()?;
        add_visual(&gfx.compositor, &stage.Children()?, &brush, 0.0, 0.0, w, h)?;
        camera.capture_to_png(&out_dir.join(format!("{name}.png")))
    })
}

/// Any theme, by its name in the config («rose», «purewhite»...).
fn preview_theme() -> Result<()> {
    if let Ok(name) = std::env::var("PIXEL_ISLA_PREVIEW_THEME") {
        let surface = serde_json::from_value(name.into())?;
        crate::gfx::set_ui_theme(surface, pixel_config::AccentColor::White);
    }
    Ok(())
}

#[test]
#[ignore = "Genera las capturas de tanda B en vista-previa/tanda_b/despues/"]
fn render_tanda_b_previews() -> Result<()> {
    use crate::bar::{
        menu::clock_menu_entries,
        start_menu::{
            EntryKind, START_GAP_ABOVE_BAR, START_H, START_OPEN_MS, START_W, StartEntry,
            StartScene, StartTile, StartView, builtin_settings_catalog, paint_start_menu,
            search_entries,
        },
        tray_popup::{GridContent, TRAY_GAP_ABOVE_BAR, paint_tray_popup},
    };
    use pixel_core::bar::{BASE_BULGE_HEIGHT, MENU_GELATIN_MS, PillBulge};
    use pixel_shell::tray::TrayIcon;

    // SAFETY: Private DispatcherQueue on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };

    let out_dir = std::env::var_os("PIXEL_ISLA_PREVIEW_OUT").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("vista-previa")
                .join("tanda_b")
                .join("despues")
        },
        PathBuf::from,
    );
    fs::create_dir_all(&out_dir)?;
    preview_theme()?;

    let dpi = 1.0_f32;
    let apps = sample_apps();
    let sample_tray = |n: usize| -> Vec<TrayIcon> {
        let palette = [
            (220, 48, 48, "AMD"),
            (52, 132, 232, "Seguridad"),
            (18, 18, 22, "Notch"),
            (66, 178, 92, "Drive"),
            (46, 114, 224, "Bluetooth"),
            (38, 192, 188, "Red"),
            (46, 128, 220, "OneDrive"),
            (28, 44, 68, "Steam"),
            (118, 185, 0, "NVIDIA"),
            (220, 56, 62, "Vanguard"),
            (214, 42, 46, "Riot"),
            (236, 174, 42, "Audio"),
        ];
        (0..n)
            .map(|i| {
                let (r, g, b, name) = palette[i % palette.len()];
                TrayIcon {
                    id: format!("tray_{i}"),
                    exe_path: format!("{name}.exe"),
                    tooltip: name.into(),
                    promoted: i == 0,
                    icon: Some(solid_tile(r, g, b, (245, 245, 248))),
                    click_kind: pixel_shell::tray::TrayClickKind::XamlOrExistingWindow,
                }
            })
            .collect()
    };

    // 1. Short stage (1280×360) for bar + right-click menus + 5-col tray + input lang.
    {
        let stage_w = 1280u32;
        let stage_h = 360u32;
        let gfx = Gfx::new()?;
        let stage = gfx.compositor.CreateContainerVisual()?;
        stage.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
        let bg_img = wallpaper_backdrop(stage_w, stage_h);
        let bg_brush: CompositionBrush = gfx
            .canvas(stage_w, stage_h, |c| {
                c.image(&bg_img, 0.0, 0.0, stage_w as f32, stage_h as f32, 0.0)
            })?
            .cast()?;
        add_visual(
            &gfx.compositor,
            &stage.Children()?,
            &bg_brush,
            0.0,
            0.0,
            stage_w as f32,
            stage_h as f32,
        )?;
        let mut bar_scene = BarScene::new(&gfx)?;
        stage.Children()?.InsertAtTop(bar_scene.root())?;
        let overlay = gfx.compositor.CreateContainerVisual()?;
        overlay.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
        stage.Children()?.InsertAtTop(&overlay)?;
        let camera = Camera::new(&stage, (stage_w, stage_h))?;

        let visible_tray = sample_tray(2);
        let spec = BarSpec {
            shape: BarShape::Floating,
            scale_percent: 100,
            magnify_percent: 146,
            magnify_enabled: true,
            screen_width: stage_w as f32,
            app_count: 4,
            web_count: 0,
            show_right_zone: true,
            has_music: false,
            limits_count: 0,
            show_weather: false,
            tray_icon_count: visible_tray.len(),
            show_input_language: true,
            ..BarSpec::default()
        };
        let rest = layout_bar(spec, None, 0.0);
        let state = BarRenderState {
            pointer: None,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            apps: apps[..4].to_vec(),
            webs: Vec::new(),
            media: None,
            limits: BarLimitsData::default(),
            weather: None,
            extras: Vec::new(),
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 2,
                percent: 24,
            },
            tray_icons: visible_tray,
            input_language: Some("ESP".into()),
            battery_percent: None,
            time_text: "0:28".into(),
            date_text: "21/12/2026".into(),
            selected_app: None,
        };
        let bar_x = ((stage_w as f32 - rest.window_width) * 0.5).round();
        let bar_y = (stage_h as f32 - rest.window_height).round();
        let pill_top = bar_y + rest.pill.y;

        // 1a. Barra con iconos de bandeja visibles e idioma ESP.
        bar_scene.render(&gfx, &rest, &state, dpi, false)?;
        bar_scene
            .root()
            .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;
        camera.capture_to_png(&out_dir.join("B_barra_bandeja_idioma.png"))?;

        // 1b. R1: menú clic derecho de Chrome cerrado (Abrir, Admin, Ubicación, Desanclar)
        //     con la barra hinchándose justo debajo a 30, 60, 120 y 150 ms.
        let mut bulge_layout = rest.clone();
        let chrome_cx = rest.apps[0].icon.x + rest.apps[0].icon.width * 0.5;
        bulge_layout.bulge = Some(PillBulge {
            center_x: chrome_cx,
            height: BASE_BULGE_HEIGHT,
            half_width: 110.0,
        });
        bar_scene.render(&gfx, &bulge_layout, &state, dpi, false)?;
        let chrome_entries =
            app_menu_entries(r"C:\Program Files\Google\Chrome\chrome.exe", true, 0);
        let (mw, mh) = menu_size_dip_measured(&gfx, &chrome_entries);
        let total_h = mh + MENU_GAP_ABOVE_BAR;
        for ms in [30.0_f32, 60.0, 120.0, 150.0] {
            let p = (ms / MENU_GELATIN_MS).clamp(0.0, 1.0);
            let brush: CompositionBrush = gfx
                .canvas(mw.ceil() as u32, total_h.ceil() as u32, |c| {
                    paint_context_menu(
                        c,
                        &chrome_entries,
                        None,
                        mw,
                        mh,
                        MENU_GAP_ABOVE_BAR,
                        BarPosition::Bottom,
                        p,
                        dpi,
                    )
                })?
                .cast()?;
            overlay.Children()?.RemoveAll()?;
            add_visual(
                &gfx.compositor,
                &overlay.Children()?,
                &brush,
                bar_x + chrome_cx - mw * 0.5,
                pill_top - total_h,
                mw.ceil(),
                total_h.ceil(),
            )?;
            camera.capture_to_png(&out_dir.join(format!("menu_app_{}.png", ms as u32)))?;
        }

        // 1c. R5: menú clic derecho en la hora (2 opciones) con bulto debajo.
        let right = rest.right.context("right zone")?;
        let clock_cx = right.clock.x + right.clock.width * 0.5;
        let mut clock_layout = rest.clone();
        clock_layout.bulge = Some(PillBulge {
            center_x: clock_cx,
            height: BASE_BULGE_HEIGHT,
            half_width: 110.0,
        });
        bar_scene.render(&gfx, &clock_layout, &state, dpi, false)?;
        let clk_entries = clock_menu_entries();
        let (cw, ch) = menu_size_dip_measured(&gfx, &clk_entries);
        let clk_total_h = ch + MENU_GAP_ABOVE_BAR;
        let clk_brush: CompositionBrush = gfx
            .canvas(cw.ceil() as u32, clk_total_h.ceil() as u32, |c| {
                paint_context_menu(
                    c,
                    &clk_entries,
                    None,
                    cw,
                    ch,
                    MENU_GAP_ABOVE_BAR,
                    BarPosition::Bottom,
                    1.0,
                    dpi,
                )
            })?
            .cast()?;
        overlay.Children()?.RemoveAll()?;
        add_visual(
            &gfx.compositor,
            &overlay.Children()?,
            &clk_brush,
            bar_x + clock_cx - cw * 0.5,
            pill_top - clk_total_h,
            cw.ceil(),
            clk_total_h.ceil(),
        )?;
        camera.capture_to_png(&out_dir.join("menu_hora_200.png"))?;

        // 1d. Q5: bandeja propia de 5 columnas a 100 ms y 200 ms.
        bar_scene.render(&gfx, &rest, &state, dpi, false)?;
        let hidden_tray = GridContent::Tray(sample_tray(11));
        let (tw, th) = hidden_tray.size_dip();
        let chev_cx = bar_x + right.tray_chevron.x + right.tray_chevron.width * 0.5;
        for (ms, p) in [(100u32, 0.62_f32), (200u32, 1.0_f32)] {
            let t_brush: CompositionBrush = gfx
                .canvas(tw.ceil() as u32, th.ceil() as u32, |c| {
                    paint_tray_popup(
                        c,
                        &hidden_tray,
                        Some(2),
                        tw,
                        th,
                        BarPosition::Bottom,
                        p,
                        dpi,
                    )
                })?
                .cast()?;
            overlay.Children()?.RemoveAll()?;
            add_visual(
                &gfx.compositor,
                &overlay.Children()?,
                &t_brush,
                chev_cx - tw * 0.5,
                pill_top - TRAY_GAP_ABOVE_BAR - th,
                tw.ceil(),
                th.ceil(),
            )?;
            camera.capture_to_png(&out_dir.join(format!("bandeja_{ms}.png")))?;
        }
    }

    // 2. Tall stage (960×840) for OwnStart animation (40/120/200/320 ms) + search «bloc».
    {
        let stage_w = 960u32;
        let stage_h = 840u32;
        let gfx = Gfx::new()?;
        let stage = gfx.compositor.CreateContainerVisual()?;
        stage.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
        let bg_img = wallpaper_backdrop(stage_w, stage_h);
        let bg_brush: CompositionBrush = gfx
            .canvas(stage_w, stage_h, |c| {
                c.image(&bg_img, 0.0, 0.0, stage_w as f32, stage_h as f32, 0.0)
            })?
            .cast()?;
        add_visual(
            &gfx.compositor,
            &stage.Children()?,
            &bg_brush,
            0.0,
            0.0,
            stage_w as f32,
            stage_h as f32,
        )?;
        let mut bar_scene = BarScene::new(&gfx)?;
        stage.Children()?.InsertAtTop(bar_scene.root())?;
        let overlay = gfx.compositor.CreateContainerVisual()?;
        overlay.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
        stage.Children()?.InsertAtTop(&overlay)?;
        let camera = Camera::new(&stage, (stage_w, stage_h))?;

        let spec = BarSpec {
            shape: BarShape::Floating,
            scale_percent: 100,
            magnify_percent: 146,
            magnify_enabled: true,
            screen_width: stage_w as f32,
            app_count: 3,
            web_count: 0,
            show_right_zone: true,
            has_music: false,
            limits_count: 0,
            show_weather: false,
            tray_icon_count: 0,
            ..BarSpec::default()
        };
        let rest = layout_bar(spec, None, 0.0);
        let state = BarRenderState {
            pointer: None,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            apps: apps[..3].to_vec(),
            webs: Vec::new(),
            media: None,
            limits: BarLimitsData::default(),
            weather: None,
            extras: Vec::new(),
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 2,
                percent: 24,
            },
            tray_icons: Vec::new(),
            input_language: None,
            battery_percent: None,
            time_text: "0:28".into(),
            date_text: "21/12/2026".into(),
            selected_app: None,
        };
        let bar_x = ((stage_w as f32 - rest.window_width) * 0.5).round();
        let bar_y = (stage_h as f32 - rest.window_height).round();
        let pill_top = bar_y + rest.pill.y;
        bar_scene.render(&gfx, &rest, &state, dpi, false)?;
        bar_scene
            .root()
            .SetOffset(Vector3::new(bar_x, bar_y, 0.0))?;

        let pinned = [
            StartEntry {
                icon: apps[0].icon.clone(),
                ..StartEntry::new("Google Chrome".into(), "chrome.exe".into(), EntryKind::App)
            },
            StartEntry {
                icon: apps[1].icon.clone(),
                ..StartEntry::new("Notas".into(), "notas.exe".into(), EntryKind::App)
            },
        ];
        let all_apps = vec![
            StartEntry {
                icon: Some(Arc::new(solid_tile(42, 148, 224, (230, 245, 255)))),
                ..StartEntry::new("Bloc de notas".into(), "notepad.exe".into(), EntryKind::App)
            },
            pinned[0].clone(),
            pinned[1].clone(),
        ];
        let files = vec![
            StartEntry::new(
                "block-buffer".into(),
                r"C:\tmp\block-buffer".into(),
                EntryKind::File,
            ),
            StartEntry::new(
                "block.rs".into(),
                r"C:\tmp\block.rs".into(),
                EntryKind::File,
            ),
        ];
        let settings = builtin_settings_catalog();
        let tiles: Vec<StartTile> = pinned.iter().cloned().map(StartTile::App).collect();
        let empty_search = search_entries("", &all_apps, &settings, &files);
        let panel_x = ((stage_w as f32 - START_W) * 0.5).round();
        let panel_y = (pill_top - START_GAP_ABOVE_BAR - START_H).max(8.0);
        let start_anchor_x = (bar_x + rest.start.icon.x + rest.start.icon.width * 0.5) - panel_x;

        for ms in [40.0_f32, 120.0, 200.0, 320.0] {
            let p = (ms / START_OPEN_MS).clamp(0.0, 1.0);
            let mut zones = Vec::new();
            let brush: CompositionBrush = gfx
                .canvas(START_W as u32, START_H as u32, |c| {
                    paint_start_menu(
                        c,
                        &StartScene {
                            view: StartView::Pinned,
                            query: "",
                            tiles: &tiles,
                            all_apps: &all_apps,
                            search: &empty_search,
                            selected_search: 0,
                            scroll: 0.0,
                            username: "usuario",
                            power_open: false,
                            hovered: None,
                            start_pins: &[],
                            bar_pins: &[],
                            menu: None,
                            name_edit: None,
                            caret: false,
                            dragged: None,
                            anchor_dip: start_anchor_x,
                            position: BarPosition::Bottom,
                            panel: (START_W, START_H),
                            progress: p,
                            dpi,
                        },
                        &mut zones,
                    )
                })?
                .cast()?;
            overlay.Children()?.RemoveAll()?;
            add_visual(
                &gfx.compositor,
                &overlay.Children()?,
                &brush,
                panel_x,
                panel_y,
                START_W,
                START_H,
            )?;
            camera.capture_to_png(&out_dir.join(format!("inicio_{}.png", ms as u32)))?;
        }

        // I2: búsqueda «bloc»
        let bloc_search = search_entries("bloc", &all_apps, &settings, &files);
        let mut zones = Vec::new();
        let search_brush: CompositionBrush = gfx
            .canvas(START_W as u32, START_H as u32, |c| {
                paint_start_menu(
                    c,
                    &StartScene {
                        view: StartView::Pinned,
                        query: "bloc",
                        tiles: &tiles,
                        all_apps: &all_apps,
                        search: &bloc_search,
                        selected_search: 0,
                        scroll: 0.0,
                        username: "usuario",
                        power_open: false,
                        hovered: None,
                        start_pins: &[],
                        bar_pins: &[],
                        menu: None,
                        name_edit: None,
                        caret: false,
                        dragged: None,
                        anchor_dip: start_anchor_x,
                        position: BarPosition::Bottom,
                        panel: (START_W, START_H),
                        progress: 1.0,
                        dpi,
                    },
                    &mut zones,
                )
            })?
            .cast()?;
        overlay.Children()?.RemoveAll()?;
        add_visual(
            &gfx.compositor,
            &overlay.Children()?,
            &search_brush,
            panel_x,
            panel_y,
            START_W,
            START_H,
        )?;
        camera.capture_to_png(&out_dir.join("inicio_busca.png"))?;
    }

    Ok(())
}

#[test]
#[ignore = "Genera las capturas de la tanda G en vista-previa/tanda_g/"]
fn render_tanda_g_previews() -> Result<()> {
    use crate::bar::extras::{
        Art, DeviceChip, DeviceGlyph, ExtraFace, ExtraKind, MicState, slot_widths,
    };
    use crate::bar::github::Summary;
    use pixel_core::bar::MAX_EXTRAS;

    // SAFETY: Private DispatcherQueue on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let out_dir = std::env::var_os("PIXEL_ISLA_PREVIEW_OUT").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("vista-previa")
                .join("tanda_g")
        },
        PathBuf::from,
    );
    fs::create_dir_all(&out_dir)?;

    let gfx = Gfx::new()?;
    let stage = gfx.compositor.CreateContainerVisual()?;
    stage.SetSize(Vector2::new(STAGE_W as f32, STAGE_H as f32))?;
    let bg_img = wallpaper_backdrop(STAGE_W, STAGE_H);
    let bg_brush: CompositionBrush = gfx
        .canvas(STAGE_W, STAGE_H, |canvas| {
            canvas.image(&bg_img, 0.0, 0.0, STAGE_W as f32, STAGE_H as f32, 0.0)
        })?
        .cast()?;
    add_visual(
        &gfx.compositor,
        &stage.Children()?,
        &bg_brush,
        0.0,
        0.0,
        STAGE_W as f32,
        STAGE_H as f32,
    )?;
    let mut bar_scene = BarScene::new(&gfx)?;
    stage.Children()?.InsertAtTop(bar_scene.root())?;
    let camera = Camera::new(&stage, (STAGE_W, STAGE_H))?;
    let apps: Vec<_> = sample_apps().into_iter().take(4).collect();
    let album = Arc::new(solid_tile(245, 245, 247, (22, 24, 30)));

    // A synthetic picture for the GIF widget: a colored gradient with a ring.
    let gif_art = {
        let (w, h) = (96u32, 64u32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let (dx, dy) = (x as f32 - 48.0, y as f32 - 32.0);
                let ring = ((dx * dx + dy * dy).sqrt() - 22.0).abs() < 4.0;
                bgra[i..i + 4].copy_from_slice(&if ring {
                    [255, 255, 255, 255]
                } else {
                    [(x * 2) as u8, 120, (255 - y * 3) as u8, 255]
                });
            }
        }
        Art(Arc::new(IconImage {
            width: w,
            height: h,
            bgra,
        }))
    };
    // 12 weeks of made-up activity, 0..=4 per day.
    let github = ExtraFace::Github {
        summary: Some(Summary {
            today: 7,
            streak: 12,
            levels: (0..84u32).map(|i| ((i * 7 + i / 3) % 5) as u8).collect(),
        }),
    };
    let song = |playing| ExtraFace::Song {
        title: "Antes de Perderte".into(),
        artist: "Duki".into(),
        playing,
        progress_pct: Some(42),
        cover: Some(Art(Arc::clone(&album))),
    };
    let timer = |running| ExtraFace::Timer {
        label: "24:53".into(),
        progress_pct: 38,
        running,
        focus: true,
    };
    let devices = ExtraFace::Devices {
        items: vec![
            DeviceChip {
                glyph: DeviceGlyph::Mouse,
                percent: Some(84),
            },
            DeviceChip {
                glyph: DeviceGlyph::Headset,
                percent: Some(15),
            },
            DeviceChip {
                glyph: DeviceGlyph::Gamepad,
                percent: None,
            },
        ],
    };
    let storage = ExtraFace::Storage {
        free: "412 GB".into(),
        used_pct: 61,
    };
    let gif = |paused| ExtraFace::Gif {
        frame: gif_art.clone(),
        aspect: 1.5,
        paused,
    };

    struct Shot {
        name: &'static str,
        scale: u32,
        style: BarStyle,
        background: BarBackground,
        faces: Vec<(ExtraKind, ExtraFace)>,
    }
    let shots = [
        Shot {
            name: "01_temporizador_y_cancion.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            faces: vec![
                (ExtraKind::Timer, timer(true)),
                (ExtraKind::Song, song(true)),
            ],
        },
        Shot {
            name: "02_temporizador_en_pausa_y_cancion_en_pausa.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            faces: vec![
                (ExtraKind::Timer, timer(false)),
                (ExtraKind::Song, song(false)),
            ],
        },
        Shot {
            name: "03_github_y_gif.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            faces: vec![
                (ExtraKind::Github, github.clone()),
                (ExtraKind::Gif, gif(false)),
            ],
        },
        Shot {
            name: "04_gif_pausado_y_baterias.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            faces: vec![
                (ExtraKind::Devices, devices.clone()),
                (ExtraKind::Gif, gif(true)),
            ],
        },
        Shot {
            name: "05_microfono_silenciado_almacenamiento_papelera_llena.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Black,
            faces: vec![
                (
                    ExtraKind::Mic,
                    ExtraFace::Mic {
                        state: MicState::Muted,
                    },
                ),
                (ExtraKind::Storage, storage.clone()),
                (ExtraKind::Trash, ExtraFace::Trash { items: 12 }),
            ],
        },
        Shot {
            name: "06_microfono_en_uso_papelera_vacia_cristal.png",
            scale: 125,
            style: BarStyle::Floating,
            background: BarBackground::Glass,
            faces: vec![
                (
                    ExtraKind::Mic,
                    ExtraFace::Mic {
                        state: MicState::InUse,
                    },
                ),
                (
                    ExtraKind::Storage,
                    ExtraFace::Storage {
                        free: "38 GB".into(),
                        used_pct: 94,
                    },
                ),
                (ExtraKind::Trash, ExtraFace::Trash { items: 0 }),
            ],
        },
        Shot {
            name: "07_muesca_100_baterias_vacias_y_temporizador.png",
            scale: 100,
            style: BarStyle::Notch,
            background: BarBackground::Black,
            faces: vec![
                (ExtraKind::Timer, timer(true)),
                (ExtraKind::Devices, ExtraFace::Devices { items: Vec::new() }),
            ],
        },
    ];

    let dpi = 1.0_f32;
    for shot in shots {
        let mut faces: Vec<Option<ExtraFace>> = vec![None; MAX_EXTRAS];
        for (kind, face) in &shot.faces {
            faces[kind.slot()] = Some(face.clone());
        }
        let has_song = faces[ExtraKind::Song.slot()].is_some();
        let spec = BarSpec {
            shape: match shot.style {
                BarStyle::Floating => BarShape::Floating,
                BarStyle::Notch => BarShape::Notch,
            },
            scale_percent: shot.scale,
            magnify_percent: 146,
            magnify_enabled: true,
            screen_width: STAGE_W as f32,
            app_count: apps.len(),
            show_right_zone: true,
            has_music: !has_song && false,
            extras: slot_widths(&faces),
            ..BarSpec::default()
        };
        let layout = layout_bar(spec, None, 0.0);
        let state = BarRenderState {
            pointer: None,
            style: shot.style,
            background: shot.background,
            apps: apps.clone(),
            webs: Vec::new(),
            media: None,
            limits: BarLimitsData::default(),
            weather: None,
            extras: faces,
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 2,
                percent: 34,
            },
            tray_icons: Vec::new(),
            input_language: None,
            battery_percent: None,
            time_text: "19:45".into(),
            date_text: "21/12/2026".into(),
            selected_app: None,
        };
        bar_scene.render(&gfx, &layout, &state, dpi, false)?;
        let x = ((STAGE_W as f32 - layout.window_width * dpi) * 0.5).round();
        let y = (STAGE_H as f32 - layout.window_height * dpi).round();
        bar_scene.root().SetOffset(Vector3::new(x, y, 0.0))?;
        let path = out_dir.join(shot.name);
        camera.capture_to_png(&path)?;
        println!("rendered: {}", path.display());
    }
    Ok(())
}

/// Barra en el lado izquierdo y en el derecho: reposo, efecto dock, menú, Inicio,
/// bandeja, globo y vista previa, siempre hacia el centro de la pantalla.
#[test]
#[ignore = "Genera las capturas de la tanda I en vista-previa/tanda_i/"]
fn render_tanda_i_previews() -> Result<()> {
    use crate::bar::{
        anchor::PopupAnchor,
        menu::clock_menu_entries,
        start_menu::{
            EntryKind, START_GAP_ABOVE_BAR, START_H, START_W, StartEntry, StartScene, StartTile,
            StartView, builtin_settings_catalog, compute_start_panel_rect, paint_start_menu,
            search_entries,
        },
        tray_popup::{GridContent, TRAY_GAP_ABOVE_BAR, paint_tray_popup},
    };
    use pixel_core::bar::{BASE_BULGE_HEIGHT, PillBulge};
    use pixel_shell::tray::TrayIcon;
    use windows::Win32::Foundation::RECT;

    // SAFETY: Private DispatcherQueue on this test thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let out_dir = std::env::var_os("PIXEL_ISLA_PREVIEW_OUT").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("vista-previa")
                .join("tanda_i")
        },
        PathBuf::from,
    );
    fs::create_dir_all(&out_dir)?;

    let (stage_w, stage_h) = (1180u32, 760u32);
    let dpi = 1.0_f32;
    let gfx = Gfx::new()?;
    let stage = gfx.compositor.CreateContainerVisual()?;
    stage.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
    let bg_img = wallpaper_backdrop(stage_w, stage_h);
    let bg_brush: CompositionBrush = gfx
        .canvas(stage_w, stage_h, |c| {
            c.image(&bg_img, 0.0, 0.0, stage_w as f32, stage_h as f32, 0.0)
        })?
        .cast()?;
    add_visual(
        &gfx.compositor,
        &stage.Children()?,
        &bg_brush,
        0.0,
        0.0,
        stage_w as f32,
        stage_h as f32,
    )?;
    let mut bar_scene = BarScene::new(&gfx)?;
    stage.Children()?.InsertAtTop(bar_scene.root())?;
    let overlay = gfx.compositor.CreateContainerVisual()?;
    overlay.SetSize(Vector2::new(stage_w as f32, stage_h as f32))?;
    stage.Children()?.InsertAtTop(&overlay)?;
    let camera = Camera::new(&stage, (stage_w, stage_h))?;

    let apps: Vec<_> = sample_apps().into_iter().take(4).collect();
    let album = Arc::new(solid_tile(245, 130, 88, (255, 217, 138)));
    let webs: Vec<BarRenderWeb> = Vec::new();
    let limit = |provider, name, pct| BarLimitItem {
        provider,
        name,
        percent_5h: Some(pct),
        reset_5h_short: Some("21:40".into()),
        age_label: "ahora".into(),
        card_rows: vec![BarLimitRow {
            label: "5 h".into(),
            percent: Some(pct),
            reset: Some("hoy 21:40".into()),
        }],
    };
    let items = vec![
        limit(Provider::Claude, "Claude", 62),
        limit(Provider::Codex, "Codex", 84),
    ];
    let limits = BarLimitsData {
        bar_items: items.clone(),
        card_items: items,
    };
    let weather = BarWeatherData {
        forecast: Some(Forecast {
            city: "Sevilla".into(),
            temperature: 9,
            condition: Some(Condition::Cloudy),
            is_day: false,
            days: vec![DayForecast {
                date: "2026-12-21".into(),
                condition: Some(Condition::Rain),
                max: 11,
                min: 8,
            }],
        }),
        city_configured: true,
        loading: false,
        fahrenheit: false,
    };
    let tray: Vec<TrayIcon> = [(220, 48, 48, "AMD"), (52, 132, 232, "Seguridad")]
        .iter()
        .enumerate()
        .map(|(i, &(r, g, b, name))| TrayIcon {
            id: format!("tray_{i}"),
            exe_path: format!("{name}.exe"),
            tooltip: name.into(),
            promoted: i == 0,
            icon: Some(solid_tile(r, g, b, (245, 245, 248))),
            click_kind: pixel_shell::tray::TrayClickKind::XamlOrExistingWindow,
        })
        .collect();
    let hidden_tray: Vec<TrayIcon> = (0..7)
        .map(|i| TrayIcon {
            id: format!("hidden_{i}"),
            exe_path: format!("h{i}.exe"),
            tooltip: "Oculto".into(),
            promoted: false,
            icon: Some(solid_tile(
                40 + i as u8 * 25,
                120,
                200 - i as u8 * 20,
                (240, 240, 244),
            )),
            click_kind: pixel_shell::tray::TrayClickKind::XamlOrExistingWindow,
        })
        .collect();

    let state =
        |style: BarStyle, background: BarBackground, selected: Option<usize>| BarRenderState {
            pointer: None,
            style,
            background,
            apps: apps.clone(),
            webs: webs.clone(),
            media: Some(BarRenderMedia {
                cover: Some(Arc::clone(&album)),
                playing: true,
            }),
            limits: limits.clone(),
            weather: Some(weather.clone()),
            extras: Vec::new(),
            network: Network::Ethernet,
            volume: Volume {
                muted: false,
                level: 2,
                percent: 50,
            },
            tray_icons: tray.clone(),
            input_language: Some("ESP".into()),
            battery_percent: Some(87),
            time_text: "19:45".into(),
            date_text: "21 dic".into(),
            selected_app: selected,
        };
    let spec = |position, style: BarStyle| BarSpec {
        shape: match style {
            BarStyle::Floating => BarShape::Floating,
            BarStyle::Notch => BarShape::Notch,
        },
        scale_percent: 100,
        magnify_percent: 146,
        magnify_enabled: true,
        position,
        screen_width: stage_h as f32,
        app_count: apps.len(),
        web_count: webs.len(),
        show_right_zone: true,
        has_music: true,
        limits_count: 2,
        show_weather: true,
        tray_icon_count: tray.len(),
        show_input_language: true,
        ..BarSpec::default()
    };
    // Window origin on the stage: a column hugs its edge and is centred in height.
    let origin = |layout: &pixel_core::bar::BarLayout| match layout.position {
        BarPosition::Left => (0.0, ((stage_h as f32 - layout.window_height) * 0.5).round()),
        _ => (
            stage_w as f32 - layout.window_width,
            ((stage_h as f32 - layout.window_height) * 0.5).round(),
        ),
    };
    let screen = RECT {
        left: 0,
        top: 0,
        right: stage_w as i32,
        bottom: stage_h as i32,
    };
    let place = |bar_scene: &BarScene, layout: &pixel_core::bar::BarLayout| -> Result<(f32, f32)> {
        let (x, y) = origin(layout);
        bar_scene.root().SetOffset(Vector3::new(x, y, 0.0))?;
        Ok((x, y))
    };
    let anchor_for = |layout: &pixel_core::bar::BarLayout,
                      (ox, oy): (f32, f32),
                      rect: pixel_core::layout::Rect,
                      lift: f32| {
        let along = (oy + rect.y + rect.height * 0.5).round() as i32;
        let edge = match layout.position {
            BarPosition::Left => ox + layout.pill.x + layout.pill.width + lift,
            _ => ox + layout.pill.x - lift,
        }
        .round() as i32;
        PopupAnchor {
            position: layout.position,
            along,
            edge,
        }
    };

    for (position, side) in [
        (BarPosition::Left, "izquierda"),
        (BarPosition::Right, "derecha"),
    ] {
        let n = if position == BarPosition::Left { 0 } else { 1 };
        let at_rest = layout_bar(spec(position, BarStyle::Floating), None, 0.0);

        // 1. Reposo: negro, cristal y transparente, flotante.
        for (i, (bg, tag)) in [
            (BarBackground::Black, "negro"),
            (BarBackground::Glass, "cristal"),
            (BarBackground::Transparent, "transparente"),
        ]
        .into_iter()
        .enumerate()
        {
            overlay.Children()?.RemoveAll()?;
            bar_scene.render(
                &gfx,
                &at_rest,
                &state(BarStyle::Floating, bg, None),
                dpi,
                false,
            )?;
            place(&bar_scene, &at_rest)?;
            let name = format!("I{:02}_{side}_reposo_{tag}.png", 1 + n * 3 + i);
            camera.capture_to_png(&out_dir.join(&name))?;
            println!("rendered: {name}");
        }

        // 2. Efecto dock: el puntero sobre el tercer icono; crece hacia el centro.
        let hover_along = at_rest.apps[2].icon.y + at_rest.apps[2].icon.height * 0.5;
        let docked = layout_bar(spec(position, BarStyle::Floating), Some(hover_along), 1.0);
        overlay.Children()?.RemoveAll()?;
        bar_scene.render(
            &gfx,
            &docked,
            &state(BarStyle::Floating, BarBackground::Black, None),
            dpi,
            false,
        )?;
        let docked_origin = place(&bar_scene, &docked)?;
        camera.capture_to_png(&out_dir.join(format!("I{:02}_{side}_dock.png", 7 + n)))?;

        // 3. Vista previa de ventanas junto al icono (hacia el centro).
        let (pw, ph) = preview_frame_size_dip(2);
        let cards = build_card_specs(
            &[
                (1, "Windows PowerShell (activa)".into(), true, false),
                (2, "Símbolo del sistema — proyecto".into(), false, false),
            ],
            Some(1),
        );
        let preview_brush: CompositionBrush = gfx
            .canvas(pw as u32, ph as u32, |c| {
                paint_preview_surface(c, &cards, apps[2].icon.as_deref(), pw, ph, dpi)
            })?
            .cast()?;
        bar_scene.render(
            &gfx,
            &docked,
            &state(BarStyle::Floating, BarBackground::Black, Some(2)),
            dpi,
            false,
        )?;
        let anchor = anchor_for(
            &docked,
            docked_origin,
            docked.apps[2].icon,
            BASE_BULGE_HEIGHT * docked.metrics.scale,
        );
        let (px, py) = anchor.origin(
            pw.ceil() as i32,
            ph.ceil() as i32,
            (PREVIEW_GAP_ABOVE_BULGE * dpi).round() as i32,
            screen,
        );
        overlay.Children()?.RemoveAll()?;
        add_visual(
            &gfx.compositor,
            &overlay.Children()?,
            &preview_brush,
            px as f32,
            py as f32,
            pw,
            ph,
        )?;
        camera.capture_to_png(&out_dir.join(format!("I{:02}_{side}_vista_previa.png", 9 + n)))?;

        // 4. Menú de clic derecho naciendo junto a la barra (a 90 ms y ya nacido).
        let entries = app_menu_entries(r"C:\Windows\System32\cmd.exe", true, 2);
        let (mw, mh) = menu_size_dip_measured(&gfx, &entries);
        let gap = MENU_GAP_ABOVE_BAR;
        let menu_center = at_rest.apps[2].icon.y + at_rest.apps[2].icon.height * 0.5;
        let mut with_bulge = at_rest.clone();
        with_bulge.set_bulge(Some(PillBulge {
            center_x: menu_center,
            height: BASE_BULGE_HEIGHT * at_rest.metrics.scale,
            half_width: 110.0 * at_rest.metrics.scale,
        }));
        bar_scene.render(
            &gfx,
            &with_bulge,
            &state(BarStyle::Floating, BarBackground::Black, None),
            dpi,
            false,
        )?;
        let bar_origin = place(&bar_scene, &with_bulge)?;
        let menu_y = (bar_origin.1 + menu_center - mh * 0.5).round();
        for (progress, tag) in [(0.45_f32, "naciendo"), (1.0, "abierto")] {
            let canvas_w = mw + gap;
            let brush: CompositionBrush = gfx
                .canvas(canvas_w.ceil() as u32, mh.ceil() as u32, |c| {
                    paint_context_menu(c, &entries, Some(0), mw, mh, gap, position, progress, dpi)
                })?
                .cast()?;
            let menu_x = if position == BarPosition::Left {
                bar_origin.0 + at_rest.pill.x + at_rest.pill.width
            } else {
                bar_origin.0 + at_rest.pill.x - canvas_w
            };
            overlay.Children()?.RemoveAll()?;
            add_visual(
                &gfx.compositor,
                &overlay.Children()?,
                &brush,
                menu_x.round(),
                menu_y,
                canvas_w.ceil(),
                mh.ceil(),
            )?;
            camera.capture_to_png(&out_dir.join(format!(
                "I{:02}_{side}_menu_{tag}.png",
                11 + n * 2 + usize::from(progress >= 1.0)
            )))?;
        }

        // 5. Inicio propio junto a la barra: naciendo y abierto.
        bar_scene.render(
            &gfx,
            &at_rest,
            &state(BarStyle::Floating, BarBackground::Black, None),
            dpi,
            false,
        )?;
        let bar_origin = place(&bar_scene, &at_rest)?;
        let start_center = (
            (bar_origin.0 + at_rest.start.icon.x + at_rest.start.icon.width * 0.5).round() as i32,
            (bar_origin.1 + at_rest.start.icon.y + at_rest.start.icon.height * 0.5).round() as i32,
        );
        let edge_px = match position {
            BarPosition::Left => {
                (bar_origin.0 + at_rest.pill.x + at_rest.pill.width).round() as i32
            }
            _ => (bar_origin.0 + at_rest.pill.x).round() as i32,
        };
        let (sx, sy, sw, sh) =
            compute_start_panel_rect(position, start_center, edge_px, screen, dpi);
        let pinned = vec![StartEntry {
            icon: apps[0].icon.clone(),
            ..StartEntry::new("Chrome".into(), "chrome.exe".into(), EntryKind::App)
        }];
        let all_apps = pinned.clone();
        let settings = builtin_settings_catalog();
        let tiles: Vec<StartTile> = pinned.iter().cloned().map(StartTile::App).collect();
        let empty = search_entries("", &all_apps, &settings, &[]);
        let anchor_along = ((start_center.1 - sy) as f32 / dpi).clamp(40.0, (sh - 40.0).max(40.0));
        for (progress, tag) in [(0.25_f32, "naciendo"), (1.0, "abierto")] {
            let mut zones = Vec::new();
            let brush: CompositionBrush = gfx
                .canvas(sw.ceil() as u32, sh.ceil() as u32, |c| {
                    paint_start_menu(
                        c,
                        &StartScene {
                            view: StartView::Pinned,
                            query: "",
                            tiles: &tiles,
                            all_apps: &all_apps,
                            search: &empty,
                            selected_search: 0,
                            scroll: 0.0,
                            username: "usuario",
                            power_open: false,
                            hovered: None,
                            start_pins: &[],
                            bar_pins: &[],
                            menu: None,
                            name_edit: None,
                            caret: false,
                            dragged: None,
                            anchor_dip: anchor_along,
                            position,
                            panel: (sw, sh),
                            progress,
                            dpi,
                        },
                        &mut zones,
                    )
                })?
                .cast()?;
            overlay.Children()?.RemoveAll()?;
            add_visual(
                &gfx.compositor,
                &overlay.Children()?,
                &brush,
                sx as f32,
                sy as f32,
                sw.ceil(),
                sh.ceil(),
            )?;
            camera.capture_to_png(&out_dir.join(format!(
                "I{:02}_{side}_inicio_{tag}.png",
                15 + n * 2 + usize::from(progress >= 1.0)
            )))?;
        }
        let _ = (START_W, START_H, START_GAP_ABOVE_BAR);

        // 6. Globo del reloj, bandeja oculta y tarjeta del tiempo.
        let right = at_rest.right.context("zona derecha")?;
        let tip = "lunes, 21 de diciembre de 2026";
        let (tw, th) = measure_tooltip_size(&gfx, tip, dpi);
        let tip_brush: CompositionBrush = gfx
            .canvas(tw as u32, th as u32, |c| paint_tooltip(c, tip, tw, th, dpi))?
            .cast()?;
        let (tx, ty) = anchor_for(&at_rest, bar_origin, right.clock, 0.0).origin(
            tw as i32,
            th as i32,
            (TOOLTIP_GAP_ABOVE_BAR * dpi).round() as i32,
            screen,
        );
        let hidden_tray = GridContent::Tray(hidden_tray.clone());
        let (gw, gh) = hidden_tray.size_dip();
        let tray_brush: CompositionBrush = gfx
            .canvas(gw.ceil() as u32, gh.ceil() as u32, |c| {
                paint_tray_popup(c, &hidden_tray, Some(2), gw, gh, position, 1.0, dpi)
            })?
            .cast()?;
        let (gx, gy) = anchor_for(&at_rest, bar_origin, right.tray_chevron, 0.0).origin(
            gw.ceil() as i32,
            gh.ceil() as i32,
            (TRAY_GAP_ABOVE_BAR * dpi).round() as i32,
            screen,
        );
        let (ww, wh) = card_size_dip(WidgetCardKind::Weather, &limits);
        let card_brush: CompositionBrush = gfx
            .canvas(ww.ceil() as u32, wh.ceil() as u32, |c| {
                paint_weather_card(c, &weather, ww, wh, dpi)
            })?
            .cast()?;
        let weather_rect = right.weather_rect.context("tiempo")?;
        let (wx, wy) = anchor_for(&at_rest, bar_origin, weather_rect, 0.0).origin(
            ww.ceil() as i32,
            wh.ceil() as i32,
            (CARD_GAP_ABOVE_BAR * dpi).round() as i32,
            screen,
        );
        overlay.Children()?.RemoveAll()?;
        for (brush, x, y, w, h) in [
            (&tip_brush, tx, ty, tw, th),
            (&card_brush, wx, wy, ww.ceil(), wh.ceil()),
        ] {
            add_visual(
                &gfx.compositor,
                &overlay.Children()?,
                brush,
                x as f32,
                y as f32,
                w,
                h,
            )?;
        }
        camera.capture_to_png(&out_dir.join(format!("I{:02}_{side}_globos.png", 19 + n)))?;
        overlay.Children()?.RemoveAll()?;
        add_visual(
            &gfx.compositor,
            &overlay.Children()?,
            &tray_brush,
            gx as f32,
            gy as f32,
            gw.ceil(),
            gh.ceil(),
        )?;
        camera.capture_to_png(&out_dir.join(format!("I{:02}_{side}_bandeja.png", 21 + n)))?;

        // 7. Muesca de cristal pegada al borde.
        let notch = layout_bar(spec(position, BarStyle::Notch), None, 0.0);
        overlay.Children()?.RemoveAll()?;
        bar_scene.render(
            &gfx,
            &notch,
            &state(BarStyle::Notch, BarBackground::Black, None),
            dpi,
            false,
        )?;
        place(&bar_scene, &notch)?;
        camera.capture_to_png(&out_dir.join(format!("I{:02}_{side}_muesca.png", 23 + n)))?;
        let _ = clock_menu_entries;
    }
    Ok(())
}
