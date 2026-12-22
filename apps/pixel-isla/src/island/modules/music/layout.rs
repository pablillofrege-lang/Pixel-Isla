//! Where each piece of the music card sits. Every position is relative to the
//! card's own corner, tab bar included, as the design lists them.

use crate::island::module::Pointer;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn scaled(self, scale: f32) -> Self {
        Self::new(
            self.x * scale,
            self.y * scale,
            self.width * scale,
            self.height * scale,
        )
    }

    fn grown(self, by_x: f32, by_y: f32) -> Self {
        Self::new(
            self.x - by_x,
            self.y - by_y,
            self.width + 2.0 * by_x,
            self.height + 2.0 * by_y,
        )
    }

    fn contains(self, x: f32, y: f32) -> bool {
        (self.x..=self.x + self.width).contains(&x) && (self.y..=self.y + self.height).contains(&y)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Previous,
    PlayPause,
    Next,
    Progress,
    Volume,
    Speaker,
    Cover,
    Palette,
}

impl Hit {
    pub fn is_button(self) -> bool {
        matches!(
            self,
            Self::Previous | Self::PlayPause | Self::Next | Self::Palette
        )
    }
}

/// Side of the click area, and of the square lit while a button is pressed.
pub const BUTTON: f32 = 36.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub scale: f32,
    pub cover: Rect,
    pub badge: Rect,
    /// Title and artist: the title at the top, the artist `artist_drop` below.
    pub text: Rect,
    pub artist_drop: f32,
    pub previous: (f32, f32),
    pub play: (f32, f32),
    pub next: (f32, f32),
    pub progress_left: f32,
    pub progress_right: f32,
    pub progress_y: f32,
    /// Centre line of the times and of the volume row.
    pub times_y: f32,
    pub speaker: (f32, f32),
    pub volume: Rect,
    pub volume_label_x: f32,
    /// Palette toggle button in the top-right corner of the card.
    pub palette: Rect,
}

impl Layout {
    pub fn new(scale: f32) -> Self {
        let at = |x: f32, y: f32| (x * scale, y * scale);
        Self {
            scale,
            cover: Rect::new(22.0, 33.0, 74.0, 74.0).scaled(scale),
            // Hangs out of the cover's corner, clear of the title and the wave.
            badge: Rect::new(78.0, 88.0, 26.0, 26.0).scaled(scale),
            // Stops short of the previous button's pressed square.
            text: Rect::new(108.0, 44.0, 139.0, 44.0).scaled(scale),
            artist_drop: 24.0 * scale,
            previous: at(271.0, 69.0),
            play: at(317.0, 69.0),
            next: at(364.0, 69.0),
            progress_left: 22.0 * scale,
            progress_right: 378.0 * scale,
            progress_y: 125.0 * scale,
            times_y: 146.0 * scale,
            // Speaker, gap and bar, centred together in the card.
            speaker: at(146.0, 146.0),
            volume: Rect::new(161.0, 144.5, 100.0, 3.0).scaled(scale),
            volume_label_x: 269.0 * scale,
            palette: Rect::new(362.0, 28.0, 22.0, 22.0).scaled(scale),
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        if self
            .palette
            .grown(2.0 * self.scale, 2.0 * self.scale)
            .contains(x, y)
        {
            return Some(Hit::Palette);
        }
        let half = BUTTON / 2.0 * self.scale;
        for (hit, center) in [
            (Hit::Previous, self.previous),
            (Hit::PlayPause, self.play),
            (Hit::Next, self.next),
        ] {
            if (x - center.0).abs() <= half && (y - center.1).abs() <= half {
                return Some(hit);
            }
        }
        let slack = 6.0 * self.scale;
        let progress = Rect::new(
            self.progress_left,
            self.progress_y,
            self.progress_right - self.progress_left,
            0.0,
        );
        let speaker_half = 8.0 * self.scale;
        if (x - self.speaker.0).abs() <= speaker_half && (y - self.speaker.1).abs() <= speaker_half
        {
            Some(Hit::Speaker)
        } else if self.volume.grown(slack, 9.0 * self.scale).contains(x, y) {
            Some(Hit::Volume)
        } else if progress.grown(slack, 9.0 * self.scale).contains(x, y) {
            Some(Hit::Progress)
        } else if self.cover.contains(x, y) {
            Some(Hit::Cover)
        } else {
            None
        }
    }

    pub fn progress_fraction(&self, x: f32) -> f32 {
        fraction(
            x,
            self.progress_left,
            self.progress_right - self.progress_left,
        )
    }

    pub fn volume_percent(&self, x: f32) -> u8 {
        (fraction(x, self.volume.x, self.volume.width) * 100.0).round() as u8
    }
}

/// How far along a bar `x` falls, held between its two ends.
pub fn fraction(x: f32, left: f32, width: f32) -> f32 {
    if width <= 0.0 {
        return 0.0;
    }
    ((x - left) / width).clamp(0.0, 1.0)
}

/// What the pointer lights on the card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Feedback {
    pub pressed: Option<Hit>,
    pub volume_hot: bool,
}

