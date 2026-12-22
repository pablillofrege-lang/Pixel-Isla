//! Spring parameters and fade timings for island transitions.

use std::f32::consts::{PI, TAU};

use pixel_config::MotionMode;

use super::Speed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Open,
    Close,
    Fade,
    Panel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    pub period_ms: f32,
    pub damping: f32,
}

impl Spring {
    /// How much of the way is left after `elapsed_ms`: 1 at the start, 0 at rest and
    /// below 0 while it overshoots. It follows what the compositor draws.
    #[must_use]
    pub fn left(self, elapsed_ms: f32) -> f32 {
        if self.period_ms <= 0.0 {
            return 0.0;
        }
        let at = TAU * elapsed_ms.max(0.0) / self.period_ms;
        if self.damping >= 1.0 {
            return (1.0 + at) * (-at).exp();
        }
        let turn = (1.0 - self.damping * self.damping).sqrt();
        (-self.damping * at).exp() * ((turn * at).cos() + self.damping / turn * (turn * at).sin())
    }
}

pub const PILL_FADE_OUT_MS: u32 = 60;
pub const CARD_FADE_IN_DELAY_MS: u32 = 100;
pub const CARD_FADE_IN_MS: u32 = 150;
pub const CARD_FADE_OUT_MS: u32 = 100;
pub const PILL_FADE_IN_DELAY_MS: u32 = 150;
pub const PILL_FADE_IN_MS: u32 = 150;
pub const TAB_FADE_MS: u32 = 100;
pub const TINT_FADE_MS: u32 = 400;

const OMEGA_OPEN: f32 = 14.96;
const OMEGA_CLOSE: f32 = 13.96;
const OMEGA_FADE: f32 = 20.94;
const OMEGA_PANEL: f32 = 28.56;
const DAMPING_OPEN: f32 = 0.80;

const SETTLE_THRESHOLD: f32 = 0.005;
// Unique positive root of (1 + u) * exp(-u) = 0.005 for critically damped springs.
const CRITICAL_SETTLE_U: f32 = 7.430_135;

fn speed_factor(speed: Speed) -> f32 {
    match speed {
        Speed::Relaxed => 1.33,
        Speed::Normal => 1.0,
        Speed::Fast => 0.67,
    }
}

#[must_use]
pub fn spring(motion: Motion, speed: Speed, reduced: bool) -> Spring {
    spring_for_mode(motion, speed, MotionMode::Balanced, reduced)
}

#[must_use]
pub fn spring_for_mode(motion: Motion, speed: Speed, mode: MotionMode, reduced: bool) -> Spring {
    let effective_reduced = reduced || matches!(mode, MotionMode::BatterySaver);
    let (omega, base_damping) = match motion {
        Motion::Open => (
            OMEGA_OPEN,
            if effective_reduced {
                1.0
            } else if matches!(mode, MotionMode::Fluid) {
                0.72
            } else {
                DAMPING_OPEN
            },
        ),
        Motion::Close => (OMEGA_CLOSE, 1.0),
        Motion::Fade => (OMEGA_FADE, 1.0),
        Motion::Panel => (OMEGA_PANEL, 1.0),
    };
    let mode_factor = match mode {
        MotionMode::Fluid => 0.90,
        MotionMode::Balanced => 1.0,
        MotionMode::BatterySaver => 0.65,
    };

    Spring {
        period_ms: (TAU / omega) * 1000.0 * speed_factor(speed) * mode_factor,
        damping: base_damping,
    }
}

#[must_use]
pub fn overshoot(spring: Spring) -> f32 {
    let zeta = spring.damping;
    if zeta <= 0.0 || zeta >= 1.0 {
        return 0.0;
    }
    (-PI * zeta / (1.0 - zeta * zeta).sqrt()).exp()
}

