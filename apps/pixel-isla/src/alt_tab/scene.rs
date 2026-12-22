//! The composition visual tree of the own Alt+Tab: a black veil over the whole
//! screen, one visual per window (its picture, or a dark card with the app's
//! icon while there is none) and the title of the chosen window. A card is
//! painted when its picture arrives or its frame changes; moving, tilting,
//! scaling and fading are visual properties, so an animation repaints nothing.

use anyhow::Result;
use pixel_core::alt_tab::{
    AltTabStyle, CARD_RADIUS, CardPlacement, FLIP_VIEW_DISTANCE, FRAME_STROKE, Layout, TITLE_SIZE,
};
use pixel_shell::icons::IconImage;
use windows::UI::{
    Color,
    Composition::{
        CompositionDrawingSurface, CompositionRoundedRectangleGeometry, ContainerVisual,
        SpriteVisual,
    },
};
use windows_numerics::{Matrix4x4, Vector2, Vector3};

use crate::gfx::{Canvas, Gfx, TextStyle};

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

const SCRIM: Color = rgba(0, 0, 0, 255);
const EMPTY_CARD: Color = rgba(36, 36, 41, 255);
const FRAME: Color = rgba(232, 232, 232, 255);
const TITLE_INK: Color = rgba(255, 255, 255, 255);
const EMPTY_INK: Color = rgba(236, 236, 240, 255);
/// Height in DIP of the strip the title is painted in.
const TITLE_STRIP: f32 = 44.0;

/// What one card shows.
#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub icon: Option<IconImage>,
    /// The picture of the window; `None` until it arrives (or for a minimized
    /// window, which has none): the card is then dark with the icon and name.
    pub image: Option<IconImage>,
    /// Size in pixels the card is painted at (its biggest on screen).
    pub size: (f32, f32),
}

struct CardVisual {
    /// Carries the place, the tilt, the fading and the round corners.
    holder: ContainerVisual,
    /// Black over the picture: the cards that are not chosen are darker.
    shade: SpriteVisual,
    corners: CompositionRoundedRectangleGeometry,
    surface: CompositionDrawingSurface,
    size: (u32, u32),
    /// What is painted: (has the picture, has the frame).
    painted: Option<(bool, bool)>,
}

pub struct SwitcherScene {
    gfx: Gfx,
    style: AltTabStyle,
    dpi: f32,
    root: ContainerVisual,
    scrim: SpriteVisual,
    cards_layer: ContainerVisual,
    title: SpriteVisual,
    title_surface: Option<CompositionDrawingSurface>,
    title_size: (u32, u32),
    titled: Option<usize>,
    cards: Vec<CardVisual>,
    window: (f32, f32),
    order: Vec<usize>,
}

/// Row-vector 4×4 matrices, as Composition takes them.
type M4 = [[f32; 4]; 4];

const IDENTITY: M4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

fn mul(a: &M4, b: &M4) -> M4 {
    let mut out = [[0.0; 4]; 4];
    for (row, out_row) in out.iter_mut().enumerate() {
        for (col, cell) in out_row.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[row][k] * b[k][col]).sum();
        }
    }
    out
}

fn translate(x: f32, y: f32) -> M4 {
    let mut m = IDENTITY;
    m[3][0] = x;
    m[3][1] = y;
    m
}

/// The transform that takes a card painted at `size` (origin at its top-left
/// corner) to its place: scaled to the placement, turned around its vertical
/// axis with perspective (the right side nearer for a positive `yaw`), turned
/// in the plane of the screen and moved to its centre.
#[must_use]
pub fn card_matrix(placement: &CardPlacement, size: (f32, f32), view_distance: f32) -> M4 {
    let (cx, cy) = placement.rect.centre();
    let (sx, sy) = (
        placement.rect.w / size.0.max(1.0),
        placement.rect.h / size.1.max(1.0),
    );
    let mut scale = IDENTITY;
    scale[0][0] = sx;
    scale[1][1] = sy;
    let (ys, yc) = placement.yaw.sin_cos();
    let mut yaw = IDENTITY;
    yaw[0][0] = yc;
    yaw[0][2] = ys;
    yaw[2][0] = -ys;
    yaw[2][2] = yc;
    // Nearer (z > 0) is bigger; then the depth is dropped: cards do not cut
    // into each other, the order of painting decides.
    let mut perspective = IDENTITY;
    if placement.yaw != 0.0 && view_distance > 1.0 {
        perspective[2][3] = -1.0 / view_distance;
    }
    perspective[2][2] = 0.0;
    let (zs, zc) = placement.angle.sin_cos();
    let mut turn = IDENTITY;
    turn[0][0] = zc;
    turn[0][1] = zs;
    turn[1][0] = -zs;
    turn[1][1] = zc;
    let mut m = translate(-size.0 * 0.5, -size.1 * 0.5);
    for step in [&scale, &yaw, &perspective, &turn, &translate(cx, cy)] {
        m = mul(&m, step);
    }
    m
}

