//! Animated wallpaper rules that need no Windows: the colour correction as a
//! matrix, when a window hides the desktop, and when to play, pause and free
//! the video's memory.

use pixel_config::LiveWallpaperConfig;

/// Minutes-free rule of the wallpaper: after this long unseen, the video is released.
pub const RELEASE_AFTER_MS: u64 = 60_000;

/// A rectangle in screen pixels (`right` and `bottom` are exclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn area(self) -> i64 {
        i64::from((self.right - self.left).max(0)) * i64::from((self.bottom - self.top).max(0))
    }

    fn overlap(self, other: Rect) -> i64 {
        Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
        .area()
    }
}

/// Whether `window` hides the desktop of `monitor`: it covers nearly all of
/// it (a maximized window leaves out the taskbar, about 2-4 % of the screen).
#[must_use]
pub fn hides_desktop(window: Rect, monitor: Rect) -> bool {
    let total = monitor.area();
    total > 0 && window.overlap(monitor) * 100 >= total * 92
}

/// The colour correction of «Colores» (hue in degrees, saturation
/// and contrast in percent, brightness from -100 to 100) as the 5×4 matrix of
/// Direct2D's colour-matrix effect: row `i` holds what input channel `i`
/// adds to each output channel (R, G, B, A); the fifth row is the offset.
#[must_use]
pub fn color_matrix(cfg: &LiveWallpaperConfig) -> [[f32; 4]; 5] {
    let hue = (cfg.hue as f32).to_radians();
    let (sin, cos) = hue.sin_cos();
    let sat = cfg.saturation as f32 / 100.0;
    let contrast = cfg.contrast as f32 / 100.0;
    // The classic luminance-preserving hue rotation and saturation matrices.
    let rotate = [
        [
            0.213 + cos * 0.787 - sin * 0.213,
            0.715 - cos * 0.715 - sin * 0.715,
            0.072 - cos * 0.072 + sin * 0.928,
        ],
        [
            0.213 - cos * 0.213 + sin * 0.143,
            0.715 + cos * 0.285 + sin * 0.140,
            0.072 - cos * 0.072 - sin * 0.283,
        ],
        [
            0.213 - cos * 0.213 - sin * 0.787,
            0.715 - cos * 0.715 + sin * 0.715,
            0.072 + cos * 0.928 + sin * 0.072,
        ],
    ];
    let saturate = [
        [
            0.213 + 0.787 * sat,
            0.715 - 0.715 * sat,
            0.072 - 0.072 * sat,
        ],
        [
            0.213 - 0.213 * sat,
            0.715 + 0.285 * sat,
            0.072 - 0.072 * sat,
        ],
        [
            0.213 - 0.213 * sat,
            0.715 - 0.715 * sat,
            0.072 + 0.928 * sat,
        ],
    ];
    // out = contrast * (saturate * rotate * in - 0.5) + 0.5 + brightness
    let mut linear = [[0.0f32; 3]; 3];
    for (row, out) in linear.iter_mut().enumerate() {
        for (col, cell) in out.iter_mut().enumerate() {
            let product: f32 = (0..3).map(|k| saturate[row][k] * rotate[k][col]).sum();
            *cell = product * contrast;
        }
    }
    let offset = 0.5 * (1.0 - contrast) + cfg.brightness as f32 / 200.0;
    let mut matrix = [[0.0f32; 4]; 5];
    for (input, row) in matrix.iter_mut().take(3).enumerate() {
        for (output, cell) in row.iter_mut().take(3).enumerate() {
            *cell = linear[output][input];
        }
    }
    matrix[3][3] = 1.0;
    matrix[4] = [offset, offset, offset, 0.0];
    matrix
}

/// Whether the colours are the video's own, so the effect can be skipped.
#[must_use]
pub fn is_untouched(cfg: &LiveWallpaperConfig) -> bool {
    cfg.hue == 0 && cfg.saturation == 100 && cfg.brightness == 0 && cfg.contrast == 100
}

