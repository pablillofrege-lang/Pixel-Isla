//! OBS Studio in the island: while it records or streams, the pill says REC or
//! LIVE with the time and the scene, and the hotkeys start and stop each.
//! Off by default; with the option off nothing is created and nothing connects.

use anyhow::Result;
use pixel_core::stream::obs::Label;
use windows::{
    UI::Color,
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
    },
};

use crate::{
    gfx::TextStyle,
    island::{
        face::{painted, white},
        ids::{MSG_OBS, TIMER_OBS},
        module::{Command, Cx, Effect, Module, Part, PillFace, Seen},
    },
    stream::{
        Notify,
        obs::{ObsClient, ObsSettings, Toggle},
    },
};

const RED: Color = Color {
    A: 255,
    R: 255,
    G: 69,
    B: 58,
};
const AMBER: Color = Color {
    A: 255,
    R: 255,
    G: 159,
    B: 10,
};
const WIDTH_DIP: f32 = 236.0;

pub struct Obs {
    client: Option<ObsClient>,
    hwnd: HWND,
    seen: Seen,
    timer_on: bool,
    /// What the pill showed last, without the time: a change means a redraw.
    shown: Option<(bool, bool, String)>,
    #[cfg(test)]
    preview: Option<Label>,
}

impl Obs {
    pub fn new() -> Self {
        Self {
            client: None,
            hwnd: HWND::default(),
            seen: Seen::default(),
            timer_on: false,
            shown: None,
            #[cfg(test)]
            preview: None,
        }
    }

    #[cfg(test)]
    pub fn set_preview_label(&mut self, label: Label) {
        self.preview = Some(label);
    }

    fn label(&self) -> Option<Label> {
        #[cfg(test)]
        if self.preview.is_some() {
            return self.preview.clone();
        }
        let client = self.client.as_ref()?;
        client.state().label(client.now_ms())
    }

    fn sync_timer(&mut self) {
        let want = self.seen.pill && self.label().is_some();
        if want == self.timer_on || self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: Island window on the UI thread.
        unsafe {
            if want {
                SetTimer(Some(self.hwnd), TIMER_OBS, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_OBS);
            }
        }
        self.timer_on = want;
    }
}

impl Default for Obs {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Obs {
    fn drop(&mut self) {
        if self.timer_on && !self.hwnd.is_invalid() {
            // SAFETY: Island window on the UI thread.
            let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_OBS) };
        }
    }
}

impl Module for Obs {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        let streaming = &cx.shared.config.streaming;
        if !streaming.obs_enabled || self.hwnd.is_invalid() {
            return Ok(());
        }
        if !crate::stream::obs::installed() {
            pixel_shell::log::line("OBS: no se encontró OBS Studio en este PC; se queda esperando");
        }
        self.client = ObsClient::start(
            ObsSettings {
                port: streaming.obs_port,
                password: streaming.obs_password.clone(),
                auto: streaming.obs_auto,
            },
            Notify {
                hwnd: self.hwnd.0 as isize,
                msg: MSG_OBS,
            },
        )
        .ok();
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        let fresh = match msg {
            MSG_OBS => true,
            WM_TIMER if w.0 == TIMER_OBS => self.seen.pill,
            _ => false,
        };
        if !fresh {
            return Ok(());
        }
        let now = self.label().map(|l| (l.live, l.paused, l.scene));
        if msg == WM_TIMER || now != self.shown {
            self.shown = now;
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        self.sync_timer();
        Ok(())
    }

    fn command(&mut self, command: Command, _cx: &mut Cx) -> Result<bool> {
        let toggle = match command {
            Command::ObsRecord => Toggle::Record,
            Command::ObsStream => Toggle::Stream,
            _ => return Ok(false),
        };
        match &self.client {
            Some(client) => {
                client.toggle(toggle);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        self.seen = seen;
        self.sync_timer();
        Ok(())
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        let Some(label) = self.label() else {
            return Ok(None);
        };
        let s = cx.shared.scale;
        let width = WIDTH_DIP * s;
        let visual = painted(&cx.shared.gfx, width, height, |canvas| {
            let middle = height * 0.5;
            let dot = 4.5 * s;
            let dot_x = 14.0 * s + dot;
            canvas.fill_circle(dot_x, middle, dot, if label.paused { AMBER } else { RED })?;
            let tag = if label.live { "LIVE" } else { "REC" };
            let bold = TextStyle {
                size: 12.0 * s,
                bold: true,
                mono: false,
                color: white(0.95),
            };
            let plain = TextStyle {
                size: 12.0 * s,
                bold: false,
                mono: false,
                color: white(0.7),
            };
            let mut x = dot_x + dot + 8.0 * s;
            let (tw, th) = canvas.measure(tag, bold, width)?;
            canvas.text(tag, bold, x, (height - th) * 0.5, tw + 2.0)?;
            x += tw + 8.0 * s;
            let mono = TextStyle { mono: true, ..bold };
            let (cw, ch) = canvas.measure(&label.time, mono, width)?;
            canvas.text(&label.time, mono, x, (height - ch) * 0.5, cw + 2.0)?;
            x += cw + 8.0 * s;
            if !label.scene.is_empty() {
                let room = (width - x - 14.0 * s).max(8.0);
                let (sw, sh) = canvas.measure(&label.scene, plain, room)?;
                canvas.text(
                    &label.scene,
                    plain,
                    x,
                    (height - sh) * 0.5,
                    sw.min(room) + 2.0,
                )?;
            }
            Ok(())
        })?;
        Ok(Some(PillFace {
            visual,
            width: WIDTH_DIP,
        }))
    }
}
