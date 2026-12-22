//! What the own Start is showing and what its clicks, keys and drags do to it,
//! without a window, so it can be tested.

use std::{collections::HashMap, time::Instant};

use pixel_config::{BarPosition, StartPin};
use pixel_core::start_pins::{self, Drop};
use windows::Win32::Foundation::HWND;

use super::{
    ClickZone, EntryKind, SearchResults, StartClick, StartEntry, StartMenu, StartScene, StartTile,
    StartView, paint, search_entries,
};
use crate::{bar::menu, strings};

/// How far the pointer goes, pressed, before it drags instead of clicking (DIPs).
const DRAG_THRESHOLD: f32 = 6.0;
const NAME_MAX_CHARS: usize = 40;

/// A folder's name while it is being written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameEdit {
    pub folder: usize,
    pub text: String,
    /// All of it is selected: the first letter replaces it.
    pub selected: bool,
}

/// A tile pressed and maybe dragged.
#[derive(Clone, Copy, Debug)]
struct Drag {
    index: usize,
    from: (f32, f32),
    active: bool,
    over: Option<Drop>,
    moved: bool,
}

/// What the window must do after the pointer moved with a tile pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragStep {
    /// The drag begins now: the pointer is captured.
    pub started: bool,
    /// Wait again before the tile takes the place under the pointer.
    pub hold: bool,
    pub repaint: bool,
}

/// What the user changed, for the bar to save.
#[derive(Debug, Default)]
pub struct StartChanges {
    pub start_pins: Option<Vec<StartPin>>,
    pub bar_pin: Option<String>,
}

pub struct StartCallback {
    pub host_hwnd: HWND,
    pub dpi: f32,
    pub panel: (f32, f32),
    pub view: StartView,
    pub query: String,
    pub start_pins: Vec<StartPin>,
    pub bar_pins: Vec<String>,
    /// `start_pins` with names and icons, in the same order.
    pub tiles: Vec<StartTile>,
    pub all_apps: Vec<StartEntry>,
    /// Names of pinned apps that are not in `all_apps`.
    pub names: HashMap<String, String>,
    pub settings: Vec<StartEntry>,
    pub files: Vec<StartEntry>,
    pub search: SearchResults,
    pub selected_search: usize,
    pub scroll: f32,
    pub username: String,
    pub power_open: bool,
    pub menu: Option<StartMenu>,
    pub name_edit: Option<NameEdit>,
    pub caret: bool,
    drag: Option<Drag>,
    /// The left button is down and nothing has called the click off.
    pressed: bool,
    pub zones: Vec<ClickZone>,
    pub hovered_zone: Option<usize>,
    pub tracking_leave: bool,
    pub closing_window: bool,
    /// The Start is closing because something was launched from it: the new
    /// window takes the focus, so it is not handed back to the previous one.
    pub launched: bool,
    /// When the Start was last shown (see [`super::START_FOCUS_GRACE_MS`]).
    pub shown_at: Option<Instant>,
    pub changes: StartChanges,
}

/// What letting go of the left button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    Dropped,
    Click,
    Nothing,
}

/// What an app offers in its menu, in order. A row without action is
/// dimmed.
pub fn app_actions(
    app: &StartEntry,
    start_pins: &[StartPin],
    bar_pins: &[String],
) -> Vec<(String, Option<StartClick>)> {
    let t = strings::text();
    let st = &t.start_menu;
    let classic = menu::is_classic_app(&app.bar_id);
    let pinned = start_pins::contains(start_pins, &app.pin_id);
    let id = || app.pin_id.clone();
    let mut rows = Vec::new();
    let mut row = |label: &str, action: Option<StartClick>| {
        rows.push((menu::clean_label(label), action));
    };
    if classic {
        row(
            t.run_as_admin,
            Some(StartClick::RunAsAdmin(app.target.clone())),
        );
    }
    if pinned {
        row(st.unpin_from_start, Some(StartClick::UnpinStart(id())));
    } else {
        row(st.pin_to_start, Some(StartClick::PinStart(id())));
    }
    if start_pins::folder_of(start_pins, &app.pin_id).is_some() {
        row(
            st.remove_from_folder,
            Some(StartClick::RemoveFromFolder(id())),
        );
    }
    row(st.new_folder, Some(StartClick::NewFolder(id())));
    row(
        t.bar_pin,
        (!bar_pins.contains(&app.bar_id)).then(|| StartClick::PinBar(app.bar_id.clone())),
    );
    if classic {
        row(
            t.bar_open_file_location,
            Some(StartClick::OpenLocation(app.bar_id.clone())),
        );
    }
    row(st.uninstall, Some(StartClick::Uninstall));
    rows
}

