//! Pure geometry, timing and selection model of Pixel Isla's own Alt+Tab
//! (Fan, Ring and Flip 3D).
//!
//! Every number comes from reference recordings (2560×1440, one photo
//! every ~30 ms), measured as a share of the screen so other sizes scale alike:
//!
//! - All three styles cover the whole screen with a black veil of 55 % and show
//!   the windows themselves (no panel, no header), each keeping its own
//!   proportions, with the title of the chosen one in white near the bottom.
//! - Fan: a hand of cards on a circle of radius 1.32 × the screen height whose
//!   centre lies below the screen. The chosen card stands upright in the middle,
//!   lifted and bigger; its neighbours tilt 14° and each further card 8° more.
//! - Ring: cards facing the viewer on a ring seen from slightly above; the far
//!   side is higher, smaller and dimmer.
//! - Flip 3D: a pile turned 20° that recedes up and to the left; the front card
//!   leaves towards the viewer and comes back at the end of the pile.
//!
//! Opening takes about 300 ms, closing about 280 ms and a change of selection
//! about 350 ms, eased.

/// Which arrangement the cards take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AltTabStyle {
    /// A hand of playing cards across the screen.
    #[default]
    Fan,
    /// Cards on a ring that turns.
    Ring,
    /// A tilted pile that flips through the windows.
    Flip3d,
}

/// Opacity of the black veil over the desktop (measured: text behind keeps
/// 44.5 % of its brightness).
pub const SCRIM_OPACITY: f32 = 0.555;
/// Centre of the title, as a share of the screen height.
pub const TITLE_Y: f32 = 0.892;
/// Title size in DIP (the capitals are about 20 px tall at 125 %).
pub const TITLE_SIZE: f32 = 23.0;
/// Thickness in DIP of the light frame of the chosen card.
pub const FRAME_STROKE: f32 = 1.6;
/// Corner radius in DIP of the cards.
pub const CARD_RADIUS: f32 = 14.0;
/// Proportions of a card whose window gives none (width / height).
pub const DEFAULT_ASPECT: f32 = 1.6;
/// Time constant of the glide between two selections: 99 % done in ~350 ms.
pub const VISUAL_TAU_MS: f32 = 76.0;

// Fan.
const FAN_BOX: (f32, f32) = (0.30, 0.42);
const FAN_CENTRE_Y: f32 = 0.45;
/// How far above the arc the chosen card stands, share of the height.
const FAN_LIFT: f32 = 0.058;
const FAN_RADIUS: f32 = 1.32;
const FAN_FIRST_DEG: f32 = 14.0;
const FAN_STEP_DEG: f32 = 8.0;
const FAN_SIDE_SCALE: f32 = 0.70;
const FAN_SIDE_SHADE: f32 = 0.22;

// Ring.
const RING_BOX: (f32, f32) = (0.34, 0.44);
const RING_CENTRE_Y: f32 = 0.52;
const RING_RADIUS_X: f32 = 0.29;
const RING_RISE: f32 = 0.294;

// Flip 3D.
const FLIP_BOX: (f32, f32) = (0.48, 0.56);
const FLIP_CENTRE: (f32, f32) = (0.595, 0.565);
const FLIP_RECEDE: (f32, f32) = (0.37, 0.45);
const FLIP_DEPTH_STEP: f32 = 0.2;
/// The pile is turned this much around the vertical axis (right side nearer).
pub const FLIP_YAW_DEG: f32 = 20.0;
/// Distance of the viewer for the perspective, share of the screen width.
pub const FLIP_VIEW_DISTANCE: f32 = 1.03;
const FLIP_VISIBLE: f32 = 8.0;

/// Milliseconds of the entrance and of the exit.
#[must_use]
pub const fn enter_ms(_style: AltTabStyle) -> f32 {
    300.0
}

#[must_use]
pub const fn exit_ms(_style: AltTabStyle) -> f32 {
    280.0
}