/// Applies the matrix to one colour with channels from 0 to 1 (for tests and previews).
#[must_use]
pub fn apply(matrix: &[[f32; 4]; 5], rgb: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0f32; 3];
    for (channel, value) in out.iter_mut().enumerate() {
        let sum: f32 = (0..3)
            .map(|input| rgb[input] * matrix[input][channel])
            .sum();
        *value = (sum + matrix[4][channel]).clamp(0.0, 1.0);
    }
    out
}

/// The part of a `video` frame, as fractions `(left, top, right, bottom)`,
/// that fills a `screen` without bars or stretching: the middle of the
/// video, cut at the sides or at the top and bottom.
#[must_use]
pub fn cover_crop(video: (u32, u32), screen: (u32, u32)) -> (f32, f32, f32, f32) {
    let (vw, vh) = (video.0.max(1) as f32, video.1.max(1) as f32);
    let (sw, sh) = (screen.0.max(1) as f32, screen.1.max(1) as f32);
    let video_aspect = vw / vh;
    let screen_aspect = sw / sh;
    if (video_aspect - screen_aspect).abs() < 0.001 {
        (0.0, 0.0, 1.0, 1.0)
    } else if video_aspect > screen_aspect {
        let kept = screen_aspect / video_aspect;
        ((1.0 - kept) / 2.0, 0.0, (1.0 + kept) / 2.0, 1.0)
    } else {
        let kept = video_aspect / screen_aspect;
        (0.0, (1.0 - kept) / 2.0, 1.0, (1.0 + kept) / 2.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Nothing loaded.
    Released,
    Playing,
    Paused {
        since_ms: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Load the video if needed and play.
    Play,
    Pause,
    /// Nobody has seen it for a minute: free the decoder and the frames.
    Release,
}

/// When the wallpaper plays: only while the desktop shows; paused under
/// windows and games; released after a minute hidden.
#[derive(Debug)]
pub struct Playback {
    phase: Phase,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            phase: Phase::Released,
        }
    }
}

impl Playback {
    pub fn update(&mut self, desktop_hidden: bool, now_ms: u64) -> Action {
        match (self.phase, desktop_hidden) {
            (Phase::Playing, true) => {
                self.phase = Phase::Paused { since_ms: now_ms };
                Action::Pause
            }
            (Phase::Paused { .. } | Phase::Released, false) => {
                self.phase = Phase::Playing;
                Action::Play
            }
            (Phase::Paused { since_ms }, true)
                if now_ms.saturating_sub(since_ms) >= RELEASE_AFTER_MS =>
            {
                self.phase = Phase::Released;
                Action::Release
            }
            _ => Action::Nothing,
        }
    }

    /// Whether something is loaded (playing or paused).
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        !matches!(self.phase, Phase::Released)
    }

    /// The next moment `update` has something to do without the desktop
    /// changing, so the owner can sleep until then: only a paused video waits.
    #[must_use]
    pub fn release_due_ms(&self) -> Option<u64> {
        match self.phase {
            Phase::Paused { since_ms } => Some(since_ms + RELEASE_AFTER_MS),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> LiveWallpaperConfig {
        LiveWallpaperConfig::default()
    }

    #[test]
    fn default_colours_leave_the_video_alone() {
        let c = cfg();
        assert!(is_untouched(&c));
        let m = color_matrix(&c);
        for rgb in [[0.1, 0.5, 0.9], [1.0, 0.0, 0.0], [0.3, 0.3, 0.3]] {
            let out = apply(&m, rgb);
            for (a, b) in out.iter().zip(rgb) {
                assert!((a - b).abs() < 0.002, "{out:?} vs {rgb:?}");
            }
        }
    }

    #[test]
    fn half_a_turn_of_hue_takes_blue_toward_orange() {
        let mut c = cfg();
        c.hue = 180;
        let out = apply(&color_matrix(&c), [0.2, 0.4, 0.9]);
        assert!(out[0] > out[2], "{out:?}: red should now beat blue");
    }

    #[test]
    fn zero_saturation_is_grey_and_contrast_and_brightness_move_levels() {
        let mut c = cfg();
        c.saturation = 0;
        let grey = apply(&color_matrix(&c), [0.9, 0.2, 0.1]);
        assert!((grey[0] - grey[1]).abs() < 0.001 && (grey[1] - grey[2]).abs() < 0.001);

        let mut c = cfg();
        c.brightness = 100;
        let lighter = apply(&color_matrix(&c), [0.3, 0.3, 0.3]);
        assert!(lighter[0] > 0.3 + 0.4, "{lighter:?}");
        c.brightness = -100;
        let darker = apply(&color_matrix(&c), [0.6, 0.6, 0.6]);
        assert!(darker[0] < 0.2, "{darker:?}");

        let mut c = cfg();
        c.contrast = 200;
        let m = color_matrix(&c);
        assert!(apply(&m, [0.75; 3])[0] > 0.75 && apply(&m, [0.25; 3])[0] < 0.25);
        c.contrast = 0;
        let flat = apply(&color_matrix(&c), [0.9, 0.1, 0.4]);
        assert!(flat.iter().all(|v| (v - 0.5).abs() < 0.001), "{flat:?}");
    }

    #[test]
    fn a_maximized_window_hides_the_desktop_and_a_normal_one_does_not() {
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2160,
        };
        let maximized = Rect {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2112,
        };
        let half = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 2112,
        };
        let other_screen = Rect {
            left: 3840,
            top: 0,
            right: 7680,
            bottom: 2160,
        };
        assert!(hides_desktop(maximized, monitor));
        assert!(!hides_desktop(half, monitor));
        assert!(!hides_desktop(other_screen, monitor));
        assert!(!hides_desktop(
            maximized,
            Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0
            }
        ));
    }

    #[test]
    fn the_video_is_cropped_to_fill_the_screen_without_stretching() {
        assert_eq!(cover_crop((1920, 1080), (3840, 2160)), (0.0, 0.0, 1.0, 1.0));
        // A wide video on a 16:9 screen loses its sides.
        let (l, t, r, b) = cover_crop((2560, 1080), (1920, 1080));
        assert!((l - 0.125).abs() < 0.001 && (r - 0.875).abs() < 0.001 && t == 0.0 && b == 1.0);
        // A square video loses top and bottom.
        let (l, t, r, b) = cover_crop((1000, 1000), (1920, 1080));
        assert!(l == 0.0 && r == 1.0 && (t - 0.21875).abs() < 0.001 && (b - 0.78125).abs() < 0.001);
    }

    #[test]
    fn plays_when_visible_pauses_under_windows_and_frees_memory_after_a_minute() {
        let mut p = Playback::default();
        // Hidden from the start: nothing is ever loaded.
        assert_eq!(p.update(true, 0), Action::Nothing);
        assert!(!p.is_loaded());
        assert_eq!(p.update(false, 1_000), Action::Play);
        assert!(p.is_loaded());
        assert_eq!(p.update(false, 2_000), Action::Nothing);
        assert_eq!(p.update(true, 5_000), Action::Pause);
        assert_eq!(p.release_due_ms(), Some(65_000));
        assert_eq!(p.update(true, 64_999), Action::Nothing);
        assert_eq!(p.update(true, 65_000), Action::Release);
        assert!(!p.is_loaded());
        assert_eq!(p.update(true, 70_000), Action::Nothing);
        // Back to the desktop: loads again.
        assert_eq!(p.update(false, 71_000), Action::Play);
        // A short cover only pauses and resumes without a reload.
        assert_eq!(p.update(true, 72_000), Action::Pause);
        assert_eq!(p.update(false, 73_000), Action::Play);
        assert_eq!(p.release_due_ms(), None);
    }
}
