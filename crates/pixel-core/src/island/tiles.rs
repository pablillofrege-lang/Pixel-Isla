//! Platform-independent store for live local-API tiles (`/tile`).

/// Visual status of a tile card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TileState {
    #[default]
    Normal,
    Ok,
    Warn,
    Error,
}

impl TileState {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ok" | "pass" | "passing" | "success" | "green" => Self::Ok,
            "warn" | "warning" | "amber" | "yellow" => Self::Warn,
            "err" | "error" | "fail" | "failed" | "red" => Self::Error,
            _ => Self::Normal,
        }
    }
}

/// One live tile pushed via `/tile` or `pixel-isla --tile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileItem {
    pub id: String,
    pub title: String,
    pub value: String,
    pub state: TileState,
}

/// Request decoded from `/tile` (GET query or POST JSON).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TileCommand {
    Upsert(TileItem),
    Remove { id: String },
}

const MAX_TILES: usize = 12;

/// In-memory collection of active tiles shown in the dynamic Tiles tab.
#[derive(Clone, Debug, Default)]
pub struct TileStore {
    items: Vec<TileItem>,
}

impl TileStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, cmd: TileCommand) -> bool {
        match cmd {
            TileCommand::Remove { id } => {
                let before = self.items.len();
                self.items.retain(|t| t.id != id);
                self.items.len() != before
            }
            TileCommand::Upsert(tile) => {
                if let Some(existing) = self.items.iter_mut().find(|t| t.id == tile.id) {
                    if *existing == tile {
                        return false;
                    }
                    *existing = tile;
                    return true;
                }
                if self.items.len() >= MAX_TILES {
                    self.items.remove(0);
                }
                self.items.push(tile);
                true
            }
        }
    }

    #[must_use]
    pub fn items(&self) -> &[TileItem] {
        &self.items
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn upsert_update_and_remove_tiles() {
        let mut store = TileStore::new();
        assert!(store.is_empty());

        let changed = store.apply(TileCommand::Upsert(TileItem {
            id: "ci".into(),
            title: "main".into(),
            value: "passing".into(),
            state: TileState::parse("ok"),
        }));
        assert!(changed);
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].state, TileState::Ok);

        // Updating in-place keeps count at 1.
        assert!(store.apply(TileCommand::Upsert(TileItem {
            id: "ci".into(),
            title: "main".into(),
            value: "failed".into(),
            state: TileState::parse("error"),
        })));
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].state, TileState::Error);

        assert!(store.apply(TileCommand::Remove { id: "ci".into() }));
        assert!(store.is_empty());
    }
}