/// An axis-aligned rectangle in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    #[must_use]
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    #[must_use]
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    #[must_use]
    pub fn centre(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// One card, in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardPlacement {
    /// Index into the window list.
    pub index: usize,
    /// The card before it is turned, centred where it is drawn.
    pub rect: Rect,
    /// Turn in the plane of the screen around the card's centre, in radians,
    /// clockwise (the Fan).
    pub angle: f32,
    /// Turn around the card's vertical axis, in radians (Flip 3D).
    pub yaw: f32,
    /// `0.0..=1.0`: how solid the card is (it fades only while it appears,
    /// leaves or crosses the far end of the list).
    pub opacity: f32,
    /// `0.0..=1.0`: how much black lies over the card. The cards that are not
    /// chosen are darker, never see-through.
    pub shade: f32,
    /// Higher is closer to the viewer and painted later.
    pub z: f32,
    pub selected: bool,
    /// `1.0` on the chosen card at rest, `0.0` on the others: how much of the
    /// light frame shows while the selection glides.
    pub focus: f32,
}

/// Everything the overlay needs for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// The overlay window: the whole monitor.
    pub window: Rect,
    /// Opacity of the black veil.
    pub scrim: f32,
    /// Centre of the title of the chosen window.
    pub title: (f32, f32),
    /// Opacity of the title.
    pub title_opacity: f32,
    /// Back to front.
    pub cards: Vec<CardPlacement>,
}

