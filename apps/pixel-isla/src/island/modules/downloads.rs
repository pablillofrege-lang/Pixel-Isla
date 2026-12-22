//! Browser downloads live activity pill and completion notice (`ShowDownloadActivity`).

use anyhow::Result;
use pixel_config::Language;
use pixel_core::island::toast::PRIORITY_NOTICE;
use pixel_shell::downloads::{ActiveDownload, CompletedDownload, DownloadWatch};
use windows::Win32::Foundation::{LPARAM, WPARAM};

use crate::{
    gfx::glyph,
    island::{
        face,
        ids::{KEY_DOWNLOAD, MSG_DOWNLOADS},
        module::{Cx, Effect, Icon, Module, Part, PillFace, TabId, Toast, ToastSize},
        modules::screenshot,
    },
    strings::{self, Strings},
};

const DONE_TOAST_MS: u32 = 4000;

pub struct Downloads {
    watch: Option<DownloadWatch>,
    active: Option<ActiveDownload>,
}

impl Downloads {
    pub fn new() -> Self {
        Self {
            watch: None,
            active: None,
        }
    }
}

impl Default for Downloads {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub fn format_bytes(bytes: u64, language: Language) -> String {
    screenshot::format_bytes_localized(bytes, language)
}

pub fn completed_toast(done: &CompletedDownload, text: &Strings, language: Language) -> Toast {
    Toast {
        key: KEY_DOWNLOAD,
        priority: PRIORITY_NOTICE,
        duration_ms: DONE_TOAST_MS,
        size: ToastSize::Notice,
        icon: Icon::Glyph(glyph::DOWNLOAD),
        title: text.island_download_done.to_owned(),
        body: format!("{} · {}", done.name, format_bytes(done.bytes, language)),
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Notifications),
        log: true,
    }
}

impl Module for Downloads {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        if !cx.shared.hwnd.is_invalid() {
            self.watch = DownloadWatch::start(cx.shared.hwnd.0 as isize, MSG_DOWNLOADS);
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg != MSG_DOWNLOADS {
            return Ok(());
        }
        let Some(watch) = &self.watch else {
            return Ok(());
        };
        let snap = watch.take_snapshot();
        if snap.active != self.active {
            self.active = snap.active;
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        if let Some(done) = snap.completed {
            cx.effects.push(Effect::Toast(completed_toast(
                &done,
                strings::text(),
                strings::language(),
            )));
        }
        Ok(())
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        let Some(active) = &self.active else {
            return Ok(None);
        };
        let label = format!(
            "{} · {}",
            strings::text().island_downloading,
            format_bytes(active.bytes, strings::language())
        );
        face::activity_pill(
            &cx.shared.gfx,
            glyph::DOWNLOAD,
            &label,
            height,
            cx.shared.scale,
        )
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use pixel_config::Language;

    use super::*;
    use crate::strings::text_in;

    #[test]
    fn completed_download_formats_notice() {
        let done = CompletedDownload {
            name: "setup.exe".into(),
            bytes: 12_582_912,
        };
        let toast_es = completed_toast(&done, text_in(Language::Es), Language::Es);
        assert_eq!(toast_es.title, "Descarga completada");
        assert_eq!(toast_es.body, "setup.exe · 12,0 MB");
        assert!(toast_es.log);
        assert!(matches!(toast_es.size, ToastSize::Notice));

        let toast_en = completed_toast(&done, text_in(Language::En), Language::En);
        assert_eq!(toast_en.body, "setup.exe · 12.0 MB");
    }
}
