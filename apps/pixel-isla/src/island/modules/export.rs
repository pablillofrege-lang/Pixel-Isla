//! Export pill: a file that grows in one of the render folders of the editor
//! (Tools → Export folders) shows its size, speed and time in the island, and a
//! notice says when it is done. The folders wake the module (directory change
//! notifications); a one-second timer runs only while an export may still end.

use std::{path::PathBuf, time::Instant};

use anyhow::Result;
use pixel_core::island::{
    export::{self, ExportTracker, Finished},
    toast::PRIORITY_NOTICE,
};
use pixel_shell::export_watch::ExportWatch;
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
};

use crate::{
    gfx::glyph,
    island::{
        face,
        ids::{KEY_EXPORT, MSG_EXPORT, TIMER_EXPORT},
        module::{Cx, Effect, Icon, Module, Part, PillFace, TabId, Toast, ToastSize},
        modules::screenshot,
    },
    strings,
};

const DONE_TOAST_MS: u32 = 5000;

pub struct Export {
    watch: Option<ExportWatch>,
    tracker: ExportTracker,
    started: Instant,
    active: Option<export::Active>,
    timer_on: bool,
    hwnd: windows::Win32::Foundation::HWND,
}

impl Export {
    pub fn new() -> Self {
        Self {
            watch: None,
            tracker: ExportTracker::default(),
            started: Instant::now(),
            active: None,
            timer_on: false,
            hwnd: windows::Win32::Foundation::HWND::default(),
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn arm(&mut self) {
        if self.hwnd.is_invalid() {
            return;
        }
        let want = self.tracker.pending();
        if want != self.timer_on {
            self.timer_on = want;
            // SAFETY: Island window on the UI thread.
            unsafe {
                if want {
                    SetTimer(Some(self.hwnd), TIMER_EXPORT, 1000, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), TIMER_EXPORT);
                }
            }
        }
    }

    fn update(&mut self, cx: &mut Cx) {
        let Some(watch) = &self.watch else {
            return;
        };
        let now = self.now_ms();
        let update = self.tracker.observe(now, &watch.files());
        if update.active != self.active {
            self.active = update.active;
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        for done in &update.finished {
            cx.effects.push(Effect::Toast(done_toast(done)));
        }
        self.arm();
    }
}

#[cfg(test)]
impl Export {
    fn pill_is_empty(&self) -> bool {
        self.active.is_none()
    }
}

impl Default for Export {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        if self.timer_on && !self.hwnd.is_invalid() {
            // SAFETY: Island window on the UI thread.
            let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_EXPORT) };
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn done_toast(done: &Finished) -> Toast {
    Toast {
        key: KEY_EXPORT,
        priority: PRIORITY_NOTICE,
        duration_ms: DONE_TOAST_MS,
        size: ToastSize::Notice,
        icon: Icon::Glyph(glyph::DOWNLOAD),
        title: crate::strings_h::text().export_done.to_owned(),
        body: format!(
            "{} · {} · {}",
            file_name(&done.name),
            screenshot::format_bytes_localized(done.bytes, strings::language()),
            export::clock(done.elapsed_ms)
        ),
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Notifications),
        log: true,
    }
}

/// `Exportando · 1,2 GB · 85 MB/s · 0:42`
fn pill_label(active: &export::Active) -> String {
    let language = strings::language();
    let mut label = format!(
        "{} · {}",
        crate::strings_h::text().exporting,
        screenshot::format_bytes_localized(active.bytes, language)
    );
    if active.bytes_per_sec > 0 {
        label.push_str(&format!(
            " · {}/s",
            screenshot::format_bytes_localized(active.bytes_per_sec, language)
        ));
    }
    label.push_str(&format!(" · {}", export::clock(active.elapsed_ms)));
    label
}

impl Module for Export {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        if self.hwnd.is_invalid() {
            return Ok(());
        }
        let folders: Vec<PathBuf> = export::folders(&cx.shared.config.tools.export_folders)
            .into_iter()
            .map(PathBuf::from)
            .collect();
        self.watch = ExportWatch::start(self.hwnd.0 as isize, MSG_EXPORT, folders);
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_EXPORT || (msg == WM_TIMER && w.0 == TIMER_EXPORT) {
            self.update(cx);
        }
        Ok(())
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        let Some(active) = &self.active else {
            return Ok(None);
        };
        face::activity_pill(
            &cx.shared.gfx,
            glyph::DOWNLOAD,
            &pill_label(active),
            height,
            cx.shared.scale,
        )
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_says_size_speed_and_time() {
        crate::strings::set_language(pixel_config::Language::Es);
        let label = pill_label(&export::Active {
            name: "C:\\r\\a.mp4".into(),
            bytes: 1_288_490_189,
            bytes_per_sec: 89_128_960,
            elapsed_ms: 42_000,
        });
        assert_eq!(label, "Exportando · 1,2 GB · 85,0 MB/s · 0:42");
        assert_eq!(file_name("C:\\r\\a.mp4"), "a.mp4");
    }

    #[test]
    fn nothing_is_watched_without_folders_that_exist() {
        let e = Export::new();
        assert!(e.watch.is_none() && !e.tracker.pending());
        assert!(e.pill_is_empty());
    }
}
