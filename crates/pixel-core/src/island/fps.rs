//! Frames per second from present events, as PresentMon counts them: each
//! `Present` call of a process is one frame. Pure bookkeeping; the events
//! come from the Windows trace in `pixel-shell`.

use std::collections::VecDeque;

/// How far back frames count toward the rate.
const WINDOW_MS: u64 = 1000;
/// Events older than this are dropped (the frame-time graph spans two seconds).
const KEEP_MS: u64 = 2000;
/// Below this rate a process is a window that merely repaints, not a game.
const MIN_FPS: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameRate {
    pub fps: u32,
    /// Average time between the frames of the last second.
    pub frametime_ms: f32,
}

#[derive(Debug, Default)]
pub struct PresentWindow {
    events: VecDeque<(u32, u64)>,
}

impl PresentWindow {
    /// Records one frame of `pid` at `at_ms` (a monotonic clock, milliseconds).
    pub fn push(&mut self, pid: u32, at_ms: u64) {
        self.events.push_back((pid, at_ms));
        self.prune(at_ms);
    }

    fn prune(&mut self, now_ms: u64) {
        while self
            .events
            .front()
            .is_some_and(|&(_, at)| at + KEEP_MS < now_ms)
        {
            self.events.pop_front();
        }
    }

    /// The rate of one process over the last second at `now_ms`.
    #[must_use]
    pub fn rate_of(&self, pid: u32, now_ms: u64) -> Option<FrameRate> {
        let from = now_ms.saturating_sub(WINDOW_MS);
        let times: Vec<u64> = self
            .events
            .iter()
            .filter(|&&(p, at)| p == pid && at >= from && at <= now_ms)
            .map(|&(_, at)| at)
            .collect();
        let count = u32::try_from(times.len()).ok()?;
        if count < MIN_FPS {
            return None;
        }
        let span = times.last()?.saturating_sub(*times.first()?);
        // `count` frames bound `count - 1` intervals.
        let frametime_ms = span as f32 / (count - 1) as f32;
        let fps = if span == 0 {
            count
        } else {
            (1000.0 / frametime_ms).round() as u32
        };
        Some(FrameRate { fps, frametime_ms })
    }

    /// The rate shown on the strip: the foreground process if it is
    /// presenting, otherwise the busiest one of the last second.
    #[must_use]
    pub fn current(&self, foreground_pid: Option<u32>, now_ms: u64) -> Option<FrameRate> {
        if let Some(rate) = foreground_pid.and_then(|pid| self.rate_of(pid, now_ms)) {
            return Some(rate);
        }
        let from = now_ms.saturating_sub(WINDOW_MS);
        let mut counts: Vec<(u32, u32)> = Vec::new();
        for &(pid, at) in &self.events {
            if at < from || at > now_ms {
                continue;
            }
            match counts.iter_mut().find(|(known, _)| *known == pid) {
                Some((_, n)) => *n += 1,
                None => counts.push((pid, 1)),
            }
        }
        let busiest = counts.into_iter().max_by_key(|&(_, n)| n)?.0;
        self.rate_of(busiest, now_ms)
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(window: &mut PresentWindow, pid: u32, from: u64, every_ms: u64, count: u64) {
        for i in 0..count {
            window.push(pid, from + i * every_ms);
        }
    }

    #[test]
    fn a_steady_60_fps_game_reads_60_and_16_ms() {
        let mut w = PresentWindow::default();
        // 60 frames spaced 1000/60 ms: use 17 and 16 alternating = ~16.67.
        let mut t = 10_000;
        for i in 0..60 {
            w.push(7, t);
            t += if i % 3 == 0 { 17 } else { 16 };
        }
        let rate = w.rate_of(7, t).unwrap_or(FrameRate {
            fps: 0,
            frametime_ms: 0.0,
        });
        assert!((59..=61).contains(&rate.fps), "{}", rate.fps);
        assert!(
            (rate.frametime_ms - 16.67).abs() < 0.5,
            "{}",
            rate.frametime_ms
        );
    }

    #[test]
    fn too_few_frames_are_not_a_game() {
        let mut w = PresentWindow::default();
        feed(&mut w, 3, 1000, 400, 3);
        assert_eq!(w.rate_of(3, 2200), None);
    }

    #[test]
    fn the_foreground_process_wins_and_otherwise_the_busiest() {
        let mut w = PresentWindow::default();
        feed(&mut w, 1, 5000, 10, 90); // 100 fps, background
        feed(&mut w, 2, 5000, 20, 45); // 50 fps, foreground
        let now = 5900;
        assert_eq!(w.current(Some(2), now).map(|r| r.fps), Some(50));
        assert_eq!(w.current(None, now).map(|r| r.fps), Some(100));
        // A foreground process that is not presenting hands over to the busiest.
        assert_eq!(w.current(Some(9), now).map(|r| r.fps), Some(100));
    }

    #[test]
    fn old_frames_fall_out_and_silence_means_no_value() {
        let mut w = PresentWindow::default();
        feed(&mut w, 1, 1000, 10, 100);
        assert!(w.current(None, 2000).is_some());
        assert_eq!(w.current(None, 9000), None);
        w.push(1, 9000);
        assert!(w.events.len() <= 2, "the old events were pruned");
        w.clear();
        assert_eq!(w.current(None, 9000), None);
    }
}
