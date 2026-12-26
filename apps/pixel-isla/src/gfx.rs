//! Graphics device connecting the Windows compositor to Direct2D, allowing
//! surfaces and text to be drawn for the island and the bottom bar.

#[path = "gfx/backdrop.rs"]
mod backdrop;
#[path = "gfx/christmas.rs"]
mod christmas;
#[path = "gfx/island.rs"]
mod island;
pub mod line_icons;
#[path = "gfx/metal.rs"]
mod metal;
pub(crate) use christmas::{LIGHTS, TWINKLE_MS, glow, is_christmas, twinkle};
pub(crate) use island::{Canvas, TextStyle, add_visual, glyph};
pub(crate) use metal::{
    METAL_FRAME_MS, metal_flows, metal_frame, metal_picture, picture_color, set_metal_still,
};
use metal::{elapsed_ms, metal_still};

use anyhow::{Context, Result};
use pixel_shell::icons::IconImage;
use windows::{
    Foundation::Size,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    UI::Composition::{
        CompositionDrawingSurface, CompositionGraphicsDevice, CompositionSurfaceBrush, Compositor,
    },
    Win32::{
        Foundation::{HMODULE, POINT},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE,
                D2D1CreateDevice, ID2D1Device, ID2D1DeviceContext,
            },
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_SINGLETHREADED,
                D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
                DWRITE_TEXT_ALIGNMENT_TRAILING, DWriteCreateFactory, IDWriteFactory,
                IDWriteFactory5, IDWriteFontCollection, IDWriteTextFormat,
            },
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
        },
        System::WinRT::Composition::{ICompositionDrawingSurfaceInterop, ICompositorInterop},
    },
    core::{Interface, w},
};
use windows_numerics::Matrix3x2;

/// Use the first letter, not the app language: media and window titles may
/// use another script. Skip punctuation, numbers and bidi isolation marks.
fn text_reads_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

