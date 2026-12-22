//! System battery status reader (`GetSystemPowerStatus`).

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryStatus {
    pub has_battery: bool,
    pub charging: bool,
    pub percent: u8,
    /// Estimated remaining seconds when discharging, if Windows reports one.
    pub life_secs: Option<u32>,
}

/// Reads the current Windows battery status. Desktop PCs without a battery
/// return `has_battery: false`.
#[must_use]
pub fn read_battery() -> BatteryStatus {
    let mut raw = SYSTEM_POWER_STATUS::default();
    // SAFETY: Standard Win32 query writing into a stack-allocated struct.
    if unsafe { GetSystemPowerStatus(&mut raw) }.is_err() {
        return BatteryStatus {
            has_battery: false,
            charging: true,
            percent: 100,
            life_secs: None,
        };
    }
    parse_raw(
        raw.ACLineStatus,
        raw.BatteryFlag,
        raw.BatteryLifePercent,
        raw.BatteryLifeTime,
    )
}

#[must_use]
pub fn parse_raw(ac_line: u8, battery_flag: u8, life_percent: u8, life_time: u32) -> BatteryStatus {
    // Flag 128 = no system battery; 255 = unknown status.
    let has_battery = battery_flag != 255 && (battery_flag & 128) == 0 && life_percent <= 100;
    let charging = ac_line == 1 || (battery_flag & 8) != 0;
    let life_secs = (life_time != u32::MAX && life_time > 0 && !charging).then_some(life_time);
    BatteryStatus {
        has_battery,
        charging,
        percent: life_percent.min(100),
        life_secs,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryEvent {
    PluggedIn { percent: u8 },
    Unplugged { percent: u8, life_secs: Option<u32> },
    LowBattery { percent: u8, life_secs: Option<u32> },
}

/// Pure state transition tracker for battery HUD alerts.
#[derive(Clone, Debug, Default)]
pub struct BatteryTracker {
    previous: Option<BatteryStatus>,
    low_notified: bool,
}

impl BatteryTracker {
    pub fn observe(&mut self, next: BatteryStatus) -> Option<BatteryEvent> {
        if !next.has_battery {
            self.previous = None;
            self.low_notified = false;
            return None;
        }
        let Some(prev) = self.previous.replace(next) else {
            self.low_notified = !next.charging && next.percent <= 20;
            return None;
        };
        if next.charging && !prev.charging {
            self.low_notified = false;
            return Some(BatteryEvent::PluggedIn {
                percent: next.percent,
            });
        }
        if !next.charging && prev.charging {
            self.low_notified = next.percent <= 20;
            return Some(BatteryEvent::Unplugged {
                percent: next.percent,
                life_secs: next.life_secs,
            });
        }
        if !next.charging && next.percent <= 20 && !self.low_notified {
            self.low_notified = true;
            return Some(BatteryEvent::LowBattery {
                percent: next.percent,
                life_secs: next.life_secs,
            });
        }
        if next.percent > 25 {
            self.low_notified = false;
        }
        None
    }
}

/// Formats estimated remaining seconds as `"2 h 15 min"` or `"42 min"`.
#[must_use]
pub fn format_remaining(secs: u32) -> String {
    let mins = secs / 60;
    let hours = mins / 60;
    let rem = mins % 60;
    if hours > 0 && rem > 0 {
        format!("{hours} h {rem} min")
    } else if hours > 0 {
        format!("{hours} h")
    } else {
        format!("{} min", mins.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_without_battery_is_silent() {
        let desktop = parse_raw(1, 128, 255, u32::MAX);
        assert!(!desktop.has_battery);
        let mut tracker = BatteryTracker::default();
        assert_eq!(tracker.observe(desktop), None);
    }

    #[test]
    fn charging_unplugging_and_low_battery_emit_expected_events() {
        let mut tracker = BatteryTracker::default();
        let on_bat_50 = parse_raw(0, 1, 50, 7200);
        assert_eq!(tracker.observe(on_bat_50), None); // baseline

        let charging_50 = parse_raw(1, 9, 50, u32::MAX);
        assert_eq!(
            tracker.observe(charging_50),
            Some(BatteryEvent::PluggedIn { percent: 50 })
        );

        let unplugged_48 = parse_raw(0, 1, 48, 5400);
        assert_eq!(
            tracker.observe(unplugged_48),
            Some(BatteryEvent::Unplugged {
                percent: 48,
                life_secs: Some(5400)
            })
        );

        let low_20 = parse_raw(0, 2, 20, 1800);
        assert_eq!(
            tracker.observe(low_20),
            Some(BatteryEvent::LowBattery {
                percent: 20,
                life_secs: Some(1800)
            })
        );
        // Does not repeat at 19%.
        assert_eq!(tracker.observe(parse_raw(0, 2, 19, 1700)), None);
        assert_eq!(format_remaining(5400), "1 h 30 min");
        assert_eq!(format_remaining(1800), "30 min");
    }
}