/// Where the matrix puts a point of the card, in window pixels.
#[cfg(test)]
fn project(m: &M4, x: f32, y: f32) -> (f32, f32) {
    let w = x * m[0][3] + y * m[1][3] + m[3][3];
    (
        (x * m[0][0] + y * m[1][0] + m[3][0]) / w,
        (x * m[0][1] + y * m[1][1] + m[3][1]) / w,
    )
}

fn to_numerics(m: &M4) -> Matrix4x4 {
    Matrix4x4 {
        M11: m[0][0],
        M12: m[0][1],
        M13: m[0][2],
        M14: m[0][3],
        M21: m[1][0],
        M22: m[1][1],
        M23: m[1][2],
        M24: m[1][3],
        M31: m[2][0],
        M32: m[2][1],
        M33: m[2][2],
        M34: m[2][3],
        M41: m[3][0],
        M42: m[3][1],
        M43: m[3][2],
        M44: m[3][3],
    }
}

impl SwitcherScene {
    pub fn new(gfx: &Gfx, style: AltTabStyle, dpi: f32) -> Result<Self> {
        let c = &gfx.compositor;
        let root = c.CreateContainerVisual()?;
        let scrim = c.CreateSpriteVisual()?;
        scrim.SetBrush(&c.CreateColorBrushWithColor(SCRIM)?)?;
        scrim.SetOpacity(0.0)?;
        let cards_layer = c.CreateContainerVisual()?;
        let title = c.CreateSpriteVisual()?;
        let children = root.Children()?;
        children.InsertAtTop(&scrim)?;
        children.InsertAtTop(&cards_layer)?;
        children.InsertAtTop(&title)?;
        Ok(Self {
            gfx: gfx.clone(),
            style,
            dpi,
            root,
            scrim,
            cards_layer,
            title,
            title_surface: None,
            title_size: (0, 0),
            titled: None,
            cards: Vec::new(),
            window: (0.0, 0.0),
            order: Vec::new(),
        })
    }

    pub fn root(&self) -> &ContainerVisual {
        &self.root
    }

    /// Sizes the parts that span the window (the whole monitor).
    pub fn set_window(&mut self, width: f32, height: f32) -> Result<()> {
        if self.window == (width, height) && self.title_surface.is_some() {
            return Ok(());
        }
        self.window = (width, height);
        let size = Vector2::new(width, height);
        self.root.SetSize(size)?;
        self.scrim.SetSize(size)?;
        self.cards_layer.SetSize(size)?;
        let (w, h) = (
            (width * 0.86).ceil().max(1.0) as u32,
            (TITLE_STRIP * self.dpi).ceil().max(1.0) as u32,
        );
        let (surface, brush) = self.gfx.create_drawing_surface(w, h)?;
        self.title.SetSize(Vector2::new(w as f32, h as f32))?;
        self.title.SetBrush(&brush)?;
        self.title_surface = Some(surface);
        self.title_size = (w, h);
        self.titled = None;
        Ok(())
    }

    /// One card visual per item, not yet painted.
    pub fn set_items(&mut self, items: &[Item]) -> Result<()> {
        let children = self.cards_layer.Children()?;
        children.RemoveAll()?;
        self.cards.clear();
        self.order.clear();
        self.titled = None;
        for item in items {
            let (w, h) = (
                item.size.0.ceil().max(1.0) as u32,
                item.size.1.ceil().max(1.0) as u32,
            );
            let (surface, brush) = self.gfx.create_drawing_surface(w, h)?;
            let c = &self.gfx.compositor;
            let size = Vector2::new(w as f32, h as f32);
            let holder = c.CreateContainerVisual()?;
            holder.SetSize(size)?;
            holder.SetOpacity(0.0)?;
            let corners = c.CreateRoundedRectangleGeometry()?;
            corners.SetSize(size)?;
            holder.SetClip(&c.CreateGeometricClipWithGeometry(&corners)?)?;
            let sprite = c.CreateSpriteVisual()?;
            sprite.SetSize(size)?;
            sprite.SetBrush(&brush)?;
            let shade = c.CreateSpriteVisual()?;
            shade.SetSize(size)?;
            shade.SetBrush(&c.CreateColorBrushWithColor(SCRIM)?)?;
            shade.SetOpacity(0.0)?;
            let inside = holder.Children()?;
            inside.InsertAtTop(&sprite)?;
            inside.InsertAtTop(&shade)?;
            children.InsertAtTop(&holder)?;
            self.cards.push(CardVisual {
                holder,
                shade,
                corners,
                surface,
                size: (w, h),
                painted: None,
            });
        }
        Ok(())
    }

