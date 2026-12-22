//! Sensor privacy indicator module (`ShowPrivacyIndicator`: mic/camera in use).
//!
//! Backed by `PrivacyWatch` (`RegNotifyChangeKeyValue` on a worker thread) so
//! idle CPU usage is 0 ms with no periodic timers.

use anyhow::Result;
use pixel_shell::privacy::{PrivacyState, PrivacyWatch};
use windows::Win32::Foundation::{LPARAM, WPARAM};

use crate::island::{
    face,
    ids::MSG_PRIVACY,
    module::{Cx, Effect, Module, Part, PillFace},
};

pub struct Privacy {
    watch: Option<PrivacyWatch>,
    state: PrivacyState,
}

impl Privacy {
    pub fn new() -> Self {
        Self {
            watch: None,
            state: PrivacyState::default(),
        }
    }

    fn update(&mut self, next: PrivacyState) -> bool {
        if next != self.state {
            self.state = next;
            true
        } else {
            false
        }
    }
}

impl Default for Privacy {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Privacy {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        let hwnd = cx.shared.hwnd;
        if hwnd.is_invalid() {
            return Ok(());
        }
        if let Some(watch) = PrivacyWatch::start_ignoring(
            hwnd.0 as isize,
            MSG_PRIVACY,
            cx.shared.config.ignore_sensor_apps.clone(),
        ) {
            self.state = watch.state();
            self.watch = Some(watch);
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_PRIVACY
            && let Some(watch) = &self.watch
            && self.update(watch.state())
        {
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        Ok(())
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        if !self.state.active() {
            return Ok(None);
        }
        let (is_camera, app) = if let Some(app) = &self.state.camera_app {
            (true, app.as_str())
        } else if let Some(app) = &self.state.mic_app {
            (false, app.as_str())
        } else {
            return Ok(None);
        };
        face::privacy_pill(&cx.shared.gfx, is_camera, app, height, cx.shared.scale).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_module_invalidates_only_on_sensor_change() {
        let mut p = Privacy::new();
        assert!(!p.update(PrivacyState::default()));
        let mic = PrivacyState {
            mic_app: Some("Discord".into()),
            camera_app: None,
        };
        assert!(p.update(mic.clone()));
        assert!(!p.update(mic));
        assert!(p.update(PrivacyState::default()));
    }
}
