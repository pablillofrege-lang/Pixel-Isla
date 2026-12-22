//! Progress that apps report on their taskbar button (`ITaskbarList3`), by window.

use std::collections::HashMap;

/// What `SetProgressValue` sends for a finished task.
const FULL: u64 = 65534;

/// What the mark under an app's icon shows. Whole percentages, so a copy that
/// reports every few bytes does not repaint the bar each time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskProgress {
    Indeterminate,
    Normal(u8),
    Paused(u8),
    Error(u8),
}

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    None,
    Indeterminate,
    Normal,
    Error,
    Paused,
}

#[derive(Clone, Copy, Default)]
struct Entry {
    state: State,
    percent: u8,
}

impl Entry {
    fn shown(self) -> Option<TaskProgress> {
        match self.state {
            State::None => None,
            State::Indeterminate => Some(TaskProgress::Indeterminate),
            State::Normal => Some(TaskProgress::Normal(self.percent)),
            State::Paused => Some(TaskProgress::Paused(self.percent)),
            State::Error => Some(TaskProgress::Error(self.percent)),
        }
    }
}

#[derive(Default)]
pub struct ProgressBook {
    windows: HashMap<isize, Entry>,
}

impl ProgressBook {
    /// `SetProgressState`, with its `TBPF_*` flag. `true` when what is shown changes.
    pub fn set_state(&mut self, window: isize, flag: isize) -> bool {
        self.change(window, |entry| {
            entry.state = match flag {
                1 => State::Indeterminate,
                2 => State::Normal,
                4 => State::Error,
                8 => State::Paused,
                _ => State::None,
            };
            if entry.state == State::None {
                entry.percent = 0;
            }
        })
    }

    /// `SetProgressValue`. As in Windows, a value alone starts a normal progress
    /// and ends an indeterminate one, but does not clear an error or a pause.
    pub fn set_value(&mut self, window: isize, value: usize) -> bool {
        self.change(window, |entry| {
            entry.percent = ((value as u64).min(FULL) * 100 / FULL) as u8;
            if matches!(entry.state, State::None | State::Indeterminate) {
                entry.state = State::Normal;
            }
        })
    }

    fn change(&mut self, window: isize, edit: impl FnOnce(&mut Entry)) -> bool {
        if window == 0 {
            return false;
        }
        let mut entry = self.windows.get(&window).copied().unwrap_or_default();
        let before = entry.shown();
        edit(&mut entry);
        let after = entry.shown();
        if after.is_none() {
            self.windows.remove(&window);
        } else {
            self.windows.insert(window, entry);
        }
        before != after
    }

    /// The one mark for all the windows of an app: an error first, then a pause,
    /// and the most advanced of several alike.
    pub fn of(&self, windows: impl IntoIterator<Item = isize>) -> Option<TaskProgress> {
        if self.windows.is_empty() {
            return None;
        }
        windows
            .into_iter()
            .filter_map(|window| self.windows.get(&window)?.shown())
            .max()
    }

    pub fn retain(&mut self, mut alive: impl FnMut(isize) -> bool) {
        self.windows.retain(|&window, _| alive(window));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_alone_starts_and_only_whole_percentages_change_it() {
        let mut book = ProgressBook::default();
        assert!(book.set_value(7, 32767));
        assert_eq!(book.of([7]), Some(TaskProgress::Normal(50)));
        assert!(!book.set_value(7, 32800));
        assert!(book.set_value(7, usize::MAX));
        assert_eq!(book.of([7]), Some(TaskProgress::Normal(100)));
        assert!(book.set_state(7, 0));
        assert_eq!(book.of([7]), None);
        assert!(!book.set_state(7, 0));
    }

    #[test]
    fn an_error_keeps_its_value_and_a_new_value_does_not_clear_it() {
        let mut book = ProgressBook::default();
        book.set_value(7, 32767);
        assert!(book.set_state(7, 4));
        assert_eq!(book.of([7]), Some(TaskProgress::Error(50)));
        book.set_value(7, 65534);
        assert_eq!(book.of([7]), Some(TaskProgress::Error(100)));
        book.set_state(7, 1);
        assert_eq!(book.of([7]), Some(TaskProgress::Indeterminate));
        book.set_value(7, 0);
        assert_eq!(book.of([7]), Some(TaskProgress::Normal(0)));
    }

    #[test]
    fn an_app_shows_its_worst_window_and_closed_ones_are_forgotten() {
        let mut book = ProgressBook::default();
        book.set_value(1, 65534);
        book.set_state(2, 4);
        assert_eq!(book.of([1, 2, 3]), Some(TaskProgress::Error(0)));
        book.retain(|window| window == 1);
        assert_eq!(book.of([1, 2, 3]), Some(TaskProgress::Normal(100)));
        assert_eq!(book.of([3]), None);
        assert!(!book.set_value(0, 100));
    }
}