fn folder_actions(index: usize) -> Vec<(String, Option<StartClick>)> {
    let t = strings::text();
    vec![
        (
            menu::clean_label(t.open),
            Some(StartClick::OpenFolder(index)),
        ),
        (
            t.start_menu.rename.to_owned(),
            Some(StartClick::RenameFolder(index)),
        ),
        (
            t.start_menu.ungroup.to_owned(),
            Some(StartClick::Ungroup(index)),
        ),
    ]
}

impl StartCallback {
    pub fn new(host_hwnd: HWND, username: String, settings: Vec<StartEntry>) -> Self {
        Self {
            host_hwnd,
            dpi: 1.0,
            panel: (super::START_W, super::START_H),
            view: StartView::Pinned,
            query: String::new(),
            start_pins: Vec::new(),
            bar_pins: Vec::new(),
            tiles: Vec::new(),
            all_apps: Vec::new(),
            names: HashMap::new(),
            settings,
            files: Vec::new(),
            search: SearchResults::default(),
            selected_search: 0,
            scroll: 0.0,
            username,
            power_open: false,
            menu: None,
            name_edit: None,
            caret: true,
            drag: None,
            pressed: false,
            zones: Vec::new(),
            hovered_zone: None,
            tracking_leave: false,
            closing_window: false,
            launched: false,
            shown_at: None,
            changes: StartChanges::default(),
        }
    }

    /// Back to how it opens: the pinned tiles, nothing written, no menu.
    pub fn reset(&mut self) {
        self.view = StartView::Pinned;
        self.query.clear();
        self.search = SearchResults::default();
        self.selected_search = 0;
        self.scroll = 0.0;
        self.power_open = false;
        self.menu = None;
        self.name_edit = None;
        self.caret = true;
        self.drag = None;
        self.hovered_zone = None;
        self.tracking_leave = false;
    }

    fn known(&self, id: &str) -> Option<&StartEntry> {
        self.all_apps.iter().find(|app| app.pin_id == id)
    }

    /// The pinned apps nobody has a name for yet.
    pub fn unnamed_pins(&self) -> Vec<String> {
        self.start_pins
            .iter()
            .flat_map(|pin| match pin {
                StartPin::App(id) => std::slice::from_ref(id),
                StartPin::Folder { apps, .. } => apps,
            })
            .filter(|id| self.known(id).is_none() && !self.names.contains_key(*id))
            .cloned()
            .collect()
    }

    pub fn rebuild_tiles(&mut self) {
        let entry = |id: &String| {
            let known = self.known(id);
            let name = known
                .map(|app| app.name.clone())
                .or_else(|| self.names.get(id).cloned())
                .unwrap_or_else(|| crate::bar::app_label(id));
            let mut entry = StartEntry::new(name, id.clone(), EntryKind::App);
            entry.pin_id.clone_from(id);
            entry.bar_id = known.map_or_else(|| id.clone(), |app| app.bar_id.clone());
            entry
        };
        let tiles = self
            .start_pins
            .iter()
            .map(|pin| match pin {
                StartPin::App(id) => StartTile::App(entry(id)),
                StartPin::Folder { name, apps } => StartTile::Folder {
                    name: name.clone(),
                    apps: apps.iter().map(entry).collect(),
                },
            })
            .collect();
        self.tiles = tiles;
        self.clamp_scroll();
    }

