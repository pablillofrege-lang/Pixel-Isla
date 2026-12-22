//! Pure logic for system HUD toasts: lock keys, Bluetooth accessories and volume.

use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKey {
    Caps,
    Num,
    Scroll,
}

pub const VK_CAPITAL: u16 = 0x14;
pub const VK_NUMLOCK: u16 = 0x90;
pub const VK_SCROLL: u16 = 0x91;

#[derive(Clone, Debug)]
pub struct LockTracker {
    on: [bool; 3],
    held: [bool; 3],
}

impl LockTracker {
    #[must_use]
    pub fn new(on: [bool; 3]) -> Self {
        Self {
            on,
            held: [false; 3],
        }
    }

    pub fn on_key(&mut self, vkey: u16, released: bool) -> Option<(LockKey, bool)> {
        let (index, key) = match vkey {
            VK_CAPITAL => (0, LockKey::Caps),
            VK_NUMLOCK => (1, LockKey::Num),
            VK_SCROLL => (2, LockKey::Scroll),
            _ => return None,
        };
        if released {
            self.held[index] = false;
            return None;
        }
        if self.held[index] {
            return None;
        }
        self.held[index] = true;
        self.on[index] = !self.on[index];
        Some((key, self.on[index]))
    }

    /// Starts again from the keyboard as it is now. Keys pressed while the
    /// session was locked never reached us, so the old states may be wrong.
    pub fn resync(&mut self, on: [bool; 3]) {
        *self = Self::new(on);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accessory {
    pub id: String,
    pub name: String,
    pub percent: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Link {
    Connected,
    Disconnected,
}

pub const BLUETOOTH_QUIET_SECS: u64 = 900;
pub const BLUETOOTH_SETTLE_SECS: u64 = 5;
pub const BLUETOOTH_BATTERY_SECS: u64 = 3;

#[derive(Clone, Debug, Default)]
pub struct BluetoothLog {
    first_ready_at: Option<u64>,
    present: BTreeMap<String, Accessory>,
    last_reported: HashMap<(String, Link), u64>,
    pending_battery: HashMap<String, u64>,
}

impl BluetoothLog {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(
        &mut self,
        ready: bool,
        devices: &[Accessory],
        now_secs: u64,
    ) -> Vec<(Accessory, Link)> {
        if !ready {
            return Vec::new();
        }

        let first_ready = *self.first_ready_at.get_or_insert(now_secs);
        let mut current: BTreeMap<String, Accessory> = BTreeMap::new();
        for device in devices {
            current.insert(device.id.clone(), device.clone());
        }

        // Readings during the initial settle window replace the baseline silently.
        if now_secs.saturating_sub(first_ready) <= BLUETOOTH_SETTLE_SECS {
            self.present = current;
            return Vec::new();
        }

        let mut events = Vec::new();
        for device in devices {
            if !self.present.contains_key(&device.id) {
                if !self.is_quiet(&device.id, Link::Connected, now_secs) {
                    self.last_reported
                        .insert((device.id.clone(), Link::Connected), now_secs);
                    if device.percent.is_none() {
                        self.pending_battery.insert(device.id.clone(), now_secs);
                    } else {
                        self.pending_battery.remove(&device.id);
                    }
                    events.push((device.clone(), Link::Connected));
                }
            } else if device.percent.is_some()
                && let Some(connected_at) = self.pending_battery.remove(&device.id)
                && now_secs.saturating_sub(connected_at) <= BLUETOOTH_BATTERY_SECS
            {
                // One-shot battery completion does not reset the 15-minute quiet window.
                events.push((device.clone(), Link::Connected));
            }
        }

        for (id, prev) in &self.present {
            if !current.contains_key(id) {
                self.pending_battery.remove(id);
                if !self.is_quiet(id, Link::Disconnected, now_secs) {
                    self.last_reported
                        .insert((id.clone(), Link::Disconnected), now_secs);
                    events.push((
                        Accessory {
                            id: prev.id.clone(),
                            name: prev.name.clone(),
                            percent: None,
                        },
                        Link::Disconnected,
                    ));
                }
            }
        }

        self.present = current;
        events
    }

    fn is_quiet(&self, id: &str, link: Link, now_secs: u64) -> bool {
        self.last_reported
            .get(&(id.to_owned(), link))
            .is_some_and(|&last| now_secs.saturating_sub(last) < BLUETOOTH_QUIET_SECS)
    }
}

#[must_use]
pub fn volume_changed(previous: Option<(u8, bool)>, device_changed: bool) -> bool {
    previous.is_some() && !device_changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accessory(id: &str, name: &str, percent: Option<u8>) -> Accessory {
        Accessory {
            id: id.to_owned(),
            name: name.to_owned(),
            percent,
        }
    }

    #[test]
    fn a_lock_key_flips_once_per_press() {
        let mut keys = LockTracker::new([false; 3]);
        assert_eq!(keys.on_key(VK_CAPITAL, false), Some((LockKey::Caps, true)));
        assert_eq!(keys.on_key(VK_CAPITAL, false), None);
        assert_eq!(keys.on_key(VK_CAPITAL, true), None);
        assert_eq!(keys.on_key(VK_CAPITAL, false), Some((LockKey::Caps, false)));
    }

    #[test]
    fn a_resync_takes_the_new_states_and_forgets_held_keys() {
        let mut keys = LockTracker::new([false; 3]);
        assert_eq!(keys.on_key(VK_CAPITAL, false), Some((LockKey::Caps, true)));
        // Caps Lock went off on the lock screen, and its release never came.
        keys.resync([false, true, false]);
        assert_eq!(keys.on_key(VK_CAPITAL, false), Some((LockKey::Caps, true)));
        assert_eq!(keys.on_key(VK_NUMLOCK, false), Some((LockKey::Num, false)));
    }

    #[test]
    fn other_keys_are_ignored() {
        let mut keys = LockTracker::new([false; 3]);
        assert_eq!(keys.on_key(0x41, false), None);
        assert_eq!(keys.on_key(0x41, true), None);
    }

    #[test]
    fn each_lock_key_keeps_its_own_state() {
        let mut keys = LockTracker::new([true, false, false]);
        assert_eq!(keys.on_key(VK_NUMLOCK, false), Some((LockKey::Num, true)));
        assert_eq!(keys.on_key(VK_CAPITAL, false), Some((LockKey::Caps, false)));
        assert_eq!(keys.on_key(VK_SCROLL, false), Some((LockKey::Scroll, true)));
    }

    #[test]
    fn the_first_bluetooth_reading_is_only_a_baseline() {
        let mut log = BluetoothLog::new();
        let a = accessory("a", "Cascos", Some(80));
        assert!(log.observe(true, &[a], 0).is_empty());
    }

    #[test]
    fn late_first_readings_are_still_the_baseline() {
        let mut log = BluetoothLog::new();
        let a = accessory("a", "Cascos", Some(80));
        let b = accessory("b", "Ratón", Some(60));
        assert!(log.observe(true, &[], 0).is_empty());
        assert!(log.observe(true, std::slice::from_ref(&a), 1).is_empty());
        assert_eq!(
            log.observe(true, &[a, b.clone()], 10),
            vec![(b, Link::Connected)]
        );
    }

    #[test]
    fn a_late_battery_level_completes_the_toast() {
        let mut log = BluetoothLog::new();
        let a_none = accessory("a", "Cascos", None);
        let a_80 = accessory("a", "Cascos", Some(80));
        let a_79 = accessory("a", "Cascos", Some(79));

        assert!(log.observe(true, &[], 0).is_empty());
        assert_eq!(
            log.observe(true, std::slice::from_ref(&a_none), 10),
            vec![(a_none.clone(), Link::Connected)]
        );
        assert_eq!(
            log.observe(true, std::slice::from_ref(&a_80), 12),
            vec![(a_80.clone(), Link::Connected)]
        );
        assert!(log.observe(true, &[a_79], 13).is_empty());

        // Past BLUETOOTH_BATTERY_SECS, late battery is silent.
        let mut late_log = BluetoothLog::new();
        assert!(late_log.observe(true, &[], 0).is_empty());
        assert_eq!(
            late_log.observe(true, std::slice::from_ref(&a_none), 10),
            vec![(a_none, Link::Connected)]
        );
        assert!(late_log.observe(true, &[a_80], 14).is_empty());
    }

    #[test]
    fn connections_and_disconnections_are_reported_once() {
        let mut log = BluetoothLog::new();
        let a = accessory("a", "Cascos", Some(80));
        assert!(log.observe(true, &[], 0).is_empty());
        assert_eq!(
            log.observe(true, std::slice::from_ref(&a), 10),
            vec![(a.clone(), Link::Connected)]
        );
        assert!(log.observe(true, &[a], 20).is_empty());
        assert_eq!(
            log.observe(true, &[], 30),
            vec![(accessory("a", "Cascos", None), Link::Disconnected)]
        );
    }

    #[test]
    fn an_unready_reading_is_not_a_disconnection() {
        let mut log = BluetoothLog::new();
        let a = accessory("a", "Cascos", Some(80));
        assert!(log.observe(true, std::slice::from_ref(&a), 0).is_empty());
        assert!(log.observe(false, &[], 10).is_empty());
        assert!(log.observe(true, &[a], 20).is_empty());
    }

    #[test]
    fn the_same_event_is_quiet_for_fifteen_minutes() {
        let mut log = BluetoothLog::new();
        let a = accessory("a", "Cascos", Some(80));
        let a_none = accessory("a", "Cascos", None);
        assert!(log.observe(true, &[], 0).is_empty());
        assert_eq!(
            log.observe(true, std::slice::from_ref(&a), 10),
            vec![(a.clone(), Link::Connected)]
        );
        assert_eq!(
            log.observe(true, &[], 20),
            vec![(a_none, Link::Disconnected)]
        );
        assert!(log.observe(true, std::slice::from_ref(&a), 30).is_empty());
        assert!(log.observe(true, &[], 40).is_empty());
        assert_eq!(
            log.observe(true, std::slice::from_ref(&a), 1000),
            vec![(a, Link::Connected)]
        );
    }

    #[test]
    fn a_battery_change_alone_says_nothing() {
        let mut log = BluetoothLog::new();
        let a_80 = accessory("a", "Cascos", Some(80));
        let a_60 = accessory("a", "Cascos", Some(60));
        assert!(log.observe(true, &[], 0).is_empty());
        assert_eq!(
            log.observe(true, std::slice::from_ref(&a_80), 10),
            vec![(a_80, Link::Connected)]
        );
        assert!(log.observe(true, &[a_60], 20).is_empty());
    }

    #[test]
    fn the_first_reading_and_device_changes_are_silent() {
        assert!(!volume_changed(None, false));
        assert!(!volume_changed(Some((50, false)), true));
        assert!(volume_changed(Some((100, false)), false));
    }
}