#[must_use]
pub fn settle_ms(spring: Spring) -> u32 {
    if spring.period_ms <= 0.0 || spring.damping <= 0.0 {
        return 0;
    }

    let omega = TAU / (spring.period_ms / 1000.0);
    let zeta = spring.damping;

    let seconds = if zeta < 1.0 - 1e-4 {
        // Underdamped envelope: (1 / sqrt(1 - zeta^2)) * exp(-zeta * omega * t) <= 0.005.
        let scale = 1.0 / (1.0 - zeta * zeta).sqrt();
        (scale / SETTLE_THRESHOLD).ln() / (zeta * omega)
    } else if (zeta - 1.0).abs() <= 1e-4 {
        // Critically damped envelope: (1 + omega * t) * exp(-omega * t) <= 0.005.
        CRITICAL_SETTLE_U / omega
    } else {
        // Overdamped step response error: (r2 * exp(-r1 * t) - r1 * exp(-r2 * t)) / (r2 - r1).
        let root = (zeta * zeta - 1.0).sqrt();
        let r1 = omega * (zeta - root);
        let r2 = omega * (zeta + root);
        let mut lo = 0.0_f32;
        let mut hi = (1.0 / SETTLE_THRESHOLD).ln() / r1 * 2.0;
        for _ in 0..32 {
            let mid = 0.5 * (lo + hi);
            let env = (r2 * (-r1 * mid).exp() - r1 * (-r2 * mid).exp()) / (r2 - r1);
            if env <= SETTLE_THRESHOLD {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    };

    (seconds * 1000.0).ceil().max(0.0) as u32
}

#[must_use]
pub fn scaled_ms(ms: u32, speed: Speed) -> u32 {
    (ms as f32 * speed_factor(speed)).round().max(0.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn what_is_left_of_a_spring_goes_from_all_to_nothing() {
        for damping in [0.8, 1.0] {
            let spring = Spring {
                period_ms: 420.0,
                damping,
            };
            assert!(approx(spring.left(0.0), 1.0, 1e-6));
            assert!(approx(spring.left(2_000.0), 0.0, 1e-3));
            let overshoots = (0..100).any(|i| spring.left(i as f32 * 10.0) < -1e-3);
            assert_eq!(overshoots, damping < 1.0);
        }
    }

    #[test]
    fn springs_match_the_measured_constants() {
        let open = spring(Motion::Open, Speed::Normal, false);
        assert!(approx(open.period_ms, 420.0, 0.5));
        assert!(approx(open.damping, 0.80, 1e-6));

        let close = spring(Motion::Close, Speed::Normal, false);
        assert!(approx(close.period_ms, 450.0, 0.5));
        assert!(approx(close.damping, 1.0, 1e-6));

        let fade = spring(Motion::Fade, Speed::Normal, false);
        assert!(approx(fade.period_ms, 300.0, 0.5));
        assert!(approx(fade.damping, 1.0, 1e-6));

        let panel = spring(Motion::Panel, Speed::Normal, false);
        assert!(approx(panel.period_ms, 220.0, 0.5));
        assert!(approx(panel.damping, 1.0, 1e-6));
    }

    #[test]
    fn fast_is_a_third_quicker_and_relaxed_a_third_slower() {
        let normal = spring(Motion::Open, Speed::Normal, false);
        let fast = spring(Motion::Open, Speed::Fast, false);
        let relaxed = spring(Motion::Open, Speed::Relaxed, false);

        assert!(approx(fast.period_ms, normal.period_ms * 0.67, 0.01));
        assert!(approx(relaxed.period_ms, normal.period_ms * 1.33, 0.01));
    }

    #[test]
    fn reduced_motion_removes_the_bounce() {
        let s = spring(Motion::Open, Speed::Normal, true);
        assert_eq!(s.damping, 1.0);
        assert_eq!(overshoot(s), 0.0);
    }

    #[test]
    fn open_overshoots_one_and_a_half_percent() {
        let open = spring(Motion::Open, Speed::Normal, false);
        let close = spring(Motion::Close, Speed::Normal, false);

        let ov = overshoot(open);
        assert!(ov > 0.014 && ov < 0.016, "unexpected overshoot: {ov}");
        assert_eq!(overshoot(close), 0.0);
    }

    #[test]
    fn open_settles_in_about_half_a_second() {
        let open = spring(Motion::Open, Speed::Normal, false);
        let close = spring(Motion::Close, Speed::Normal, false);

        let open_ms = settle_ms(open);
        let close_ms = settle_ms(close);
        assert!(
            (430..=540).contains(&open_ms),
            "unexpected open settle_ms: {open_ms}"
        );
        assert!(
            (400..=700).contains(&close_ms),
            "unexpected close settle_ms: {close_ms}"
        );
    }

    #[test]
    fn fades_scale_with_speed() {
        assert_eq!(scaled_ms(150, Speed::Normal), 150);
        assert!((100..=101).contains(&scaled_ms(150, Speed::Fast)));
        assert!((199..=200).contains(&scaled_ms(150, Speed::Relaxed)));
    }

    #[test]
    fn motion_mode_adjusts_damping_and_period() {
        let fluid = spring_for_mode(Motion::Open, Speed::Normal, MotionMode::Fluid, false);
        let balanced = spring_for_mode(Motion::Open, Speed::Normal, MotionMode::Balanced, false);
        let saver = spring_for_mode(Motion::Open, Speed::Normal, MotionMode::BatterySaver, false);
        assert!(fluid.damping < balanced.damping);
        assert_eq!(saver.damping, 1.0);
        assert!(saver.period_ms < balanced.period_ms);
    }
}