    pub fn clamp_scroll(&mut self) {
        let max = paint::max_scroll(self.view, &self.tiles, &self.all_apps, self.panel.1);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    /// Changes what is pinned to Start, for the bar to save.
    fn edit_pins(&mut self, edit: impl FnOnce(&mut Vec<StartPin>)) {
        let open = match self.view {
            StartView::Folder(index) => self.start_pins.get(index).cloned(),
            _ => None,
        };
        edit(&mut self.start_pins);
        // The open folder may have moved, or be gone.
        if let (StartView::Folder(index), Some(open)) = (self.view, open) {
            if let Some(now) = self.start_pins.iter().position(|pin| *pin == open) {
                self.view = StartView::Folder(now);
            } else if self.folder_name(index).is_none() {
                self.show_view(StartView::Pinned);
            }
        }
        self.rebuild_tiles();
        self.changes.start_pins = Some(self.start_pins.clone());
    }

    pub fn update_search(&mut self) {
        self.search = search_entries(&self.query, &self.all_apps, &self.settings, &self.files);
        self.selected_search = 0;
    }

    pub fn show_view(&mut self, view: StartView) {
        self.view = view;
        self.scroll = 0.0;
        self.power_open = false;
        self.menu = None;
        self.name_edit = None;
    }

    fn folder_name(&self, index: usize) -> Option<&str> {
        match self.start_pins.get(index) {
            Some(StartPin::Folder { name, .. }) => Some(name),
            _ => None,
        }
    }

    /// Opens the folder; with `selected` its name is ready to be replaced.
    fn edit_name(&mut self, index: usize, selected: bool) {
        let Some(name) = self.folder_name(index).map(str::to_owned) else {
            return;
        };
        self.show_view(StartView::Folder(index));
        self.name_edit = Some(NameEdit {
            folder: index,
            text: name,
            selected,
        });
        self.caret = true;
    }

    /// Keeps the name being written. Does nothing when there is none.
    pub fn commit_name(&mut self) {
        if let Some(edit) = self.name_edit.take()
            && self
                .folder_name(edit.folder)
                .is_some_and(|name| name != edit.text)
        {
            self.edit_pins(|pins| start_pins::rename(pins, edit.folder, &edit.text));
        }
    }

    /// Takes an app out of its folder or of Start; an open folder that ends with it
    /// goes back to the tiles.
    fn take_out(&mut self, id: &str, out: impl FnOnce(&mut Vec<StartPin>)) {
        let ends = start_pins::folder_of(&self.start_pins, id).is_some_and(|folder| {
            self.view == StartView::Folder(folder)
                && matches!(&self.start_pins[folder],
                    StartPin::Folder { apps, .. } if apps.len() <= 2)
        });
        self.edit_pins(out);
        if ends {
            self.show_view(StartView::Pinned);
        }
    }

    /// Does what a click asks when it only concerns the Start itself. Gives the click
    /// back when it opens something outside.
    pub fn click(&mut self, action: StartClick) -> Option<StartClick> {
        if !matches!(action, StartClick::EditName(_)) {
            self.commit_name();
        }
        self.menu = None;
        match action {
            StartClick::CloseMenu | StartClick::Nothing => {}
            StartClick::ToggleAllApps => self.show_view(match self.view {
                StartView::Pinned => StartView::AllApps,
                StartView::AllApps | StartView::Folder(_) => StartView::Pinned,
            }),
            StartClick::Tile(index) => match self.tiles.get(index) {
                Some(StartTile::App(app)) => return Some(StartClick::LaunchEntry(app.clone())),
                Some(StartTile::Folder { .. }) => self.show_view(StartView::Folder(index)),
                None => {}
            },
            StartClick::OpenFolder(index) => self.show_view(StartView::Folder(index)),
            StartClick::RenameFolder(index) => self.edit_name(index, true),
            StartClick::EditName(index) => {
                if let Some(edit) = &mut self.name_edit {
                    edit.selected = false;
                    self.caret = true;
                } else {
                    self.edit_name(index, false);
                }
            }
            StartClick::Ungroup(index) => {
                self.edit_pins(|pins| start_pins::ungroup(pins, index));
                self.show_view(StartView::Pinned);
            }
            StartClick::PinStart(id) => self.edit_pins(|pins| start_pins::pin(pins, &id)),
            StartClick::UnpinStart(id) => {
                self.take_out(&id, |pins| start_pins::unpin(pins, &id));
            }
            StartClick::RemoveFromFolder(id) => {
                self.take_out(&id, |pins| start_pins::remove_from_folder(pins, &id));
            }
            StartClick::NewFolder(id) => {
                let mut index = 0;
                let name = strings::text().start_menu.folder;
                self.edit_pins(|pins| index = start_pins::new_folder(pins, &id, name));
                // From a result: the folder is seen once the search is gone.
                self.query.clear();
                self.update_search();
                self.edit_name(index, true);
            }
            StartClick::PinBar(id) => {
                self.bar_pins.push(id.clone());
                self.changes.bar_pin = Some(id);
            }
            StartClick::SelectSearchIndex(index) => {
                if self.selected_search == index {
                    let chosen = self.search.flat_items().get(index).copied().cloned();
                    return chosen.map(StartClick::LaunchEntry);
                }
                self.selected_search = index;
            }
            StartClick::TogglePowerMenu => self.power_open = !self.power_open,
            outside => {
                self.power_open = false;
                return Some(outside);
            }
        }
        None
    }

    /// What it shows now, fully open above a bar.
    pub fn scene(&self) -> StartScene<'_> {
        StartScene {
            view: self.view,
            query: &self.query,
            tiles: &self.tiles,
            all_apps: &self.all_apps,
            search: &self.search,
            selected_search: self.selected_search,
            scroll: self.scroll,
            username: &self.username,
            power_open: self.power_open,
            hovered: self.hovered_zone,
            start_pins: &self.start_pins,
            bar_pins: &self.bar_pins,
            menu: self.menu.as_ref(),
            name_edit: self.name_edit.as_ref(),
            caret: self.caret,
            dragged: self.dragged(),
            anchor_dip: 0.0,
            position: BarPosition::Bottom,
            panel: self.panel,
            progress: 1.0,
            dpi: self.dpi,
        }
    }