    /// The picture of a card arrived: it is painted at the next `apply`.
    pub fn picture_changed(&mut self, index: usize) {
        if let Some(card) = self.cards.get_mut(index) {
            card.painted = None;
        }
    }

    /// Places every card, the veil and the title, and repaints what changed.
    pub fn apply(&mut self, layout: &Layout, items: &[Item], selected: usize) -> Result<()> {
        let dpi = self.dpi;
        let view = FLIP_VIEW_DISTANCE * self.window.0;
        self.scrim.SetOpacity(layout.scrim.clamp(0.0, 1.0))?;
        for placement in &layout.cards {
            let (Some(card), Some(item)) = (
                self.cards.get_mut(placement.index),
                items.get(placement.index),
            ) else {
                continue;
            };
            let want = (item.image.is_some(), placement.focus > 0.5);
            if card.painted != Some(want) {
                let size = (card.size.0 as f32, card.size.1 as f32);
                self.gfx
                    .redraw_canvas(&card.surface, |k| paint_card(k, item, size, want.1, dpi))?;
                // The chosen card is a sharp rectangle; the others have round corners.
                let radius = if want.1 { 0.0 } else { CARD_RADIUS * dpi };
                card.corners.SetCornerRadius(Vector2::new(radius, radius))?;
                card.painted = Some(want);
            }
            let size = (card.size.0 as f32, card.size.1 as f32);
            card.holder
                .SetTransformMatrix(to_numerics(&card_matrix(placement, size, view)))?;
            card.holder.SetOpacity(placement.opacity.clamp(0.0, 1.0))?;
            card.shade.SetOpacity(placement.shade.clamp(0.0, 1.0))?;
        }
        // Back to front, only when the order changed.
        let order: Vec<usize> = layout.cards.iter().map(|c| c.index).collect();
        if order != self.order {
            let children = self.cards_layer.Children()?;
            for index in &order {
                if let Some(card) = self.cards.get(*index) {
                    children.Remove(&card.holder)?;
                    children.InsertAtTop(&card.holder)?;
                }
            }
            self.order = order;
        }
        if self.titled != Some(selected)
            && let (Some(surface), Some(item)) = (&self.title_surface, items.get(selected))
        {
            let (w, h) = (self.title_size.0 as f32, self.title_size.1 as f32);
            self.gfx
                .redraw_canvas(surface, |k| paint_title(k, &item.title, w, h, dpi))?;
            self.titled = Some(selected);
        }
        self.title.SetOffset(Vector3::new(
            (layout.title.0 - self.title_size.0 as f32 * 0.5).round(),
            (layout.title.1 - self.title_size.1 as f32 * 0.5).round(),
            0.0,
        ))?;
        self.title
            .SetOpacity(layout.title_opacity.clamp(0.0, 1.0))?;
        let _ = self.style;
        Ok(())
    }
}

fn paint_title(k: &Canvas<'_>, title: &str, w: f32, h: f32, dpi: f32) -> Result<()> {
    let style = TextStyle {
        size: TITLE_SIZE * dpi,
        bold: true,
        mono: false,
        color: TITLE_INK,
    };
    let (tw, th) = k.measure(title, style, w)?;
    k.text(title, style, ((w - tw) * 0.5).max(0.0), (h - th) * 0.5, w)?;
    Ok(())
}

