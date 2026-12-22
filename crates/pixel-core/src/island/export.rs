//! Export pill: the render folders of the user's editor are watched for a file
//! that grows; while it grows the island shows its size, speed and time, and
//! when it stops growing, «export done». Pure logic over what the folder scan
//! saw at each moment.

use std::collections::BTreeMap;

/// A file that stops growing for this long is finished.
pub const IDLE_MS: u64 = 4_000;
/// A file must have grown at least this many times to count as an export
/// (a file written in one go is not one).
pub const MIN_GROWTHS: u32 = 3;
/// Speed is measured between samples at least this far apart.
const SPEED_WINDOW_MS: u64 = 300;

/// A file in a render folder as the scan saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    pub name: String,
    pub size: u64,
}

/// The export going on right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Active {
    pub name: String,
    pub bytes: u64,
    pub bytes_per_sec: u64,
    pub elapsed_ms: u64,
}

/// An export that has just ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub name: String,
    pub bytes: u64,
    pub elapsed_ms: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Update {
    pub active: Option<Active>,
    pub finished: Vec<Finished>,
}

#[derive(Debug)]
struct Track {
    first_ms: u64,
    size: u64,
    last_change_ms: u64,
    grew: u32,
    sample: (u64, u64),
    speed: u64,
    done: bool,
}

#[derive(Debug, Default)]
pub struct ExportTracker {
    tracks: BTreeMap<String, Track>,
}

impl ExportTracker {
    /// Whether something may still change without the folder saying so (a file
    /// that grew recently and could be finished): the caller keeps a one-second
    /// timer while this is `true`.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.tracks.values().any(|t| t.grew > 0 && !t.done)
    }

    /// `files` is what the scan saw at `now_ms` (the files of the render folders).
    pub fn observe(&mut self, now_ms: u64, files: &[Observed]) -> Update {
        self.tracks
            .retain(|name, _| files.iter().any(|f| &f.name == name));
        for file in files {
            let track = self.tracks.entry(file.name.clone()).or_insert(Track {
                first_ms: now_ms,
                size: file.size,
                last_change_ms: now_ms,
                grew: 0,
                sample: (now_ms, file.size),
                speed: 0,
                done: false,
            });
            if file.size != track.size {
                if track.done {
                    // It started growing again: a new export.
                    track.done = false;
                    track.first_ms = now_ms;
                    track.grew = 0;
                }
                track.grew += 1;
                track.size = file.size;
                track.last_change_ms = now_ms;
                let (at, was) = track.sample;
                if now_ms >= at + SPEED_WINDOW_MS {
                    track.speed = file.size.saturating_sub(was) * 1000 / (now_ms - at);
                    track.sample = (now_ms, file.size);
                }
            }
        }
        let mut update = Update::default();
        let mut newest: Option<(u64, String)> = None;
        for (name, track) in &mut self.tracks {
            let idle = now_ms.saturating_sub(track.last_change_ms);
            if track.grew == 0 || track.done {
                continue;
            }
            if idle >= IDLE_MS {
                if track.grew >= MIN_GROWTHS {
                    update.finished.push(Finished {
                        name: name.clone(),
                        bytes: track.size,
                        elapsed_ms: track.last_change_ms.saturating_sub(track.first_ms),
                    });
                }
                track.done = true;
            } else if newest
                .as_ref()
                .is_none_or(|(at, _)| track.last_change_ms >= *at)
            {
                newest = Some((track.last_change_ms, name.clone()));
            }
        }
        update.active = newest.and_then(|(_, name)| {
            let track = self.tracks.get(&name)?;
            Some(Active {
                name,
                bytes: track.size,
                bytes_per_sec: if now_ms.saturating_sub(track.last_change_ms) < IDLE_MS / 2 {
                    track.speed
                } else {
                    0
                },
                elapsed_ms: now_ms.saturating_sub(track.first_ms),
            })
        });
        update
    }
}

/// `0:42`, `12:05`, `1:02:03`.
#[must_use]
pub fn clock(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The folders of the setting (`;` separated), without blanks or repeats.
#[must_use]
pub fn folders(setting: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in setting.split(';') {
        let part = part.trim().trim_matches('"');
        if !part.is_empty() && !out.iter().any(|p| p.eq_ignore_ascii_case(part)) {
            out.push(part.to_owned());
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64) -> Observed {
        Observed {
            name: name.into(),
            size,
        }
    }

    #[test]
    fn a_growing_file_is_active_then_finished_once() {
        let mut t = ExportTracker::default();
        assert_eq!(t.observe(0, &[file("a.mp4", 1_000)]), Update::default());
        assert!(!t.pending());
        let mut last = Update::default();
        for (i, size) in [5_000_000u64, 10_000_000, 15_000_000, 20_000_000]
            .into_iter()
            .enumerate()
        {
            last = t.observe((i as u64 + 1) * 1000, &[file("a.mp4", size)]);
        }
        let active = last.active.expect("active");
        assert_eq!(active.name, "a.mp4");
        assert_eq!(active.bytes, 20_000_000);
        assert_eq!(active.bytes_per_sec, 5_000_000);
        assert_eq!(active.elapsed_ms, 4_000);
        assert!(last.finished.is_empty() && t.pending());
        // Still, but not long enough.
        assert_eq!(t.observe(7_000, &[file("a.mp4", 20_000_000)]).finished, []);
        let done = t.observe(8_100, &[file("a.mp4", 20_000_000)]);
        assert_eq!(
            done.finished,
            [Finished {
                name: "a.mp4".into(),
                bytes: 20_000_000,
                elapsed_ms: 4_000
            }]
        );
        assert_eq!(done.active, None);
        assert!(!t.pending());
        // It does not finish twice.
        assert!(
            t.observe(20_000, &[file("a.mp4", 20_000_000)])
                .finished
                .is_empty()
        );
    }

    #[test]
    fn a_file_written_in_one_go_is_not_an_export() {
        let mut t = ExportTracker::default();
        t.observe(0, &[file("note.txt", 10)]);
        t.observe(500, &[file("note.txt", 4_000)]);
        let update = t.observe(10_000, &[file("note.txt", 4_000)]);
        assert!(update.finished.is_empty() && update.active.is_none());
    }

    #[test]
    fn a_deleted_file_is_forgotten_without_a_notice() {
        let mut t = ExportTracker::default();
        for (i, size) in [0u64, 10, 20, 30, 40].into_iter().enumerate() {
            t.observe(i as u64 * 1000, &[file("tmp.part", size)]);
        }
        let update = t.observe(5_000, &[]);
        assert_eq!(update, Update::default());
        assert!(!t.pending());
    }

    #[test]
    fn growing_again_after_finishing_is_a_new_export() {
        let mut t = ExportTracker::default();
        for (i, size) in [0u64, 10, 20, 30].into_iter().enumerate() {
            t.observe(i as u64 * 1000, &[file("x.mov", size)]);
        }
        assert_eq!(t.observe(9_000, &[file("x.mov", 30)]).finished.len(), 1);
        let again = t.observe(10_000, &[file("x.mov", 99)]);
        assert_eq!(again.active.map(|a| a.elapsed_ms), Some(0));
    }

    #[test]
    fn times_and_folders_are_written_and_read() {
        assert_eq!(clock(42_000), "0:42");
        assert_eq!(clock(725_000), "12:05");
        assert_eq!(clock(3_723_000), "1:02:03");
        assert_eq!(
            folders(r#" C:\Renders ; "D:\Out" ;; c:\renders "#),
            [r"C:\Renders", r"D:\Out"]
        );
        assert!(folders("").is_empty());
    }
}
