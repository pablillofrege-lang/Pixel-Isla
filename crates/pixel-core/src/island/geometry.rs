//! Island geometry in DIP at 100 % size and pixel conversions.

use super::Shape;

pub const PILL_WIDTH: f32 = 212.0;
pub const TITLE_PILL_WIDTH: f32 = 280.0;
/// Hanging as a notch: 372 px at a scale of 1.2.
pub const NOTCH_TITLE_PILL_WIDTH: f32 = 310.0;
pub const PILL_HEIGHT: f32 = 36.0;
pub const NOTCH_PILL_HEIGHT: f32 = 40.0;
/// Half the height: the bottom corners of a notch are whole quarter circles.
pub const NOTCH_PILL_RADIUS: f32 = NOTCH_PILL_HEIGHT * 0.5;
pub const CLOCK_PILL_WIDTH: f32 = 128.0;
pub const DATE_PILL_WIDTH: f32 = 128.0;
pub const WEATHER_PILL_WIDTH: f32 = 128.0;
pub const CLOCK_WEATHER_PILL_WIDTH: f32 = 175.0;
pub const SYSTEM_PILL_WIDTH: f32 = 172.0;
pub const EVENT_PILL_WIDTH: f32 = 236.0;
pub const EAR: f32 = 10.0;
pub const CARD_WIDTH: f32 = 400.0;
pub const CARD_RADIUS: f32 = 34.0;
/// The most a toast is rounded.
pub const TOAST_RADIUS: f32 = 27.0;
pub const TAB_BAR_HEIGHT: f32 = 28.0;
pub const TAB_PITCH: f32 = 22.0;
// 127 x 6.65 px at a scale of 1.2.
pub const STRIP_WIDTH: f32 = 106.0;
pub const STRIP_HEIGHT: f32 = 5.5;
pub const HUD_WIDTH: f32 = 260.0;
pub const NOTICE_WIDTH: f32 = 396.0;
pub const NOTICE_HEIGHT: f32 = 74.0;
pub const NOTCH_CLIP_LIFT: f32 = 40.0;

const OVERSHOOT_MARGIN: f32 = 0.02;
const TAB_SEPARATOR_STEP_MULTIPLIER: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub shape: Shape,
    pub dpi: f32,
    pub zoom: f32,
    pub top_gap: f32,
    /// Corner roundness multiplier in `0.0..=1.0` (1.0 = fully rounded).
    pub roundness: f32,
    /// Independent scale multiplier for the open card (`0.7..=1.5`, default 1.0).
    pub open_zoom: f32,
}

impl Metrics {
    #[must_use]
    pub fn scale(self) -> f32 {
        self.dpi * self.zoom
    }

    #[must_use]
    pub fn card_scale(self) -> f32 {
        self.scale() * self.open_zoom.clamp(0.7, 1.5)
    }