fn paint_card(
    k: &Canvas<'_>,
    item: &Item,
    (w, h): (f32, f32),
    framed: bool,
    dpi: f32,
) -> Result<()> {
    // Painted square: the clip of the visual rounds the corners.
    if let Some(image) = &item.image {
        k.image(image, 0.0, 0.0, w, h, 0.0)?;
    } else {
        k.fill_rounded(0.0, 0.0, w, h, 0.0, EMPTY_CARD)?;
        // A window without a picture: its icon and its name.
        let icon = (56.0 * dpi).min(h * 0.3);
        let style = TextStyle {
            size: 15.0 * dpi,
            bold: true,
            mono: false,
            color: EMPTY_INK,
        };
        let max_w = (w - 32.0 * dpi).max(20.0);
        let (tw, th) = k.measure(&item.title, style, max_w)?;
        let gap = 12.0 * dpi;
        let top = (h - icon - gap - th) * 0.5;
        if let Some(image) = &item.icon {
            k.image(image, (w - icon) * 0.5, top, icon, icon, 0.0)?;
        }
        k.text(
            &item.title,
            style,
            ((w - tw) * 0.5).max(16.0 * dpi),
            top + icon + gap,
            max_w,
        )?;
    }
    if framed {
        let stroke = (FRAME_STROKE * dpi).max(1.0);
        k.stroke_rounded(
            stroke * 0.5,
            stroke * 0.5,
            w - stroke,
            h - stroke,
            0.0,
            stroke,
            FRAME,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use pixel_core::alt_tab::{Rect, layout};

    use super::*;

    fn near(a: (f32, f32), b: (f32, f32), tol: f32) -> bool {
        (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol
    }

    fn card(rect: Rect, angle: f32, yaw: f32) -> CardPlacement {
        CardPlacement {
            index: 0,
            rect,
            angle,
            yaw,
            opacity: 1.0,
            shade: 0.0,
            z: 0.0,
            selected: true,
            focus: 1.0,
        }
    }

    #[test]
    fn an_upright_card_lands_exactly_on_its_rectangle() {
        let rect = Rect {
            x: 300.0,
            y: 200.0,
            w: 400.0,
            h: 250.0,
        };
        // Painted at twice the size it is shown.
        let m = card_matrix(&card(rect, 0.0, 0.0), (800.0, 500.0), 2000.0);
        assert!(near(project(&m, 0.0, 0.0), (300.0, 200.0), 0.01));
        assert!(near(project(&m, 800.0, 500.0), (700.0, 450.0), 0.01));
        assert!(near(project(&m, 400.0, 250.0), (500.0, 325.0), 0.01));
    }

    #[test]
    fn a_tilted_card_turns_clockwise_around_its_centre() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 100.0,
        };
        let quarter = std::f32::consts::FRAC_PI_2;
        let m = card_matrix(&card(rect, quarter, 0.0), (200.0, 100.0), 2000.0);
        // The centre stays; the middle of the right side goes straight down.
        assert!(near(project(&m, 100.0, 50.0), (100.0, 50.0), 0.01));
        assert!(near(project(&m, 200.0, 50.0), (100.0, 150.0), 0.01));
        // The same tilt the hit test of the layout undoes.
        let l = layout(AltTabStyle::Fan, &[1.6; 5], 2, 2.0, 1.0, (2560.0, 1440.0));
        let side = l
            .cards
            .iter()
            .find(|c| c.index == 3)
            .copied()
            .unwrap_or(l.cards[0]);
        let m = card_matrix(&side, (side.rect.w, side.rect.h), 2000.0);
        let corner = project(&m, side.rect.w * 0.02, side.rect.h * 0.02);
        assert_eq!(
            pixel_core::alt_tab::hit_test(&[side], corner.0, corner.1),
            Some(3)
        );
    }

    #[test]
    fn flip_3d_shows_the_right_side_taller_as_in_the_recording() {
        // Front card of the recording: 1229 px wide; left side 662 px tall,
        // right side 779 px (ratio 0.85).
        let l = layout(
            AltTabStyle::Flip3d,
            &[16.0 / 9.0; 4],
            0,
            0.0,
            1.0,
            (2560.0, 1440.0),
        );
        let front = l
            .cards
            .iter()
            .find(|c| c.index == 0)
            .copied()
            .unwrap_or(l.cards[0]);
        let (w, h) = (front.rect.w, front.rect.h);
        let m = card_matrix(&front, (w, h), FLIP_VIEW_DISTANCE * 2560.0);
        let left = project(&m, 0.0, h).1 - project(&m, 0.0, 0.0).1;
        let right = project(&m, w, h).1 - project(&m, w, 0.0).1;
        assert!(right > left, "{left} {right}");
        let ratio = left / right;
        assert!((ratio - 0.85).abs() < 0.03, "{ratio}");
        // The top side rises towards the right, the bottom one falls.
        assert!(project(&m, w, 0.0).1 < project(&m, 0.0, 0.0).1);
        assert!(project(&m, w, h).1 > project(&m, 0.0, h).1);
    }
}