fn set_text_direction(format: &IDWriteTextFormat, text: &str) -> Result<()> {
    if text_reads_rtl(text) {
        // SAFETY: The format is live and belongs to the current drawing thread.
        unsafe {
            format.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
            // The brush is cropped to the measured text width. Keep the text
            // at physical x=0 instead of the far end of its 4096px layout box.
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
    }
    Ok(())
}

const TRANSPARENT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

/// Shared font glyphs for Wi-Fi signal strength.
pub(crate) mod network_glyph {
    pub const WIFI: [char; 4] = ['\u{E872}', '\u{E873}', '\u{E874}', '\u{E701}'];
}

const EMBEDDED_FONTS: [&[u8]; 7] = [
    include_bytes!("../../../assets/fonts/Geist.ttf"),
    include_bytes!("../../../assets/fonts/GeistMono.ttf"),
    include_bytes!("../../../assets/fonts/Inter.ttf"),
    include_bytes!("../../../assets/fonts/Roboto.ttf"),
    include_bytes!("../../../assets/fonts/NotoSans.ttf"),
    include_bytes!("../../../assets/fonts/Manrope.ttf"),
    include_bytes!("../../../assets/fonts/Nunito.ttf"),
];

fn load_embedded_fonts(dwrite: &IDWriteFactory) -> Option<IDWriteFontCollection> {
    // SAFETY: `EMBEDDED_FONTS` slices are `'static` (in binary rodata), so
    // `CreateInMemoryFontFileReference` pointers remain valid for the process lifetime.
    unsafe {
        let factory5: IDWriteFactory5 = dwrite.cast().ok()?;
        let loader = factory5.CreateInMemoryFontFileLoader().ok()?;
        let _ = dwrite.RegisterFontFileLoader(&loader);
        let builder = factory5.CreateFontSetBuilder().ok()?;
        for bytes in EMBEDDED_FONTS {
            if let Ok(file) = loader.CreateInMemoryFontFileReference(
                dwrite,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                None,
            ) {
                let _ = builder.AddFontFile(&file);
            }
        }
        let font_set = builder.CreateFontSet().ok()?;
        let collection1 = factory5.CreateFontCollectionFromFontSet(&font_set).ok()?;
        collection1.cast::<IDWriteFontCollection>().ok()
    }
}

#[derive(Clone)]
pub struct Gfx {
    pub compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    d3d: ID3D11Device,
    // Surfaces depend on this device, so it must outlive them.
    _d2d: ID2D1Device,
    dwrite: IDWriteFactory,
    custom_fonts: Option<IDWriteFontCollection>,
    on_error: Option<fn(&anyhow::Error)>,
}

impl Gfx {
    #[cfg(test)]
    pub fn new() -> Result<Self> {
        Self::new_with_mode(true)
    }

    pub fn new_with_mode(software_rendering: bool) -> Result<Self> {
        let compositor = Compositor::new()?;
        // SAFETY: D3D writes only to the initialized output slot; the returned
        // device is immediately wrapped in an owned COM interface.
        let (d3d, d2d, graphics) = unsafe {
            let mut d3d = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED;
            let created_hw = if !software_rendering {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut d3d),
                    None,
                    None,
                )
                .is_ok()
                    && d3d.is_some()
            } else {
                false
            };
            if !created_hw {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut d3d),
                    None,
                    None,
                )?;
            }
            let d3d = d3d.context("Direct3D no devolvió un dispositivo")?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let d2d = D2D1CreateDevice(&dxgi, None)?;
            let graphics = compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(&d2d)?;
            (d3d, d2d, graphics)
        };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let custom_fonts = load_embedded_fonts(&dwrite);
        Ok(Self {
            compositor,
            graphics,
            d3d,
            _d2d: d2d,
            dwrite,
            custom_fonts,
            on_error: None,
        })
    }

    pub fn with_error_handler(mut self, handler: fn(&anyhow::Error)) -> Self {
        self.on_error = Some(handler);
        self
    }

    /// A read-only query on the UI thread, reusing the watchdog's existing
    /// heartbeat. Detects lost devices even when nothing needs to redraw.
    pub fn check_device(&self) -> Result<()> {
        // SAFETY: The owned device is queried only on its creation thread.
        unsafe { self.d3d.GetDeviceRemovedReason()? };
        Ok(())
    }

    /// Returns the Direct2D factory backing this graphics device, used to build
    /// exact path geometries for DirectComposition clips.
    pub(crate) fn d2d_factory(&self) -> Result<windows::Win32::Graphics::Direct2D::ID2D1Factory> {
        // SAFETY: `_d2d` is live for the lifetime of `self`.
        unsafe { Ok(self._d2d.GetFactory()?) }
    }

    /// Creates a `width` × `height` pixel surface, draws on it, and returns it
    /// as a brush for a visual.
    fn draw(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&ID2D1DeviceContext) -> Result<()>,
    ) -> Result<CompositionSurfaceBrush> {
        let surface = self.draw_surface(width, height, paint)?;
        Ok(self.compositor.CreateSurfaceBrushWithSurface(&surface)?)
    }

    fn draw_surface(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&ID2D1DeviceContext) -> Result<()>,
    ) -> Result<CompositionDrawingSurface> {
        self.try_draw_surface(width, height, paint)
            .inspect_err(|error| {
                if let Some(handler) = self.on_error {
                    handler(error);
                }
            })
    }

    fn try_draw_surface(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&ID2D1DeviceContext) -> Result<()>,
    ) -> Result<CompositionDrawingSurface> {
        let surface = self.graphics.CreateDrawingSurface(
            Size {
                Width: width as f32,
                Height: height as f32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;

        // SAFETY: BeginDraw and EndDraw are paired, and `offset` lives through the call.
        unsafe {
            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            // The surface may be part of an atlas, so draw at the specified offset.
            dc.SetDpi(96.0, 96.0);
            dc.SetTransform(&Matrix3x2::translation(offset.x as f32, offset.y as f32));
            dc.Clear(Some(&TRANSPARENT));
            let painted = paint(&dc);
            interop.EndDraw()?;
            painted?;
        }
        Ok(surface)
    }

    /// Allocates a reusable drawing surface and its associated surface brush.
    pub(crate) fn create_drawing_surface(
        &self,
        width: u32,
        height: u32,
    ) -> Result<(CompositionDrawingSurface, CompositionSurfaceBrush)> {
        let surface = self.graphics.CreateDrawingSurface(
            Size {
                Width: width.max(1) as f32,
                Height: height.max(1) as f32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface)?;
        Ok((surface, brush))
    }

    /// Redraws an existing drawing surface in place without reallocating it.
    pub(crate) fn redraw_surface(
        &self,
        surface: &CompositionDrawingSurface,
        paint: impl FnOnce(&ID2D1DeviceContext) -> Result<()>,
    ) -> Result<()> {
        self.try_redraw_surface(surface, paint)
            .inspect_err(|error| {
                if let Some(handler) = self.on_error {
                    handler(error);
                }
            })
    }

    fn try_redraw_surface(
        &self,
        surface: &CompositionDrawingSurface,
        paint: impl FnOnce(&ID2D1DeviceContext) -> Result<()>,
    ) -> Result<()> {
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        // SAFETY: BeginDraw and EndDraw are paired, and `offset` lives through the call.
        unsafe {
            let mut offset = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            dc.SetDpi(96.0, 96.0);
            dc.SetTransform(&Matrix3x2::translation(offset.x as f32, offset.y as f32));
            dc.Clear(Some(&TRANSPARENT));
            let painted = paint(&dc);
            interop.EndDraw()?;
            painted?;
        }
        Ok(())
    }
}

/// Draws `image` stretched over `dest`.
fn draw_image_in(
    dc: &ID2D1DeviceContext,
    image: &IconImage,
    dest: D2D_RECT_F,
    interpolation: D2D1_INTERPOLATION_MODE,
) -> Result<()> {
    let properties = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    };
    // SAFETY: `image.bgra` contains `width * height * 4` bytes and the stride is `width * 4`.
    unsafe {
        let bitmap = dc.CreateBitmap(
            D2D_SIZE_U {
                width: image.width,
                height: image.height,
            },
            Some(image.bgra.as_ptr().cast()),
            image.width * 4,
            &properties,
        )?;
        dc.DrawBitmap(&bitmap, Some(&dest), 1.0, interpolation, None, None);
    }
    Ok(())
}

/// The interface font: user's chosen font if installed, falling back to
/// Segoe UI Variable on Windows 11 or Segoe UI on Windows 10.
static UI_FONT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(crate) fn set_ui_font(font: pixel_config::FontFamily) {
    let code = match font {
        pixel_config::FontFamily::Geist => 0,
        pixel_config::FontFamily::Inter => 1,
        pixel_config::FontFamily::Roboto => 2,
        pixel_config::FontFamily::NotoSans => 3,
        pixel_config::FontFamily::Manrope => 4,
        pixel_config::FontFamily::Nunito => 5,
    };
    UI_FONT.store(code, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn ui_font_family() -> pixel_config::FontFamily {
    match UI_FONT.load(std::sync::atomic::Ordering::Relaxed) {
        1 => pixel_config::FontFamily::Inter,
        2 => pixel_config::FontFamily::Roboto,
        3 => pixel_config::FontFamily::NotoSans,
        4 => pixel_config::FontFamily::Manrope,
        5 => pixel_config::FontFamily::Nunito,
        _ => pixel_config::FontFamily::Geist,
    }
}

static UI_SURFACE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static UI_ACCENT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static UI_HIGHER_CONTRAST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static UI_TEXT_SIZE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub(crate) fn set_ui_accessibility(higher_contrast: bool, text_size: i32) {
    UI_HIGHER_CONTRAST.store(higher_contrast, std::sync::atomic::Ordering::Relaxed);
    UI_TEXT_SIZE.store(text_size.clamp(-2, 4), std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn ui_higher_contrast() -> bool {
    UI_HIGHER_CONTRAST.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn ui_text_scale() -> f32 {
    pixel_core::island::theme::text_size_scale(
        UI_TEXT_SIZE.load(std::sync::atomic::Ordering::Relaxed),
    )
}

pub(crate) fn ui_text() -> windows::UI::Color {
    ui_text_alpha(255)
}

pub(crate) fn ui_text_alpha(alpha: u8) -> windows::UI::Color {
    let [r, g, b] =
        pixel_core::island::theme::effective_text_rgb(ui_surface(), ui_higher_contrast());
    let a = if ui_higher_contrast() {
        alpha.saturating_add((255u8.saturating_sub(alpha)) / 2)
    } else {
        alpha
    };
    windows::UI::Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

pub(crate) fn ui_secondary() -> windows::UI::Color {
    ui_secondary_alpha(255)
}

pub(crate) fn ui_secondary_alpha(alpha: u8) -> windows::UI::Color {
    let [r, g, b] =
        pixel_core::island::theme::effective_secondary_rgb(ui_surface(), ui_higher_contrast());
    windows::UI::Color {
        A: alpha,
        R: r,
        G: g,
        B: b,
    }
}

/// A grey of the bar's panels, drawn for the black theme, in the chosen one.
pub(crate) fn themed(color: windows::UI::Color) -> windows::UI::Color {
    let [r, g, b] = pixel_core::island::theme::themed_grey(
        ui_surface(),
        ui_higher_contrast(),
        [color.R, color.G, color.B],
    );
    windows::UI::Color {
        A: color.A,
        R: r,
        G: g,
        B: b,
    }
}

pub(crate) fn ui_tile_bg() -> windows::UI::Color {
    let [r, g, b, a] = pixel_core::island::theme::tile_bg_rgba(ui_surface(), ui_higher_contrast());
    windows::UI::Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

pub(crate) fn ui_tile_border() -> windows::UI::Color {
    let [r, g, b, a] =
        pixel_core::island::theme::tile_border_rgba(ui_surface(), ui_higher_contrast());
    windows::UI::Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

pub(crate) fn set_ui_theme(surface: pixel_config::SurfaceTheme, accent: pixel_config::AccentColor) {
    let s = match surface {
        pixel_config::SurfaceTheme::Black => 0,
        pixel_config::SurfaceTheme::PureBlack => 1,
        pixel_config::SurfaceTheme::PureWhite => 2,
        pixel_config::SurfaceTheme::Graphite => 3,
        pixel_config::SurfaceTheme::Glass => 4,
        pixel_config::SurfaceTheme::Acrylic => 5,
        pixel_config::SurfaceTheme::Chroma => 6,
        pixel_config::SurfaceTheme::ChromaBlack => 7,
        pixel_config::SurfaceTheme::Rose => 8,
        pixel_config::SurfaceTheme::Lavender => 9,
        pixel_config::SurfaceTheme::Peach => 10,
        pixel_config::SurfaceTheme::Sakura => 11,
        pixel_config::SurfaceTheme::CandyGlass => 12,
        pixel_config::SurfaceTheme::Christmas => 13,
    };
    let a = match accent {
        pixel_config::AccentColor::White => 0,
        pixel_config::AccentColor::WinBlue => 1,
        pixel_config::AccentColor::Blue => 2,
        pixel_config::AccentColor::Violet => 3,
        pixel_config::AccentColor::Crimson => 4,
        pixel_config::AccentColor::Orange => 5,
        pixel_config::AccentColor::Green => 6,
        pixel_config::AccentColor::Cyan => 7,
        pixel_config::AccentColor::Pink => 8,
        pixel_config::AccentColor::Lavender => 9,
        pixel_config::AccentColor::Peach => 10,
        pixel_config::AccentColor::LightPink => 11,
        pixel_config::AccentColor::Red => 12,
    };
    UI_SURFACE.store(s, std::sync::atomic::Ordering::Relaxed);
    UI_ACCENT.store(a, std::sync::atomic::Ordering::Relaxed);
}

/// Surface, accent, contrast, text size and font.
pub(crate) type Look = (u8, u8, bool, i32, u8);

/// Everything that changes how a text is drawn: what keeps a drawing compares it.
pub(crate) fn ui_look() -> Look {
    use std::sync::atomic::Ordering::Relaxed;
    (
        UI_SURFACE.load(Relaxed),
        UI_ACCENT.load(Relaxed),
        UI_HIGHER_CONTRAST.load(Relaxed),
        UI_TEXT_SIZE.load(Relaxed),
        UI_FONT.load(Relaxed),
    )
}

/// The colour of the island itself: what goes on something light.
pub(crate) fn ui_surface_body() -> windows::UI::Color {
    let [r, g, b] = pixel_core::island::theme::surface_palette(ui_surface()).body;
    windows::UI::Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

pub(crate) fn ui_surface() -> pixel_config::SurfaceTheme {
    match UI_SURFACE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => pixel_config::SurfaceTheme::PureBlack,
        2 => pixel_config::SurfaceTheme::PureWhite,
        3 => pixel_config::SurfaceTheme::Graphite,
        4 => pixel_config::SurfaceTheme::Glass,
        5 => pixel_config::SurfaceTheme::Acrylic,
        6 => pixel_config::SurfaceTheme::Chroma,
        7 => pixel_config::SurfaceTheme::ChromaBlack,
        8 => pixel_config::SurfaceTheme::Rose,
        9 => pixel_config::SurfaceTheme::Lavender,
        10 => pixel_config::SurfaceTheme::Peach,
        11 => pixel_config::SurfaceTheme::Sakura,
        12 => pixel_config::SurfaceTheme::CandyGlass,
        13 => pixel_config::SurfaceTheme::Christmas,
        _ => pixel_config::SurfaceTheme::Black,
    }
}

pub(crate) fn ui_accent_color() -> windows::UI::Color {
    let accent = match UI_ACCENT.load(std::sync::atomic::Ordering::Relaxed) {
        1 => pixel_config::AccentColor::WinBlue,
        2 => pixel_config::AccentColor::Blue,
        3 => pixel_config::AccentColor::Violet,
        4 => pixel_config::AccentColor::Crimson,
        5 => pixel_config::AccentColor::Orange,
        6 => pixel_config::AccentColor::Green,
        7 => pixel_config::AccentColor::Cyan,
        8 => pixel_config::AccentColor::Pink,
        9 => pixel_config::AccentColor::Lavender,
        10 => pixel_config::AccentColor::Peach,
        11 => pixel_config::AccentColor::LightPink,
        12 => pixel_config::AccentColor::Red,
        _ => pixel_config::AccentColor::White,
    };
    let [r, g, b] = pixel_core::island::theme::effective_accent_rgb(ui_surface(), accent);
    windows::UI::Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

fn text_font() -> windows::core::PCWSTR {
    if pixel_shell::system::is_windows_11() {
        w!("Segoe UI Variable Text")
    } else {
        w!("Segoe UI")
    }
}

/// The system icon font: Segoe Fluent Icons on Windows 11, Segoe MDL2 Assets on Windows 10.
fn icon_font() -> windows::core::PCWSTR {
    if pixel_shell::system::is_windows_11() {
        w!("Segoe Fluent Icons")
    } else {
        w!("Segoe MDL2 Assets")
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows::Win32::{
        Foundation::D2DERR_RECREATE_TARGET,
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    };

    #[test]
    fn labels_follow_the_first_letter_instead_of_the_ui_locale() {
        for text in [
            "العربية",
            "(فارغ)",
            "65% مستخدم",
            "\u{2067}جارٍ التحديث…\u{2069}",
        ] {
            assert!(text_reads_rtl(text), "{text}");
        }
        for text in [
            "Pixel Isla",
            "Claude Code (العربية)",
            "简体中文",
            "हिन्दी",
            "বাংলা",
            "65%",
            "",
        ] {
            assert!(!text_reads_rtl(text), "{text}");
        }
    }

    #[test]
    fn drawing_error_reaches_observer_and_balances_begin_end_draw() -> Result<()> {
        static ERRORS: AtomicUsize = AtomicUsize::new(0);
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?.with_error_handler(|_| {
            ERRORS.fetch_add(1, Ordering::Relaxed);
        });
        gfx.check_device()?;
        // Synthetic loss at the drawing boundary; the real software device
        // remains usable, allowing us to verify EndDraw ran despite the error.
        let failed = gfx.draw_surface(2, 2, |_| {
            Err(windows::core::Error::from_hresult(D2DERR_RECREATE_TARGET).into())
        });
        assert!(failed.is_err());
        assert_eq!(ERRORS.load(Ordering::Relaxed), 1);
        gfx.draw_surface(2, 2, |_| Ok(()))?;
        gfx.check_device()?;
        Ok(())
    }
}
