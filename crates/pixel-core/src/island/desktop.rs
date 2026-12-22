//! Widgets fixed to the desktop: sizes, snapping, pinning and the glass colours.
//! Pure logic; the windows live in `apps/pixel-isla`.

use pixel_config::{
    DESKTOP_WIDGET_LIMIT, DESKTOP_WIDGET_MAX_PERCENT, DESKTOP_WIDGET_MIN_PERCENT, DeskTint,
    DesktopWidget, WidgetKind,
};

/// Distance (DIP) within which a widget jumps to a screen edge when snapping.
pub const EDGE_SNAP: f32 = 14.0;
/// Grid (DIP) of snapping.
pub const GRID: i32 = 8;
/// Each wheel notch changes the size by this many percent points.
pub const WHEEL_STEP: u32 = 10;

/// A widget's size at 100 %, in DIPs.
#[must_use]
pub fn base_size(kind: WidgetKind) -> (f32, f32) {
    match kind {
        WidgetKind::Calculator | WidgetKind::Todos | WidgetKind::Ticker => (240.0, 176.0),
        WidgetKind::Photos
        | WidgetKind::Vinyl
        | WidgetKind::MusicCover
        | WidgetKind::AnalogClock => (176.0, 176.0),
        _ => (240.0, 108.0),
    }
}

/// The size in DIPs at `percent`.
#[must_use]
pub fn size_at(kind: WidgetKind, percent: u32) -> (f32, f32) {
    let (w, h) = base_size(kind);
    let f = percent.clamp(DESKTOP_WIDGET_MIN_PERCENT, DESKTOP_WIDGET_MAX_PERCENT) as f32 / 100.0;
    ((w * f).round(), (h * f).round())
}

/// The percent after `notches` of the wheel (positive = bigger), kept in range.
#[must_use]
pub fn step_percent(current: u32, notches: i32) -> u32 {
    let next = i64::from(current) + i64::from(notches) * i64::from(WHEEL_STEP);
    next.clamp(
        i64::from(DESKTOP_WIDGET_MIN_PERCENT),
        i64::from(DESKTOP_WIDGET_MAX_PERCENT),
    ) as u32
}

/// The percent that makes a widget of `kind` as wide as `width` DIPs (a corner drag).
#[must_use]
pub fn percent_for_width(kind: WidgetKind, width: f32) -> u32 {
    let (base_w, _) = base_size(kind);
    ((width / base_w * 100.0).round() as i64).clamp(
        i64::from(DESKTOP_WIDGET_MIN_PERCENT),
        i64::from(DESKTOP_WIDGET_MAX_PERCENT),
    ) as u32
}

/// A screen area in DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Where a widget of `size` ends up when dropped at `(x, y)`: kept inside `area`,
/// and with `snap` on, on the grid and glued to an edge that is near.
#[must_use]
pub fn place(x: f32, y: f32, size: (f32, f32), area: Area, snap: bool) -> (i32, i32) {
    let (max_x, max_y) = (
        (area.right - size.0).max(area.left),
        (area.bottom - size.1).max(area.top),
    );
    let (mut x, mut y) = (x.clamp(area.left, max_x), y.clamp(area.top, max_y));
    if snap {
        let on_grid = |v: f32, from: f32| ((v - from) / GRID as f32).round() * GRID as f32 + from;
        x = on_grid(x, area.left);
        y = on_grid(y, area.top);
        for (value, near, far) in [(&mut x, area.left, max_x), (&mut y, area.top, max_y)] {
            if (*value - near).abs() <= EDGE_SNAP {
                *value = near;
            } else if (*value - far).abs() <= EDGE_SNAP {
                *value = far;
            }
        }
        x = x.clamp(area.left, max_x);
        y = y.clamp(area.top, max_y);
    }
    (x.round() as i32, y.round() as i32)
}

/// Pins `kind` at `(x, y)`. A widget already on the desktop only moves. `false`
/// when the limit is reached.
pub fn pin(list: &mut Vec<DesktopWidget>, kind: WidgetKind, x: i32, y: i32) -> bool {
    if let Some(existing) = list.iter_mut().find(|w| w.kind == kind) {
        existing.x = x;
        existing.y = y;
        return true;
    }
    if list.len() >= DESKTOP_WIDGET_LIMIT {
        return false;
    }
    list.push(DesktopWidget {
        kind,
        x,
        y,
        ..DesktopWidget::default()
    });
    true
}

/// Where the next pinned widget goes when the user did not drop it anywhere:
/// a cascade from the top right of `area`, so none hides another.
#[must_use]
pub fn next_slot(count: usize, area: Area, size: (f32, f32)) -> (i32, i32) {
    let step = 36.0 * count as f32;
    place(
        area.right - size.0 - 48.0 - step,
        area.top + 48.0 + step,
        size,
        area,
        true,
    )
}

/// The following colour of the glass, in the order the menu lists them.
#[must_use]
pub fn next_tint(tint: DeskTint) -> DeskTint {
    match tint {
        DeskTint::Glass => DeskTint::Dark,
        DeskTint::Dark => DeskTint::Blue,
        DeskTint::Blue => DeskTint::Violet,
        DeskTint::Violet => DeskTint::Green,
        DeskTint::Green => DeskTint::Orange,
        DeskTint::Orange => DeskTint::Red,
        DeskTint::Red => DeskTint::Clear,
        DeskTint::Clear => DeskTint::Glass,
    }
}

