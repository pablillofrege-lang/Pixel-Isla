//! Where a popup of the bar (tooltip, window preview, widget card) opens.
//!
//! A bottom bar's popups open above it, centred on the icon they belong to. A bar
//! at the left or right edge is a column, so its popups open beside it, towards the
//! centre of the screen, centred on the icon vertically.

use pixel_config::BarPosition;
use windows::Win32::Foundation::RECT;

/// Distance kept between a popup and the border of the screen, in physical pixels.
const SCREEN_MARGIN_PX: i32 = 8;

/// Screen-pixel point a popup is attached to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupAnchor {
    pub position: BarPosition,
    /// Centre of the icon along the bar: its x for a bottom bar, its y for a column.
    pub along: i32,
    /// The bar's edge facing the screen centre (plus whatever bulge the popup clears):
    /// a y for a bottom bar, an x for a column.
    pub edge: i32,
}

impl PopupAnchor {
    /// Top-left corner of a `w` by `h` popup separated from the edge by `gap`, kept
    /// inside `screen`.
    #[must_use]
    pub fn origin(self, w: i32, h: i32, gap: i32, screen: RECT) -> (i32, i32) {
        let centred = |centre: i32, size: i32, low: i32, high: i32| {
            (centre - size / 2).clamp(
                low + SCREEN_MARGIN_PX,
                (high - size - SCREEN_MARGIN_PX).max(low),
            )
        };
        match self.position {
            BarPosition::Bottom => (
                centred(self.along, w, screen.left, screen.right),
                (self.edge - h - gap).max(screen.top + SCREEN_MARGIN_PX),
            ),
            BarPosition::Left => (
                (self.edge + gap).min((screen.right - w - SCREEN_MARGIN_PX).max(screen.left)),
                centred(self.along, h, screen.top, screen.bottom),
            ),
            BarPosition::Right => (
                (self.edge - w - gap).max(screen.left + SCREEN_MARGIN_PX),
                centred(self.along, h, screen.top, screen.bottom),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    fn anchor(position: BarPosition, along: i32, edge: i32) -> PopupAnchor {
        PopupAnchor {
            position,
            along,
            edge,
        }
    }

    #[test]
    fn a_popup_of_the_bottom_bar_opens_above_it_centred_on_the_icon() {
        let (x, y) = anchor(BarPosition::Bottom, 960, 1000).origin(200, 80, 10, SCREEN);
        assert_eq!((x, y), (860, 910));
    }

    #[test]
    fn a_popup_of_the_bottom_bar_stays_on_the_screen() {
        let (x, _) = anchor(BarPosition::Bottom, 20, 1000).origin(200, 80, 10, SCREEN);
        assert_eq!(x, 8);
        let (x, _) = anchor(BarPosition::Bottom, 1910, 1000).origin(200, 80, 10, SCREEN);
        assert_eq!(x, 1920 - 200 - 8);
        let (_, y) = anchor(BarPosition::Bottom, 960, 50).origin(200, 80, 10, SCREEN);
        assert_eq!(y, 8);
    }

    #[test]
    fn a_popup_of_the_left_bar_opens_to_its_right_centred_on_the_icon() {
        let (x, y) = anchor(BarPosition::Left, 400, 90).origin(200, 80, 10, SCREEN);
        assert_eq!((x, y), (100, 360));
    }

    #[test]
    fn a_popup_of_the_right_bar_opens_to_its_left_centred_on_the_icon() {
        let (x, y) = anchor(BarPosition::Right, 400, 1830).origin(200, 80, 10, SCREEN);
        assert_eq!((x, y), (1620, 360));
    }

    #[test]
    fn a_popup_of_a_column_stays_on_the_screen() {
        let (_, y) = anchor(BarPosition::Left, 10, 90).origin(200, 80, 10, SCREEN);
        assert_eq!(y, 8);
        let (_, y) = anchor(BarPosition::Right, 1075, 1830).origin(200, 80, 10, SCREEN);
        assert_eq!(y, 1080 - 80 - 8);
        let (x, _) = anchor(BarPosition::Left, 400, 1900).origin(200, 80, 10, SCREEN);
        assert_eq!(x, 1920 - 200 - 8);
    }
}
