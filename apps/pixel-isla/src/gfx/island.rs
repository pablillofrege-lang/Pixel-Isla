//! Direct2D/DirectWrite drawing canvas for island surfaces.

use std::mem::ManuallyDrop;

use anyhow::Result;
use pixel_shell::icons::IconImage;
use windows::{
    UI::{Color, Composition::CompositionSurfaceBrush},
    Win32::Graphics::{
        Direct2D::{
            Common::{
                D2D_RECT_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
                D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_LAYER_OPTIONS1_NONE,
            D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
            D2D1_STROKE_STYLE_PROPERTIES, ID2D1DeviceContext,
        },
        DirectWrite::{
            DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
            DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteFontCollection, IDWriteTextLayout,
        },
    },
    core::{BOOL, PCWSTR, w},
};
use windows_numerics::{Matrix3x2, Vector2};

use super::{Gfx, draw_image_in, icon_font, set_text_direction, text_font, ui_font_family};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextStyle {
    pub size: f32,
    pub bold: bool,
    pub mono: bool,
    pub color: Color,
}

pub(crate) struct Canvas<'a> {
    dc: &'a ID2D1DeviceContext,
    dwrite: &'a IDWriteFactory,
    custom_fonts: Option<&'a IDWriteFontCollection>,
}

impl Gfx {
    pub(crate) fn canvas(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&Canvas<'_>) -> Result<()>,
    ) -> Result<CompositionSurfaceBrush> {
        self.draw(width, height, |dc| {
            let canvas = Canvas {
                dc,
                dwrite: &self.dwrite,
                custom_fonts: self.custom_fonts.as_ref(),
            };
            paint(&canvas)
        })
    }

    pub(crate) fn redraw_canvas(
        &self,
        surface: &windows::UI::Composition::CompositionDrawingSurface,
        paint: impl FnOnce(&Canvas<'_>) -> Result<()>,
    ) -> Result<()> {
        self.redraw_surface(surface, |dc| {
            let canvas = Canvas {
                dc,
                dwrite: &self.dwrite,
                custom_fonts: self.custom_fonts.as_ref(),
            };
            paint(&canvas)
        })
    }

    /// Measures single-line text via DirectWrite without allocating a drawing surface.
    pub(crate) fn measure_text(
        &self,
        text: &str,
        style: TextStyle,
        max_width: f32,
    ) -> Result<(f32, f32)> {
        let (_, size) = create_text_layout(
            &self.dwrite,
            self.custom_fonts.as_ref(),
            text,
            style,
            max_width,
        )?;
        Ok(size)
    }
}

fn color_f(color: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(color.R) / 255.0,
        g: f32::from(color.G) / 255.0,
        b: f32::from(color.B) / 255.0,
        a: f32::from(color.A) / 255.0,
    }
}

fn sanitize_single_line(text: &str) -> String {
    // DirectWrite also breaks lines at the Unicode separators, which are not
    // control characters.
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn collection_has_font(fonts: &IDWriteFontCollection, name: PCWSTR) -> bool {
    let mut index = 0u32;
    let mut exists = BOOL(0);
    // SAFETY: Read-only lookup on a live DirectWrite font collection.
    unsafe { fonts.FindFamilyName(name, &mut index, &mut exists).is_ok() && exists.as_bool() }
}

fn resolve_font(
    custom_fonts: Option<&IDWriteFontCollection>,
    mono: bool,
) -> (PCWSTR, Option<&IDWriteFontCollection>) {
    if mono {
        if let Some(custom) = custom_fonts
            && collection_has_font(custom, w!("Geist Mono"))
        {
            return (w!("Geist Mono"), Some(custom));
        }
        return (w!("Consolas"), None);
    }
    let candidate = match ui_font_family() {
        pixel_config::FontFamily::Geist => w!("Geist"),
        pixel_config::FontFamily::Inter => w!("Inter"),
        pixel_config::FontFamily::Roboto => w!("Roboto"),
        pixel_config::FontFamily::NotoSans => w!("Noto Sans"),
        pixel_config::FontFamily::Manrope => w!("Manrope"),
        pixel_config::FontFamily::Nunito => w!("Nunito"),
    };
    if let Some(custom) = custom_fonts
        && collection_has_font(custom, candidate)
    {
        return (candidate, Some(custom));
    }
    (text_font(), None)
}

fn create_text_layout(
    dwrite: &IDWriteFactory,
    custom_fonts: Option<&IDWriteFontCollection>,
    text: &str,
    style: TextStyle,
    max_width: f32,
) -> Result<(IDWriteTextLayout, (f32, f32))> {
    create_text_layout_wrapped(dwrite, custom_fonts, text, style, max_width, false)
}

/// As `create_text_layout`; with `wrap` the text breaks into lines at `max_width`
/// instead of being cut with an ellipsis (the chat).
fn create_text_layout_wrapped(
    dwrite: &IDWriteFactory,
    custom_fonts: Option<&IDWriteFontCollection>,
    text: &str,
    style: TextStyle,
    max_width: f32,
    wrap: bool,
) -> Result<(IDWriteTextLayout, (f32, f32))> {
    let clean = sanitize_single_line(text);
    let utf16: Vec<u16> = clean.encode_utf16().collect();
    let (family, font_collection) = resolve_font(custom_fonts, style.mono);
    let weight = if style.bold {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    } else {
        DWRITE_FONT_WEIGHT_NORMAL
    };
    let size = (style.size * super::ui_text_scale()).max(1.0);
    let limit = max_width.max(1.0);
    // SAFETY: All strings and DirectWrite objects live through the calls.
    let (layout, metrics) = unsafe {
        let format = dwrite.CreateTextFormat(
            family,
            font_collection,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )?;
        set_text_direction(&format, &clean)?;
        let layout = dwrite.CreateTextLayout(&utf16, &format, limit, size * 2.0)?;
        if wrap {
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            layout.SetMaxHeight(f32::MAX / 4.0)?;
        } else {
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let ellipsis = dwrite.CreateEllipsisTrimmingSign(&format)?;
            layout.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                },
                &ellipsis,
            )?;
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut metrics)?;
        (layout, metrics)
    };
    let width = metrics.width.min(max_width.max(0.0));
    Ok((layout, (width, metrics.height)))
}

