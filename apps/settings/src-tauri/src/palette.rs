//! The colours of this window in the theme chosen for the island and the bar.

use std::collections::BTreeMap;

use pixel_config::SurfaceTheme;
use pixel_core::island::theme::{contrast_ratio, surface_palette, themed_grey};

/// The greys of `styles.css` (the black theme), and the contrast each must keep
/// against the background: 4.5 for text, 3 for the edges of the controls.
const GREYS: [(&str, u8, f64); 14] = [
    ("--bg", 0x0b, 0.0),
    ("--text", 0xf3, 4.5),
    ("--text-dim", 0xa5, 4.5),
    ("--text-faint", 0x7f, 4.5),
    ("--line", 0x24, 0.0),
    ("--control-line", 0x5c, 3.0),
    ("--control", 0x10, 0.0),
    ("--selected", 0x1d, 0.0),
    ("--fill", 0xeb, 4.5),
    ("--fill-text", 0x0b, 0.0),
    ("--track", 0x3a, 0.0),
    ("--card", 0x12, 0.0),
    ("--raised", 0x17, 0.0),
    ("--raised-strong", 0x26, 0.0),
];

/// The red of the errors in `styles.css`.
const DANGER: [u8; 3] = [0xff, 0x6b, 0x61];

#[derive(serde::Serialize)]
pub struct Palette {
    light: bool,
    vars: BTreeMap<&'static str, String>,
}

#[tauri::command]
pub fn settings_palette(surface: SurfaceTheme) -> Palette {
    let mut vars = BTreeMap::new();
    // The style sheet already is the black theme.
    if surface != SurfaceTheme::Black {
        for (name, level, contrast) in GREYS {
            let [r, g, b] = readable(surface, level, contrast);
            vars.insert(name, format!("#{r:02x}{g:02x}{b:02x}"));
        }
        let [r, g, b] = danger(surface);
        vars.insert("--danger", format!("#{r:02x}{g:02x}{b:02x}"));
    }
    Palette {
        light: surface_palette(surface).is_light,
        vars,
    }
}

/// The grey in that theme, moved toward its text until it reaches `contrast`.
fn readable(surface: SurfaceTheme, level: u8, contrast: f64) -> [u8; 3] {
    let body = themed_grey(surface, false, [0x0b; 3]);
    (level..=0xff)
        .map(|level| themed_grey(surface, false, [level; 3]))
        .find(|&colour| contrast_ratio(body, colour) >= contrast)
        .unwrap_or_else(|| themed_grey(surface, false, [0xff; 3]))
}

/// The red of the errors, darker or lighter until it can be read on the cards, which
/// are what stands closest to it.
fn danger(surface: SurfaceTheme) -> [u8; 3] {
    let card = readable(surface, 0x17, 0.0);
    let end = if surface_palette(surface).is_light {
        0.0
    } else {
        255.0
    };
    (0..=100)
        .map(|step| {
            DANGER.map(|c| {
                let c = f32::from(c);
                (c + (end - c) * step as f32 / 100.0).round() as u8
            })
        })
        .find(|&red| contrast_ratio(card, red) >= 4.5)
        .unwrap_or([end as u8; 3])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pixel_core::island::theme::ALL_SURFACE_THEMES;

    #[test]
    fn every_theme_stays_readable_and_black_keeps_the_style_sheet() {
        assert!(settings_palette(SurfaceTheme::Black).vars.is_empty());
        for surface in ALL_SURFACE_THEMES {
            let body = readable(surface, 0x0b, 0.0);
            for (name, level, contrast) in GREYS {
                let ratio = contrast_ratio(body, readable(surface, level, contrast));
                assert!(ratio >= contrast, "{surface:?} {name}: {ratio:.2}");
            }
            for level in [0x0b, 0x12, 0x17] {
                let ratio = contrast_ratio(readable(surface, level, 0.0), danger(surface));
                assert!(ratio >= 4.5, "{surface:?} --danger: {ratio:.2}");
            }
        }
    }

    #[test]
    fn a_theme_travels_as_css_variables() {
        let rose = settings_palette(SurfaceTheme::Rose);
        assert!(!rose.light);
        assert_eq!(rose.vars["--bg"], "#3a172b");
        assert!(settings_palette(SurfaceTheme::PureWhite).light);
    }
}
