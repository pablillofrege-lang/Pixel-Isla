//! Surface themes, accent colors, typography, accessibility helpers, media
//! source filtering and per-app island rules.

use pixel_config::{
    AccentColor, AppRule, AppRuleAction, FontFamily, MediaSourceMode, SurfaceTheme, TriState,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfacePalette {
    pub body: [u8; 3],
    pub alpha: u8,
    pub border: [u8; 4],
    pub text: [u8; 3],
    pub secondary: [u8; 3],
    pub accent_override: Option<AccentColor>,
    pub is_light: bool,
    pub is_glass: bool,
    pub is_chroma: bool,
}

#[must_use]
pub const fn surface_palette(surface: SurfaceTheme) -> SurfacePalette {
    match surface {
        SurfaceTheme::Black => SurfacePalette {
            body: [11, 11, 12],
            alpha: 255,
            border: [255, 255, 255, 22],
            text: [239, 237, 232],
            secondary: [155, 154, 151],
            accent_override: None,
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::PureBlack => SurfacePalette {
            body: [0, 0, 0],
            alpha: 255,
            border: [255, 255, 255, 16],
            text: [255, 255, 255],
            secondary: [155, 155, 160],
            accent_override: None,
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::PureWhite => SurfacePalette {
            body: [246, 244, 238],
            alpha: 255,
            border: [0, 0, 0, 28],
            text: [18, 18, 20],
            secondary: [92, 92, 98],
            accent_override: None,
            is_light: true,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::Graphite => SurfacePalette {
            body: [28, 28, 30],
            alpha: 255,
            border: [255, 255, 255, 34],
            text: [245, 245, 247],
            secondary: [175, 178, 185],
            accent_override: None,
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::Glass => SurfacePalette {
            body: [20, 22, 28],
            alpha: 185,
            border: [255, 255, 255, 64],
            text: [250, 250, 252],
            secondary: [195, 200, 210],
            accent_override: None,
            is_light: false,
            is_glass: true,
            is_chroma: false,
        },
        SurfaceTheme::Acrylic => SurfacePalette {
            body: [24, 24, 28],
            alpha: 205,
            border: [255, 255, 255, 42],
            text: [248, 248, 250],
            secondary: [185, 185, 192],
            accent_override: None,
            is_light: false,
            is_glass: true,
            is_chroma: false,
        },
        SurfaceTheme::Chroma => SurfacePalette {
            body: [212, 218, 226],
            alpha: 255,
            border: [255, 255, 255, 160],
            text: [20, 22, 26],
            secondary: [72, 76, 84],
            accent_override: None,
            is_light: true,
            is_glass: false,
            is_chroma: true,
        },
        SurfaceTheme::ChromaBlack => SurfacePalette {
            body: [18, 20, 24],
            alpha: 255,
            border: [210, 220, 235, 90],
            text: [245, 245, 247],
            secondary: [165, 170, 180],
            accent_override: None,
            is_light: false,
            is_glass: false,
            is_chroma: true,
        },
        SurfaceTheme::Rose => SurfacePalette {
            body: [58, 23, 43],
            alpha: 255,
            border: [244, 143, 177, 72],
            text: [255, 242, 246],
            secondary: [216, 166, 182],
            accent_override: Some(AccentColor::Pink),
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::Lavender => SurfacePalette {
            body: [22, 18, 30],
            alpha: 255,
            border: [196, 167, 255, 72],
            text: [246, 242, 255],
            secondary: [192, 178, 220],
            accent_override: Some(AccentColor::Lavender),
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::Peach => SurfacePalette {
            body: [28, 20, 16],
            alpha: 255,
            border: [255, 183, 142, 72],
            text: [255, 246, 240],
            secondary: [220, 182, 162],
            accent_override: Some(AccentColor::Peach),
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::Sakura => SurfacePalette {
            body: [28, 18, 24],
            alpha: 255,
            border: [255, 178, 204, 78],
            text: [255, 245, 249],
            secondary: [224, 176, 194],
            accent_override: Some(AccentColor::LightPink),
            is_light: false,
            is_glass: false,
            is_chroma: false,
        },
        SurfaceTheme::CandyGlass => SurfacePalette {
            body: [36, 24, 42],
            alpha: 190,
            border: [255, 192, 226, 92],
            text: [255, 248, 252],
            secondary: [220, 194, 214],
            accent_override: Some(AccentColor::Pink),
            is_light: false,
            is_glass: true,
            is_chroma: false,
        },
        SurfaceTheme::Christmas => SurfacePalette {
            body: [18, 28, 22],
            alpha: 205,
            border: [235, 92, 92, 96],
            text: [252, 250, 245],
            secondary: [198, 216, 204],
            accent_override: Some(AccentColor::Red),
            is_light: false,
            is_glass: true,
            is_chroma: false,
        },
    }
}

#[must_use]
pub const fn accent_rgb(accent: AccentColor) -> [u8; 3] {
    match accent {
        AccentColor::White => [255, 255, 255],
        AccentColor::WinBlue => [0, 120, 212],
        AccentColor::Blue => [59, 130, 246],
        AccentColor::Violet => [139, 92, 246],
        AccentColor::Crimson => [244, 63, 94],
        AccentColor::Orange => [249, 115, 22],
        AccentColor::Green => [34, 197, 94],
        AccentColor::Cyan => [56, 189, 248],
        AccentColor::Pink => [244, 114, 182],
        AccentColor::Lavender => [196, 167, 255],
        AccentColor::Peach => [253, 186, 116],
        AccentColor::LightPink => [255, 178, 204],
        AccentColor::Red => [220, 38, 38],
    }
}

#[must_use]
pub const fn effective_accent_rgb(surface: SurfaceTheme, accent: AccentColor) -> [u8; 3] {
    let palette = surface_palette(surface);
    if matches!(accent, AccentColor::White)
        && let Some(override_accent) = palette.accent_override
    {
        return accent_rgb(override_accent);
    }
    if palette.is_light && matches!(accent, AccentColor::White) {
        return [24, 24, 28];
    }
    accent_rgb(accent)
}

pub const ALL_SURFACE_THEMES: [SurfaceTheme; 14] = [
    SurfaceTheme::Black,
    SurfaceTheme::PureBlack,
    SurfaceTheme::PureWhite,
    SurfaceTheme::Graphite,
    SurfaceTheme::Glass,
    SurfaceTheme::Acrylic,
    SurfaceTheme::Chroma,
    SurfaceTheme::ChromaBlack,
    SurfaceTheme::Rose,
    SurfaceTheme::Lavender,
    SurfaceTheme::Peach,
    SurfaceTheme::Sakura,
    SurfaceTheme::CandyGlass,
    SurfaceTheme::Christmas,
];

/// The panels of the bar are drawn in greys chosen on the black theme, from its body
/// to its text. In any other theme each grey keeps its place between both.
#[must_use]
pub fn themed_grey(surface: SurfaceTheme, higher_contrast: bool, grey: [u8; 3]) -> [u8; 3] {
    const DARKEST: f32 = 11.0;
    const LIGHTEST: f32 = 243.0;
    if surface == SurfaceTheme::Black {
        return grey;
    }
    let level = grey.iter().map(|&c| f32::from(c)).sum::<f32>() / 3.0;
    let place = ((level - DARKEST) / (LIGHTEST - DARKEST)).clamp(0.0, 1.0);
    let body = surface_palette(surface).body;
    let text = effective_text_rgb(surface, higher_contrast);
    std::array::from_fn(|i| {
        let (from, to) = (f32::from(body[i]), f32::from(text[i]));
        (from + (to - from) * place).round() as u8
    })
}

/// WCAG 2.1 relative luminance of an sRGB color in `[0.0, 1.0]`.
#[must_use]
pub fn relative_luminance(rgb: [u8; 3]) -> f64 {
    fn channel(c: u8) -> f64 {
        let v = f64::from(c) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

/// WCAG 2.1 contrast ratio between two sRGB colors in `[1.0, 21.0]`.
#[must_use]
pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[must_use]
pub const fn resolve_higher_contrast(pref: TriState, windows_high_contrast: bool) -> bool {
    match pref {
        TriState::On => true,
        TriState::Off => false,
        TriState::System => windows_high_contrast,
    }
}

/// The text size step (`-2..=4`, 8 % each) closest to the «Text size» of Windows
/// (`TextScaleFactor`, 100..=225 %): the island's text gets as much bigger as
/// the Windows one, up to its largest step (132 %).
#[must_use]
pub fn text_size_from_windows(percent: u32) -> i32 {
    let extra = i64::from(percent.clamp(100, 225)) - 100;
    ((extra + 4) / 8).clamp(0, 4) as i32
}

/// The step the island uses: the Windows one («igual que Windows») or the chosen one.
#[must_use]
pub fn resolve_text_size(auto: bool, chosen: i32, windows_percent: u32) -> i32 {
    if auto {
        text_size_from_windows(windows_percent)
    } else {
        chosen.clamp(-2, 4)
    }
}

#[must_use]
pub fn text_size_scale(text_size: i32) -> f32 {
    1.0 + (text_size.clamp(-2, 4) as f32) * 0.08
}

/// Primary text color for `surface`, optionally boosted for higher contrast.
#[must_use]
pub const fn effective_text_rgb(surface: SurfaceTheme, higher_contrast: bool) -> [u8; 3] {
    let palette = surface_palette(surface);
    if higher_contrast {
        if palette.is_light {
            [0, 0, 0]
        } else {
            [255, 255, 255]
        }
    } else {
        palette.text
    }
}

/// Secondary text color for `surface`, optionally boosted for higher contrast.
#[must_use]
pub const fn effective_secondary_rgb(surface: SurfaceTheme, higher_contrast: bool) -> [u8; 3] {
    let palette = surface_palette(surface);
    if higher_contrast {
        if palette.is_light {
            [38, 40, 46]
        } else {
            [222, 224, 232]
        }
    } else {
        palette.secondary
    }
}

/// Card/tile fill color derived from the active surface theme.
/// In light themes, `body` is darkened ~6%; in dark themes, slightly lifted.
#[must_use]
pub const fn tile_bg_rgba(surface: SurfaceTheme, higher_contrast: bool) -> [u8; 4] {
    let palette = surface_palette(surface);
    let [r, g, b] = palette.body;
    if palette.is_light {
        let factor = if higher_contrast { 90u16 } else { 94u16 };
        [
            ((r as u16 * factor) / 100) as u8,
            ((g as u16 * factor) / 100) as u8,
            ((b as u16 * factor) / 100) as u8,
            255,
        ]
    } else {
        let lift: u8 = if higher_contrast { 26 } else { 18 };
        [
            r.saturating_add(lift),
            g.saturating_add(lift),
            b.saturating_add(lift),
            if palette.is_glass { 215 } else { 255 },
        ]
    }
}

/// Subtle border color for tiles/buttons derived from the active surface theme.
#[must_use]
pub const fn tile_border_rgba(surface: SurfaceTheme, higher_contrast: bool) -> [u8; 4] {
    let palette = surface_palette(surface);
    if palette.is_light {
        [0, 0, 0, if higher_contrast { 96 } else { 32 }]
    } else {
        [255, 255, 255, if higher_contrast { 112 } else { 34 }]
    }
}

#[must_use]
pub const fn font_family_name(font: FontFamily) -> &'static str {
    match font {
        FontFamily::Geist => "Geist",
        FontFamily::Inter => "Inter",
        FontFamily::Roboto => "Roboto",
        FontFamily::NotoSans => "Noto Sans",
        FontFamily::Manrope => "Manrope",
        FontFamily::Nunito => "Nunito",
    }
}

#[must_use]
pub const fn resolve_reduced_motion(pref: TriState, windows_animations_enabled: bool) -> bool {
    match pref {
        TriState::On => true,
        TriState::Off => false,
        TriState::System => !windows_animations_enabled,
    }
}

#[must_use]
pub const fn notice_duration_ms(base_ms: u32, longer_notices: bool) -> u32 {
    if longer_notices {
        base_ms.saturating_mul(2)
    } else {
        base_ms
    }
}

/// Checks whether a media session `source` (AUMID or executable name) should
/// be shown in the music card according to `mode` and `apps`.
#[must_use]
pub fn media_source_allowed(mode: MediaSourceMode, apps: &[String], source: &str) -> bool {
    match mode {
        MediaSourceMode::All => true,
        MediaSourceMode::Only => {
            if apps.is_empty() {
                return true;
            }
            let src = source.to_ascii_lowercase();
            apps.iter()
                .any(|app| !app.trim().is_empty() && src.contains(&app.trim().to_ascii_lowercase()))
        }
        MediaSourceMode::Except => {
            let src = source.to_ascii_lowercase();
            !apps
                .iter()
                .any(|app| !app.trim().is_empty() && src.contains(&app.trim().to_ascii_lowercase()))
        }
    }
}

fn exe_name(input: &str) -> &str {
    let trimmed = input.trim();
    trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed).trim()
}

/// Programs that go full screen but are not games: browsers, players, office and remote desktop.
const NON_GAME_APPS: &[&str] = &[
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "arc",
    "iexplore",
    "vlc",
    "mpv",
    "mpc-hc64",
    "mpc-hc",
    "mpc-be64",
    "mpc-be",
    "potplayermini64",
    "potplayermini",
    "wmplayer",
    "mpvnet",
    "kodi",
    "powerpnt",
    "winword",
    "excel",
    "onenote",
    "acrord32",
    "acrobat",
    "mstsc",
    "teams",
    "ms-teams",
    "zoom",
    "slack",
    "discord",
    "obs64",
    "obs32",
    "spotify",
    "explorer",
    "code",
    "devenv",
];

/// Whether a full-screen window counts as a game for the game strip.
/// With `any_fullscreen` every full-screen app does; otherwise exclusive Direct3D full screen
/// does, and so does any program that is not a browser, player, office or similar.
#[must_use]
pub fn fullscreen_counts_as_game(any_fullscreen: bool, exclusive_d3d: bool, app: &str) -> bool {
    if any_fullscreen || exclusive_d3d {
        return true;
    }
    let name = exe_name(app).to_ascii_lowercase();
    if name.is_empty() {
        return true;
    }
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    !NON_GAME_APPS.contains(&stem)
}

/// Returns the matching per-app rule action for a foreground app identifier/exe.
/// Compares only the executable filename (case-insensitive, optional `.exe`).
#[must_use]
pub fn match_app_rule(rules: &[AppRule], foreground_app: &str) -> Option<AppRuleAction> {
    let fg = exe_name(foreground_app).to_ascii_lowercase();
    if fg.is_empty() {
        return None;
    }
    let fg_stem = fg.strip_suffix(".exe").unwrap_or(&fg);
    rules
        .iter()
        .find(|rule| {
            let target = exe_name(&rule.app).to_ascii_lowercase();
            if target.is_empty() {
                return false;
            }
            let target_stem = target.strip_suffix(".exe").unwrap_or(&target);
            fg == target || fg_stem == target_stem
        })
        .map(|rule| rule.action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_grey_follows_the_theme_and_stays_readable() {
        assert_eq!(
            themed_grey(SurfaceTheme::Black, false, [41, 41, 44]),
            [41, 41, 44]
        );
        assert_eq!(
            themed_grey(SurfaceTheme::Rose, false, [11, 11, 11]),
            [58, 23, 43]
        );
        for surface in ALL_SURFACE_THEMES {
            let body = themed_grey(surface, false, [11, 11, 12]);
            let text = themed_grey(surface, false, [243, 243, 245]);
            let secondary = themed_grey(surface, false, [158, 158, 164]);
            assert!(contrast_ratio(body, text) >= 7.0, "{surface:?} text");
            assert!(
                contrast_ratio(body, secondary) >= 4.5,
                "{surface:?} secondary"
            );
        }
    }

    #[test]
    fn full_screen_players_are_not_games_unless_any_app_is_allowed() {
        assert!(fullscreen_counts_as_game(
            false,
            false,
            r"C:\Games\Hades\Hades.exe"
        ));
        assert!(!fullscreen_counts_as_game(
            false,
            false,
            r"C:\Program Files\Google\Chrome\chrome.exe"
        ));
        assert!(!fullscreen_counts_as_game(false, false, "VLC.EXE"));
        assert!(fullscreen_counts_as_game(true, false, "chrome.exe"));
        assert!(fullscreen_counts_as_game(false, true, "chrome.exe"));
        assert!(fullscreen_counts_as_game(false, false, ""));
    }

    #[test]
    fn surface_palettes_cover_dark_light_glass_and_soft_themes() {
        assert!(!surface_palette(SurfaceTheme::Black).is_light);
        assert_eq!(surface_palette(SurfaceTheme::PureBlack).body, [0, 0, 0]);
        assert!(surface_palette(SurfaceTheme::PureWhite).is_light);
        assert!(surface_palette(SurfaceTheme::Glass).is_glass);
        assert!(surface_palette(SurfaceTheme::Chroma).is_chroma);
        assert_eq!(
            effective_accent_rgb(SurfaceTheme::Sakura, AccentColor::White),
            accent_rgb(AccentColor::LightPink)
        );
        assert_eq!(
            effective_accent_rgb(SurfaceTheme::PureWhite, AccentColor::White),
            [24, 24, 28]
        );
        assert_eq!(
            effective_accent_rgb(SurfaceTheme::Sakura, AccentColor::Cyan),
            accent_rgb(AccentColor::Cyan)
        );
    }

    #[test]
    fn all_14_surface_themes_meet_wcag_aa_contrast_for_text_and_tiles() {
        for surface in ALL_SURFACE_THEMES {
            let palette = surface_palette(surface);
            let ratio_body = contrast_ratio(palette.text, palette.body);
            assert!(
                ratio_body >= 4.5,
                "{surface:?} text vs body contrast {ratio_body:.2} < 4.5"
            );

            let tile = tile_bg_rgba(surface, false);
            let ratio_tile = contrast_ratio(palette.text, [tile[0], tile[1], tile[2]]);
            assert!(
                ratio_tile >= 4.5,
                "{surface:?} text vs tile_bg contrast {ratio_tile:.2} < 4.5"
            );

            let hc_text = effective_text_rgb(surface, true);
            let hc_sec = effective_secondary_rgb(surface, true);
            assert!(
                contrast_ratio(hc_text, palette.body) >= 7.0,
                "{surface:?} high-contrast text vs body < 7.0"
            );
            assert!(
                contrast_ratio(hc_sec, palette.body) >= 4.5,
                "{surface:?} high-contrast secondary vs body < 4.5"
            );
        }
        assert_eq!(text_size_from_windows(100), 0);
        assert_eq!(text_size_from_windows(110), 1);
        assert_eq!(text_size_from_windows(125), 3);
        assert_eq!(text_size_from_windows(150), 4);
        assert_eq!(text_size_from_windows(300), 4);
        assert_eq!(text_size_from_windows(0), 0);
        assert_eq!(resolve_text_size(true, -2, 100), 0);
        assert_eq!(resolve_text_size(true, -2, 125), 3);
        assert_eq!(resolve_text_size(false, -2, 225), -2);
        assert_eq!(resolve_text_size(false, 9, 100), 4);
        assert!((text_size_scale(0) - 1.0).abs() < 1e-6);
        assert!(text_size_scale(2) > 1.1);
        assert!(text_size_scale(-2) < 0.9);
    }

    #[test]
    fn reduced_motion_and_longer_notices_follow_accessibility_settings() {
        assert!(resolve_reduced_motion(TriState::On, true));
        assert!(!resolve_reduced_motion(TriState::Off, false));
        assert!(resolve_reduced_motion(TriState::System, false));
        assert!(!resolve_reduced_motion(TriState::System, true));
        assert_eq!(notice_duration_ms(5000, false), 5000);
        assert_eq!(notice_duration_ms(5000, true), 10000);
    }

    #[test]
    fn media_source_filter_respects_all_only_and_except() {
        let apps = vec!["Spotify".to_owned(), "AppleMusic".to_owned()];
        assert!(media_source_allowed(
            MediaSourceMode::All,
            &apps,
            "chrome.exe"
        ));
        assert!(media_source_allowed(
            MediaSourceMode::Only,
            &apps,
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"
        ));
        assert!(!media_source_allowed(
            MediaSourceMode::Only,
            &apps,
            "chrome.exe"
        ));
        assert!(!media_source_allowed(
            MediaSourceMode::Except,
            &apps,
            "Spotify.exe"
        ));
        assert!(media_source_allowed(
            MediaSourceMode::Except,
            &apps,
            "chrome.exe"
        ));
    }

    #[test]
    fn app_rules_match_foreground_process_case_insensitively() {
        let rules = vec![
            AppRule {
                app: "chrome.exe".into(),
                action: AppRuleAction::Strip,
            },
            AppRule {
                app: "code".into(),
                action: AppRuleAction::Hidden,
            },
        ];
        assert_eq!(
            match_app_rule(&rules, r"C:\Program Files\Google\Chrome\chrome.exe"),
            Some(AppRuleAction::Strip)
        );
        assert_eq!(
            match_app_rule(&rules, "Chrome.exe"),
            Some(AppRuleAction::Strip)
        );
        assert_eq!(
            match_app_rule(&rules, r"C:\Users\demo\code\other.exe"),
            None
        );
        assert_eq!(match_app_rule(&rules, "vscode.exe"), None);
        assert_eq!(
            match_app_rule(&rules, r"C:\Program Files\VSCode\Code.exe"),
            Some(AppRuleAction::Hidden)
        );
        assert_eq!(match_app_rule(&rules, "notepad.exe"), None);
    }
}