    /// The zone under a point, the last painted first.
    pub fn zone_at(&self, x: f32, y: f32) -> Option<usize> {
        self.zones.iter().rposition(|zone| zone.contains(x, y))
    }

    pub fn action_at(&self, x: f32, y: f32) -> Option<StartClick> {
        self.zone_at(x, y).map(|i| self.zones[i].action.clone())
    }

    /// The right button at a point: the menu of the app or folder there, if any.
    pub fn open_menu(&mut self, x: f32, y: f32) {
        self.commit_name();
        if matches!(self.action_at(x, y), Some(StartClick::Power(_))) {
            return;
        }
        // An open menu covers everything: look at what is below it.
        let below = self
            .zones
            .iter()
            .position(|zone| matches!(zone.action, StartClick::CloseMenu))
            .unwrap_or(self.zones.len());
        if self.zones[below..]
            .iter()
            .skip(1)
            .any(|zone| zone.contains(x, y))
        {
            return;
        }
        self.menu = None;
        self.power_open = false;
        let under = self.zones[..below]
            .iter()
            .rev()
            .find(|zone| zone.contains(x, y))
            .map(|zone| &zone.action);
        let app_rows = |app: &StartEntry| {
            (app.kind == EntryKind::App).then(|| app_actions(app, &self.start_pins, &self.bar_pins))
        };
        let rows = match under {
            Some(StartClick::Tile(index)) => match self.tiles.get(*index) {
                Some(StartTile::App(app)) => app_rows(app),
                Some(StartTile::Folder { .. }) => Some(folder_actions(*index)),
                None => None,
            },
            Some(StartClick::LaunchEntry(app)) => app_rows(app),
            Some(StartClick::SelectSearchIndex(index)) => {
                let found = self.search.flat_items();
                found.get(*index).copied().and_then(app_rows)
            }
            _ => None,
        };
        self.menu = rows.map(|rows| StartMenu { x, y, rows });
    }

    /// A letter typed: into the folder's name, or into the search.
    pub fn type_char(&mut self, ch: char) {
        self.caret = true;
        self.menu = None;
        if let Some(edit) = &mut self.name_edit {
            if std::mem::take(&mut edit.selected) {
                edit.text.clear();
            }
            if edit.text.chars().count() < NAME_MAX_CHARS {
                edit.text.push(ch);
            }
        } else if self.query.len() < 80 {
            self.query.push(ch);
            self.power_open = false;
            self.update_search();
        }
    }