    #[must_use]
    pub fn roundness_factor(self) -> f32 {
        self.roundness.clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Hidden,
    Strip,
    Pill { width: f32 },
    Toast { width: f32, height: f32 },
    Card { height: f32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Form {
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub top: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Width of the music pill that shows the title and the artist.
#[must_use]
pub fn title_pill_width(shape: Shape) -> f32 {
    match shape {
        Shape::Island => TITLE_PILL_WIDTH,
        Shape::Notch => NOTCH_TITLE_PILL_WIDTH,
    }
}

#[must_use]
pub fn form(target: Target, m: Metrics) -> Form {
    let s = m.scale();
    let cs = m.card_scale();
    let rf = m.roundness_factor();
    let top_island = match m.shape {
        Shape::Island => m.top_gap * m.dpi,
        Shape::Notch => 0.0,
    };

    match target {
        Target::Hidden => Form {
            width: STRIP_WIDTH * s,
            height: 0.0,
            radius: 0.0,
            top: 0.0,
        },
        Target::Strip => {
            let height = STRIP_HEIGHT * s;
            Form {
                width: STRIP_WIDTH * s,
                height,
                radius: height * 0.5,
                top: 0.0,
            }
        }
        Target::Pill { width } => match m.shape {
            Shape::Island => {
                let height = PILL_HEIGHT * s;
                Form {
                    width: width * s,
                    height,
                    radius: height * 0.5 * rf,
                    top: top_island,
                }
            }
            Shape::Notch => Form {
                width: width * s,
                height: NOTCH_PILL_HEIGHT * s,
                radius: NOTCH_PILL_RADIUS * s * rf,
                top: 0.0,
            },
        },
        Target::Toast { width, height } => {
            // A short toast takes the place of the pill, corners included.
            let radius = match m.shape {
                Shape::Notch if height <= NOTCH_PILL_HEIGHT => NOTCH_PILL_RADIUS,
                _ => (height * 0.5).min(TOAST_RADIUS),
            };
            Form {
                width: width * s,
                height: height * s,
                radius: radius * s * rf,
                top: top_island,
            }
        }
        Target::Card { height } => Form {
            width: CARD_WIDTH * cs,
            height: height * cs,
            radius: CARD_RADIUS * cs * rf,
            top: top_island,
        },
    }
}

fn ear_px(m: Metrics) -> f32 {
    match m.shape {
        Shape::Notch => EAR * m.scale(),
        Shape::Island => 0.0,
    }
}

#[must_use]
pub fn window_size(m: Metrics, tallest_card: f32) -> (i32, i32) {
    let card = form(
        Target::Card {
            height: tallest_card,
        },
        m,
    );
    let ear = ear_px(m);
    let width = ((card.width + 2.0 * ear) * (1.0 + OVERSHOOT_MARGIN)).ceil() as i32;
    let height = ((card.top + card.height) * (1.0 + OVERSHOOT_MARGIN)).ceil() as i32;
    (width.max(0), height.max(0))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Center,
    Left,
    Right,
}

#[must_use]
pub fn shape_x(shape_width: f32, window_width: i32, m: Metrics, align: Align) -> f32 {
    let w = window_width.max(0) as f32;
    let ear = ear_px(m);
    match align {
        Align::Center => (w - shape_width) * 0.5,
        Align::Left => ear,
        Align::Right => (w - ear - shape_width).max(0.0),
    }
}

#[must_use]
pub fn region(from: Form, to: Form, m: Metrics, window_width: i32) -> Bounds {
    region_aligned(from, to, m, window_width, Align::Center)
}

#[must_use]
pub fn region_aligned(from: Form, to: Form, m: Metrics, window_width: i32, align: Align) -> Bounds {
    // The strip and the hidden pose have no ears: there the clicks belong to
    // the window underneath.
    let has_ears = |f: Form| f.height > STRIP_HEIGHT * m.scale();
    let ear = ear_px(m);
    let moving = from != to;
    let factor = if moving { 1.0 + OVERSHOOT_MARGIN } else { 1.0 };

    let outer = |f: Form| {
        if has_ears(f) {
            f.width + 2.0 * ear
        } else {
            f.width
        }
    };
    let total_width = outer(from).max(outer(to)) * factor;
    let win_w = window_width.max(0) as f32;

    let (left_f, right_f) = match align {
        Align::Center => {
            let half = total_width * 0.5;
            let cx = win_w * 0.5;
            (cx - half, cx + half)
        }
        Align::Left => {
            let start = if has_ears(from) || has_ears(to) {
                0.0
            } else {
                ear
            };
            (start, start + total_width)
        }
        Align::Right => {
            let end = if has_ears(from) || has_ears(to) {
                win_w
            } else {
                (win_w - ear).max(0.0)
            };
            (end - total_width, end)
        }
    };

    let left = left_f.floor().max(0.0) as i32;
    let right = right_f.ceil().min(win_w) as i32;

    let min_top = from.top.min(to.top);
    let max_bottom = (from.top + from.height).max(to.top + to.height);
    let top = min_top.floor().max(0.0) as i32;
    let bottom = (max_bottom * factor).ceil().max(top as f32) as i32;

    Bounds {
        left,
        top,
        right: right.max(left),
        bottom,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabHit {
    Tab(usize),
    Settings,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabBar {
    pub tabs: Vec<(f32, f32)>,
    pub settings: (f32, f32),
    pub separator_x: f32,
    pub height: f32,
}

#[must_use]
pub fn tab_bar(tabs: usize, m: Metrics) -> TabBar {
    let s = m.card_scale();
    let height = TAB_BAR_HEIGHT * s;
    let cy = height * 0.5;
    let pitch = TAB_PITCH * s;
    let center_x = CARD_WIDTH * s * 0.5;

    if tabs == 0 {
        return TabBar {
            tabs: Vec::new(),
            settings: (center_x, cy),
            separator_x: center_x,
            height,
        };
    }

    let sep_step = pitch * TAB_SEPARATOR_STEP_MULTIPLIER;
    let span = (tabs - 1) as f32 * pitch + sep_step;
    let first_x = center_x - span * 0.5;

    let mut centers = Vec::with_capacity(tabs);
    for i in 0..tabs {
        centers.push((first_x + i as f32 * pitch, cy));
    }

    let last_x = first_x + (tabs - 1) as f32 * pitch;
    let separator_x = last_x + sep_step * 0.5;
    let settings_x = first_x + span;

    TabBar {
        tabs: centers,
        settings: (settings_x, cy),
        separator_x,
        height,
    }
}

#[must_use]
pub fn tab_hit(x: f32, y: f32, tabs: usize, m: Metrics) -> Option<TabHit> {
    let bar = tab_bar(tabs, m);
    if y < 0.0 || y > bar.height {
        return None;
    }

    let half = TAB_PITCH * m.card_scale() * 0.5;

    for (i, &(cx, cy)) in bar.tabs.iter().enumerate() {
        if (x - cx).abs() <= half && (y - cy).abs() <= half {
            return Some(TabHit::Tab(i));
        }
    }

    if (x - bar.settings.0).abs() <= half && (y - bar.settings.1).abs() <= half {
        return Some(TabHit::Settings);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(shape: Shape) -> Metrics {
        Metrics {
            shape,
            dpi: 1.5,
            zoom: 1.0,
            top_gap: 6.0,
            roundness: 1.0,
            open_zoom: 1.0,
        }
    }

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn pill_matches_the_measured_size_at_150_percent() {
        let f = form(Target::Pill { width: PILL_WIDTH }, m(Shape::Island));
        assert_eq!(
            f,
            Form {
                width: 318.0,
                height: 54.0,
                radius: 27.0,
                top: 9.0,
            }
        );
    }

    #[test]
    fn size_scales_everything_but_the_gap() {
        let metrics = Metrics {
            zoom: 1.49,
            ..m(Shape::Island)
        };
        let f = form(Target::Pill { width: PILL_WIDTH }, metrics);
        assert!(approx(f.width, 473.82, 0.01));
        assert!(approx(f.height, 80.46, 0.01));
        assert_eq!(f.top, 9.0);
    }

    #[test]
    fn notch_hangs_from_the_edge() {
        let f = form(Target::Pill { width: PILL_WIDTH }, m(Shape::Notch));
        assert_eq!(f.top, 0.0);
        assert_eq!(f.height, 60.0);
        assert_eq!(f.radius, 30.0);
    }

    #[test]
    fn card_is_400_wide_with_radius_34() {
        let island = form(Target::Card { height: 167.0 }, m(Shape::Island));
        assert_eq!(
            island,
            Form {
                width: 600.0,
                height: 250.5,
                radius: 51.0,
                top: 9.0,
            }
        );

        let notch = form(Target::Card { height: 167.0 }, m(Shape::Notch));
        assert_eq!(
            notch,
            Form {
                width: 600.0,
                height: 250.5,
                radius: 51.0,
                top: 0.0,
            }
        );
    }

    #[test]
    fn strip_is_at_the_edge_in_both_shapes() {
        for shape in [Shape::Island, Shape::Notch] {
            let f = form(Target::Strip, m(shape));
            assert_eq!(
                f,
                Form {
                    width: 159.0,
                    height: 8.25,
                    radius: 4.125,
                    top: 0.0,
                }
            );
        }
    }

    #[test]
    fn strip_matches_the_one_designed() {
        // 126.9 x 6.65 px on a 125 % screen with the size at 96 %.
        let metrics = Metrics {
            dpi: 1.25,
            zoom: 0.96,
            ..m(Shape::Notch)
        };
        let f = form(Target::Strip, metrics);
        assert!(approx(f.width, 126.9, 0.5), "{}", f.width);
        assert!(approx(f.height, 6.65, 0.1), "{}", f.height);
        assert!(approx(f.radius, f.height * 0.5, 0.001));
        assert_eq!(f.top, 0.0);
    }

    #[test]
    fn the_strip_stays_thinner_than_any_pill_and_has_no_ears() {
        for shape in [Shape::Island, Shape::Notch] {
            let metrics = m(shape);
            let (w, _) = window_size(metrics, 227.0);
            let strip = form(Target::Strip, metrics);
            let pill = form(Target::Pill { width: PILL_WIDTH }, metrics);
            assert!(strip.height < pill.height / 4.0);
            assert!(strip.width < pill.width);
            for align in [Align::Center, Align::Left, Align::Right] {
                let b = region_aligned(strip, strip, metrics, w, align);
                assert_eq!(b.top, 0);
                assert_eq!(b.bottom, strip.height.ceil() as i32);
                assert!(((b.right - b.left) as f32 - strip.width).abs() <= 2.0);
                assert!(b.left >= 0 && b.right <= w);
            }
        }
    }

    #[test]
    fn the_title_pill_is_wider_as_a_notch_and_fits_the_window() {
        assert_eq!(title_pill_width(Shape::Island), 280.0);
        assert_eq!(title_pill_width(Shape::Notch), 310.0);
        // 372 px at a scale of 1.2.
        let metrics = Metrics {
            dpi: 1.25,
            zoom: 0.96,
            ..m(Shape::Notch)
        };
        let width = title_pill_width(Shape::Notch);
        let f = form(Target::Pill { width }, metrics);
        assert!(approx(f.width, 372.0, 0.5));
        let (w, _) = window_size(metrics, 227.0);
        let b = region(f, f, metrics, w);
        assert!(b.left >= 0 && b.right <= w);
        assert!(((b.right - b.left) as f32 - (f.width + 2.0 * EAR * metrics.scale())).abs() <= 2.0);
    }

    #[test]
    fn hidden_has_no_height() {
        let f = form(Target::Hidden, m(Shape::Island));
        assert_eq!(f.width, 159.0);
        assert_eq!(f.height, 0.0);
        assert_eq!(f.top, 0.0);
    }

    #[test]
    fn a_toast_is_rounded_like_a_pill_up_to_the_card_radius() {
        let f = form(
            Target::Toast {
                width: NOTICE_WIDTH,
                height: NOTICE_HEIGHT,
            },
            m(Shape::Island),
        );
        assert!(approx(f.radius, TOAST_RADIUS * 1.5, 0.001));

        let tall = form(
            Target::Toast {
                width: NOTICE_WIDTH,
                height: 100.0,
            },
            m(Shape::Island),
        );
        assert!(approx(tall.radius, TOAST_RADIUS * 1.5, 0.001));
    }

    #[test]
    fn a_short_toast_keeps_the_corners_of_the_pill_it_replaces() {
        for (shape, height) in [
            (Shape::Island, PILL_HEIGHT),
            (Shape::Notch, NOTCH_PILL_HEIGHT),
        ] {
            let pill = form(Target::Pill { width: PILL_WIDTH }, m(shape));
            let width = HUD_WIDTH;
            let toast = form(Target::Toast { width, height }, m(shape));
            assert_eq!(toast.radius, pill.radius, "{shape:?}");
        }
        let (width, height) = (NOTICE_WIDTH, NOTICE_HEIGHT);
        let notice = form(Target::Toast { width, height }, m(Shape::Notch));
        assert!(approx(notice.radius, TOAST_RADIUS * 1.5, 0.001));
    }

    #[test]
    fn the_window_fits_the_tallest_card_the_ears_and_the_overshoot() {
        let metrics = m(Shape::Notch);
        let (w, h) = window_size(metrics, 227.0);
        assert!((w as f32) >= (400.0 + 2.0 * 8.0) * 1.5 * 1.02);
        assert!((h as f32) >= 227.0 * 1.5 * 1.02);

        let pill = form(Target::Pill { width: PILL_WIDTH }, metrics);
        let card = form(Target::Card { height: 227.0 }, metrics);
        let b = region(pill, card, metrics, w);
        assert!(b.left >= 0 && b.right <= w);
        assert!(b.top >= 0 && b.bottom <= h);
    }

    #[test]
    fn the_region_is_the_union_centred_in_the_window() {
        let notch = m(Shape::Notch);
        let (w_notch, _) = window_size(notch, 227.0);
        let pill_n = form(Target::Pill { width: PILL_WIDTH }, notch);
        let card_n = form(Target::Card { height: 227.0 }, notch);

        let r1 = region(pill_n, card_n, notch, w_notch);
        let r2 = region(card_n, pill_n, notch, w_notch);
        assert_eq!(r1, r2);
        assert!(((r1.left + r1.right) / 2 - w_notch / 2).abs() <= 1);

        let rest_n = region(pill_n, pill_n, notch, w_notch);
        let expected_notch_w = (PILL_WIDTH + 2.0 * EAR) * 1.5;
        assert!(((rest_n.right - rest_n.left) as f32 - expected_notch_w).abs() <= 2.0);

        let strip_n = form(Target::Strip, notch);
        let rest_s = region(strip_n, strip_n, notch, w_notch);
        assert!(((rest_s.right - rest_s.left) as f32 - strip_n.width).abs() <= 2.0);

        let island = m(Shape::Island);
        let (w_island, _) = window_size(island, 227.0);
        let pill_i = form(Target::Pill { width: PILL_WIDTH }, island);
        let rest_i = region(pill_i, pill_i, island, w_island);
        let expected_island_w = PILL_WIDTH * 1.5;
        assert!(((rest_i.right - rest_i.left) as f32 - expected_island_w).abs() <= 2.0);
    }

    #[test]
    fn tabs_and_the_gear_are_centred_as_one_group() {
        let metrics = m(Shape::Notch);
        let s = metrics.scale();
        let bar = tab_bar(3, metrics);

        assert_eq!(bar.tabs.len(), 3);
        let expected_y = TAB_BAR_HEIGHT * s * 0.5;
        for &(x, y) in &bar.tabs {
            assert!(approx(y, expected_y, 0.001));
            assert!(x > 0.0);
        }
        assert!(approx(bar.settings.1, expected_y, 0.001));

        assert!(approx(bar.tabs[1].0 - bar.tabs[0].0, TAB_PITCH * s, 0.001));
        assert!(approx(bar.tabs[2].0 - bar.tabs[1].0, TAB_PITCH * s, 0.001));
        assert!(bar.settings.0 > bar.separator_x);
        assert!(bar.separator_x > bar.tabs[2].0);

        let midpoint = (bar.tabs[0].0 + bar.settings.0) * 0.5;
        assert!(approx(midpoint, CARD_WIDTH * s * 0.5, 0.5));
    }

    #[test]
    fn tab_hit_finds_each_icon_and_nothing_below_the_bar() {
        let metrics = m(Shape::Notch);
        let bar = tab_bar(3, metrics);

        for (i, &(cx, cy)) in bar.tabs.iter().enumerate() {
            assert_eq!(tab_hit(cx, cy, 3, metrics), Some(TabHit::Tab(i)));
        }
        assert_eq!(
            tab_hit(bar.settings.0, bar.settings.1, 3, metrics),
            Some(TabHit::Settings)
        );
        assert_eq!(tab_hit(bar.tabs[0].0, bar.height + 1.0, 3, metrics), None);
        assert_eq!(tab_hit(2.0, bar.tabs[0].1, 3, metrics), None);
    }

    #[test]
    fn roundness_and_open_size_affect_corners_and_card_independently() {
        let mut metrics = m(Shape::Island);
        metrics.roundness = 0.0;
        metrics.open_zoom = 1.25;
        let pill = form(Target::Pill { width: PILL_WIDTH }, metrics);
        assert_eq!(pill.width, 318.0);
        assert_eq!(pill.radius, 0.0);
        let card = form(Target::Card { height: 167.0 }, metrics);
        assert!(approx(card.width, 600.0 * 1.25, 0.01));
        assert_eq!(card.radius, 0.0);
    }

    #[test]
    fn tab_hit_and_bar_scale_with_open_zoom_130() {
        let mut metrics = m(Shape::Notch);
        metrics.open_zoom = 1.3;
        let bar = tab_bar(4, metrics);
        let cs = metrics.card_scale();
        assert!(approx(bar.height, TAB_BAR_HEIGHT * cs, 0.01));
        for (i, &(cx, cy)) in bar.tabs.iter().enumerate() {
            assert_eq!(tab_hit(cx, cy, 4, metrics), Some(TabHit::Tab(i)));
        }
        assert_eq!(
            tab_hit(bar.settings.0, bar.settings.1, 4, metrics),
            Some(TabHit::Settings)
        );
    }

    #[test]
    fn aligned_regions_anchor_left_and_right_without_centering_offset() {
        let metrics = m(Shape::Island);
        let (win_w, _) = window_size(metrics, 200.0);
        let pill = form(Target::Pill { width: PILL_WIDTH }, metrics);
        let left_r = region_aligned(pill, pill, metrics, win_w, Align::Left);
        let right_r = region_aligned(pill, pill, metrics, win_w, Align::Right);
        assert_eq!(left_r.left, 0);
        assert_eq!(right_r.right, win_w);
        assert!(right_r.left > left_r.left);
    }
}