/// `(r, g, b, alpha)` laid over the blurred wallpaper; `Clear` has no glass.
#[must_use]
pub fn tint_color(tint: DeskTint) -> Option<(u8, u8, u8, u8)> {
    match tint {
        DeskTint::Glass => Some((28, 30, 38, 120)),
        DeskTint::Dark => Some((8, 8, 10, 205)),
        DeskTint::Blue => Some((24, 70, 150, 150)),
        DeskTint::Violet => Some((92, 52, 160, 150)),
        DeskTint::Green => Some((24, 110, 70, 150)),
        DeskTint::Orange => Some((170, 88, 20, 150)),
        DeskTint::Red => Some((150, 36, 44, 150)),
        DeskTint::Clear => None,
    }
}

/// Whether the pointer, at `(x, y)` in the card of `size`, has been dragged out
/// of it far enough to mean «put this on the desktop».
#[must_use]
pub fn dragged_out(x: f32, y: f32, size: (f32, f32), margin: f32) -> bool {
    x < -margin || y < -margin || x > size.0 + margin || y > size.1 + margin
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area {
        left: 0.0,
        top: 0.0,
        right: 1920.0,
        bottom: 1040.0,
    };

    #[test]
    fn size_follows_the_percent_and_stays_in_range() {
        assert_eq!(size_at(WidgetKind::Date, 100), (240.0, 108.0));
        assert_eq!(size_at(WidgetKind::Date, 150), (360.0, 162.0));
        assert_eq!(size_at(WidgetKind::Date, 5), size_at(WidgetKind::Date, 60));
        assert_eq!(
            size_at(WidgetKind::Date, 900),
            size_at(WidgetKind::Date, 250)
        );
        assert_eq!(size_at(WidgetKind::Calculator, 100), (240.0, 176.0));
    }

    #[test]
    fn the_wheel_steps_by_ten_and_stops_at_the_ends() {
        assert_eq!(step_percent(100, 1), 110);
        assert_eq!(step_percent(100, -3), 70);
        assert_eq!(step_percent(70, -9), DESKTOP_WIDGET_MIN_PERCENT);
        assert_eq!(step_percent(240, 5), DESKTOP_WIDGET_MAX_PERCENT);
    }

    #[test]
    fn a_corner_drag_gives_the_percent_of_the_new_width() {
        assert_eq!(percent_for_width(WidgetKind::Date, 360.0), 150);
        assert_eq!(
            percent_for_width(WidgetKind::Date, 20.0),
            DESKTOP_WIDGET_MIN_PERCENT
        );
    }

    #[test]
    fn dropping_keeps_the_widget_inside_the_screen() {
        let size = (240.0, 108.0);
        assert_eq!(place(-50.0, -50.0, size, SCREEN, false), (0, 0));
        assert_eq!(place(5000.0, 5000.0, size, SCREEN, false), (1680, 932));
        assert_eq!(place(333.0, 421.0, size, SCREEN, false), (333, 421));
    }

    #[test]
    fn snapping_uses_the_grid_and_glues_to_near_edges() {
        let size = (240.0, 108.0);
        assert_eq!(place(333.0, 421.0, size, SCREEN, true), (336, 424));
        // 9 DIP from the left edge and 10 from the top: glued to both.
        assert_eq!(place(9.0, 10.0, size, SCREEN, true), (0, 0));
        // Near the right and bottom edges.
        assert_eq!(place(1672.0, 925.0, size, SCREEN, true), (1680, 932));
        // Far from every edge only the grid applies.
        assert_eq!(place(500.0, 500.0, size, SCREEN, true), (504, 504));
    }

    #[test]
    fn pinning_moves_a_widget_already_there_and_respects_the_limit() {
        let mut list = Vec::new();
        assert!(pin(&mut list, WidgetKind::Stats, 10, 20));
        assert!(pin(&mut list, WidgetKind::Stats, 30, 40));
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].x, list[0].y), (30, 40));
        let kinds = [
            WidgetKind::Date,
            WidgetKind::Timer,
            WidgetKind::Weather,
            WidgetKind::WorldClock,
            WidgetKind::Todos,
            WidgetKind::Photos,
            WidgetKind::Batteries,
            WidgetKind::AnalogClock,
            WidgetKind::SimpleWeather,
            WidgetKind::Text,
            WidgetKind::Note,
        ];
        for kind in kinds {
            assert!(pin(&mut list, kind, 0, 0));
        }
        assert_eq!(list.len(), DESKTOP_WIDGET_LIMIT);
        assert!(!pin(&mut list, WidgetKind::Countdown, 0, 0));
    }

    #[test]
    fn new_widgets_cascade_from_the_top_right() {
        let size = (240.0, 108.0);
        let first = next_slot(0, SCREEN, size);
        let second = next_slot(1, SCREEN, size);
        assert!(first.0 > 1300 && first.1 < 100);
        assert!(second.0 < first.0 && second.1 > first.1);
    }

    #[test]
    fn the_colours_go_round_and_clear_has_no_glass() {
        let mut tint = DeskTint::Glass;
        let mut seen = vec![tint];
        for _ in 0..8 {
            tint = next_tint(tint);
            seen.push(tint);
        }
        assert_eq!(seen.first(), seen.last());
        assert_eq!(
            seen[..8]
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            8
        );
        assert_eq!(tint_color(DeskTint::Clear), None);
        assert!(tint_color(DeskTint::Glass).is_some_and(|c| c.3 < 255));
    }

    #[test]
    fn leaving_the_card_by_a_margin_pins_the_widget() {
        let card = (400.0, 228.0);
        assert!(!dragged_out(200.0, 100.0, card, 24.0));
        assert!(!dragged_out(-10.0, 100.0, card, 24.0));
        assert!(dragged_out(-30.0, 100.0, card, 24.0));
        assert!(dragged_out(200.0, 260.0, card, 24.0));
    }
}