/// Smooth ease-out cubic, `0.0` at the start and `1.0` once `ms` has passed.
#[must_use]
pub fn enter_progress(style: AltTabStyle, elapsed_ms: f32) -> f32 {
    let total = enter_ms(style);
    if elapsed_ms <= 0.0 {
        return 0.0;
    }
    let t = (elapsed_ms / total).clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// `1.0` while fully visible, falling to `0.0` over the exit time.
#[must_use]
pub fn exit_progress(style: AltTabStyle, elapsed_ms: f32) -> f32 {
    let total = exit_ms(style);
    if total <= 0.0 || elapsed_ms >= total {
        return 0.0;
    }
    if elapsed_ms <= 0.0 {
        return 1.0;
    }
    let t = elapsed_ms / total;
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// The biggest size with proportions `aspect` (width / height) inside a box.
#[must_use]
pub fn fit(aspect: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(0.4, 3.2)
    } else {
        DEFAULT_ASPECT
    };
    if max_w / max_h > aspect {
        (max_h * aspect, max_h)
    } else {
        (max_w, max_w / aspect)
    }
}

/// The biggest a card of this style is ever drawn (the chosen one, at rest):
/// the size its picture is painted at.
#[must_use]
pub fn full_size(style: AltTabStyle, aspect: f32, (screen_w, screen_h): (f32, f32)) -> (f32, f32) {
    let (w, h) = match style {
        AltTabStyle::Fan => FAN_BOX,
        AltTabStyle::Ring => RING_BOX,
        AltTabStyle::Flip3d => FLIP_BOX,
    };
    fit(aspect, w * screen_w, h * screen_h)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Placement of the cards on a monitor of `screen_w` × `screen_h` pixels.
///
/// - `aspects`: width / height of each window, in the order of the list.
/// - `visual_pos`: the focus as a float (equals `selected` at rest); the cards
///   glide with it.
/// - `enter`: `0.0..=1.0` visibility of the entrance or exit.
#[must_use]
pub fn layout(
    style: AltTabStyle,
    aspects: &[f32],
    selected: usize,
    visual_pos: f32,
    enter: f32,
    (screen_w, screen_h): (f32, f32),
) -> Layout {
    let count = aspects.len();
    let window = Rect {
        x: 0.0,
        y: 0.0,
        w: screen_w.max(0.0),
        h: screen_h.max(0.0),
    };
    let enter = enter.clamp(0.0, 1.0);
    let mut out = Layout {
        window,
        scrim: SCRIM_OPACITY * enter,
        title: (screen_w * 0.5, screen_h * TITLE_Y),
        title_opacity: enter,
        cards: Vec::new(),
    };
    if count == 0 || screen_w <= 0.0 || screen_h <= 0.0 {
        return out;
    }
    let selected = selected.min(count - 1);
    // The whole arrangement rises a little while it fades in.
    let rise = (1.0 - enter) * 0.09 * screen_h;
    out.cards = aspects
        .iter()
        .enumerate()
        .map(|(i, &aspect)| {
            let mut card = match style {
                AltTabStyle::Fan => fan_card(i, count, aspect, visual_pos, screen_w, screen_h),
                AltTabStyle::Ring => ring_card(i, count, aspect, visual_pos, screen_w, screen_h),
                AltTabStyle::Flip3d => flip_card(i, count, aspect, visual_pos, screen_w, screen_h),
            };
            card.rect.y += rise;
            card.opacity = (card.opacity * enter).clamp(0.0, 1.0);
            card.selected = i == selected;
            card
        })
        .collect();
    sort_back_to_front(&mut out.cards);
    out
}

fn placed(index: usize, centre: (f32, f32), size: (f32, f32)) -> CardPlacement {
    CardPlacement {
        index,
        rect: Rect {
            x: centre.0 - size.0 * 0.5,
            y: centre.1 - size.1 * 0.5,
            w: size.0,
            h: size.1,
        },
        angle: 0.0,
        yaw: 0.0,
        opacity: 1.0,
        shade: 0.0,
        z: 0.0,
        selected: false,
        focus: 0.0,
    }
}

/// Fades a card out as it nears the far end of the list, where it jumps from
/// one side to the other.
fn wrap_fade(distance: f32, count: usize) -> f32 {
    if count <= 2 {
        return 1.0;
    }
    ((count as f32 * 0.5 - distance) / 0.5).clamp(0.0, 1.0)
}

fn fan_card(i: usize, count: usize, aspect: f32, pos: f32, sw: f32, sh: f32) -> CardPlacement {
    let rel = wrapped(i as f32 - pos, count);
    let distance = rel.abs();
    let near = distance.min(1.0);
    let degrees = FAN_FIRST_DEG * near + FAN_STEP_DEG * (distance - 1.0).max(0.0);
    let theta = degrees.to_radians().copysign(rel);
    let radius = FAN_RADIUS * sh;
    let scale = lerp(1.0, FAN_SIDE_SCALE, near);
    let size = fit(aspect, FAN_BOX.0 * sw * scale, FAN_BOX.1 * sh * scale);
    let centre = (
        sw * 0.5 + radius * theta.sin(),
        (FAN_CENTRE_Y + FAN_LIFT * near) * sh + radius * (1.0 - theta.cos()),
    );
    let mut card = placed(i, centre, size);
    card.angle = theta;
    card.opacity = wrap_fade(distance, count);
    card.shade = FAN_SIDE_SHADE * near;
    // The chosen card on top, then the nearer over the farther.
    card.z = -distance;
    card.focus = 1.0 - near;
    card
}

fn ring_card(i: usize, count: usize, aspect: f32, pos: f32, sw: f32, sh: f32) -> CardPlacement {
    let rel = wrapped(i as f32 - pos, count);
    let distance = rel.abs();
    let near = distance.min(1.0);
    let theta = rel * (std::f32::consts::TAU / count.max(3) as f32);
    // 0 at the front of the ring, 1 at the back.
    let depth = (1.0 - theta.cos()) * 0.5;
    let side = theta.sin();
    let scale = lerp(1.0, 0.80 - 0.30 * depth, near);
    let size = fit(aspect, RING_BOX.0 * sw * scale, RING_BOX.1 * sh * scale);
    let centre = (
        sw * 0.5 + RING_RADIUS_X * sw * side.abs().powf(0.7).copysign(side),
        RING_CENTRE_Y * sh - RING_RISE * sh * (depth * std::f32::consts::FRAC_PI_2).sin(),
    );
    let mut card = placed(i, centre, size);
    card.shade = (0.15 + 0.40 * depth) * near;
    card.z = -depth - distance * 0.001;
    card.focus = 1.0 - near;
    card
}

fn flip_card(i: usize, count: usize, aspect: f32, pos: f32, sw: f32, sh: f32) -> CardPlacement {
    let n = count as f32;
    let raw = (i as f32 - pos).rem_euclid(n);
    // A card that just left the front flies towards the viewer and fades, then
    // appears at the end of the pile.
    let (slot, fade) = if count > 1 && raw > n - 1.0 {
        let gone = n - raw;
        if gone < 0.5 {
            (-gone * 1.4, 1.0 - gone * 2.0)
        } else {
            (n - 1.0, gone * 2.0 - 1.0)
        }
    } else {
        (raw, 1.0)
    };
    let scale = 1.0 / (1.0 + FLIP_DEPTH_STEP * slot);
    let back = 1.0 - scale;
    let size = fit(aspect, FLIP_BOX.0 * sw * scale, FLIP_BOX.1 * sh * scale);
    let centre = (
        (FLIP_CENTRE.0 - FLIP_RECEDE.0 * back) * sw,
        (FLIP_CENTRE.1 - FLIP_RECEDE.1 * back) * sh,
    );
    let mut card = placed(i, centre, size);
    card.yaw = FLIP_YAW_DEG.to_radians();
    card.opacity = fade * (FLIP_VISIBLE - slot).clamp(0.0, 1.0);
    card.shade = (0.10 * slot.max(0.0)).min(0.7);
    card.z = -slot;
    card.focus = (1.0 - slot.abs()).clamp(0.0, 1.0) * fade;
    card
}

fn wrapped(raw: f32, count: usize) -> f32 {
    if count <= 2 {
        return raw;
    }
    let n = count as f32;
    let mut w = raw.rem_euclid(n);
    if w > n * 0.5 {
        w -= n;
    }
    w
}

fn sort_back_to_front(cards: &mut [CardPlacement]) {
    cards.sort_by(|a, b| {
        a.z.partial_cmp(&b.z)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.index.cmp(&a.index))
    });
}

/// The topmost visible card under `(x, y)`, in window pixels. A tilted card is
/// tested in its own turned frame.
#[must_use]
pub fn hit_test(cards: &[CardPlacement], x: f32, y: f32) -> Option<usize> {
    cards.iter().rev().find_map(|c| {
        if c.opacity < 0.05 {
            return None;
        }
        let (cx, cy) = c.rect.centre();
        let (dx, dy) = (x - cx, y - cy);
        let (sin, cos) = (-c.angle).sin_cos();
        let (lx, ly) = (dx * cos - dy * sin, dx * sin + dy * cos);
        c.rect.contains(cx + lx, cy + ly).then_some(c.index)
    })
}

/// Pure selection model of one Alt+Tab session.
#[derive(Clone, Debug, Default)]
pub struct SwitcherSession<T> {
    pub items: Vec<T>,
    pub selected: usize,
    pub visual_pos: f32,
}

impl<T> SwitcherSession<T> {
    /// Like Windows: when the first window is the one in front, the second (the
    /// one used before) is selected at once. When nothing from the list is in
    /// front, as in the recording, the first is (`skip_current` is `false`).
    #[must_use]
    pub fn open(items: Vec<T>, skip_current: bool) -> Self {
        let selected = usize::from(skip_current && items.len() > 1);
        Self {
            items,
            selected,
            visual_pos: selected as f32,
        }
    }

    pub fn step(&mut self, delta: isize) {
        let n = self.items.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
    }

    pub fn select(&mut self, index: usize) {
        if index < self.items.len() {
            self.selected = index;
        }
    }

    pub fn remove(&mut self, index: usize) -> Option<T> {
        if index >= self.items.len() {
            return None;
        }
        let removed = self.items.remove(index);
        if self.items.is_empty() {
            self.selected = 0;
            self.visual_pos = 0.0;
        } else if self.selected >= self.items.len() || index < self.selected {
            self.selected = self.selected.saturating_sub(1).min(self.items.len() - 1);
            self.visual_pos = self.selected as f32;
        }
        Some(removed)
    }

    /// Moves the float focus towards the selection. `true` while it still moves.
    pub fn tick_visual(&mut self, dt_ms: f32) -> bool {
        let target = self.selected as f32;
        let diff = target - self.visual_pos;
        if diff.abs() < 0.004 {
            self.visual_pos = target;
            return false;
        }
        let factor = 1.0 - (-dt_ms / VISUAL_TAU_MS).exp();
        self.visual_pos += diff * factor;
        true
    }

    #[must_use]
    pub fn selected_item(&self) -> Option<&T> {
        self.items.get(self.selected)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const SCREEN: (f32, f32) = (2560.0, 1440.0);

    fn near(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    fn by_index(l: &Layout) -> Vec<CardPlacement> {
        let mut cards = l.cards.clone();
        cards.sort_by_key(|c| c.index);
        cards
    }

    #[test]
    fn the_fan_matches_the_recording_at_2560_by_1440() {
        // Nine windows, the second chosen; the first is a 657×605 window.
        let mut aspects = vec![1.6; 9];
        aspects[1] = 657.0 / 605.0;
        let l = layout(AltTabStyle::Fan, &aspects, 1, 1.0, 1.0, SCREEN);
        assert_eq!(l.window.w, 2560.0);
        assert!(near(l.scrim, 0.555, 0.001));
        // Title centred at y 1285.
        assert!(near(l.title.0, 1280.0, 1.0) && near(l.title.1, 1285.0, 3.0));
        let cards = by_index(&l);
        // The chosen card: upright, 657×605, centred at (1280, 650).
        let chosen = cards[1];
        assert!(chosen.selected && chosen.angle == 0.0 && chosen.focus == 1.0);
        assert!(near(chosen.rect.w, 657.0, 3.0) && near(chosen.rect.h, 605.0, 3.0));
        let (cx, cy) = chosen.rect.centre();
        assert!(near(cx, 1280.0, 1.0) && near(cy, 650.0, 4.0), "{cx} {cy}");
        // Measured centres of the three cards to its left: (810,789), (578,873)
        // and (317,986), tilted about 14°, 22° and 30° anticlockwise.
        for (index, (x, y), degrees) in [
            (0, (810.0, 789.0), -14.0),
            (8, (578.0, 873.0), -22.0),
            (7, (317.0, 986.0), -30.0),
        ] {
            let c = cards[index];
            let (cx, cy) = c.rect.centre();
            assert!(near(cx, x, 30.0) && near(cy, y, 30.0), "{index}: {cx} {cy}");
            assert!(near(c.angle.to_degrees(), degrees, 0.5), "{index}");
            assert!(!c.selected && c.focus == 0.0 && c.opacity == 1.0 && c.shade > 0.2);
        }
        // The right side mirrors the left.
        let (lx, ly) = cards[0].rect.centre();
        let (rx, ry) = cards[2].rect.centre();
        assert!(near(lx + rx, 2560.0, 1.0) && near(ly, ry, 1.0));
        assert!(near(cards[2].angle, -cards[0].angle, 0.001));
        // The chosen card is painted last, the nearer ones over the farther.
        let order: Vec<usize> = l.cards.iter().map(|c| c.index).collect();
        assert_eq!(order.last(), Some(&1));
        let at = |i: usize| order.iter().position(|&x| x == i).unwrap();
        assert!(at(0) > at(8) && at(8) > at(7) && at(2) > at(3));
    }

    #[test]
    fn cards_keep_the_proportions_of_their_windows() {
        for style in [AltTabStyle::Fan, AltTabStyle::Ring, AltTabStyle::Flip3d] {
            let aspects = [16.0 / 9.0, 0.9, 1.3];
            let l = layout(style, &aspects, 0, 0.0, 1.0, SCREEN);
            for c in &l.cards {
                assert!(
                    near(c.rect.w / c.rect.h, aspects[c.index], 0.01),
                    "{style:?} {}",
                    c.index
                );
            }
        }
        // A maximized window in the Fan: 770×433, as measured.
        let l = layout(AltTabStyle::Fan, &[16.0 / 9.0], 0, 0.0, 1.0, SCREEN);
        assert!(near(l.cards[0].rect.w, 768.0, 3.0) && near(l.cards[0].rect.h, 432.0, 3.0));
        // A window without a size gets the default proportions.
        assert_eq!(fit(0.0, 160.0, 400.0), (160.0, 100.0));
        assert_eq!(fit(f32::NAN, 1600.0, 100.0), (160.0, 100.0));
    }

    #[test]
    fn the_ring_matches_the_recording() {
        let mut aspects = vec![1.6; 8];
        aspects[0] = 686.0 / 637.0;
        let l = layout(AltTabStyle::Ring, &aspects, 0, 0.0, 1.0, SCREEN);
        let cards = by_index(&l);
        // Front card 686×637 centred at (1280, 748).
        let front = cards[0];
        assert!(near(front.rect.w, 686.0, 4.0) && near(front.rect.h, 634.0, 4.0));
        let (cx, cy) = front.rect.centre();
        assert!(near(cx, 1280.0, 1.0) && near(cy, 749.0, 3.0));
        // The far side is about 424 px higher, smaller and dimmer, in the middle.
        let back = cards[4];
        let (bx, by) = back.rect.centre();
        assert!(near(bx, 1280.0, 1.0) && near(cy - by, 424.0, 6.0), "{by}");
        assert!(back.rect.h < front.rect.h * 0.6 && back.shade > 0.5 && front.shade == 0.0);
        // The neighbours sit to the sides, a little higher, facing the viewer.
        let (nx, ny) = cards[1].rect.centre();
        assert!(nx > 1280.0 + 500.0 && ny < cy && ny > by);
        assert!(cards.iter().all(|c| c.angle == 0.0 && c.yaw == 0.0));
        assert_eq!(l.cards.last().map(|c| c.index), Some(0));
        assert_eq!(l.cards.first().map(|c| c.index), Some(4));
    }

    #[test]
    fn flip_3d_is_a_turned_pile_that_recedes_up_and_left() {
        let l = layout(AltTabStyle::Flip3d, &[16.0 / 9.0; 6], 0, 0.0, 1.0, SCREEN);
        let cards = by_index(&l);
        // Front card: 1229 px wide, centred near (1523, 814).
        let front = cards[0];
        let (fx, fy) = front.rect.centre();
        assert!(near(front.rect.w, 1229.0, 3.0), "{}", front.rect.w);
        assert!(near(fx, 1523.0, 15.0) && near(fy, 814.0, 15.0), "{fx} {fy}");
        assert!(front.selected && front.focus == 1.0);
        for pair in cards.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(b.rect.w < a.rect.w, "smaller behind");
            assert!(b.rect.centre().0 < a.rect.centre().0, "to the left");
            assert!(b.rect.centre().1 < a.rect.centre().1, "higher");
            assert!(b.shade > a.shade && b.opacity == 1.0 && b.z < a.z);
        }
        // The last of the pile is about half the size of the front one.
        assert!(near(cards[5].rect.w / front.rect.w, 0.5, 0.03));
        assert!(cards.iter().all(|c| near(c.yaw.to_degrees(), 20.0, 0.01)));
    }

    #[test]
    fn flipping_sends_the_front_card_forward_and_then_to_the_end() {
        let aspects = [1.6; 5];
        let at = |pos: f32| by_index(&layout(AltTabStyle::Flip3d, &aspects, 1, pos, 1.0, SCREEN));
        let rest = at(0.0);
        // A quarter of the way: card 0 grows and fades, card 1 comes forward.
        let early = at(0.25);
        assert!(early[0].rect.w > rest[0].rect.w && early[0].opacity < 0.6);
        assert!(early[1].rect.w > rest[1].rect.w);
        // Half way it is gone; then it shows again at the end of the pile.
        assert!(at(0.5)[0].opacity < 0.01);
        let late = at(0.8);
        assert!(late[0].rect.w < rest[4].rect.w * 1.01 && late[0].opacity > 0.2);
        let done = at(1.0);
        assert!(near(done[1].rect.w, rest[0].rect.w, 0.5));
        assert!(near(done[0].rect.w, rest[4].rect.w, 0.5));
    }

    #[test]
    fn a_change_of_selection_glides_without_jumps() {
        for style in [AltTabStyle::Fan, AltTabStyle::Ring] {
            let aspects = [1.6; 7];
            let mut previous = by_index(&layout(style, &aspects, 3, 2.0, 1.0, SCREEN));
            for step in 1..=100 {
                let pos = 2.0 + step as f32 / 100.0;
                let now = by_index(&layout(style, &aspects, 3, pos, 1.0, SCREEN));
                for (a, b) in previous.iter().zip(&now) {
                    // A card may only jump while it is invisible (the far end).
                    let jump = (a.rect.centre().0 - b.rect.centre().0).abs();
                    assert!(
                        jump < 60.0 || a.opacity.min(b.opacity) < 0.05,
                        "{style:?} card {} at {pos}: {jump}",
                        a.index
                    );
                }
                previous = now;
            }
            // At rest only the chosen card carries the frame.
            let rest = layout(style, &aspects, 3, 3.0, 1.0, SCREEN);
            for c in &rest.cards {
                assert_eq!(c.focus, if c.index == 3 { 1.0 } else { 0.0 });
            }
        }
    }

    #[test]
    fn one_or_no_window_and_the_entrance() {
        for style in [AltTabStyle::Fan, AltTabStyle::Ring, AltTabStyle::Flip3d] {
            assert!(layout(style, &[], 0, 0.0, 1.0, SCREEN).cards.is_empty());
            let one = layout(style, &[1.6], 0, 0.0, 1.0, SCREEN);
            assert_eq!(one.cards.len(), 1);
            assert!(one.cards[0].selected && one.cards[0].opacity == 1.0);
            // Entering: everything invisible at first, lower than at rest.
            let start = layout(style, &[1.6; 4], 0, 0.0, 0.0, SCREEN);
            assert_eq!(start.scrim, 0.0);
            assert!(start.cards.iter().all(|c| c.opacity == 0.0));
            let rest = layout(style, &[1.6; 4], 0, 0.0, 1.0, SCREEN);
            assert!(by_index(&start)[0].rect.y > by_index(&rest)[0].rect.y);
            for c in &rest.cards {
                assert!((0.0..=1.0).contains(&c.opacity));
                assert!((0.0..=1.0).contains(&c.shade));
            }
        }
    }

    #[test]
    fn timing_follows_the_recordings() {
        for style in [AltTabStyle::Fan, AltTabStyle::Ring, AltTabStyle::Flip3d] {
            assert_eq!(enter_progress(style, 0.0), 0.0);
            let mid = enter_progress(style, 100.0);
            assert!(mid > 0.5 && mid < 0.9, "{mid}");
            assert_eq!(enter_progress(style, 300.0), 1.0);
            assert_eq!(exit_progress(style, 0.0), 1.0);
            assert!(exit_progress(style, 140.0) > 0.2);
            assert_eq!(exit_progress(style, 280.0), 0.0);
        }
        // A change of selection: most of the way in 200 ms, done by 350 ms.
        let mut s = SwitcherSession::open(vec![1, 2, 3, 4], false);
        s.step(1);
        let mut elapsed = 0.0;
        while elapsed < 200.0 {
            s.tick_visual(10.0);
            elapsed += 10.0;
        }
        assert!(s.visual_pos > 0.9 && s.visual_pos < 1.0, "{}", s.visual_pos);
        while elapsed < 350.0 {
            s.tick_visual(10.0);
            elapsed += 10.0;
        }
        assert!(s.visual_pos > 0.985);
    }

    #[test]
    fn hit_test_follows_the_tilt_and_prefers_the_topmost_card() {
        let l = layout(AltTabStyle::Fan, &[1.6; 9], 4, 4.0, 1.0, SCREEN);
        let cards = by_index(&l);
        // The centre of every visible card that nothing covers there is its own.
        assert_eq!(hit_test(&l.cards, 1280.0, 650.0), Some(4));
        let far = cards[1];
        let (cx, cy) = far.rect.centre();
        // The outer top corner of a tilted card: inside its turned shape, though
        // outside... the corner of the upright rectangle is not part of the card.
        let (sin, cos) = far.angle.sin_cos();
        let (lx, ly) = (-far.rect.w * 0.45, -far.rect.h * 0.45);
        let (px, py) = (cx + lx * cos - ly * sin, cy + lx * sin + ly * cos);
        assert_eq!(hit_test(&l.cards, px, py), Some(1));
        assert_eq!(hit_test(&l.cards, 5.0, 5.0), None);
        assert_eq!(hit_test(&[], 5.0, 5.0), None);
    }

    #[test]
    fn session_starts_on_the_second_window_wraps_and_removes() {
        let mut s = SwitcherSession::open(vec!["A", "B", "C"], true);
        assert_eq!(s.selected_item(), Some(&"B"));
        s.step(1);
        s.step(1);
        assert_eq!(s.selected, 0);
        s.step(-1);
        assert_eq!(s.selected, 2);
        assert_eq!(s.remove(2), Some("C"));
        assert_eq!(s.selected, 1);
        // Removing a card before the selection keeps the same window selected.
        let mut s = SwitcherSession::open(vec!["A", "B", "C", "D"], true);
        s.select(2);
        s.remove(0);
        assert_eq!(s.selected_item(), Some(&"C"));
        assert_eq!(SwitcherSession::open(vec!["A"], true).selected, 0);
        // Nothing of the list in front: the first window is selected.
        assert_eq!(SwitcherSession::open(vec!["A", "B"], false).selected, 0);
        let mut empty: SwitcherSession<u8> = SwitcherSession::open(Vec::new(), true);
        empty.step(1);
        assert!(empty.selected_item().is_none());
    }

    #[test]
    fn the_float_focus_settles_on_the_selection() {
        let mut s = SwitcherSession::open(vec![1, 2, 3, 4], true);
        s.select(3);
        let mut moving = true;
        for _ in 0..200 {
            moving = s.tick_visual(16.0);
            if !moving {
                break;
            }
        }
        assert!(!moving);
        assert_eq!(s.visual_pos, 3.0);
    }
}
