//! Microphone mute HUD (`ShowMicHud`) and global mic switch (`Ctrl+Alt+M`).

use anyhow::Result;
use pixel_core::island::toast::PRIORITY_HUD;
use pixel_shell::mic::MicWatch;
use windows::Win32::Foundation::{LPARAM, WPARAM};

use crate::{
    gfx::glyph,
    island::{
        ids::{KEY_MIC, MSG_MIC},
        module::{Command, Cx, Effect, Icon, Indicator, Module, Toast, ToastSize},
    },
    strings::{self, Strings},
};

const TOAST_MS: u32 = 1600;

pub struct Mic {
    watch: Option<MicWatch>,
    previous: Option<bool>,
}

impl Mic {
    pub fn new() -> Self {
        Self {
            watch: None,
            previous: None,
        }
    }

    fn observe(
        &mut self,
        muted: Option<bool>,
        device_changed: bool,
        text: &Strings,
    ) -> Option<Toast> {
        let Some(muted) = muted else {
            self.previous = None;
            return None;
        };
        let show = !device_changed && self.previous.is_some_and(|prev| prev != muted);
        self.previous = Some(muted);
        show.then(|| toast_for(muted, text))
    }
}

impl Default for Mic {
    fn default() -> Self {
        Self::new()
    }
}

pub fn toast_for(muted: bool, text: &Strings) -> Toast {
    let (icon, title, indicator) = if muted {
        (glyph::MIC_OFF, text.island_mic_muted, Indicator::Ring)
    } else {
        (glyph::MICROPHONE, text.island_mic_unmuted, Indicator::Dot)
    };
    Toast {
        key: KEY_MIC,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Glyph(icon),
        title: title.to_owned(),
        body: String::new(),
        meter: None,
        indicator: Some(indicator),
        open_tab: None,
        log: false,
    }
}

impl Module for Mic {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        if let Some(mut watch) = MicWatch::new(cx.shared.hwnd.0 as isize, MSG_MIC) {
            self.previous = watch.muted();
            watch.take_device_changed();
            self.watch = Some(watch);
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg != MSG_MIC {
            return Ok(());
        }
        let Some(watch) = self.watch.as_mut() else {
            return Ok(());
        };
        let device_changed = watch.take_device_changed();
        let muted = watch.muted();
        if let Some(toast) = self.observe(muted, device_changed, strings::text()) {
            cx.effects.push(Effect::Toast(toast));
        }
        Ok(())
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        let Command::SyncMicMuted(muted) = command else {
            return Ok(false);
        };
        self.previous = Some(muted);
        cx.effects
            .push(Effect::Toast(toast_for(muted, strings::text())));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use pixel_config::Language;

    use super::*;
    use crate::strings::text_in;

    #[test]
    fn mic_mute_and_unmute_toasts_use_expected_spanish_text_and_indicators() {
        let es = text_in(Language::Es);
        let muted = toast_for(true, es);
        assert_eq!(muted.title, "Micrófono silenciado");
        assert_eq!(muted.indicator, Some(Indicator::Ring));
        assert!(matches!(muted.icon, Icon::Glyph(g) if g == glyph::MIC_OFF));

        let live = toast_for(false, es);
        assert_eq!(live.title, "Micrófono activado");
        assert_eq!(live.indicator, Some(Indicator::Dot));
        assert!(matches!(live.icon, Icon::Glyph(g) if g == glyph::MICROPHONE));
    }

    #[test]
    fn device_changes_and_baseline_do_not_spam_toasts() {
        let es = text_in(Language::Es);
        let mut mic = Mic::new();
        assert!(mic.observe(Some(false), false, es).is_none());
        assert!(mic.observe(Some(false), false, es).is_none());
        assert!(mic.observe(Some(true), false, es).is_some());
        assert!(mic.observe(Some(false), true, es).is_none());
        assert!(mic.observe(Some(true), false, es).is_some());
    }
}
