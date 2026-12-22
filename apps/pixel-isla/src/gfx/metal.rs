//! Liquid metal of the Chroma themes on the canvases of the bar and its panels.

use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use pixel_core::island::{
    metal::{self, Metal},
    theme::surface_palette,
};
use pixel_shell::icons::IconImage;
use windows::{
    UI::Color,
    Win32::Graphics::{
        Direct2D::{
            Common::{
                D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_ATOP,
                D2D1_PIXEL_FORMAT,
            },
            D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
};
use windows_numerics::Vector2;

use super::{Canvas, ui_surface};

/// Milliseconds between two pictures of the moving metal.
pub(crate) const METAL_FRAME_MS: u32 = 50;

static STILL: AtomicBool = AtomicBool::new(false);

/// Stops the metal where it is (reduced motion).
pub(crate) fn set_metal_still(still: bool) {
    STILL.store(still, Ordering::Relaxed);
}

pub(super) fn metal_still() -> bool {
    STILL.load(Ordering::Relaxed)
}

/// Milliseconds since something asked for them for the first time.
pub(super) fn elapsed_ms() -> u32 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

/// Whether the chosen theme is one that flows on its own.
pub(crate) fn metal_flows() -> bool {
    surface_palette(ui_surface()).is_chroma && !metal_still()
}

/// Number of the picture due now: what caches a painted metal compares it.
pub(crate) fn metal_frame() -> u32 {
    if cfg!(test) || !metal_flows() {
        return 0;
    }
    elapsed_ms() / METAL_FRAME_MS
}

/// Colour of a picture at a pixel, for what continues it next to the shape.
pub(crate) fn picture_color(picture: &IconImage, x: u32, y: u32) -> Color {
    let at = (y.min(picture.height - 1) * picture.width + x.min(picture.width - 1)) as usize * 4;
    let [b, g, r, _] = picture.bgra[at..at + 4] else {
        return Color::default();
    };
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

/// A picture of the metal for a surface of `width` × `height` pixels with `shape` in it.
pub(crate) fn metal_picture(
    (width, height): (u32, u32),
    shape: [f32; 4],
    radius: f32,
    scale: f32,
    calm: bool,
    lift: impl Fn(f32) -> f32,
) -> IconImage {
    let palette = surface_palette(ui_surface());
    let metal = Metal {
        width: width as usize,
        height: height as usize,
        scale,
        shape,
        radius,
        origin: (shape[2] / scale * 0.37, 0.0),
        seconds: 3.0 + metal_frame() as f32 * METAL_FRAME_MS as f32 / 1000.0,
        dark: !palette.is_light,
        calm,
    };
    IconImage {
        width,
        height,
        bgra: metal::paint(&metal, lift),
    }
}

impl Canvas<'_> {
    /// The background of a panel: `color`, the metal in the Chroma themes, or `color`
    /// with snow in the Christmas one.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_panel(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
        scale: f32,
        color: Color,
    ) -> Result<()> {
        self.fill_rounded(x, y, width, height, radius, color)?;
        if super::is_christmas() {
            return self.snowy_panel([x, y, width, height], radius, scale);
        }
        if !surface_palette(ui_surface()).is_chroma || width < 1.0 || height < 1.0 {
            return Ok(());
        }
        let size = (width.ceil() as u32, height.ceil() as u32);
        let shape = [0.0, 0.0, width, height];
        let picture = metal_picture(size, shape, radius, scale, true, |_| 0.0);
        self.image(
            &picture,
            x,
            y,
            size.0 as f32,
            size.1 as f32,
            radius.max(0.01),
        )
    }

    /// Puts `picture` at (`x`, `y`) only over what is already painted there.
    pub fn image_atop(&self, picture: &IconImage, x: f32, y: f32) -> Result<()> {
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
        // SAFETY: `bgra` holds `width * height * 4` bytes, and the bitmap outlives the call.
        unsafe {
            let bitmap = self.dc().CreateBitmap(
                D2D_SIZE_U {
                    width: picture.width,
                    height: picture.height,
                },
                Some(picture.bgra.as_ptr().cast()),
                picture.width * 4,
                &properties,
            )?;
            self.dc().DrawImage(
                &bitmap,
                Some(&Vector2::new(x, y)),
                None,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                D2D1_COMPOSITE_MODE_SOURCE_ATOP,
            );
        }
        Ok(())
    }
}
