//! Audio spectrum analyzer for the 4-band music visualizer.

use std::f32::consts::PI;

pub const BANDS: usize = 4;
pub const LEVELS: u8 = 4;
pub const WINDOW: usize = 1024;

const BAND_EDGES_HZ: [(f32, f32); BANDS] = [
    (60.0, 250.0),
    (250.0, 1_000.0),
    (1_000.0, 4_000.0),
    (4_000.0, 12_000.0),
];

/// The bars follow the music, not the volume: the top bar is the loudest band
/// heard lately (`reference`), and the four bars share the `RANGE_DB` below it.
/// A low system volume then moves them as much as a loud one.
const RANGE_DB: f32 = 36.0;
/// Below this nothing lights: silence, hiss and the tail of a fade.
const GATE_DB: f32 = -66.0;
/// The reference never goes lower, so a very quiet passage is not blown up.
const REFERENCE_FLOOR_DB: f32 = -42.0;
/// How fast the reference comes down after a loud part: about 4 dB a second.
const REFERENCE_FALL_DB: f32 = 0.08;

#[derive(Clone, Debug)]
pub struct Analyzer {
    sample_rate: u32,
    window: Vec<f32>,
    buffer: Vec<f32>,
    filled: usize,
    levels: [u8; BANDS],
    reference_db: f32,
}

impl Analyzer {
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let window = (0..WINDOW)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / WINDOW as f32).cos()))
            .collect();
        Self {
            sample_rate,
            window,
            buffer: vec![0.0; WINDOW],
            filled: 0,
            levels: [0; BANDS],
            reference_db: REFERENCE_FLOOR_DB,
        }
    }

    pub fn push(&mut self, mono: &[f32]) -> Option<[u8; BANDS]> {
        let mut updated = None;
        let mut offset = 0;
        while offset < mono.len() {
            let take = (WINDOW - self.filled).min(mono.len() - offset);
            if let (Some(dst), Some(src)) = (
                self.buffer.get_mut(self.filled..self.filled + take),
                mono.get(offset..offset + take),
            ) {
                dst.copy_from_slice(src);
            }
            self.filled += take;
            offset += take;
            if self.filled == WINDOW {
                self.filled = 0;
                updated = Some(self.analyze_window());
            }
        }
        updated
    }

    fn analyze_window(&mut self) -> [u8; BANDS] {
        let mut re = [0.0f32; WINDOW];
        let mut im = [0.0f32; WINDOW];
        for ((dst, &sample), &win) in re.iter_mut().zip(&self.buffer).zip(&self.window) {
            *dst = sample * win;
        }
        fft(&mut re, &mut im);

        let sr = self.sample_rate as f32;
        // Full-scale sine windowed by Hann has a single-sided bin magnitude of WINDOW / 4.
        let full_scale = WINDOW as f32 / 4.0;
        let nyquist_bin = WINDOW / 2;

        let peaks_db: [f32; BANDS] = std::array::from_fn(|band_idx| {
            let Some(&(lo_hz, hi_hz)) = BAND_EDGES_HZ.get(band_idx) else {
                return f32::NEG_INFINITY;
            };
            if sr <= 0.0 {
                return f32::NEG_INFINITY;
            }
            let lo_bin = ((lo_hz * WINDOW as f32) / sr).ceil().max(1.0) as usize;
            let hi_bin = ((hi_hz * WINDOW as f32) / sr)
                .floor()
                .min(nyquist_bin as f32) as usize;
            let mut peak = 0.0f32;
            if lo_bin <= hi_bin {
                for bin in lo_bin..=hi_bin {
                    if let (Some(&r), Some(&i)) = (re.get(bin), im.get(bin)) {
                        peak = peak.max(r.hypot(i) / full_scale);
                    }
                }
            }
            if peak > 0.0 {
                20.0 * peak.log10()
            } else {
                f32::NEG_INFINITY
            }
        });

        // Up at once with a loud part, down slowly after it.
        let loudest = peaks_db.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        self.reference_db = (self.reference_db - REFERENCE_FALL_DB)
            .max(loudest)
            .max(REFERENCE_FLOOR_DB);
        let bottom = self.reference_db - RANGE_DB;
        let step = RANGE_DB / f32::from(LEVELS);

        for (band_idx, &db) in peaks_db.iter().enumerate() {
            let raw_level = if db < GATE_DB {
                0
            } else {
                ((db - bottom) / step).ceil().clamp(0.0, f32::from(LEVELS)) as u8
            };

            if let Some(slot) = self.levels.get_mut(band_idx) {
                *slot = if raw_level >= *slot {
                    raw_level
                } else {
                    slot.saturating_sub(1)
                };
            }
        }

        self.levels
    }
}

/// Sine and cosine of every angle the transform uses, computed once.
static TWIDDLES: std::sync::LazyLock<[(f32, f32); WINDOW / 2]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|i| (-2.0 * PI * i as f32 / WINDOW as f32).sin_cos())
});

