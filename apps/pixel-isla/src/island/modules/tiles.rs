//! Live tiles pushed by scripts to the local API (`/tile`): a card tab with a
//! grid of tiles, shown only while there is at least one.

use anyhow::Result;
use pixel_core::island::tiles::{TileCommand, TileItem, TileState};
use windows::UI::{Color, Composition::ContainerVisual};

use super::notifications::scrolled;
use crate::{
    gfx::{Canvas, TextStyle},
    island::{
        face::painted,
        module::{Cx, Effect, Module, Part, Seen, Shared, TabId, TabInfo, Zone},
    },
};

const GLYPH: char = '\u{E80A}';
const CONTENT_HEIGHT: f32 = 175.0;
const MARGIN: f32 = 22.0;
const GAP: f32 = 10.0;
const TILE_HEIGHT: f32 = 76.0;
const COLUMNS: usize = 2;

/// A tile arrived: store it and redraw what shows it.
pub fn apply(command: TileCommand, cx: &mut Cx) {
    if cx.shared.tiles.apply(command) {
        cx.effects.push(Effect::Invalidate(Part::Tabs));
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Tiles)));
    }
}

fn state_colour(state: TileState) -> Option<Color> {
    let rgb = |r, g, b| {
        Some(Color {
            A: 255,
            R: r,
            G: g,
            B: b,
        })
    };
    match state {
        TileState::Normal => None,
        TileState::Ok => rgb(48, 209, 88),
        TileState::Warn => rgb(255, 159, 10),
        TileState::Error => rgb(255, 69, 58),
    }
}

pub struct Tiles {
    /// First row on show.
    offset: usize,
    rows_visible: usize,
}

impl Tiles {
    pub fn new() -> Self {
        Self {
            offset: 0,
            rows_visible: 2,
        }
    }
}

impl Default for Tiles {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Tiles {
    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        (!shared.tiles.is_empty()).then_some(TabInfo {
            id: TabId::Tiles,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        if !seen.card {
            self.offset = 0;
        }
        Ok(())
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let (width, height) = (width.max(1.0), height.max(1.0));
        let s = cx.shared.scale.max(0.01);
        let items = cx.shared.tiles.items();
        let rows = items.len().div_ceil(COLUMNS);
        self.rows_visible =
            (((CONTENT_HEIGHT - 8.0 + GAP) / (TILE_HEIGHT + GAP)).floor() as usize).max(1);
        self.offset = self.offset.min(rows.saturating_sub(self.rows_visible));
        let offset = self.offset;
        let visible = self.rows_visible;
        let visual = painted(&cx.shared.gfx, width, height, |k| {
            let column_w =
                (width - 2.0 * MARGIN * s - GAP * s * (COLUMNS as f32 - 1.0)) / COLUMNS as f32;
            for (row, chunk) in items.chunks(COLUMNS).skip(offset).take(visible).enumerate() {
                for (col, tile) in chunk.iter().enumerate() {
                    let x = MARGIN * s + col as f32 * (column_w + GAP * s);
                    let y = (4.0 + row as f32 * (TILE_HEIGHT + GAP)) * s;
                    paint_tile(k, tile, x, y, column_w, TILE_HEIGHT * s, s)?;
                }
            }
            Ok(())
        })?;
        Ok(Some(visual))
    }

    fn wheel(&mut self, notches: i32, zone: Zone, cx: &mut Cx) -> Result<bool> {
        if !matches!(zone, Zone::Card { .. }) {
            return Ok(false);
        }
        let rows = cx.shared.tiles.items().len().div_ceil(COLUMNS);
        let next = scrolled(self.offset, notches, rows, self.rows_visible);
        if next == self.offset {
            return Ok(false);
        }
        self.offset = next;
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Tiles)));
        Ok(true)
    }
}

fn paint_tile(
    k: &Canvas<'_>,
    tile: &TileItem,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    s: f32,
) -> Result<()> {
    let colour = state_colour(tile.state);
    let white = |alpha: u8| crate::gfx::ui_text_alpha(alpha);
    // A tile that is fine takes a soft green; the others stay graphite.
    k.fill_rounded(x, y, width, height, 12.0 * s, white(14))?;
    if let Some(colour) = colour {
        k.fill_rounded(x, y, width, height, 12.0 * s, Color { A: 34, ..colour })?;
    }
    let dot = colour.unwrap_or(white(110));
    k.fill_circle(x + 14.0 * s, y + 19.0 * s, 3.2 * s, dot)?;
    let title = TextStyle {
        size: 12.0 * s,
        bold: true,
        mono: false,
        color: white(235),
    };
    let value = TextStyle {
        size: 15.0 * s,
        bold: true,
        mono: true,
        color: colour.unwrap_or(white(245)),
    };
    let (vw, _) = if tile.value.is_empty() {
        (0.0, 0.0)
    } else {
        k.measure(&tile.value, value, width * 0.6)?
    };
    let title_room = (width - 28.0 * s - vw - 10.0 * s).max(10.0);
    if !tile.title.is_empty() {
        k.text(&tile.title, title, x + 24.0 * s, y + 11.0 * s, title_room)?;
    }
    if !tile.value.is_empty() {
        k.text(
            &tile.value,
            value,
            x + width - 14.0 * s - vw,
            y + 9.0 * s,
            vw + 2.0,
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use pixel_core::island::tiles::TileState;

    use super::*;

    #[test]
    fn ok_tiles_are_green_and_plain_ones_have_no_colour() {
        assert!(state_colour(TileState::Normal).is_none());
        assert_eq!(state_colour(TileState::Ok).map(|c| c.G), Some(209));
        assert_eq!(state_colour(TileState::Error).map(|c| c.R), Some(255));
    }
}
