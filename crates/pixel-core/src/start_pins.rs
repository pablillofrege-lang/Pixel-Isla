//! What is pinned to the own Start, and what dragging a tile or its menu does to it.

use pixel_config::StartPin;

/// What the pointer means while it drags a tile over the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// On the middle of this tile: let go there, they go together in a folder.
    Into(usize),
    /// On the side of this tile: the dragged one takes its place.
    At(usize),
}

/// The drop at `(x, y)`, measured from the grid's corner, among `count` tiles.
/// Outside the tiles it is the nearest place.
#[must_use]
pub fn drop_at(x: f32, y: f32, cell: (f32, f32), columns: usize, count: usize) -> Drop {
    let column = ((x / cell.0).max(0.0) as usize).min(columns.saturating_sub(1));
    let index = (y / cell.1).max(0.0) as usize * columns + column;
    if index >= count {
        return Drop::At(count.saturating_sub(1));
    }
    let within = x / cell.0 - column as f32;
    if (0.25..=0.75).contains(&within) {
        Drop::Into(index)
    } else {
        Drop::At(index)
    }
}

/// The folder tile that holds the app `id`.
#[must_use]
pub fn folder_of(pins: &[StartPin], id: &str) -> Option<usize> {
    pins.iter().position(
        |pin| matches!(pin, StartPin::Folder { apps, .. } if apps.iter().any(|app| app == id)),
    )
}

#[must_use]
pub fn contains(pins: &[StartPin], id: &str) -> bool {
    app_tile(pins, id).is_some() || folder_of(pins, id).is_some()
}

fn app_tile(pins: &[StartPin], id: &str) -> Option<usize> {
    pins.iter()
        .position(|pin| matches!(pin, StartPin::App(app) if app == id))
}

pub fn pin(pins: &mut Vec<StartPin>, id: &str) {
    if !contains(pins, id) {
        pins.push(StartPin::App(id.to_owned()));
    }
}

/// Takes the app out of the folder at `index`: a folder left with one app gives
/// way to it, and an empty one goes. Returns how many tiles are left in its place.
fn take_from_folder(pins: &mut Vec<StartPin>, index: usize, id: &str) -> usize {
    let Some(StartPin::Folder { apps, .. }) = pins.get_mut(index) else {
        return 1;
    };
    apps.retain(|app| app != id);
    match apps.len() {
        0 => {
            pins.remove(index);
            0
        }
        1 => {
            let last = apps.remove(0);
            pins[index] = StartPin::App(last);
            1
        }
        _ => 1,
    }
}

/// Takes an app out of Start, wherever it is.
pub fn unpin(pins: &mut Vec<StartPin>, id: &str) {
    pins.retain(|pin| !matches!(pin, StartPin::App(app) if app == id));
    while let Some(folder) = folder_of(pins, id) {
        take_from_folder(pins, folder, id);
    }
}

/// Takes an app out of its folder and leaves it right behind it.
pub fn remove_from_folder(pins: &mut Vec<StartPin>, id: &str) {
    if let Some(folder) = folder_of(pins, id) {
        let left = take_from_folder(pins, folder, id);
        pins.insert(folder + left, StartPin::App(id.to_owned()));
    }
}

/// Puts the app in a folder of its own, in its place, or at the end when it was not
/// pinned. An app leaves the folder it was in. Returns the new folder's index.
pub fn new_folder(pins: &mut Vec<StartPin>, id: &str, name: &str) -> usize {
    remove_from_folder(pins, id);
    pin(pins, id);
    let index = app_tile(pins, id).unwrap_or(0);
    pins[index] = StartPin::Folder {
        name: name.to_owned(),
        apps: vec![id.to_owned()],
    };
    index
}

/// Gives the folder a new name; an empty one keeps the old.
pub fn rename(pins: &mut [StartPin], index: usize, new: &str) {
    let new = new.trim();
    if let Some(StartPin::Folder { name, .. }) = pins.get_mut(index)
        && !new.is_empty()
    {
        new.clone_into(name);
    }
}

/// Puts the folder's apps back in its place.
pub fn ungroup(pins: &mut Vec<StartPin>, index: usize) {
    if let Some(StartPin::Folder { apps, .. }) = pins.get(index) {
        let apps: Vec<StartPin> = apps.iter().cloned().map(StartPin::App).collect();
        pins.splice(index..=index, apps);
    }
}