    pub fn backspace(&mut self) {
        self.caret = true;
        self.menu = None;
        if let Some(edit) = &mut self.name_edit {
            if std::mem::take(&mut edit.selected) {
                edit.text.clear();
            } else {
                edit.text.pop();
            }
        } else if self.query.pop().is_some() {
            self.update_search();
        }
    }

    /// Esc: leaves the drag, the menu or the name. `false` when there was none, and
    /// then it closes the Start.
    pub fn escape(&mut self) -> bool {
        self.pressed = false;
        self.end_drag(false) || self.menu.take().is_some() || self.name_edit.take().is_some()
    }

    /// The left button went down: a tile there may be dragged.
    pub fn press(&mut self, x: f32, y: f32) {
        self.pressed = true;
        self.drag = match self.action_at(x, y) {
            Some(StartClick::Tile(index)) => Some(Drag {
                index,
                from: (x, y),
                active: false,
                over: None,
                moved: false,
            }),
            _ => None,
        };
    }

    /// The left button went up: whether that is a click, and not the end of a drag or
    /// of a press that Esc called off.
    pub fn release(&mut self) -> Release {
        let pressed = std::mem::take(&mut self.pressed);
        if self.end_drag(true) {
            Release::Dropped
        } else if pressed {
            Release::Click
        } else {
            Release::Nothing
        }
    }

    /// Something else took the pointer: neither a drop nor a click.
    pub fn lose_pointer(&mut self) -> bool {
        self.pressed = false;
        self.end_drag(false)
    }

    /// The dragged tile and the one it would join.
    pub fn dragged(&self) -> Option<(usize, Option<usize>)> {
        self.drag.filter(|drag| drag.active).map(|drag| {
            let into = match drag.over {
                Some(Drop::Into(target)) => Some(target),
                _ => None,
            };
            (drag.index, into)
        })
    }

    pub fn drag_to(&mut self, x: f32, y: f32) -> DragStep {
        let count = self.tiles.len();
        let Some(drag) = &mut self.drag else {
            return DragStep::default();
        };
        let far = (x - drag.from.0).hypot(y - drag.from.1) >= DRAG_THRESHOLD;
        if !drag.active && !far {
            return DragStep::default();
        }
        let started = !std::mem::replace(&mut drag.active, true);
        let folder = matches!(
            self.start_pins.get(drag.index),
            Some(StartPin::Folder { .. })
        );
        let over = match paint::drop_at((x, y), self.panel.0, self.scroll, count) {
            Drop::Into(target) | Drop::At(target) if target == drag.index => None,
            // A folder never goes into another tile: it takes its place.
            Drop::Into(target) if folder => Some(Drop::At(target)),
            over => Some(over),
        };
        let changed = over != drag.over;
        drag.over = over;
        DragStep {
            started,
            hold: changed && matches!(over, Some(Drop::At(_))),
            repaint: started || changed,
        }
    }

    /// The pointer stayed still on the side of a tile: the dragged one takes its place.
    pub fn drag_settle(&mut self) -> bool {
        let Some(mut drag) = self.drag.filter(|drag| drag.active) else {
            return false;
        };
        let Some(to @ Drop::At(_)) = drag.over else {
            return false;
        };
        let name = strings::text().start_menu.folder;
        let Some(index) = start_pins::drop_tile(&mut self.start_pins, drag.index, to, name) else {
            return false;
        };
        drag.index = index;
        drag.over = None;
        drag.moved = true;
        self.drag = Some(drag);
        self.rebuild_tiles();
        true
    }

