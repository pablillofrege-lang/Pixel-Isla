//! Warns when a photo, video or design app comes to the front while the night
//! light is on (it spoils colours). It reads the foreground app only when the
//! foreground changes (the island's own cover message) and the night light
//! with one registry read; nothing runs otherwise.

use anyhow::Result;
use pixel_core::island::{
    toast::PRIORITY_NOTICE,
    tools::{NightLightGuard, is_color_app},
};
use pixel_shell::{cover, quick_controls};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::GetForegroundWindow,
};

use crate::island::{
    ids::{KEY_NIGHT_LIGHT, MSG_COVER},
    module::{Cx, Effect, Icon, Module, TabId, Toast, ToastSize},
};

const TOAST_MS: u32 = 6_000;

pub struct NightLight {
    guard: NightLightGuard,
}

impl NightLight {
    pub fn new() -> Self {
        Self {
            guard: NightLightGuard::default(),
        }
    }
}

impl Default for NightLight {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for NightLight {
    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg != MSG_COVER {
            return Ok(());
        }
        // SAFETY: Read-only query of the foreground window.
        let hwnd = unsafe { GetForegroundWindow() }.0 as isize;
        let process = cover::foreground_process_name(hwnd);
        // The registry is read only for a colour app.
        let colour_app = process.as_deref().is_some_and(is_color_app);
        let night_on = colour_app && quick_controls::read_night_light_enabled().unwrap_or(false);
        if self.guard.check(
            cx.shared.config.tools.night_light_warning,
            night_on,
            process.as_deref(),
        ) {
            let t = crate::strings_h::text();
            let app = process
                .as_deref()
                .map(|p| p.trim_end_matches(".exe").trim_end_matches(".EXE"))
                .unwrap_or_default();
            cx.effects.push(Effect::Toast(Toast {
                key: KEY_NIGHT_LIGHT,
                priority: PRIORITY_NOTICE,
                duration_ms: TOAST_MS,
                size: ToastSize::Notice,
                icon: Icon::Glyph('\u{E708}'),
                title: t.night_title.into(),
                body: t.night_body.replace("{app}", app),
                meter: None,
                indicator: None,
                open_tab: Some(TabId::Controls),
                log: false,
            }));
        }
        Ok(())
    }
}
