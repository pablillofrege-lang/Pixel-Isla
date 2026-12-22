//! Bounded history of island notices and relative age formatting.

use std::collections::VecDeque;

pub const CAPACITY: usize = 24;

#[derive(Clone, Debug)]
pub struct History<T> {
    items: VecDeque<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> History<T> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            items: VecDeque::new(),
        }
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() >= CAPACITY {
            self.items.pop_back();
        }
        self.items.push_front(item);
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.items.iter_mut()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn remove_at(&mut self, index: usize) -> Option<T> {
        self.items.remove(index)
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }
}

/// Formats a local hour and minute as `HH:MM` (e.g., `14:32`).
#[must_use]
pub fn format_clock_time(hour: u16, minute: u16) -> String {
    format!("{hour:02}:{minute:02}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Age {
    Now,
    Minutes(u32),
    Hours(u32),
    Days(u32),
}

#[must_use]
pub fn age(now_unix: u64, at_unix: u64) -> Age {
    let diff = now_unix.saturating_sub(at_unix);
    if diff < 60 {
        Age::Now
    } else if diff < 3_600 {
        Age::Minutes((diff / 60) as u32)
    } else if diff < 86_400 {
        Age::Hours((diff / 3_600) as u32)
    } else {
        Age::Days(u32::try_from(diff / 86_400).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_the_last_24_newest_first() {
        let mut h = History::new();
        for i in 0..30 {
            h.push(i);
        }
        assert_eq!(h.len(), CAPACITY);
        assert_eq!(h.iter().next(), Some(&29));
        assert_eq!(h.iter().last(), Some(&6));
    }

    #[test]
    fn clearing_empties_it() {
        let mut h = History::new();
        h.push("one");
        h.push("two");
        assert!(!h.is_empty());
        h.clear();
        assert!(h.is_empty());
        assert_eq!(h.len(), 0);
        assert_eq!(h.iter().next(), None);
    }

    #[test]
    fn ages_read_like_a_person_would() {
        assert_eq!(age(100, 100), Age::Now);
        assert_eq!(age(159, 100), Age::Now);
        assert_eq!(age(160, 100), Age::Minutes(1));
        assert_eq!(age(3_700, 100), Age::Hours(1));
        assert_eq!(age(2 * 86_400 + 100, 100), Age::Days(2));
        assert_eq!(age(100, 500), Age::Now);
    }

    #[test]
    fn individual_entries_can_be_removed_and_clock_time_formats() {
        let mut h = History::new();
        h.push("uno");
        h.push("dos");
        h.push("tres");
        assert_eq!(h.remove_at(1), Some("dos"));
        assert_eq!(h.len(), 2);
        assert_eq!(h.get(0), Some(&"tres"));
        assert_eq!(h.get(1), Some(&"uno"));
        assert_eq!(h.remove_at(9), None);
        assert_eq!(format_clock_time(9, 5), "09:05");
        assert_eq!(format_clock_time(14, 32), "14:32");
    }
}