impl Canvas<'_> {
    pub fn dc(&self) -> &ID2D1DeviceContext {
        self.dc
    }

    pub fn fill_rounded(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
        color: Color,
    ) -> Result<()> {
        let shape = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            },
            radiusX: radius,
            radiusY: radius,
        };
        let fill = color_f(color);
        // SAFETY: The brush lives for the duration of the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&fill, None)?;
            self.dc.FillRoundedRectangle(&shape, &brush);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
        stroke_width: f32,
        color: Color,
    ) -> Result<()> {
        let shape = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            },
            radiusX: radius,
            radiusY: radius,
        };
        let ink = color_f(color);
        // SAFETY: The brush lives for the duration of the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc
                .DrawRoundedRectangle(&shape, &brush, stroke_width, None);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded_dashed(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
        stroke_width: f32,
        color: Color,
    ) -> Result<()> {
        let shape = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            },
            radiusX: radius,
            radiusY: radius,
        };
        let ink = color_f(color);
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            dashCap: D2D1_CAP_STYLE_ROUND,
            dashStyle: D2D1_DASH_STYLE_CUSTOM,
            ..Default::default()
        };
        // SAFETY: The brush and stroke style live for the duration of the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            let style = self
                .dc
                .GetFactory()
                .ok()
                .and_then(|f| f.CreateStrokeStyle(&props, Some(&[4.0, 3.5])).ok());
            self.dc
                .DrawRoundedRectangle(&shape, &brush, stroke_width, style.as_ref());
        }
        Ok(())
    }

    /// A line through `points`, with round ends and joints.
    pub fn stroke_path(
        &self,
        points: &[(f32, f32)],
        closed: bool,
        stroke_width: f32,
        color: Color,
    ) -> Result<()> {
        let Some((first, rest)) = points.split_first() else {
            return Ok(());
        };
        let at = |&(x, y): &(f32, f32)| Vector2::new(x, y);
        let ink = color_f(color);
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        // SAFETY: The path, its sink, the style and the brush stay alive through the calls.
        unsafe {
            let factory = self.dc.GetFactory()?;
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(at(first), D2D1_FIGURE_BEGIN_HOLLOW);
            for point in rest {
                sink.AddLine(at(point));
            }
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            sink.Close()?;
            let style = factory.CreateStrokeStyle(&props, None)?;
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.DrawGeometry(&path, &brush, stroke_width, &style);
        }
        Ok(())
    }

    /// One line of text centred vertically on `center_y`. `align` says which part of
    /// it is at `x`: 0 the start, 0.5 the middle, 1 the end. Returns its width.
    pub fn text_at(
        &self,
        text: &str,
        style: TextStyle,
        (x, center_y): (f32, f32),
        align: f32,
        max_width: f32,
    ) -> Result<f32> {
        let (width, height) = self.measure(text, style, max_width)?;
        self.text(
            text,
            style,
            x - width * align,
            center_y - height * 0.5,
            width + 1.0,
        )?;
        Ok(width)
    }

    pub fn fill_polygon(&self, points: &[(f32, f32)], color: Color) -> Result<()> {
        let Some((first, rest)) = points.split_first() else {
            return Ok(());
        };
        let at = |&(x, y): &(f32, f32)| Vector2::new(x, y);
        // SAFETY: The path, its sink and the brush stay alive through the calls.
        unsafe {
            let path = self.dc.GetFactory()?.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(at(first), D2D1_FIGURE_BEGIN_FILLED);
            for point in rest {
                sink.AddLine(at(point));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            let ink = D2D1_COLOR_F {
                r: f32::from(color.R) / 255.0,
                g: f32::from(color.G) / 255.0,
                b: f32::from(color.B) / 255.0,
                a: f32::from(color.A) / 255.0,
            };
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.FillGeometry(&path, &brush, None);
        }
        Ok(())
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: Color) -> Result<()> {
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        let fill = color_f(color);
        // SAFETY: The brush lives for the duration of the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&fill, None)?;
            self.dc.FillEllipse(&ellipse, &brush);
        }
        Ok(())
    }

    pub fn stroke_circle(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_width: f32,
        color: Color,
    ) -> Result<()> {
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        let ink = color_f(color);
        // SAFETY: The brush lives for the duration of the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.DrawEllipse(&ellipse, &brush, stroke_width, None);
        }
        Ok(())
    }

    pub fn line(
        &self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke_width: f32,
        color: Color,
    ) -> Result<()> {
        let ink = color_f(color);
        // SAFETY: The brush lives for the duration of the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.DrawLine(
                Vector2 { X: x1, Y: y1 },
                Vector2 { X: x2, Y: y2 },
                &brush,
                stroke_width,
                None,
            );
        }
        Ok(())
    }

    fn text_layout(
        &self,
        text: &str,
        style: TextStyle,
        max_width: f32,
    ) -> Result<(IDWriteTextLayout, (f32, f32))> {
        create_text_layout(self.dwrite, self.custom_fonts, text, style, max_width)
    }

    pub fn text(
        &self,
        text: &str,
        style: TextStyle,
        x: f32,
        y: f32,
        max_width: f32,
    ) -> Result<(f32, f32)> {
        let (layout, size) = self.text_layout(text, style, max_width)?;
        let ink = color_f(style.color);
        // SAFETY: The brush and layout stay alive during the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.DrawTextLayout(
                Vector2 { X: x, Y: y },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(size)
    }

    /// Like `text`, but long text goes on to the next lines at `max_width`.
    pub fn text_wrapped(
        &self,
        text: &str,
        style: TextStyle,
        x: f32,
        y: f32,
        max_width: f32,
    ) -> Result<(f32, f32)> {
        let (layout, size) = create_text_layout_wrapped(
            self.dwrite,
            self.custom_fonts,
            text,
            style,
            max_width,
            true,
        )?;
        let ink = color_f(style.color);
        // SAFETY: The brush and layout stay alive during the drawing call.
        unsafe {
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.DrawTextLayout(
                Vector2 { X: x, Y: y },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(size)
    }

    /// The size `text_wrapped` takes.
    pub fn measure_wrapped(
        &self,
        text: &str,
        style: TextStyle,
        max_width: f32,
    ) -> Result<(f32, f32)> {
        let (_, size) = create_text_layout_wrapped(
            self.dwrite,
            self.custom_fonts,
            text,
            style,
            max_width,
            true,
        )?;
        Ok(size)
    }

    pub fn measure(&self, text: &str, style: TextStyle, max_width: f32) -> Result<(f32, f32)> {
        let (_, size) = self.text_layout(text, style, max_width)?;
        Ok(size)
    }

    pub fn glyph(
        &self,
        glyph: char,
        size: f32,
        color: Color,
        center_x: f32,
        center_y: f32,
    ) -> Result<()> {
        if super::line_icons::tab(self, glyph, size, color, center_x, center_y)? {
            return Ok(());
        }
        let font_size = size.max(1.0);
        let half = font_size;
        let area = D2D_RECT_F {
            left: center_x - half,
            top: center_y - half,
            right: center_x + half,
            bottom: center_y + half,
        };
        let mut units = [0u16; 2];
        let text = glyph.encode_utf16(&mut units);
        let ink = color_f(color);
        // SAFETY: The format, brush and UTF-16 slice live through DrawText.
        unsafe {
            let format = self.dwrite.CreateTextFormat(
                icon_font(),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                w!(""),
            )?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let brush = self.dc.CreateSolidColorBrush(&ink, None)?;
            self.dc.DrawText(
                text,
                &format,
                &area,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        Ok(())
    }

    pub fn image(
        &self,
        image: &IconImage,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: f32,
    ) -> Result<()> {
        let dest = D2D_RECT_F {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        if radius > 0.0 {
            // SAFETY: PushLayer and PopLayer are balanced, and the geometry is released after PopLayer.
            unsafe {
                let geometry =
                    self.dc
                        .GetFactory()?
                        .CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                            rect: dest,
                            radiusX: radius,
                            radiusY: radius,
                        })?;
                let layer = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: dest,
                    geometricMask: ManuallyDrop::new(Some(geometry.into())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                self.dc.PushLayer(&layer, None);
                let result = draw_image_in(
                    self.dc,
                    image,
                    dest,
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                );
                self.dc.PopLayer();
                let _ = ManuallyDrop::into_inner(layer.geometricMask);
                result
            }
        } else {
            draw_image_in(
                self.dc,
                image,
                dest,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            )
        }
    }
}

#[allow(dead_code)]
pub(crate) mod glyph {
    pub const ETHERNET: char = '\u{E839}';
    pub const OFFLINE: char = '\u{F384}';
    pub const VOLUME: [char; 4] = ['\u{E992}', '\u{E993}', '\u{E994}', '\u{E995}'];
    pub const MUTE: char = '\u{E74F}';
    pub const SEARCH: char = '\u{E721}';
    pub const TASK_VIEW: char = '\u{E7C4}';
    pub const WIDGETS: char = '\u{F246}';
    pub const HIDDEN_ICONS: char = '\u{E70E}';
    pub const MICROPHONE: char = '\u{E720}';
    pub const MIC_OFF: char = '\u{EC54}';
    pub const CAMERA: char = '\u{E722}';
    pub const BRIGHTNESS: char = '\u{E706}';
    pub const BATTERY_CHARGE: char = '\u{E83E}';
    pub const BATTERY: char = '\u{E83F}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const MOUSE: char = '\u{E962}';
    pub const HEADSET: char = '\u{E95B}';
    pub const HEADPHONE: char = '\u{E7F6}';
    pub const GAMEPAD: char = '\u{E7FC}';
    pub const BLUETOOTH: char = '\u{E702}';
    pub const NOTIFICATIONS: char = '\u{EA8F}';
}

pub(crate) fn add_visual(
    compositor: &windows::UI::Composition::Compositor,
    layers: &windows::UI::Composition::VisualCollection,
    brush: &windows::UI::Composition::CompositionBrush,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> Result<windows::UI::Composition::SpriteVisual> {
    let visual = compositor.CreateSpriteVisual()?;
    visual.SetSize(windows_numerics::Vector2 {
        X: width,
        Y: height,
    })?;
    visual.SetOffset(windows_numerics::Vector3 {
        X: x.round(),
        Y: y.round(),
        Z: 0.0,
    })?;
    visual.SetBrush(brush)?;
    layers.InsertAtTop(&visual)?;
    Ok(visual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    const WHITE: Color = Color {
        A: 255,
        R: 255,
        G: 255,
        B: 255,
    };

    #[test]
    fn canvas_draws_text_glyphs_images_and_shapes_without_a_window() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let style = TextStyle {
            size: 14.0,
            bold: true,
            mono: false,
            color: WHITE,
        };
        let image_2x2 = IconImage {
            width: 2,
            height: 2,
            bgra: vec![255; 2 * 2 * 4],
        };
        let _brush = gfx.canvas(200, 60, |c| {
            c.fill_rounded(0.0, 0.0, 200.0, 60.0, 12.0, WHITE)?;
            let drawn = c.text("Título", style, 4.0, 4.0, 120.0)?;
            assert!(drawn.0 > 0.0 && drawn.0 <= 120.0);
            assert_eq!(c.measure("Título", style, 120.0)?, drawn);
            c.glyph('\u{E713}', 16.0, WHITE, 180.0, 30.0)?;
            c.image(&image_2x2, 150.0, 10.0, 20.0, 20.0, 4.0)
        })?;
        Ok(())
    }

    #[test]
    fn text_with_newlines_rtl_and_emoji_stays_on_one_line() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let style = TextStyle {
            size: 14.0,
            bold: false,
            mono: false,
            color: WHITE,
        };
        let _brush = gfx.canvas(200, 60, |c| {
            for text in [
                "uno\ndos\ttres",
                "العربية",
                "🎵 título",
                "",
                &"x".repeat(500),
            ] {
                let (width, height) = c.text(text, style, 0.0, 0.0, 80.0)?;
                assert!(
                    width <= 80.0 && height <= 28.0,
                    "{text}: ({width}, {height})"
                );
            }
            for text in ["uno\u{2028}dos", "uno\u{2029}dos"] {
                assert_eq!(
                    c.measure(text, style, 80.0)?,
                    c.measure("uno dos", style, 80.0)?
                );
            }
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn embedded_ofl_fonts_load_in_memory_without_windows_install() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let fonts = gfx
            .custom_fonts
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("embedded font collection did not load"))?;
        for name in [
            w!("Geist"),
            w!("Geist Mono"),
            w!("Inter"),
            w!("Roboto"),
            w!("Noto Sans"),
            w!("Manrope"),
            w!("Nunito"),
        ] {
            assert!(
                collection_has_font(fonts, name),
                "embedded font should exist in memory"
            );
        }
        Ok(())
    }
}