fn fft(re: &mut [f32; WINDOW], im: &mut [f32; WINDOW]) {
    let bits = WINDOW.trailing_zeros();
    for i in 0..WINDOW {
        let rev = (i.reverse_bits()) >> (usize::BITS - bits);
        if i < rev {
            re.swap(i, rev);
            im.swap(i, rev);
        }
    }

    let mut len = 2;
    while len <= WINDOW {
        let half = len / 2;
        let stride = WINDOW / len;
        let mut start = 0;
        while start < WINDOW {
            for j in 0..half {
                let (sin, cos) = TWIDDLES.get(j * stride).copied().unwrap_or((0.0, 1.0));
                let even = start + j;
                let odd = even + half;
                let (Some(&u_re), Some(&u_im), Some(&o_re), Some(&o_im)) =
                    (re.get(even), im.get(even), re.get(odd), im.get(odd))
                else {
                    continue;
                };
                let v_re = o_re * cos - o_im * sin;
                let v_im = o_re * sin + o_im * cos;
                if let Some(slot) = re.get_mut(even) {
                    *slot = u_re + v_re;
                }
                if let Some(slot) = im.get_mut(even) {
                    *slot = u_im + v_im;
                }
                if let Some(slot) = re.get_mut(odd) {
                    *slot = u_re - v_re;
                }
                if let Some(slot) = im.get_mut(odd) {
                    *slot = u_im - v_im;
                }
            }
            start += len;
        }
        len <<= 1;
    }
}

#[must_use]
pub fn pack(levels: [u8; BANDS]) -> usize {
    levels.iter().enumerate().fold(0usize, |acc, (i, &level)| {
        acc | (usize::from(level & 0xF) << (i * 4))
    })
}

#[must_use]
pub fn unpack(packed: usize) -> [u8; BANDS] {
    std::array::from_fn(|i| ((packed >> (i * 4)) & 0xF) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, rate: u32) -> Vec<f32> {
        (0..WINDOW)
            .map(|i| 0.8 * (2.0 * PI * hz * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn silence_is_flat() {
        let mut analyzer = Analyzer::new(48_000);
        assert_eq!(analyzer.push(&[0.0; WINDOW]), Some([0; BANDS]));
    }

    #[test]
    fn a_window_needs_1024_samples() {
        let mut analyzer = Analyzer::new(48_000);
        assert_eq!(analyzer.push(&[0.0; 500]), None);
        assert!(analyzer.push(&[0.0; 524]).is_some());
    }

    #[test]
    fn a_bass_tone_lights_the_first_band() {
        let mut analyzer = Analyzer::new(48_000);
        let levels = analyzer.push(&tone(100.0, 48_000));
        assert!(matches!(
            levels,
            Some(l) if l[0] >= 3 && l[2] <= 1 && l[3] <= 1
        ));
    }

    #[test]
    fn a_mid_tone_lights_the_third_band() {
        let mut analyzer = Analyzer::new(48_000);
        let levels = analyzer.push(&tone(2_000.0, 48_000));
        assert!(matches!(levels, Some(l) if l[2] >= 3 && l[0] <= 1));
    }

    #[test]
    fn other_sample_rates_keep_the_bands() {
        let mut analyzer = Analyzer::new(44_100);
        let levels = analyzer.push(&tone(100.0, 44_100));
        assert!(matches!(levels, Some(l) if l[0] >= 3));
    }

    #[test]
    fn levels_fall_one_step_per_frame() {
        let mut analyzer = Analyzer::new(48_000);
        let Some(mut prev) = analyzer.push(&tone(100.0, 48_000)) else {
            panic!("full window must produce levels");
        };
        assert!(prev[0] >= 3);
        while prev.iter().any(|&v| v > 0) {
            let expected = prev.map(|v| v.saturating_sub(1));
            let next = analyzer.push(&[0.0; WINDOW]);
            assert_eq!(next, Some(expected));
            prev = expected;
        }
    }

    fn quiet_tone(hz: f32, amplitude: f32) -> Vec<f32> {
        (0..WINDOW)
            .map(|i| amplitude * (2.0 * PI * hz * i as f32 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn quiet_music_still_moves_the_bars() {
        // A low system volume: about -40 dB, where a fixed scale stayed flat.
        let mut analyzer = Analyzer::new(48_000);
        let levels = analyzer.push(&quiet_tone(100.0, 0.01));
        assert!(matches!(levels, Some(l) if l[0] >= 3), "{levels:?}");
    }

    #[test]
    fn hiss_below_the_gate_stays_flat() {
        let mut analyzer = Analyzer::new(48_000);
        for _ in 0..50 {
            assert_eq!(analyzer.push(&quiet_tone(100.0, 0.0002)), Some([0; BANDS]));
        }
    }

    #[test]
    fn after_loud_music_a_quieter_part_shows_lower() {
        let mut analyzer = Analyzer::new(48_000);
        analyzer.push(&quiet_tone(100.0, 0.8));
        // Let the bars fall, but not the reference: a quiet bar right after is low.
        for _ in 0..4 {
            analyzer.push(&[0.0; WINDOW]);
        }
        let levels = analyzer.push(&quiet_tone(100.0, 0.01));
        assert!(matches!(levels, Some(l) if l[0] <= 2), "{levels:?}");
        // With time the reference comes down and the same part fills the bar again.
        let mut last = None;
        for _ in 0..600 {
            last = analyzer.push(&quiet_tone(100.0, 0.01));
        }
        assert!(matches!(last, Some(l) if l[0] >= 3), "{last:?}");
    }

    #[test]
    fn pack_round_trips() {
        assert_eq!(unpack(pack([4, 0, 3, 1])), [4, 0, 3, 1]);
        assert_eq!(pack([0; BANDS]), 0);
    }
}
