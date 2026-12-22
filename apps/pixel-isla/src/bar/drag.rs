//! Drag-to-reorder and drag-to-pin for bar app icons, adapted from
//! Muelle's `app/drag.rs` for `BarLayout`.

use pixel_config::BarPosition;
use pixel_core::{bar::BarLayout, roster::Roster};
use windows::Win32::Foundation::POINT;

/// Distance (in DIPs) from the edge of the bar facing the screen centre at which
/// releasing a dragged pinned app unpins it from the taskbar.
pub const UNPIN_DRAG_THRESHOLD_DIP: f32 = 48.0;

#[derive(Clone, Debug)]
pub struct DragState {
    pub surface_idx: usize,
    pub app_id: String,
    pub press_at: POINT,
    pub active: bool,
    pub changed: bool,
    pub outside_to_unpin: bool,
}

/// Returns `true` when dragging a pinned app far enough away from the bar to unpin
/// it on release: further above the pill top than the threshold for a bottom bar,
/// further from its inner side toward the screen centre for a column.
/// `cursor_px` and `inner_edge_px` are in the same (window-local) pixels.
#[must_use]
pub fn is_drag_unpin_zone(
    position: BarPosition,
    cursor_px: (i32, i32),
    inner_edge_px: i32,
    dpi: f32,
) -> bool {
    let threshold_px = (UNPIN_DRAG_THRESHOLD_DIP * dpi).round() as i32;
    match position {
        BarPosition::Bottom => cursor_px.1 < inner_edge_px - threshold_px,
        BarPosition::Left => cursor_px.0 > inner_edge_px + threshold_px,
        BarPosition::Right => cursor_px.0 < inner_edge_px - threshold_px,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragAction {
    None,
    PinBefore(Option<String>),
    MoveRunningBefore(Option<String>),
}

/// Computes how dragging `dragged_id` to window-local `cursor_x_dip` (the position
/// along the bar: its y for a column) should update `roster` (reordering pinned
/// apps, pinning an open app dragged into the pinned section, or reordering
/// unpinned open apps).
#[must_use]
pub fn plan_drag_move(
    roster: &Roster,
    layout: &BarLayout,
    app_ids: &[String],
    dragged_id: &str,
    cursor_x_dip: f32,
) -> DragAction {
    // A column is judged on the horizontal layout it was turned from.
    let layout = layout.horizontal();
    let pinned = roster.is_pinned(dragged_id);
    let mut before: Option<&str> = None;
    let mut pinned_end = f32::MIN;
    let mut running_before: Option<&str> = None;
    let mut running_end = f32::MIN;

    for (id, slot) in app_ids.iter().zip(&layout.apps) {
        let center = slot.icon.x + slot.icon.width * 0.5;
        let ahead = center > cursor_x_dip;
        if roster.is_pinned(id) {
            if id != dragged_id {
                pinned_end = slot.icon.x + slot.icon.width;
                if ahead && before.is_none() {
                    before = Some(id.as_str());
                }
            }
        } else if roster.is_running(id) {
            running_end = slot.icon.x + slot.icon.width;
            if id != dragged_id && ahead && running_before.is_none() {
                running_before = Some(id.as_str());
            }
        }
    }

    if !pinned {
        let gap = layout.metrics.pitch * 0.35;
        if before.is_none() && cursor_x_dip > pinned_end + gap {
            if cursor_x_dip <= running_end + gap {
                return DragAction::MoveRunningBefore(running_before.map(str::to_owned));
            }
            return DragAction::None;
        }
    }

    let list = roster.pinned();
    let current = list
        .iter()
        .position(|p| p == dragged_id)
        .map(|idx| list.get(idx + 1).map(String::as_str));
    if current == Some(before) {
        return DragAction::None;
    }

    DragAction::PinBefore(before.map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use pixel_core::bar::{BarShape, BarSpec, layout_bar};

    use super::*;

    fn test_layout(app_count: usize) -> BarLayout {
        layout_bar(
            BarSpec {
                shape: BarShape::Floating,
                scale_percent: 100,
                magnify_percent: 100,
                magnify_enabled: false,
                screen_width: 1920.0,
                app_count,
                web_count: 0,
                show_right_zone: true,
                has_music: false,
                limits_count: 0,
                show_weather: false,
                tray_icon_count: 0,
                ..BarSpec::default()
            },
            None,
            0.0,
        )
    }

    #[test]
    fn dragging_pinned_app_reorders_before_target() {
        let mut roster = Roster::new(vec!["a".into(), "b".into(), "c".into()], Vec::new());
        roster.sync(["a", "b", "c"]);
        let ids: Vec<String> = roster.apps().into_iter().map(|a| a.id).collect();
        let layout = test_layout(ids.len());

        // Drag "c" to the left of "a".
        let target_x = layout.apps[0].icon.x - 2.0;
        let action = plan_drag_move(&roster, &layout, &ids, "c", target_x);
        assert_eq!(action, DragAction::PinBefore(Some("a".into())));
        roster.pin_before("c", Some("a"));
        assert_eq!(roster.pinned(), &["c", "a", "b"]);
    }

    #[test]
    fn dragging_unpinned_app_into_pinned_section_pins_it() {
        let mut roster = Roster::new(vec!["a".into(), "b".into()], Vec::new());
        roster.sync(["a", "b", "c"]);
        let ids: Vec<String> = roster.apps().into_iter().map(|a| a.id).collect();
        let layout = test_layout(ids.len());

        // Drag running-only "c" before "b".
        let target_x = layout.apps[1].icon.x - 2.0;
        let action = plan_drag_move(&roster, &layout, &ids, "c", target_x);
        assert_eq!(action, DragAction::PinBefore(Some("b".into())));
    }

    #[test]
    fn dragging_unpinned_app_among_running_apps_reorders_without_pinning() {
        let mut roster = Roster::new(vec!["a".into()], Vec::new());
        roster.sync(["a", "b", "c"]);
        let ids: Vec<String> = roster.apps().into_iter().map(|a| a.id).collect();
        let layout = test_layout(ids.len());

        // Drag "c" slightly before "b" (both unpinned running apps).
        let target_x = layout.apps[1].icon.x + 2.0;
        let action = plan_drag_move(&roster, &layout, &ids, "c", target_x);
        assert_eq!(action, DragAction::MoveRunningBefore(Some("b".into())));
    }

    #[test]
    fn dragging_pinned_app_above_bar_triggers_unpin_zone() {
        // Pill top at y=1372, dpi=1.25 -> threshold = 60 px (y < 1312 unpins).
        let bottom = |y| is_drag_unpin_zone(BarPosition::Bottom, (500, y), 1372, 1.25);
        assert!(!bottom(1372));
        assert!(!bottom(1320));
        assert!(bottom(1300));
    }

    #[test]
    fn dragging_pinned_app_away_from_a_column_triggers_unpin_zone() {
        // Inner side of the left bar at x=100: unpins past 160. Right bar at x=2400: before 2340.
        let left = |x| is_drag_unpin_zone(BarPosition::Left, (x, 500), 100, 1.25);
        assert!(!left(100));
        assert!(!left(150));
        assert!(left(170));
        let right = |x| is_drag_unpin_zone(BarPosition::Right, (x, 500), 2400, 1.25);
        assert!(!right(2400));
        assert!(!right(2350));
        assert!(right(2330));
    }

    #[test]
    fn dragging_in_a_column_reorders_by_the_height_of_the_cursor() {
        let mut roster = Roster::new(vec!["a".into(), "b".into(), "c".into()], Vec::new());
        roster.sync(["a", "b", "c"]);
        let ids: Vec<String> = roster.apps().into_iter().map(|a| a.id).collect();
        for position in [BarPosition::Left, BarPosition::Right] {
            let layout = layout_bar(
                BarSpec {
                    position,
                    screen_width: 1080.0,
                    app_count: ids.len(),
                    ..BarSpec::default()
                },
                None,
                0.0,
            );
            // Drag "c" above "a": the cursor is a little over the first icon's top edge.
            let above_first = layout.apps[0].icon.y - 2.0;
            let action = plan_drag_move(&roster, &layout, &ids, "c", above_first);
            assert_eq!(
                action,
                DragAction::PinBefore(Some("a".into())),
                "{position:?}"
            );
        }
    }
}
