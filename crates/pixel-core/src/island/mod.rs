//! Platform-independent logic for the standalone island.

pub mod agents;
pub mod clipboard;
pub mod controls;
pub mod desktop;
pub mod export;
pub mod fps;
pub mod game_strip;
pub mod geometry;
pub mod history;
pub mod hotkey;
pub mod hud;
pub mod launcher;
pub mod lyrics;
pub mod machine;
pub mod metal;
pub mod motion;
pub mod palette;
pub mod phone;
pub mod repeat;
pub mod shelf;
pub mod snow;
pub mod spectrum;
pub mod theme;
pub mod ticker;
pub mod tiles;
pub mod toast;
pub mod tools;
pub mod widgets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Island,
    Notch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Relaxed,
    Normal,
    Fast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cover {
    #[default]
    Clear,
    /// The window in front, maximized or not, reaches under the island.
    Covered,
    Fullscreen,
}
