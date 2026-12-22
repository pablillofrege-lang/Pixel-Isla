//! Volume HUD module for the island.

use anyhow::{Result, anyhow};
use pixel_core::island::{hud::volume_changed, toast::PRIORITY_HUD};
use pixel_shell::{
    flyout::FlyoutGuard,
    status::{AudioWatch, Volume as Reading},
};
use windows::Win32::Foundation::{LPARAM, WPARAM};

use crate::gfx::glyph;
use crate::island::{
    ids::{KEY_VOLUME, MSG_AUDIO},
    module::{Cx, Effect, Icon, Module, Toast, ToastSize},
};

const TOAST_MS: u32 = 1500;

/// Shows the volume or the muted state whenever the default output changes.
/// Only this module sends and receives `MSG_AUDIO`.
pub struct Volume {
    watch: Option<AudioWatch>,
    flyout: Option<FlyoutGuard>,
    /// Last reading as `(percent, muted)`; `None` until the baseline exists.
    previous: Option<(u8, bool)>,
}

impl Volume {
    pub fn new() -> Self {
        Self {
            watch: None,
            flyout: None,
            previous: None,
        }
    }

    /// Records `reading` and returns the toast it deserves, if any. The first
    /// reading and the ones that follow a device change are only a baseline.
    fn next(&mut self, reading: Option<Reading>, device_changed: bool) -> Option<Toast> {
        let Some(reading) = reading else {
            self.previous = None;
            return None;
        };
        let show = volume_changed(self.previous, device_changed);
        self.previous = Some((reading.percent, reading.muted));
        show.then(|| toast_for(reading))
    }
}

impl Default for Volume {
    fn default() -> Self {
        Self::new()
    }
}

/// The toast for one volume reading (speaker icon +
/// thick horizontal white bar, no percentage text; muted shows `MUTE` + empty bar).
fn toast_for(volume: Reading) -> Toast {
    let (icon, meter) = if volume.muted {
        (glyph::MUTE, 0.0)
    } else {
        let step = glyph::VOLUME
            .get(usize::from(volume.level))
            .copied()
            .unwrap_or(glyph::MUTE);
        (step, f32::from(volume.percent.min(100)) / 100.0)
    };
    Toast {
        key: KEY_VOLUME,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Glyph(icon),
        title: String::new(),
        body: String::new(),
        meter: Some(meter),
        indicator: None,
        open_tab: None,
        log: false,
    }
}

impl Module for Volume {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        let mut watch = AudioWatch::new(cx.shared.hwnd.0 as isize, MSG_AUDIO)
            .ok_or_else(|| anyhow!("No se pudo vigilar el volumen del dispositivo de salida"))?;
        // Baseline: what is playing now is not news.
        self.previous = watch.volume().map(|v| (v.percent, v.muted));
        watch.take_default_changed();
        self.watch = Some(watch);
        if cx.shared.config.hud.replace_volume_flyout {
            self.flyout = Some(FlyoutGuard::start());
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg != MSG_AUDIO {
            return Ok(());
        }
        let Some(watch) = self.watch.as_mut() else {
            return Ok(());
        };
        let device_changed = watch.take_default_changed();
        let reading = watch.volume();
        if let Some(toast) = self.next(reading, device_changed) {
            if let Some(guard) = &self.flyout {
                guard.suppress_for_volume_change();
            }
            cx.effects.push(Effect::Toast(toast));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(percent: u8, level: u8, muted: bool) -> Reading {
        Reading {
            muted,
            level,
            percent,
        }
    }

    #[test]
    fn a_volume_change_becomes_a_short_toast() {
        let toast = toast_for(reading(62, 2, false));
        assert_eq!(
            (toast.key, toast.priority, toast.duration_ms),
            (KEY_VOLUME, PRIORITY_HUD, 1500)
        );
        assert_eq!(
            (toast.title.as_str(), toast.meter, toast.log),
            ("", Some(0.62), false)
        );
        assert!(matches!(toast.icon, Icon::Glyph(g) if g == glyph::VOLUME[2]));
        assert!(matches!(toast.size, ToastSize::Hud));
        assert!(toast.open_tab.is_none() && toast.body.is_empty());
    }

    #[test]
    fn muting_shows_the_mute_glyph_and_empty_bar() {
        let toast = toast_for(reading(62, 2, true));
        assert_eq!(toast.title, "");
        assert_eq!(toast.meter, Some(0.0));
        assert!(matches!(toast.icon, Icon::Glyph(g) if g == glyph::MUTE));
    }

    #[test]
    fn an_out_of_range_level_still_has_a_glyph() {
        let toast = toast_for(reading(100, 9, false));
        assert!(matches!(toast.icon, Icon::Glyph(_)));
        assert_eq!(toast.meter, Some(1.0));
    }

    #[test]
    fn the_baseline_and_device_changes_say_nothing() {
        let mut volume = Volume::new();
        assert!(volume.next(Some(reading(40, 2, false)), false).is_none());
        assert!(volume.next(Some(reading(41, 2, false)), false).is_some());
        // A new default device carries its own volume: not a change.
        assert!(volume.next(Some(reading(90, 3, false)), true).is_none());
        assert!(volume.next(Some(reading(80, 3, false)), false).is_some());
        // Losing the device resets the baseline.
        assert!(volume.next(None, false).is_none());
        assert!(volume.next(Some(reading(50, 2, false)), false).is_none());
    }

    #[test]
    fn volume_toasts_share_one_key() {
        let mut volume = Volume::new();
        assert!(volume.next(Some(reading(0, 0, false)), false).is_none());
        let keys: Vec<u32> = (1..=50u8)
            .filter_map(|n| volume.next(Some(reading(n, 1, false)), false))
            .map(|toast| toast.key)
            .collect();
        assert_eq!(keys.len(), 50);
        assert!(keys.iter().all(|&key| key == KEY_VOLUME));
    }
}
