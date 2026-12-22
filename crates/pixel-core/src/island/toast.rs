//! Priority toast queue for the island.

use std::collections::VecDeque;

pub const PRIORITY_NOTICE: u8 = 1;
pub const PRIORITY_ALERT: u8 = 2;
pub const PRIORITY_HUD: u8 = 3;
pub const CAPACITY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub key: u32,
    pub priority: u8,
    pub duration_ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    Shown,
    Replaced,
    Queued,
    Dropped,
}

/// Where a toast taken out by key was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removed {
    /// It was the one showing: the next, if any, took its place.
    Current,
    Waiting,
    NotFound,
}

#[derive(Clone, Debug)]
struct Entry<T> {
    meta: Meta,
    item: T,
}

#[derive(Clone, Debug)]
pub struct Queue<T> {
    current: Option<Entry<T>>,
    waiting: VecDeque<Entry<T>>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Queue<T> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            current: None,
            waiting: VecDeque::new(),
        }
    }

    pub fn push(&mut self, meta: Meta, item: T) -> Pushed {
        let Some(current) = self.current.as_mut() else {
            self.current = Some(Entry { meta, item });
            return Pushed::Shown;
        };

        if current.meta.key == meta.key {
            *current = Entry { meta, item };
            return Pushed::Replaced;
        }

        if meta.priority > current.meta.priority {
            // Remove any queued duplicate with the same key before interrupting.
            if let Some(pos) = self.waiting.iter().position(|e| e.meta.key == meta.key) {
                self.waiting.remove(pos);
            }

            if self.len() >= CAPACITY && !self.evict_lowest_waiting(meta.priority) {
                return Pushed::Dropped;
            }

            if let Some(previous) = self.current.replace(Entry { meta, item }) {
                let insert_at = self
                    .waiting
                    .iter()
                    .position(|e| e.meta.priority <= previous.meta.priority)
                    .unwrap_or(self.waiting.len());
                self.waiting.insert(insert_at, previous);
            }
            return Pushed::Shown;
        }

        if let Some(existing) = self.waiting.iter_mut().find(|e| e.meta.key == meta.key) {
            *existing = Entry { meta, item };
            return Pushed::Queued;
        }

        if self.len() >= CAPACITY && !self.evict_lowest_waiting(meta.priority) {
            return Pushed::Dropped;
        }

        let insert_at = self
            .waiting
            .iter()
            .position(|e| e.meta.priority < meta.priority)
            .unwrap_or(self.waiting.len());
        self.waiting.insert(insert_at, Entry { meta, item });
        Pushed::Queued
    }

    fn evict_lowest_waiting(&mut self, incoming_priority: u8) -> bool {
        let Some(min_priority) = self.waiting.iter().map(|e| e.meta.priority).min() else {
            return false;
        };
        if incoming_priority <= min_priority {
            return false;
        }
        if let Some(oldest_pos) = self
            .waiting
            .iter()
            .position(|e| e.meta.priority == min_priority)
        {
            self.waiting.remove(oldest_pos);
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn current(&self) -> Option<(&Meta, &T)> {
        self.current.as_ref().map(|e| (&e.meta, &e.item))
    }

    pub fn advance(&mut self) -> bool {
        self.current = self.waiting.pop_front();
        self.current.is_some()
    }

    /// Takes a toast out by key, wherever it is (a persistent toast ends when
    /// its cause does).
    pub fn remove(&mut self, key: u32) -> Removed {
        if self.current.as_ref().is_some_and(|e| e.meta.key == key) {
            self.current = self.waiting.pop_front();
            return Removed::Current;
        }
        if let Some(at) = self.waiting.iter().position(|e| e.meta.key == key) {
            self.waiting.remove(at);
            return Removed::Waiting;
        }
        Removed::NotFound
    }

    pub fn clear(&mut self) {
        self.current = None;
        self.waiting.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        usize::from(self.current.is_some()) + self.waiting.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.current.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(key: u32, priority: u8) -> Meta {
        Meta {
            key,
            priority,
            duration_ms: 1000,
        }
    }

    #[test]
    fn the_first_toast_shows_and_the_next_waits() {
        let mut q = Queue::new();
        assert_eq!(q.push(meta(1, PRIORITY_NOTICE), "a"), Pushed::Shown);
        assert_eq!(q.push(meta(2, PRIORITY_NOTICE), "b"), Pushed::Queued);
        assert_eq!(q.len(), 2);
        assert_eq!(q.current().map(|(_, item)| *item), Some("a"));
    }

    #[test]
    fn the_same_key_replaces_the_visible_one() {
        let mut q = Queue::new();
        assert_eq!(q.push(meta(1, PRIORITY_HUD), "a"), Pushed::Shown);
        assert_eq!(q.push(meta(1, PRIORITY_HUD), "b"), Pushed::Replaced);
        assert_eq!(q.current().map(|(_, item)| *item), Some("b"));
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn a_higher_priority_interrupts_and_the_interrupted_returns_first() {
        let mut q = Queue::new();
        assert_eq!(q.push(meta(1, PRIORITY_NOTICE), "a"), Pushed::Shown);
        assert_eq!(q.push(meta(2, PRIORITY_NOTICE), "b"), Pushed::Queued);
        assert_eq!(q.push(meta(3, PRIORITY_HUD), "h"), Pushed::Shown);

        assert_eq!(q.current().map(|(_, item)| *item), Some("h"));
        assert!(q.advance());
        assert_eq!(q.current().map(|(_, item)| *item), Some("a"));
        assert!(q.advance());
        assert_eq!(q.current().map(|(_, item)| *item), Some("b"));
        assert!(!q.advance());
        assert!(q.is_empty());
    }

    #[test]
    fn a_queued_key_is_replaced_in_place() {
        let mut q = Queue::new();
        assert_eq!(q.push(meta(1, PRIORITY_NOTICE), "a"), Pushed::Shown);
        assert_eq!(q.push(meta(2, PRIORITY_NOTICE), "b"), Pushed::Queued);
        assert_eq!(q.push(meta(2, PRIORITY_NOTICE), "b2"), Pushed::Queued);
        assert_eq!(q.len(), 2);
        assert!(q.advance());
        assert_eq!(q.current().map(|(_, item)| *item), Some("b2"));
    }

    #[test]
    fn a_toast_is_taken_out_by_key_and_the_next_comes_forward() {
        let mut q = Queue::new();
        q.push(meta(1, PRIORITY_NOTICE), "a");
        q.push(meta(2, PRIORITY_NOTICE), "b");
        q.push(meta(3, PRIORITY_NOTICE), "c");
        assert_eq!(q.remove(2), Removed::Waiting);
        assert_eq!(q.remove(9), Removed::NotFound);
        assert_eq!(q.remove(1), Removed::Current);
        assert_eq!(q.current().map(|(_, item)| *item), Some("c"));
        assert_eq!(q.remove(3), Removed::Current);
        assert!(q.is_empty());
    }

    #[test]
    fn a_burst_never_grows_past_capacity() {
        let mut q = Queue::new();
        let mut last = Pushed::Shown;
        for key in 1..=100 {
            last = q.push(meta(key, PRIORITY_NOTICE), key);
        }
        assert_eq!(q.len(), CAPACITY);
        assert_eq!(last, Pushed::Dropped);
    }

    #[test]
    fn a_full_queue_still_takes_a_more_urgent_toast() {
        let mut q = Queue::new();
        for key in 1..=(CAPACITY as u32) {
            q.push(meta(key, PRIORITY_NOTICE), key);
        }
        assert_eq!(q.len(), CAPACITY);
        assert_eq!(q.push(meta(99, PRIORITY_HUD), 99), Pushed::Shown);
        assert_eq!(q.len(), CAPACITY);
        assert_eq!(q.current().map(|(_, item)| *item), Some(99));
    }
}
