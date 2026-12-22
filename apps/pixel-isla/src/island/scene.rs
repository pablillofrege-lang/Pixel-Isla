//! Composition scene tree for the island: one black shape that springs between
//! forms, and the layers it clips. The DWM runs every animation.

use std::{
    f32::consts::TAU,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use anyhow::Result;
use pixel_config::SurfaceTheme;
use pixel_core::island::{
    Shape,
    geometry::{
        Align, CARD_WIDTH, EAR, Form, Metrics, NOTCH_CLIP_LIFT, TAB_BAR_HEIGHT, Target, form,
    },
    motion::Spring,
    theme::surface_palette,
};
use windows::{
    Foundation::{IReference, PropertyValue, TimeSpan, TypedEventHandler},
    UI::{
        Color,
        Composition::{
            AnimationIterationBehavior, CompositionBatchTypes, CompositionBorderMode,
            CompositionBrush, CompositionColorBrush, CompositionDrawingSurface,
            CompositionMappingMode, CompositionObject, CompositionRoundedRectangleGeometry,
            CompositionScopedBatch, CompositionStretch, CompositionSurfaceBrush, Compositor,
            ContainerVisual, ShapeVisual, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Graphics::Direct2D::Common::{
            D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{HSTRING, Interface, h},
};
use windows_numerics::{Vector2, Vector3};

use crate::gfx::{Gfx, LIGHTS, glow, metal_picture, picture_color};

/// Circle approximation for a quarter turn with one Bézier curve.
const QUARTER: f32 = 0.552_284_8;
/// How far each ear reaches under the shape, in pixels: two antialiased edges
/// that only touch would let the desktop show through.
const EAR_TUCK: f32 = 1.0;
/// How much black covers the tint of the closed island.
const DIM: u8 = 102;
/// How much the colours of the cover stain the liquid metal.
const METAL_TINT: f32 = 0.3;
/// Of the hairline inside the edge.
const RIM: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fade {
    pub delay_ms: u32,
    pub ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Face,
    Card,
}

/// What a module puts behind its content, over the whole shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Tint {
    pub brush: CompositionBrush,
    /// Its colours at the top corners: the ears of the notch go on with them.
    pub corners: [Color; 2],
}

/// Concave ears join a notch to the screen edge while it has a body.
#[must_use]
pub fn ears(shape: Shape, target: Target) -> bool {
    shape == Shape::Notch && !matches!(target, Target::Strip | Target::Hidden)
}

pub struct Scene {
    compositor: Compositor,
    metrics: Metrics,
    root: ContainerVisual,
    lift: ContainerVisual,
    shape: ContainerVisual,
    clip: CompositionRoundedRectangleGeometry,
    ears: Option<[Ear; 2]>,
    metal: Option<MetalLayer>,
    festive: Option<Festive>,
    /// Width of the form it has or is going to.
    settled_width: f32,
    /// 0 for a shape at the left of its window, 0.5 in the middle and 1 at the right.
    align: f32,
    tint: Relay,
    tint_now: Option<Tint>,
    /// Darkens the tint while closed, where the texts are small.
    dim: SpriteVisual,
    open: bool,
    face: Relay,
    card: ContainerVisual,
    content: Relay,
    tabs: ContainerVisual,
    morphs: Vec<Watch>,
}

impl Scene {
    #[cfg(test)]
    pub fn build(gfx: &Gfx, metrics: Metrics, window: (i32, i32)) -> Result<Self> {
        Self::build_themed(gfx, metrics, window, SurfaceTheme::Black)
    }

    #[cfg(test)]
    pub fn build_themed(
        gfx: &Gfx,
        metrics: Metrics,
        window: (i32, i32),
        surface: SurfaceTheme,
    ) -> Result<Self> {
        Self::build_positioned(
            gfx,
            metrics,
            window,
            surface,
            50,
            true,
            Align::Center,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_positioned(
        gfx: &Gfx,
        metrics: Metrics,
        window: (i32, i32),
        surface: SurfaceTheme,
        glass_blur: u32,
        still: bool,
        align: Align,
        side_edge: bool,
    ) -> Result<Self> {
        let c = &gfx.compositor;
        let scale = metrics.scale();
        let card_scale = metrics.card_scale();
        let start = form(Target::Hidden, metrics);
        let window_width = window.0 as f32;

        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(window_width, window.1 as f32))?;
        let lift = c.CreateContainerVisual()?;
        let shape = c.CreateContainerVisual()?;
        shape.SetSize(Vector2::new(start.width, start.height))?;
        lift.Children()?.InsertAtTop(&shape)?;
        root.Children()?.InsertAtTop(&lift)?;

        // A notch hangs from the edge: its clip starts above the window, so
        // the rounded top corners are never seen. Side-edge islands have no top notch.
        let above = if side_edge {
            0.0
        } else {
            match metrics.shape {
                Shape::Notch => NOTCH_CLIP_LIFT * scale,
                Shape::Island => 0.0,
            }
        };
        let clip = c.CreateRoundedRectangleGeometry()?;
        clip.SetOffset(Vector2::new(0.0, -above))?;
        clip.SetCornerRadius(Vector2::new(start.radius, start.radius))?;
        shape.SetClip(&c.CreateGeometricClipWithGeometry(&clip)?)?;
        // By default the DWM cuts the rounded corners without antialiasing.
        shape.SetBorderMode(CompositionBorderMode::Soft)?;

        let align_part = match align {
            Align::Left => 0.0,
            Align::Center => 0.5,
            Align::Right => 1.0,
        };
        let palette = surface_palette(surface);
        let eff_alpha = if palette.is_glass {
            let blur_frac = (glass_blur.clamp(0, 100) as f32) / 100.0;
            (135.0 + blur_frac * 95.0).round().clamp(120.0, 235.0) as u8
        } else {
            palette.alpha
        };
        let body = Color {
            A: eff_alpha,
            R: palette.body[0],
            G: palette.body[1],
            B: palette.body[2],
        };
        // Real DWM host backdrop blur for Glass, Acrylic, CandyGlass and Christmas.
        let glass_backdrop = if palette.is_glass && glass_blur > 0 {
            c.CreateHostBackdropBrush().ok().and_then(|brush| {
                let vis = c.CreateSpriteVisual().ok()?;
                vis.SetRelativeSizeAdjustment(Vector2::one()).ok()?;
                vis.SetBrush(&brush).ok()?;
                Some(vis)
            })
        } else {
            None
        };
        let fill = c.CreateSpriteVisual()?;
        fill.SetRelativeSizeAdjustment(Vector2::one())?;
        let mut metal = None;
        if palette.is_chroma {
            let (surface, brush) = gfx.create_drawing_surface(window.0 as u32, window.1 as u32)?;
            brush.SetStretch(CompositionStretch::None)?;
            brush.SetHorizontalAlignmentRatio(align_part)?;
            brush.SetVerticalAlignmentRatio(0.0)?;
            fill.SetBrush(&brush)?;
            metal = Some(MetalLayer {
                surface,
                align: align_part,
                above,
                scale,
                from: start,
                to: start,
                spring: Spring::default(),
                since: Instant::now(),
            });
        } else {
            fill.SetBrush(&c.CreateColorBrushWithColor(body)?)?;
        }

        let tint = Relay::new(c)?;
        tint.layer.SetRelativeSizeAdjustment(Vector2::one())?;
        if metal.is_some() {
            // The colours of the cover only stain the metal.
            tint.layer.SetOpacity(METAL_TINT)?;
        }
        let face = Relay::new(c)?;
        face.layer.SetOpacity(0.0)?;
        let content = Relay::new(c)?;
        // Whole pixels keep the text of every tab sharp.
        content.layer.SetOffset(Vector3::new(
            0.0,
            (TAB_BAR_HEIGHT * card_scale).round(),
            0.0,
        ))?;
        let tabs = c.CreateContainerVisual()?;
        let card = c.CreateContainerVisual()?;
        card.SetSize(Vector2::new(CARD_WIDTH * card_scale, window.1 as f32))?;
        card.SetOpacity(0.0)?;
        card.Children()?.InsertAtTop(&content.layer)?;
        card.Children()?.InsertAtTop(&tabs)?;

        let layers = shape.Children()?;
        if let Some(bg) = glass_backdrop {
            layers.InsertAtTop(&bg)?;
        }
        layers.InsertAtTop(&fill)?;
        let festive = (surface == SurfaceTheme::Christmas)
            .then(|| Festive::new(gfx, window, scale, still))
            .transpose()?;
        if let Some(festive) = &festive {
            layers.InsertAtTop(&festive.snow)?;
        }
        layers.InsertAtTop(&tint.layer)?;
        let dim = build_dim(c)?;
        layers.InsertAtTop(&dim)?;
        layers.InsertAtTop(&build_rim(c, &clip)?)?;
        if let Some(festive) = &festive {
            layers.InsertAtTop(&festive.ornaments)?;
        }
        layers.InsertAtTop(&face.layer)?;
        layers.InsertAtTop(&card)?;

        let ears = if side_edge {
            None
        } else {
            match metrics.shape {
                Shape::Notch => Some(build_ears(gfx, &root, EAR * scale, body, body)?),
                Shape::Island => None,
            }
        };

        let scene = Self {
            compositor: c.clone(),
            metrics,
            root,
            lift,
            shape,
            clip,
            ears,
            metal,
            festive,
            settled_width: start.width.max(1.0),
            align: align_part,
            tint,
            tint_now: None,
            dim,
            open: false,
            face,
            card,
            content,
            tabs,
            morphs: Vec::new(),
        };
        let ear = if scene.ears.is_some() {
            EAR * scale
        } else {
            0.0
        };
        scene.bind(window_width, above, align, ear)?;
        Ok(scene)
    }

    /// Everything that depends on the size of the shape follows it here.
    fn bind(&self, window: f32, above: f32, align: Align, ear: f32) -> Result<()> {
        // The shape refers to itself as its own target, not as a parameter.
        let (shape_expr, inside, card_x) = match align {
            Align::Center => (
                h!("(window - this.Target.Size.X) * 0.5"),
                h!("x - (window - shape.Size.X) * 0.5"),
                centred_x(window, CARD_WIDTH * self.metrics.card_scale()),
            ),
            Align::Left => (h!("ear"), h!("x - ear"), ear.round()),
            Align::Right => (
                h!("window - ear - this.Target.Size.X"),
                h!("x - (window - ear - shape.Size.X)"),
                (window - ear - CARD_WIDTH * self.metrics.card_scale())
                    .max(0.0)
                    .round(),
            ),
        };
        let pos = self
            .compositor
            .CreateExpressionAnimationWithExpression(shape_expr)?;
        pos.SetScalarParameter(h!("window"), window)?;
        pos.SetScalarParameter(h!("ear"), ear)?;
        self.shape.StartAnimation(h!("Offset.X"), &pos)?;

        self.follow(
            self.clip.cast()?,
            h!("Size"),
            h!("Vector2(shape.Size.X, shape.Size.Y + above)"),
            &[(h!("above"), above)],
        )?;
        let layers: [(CompositionObject, f32); 2] =
            [(self.face.layer.cast()?, 0.0), (self.card.cast()?, card_x)];
        for (layer, x) in layers {
            let values = [(h!("x"), x), (h!("window"), window), (h!("ear"), ear)];
            self.follow(layer, h!("Offset.X"), inside, &values)?;
        }
        if let Some([left, right]) = &self.ears {
            let (left, right) = (&left.visual, &right.visual);
            let side = left.Size()?.X;
            let scale = h!(
                "Vector3(Clamp(shape.Size.Y / room, 0, 1), Clamp(shape.Size.Y / room, 0, 1), 1)"
            );
            for (ear_vis, offset, shift) in [
                (left, h!("shape.Offset.X + shift"), EAR_TUCK - side),
                (
                    right,
                    h!("shape.Offset.X + shape.Size.X + shift"),
                    -EAR_TUCK,
                ),
            ] {
                let values = [(h!("shift"), shift)];
                self.follow(ear_vis.cast()?, h!("Offset.X"), offset, &values)?;
                let values = [(h!("room"), side * 2.0)];
                self.follow(ear_vis.cast()?, h!("Scale"), scale, &values)?;
            }
        }
        Ok(())
    }

    fn follow(
        &self,
        object: CompositionObject,
        property: &HSTRING,
        expression: &HSTRING,
        values: &[(&HSTRING, f32)],
    ) -> Result<()> {
        let animation = self
            .compositor
            .CreateExpressionAnimationWithExpression(expression)?;
        animation.SetReferenceParameter(h!("shape"), &self.shape)?;
        for (name, value) in values {
            animation.SetScalarParameter(name, *value)?;
        }
        object.StartAnimation(property, &animation)?;
        Ok(())
    }

    pub fn root(&self) -> &ContainerVisual {
        &self.root
    }

    /// Springs the shape to `form(target, metrics)` from wherever it is now.
    /// A spring without a period jumps there.
    pub fn morph(
        &mut self,
        target: Target,
        spring: Spring,
        done: Option<(HWND, u32, usize)>,
    ) -> Result<()> {
        let mut to = form(target, self.metrics);
        // A gap of half a pixel would blur everything inside the shape.
        // Rounding down keeps it within the window's region.
        to.top = to.top.floor();
        let ears = if ears(self.metrics.shape, target) {
            1.0
        } else {
            0.0
        };
        self.open = matches!(target, Target::Card { .. });
        self.settled_width = to.width.max(1.0);
        if let Some(metal) = &mut self.metal {
            metal.from = metal.now();
            metal.to = to;
            metal.spring = spring;
            metal.since = Instant::now();
        }
        self.sync_dim((spring.period_ms * 0.5) as u32)?;
        self.morphs.retain(|morph| !morph.is_done());
        let done = done.map(|(window, message, generation)| {
            let window = window.0 as isize;
            move || {
                // SAFETY: Only scalar state is posted to the UI thread.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(window as *mut _)),
                        message,
                        WPARAM(generation),
                        LPARAM(0),
                    );
                }
            }
        });
        if spring.period_ms <= 0.0 {
            self.jump(to, ears)?;
            if let Some(done) = done {
                done();
            }
            return Ok(());
        }
        let start = || self.start_springs(to, ears, spring);
        match done {
            Some(done) => {
                let morph = Watch::start(&self.compositor, start, done)?;
                self.morphs.push(morph);
                Ok(())
            }
            None => start(),
        }
    }

    fn start_springs(&self, to: Form, ears: f32, spring: Spring) -> Result<()> {
        let period = dwm_period(spring);
        let shape: CompositionObject = self.shape.cast()?;
        let clip: CompositionObject = self.clip.cast()?;
        let lift: CompositionObject = self.lift.cast()?;
        // One scalar spring per axis moves exactly like a vector spring, and
        // the `windows` crate offers no `IReference<Vector2>` for its target.
        for (object, property, value) in [
            (&shape, h!("Size.X"), to.width),
            (&shape, h!("Size.Y"), to.height),
            (&clip, h!("CornerRadius.X"), to.radius),
            (&clip, h!("CornerRadius.Y"), to.radius),
            (&lift, h!("Offset.Y"), to.top),
        ] {
            let animation = self.compositor.CreateSpringScalarAnimation()?;
            animation.SetPeriod(period)?;
            animation.SetDampingRatio(spring.damping)?;
            let value: IReference<f32> = PropertyValue::CreateSingle(value)?.cast()?;
            animation.SetFinalValue(&value)?;
            object.StartAnimation(property, &animation)?;
        }
        // A plain fade, because an overshooting opacity means nothing.
        let fade = Fade {
            delay_ms: 0,
            ms: (spring.period_ms * 0.5) as u32,
        };
        for ear in self.ears.iter().flatten() {
            fade_to(&self.compositor, &ear.visual.cast()?, ears, fade)?;
        }
        Ok(())
    }

    fn jump(&self, to: Form, ears: f32) -> Result<()> {
        for property in [h!("Size.X"), h!("Size.Y")] {
            self.shape.StopAnimation(property)?;
        }
        self.shape.SetSize(Vector2::new(to.width, to.height))?;
        for property in [h!("CornerRadius.X"), h!("CornerRadius.Y")] {
            self.clip.StopAnimation(property)?;
        }
        self.clip
            .SetCornerRadius(Vector2::new(to.radius, to.radius))?;
        self.lift.StopAnimation(h!("Offset.Y"))?;
        self.lift.SetOffset(Vector3::new(0.0, to.top, 0.0))?;
        for ear in self.ears.iter().flatten() {
            ear.visual.StopAnimation(h!("Opacity"))?;
            ear.visual.SetOpacity(ears)?;
        }
        Ok(())
    }

    /// Paints the metal of now, if this theme has it. The size of the shape is worked
    /// out here because the compositor does not tell it.
    pub fn flow(&mut self, gfx: &Gfx) -> Result<()> {
        let Some(metal) = &self.metal else {
            return Ok(());
        };
        let window = self.root.Size()?;
        let form = metal.now();
        let (width, height) = (form.width.max(1.0), form.height.max(1.0));
        let size = (
            width.min(window.X).ceil().max(1.0) as u32,
            height.min(window.Y).ceil().max(1.0) as u32,
        );
        // A notch hangs from the edge of the screen: no bevel on that side.
        let shape = [0.0, -metal.above, width, height + metal.above];
        let radius = form.radius.min(shape[3] * 0.5).min(width * 0.5);
        let picture = metal_picture(size, shape, radius, metal.scale, false, |_| 0.0);
        let left = ((window.X - width) * metal.align).round();
        gfx.redraw_canvas(&metal.surface, |canvas| {
            // Beyond the estimated edge, so a late spring never shows a gap.
            let body = picture_color(&picture, size.0 / 2, size.1 / 2);
            canvas.fill_rounded(0.0, 0.0, window.X, window.Y, 0.0, body)?;
            canvas.image_atop(&picture, left, 0.0)
        })?;
        if let Some([left, right]) = &self.ears {
            left.paint(picture_color(&picture, 1, 1), 0)?;
            right.paint(picture_color(&picture, size.0 - 1, 1), 0)?;
        }
        Ok(())
    }

    /// The Christmas lights near the pointer shine; `x` goes from the left of the
    /// window, in pixels, and `None` means the pointer is not here.
    pub fn light_near(&mut self, x: Option<f32>) -> Result<()> {
        let window = self.root.Size()?.X;
        let Some(festive) = &mut self.festive else {
            return Ok(());
        };
        let width = self.settled_width;
        let left = (window - width) * self.align;
        festive.light_near(&self.compositor, x.map(|x| (x - left) / width), width)
    }

    /// Replaces the content of the pill or the toast, centred in the shape.
    pub fn set_face(&mut self, face: Option<&ContainerVisual>, fade: Fade) -> Result<()> {
        let window = self.root.Size()?.X;
        let next = face
            .map(|face| -> Result<_> { Ok((face, centred_x(window, face.Size()?.X))) })
            .transpose()?;
        self.face.swap(&self.compositor, next, fade, fade.ms)
    }

    /// Replaces the content of the card, below the tab bar.
    pub fn set_content(&mut self, content: Option<&ContainerVisual>, fade: Fade) -> Result<()> {
        let next = content.map(|content| (content, 0.0));
        self.content.swap(&self.compositor, next, fade, fade.ms)
    }

    /// Replaces the tab bar of the card at once.
    pub fn set_tabs(&mut self, bar: Option<&ContainerVisual>) -> Result<()> {
        self.tabs.Children()?.RemoveAll()?;
        if let Some(bar) = bar {
            detach(bar)?;
            self.tabs.Children()?.InsertAtTop(bar)?;
        }
        Ok(())
    }

    /// Fades the whole `face` or `card`, whatever they hold.
    pub fn fade(&self, layer: Layer, visible: bool, fade: Fade) -> Result<()> {
        let layer = match layer {
            Layer::Face => &self.face.layer,
            Layer::Card => &self.card,
        };
        fade_to(
            &self.compositor,
            layer,
            if visible { 1.0 } else { 0.0 },
            fade,
        )
    }

    fn sync_dim(&self, ms: u32) -> Result<()> {
        // The metal is never dark under the texts: it needs no shade.
        let shown = self.tint_now.is_some() && !self.open && self.metal.is_none();
        fade_to(
            &self.compositor,
            &self.dim.cast()?,
            if shown { 1.0 } else { 0.0 },
            Fade { delay_ms: 0, ms },
        )
    }

    /// Covers the shape with `tint` in `ms`. From one brush to another the
    /// first half takes the old one away and the second brings the new one.
    pub fn set_tint(&mut self, tint: Option<&Tint>, ms: u32) -> Result<()> {
        if self.tint_now.as_ref() == tint {
            return Ok(());
        }
        let sprite = tint
            .map(|tint| -> Result<ContainerVisual> {
                let sprite = self.compositor.CreateSpriteVisual()?;
                sprite.SetRelativeSizeAdjustment(Vector2::one())?;
                sprite.SetBrush(&tint.brush)?;
                Ok(sprite.cast()?)
            })
            .transpose()?;
        for (index, ear) in self.ears.iter().flatten().enumerate() {
            if self.metal.is_some() {
                break;
            }
            let colour = tint.and_then(|tint| tint.corners.get(index).copied());
            ear.paint(colour.unwrap_or(ear.body), ms)?;
        }
        let whole = ms;
        let ms = if self.tint_now.is_some() && tint.is_some() {
            ms / 2
        } else {
            ms
        };
        let fade = Fade { delay_ms: 0, ms };
        let next = sprite.as_ref().map(|sprite| (sprite, 0.0));
        self.tint.swap(&self.compositor, next, fade, ms)?;
        self.tint_now = tint.cloned();
        self.sync_dim(whole)
    }
}

/// The Christmas theme inside the island: snow that falls behind the texts, and lights
/// and holly on its bottom edge. The compositor moves all of it.
struct Festive {
    snow: ContainerVisual,
    ornaments: ContainerVisual,
    /// Where each light is, as a part of the width, and its brighter copy.
    lights: Vec<(f32, SpriteVisual)>,
    near: Option<i32>,
    scale: f32,
}

impl Festive {
    const LIGHTS: usize = 8;

    fn new(gfx: &Gfx, window: (i32, i32), scale: f32, still: bool) -> Result<Self> {
        let c = &gfx.compositor;
        let snow = if still {
            c.CreateContainerVisual()?
        } else {
            crate::snow::falling(gfx, (window.0 as f32, window.1 as f32), scale, 24)?
        };
        snow.SetOpacity(0.55)?;
        let ornaments = c.CreateContainerVisual()?;
        ornaments.SetRelativeSizeAdjustment(Vector2::one())?;
        let side = (18.0 * scale).round();
        // Lit at rest and lit by the pointer: the second goes over the first.
        let brushes = LIGHTS
            .iter()
            .map(|&color| {
                let light = |strength: f32, radius: f32| {
                    gfx.canvas(side as u32, side as u32, |canvas| {
                        let middle = side * 0.5;
                        canvas.light(middle, middle, radius * scale, color, strength)
                    })
                };
                Ok((light(0.7, 1.6)?, light(1.0, 2.5)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut lights = Vec::with_capacity(Self::LIGHTS);
        for index in 0..Self::LIGHTS {
            let part = (index as f32 + 0.9) / (Self::LIGHTS as f32 + 0.8);
            let (rest, bright) = &brushes[index % brushes.len()];
            // Alternate heights, as if the string hung.
            let up = if index % 2 == 0 { 3.6 } else { 4.8 } * scale;
            let sprite = |brush: &CompositionSurfaceBrush| -> Result<SpriteVisual> {
                let light = c.CreateSpriteVisual()?;
                light.SetSize(Vector2::new(side, side))?;
                light.SetRelativeOffsetAdjustment(Vector3::new(part, 1.0, 0.0))?;
                light.SetOffset(Vector3::new(-side * 0.5, -side * 0.5 - up, 0.0))?;
                light.SetBrush(brush)?;
                ornaments.Children()?.InsertAtTop(&light)?;
                Ok(light)
            };
            let resting = sprite(rest)?;
            if !still {
                let blink = c.CreateScalarKeyFrameAnimation()?;
                blink.SetDuration(ticks(2_600.0 + 370.0 * index as f32))?;
                blink.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
                for (at, opacity) in [(0.0, 1.0), (0.5, 0.45), (1.0, 1.0)] {
                    blink.InsertKeyFrame(at, opacity)?;
                }
                resting.StartAnimation(h!("Opacity"), &blink)?;
            }
            let bright = sprite(bright)?;
            bright.SetOpacity(0.0)?;
            lights.push((part, bright));
        }
        let leaf = (22.0 * scale).round();
        let holly = c.CreateSpriteVisual()?;
        holly.SetSize(Vector2::new(leaf, leaf))?;
        holly.SetRelativeOffsetAdjustment(Vector3::new(0.0, 1.0, 0.0))?;
        holly.SetOffset(Vector3::new(1.5 * scale, -leaf + 2.0 * scale, 0.0))?;
        holly.SetBrush(&gfx.canvas(leaf as u32, leaf as u32, |canvas| {
            canvas.holly(leaf * 0.5, leaf * 0.55, leaf * 0.85)
        })?)?;
        ornaments.Children()?.InsertAtTop(&holly)?;
        Ok(Self {
            snow,
            ornaments,
            lights,
            near: None,
            scale,
        })
    }

    /// `at` is the part of the width where the pointer is.
    fn light_near(&mut self, c: &Compositor, at: Option<f32>, width: f32) -> Result<()> {
        // Steps of a few pixels: the mouse sends far more moves than are seen.
        let near = at.map(|at| (at * width / (6.0 * self.scale)) as i32);
        if near == self.near {
            return Ok(());
        }
        self.near = near;
        let width = width / self.scale;
        for (part, bright) in &self.lights {
            let strength = glow(part * width, at.map(|at| at * width));
            let fade = Fade {
                delay_ms: 0,
                ms: 120,
            };
            fade_to(c, &bright.cast()?, strength, fade)?;
        }
        Ok(())
    }
}

/// The liquid metal of the Chroma themes, as large as the window so that the shape
/// can change its size without a new surface.
struct MetalLayer {
    surface: CompositionDrawingSurface,
    /// 0 for a shape at the left of its window, 0.5 in the middle and 1 at the right.
    align: f32,
    above: f32,
    scale: f32,
    from: Form,
    to: Form,
    spring: Spring,
    since: Instant,
}

impl MetalLayer {
    fn now(&self) -> Form {
        let left = self
            .spring
            .left(self.since.elapsed().as_secs_f32() * 1000.0);
        let mix = |from: f32, to: f32| to + (from - to) * left;
        Form {
            width: mix(self.from.width, self.to.width),
            height: mix(self.from.height, self.to.height),
            radius: mix(self.from.radius, self.to.radius),
            top: self.to.top,
        }
    }
}

/// One concave ear: its shape is a mask, so its colour can change.
struct Ear {
    visual: SpriteVisual,
    ink: CompositionColorBrush,
    body: Color,
}

impl Ear {
    fn paint(&self, colour: Color, ms: u32) -> Result<()> {
        if ms == 0 {
            self.ink.StopAnimation(h!("Color"))?;
            self.ink.SetColor(colour)?;
            return Ok(());
        }
        let animation = self.ink.Compositor()?.CreateColorKeyFrameAnimation()?;
        animation.SetDuration(TimeSpan {
            Duration: i64::from(ms) * 10_000,
        })?;
        animation.InsertKeyFrame(1.0, colour)?;
        self.ink.StartAnimation(h!("Color"), &animation)?;
        Ok(())
    }
}

/// Nothing at the top and the same shade from a third of the height on.
fn build_dim(c: &Compositor) -> Result<SpriteVisual> {
    let brush = c.CreateLinearGradientBrush()?;
    brush.SetMappingMode(CompositionMappingMode::Relative)?;
    brush.SetStartPoint(Vector2::new(0.0, 0.0))?;
    brush.SetEndPoint(Vector2::new(0.0, 1.0))?;
    for (at, alpha) in [(0.0, 0), (0.3, DIM), (1.0, DIM)] {
        let shade = Color {
            A: alpha,
            ..Default::default()
        };
        brush
            .ColorStops()?
            .Append(&c.CreateColorGradientStopWithOffsetAndColor(at, shade)?)?;
    }
    let dim = c.CreateSpriteVisual()?;
    dim.SetRelativeSizeAdjustment(Vector2::one())?;
    dim.SetBrush(&brush)?;
    dim.SetOpacity(0.0)?;
    Ok(dim)
}

/// A hairline inside the edge of the shape. It shares the geometry of the
/// clip, which leaves only the inner half of the stroke.
fn build_rim(c: &Compositor, clip: &CompositionRoundedRectangleGeometry) -> Result<ShapeVisual> {
    let line = c.CreateSpriteShapeWithGeometry(clip)?;
    line.SetStrokeBrush(&c.CreateColorBrushWithColor(crate::gfx::ui_text_alpha(RIM))?)?;
    line.SetStrokeThickness(2.0)?;
    let rim = c.CreateShapeVisual()?;
    rim.SetRelativeSizeAdjustment(Vector2::one())?;
    rim.Shapes()?.Append(&line)?;
    Ok(rim)
}

/// A layer that shows one visual and hands over to the next: the old one
/// fades out, then the new one fades in.
struct Relay {
    layer: ContainerVisual,
    current: Option<ContainerVisual>,
    entering: Option<Watch>,
    leaving: Option<Watch>,
}

impl Relay {
    fn new(compositor: &Compositor) -> Result<Self> {
        Ok(Self {
            layer: compositor.CreateContainerVisual()?,
            current: None,
            entering: None,
            leaving: None,
        })
    }

    fn clear(&mut self) -> Result<()> {
        self.entering = None;
        self.leaving = None;
        self.current = None;
        let children = self.layer.Children()?;
        for holder in &children {
            // The visuals belong to whoever made them, and may be used again.
            holder.cast::<ContainerVisual>()?.Children()?.RemoveAll()?;
        }
        children.RemoveAll()?;
        Ok(())
    }

    /// `next` is a visual and its horizontal offset in the layer. Each visual
    /// travels in a holder, so its own opacity and offset are never touched.
    fn swap(
        &mut self,
        compositor: &Compositor,
        next: Option<(&ContainerVisual, f32)>,
        out: Fade,
        in_ms: u32,
    ) -> Result<()> {
        if out.ms == 0 && in_ms == 0 {
            self.clear()?;
            if let Some((visual, x)) = next {
                let holder = self.hold(compositor, visual, x)?;
                self.current = Some(holder);
            }
            return Ok(());
        }
        let is_running = |watch: &Option<Watch>| watch.as_ref().is_some_and(|w| !w.is_done());
        if let (Some(holder), Some((visual, x))) = (&self.current, next) {
            // Something still on its way in is replaced on the spot. Starting
            // again would keep a burst of toasts invisible until it ended.
            if is_running(&self.entering) || contains(holder, visual)? {
                return place(holder, visual, x);
            }
        }

        let leaves_something = self.current.is_some() || is_running(&self.leaving);
        if let Some(holder) = self.current.take() {
            self.entering = None;
            if is_running(&self.leaving) {
                // It was waiting for the one before it, so it was never seen.
                holder.Children()?.RemoveAll()?;
                self.layer.Children()?.Remove(&holder)?;
            } else {
                let gone = (self.layer.clone(), holder.clone());
                self.leaving = Some(Watch::start(
                    compositor,
                    || fade_to(compositor, &holder, 0.0, out),
                    move || {
                        let (layer, holder) = &gone;
                        let _ = holder.Children().and_then(|children| children.RemoveAll());
                        let _ = layer
                            .Children()
                            .and_then(|children| children.Remove(holder));
                    },
                )?);
            }
        }
        if let Some((visual, x)) = next {
            let holder = self.hold(compositor, visual, x)?;
            holder.SetOpacity(0.0)?;
            let wait = if leaves_something { out.ms } else { 0 };
            let fade = Fade {
                delay_ms: out.delay_ms.saturating_add(wait),
                ms: in_ms,
            };
            self.current = Some(holder.clone());
            self.entering = Some(Watch::start(
                compositor,
                || fade_to(compositor, &holder, 1.0, fade),
                || {},
            )?);
        }
        Ok(())
    }

    fn hold(
        &self,
        compositor: &Compositor,
        visual: &ContainerVisual,
        x: f32,
    ) -> Result<ContainerVisual> {
        let holder = compositor.CreateContainerVisual()?;
        holder.SetRelativeSizeAdjustment(Vector2::one())?;
        place(&holder, visual, x)?;
        self.layer.Children()?.InsertAtTop(&holder)?;
        Ok(holder)
    }
}

fn contains(holder: &ContainerVisual, visual: &ContainerVisual) -> Result<bool> {
    Ok(visual.Parent().is_ok_and(|parent| parent == *holder))
}

fn place(holder: &ContainerVisual, visual: &ContainerVisual, x: f32) -> Result<()> {
    holder.Children()?.RemoveAll()?;
    // A module may hand over a visual that is still leaving another holder.
    detach(visual)?;
    holder.SetOffset(Vector3::new(x, 0.0, 0.0))?;
    holder.Children()?.InsertAtTop(visual)?;
    Ok(())
}

fn detach(visual: &ContainerVisual) -> Result<()> {
    if let Ok(parent) = visual.Parent() {
        parent.Children()?.Remove(visual)?;
    }
    Ok(())
}

/// A batch of animations being watched. Dropping it unsubscribes.
struct Watch {
    batch: CompositionScopedBatch,
    token: i64,
    done: Arc<AtomicBool>,
}

impl Watch {
    /// Runs `animate` in a batch and calls `then` on the UI thread when the
    /// compositor has finished everything it started.
    fn start(
        compositor: &Compositor,
        animate: impl FnOnce() -> Result<()>,
        then: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let batch = compositor.CreateScopedBatch(CompositionBatchTypes::Animation)?;
        let started = animate();
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        let token = batch.Completed(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::Relaxed);
            then();
            Ok(())
        }));
        // Register before ending the scope, and end it even on failure so no
        // unrelated animation joins this batch.
        let ended = batch.End();
        started?;
        ended?;
        Ok(Self {
            batch,
            token: token?,
            done,
        })
    }

    fn is_done(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.batch.RemoveCompleted(self.token);
    }
}

/// `Period` for a DWM spring. Despite its name the DWM takes it as 1/ω, not as
/// the 2π/ω of one oscillation that `Spring` holds: measured frame by frame,
/// the raw value moves 2π times too slowly.
pub(super) fn dwm_period(spring: Spring) -> TimeSpan {
    ticks((spring.period_ms / TAU).max(1.0))
}

fn ticks(ms: f32) -> TimeSpan {
    TimeSpan {
        Duration: (ms * 10_000.0) as i64,
    }
}

/// Whole pixel where something `width` wide starts to be centred in `window`.
fn centred_x(window: f32, width: f32) -> f32 {
    ((window - width) * 0.5).round()
}

/// Takes the opacity of `visual` to `opacity` from its value at that moment.
fn fade_to(
    compositor: &Compositor,
    visual: &ContainerVisual,
    opacity: f32,
    fade: Fade,
) -> Result<()> {
    if fade.ms == 0 && fade.delay_ms == 0 {
        visual.StopAnimation(h!("Opacity"))?;
        visual.SetOpacity(opacity)?;
        return Ok(());
    }
    let animation = compositor.CreateScalarKeyFrameAnimation()?;
    // A keyframe animation lasts at least 1 ms.
    animation.SetDuration(ticks(fade.ms.max(1) as f32))?;
    animation.SetDelayTime(ticks(fade.delay_ms as f32))?;
    animation.InsertKeyFrameWithEasingFunction(
        1.0,
        opacity,
        &compositor.CreateLinearEasingFunction()?,
    )?;
    visual.StartAnimation(h!("Opacity"), &animation)?;
    Ok(())
}

/// Draws the two concave ears of a notch, each `ear` px, and puts them in
/// `root` with their tops on the screen edge.
fn build_ears(
    gfx: &Gfx,
    root: &ContainerVisual,
    ear: f32,
    left_color: Color,
    right_color: Color,
) -> Result<[Ear; 2]> {
    let side = ear.ceil() + EAR_TUCK;
    // `at` mirrors the drawing: `x` counts from the body outwards.
    let draw = |at: fn(f32, f32) -> f32, body: Color| -> Result<Ear> {
        let point = |x: f32, y: f32| Vector2::new(at(x, side), y);
        let brush = gfx.canvas(side as u32, side as u32, |canvas| {
            let dc = canvas.dc();
            let colour = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            };
            let (near, far) = (EAR_TUCK, EAR_TUCK + ear);
            // For translucent surfaces, avoid overlapping under the body so alpha never double-blends.
            let inner = if body.A < 255 { near } else { 0.0 };
            // SAFETY: The geometry, sink and brush outlive the drawing call.
            unsafe {
                let path = dc.GetFactory()?.CreatePathGeometry()?;
                let sink = path.Open()?;
                sink.BeginFigure(point(far, 0.0), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(point(inner, 0.0));
                sink.AddLine(point(inner, ear));
                sink.AddLine(point(near, ear));
                // A quarter circle centred outside, below the far corner:
                // vertical where it meets the body, horizontal at the edge.
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: point(near, ear * (1.0 - QUARTER)),
                    point2: point(far - ear * QUARTER, 0.0),
                    point3: point(far, 0.0),
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                sink.Close()?;
                let ink = dc.CreateSolidColorBrush(&colour, None)?;
                dc.FillGeometry(&path, &ink, None);
            }
            Ok(())
        })?;
        let sprite = gfx.compositor.CreateSpriteVisual()?;
        sprite.SetSize(Vector2::new(side, side))?;
        let ink = gfx.compositor.CreateColorBrushWithColor(body)?;
        let mask = gfx.compositor.CreateMaskBrush()?;
        mask.SetSource(&ink)?;
        mask.SetMask(&brush)?;
        sprite.SetBrush(&mask)?;
        sprite.SetOpacity(0.0)?;
        // Over the shape: the overlap hides the hairline where they meet.
        root.Children()?.InsertAtTop(&sprite)?;
        Ok(Ear {
            visual: sprite,
            ink,
            body,
        })
    };
    let left = draw(|x, side| side - x, left_color)?;
    // It shrinks towards the body, which is on its right.
    left.visual.SetCenterPoint(Vector3::new(side, 0.0, 0.0))?;
    let right = draw(|x, _| x, right_color)?;
    Ok([left, right])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::island::ids::MSG_MORPH_DONE;
    use pixel_core::island::{
        Speed,
        geometry::{HUD_WIDTH, NOTCH_PILL_HEIGHT, PILL_WIDTH, window_size},
        motion::{Motion, spring},
    };
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    use windows::core::IUnknown;
    const PILL: Target = Target::Pill { width: PILL_WIDTH };
    const CARD: Target = Target::Card { height: 167.0 };
    const FADE: Fade = Fade {
        delay_ms: 0,
        ms: 100,
    };
    const CUT: Fade = Fade { delay_ms: 0, ms: 0 };

    fn metrics(shape: Shape) -> Metrics {
        Metrics {
            shape,
            dpi: 1.5,
            zoom: 1.06,
            top_gap: 6.0,
            roundness: 1.0,
            open_zoom: 1.0,
        }
    }

    #[test]
    fn ears_show_only_on_a_notch_with_a_body() {
        let toast = Target::Toast {
            width: HUD_WIDTH,
            height: NOTCH_PILL_HEIGHT,
        };
        for target in [PILL, toast, CARD] {
            assert!(ears(Shape::Notch, target), "{target:?}");
        }
        for target in [Target::Strip, Target::Hidden] {
            assert!(!ears(Shape::Notch, target), "{target:?}");
        }
        for target in [PILL, toast, CARD, Target::Strip, Target::Hidden] {
            assert!(!ears(Shape::Island, target), "{target:?}");
        }
    }

    #[test]
    fn the_dwm_gets_the_inverse_of_omega() {
        // Opening has ω = 14.96 rad/s (§3.2): 66.8 ms, not the 420 ms of a
        // whole oscillation.
        let period = dwm_period(spring(Motion::Open, Speed::Normal, false));
        let expected = 10_000_000.0 / 14.96;
        assert!((period.Duration as f32 - expected).abs() < 100.0);
    }

    #[test]
    fn the_scene_builds_and_morphs_for_both_shapes() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let c = &gfx.compositor;
        let open = spring(Motion::Open, Speed::Normal, false);
        let close = spring(Motion::Close, Speed::Normal, false);
        for shape in [Shape::Island, Shape::Notch] {
            let metrics = metrics(shape);
            let window = window_size(metrics, 227.0);
            let mut scene = Scene::build(&gfx, metrics, window)?;
            let size = scene.root().Size()?;
            assert_eq!((size.X, size.Y), (window.0 as f32, window.1 as f32));

            let done = Some((HWND::default(), MSG_MORPH_DONE, 1));
            scene.morph(CARD, open, None)?;
            scene.morph(PILL, close, done)?;
            scene.morph(Target::Strip, close, done)?;
            scene.morph(Target::Hidden, close, None)?;
            let still = Spring {
                period_ms: 0.0,
                damping: 1.0,
            };
            scene.morph(PILL, still, done)?;

            let (one, two) = (c.CreateContainerVisual()?, c.CreateContainerVisual()?);
            for visual in [&one, &two] {
                visual.SetSize(Vector2::new(100.0, 40.0))?;
            }
            for fade in [FADE, CUT] {
                scene.set_face(Some(&one), fade)?;
                scene.set_face(Some(&two), fade)?;
                scene.set_face(Some(&two), fade)?;
                scene.set_face(None, fade)?;
                scene.set_face(None, fade)?;
                scene.set_tabs(Some(&one))?;
                scene.set_content(Some(&two), fade)?;
                scene.set_content(None, fade)?;
                scene.set_tabs(None)?;
                scene.fade(Layer::Face, false, fade)?;
                scene.fade(Layer::Card, true, fade)?;
            }
            let tint = |red: u8| -> Result<Tint> {
                let colour = Color {
                    A: 255,
                    R: red,
                    ..Default::default()
                };
                Ok(Tint {
                    brush: c.CreateColorBrush()?.cast()?,
                    corners: [colour; 2],
                })
            };
            let (brush, other) = (tint(90)?, tint(20)?);
            scene.set_tint(Some(&brush), 400)?;
            scene.set_tint(Some(&brush), 400)?;
            scene.set_tint(Some(&other), 400)?;
            scene.set_tint(None, 400)?;
            scene.set_tint(Some(&brush), 0)?;
            assert_eq!(scene.dim.Opacity()?, 1.0, "dark while closed");
            for ear in scene.ears.iter().flatten() {
                assert_eq!(ear.ink.Color()?.R, 90, "the ears go on with the tint");
            }
            scene.morph(CARD, still, None)?;
            assert_eq!(scene.dim.Opacity()?, 0.0, "clear when open");
            scene.set_tint(None, 0)?;
            for ear in scene.ears.iter().flatten() {
                assert_eq!(ear.ink.Color()?, ear.body);
            }
        }
        Ok(())
    }

    #[test]
    fn a_burst_of_faces_never_piles_up() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let metrics = metrics(Shape::Notch);
        let mut scene = Scene::build(&gfx, metrics, window_size(metrics, 227.0))?;
        let faces = scene.face.layer.Children()?;
        let visual = || -> Result<ContainerVisual> {
            let visual = gfx.compositor.CreateContainerVisual()?;
            visual.SetSize(Vector2::new(100.0, 40.0))?;
            Ok(visual)
        };
        scene.set_face(Some(&visual()?), CUT)?;
        assert_eq!(faces.Count()?, 1);
        scene.set_face(Some(&visual()?), CUT)?;
        assert_eq!(faces.Count()?, 1);
        // With a fade the old one stays until its batch completes, and a burst
        // of new ones takes over the entrance that is already running.
        for _ in 0..20 {
            scene.set_face(Some(&visual()?), FADE)?;
            assert_eq!(faces.Count()?, 2);
        }
        scene.set_face(None, FADE)?;
        assert_eq!(faces.Count()?, 1);
        scene.set_face(None, CUT)?;
        assert_eq!(faces.Count()?, 0);
        Ok(())
    }

    #[test]
    fn the_same_visual_can_come_back_while_it_leaves() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let metrics = metrics(Shape::Island);
        let mut scene = Scene::build(&gfx, metrics, window_size(metrics, 227.0))?;
        let pill = gfx.compositor.CreateContainerVisual()?;
        let toast = gfx.compositor.CreateContainerVisual()?;
        scene.set_face(Some(&pill), CUT)?;
        scene.set_face(Some(&toast), FADE)?;
        scene.set_face(Some(&pill), FADE)?;
        assert!(pill.Parent().is_ok());
        assert!(toast.Parent().is_err());
        Ok(())
    }

    /// References to `visual` that are not this one.
    fn holders(visual: &ContainerVisual) -> Result<u32> {
        let unknown: IUnknown = visual.cast()?;
        let raw = unknown.as_raw();
        // SAFETY: The extra reference is released at once; only the count is read.
        let count = unsafe {
            (unknown.vtable().AddRef)(raw);
            (unknown.vtable().Release)(raw)
        };
        // `visual` and `unknown`.
        Ok(count - 2)
    }

    #[test]
    fn a_dropped_scene_frees_its_visuals() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        for shape in [Shape::Island, Shape::Notch] {
            let metrics = metrics(shape);
            let mut scene = Scene::build(&gfx, metrics, window_size(metrics, 227.0))?;
            let open = spring(Motion::Open, Speed::Normal, false);
            scene.morph(PILL, open, Some((HWND::default(), MSG_MORPH_DONE, 1)))?;
            let face = gfx.compositor.CreateContainerVisual()?;
            scene.set_face(Some(&face), FADE)?;
            let body = scene.shape.clone();
            assert!(holders(&body)? > 0);
            drop(scene);
            assert_eq!(holders(&body)?, 0, "{shape:?}");
            // The module may keep its visual and hand it to the next scene.
            assert!(face.Parent().is_err());
        }
        Ok(())
    }
}
