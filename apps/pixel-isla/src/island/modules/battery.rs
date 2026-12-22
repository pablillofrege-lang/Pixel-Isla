//! Battery charging / unplugged / low-battery HUD module (`ShowBatteryHud`).

use anyhow::Result;
use pixel_core::island::toast::PRIORITY_HUD;
use pixel_shell::battery::{self, BatteryEvent, BatteryTracker, format_remaining};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PBT_APMPOWERSTATUSCHANGE, WM_POWERBROADCAST},
};

use crate::{
    gfx::glyph,
    island::{
        ids::KEY_BATTERY,
        module::{Cx, Effect, Icon, Module, Toast, ToastSize},
    },
    strings::{self, Strings},
};

const TOAST_MS: u32 = 2500;

pub struct Battery {
    tracker: BatteryTracker,
}

impl Battery {
    pub fn new() -> Self {
        Self {
            tracker: BatteryTracker::default(),
        }
    }
}

impl Default for Battery {
    fn default() -> Self {
        Self::new()
    }
}

pub fn toast_for(event: BatteryEvent, show_estimate: bool, text: &Strings) -> Toast {
    let (icon, title, body) = match event {
        BatteryEvent::PluggedIn { percent } => (
            glyph::BATTERY_CHARGE,
            format!("{} · {percent} %", text.island_battery_charging),
            String::new(),
        ),
        BatteryEvent::Unplugged { percent, life_secs } => (
            glyph::BATTERY,
            format!("{} · {percent} %", text.island_battery_unplugged),
            if show_estimate {
                life_secs.map(format_remaining).unwrap_or_default()
            } else {
                String::new()
            },
        ),
        BatteryEvent::LowBattery { percent, life_secs } => (
            glyph::BATTERY,
            format!("{} · {percent} %", text.island_battery_low),
            if show_estimate {
                life_secs.map(format_remaining).unwrap_or_default()
            } else {
                String::new()
            },
        ),
    };
    Toast {
        key: KEY_BATTERY,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Glyph(icon),
        title,
        body,
        meter: None,
        indicator: None,
        open_tab: None,
        log: false,
    }
}

impl Module for Battery {
    fn start(&mut self, _cx: &mut Cx) -> Result<()> {
        let _ = self.tracker.observe(battery::read_battery());
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == WM_POWERBROADCAST
            && w.0 == PBT_APMPOWERSTATUSCHANGE as usize
            && let Some(event) = self.tracker.observe(battery::read_battery())
        {
            let toast = toast_for(
                event,
                cx.shared.config.hud.battery_estimate,
                strings::text(),
            );
            cx.effects.push(Effect::Toast(toast));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pixel_config::Language;

    use super::*;
    use crate::strings::text_in;

    #[test]
    fn battery_toasts_include_estimate_only_when_enabled() {
        let es = text_in(Language::Es);
        let with_est = toast_for(
            BatteryEvent::Unplugged {
                percent: 78,
                life_secs: Some(7500),
            },
            true,
            es,
        );
        assert_eq!(with_est.title, "Batería · 78 %");
        assert_eq!(with_est.body, "2 h 5 min");

        let without_est = toast_for(
            BatteryEvent::Unplugged {
                percent: 78,
                life_secs: Some(7500),
            },
            false,
            es,
        );
        assert!(without_est.body.is_empty());

        let charging = toast_for(BatteryEvent::PluggedIn { percent: 45 }, true, es);
        assert_eq!(charging.title, "Cargando · 45 %");
        assert!(matches!(charging.icon, Icon::Glyph(g) if g == glyph::BATTERY_CHARGE));
    }
}
