//! Game Strip (Superposición gamer) formatting and layout logic.

use pixel_config::IslandGames;

use super::widgets::{format_rate, format_temp};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameStripSnapshot {
    pub fps: Option<u32>,
    pub frametime_ms: Option<f32>,
    pub cpu_percent: u8,
    pub gpu_percent: Option<u8>,
    pub gpu_temp_c: Option<f32>,
    pub ram_percent: u8,
    pub down_bps: u64,
    pub up_bps: u64,
    pub clock: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StripCell {
    pub label: String,
    pub value: String,
    pub bar: Option<f32>,
}

/// Builds the ordered list of cells to display on the game strip according to
/// the user's toggles. Returns empty if all metrics are disabled.
#[must_use]
pub fn build_cells(
    cfg: &IslandGames,
    snap: &GameStripSnapshot,
    in_bits: bool,
    fahrenheit: bool,
) -> Vec<StripCell> {
    let mut cells = Vec::new();
    if cfg.show_fps {
        let value = snap
            .fps
            .map_or_else(|| "–".to_owned(), |fps| fps.to_string());
        cells.push(StripCell {
            label: "FPS".into(),
            value,
            bar: None,
        });
    }
    if cfg.show_frametime {
        let value = snap
            .frametime_ms
            .map_or_else(|| "– ms".to_owned(), |ms| format!("{ms:.1} ms"));
        cells.push(StripCell {
            label: "FT".into(),
            value,
            bar: None,
        });
    }
    if cfg.show_cpu {
        cells.push(StripCell {
            label: "CPU".into(),
            value: format!("{}%", snap.cpu_percent),
            bar: cfg.show_bars.then(|| f32::from(snap.cpu_percent) / 100.0),
        });
    }
    if cfg.show_gpu {
        let pct = snap
            .gpu_percent
            .map_or_else(|| "–".to_owned(), |p| format!("{p}%"));
        let value = match snap.gpu_temp_c {
            Some(temp) => format!("{pct} {}", format_temp(temp, fahrenheit)),
            None => pct,
        };
        cells.push(StripCell {
            label: "GPU".into(),
            value,
            bar: cfg
                .show_bars
                .then(|| snap.gpu_percent.map(|p| f32::from(p) / 100.0))
                .flatten(),
        });
    }
    if cfg.show_ram {
        cells.push(StripCell {
            label: "RAM".into(),
            value: format!("{}%", snap.ram_percent),
            bar: cfg.show_bars.then(|| f32::from(snap.ram_percent) / 100.0),
        });
    }
    if cfg.show_network {
        cells.push(StripCell {
            label: "↓".into(),
            value: format_rate(snap.down_bps, in_bits),
            bar: None,
        });
    }
    if cfg.show_upload {
        cells.push(StripCell {
            label: "↑".into(),
            value: format_rate(snap.up_bps, in_bits),
            bar: None,
        });
    }
    if cfg.show_clock && !snap.clock.is_empty() {
        cells.push(StripCell {
            label: String::new(),
            value: snap.clock.clone(),
            bar: None,
        });
    }
    cells
}

/// Estimates the strip width in DIP for the given cells (0 when empty).
#[must_use]
pub fn strip_width_dip(cells: &[StripCell]) -> f32 {
    if cells.is_empty() {
        return 0.0;
    }
    let mut width = 28.0; // left + right padding
    for (i, cell) in cells.iter().enumerate() {
        if i > 0 {
            width += 14.0;
        }
        let chars = cell.label.chars().count() + cell.value.chars().count() + 1;
        width += chars as f32 * 6.8;
        if cell.bar.is_some() {
            width += 24.0;
        }
    }
    width.clamp(120.0, 560.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_default_game_strip_cells_and_hides_when_all_off() {
        let snap = GameStripSnapshot {
            fps: Some(144),
            frametime_ms: Some(6.9),
            cpu_percent: 12,
            gpu_percent: Some(48),
            gpu_temp_c: Some(54.0),
            ram_percent: 51,
            down_bps: 120_000,
            up_bps: 4_500,
            clock: "14:32".into(),
        };
        let cfg = IslandGames::default();
        let cells = build_cells(&cfg, &snap, false, false);
        assert_eq!(cells.len(), 7);
        assert_eq!(cells[0].label, "FPS");
        assert_eq!(cells[0].value, "144");
        assert_eq!(cells[2].value, "48% 54°");
        assert!(strip_width_dip(&cells) >= 350.0);

        let empty_cfg = IslandGames {
            show_fps: false,
            show_frametime: false,
            show_cpu: false,
            show_gpu: false,
            show_ram: false,
            show_network: false,
            show_upload: false,
            show_clock: false,
            ..Default::default()
        };
        let none = build_cells(&empty_cfg, &snap, false, false);
        assert!(none.is_empty());
        assert_eq!(strip_width_dip(&none), 0.0);
    }
}