/// Moves the tile `from` to `to`. A folder only moves: it never goes into another.
/// Returns where the dragged tile is now, or `None` when nothing changed or it went
/// into a folder.
pub fn drop_tile(
    pins: &mut Vec<StartPin>,
    from: usize,
    to: Drop,
    folder_name: &str,
) -> Option<usize> {
    let tile = pins.get(from)?.clone();
    let (Drop::Into(target) | Drop::At(target)) = to;
    if target == from || target >= pins.len() {
        return None;
    }
    match (to, tile) {
        (Drop::Into(_), StartPin::App(app)) => {
            match &mut pins[target] {
                StartPin::Folder { apps, .. } => apps.push(app),
                StartPin::App(first) => {
                    let first = std::mem::take(first);
                    pins[target] = StartPin::Folder {
                        name: folder_name.to_owned(),
                        apps: vec![first, app],
                    };
                }
            }
            pins.remove(from);
            None
        }
        (_, tile) => {
            pins.remove(from);
            pins.insert(target, tile);
            Some(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str) -> StartPin {
        StartPin::App(id.into())
    }

    fn folder(name: &str, apps: &[&str]) -> StartPin {
        StartPin::Folder {
            name: name.into(),
            apps: apps.iter().map(|app| (*app).to_owned()).collect(),
        }
    }

    #[test]
    fn the_middle_of_a_tile_joins_and_its_sides_take_its_place() {
        let at = |x, y| drop_at(x, y, (100.0, 90.0), 6, 8);
        assert_eq!(at(150.0, 40.0), Drop::Into(1));
        assert_eq!(at(110.0, 40.0), Drop::At(1));
        assert_eq!(at(190.0, 40.0), Drop::At(1));
        assert_eq!(at(150.0, 100.0), Drop::Into(7));
        assert_eq!(at(450.0, 100.0), Drop::At(7));
        assert_eq!(at(50.0, 900.0), Drop::At(7));
        assert_eq!(at(-20.0, -20.0), Drop::At(0));
        assert_eq!(at(9000.0, 10.0), Drop::At(5));
        assert_eq!(drop_at(0.0, 0.0, (1.0, 1.0), 6, 0), Drop::At(0));
    }

    #[test]
    fn dropping_an_app_on_another_makes_a_folder_and_on_a_folder_joins_it() {
        let mut pins = vec![app("a"), app("b"), app("c")];
        assert_eq!(drop_tile(&mut pins, 0, Drop::Into(2), "N"), None);
        assert_eq!(pins, [app("b"), folder("N", &["c", "a"])]);
        assert_eq!(drop_tile(&mut pins, 0, Drop::Into(1), "N"), None);
        assert_eq!(pins, [folder("N", &["c", "a", "b"])]);
    }

    #[test]
    fn a_tile_takes_the_place_of_another_and_a_folder_never_enters_one() {
        let mut pins = vec![app("a"), app("b"), folder("F", &["x", "y"])];
        assert_eq!(drop_tile(&mut pins, 0, Drop::At(1), "N"), Some(1));
        assert_eq!(pins, [app("b"), app("a"), folder("F", &["x", "y"])]);
        assert_eq!(drop_tile(&mut pins, 1, Drop::At(1), "N"), None);
        assert_eq!(drop_tile(&mut pins, 1, Drop::Into(1), "N"), None);
        assert_eq!(drop_tile(&mut pins, 2, Drop::Into(0), "N"), Some(0));
        assert_eq!(pins, [folder("F", &["x", "y"]), app("b"), app("a")]);
        assert_eq!(drop_tile(&mut pins, 0, Drop::At(2), "N"), Some(2));
        assert_eq!(pins, [app("b"), app("a"), folder("F", &["x", "y"])]);
        assert_eq!(drop_tile(&mut pins, 9, Drop::Into(0), "N"), None);
        assert_eq!(drop_tile(&mut pins, 0, Drop::At(9), "N"), None);
        assert_eq!(drop_tile(&mut Vec::new(), 0, Drop::At(0), "N"), None);
    }

    #[test]
    fn unpinning_reaches_into_folders_and_one_app_alone_needs_none() {
        let mut pins = vec![app("a"), folder("F", &["b", "c", "d"])];
        assert!(contains(&pins, "b"));
        unpin(&mut pins, "b");
        assert_eq!(pins, [app("a"), folder("F", &["c", "d"])]);
        unpin(&mut pins, "c");
        assert_eq!(pins, [app("a"), app("d")]);
        pin(&mut pins, "a");
        pin(&mut pins, "e");
        assert_eq!(pins, [app("a"), app("d"), app("e")]);
        let mut pins = vec![folder("F", &["b"])];
        unpin(&mut pins, "b");
        assert!(pins.is_empty());
    }

    #[test]
    fn an_app_leaves_its_folder_right_behind_it() {
        let mut pins = vec![folder("F", &["a", "b", "c"]), app("z")];
        remove_from_folder(&mut pins, "a");
        assert_eq!(pins, [folder("F", &["b", "c"]), app("a"), app("z")]);
        remove_from_folder(&mut pins, "b");
        assert_eq!(pins, [app("c"), app("b"), app("a"), app("z")]);
        remove_from_folder(&mut pins, "b");
        assert_eq!(pins.len(), 4);
        let mut pins = vec![folder("F", &["a"]), app("z")];
        remove_from_folder(&mut pins, "a");
        assert_eq!(pins, [app("a"), app("z")]);
    }

    #[test]
    fn a_new_folder_takes_the_place_of_its_app() {
        let mut pins = vec![app("a"), app("b")];
        assert_eq!(new_folder(&mut pins, "a", "N"), 0);
        assert_eq!(pins, [folder("N", &["a"]), app("b")]);
        // Not pinned yet: at the end.
        assert_eq!(new_folder(&mut pins, "c", "N"), 2);
        assert_eq!(pins[2], folder("N", &["c"]));
        // Out of a folder with more apps.
        let mut pins = vec![folder("F", &["a", "b", "c"])];
        assert_eq!(new_folder(&mut pins, "b", "N"), 1);
        assert_eq!(pins, [folder("F", &["a", "c"]), folder("N", &["b"])]);
    }

    #[test]
    fn a_folder_is_renamed_and_ungrouped_in_place() {
        let mut pins = vec![app("a"), folder("F", &["b", "c"]), app("d")];
        rename(&mut pins, 1, "  Juegos ");
        rename(&mut pins, 0, "x");
        rename(&mut pins, 9, "x");
        assert_eq!(pins[1], folder("Juegos", &["b", "c"]));
        rename(&mut pins, 1, "   ");
        assert_eq!(pins[1], folder("Juegos", &["b", "c"]));
        ungroup(&mut pins, 1);
        assert_eq!(pins, [app("a"), app("b"), app("c"), app("d")]);
        ungroup(&mut pins, 0);
        ungroup(&mut pins, 9);
        assert_eq!(pins.len(), 4);
    }
}
