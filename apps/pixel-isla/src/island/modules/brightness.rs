//! Monitor brightness HUD module (`ShowBrightnessHud`).
//!
//! Uses `BrightnessWatch` (WMI `WmiMonitorBrightnessEvent` on laptops and
//! on-demand off-thread DDC/CI reads on desktop monitors) with zero polling
//! timers and zero I2C calls on the UI thread.

use anyhow::Result;
use pixel_core::island::toast::PRIORITY_HUD;
use pixel_shell::brightness::{self, BrightnessWatch};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::WM_DISPLAYCHANGE,
};

use crate::{
    gfx::glyph,
    island::{
        ids::{KEY_BRIGHTNESS, MSG_BRIGHTNESS},
        module::{Cx, Effect, Icon, Module, Toast, ToastSize},
    },
};

const TOAST_MS: u32 = 1500;

pub struct Brightness {
    watch: Option<BrightnessWatch>,
    previous: Option<u8>,
    secondary: bool,
}

/// The middle of the screen the island's window is on, in pixels.
fn island_screen_point(hwnd: windows::Win32::Foundation::HWND) -> Option<(i32, i32)> {
    let mut rect = windows::Win32::Foundation::RECT::default();
    // SAFETY: Read-only query of the island's window.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect).ok()? };
    Some(((rect.left + rect.right) / 2, rect.top + 4))
}

impl Brightness {
    pub fn new() -> Self {
        Self {
            watch: None,
            previous: None,
            secondary: false,
        }
    }

    fn observe(&mut self, reading: Option<u8>, baseline: bool) -> Option<Toast> {
        let reading = reading?.min(100);
        let changed = !baseline && self.previous.is_some_and(|prev| prev != reading);
        self.previous = Some(reading);
        changed.then(|| toast_for(reading))
    }
}

impl Default for Brightness {
    fn default() -> Self {
        Self::new()
    }
}

pub fn toast_for(percent: u8) -> Toast {
    Toast {
        key: KEY_BRIGHTNESS,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Glyph(glyph::BRIGHTNESS),
        title: String::new(),
        body: String::new(),
        meter: Some(f32::from(percent.min(100)) / 100.0),
        indicator: None,
        open_tab: None,
        log: false,
    }
}

impl Module for Brightness {
    fn set_secondary(&mut self, secondary: bool) {
        self.secondary = secondary;
    }

    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        let hwnd = cx.shared.hwnd;
        if !hwnd.is_invalid() {
            // An island on an extra screen reports the brightness of its own screen.
            let at = self.secondary.then(|| island_screen_point(hwnd)).flatten();
            self.watch = BrightnessWatch::start_at(hwnd.0 as isize, MSG_BRIGHTNESS, at);
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_BRIGHTNESS {
            let level = (w.0.min(100)) as u8;
            let baseline = l.0 == brightness::LPARAM_BASELINE;
            if let Some(toast) = self.observe(Some(level), baseline) {
                cx.effects.push(Effect::Toast(toast));
            }
        } else if msg == WM_DISPLAYCHANGE
            && let Some(watch) = &self.watch
        {
            watch.request_refresh();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_baseline_is_silent_and_changes_emit_meter_hud() {
        let mut b = Brightness::new();
        assert!(b.observe(Some(60), true).is_none());
        assert!(b.observe(Some(60), false).is_none());
        let Some(toast) = b.observe(Some(75), false) else {
            panic!("expected brightness toast");
        };
        assert_eq!(toast.key, KEY_BRIGHTNESS);
        assert_eq!(toast.duration_ms, 1500);
        assert_eq!(toast.meter, Some(0.75));
        assert!(toast.title.is_empty());
        assert!(matches!(toast.icon, Icon::Glyph(g) if g == glyph::BRIGHTNESS));
    }

    #[test]
    fn explicit_baseline_flag_suppresses_toast_even_if_value_differs() {
        let mut b = Brightness::new();
        assert!(b.observe(Some(40), true).is_none());
        assert!(b.observe(Some(80), true).is_none());
        assert!(b.observe(Some(80), false).is_none());
        assert!(b.observe(Some(65), false).is_some());
    }
}