impl Feedback {
    /// The state after `event`, given what lies under the pointer.
    pub fn on(self, event: Pointer, hit: Option<Hit>) -> Self {
        let volume_hot = hit == Some(Hit::Volume);
        match event {
            Pointer::Down { .. } => Self {
                pressed: hit.filter(|hit| hit.is_button()),
                volume_hot,
            },
            Pointer::Move { .. } => Self { volume_hot, ..self },
            Pointer::Up { .. } => Self {
                pressed: None,
                volume_hot,
            },
            Pointer::Leave => Self::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_matches_the_spec() {
        let l = Layout::new(1.0);
        assert_eq!(
            l.cover,
            Rect {
                x: 22.0,
                y: 33.0,
                width: 74.0,
                height: 74.0
            }
        );
        assert_eq!(
            [l.previous, l.play, l.next],
            [(271.0, 69.0), (317.0, 69.0), (364.0, 69.0)]
        );
        assert_eq!(
            (l.progress_left, l.progress_right, l.progress_y),
            (22.0, 378.0, 125.0)
        );
        assert_eq!((l.text.x, l.text.y), (108.0, 44.0));
        assert_eq!(l.text.y + l.artist_drop, 68.0);
        assert_eq!((l.badge.width, l.badge.height), (26.0, 26.0));
        assert_eq!((l.volume.width, l.volume.height), (100.0, 3.0));
        assert_eq!(l.volume.y + l.volume.height / 2.0, 146.0);
        assert_eq!((l.speaker.1, l.times_y), (146.0, 146.0));
        assert_eq!(Layout::new(1.5).cover.x, 33.0);
    }

    #[test]
    fn nothing_overlaps_the_title_or_the_times() {
        let l = Layout::new(1.0);
        assert!(l.text.x + l.text.width <= l.previous.0 - BUTTON / 2.0);
        assert!(l.badge.x + l.badge.width <= l.text.x);
        // The wave and its head reach 6 above the progress line.
        assert!(l.badge.y + l.badge.height <= l.progress_y - 6.0);
    }

    #[test]
    fn hits_find_each_control() {
        let l = Layout::new(1.0);
        assert_eq!(l.hit(271.0, 69.0), Some(Hit::Previous));
        assert_eq!(l.hit(317.0, 69.0), Some(Hit::PlayPause));
        assert_eq!(l.hit(364.0, 69.0), Some(Hit::Next));
        assert_eq!(l.hit(200.0, 125.0), Some(Hit::Progress));
        assert_eq!(l.hit(200.0, 146.0), Some(Hit::Volume));
        assert_eq!(l.hit(40.0, 60.0), Some(Hit::Cover));
        assert_eq!(l.hit(150.0, 100.0), None);
        assert_eq!(l.hit(146.0, 146.0), Some(Hit::Speaker));
        assert_eq!(l.hit(370.0, 36.0), Some(Hit::Palette));
        assert_eq!(Layout::new(1.5).hit(546.0, 103.5), Some(Hit::Next));
    }

    #[test]
    fn seeking_follows_the_pointer_and_clamps() {
        assert_eq!(fraction(12.0, 22.0, 356.0), 0.0);
        assert_eq!(fraction(200.0, 22.0, 356.0), 0.5);
        assert_eq!(fraction(900.0, 22.0, 356.0), 1.0);
        assert_eq!(fraction(5.0, 0.0, 0.0), 0.0);
        let l = Layout::new(1.5);
        assert_eq!(l.progress_fraction(300.0), 0.5);
        assert_eq!(l.volume_percent(l.volume.x + l.volume.width / 4.0), 25);
        assert_eq!(l.volume_percent(0.0), 0);
    }

    #[test]
    fn the_pointer_lights_what_it_touches() {
        let l = Layout::new(1.0);
        let touch = |from: Feedback, event: Pointer| {
            let hit = match event {
                Pointer::Down { x, y } | Pointer::Move { x, y } | Pointer::Up { x, y } => {
                    l.hit(x, y)
                }
                Pointer::Leave => None,
            };
            from.on(event, hit)
        };
        let pressed = touch(Feedback::default(), Pointer::Down { x: 364.0, y: 69.0 });
        assert_eq!(pressed.pressed, Some(Hit::Next));
        // Trembling on the button does not let it go.
        assert_eq!(
            touch(pressed, Pointer::Move { x: 365.0, y: 70.0 }).pressed,
            Some(Hit::Next)
        );
        assert_eq!(
            touch(pressed, Pointer::Up { x: 364.0, y: 69.0 }).pressed,
            None
        );
        assert_eq!(touch(pressed, Pointer::Leave).pressed, None);

        let hot = touch(Feedback::default(), Pointer::Move { x: 200.0, y: 146.0 });
        assert!(hot.volume_hot);
        assert!(!touch(hot, Pointer::Move { x: 150.0, y: 100.0 }).volume_hot);
        assert!(!touch(hot, Pointer::Leave).volume_hot);

        let seeking = touch(Feedback::default(), Pointer::Down { x: 200.0, y: 125.0 });
        assert_eq!(seeking.pressed, None);
    }
}
