//! Falling snow of the Christmas theme: where every flake is and how it moves, and
//! the uneven line the snow leaves where it settles. Measures in DIP.

use std::f32::consts::TAU;

/// Flakes for every million square DIP.
const DENSITY: f32 = 130.0;
/// Flakes that move together: the compositor animates a group, not every flake.
const PER_GROUP: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flake {
    pub x: f32,
    pub y: f32,
    pub diameter: f32,
    pub opacity: f32,
}

/// Flakes that fall as one. Repeated one height above, the fall has no seam.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Milliseconds to fall the whole height.
    pub fall_ms: f32,
    /// To each side, and how long it takes to come back.
    pub sway: f32,
    pub sway_ms: f32,
    pub flakes: Vec<Flake>,
}

/// Numbers that look random and are the same every time.
struct Dice(u32);

impl Dice {
    fn roll(&mut self, from: f32, to: f32) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        from + (to - from) * (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// The snow over an area of `width` × `height`. Bigger flakes are nearer: they fall
/// faster.
#[must_use]
pub fn fall(width: f32, height: f32, seed: u32) -> Vec<Group> {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9) | 1);
    let count = (width * height * DENSITY / 1_000_000.0).ceil().max(1.0) as usize;
    let groups = count.div_ceil(PER_GROUP);
    (0..groups)
        .map(|index| {
            let near = index as f32 / groups as f32;
            let diameter = 3.0 + near * near * 5.5;
            let speed = 27.0 + 3.2 * diameter + dice.roll(-3.0, 3.0);
            let flakes = (0..PER_GROUP.min(count - index * PER_GROUP))
                .map(|_| Flake {
                    x: dice.roll(0.0, width),
                    y: dice.roll(0.0, height),
                    diameter: diameter * dice.roll(0.85, 1.15),
                    opacity: dice.roll(0.55, 1.0),
                })
                .collect();
            Group {
                fall_ms: height / speed * 1000.0,
                sway: dice.roll(8.0, 22.0),
                sway_ms: dice.roll(6_000.0, 11_000.0),
                flakes,
            }
        })
        .collect()
}

/// Height of the settled snow at `x`: between 0 and 1, and it never jumps.
#[must_use]
pub fn drift(x: f32, seed: u32) -> f32 {
    let phase = (seed % 97) as f32 * 0.37;
    let wave = |length: f32, shift: f32| (x / length * TAU + phase + shift).sin();
    let sum = 0.45 * wave(97.0, 0.0) + 0.3 * wave(41.0, 1.7) + 0.25 * wave(17.0, 4.1);
    (0.5 + 0.5 * sum).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snow_fills_the_screen_as_measured() {
        let groups = fall(2048.0, 1152.0, 3);
        let flakes: Vec<_> = groups.iter().flat_map(|group| &group.flakes).collect();
        assert!((280..=330).contains(&flakes.len()), "{}", flakes.len());
        for flake in flakes {
            assert!((0.0..=2048.0).contains(&flake.x) && (0.0..=1152.0).contains(&flake.y));
            assert!((2.4..=10.0).contains(&flake.diameter));
            assert!((0.0..=1.0).contains(&flake.opacity));
        }
        for group in &groups {
            let speed = 1152.0 / group.fall_ms * 1000.0;
            assert!((30.0..=60.0).contains(&speed), "{speed}");
        }
        assert_eq!(groups, fall(2048.0, 1152.0, 3));
        assert_ne!(groups, fall(2048.0, 1152.0, 4));
        assert_eq!(fall(1.0, 1.0, 0)[0].flakes.len(), 1);
    }

    #[test]
    fn the_settled_snow_is_uneven_but_smooth() {
        let heights: Vec<_> = (0..2_000).map(|x| drift(x as f32, 5)).collect();
        assert!(
            heights
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() < 0.12)
        );
        assert!(heights.iter().any(|h| *h < 0.25) && heights.iter().any(|h| *h > 0.75));
    }
}