    /// The end of a press. With `drop` the tile stays where the pointer says; without
    /// it, where it already was. `true` when there was a drag, so it was not a click.
    pub fn end_drag(&mut self, drop: bool) -> bool {
        let Some(drag) = self.drag.filter(|drag| drag.active) else {
            self.drag = None;
            return false;
        };
        let mut moved = drag.moved;
        if drop {
            if let Some(to @ Drop::Into(_)) = drag.over {
                let name = strings::text().start_menu.folder;
                start_pins::drop_tile(&mut self.start_pins, drag.index, to, name);
                moved = true;
            } else {
                moved |= self.drag_settle();
            }
        }
        self.drag = None;
        if moved {
            self.edit_pins(|_| {});
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(pins: &[&str]) -> StartCallback {
        let mut st = StartCallback::new(HWND::default(), "u".into(), Vec::new());
        st.start_pins = pins
            .iter()
            .map(|id| StartPin::App((*id).to_owned()))
            .collect();
        st.rebuild_tiles();
        st
    }

    fn app(name: &str, id: &str) -> StartEntry {
        StartEntry::new(name.into(), id.into(), EntryKind::App)
    }

    fn folder(name: &str, apps: &[&str]) -> StartPin {
        StartPin::Folder {
            name: name.into(),
            apps: apps.iter().map(|app| (*app).to_owned()).collect(),
        }
    }

    fn labels(rows: &[(String, Option<StartClick>)]) -> Vec<&str> {
        rows.iter().map(|(label, _)| label.as_str()).collect()
    }

    /// The middle of tile `index`, plus `side` of its width.
    fn at(index: usize, side: f32) -> (f32, f32) {
        let (w, h) = paint::tile_size(super::super::START_W);
        (24.0 + w * (index as f32 + 0.5 + side), 117.0 + h * 0.5)
    }

    /// A tile's zones, as the painting leaves them.
    fn with_zones(mut st: StartCallback) -> StartCallback {
        let (w, h) = paint::tile_size(super::super::START_W);
        st.zones = (0..st.tiles.len())
            .map(|i| ClickZone {
                rect: [
                    24.0 + w * i as f32,
                    117.0,
                    24.0 + w * (i + 1) as f32,
                    117.0 + h,
                ],
                action: StartClick::Tile(i),
            })
            .collect();
        st
    }

    #[test]
    fn esc_in_the_middle_of_a_drag_is_not_a_click() {
        let mut st = with_zones(start(&["a", "b", "c"]));
        let (from, to) = (at(0, 0.0), at(2, 0.0));
        st.press(from.0, from.1);
        st.drag_to(to.0, to.1);
        assert!(st.dragged().is_some());
        assert!(st.escape());
        assert_eq!(st.release(), Release::Nothing);
        // The next press is a normal one, and so is losing the pointer in between.
        st.press(from.0, from.1);
        assert_eq!(st.release(), Release::Click);
        st.press(from.0, from.1);
        assert!(!st.lose_pointer());
        assert_eq!(st.release(), Release::Nothing);
    }

    #[test]
    fn an_open_folder_stays_open_when_an_earlier_app_is_unpinned() {
        let mut st = start(&["a", "b"]);
        st.start_pins.push(folder("F", &["x", "y", "z"]));
        st.rebuild_tiles();
        st.click(StartClick::Tile(2));
        st.click(StartClick::UnpinStart("a".into()));
        assert_eq!(st.view, StartView::Folder(1));
        assert!(matches!(st.tiles.get(1), Some(StartTile::Folder { .. })));
        // And one of its own apps leaves without closing it.
        st.click(StartClick::UnpinStart("x".into()));
        assert_eq!(st.view, StartView::Folder(1));
    }

    #[test]
    fn the_menu_of_an_app_keeps_its_order() {
        let t = strings::text();
        let st = &t.start_menu;
        let classic = app("App", r"c:\a\app.exe");
        let clean = menu::clean_label;
        let rows = app_actions(&classic, &[], &[]);
        assert_eq!(
            labels(&rows),
            [
                &clean(t.run_as_admin),
                st.pin_to_start,
                st.new_folder,
                &clean(t.bar_pin),
                &clean(t.bar_open_file_location),
                st.uninstall
            ]
        );
        assert!(rows.iter().all(|(_, action)| action.is_some()));
        // In a folder and already on the bar.
        let pins = [folder("F", &[r"c:\a\app.exe", "x"])];
        let rows = app_actions(&classic, &pins, &[r"c:\a\app.exe".into()]);
        assert_eq!(rows[1].0, st.unpin_from_start);
        assert_eq!(rows[2].0, st.remove_from_folder);
        assert!(rows[4].1.is_none(), "already on the bar: dimmed");
        // A Store app has neither administrator nor file location.
        let store = app("Notas", r"shell:AppsFolder\Notas_x!App");
        assert_eq!(app_actions(&store, &[], &[]).len(), 4);
    }

    #[test]
    fn pinned_apps_take_the_name_of_the_start_menu() {
        let mut st = start(&[r"c:\g\chrome.exe", r"c:\r\raro.exe", r"c:\n\nadie.exe"]);
        st.all_apps = vec![app("Google Chrome", r"C:\G\chrome.exe")];
        st.names.insert(r"c:\r\raro.exe".into(), "Raro 3".into());
        st.rebuild_tiles();
        let names: Vec<&str> = st
            .tiles
            .iter()
            .map(|tile| match tile {
                StartTile::App(app) => app.name.as_str(),
                StartTile::Folder { name, .. } => name,
            })
            .collect();
        assert_eq!(names, ["Google Chrome", "Raro 3", "nadie"]);
        assert_eq!(st.unnamed_pins(), [r"c:\n\nadie.exe"]);
    }

    #[test]
    fn a_new_folder_opens_with_its_name_ready_to_replace() {
        let mut st = start(&["a", "b"]);
        assert!(st.click(StartClick::NewFolder("b".into())).is_none());
        assert_eq!(st.view, StartView::Folder(1));
        for ch in "Uno".chars() {
            st.type_char(ch);
        }
        assert!(st.query.is_empty(), "it is not a search");
        st.commit_name();
        assert_eq!(st.start_pins[1], folder("Uno", &["b"]));
        assert_eq!(st.changes.start_pins.as_ref(), Some(&st.start_pins));
        // Esc leaves the old name.
        st.click(StartClick::RenameFolder(1));
        st.backspace();
        st.type_char('x');
        assert!(st.escape());
        assert_eq!(st.start_pins[1], folder("Uno", &["b"]));
        assert!(!st.escape(), "nothing left: it closes the Start");
        // A click elsewhere keeps what was written.
        st.click(StartClick::EditName(1));
        st.type_char('!');
        st.click(StartClick::ToggleAllApps);
        assert_eq!(st.start_pins[1], folder("Uno!", &["b"]));
        assert_eq!(st.view, StartView::Pinned);
    }

    #[test]
    fn a_folder_that_ends_goes_back_to_the_tiles() {
        let mut st = start(&["a"]);
        st.start_pins.push(folder("F", &["b", "c", "d"]));
        st.rebuild_tiles();
        st.click(StartClick::Tile(1));
        assert_eq!(st.view, StartView::Folder(1));
        st.click(StartClick::RemoveFromFolder("b".into()));
        assert_eq!(st.view, StartView::Folder(1));
        st.click(StartClick::UnpinStart("c".into()));
        assert_eq!(st.view, StartView::Pinned);
        assert_eq!(
            st.start_pins,
            ["a", "d", "b"].map(|id| StartPin::App(id.into()))
        );
    }

    #[test]
    fn pinning_to_the_bar_dims_the_row_at_once() {
        let mut st = start(&["a"]);
        st.click(StartClick::PinBar("a".into()));
        assert_eq!(st.changes.bar_pin.as_deref(), Some("a"));
        assert!(st.changes.start_pins.is_none());
        assert_eq!(st.bar_pins, ["a"]);
    }

    #[test]
    fn a_small_move_is_still_a_click() {
        let mut st = with_zones(start(&["a", "b"]));
        let (x, y) = at(0, 0.0);
        st.press(x, y);
        assert_eq!(st.drag_to(x + 3.0, y), DragStep::default());
        assert!(!st.end_drag(true));
        assert!(st.changes.start_pins.is_none());
    }

    #[test]
    fn a_tile_let_go_on_the_middle_of_another_makes_a_folder() {
        let mut st = with_zones(start(&["a", "b", "c"]));
        let (x, y) = at(0, 0.0);
        st.press(x, y);
        let (x, y) = at(2, 0.0);
        let step = st.drag_to(x, y);
        assert!(step.started && step.repaint && !step.hold);
        assert_eq!(st.dragged(), Some((0, Some(2))));
        assert!(!st.drag_settle(), "the middle never moves tiles");
        assert!(st.end_drag(true));
        let name = strings::text().start_menu.folder;
        assert_eq!(
            st.start_pins,
            [StartPin::App("b".into()), folder(name, &["c", "a"])]
        );
        assert!(st.changes.start_pins.is_some());
        assert_eq!(st.view, StartView::Pinned);
    }

    #[test]
    fn a_tile_held_on_the_side_of_another_takes_its_place() {
        let mut st = with_zones(start(&["a", "b", "c"]));
        let (x, y) = at(0, 0.0);
        st.press(x, y);
        let (x, y) = at(1, 0.4);
        assert!(st.drag_to(x, y).hold);
        assert!(!st.drag_to(x + 1.0, y).hold, "the wait is not restarted");
        assert!(st.drag_settle());
        assert_eq!(st.dragged(), Some((1, None)));
        assert!(st.changes.start_pins.is_none(), "saved only at the end");
        assert!(st.escape());
        assert_eq!(
            st.start_pins,
            ["b", "a", "c"].map(|id| StartPin::App(id.into()))
        );
        assert!(st.changes.start_pins.is_some());
    }

    #[test]
    fn a_folder_moves_but_never_joins() {
        let mut st = start(&["a", "b"]);
        st.start_pins.push(folder("F", &["x", "y"]));
        st.rebuild_tiles();
        let mut st = with_zones(st);
        let (x, y) = at(2, 0.0);
        st.press(x, y);
        let (x, y) = at(0, 0.0);
        assert!(st.drag_to(x, y).hold);
        assert_eq!(st.dragged(), Some((2, None)));
        assert!(st.end_drag(true));
        assert_eq!(st.start_pins[0], folder("F", &["x", "y"]));
        assert_eq!(st.start_pins.len(), 3);
    }

    #[test]
    fn the_right_button_changes_the_menu_and_clicks_elsewhere_close_it() {
        let mut st = start(&["a"]);
        st.start_pins.push(folder("F", &["x", "y"]));
        st.rebuild_tiles();
        let mut st = with_zones(st);
        let (x, y) = at(1, 0.0);
        st.open_menu(x, y);
        assert_eq!(st.menu.as_ref().map(|menu| menu.rows.len()), Some(3));
        // As painted: the menu's zones go over the tiles.
        st.zones.push(ClickZone {
            rect: [0.0, 0.0, 660.0, 720.0],
            action: StartClick::CloseMenu,
        });
        st.zones.push(ClickZone {
            rect: [x, y, x + 206.0, y + 100.0],
            action: StartClick::Nothing,
        });
        st.open_menu(x + 5.0, y + 5.0);
        assert_eq!(st.menu.as_ref().map(|menu| menu.rows.len()), Some(3));
        let (x, y) = at(0, 0.0);
        assert!(matches!(st.action_at(x, y), Some(StartClick::CloseMenu)));
        st.open_menu(x, y);
        assert!(st.menu.as_ref().is_some_and(|menu| menu.rows.len() > 3));
        assert!(st.click(StartClick::CloseMenu).is_none());
        assert!(st.menu.is_none());
    }

    #[test]
    fn a_found_app_has_the_menu_and_a_setting_does_not() {
        let mut st = start(&[]);
        st.all_apps = vec![app("Paint", "paint"), app("Paint 3D", "paint3d")];
        st.settings = vec![StartEntry::new(
            "Paint ajustes".into(),
            "ms-settings:paint".into(),
            EntryKind::Setting,
        )];
        st.query = "paint".into();
        st.update_search();
        let kinds: Vec<_> = st.search.flat_items().iter().map(|e| e.kind).collect();
        for (index, kind) in kinds.into_iter().enumerate() {
            st.zones = vec![ClickZone {
                rect: [0.0, 0.0, 100.0, 30.0],
                action: StartClick::SelectSearchIndex(index),
            }];
            st.open_menu(10.0, 10.0);
            assert_eq!(st.menu.is_some(), kind == EntryKind::App);
        }
        assert!(st.click(StartClick::NewFolder("paint".into())).is_none());
        assert!(st.query.is_empty());
        assert_eq!(st.view, StartView::Folder(0));
        assert!(st.name_edit.is_some());
    }
}
