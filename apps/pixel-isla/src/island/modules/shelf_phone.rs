//! «Enviar al teléfono» inside the Shelf tab: a button that opens the QR of a
//! page on the home network, shows it while it lasts and brings what the phone
//! sends (files to the Shelf, text to the clipboard). Nothing exists or listens
//! until the user presses the button; closing it, or 15 minutes, stops it (the
//! share closes its port at expiry and tells the island with `MSG_PHONE`).

use std::path::PathBuf;

use anyhow::Result;
use pixel_core::island::toast::PRIORITY_NOTICE;
use pixel_shell::{
    clipboard_io,
    phone_share::{self, PhoneShare, StartError},
};
use windows::UI::Color;

use crate::{
    gfx::{Canvas, TextStyle},
    island::{
        ids::{KEY_PHONE, MSG_PHONE},
        module::{Cx, Effect, Icon, Part, TabId, Toast, ToastSize},
        modules::{clipboard, shelf},
    },
    strings_h,
};

const TOAST_MS: u32 = 4000;

/// The share closes its own port at expiry and posts `MSG_PHONE`; no timer here.
#[derive(Default)]
pub struct Phone {
    share: Option<PhoneShare>,
}

/// Where the user saves what the phone sends: `Descargas\PixelIsla`.
fn save_dir() -> PathBuf {
    pixel_shell::downloads::downloads_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("PixelIsla")
}

impl Phone {
    /// A page open on the loopback address, for previews only.
    #[cfg(test)]
    pub fn for_preview(share: PhoneShare) -> Self {
        Self { share: Some(share) }
    }

    pub fn active(&self) -> bool {
        self.share.is_some()
    }

    /// Opens the page (or closes it if it is open).
    pub fn toggle(&mut self, cx: &mut Cx) {
        if self.share.is_some() {
            self.stop(cx);
            return;
        }
        let page = strings_h::text().phone_page;
        match PhoneShare::start(
            cx.shared.hwnd.0 as isize,
            MSG_PHONE,
            save_dir(),
            cx.shared.config.shelf.phone_clipboard,
            page,
        ) {
            Ok(share) => {
                self.share = Some(share);
                self.refresh(cx);
            }
            Err(error) => {
                let t = strings_h::text();
                let body = match error {
                    StartError::NoHomeNetwork | StartError::Bind => t.phone_no_network,
                    StartError::PublicNetwork => t.phone_public_network,
                };
                cx.effects
                    .push(Effect::Toast(toast(t.phone_button, body.into())));
            }
        }
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
    }

    pub fn stop(&mut self, cx: &mut Cx) {
        // Dropping the share closes the port and ends its threads.
        self.share = None;
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
    }

    /// Gives the page the current Shelf files and the last texts of the clipboard.
    pub fn refresh(&self, cx: &Cx) {
        let Some(share) = &self.share else {
            return;
        };
        share.set_files(
            cx.shared
                .shelf
                .all_paths()
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        );
        let texts = cx
            .shared
            .clipboard
            .entries()
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    pixel_core::island::clipboard::ClipKind::Text
                        | pixel_core::island::clipboard::ClipKind::Link
                )
            })
            .take(5)
            .map(|e| e.text.clone())
            .collect();
        share.set_texts(texts);
    }

    /// The phone sent something, or the time ran out.
    pub fn on_message(&mut self, cx: &mut Cx) -> Result<()> {
        let Some(share) = &self.share else {
            return Ok(());
        };
        if share.expired() {
            self.stop(cx);
            return Ok(());
        }
        let received = share.take_received();
        let t = strings_h::text();
        if !received.files.is_empty() {
            let paths: Vec<String> = received
                .files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            shelf::add_paths(&paths, cx);
            cx.effects.push(Effect::Toast(toast(
                t.phone_got_files,
                format!("{}", received.files.len()),
            )));
        }
        for text in received.texts {
            if let Ok(seq) =
                clipboard_io::write_text_to_clipboard(Some(cx.shared.hwnd.0 as isize), &text)
            {
                clipboard::suppress_sequence(seq);
            }
            cx.effects.push(Effect::Toast(toast(
                t.phone_got_text,
                text.chars().take(60).collect(),
            )));
        }
        self.refresh(cx);
        cx.effects
            .push(Effect::Invalidate(Part::Card(TabId::Shelf)));
        Ok(())
    }

    /// The QR panel that replaces the shelf's body: returns the close button.
    pub fn paint(
        &self,
        k: &Canvas<'_>,
        (x, y, w, h): (f32, f32, f32, f32),
        s: f32,
    ) -> Result<Option<(f32, f32, f32, f32)>> {
        let Some(share) = &self.share else {
            return Ok(None);
        };
        let t = strings_h::text();
        let white = |a: u8| crate::gfx::ui_text_alpha(a);
        let side = h.min(w * 0.45);
        let url = share.url();
        k.fill_rounded(
            x,
            y,
            side,
            side,
            12.0 * s,
            Color {
                A: 255,
                R: 255,
                G: 255,
                B: 255,
            },
        )?;
        if let Some((n, modules)) = phone_share::qr_modules(&url) {
            let quiet = 10.0 * s;
            let cell = ((side - 2.0 * quiet) / n as f32).max(1.0);
            let ink = Color {
                A: 255,
                R: 12,
                G: 12,
                B: 14,
            };
            for (i, dark) in modules.iter().enumerate() {
                if *dark {
                    k.fill_rounded(
                        x + quiet + (i % n) as f32 * cell,
                        y + quiet + (i / n) as f32 * cell,
                        cell + 0.4,
                        cell + 0.4,
                        0.0,
                        ink,
                    )?;
                }
            }
        }
        let tx = x + side + 18.0 * s;
        let tw = (w - side - 18.0 * s).max(60.0);
        let style = |size: f32, bold: bool, alpha: u8, mono: bool| TextStyle {
            size: size * s,
            bold,
            mono,
            color: white(alpha),
        };
        k.text(
            t.phone_scan,
            style(14.0, true, 240, false),
            tx,
            y + 4.0 * s,
            tw,
        )?;
        k.text(
            t.phone_same_wifi,
            style(11.5, false, 150, false),
            tx,
            y + 26.0 * s,
            tw,
        )?;
        k.text(&url, style(9.5, false, 130, true), tx, y + 52.0 * s, tw)?;
        k.text(
            t.phone_expires,
            style(10.5, false, 120, false),
            tx,
            y + 70.0 * s,
            tw,
        )?;
        let button = (tx, y + h - 28.0 * s, 96.0 * s, 26.0 * s);
        k.fill_rounded(button.0, button.1, button.2, button.3, 14.0 * s, white(30))?;
        k.text(
            t.phone_close,
            style(12.0, true, 230, false),
            button.0 + 22.0 * s,
            button.1 + 5.0 * s,
            80.0 * s,
        )?;
        Ok(Some(button))
    }
}

fn toast(title: &str, body: String) -> Toast {
    Toast {
        key: KEY_PHONE,
        priority: PRIORITY_NOTICE,
        duration_ms: TOAST_MS,
        size: ToastSize::Notice,
        icon: Icon::Glyph('\u{E8EA}'),
        title: title.to_owned(),
        body,
        meter: None,
        indicator: None,
        open_tab: Some(TabId::Shelf),
        log: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_runs_until_the_button_is_pressed() {
        let phone = Phone::default();
        assert!(!phone.active());
    }
}
