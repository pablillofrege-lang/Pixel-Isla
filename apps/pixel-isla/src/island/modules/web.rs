//! Pinned Web sites tab for the island: three tiles per row with each site's own logo
//! (cached favicons, the same ones the bottom bar uses) and a dashed «Añadir un sitio» tile.

use std::sync::Arc;

use anyhow::Result;
use pixel_shell::icons::IconImage;
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::Foundation::{LPARAM, WPARAM},
};

use crate::{
    bar::webs::{MSG_WEB_ICON_READY, WebIconCache, open_web_url},
    gfx::TextStyle,
    island::{
        face::painted,
        module::{Cx, Effect, Module, Part, Pointer, Seen, Shared, TabId, TabInfo},
    },
};

pub const CONTENT_HEIGHT: f32 = 152.0;
const GLYPH: char = '\u{E774}';
const MARGIN: f32 = 18.0;
const GAP: f32 = 8.0;
const TILE_H: f32 = 44.0;
const TOP: f32 = 10.0;
const COLUMNS: usize = 3;
/// Pins past this many are not drawn: three rows of tiles are the most the card can hold.
const MAX_PINS: usize = 8;
const FOOT_H: f32 = 28.0;

fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 || !clean.is_ascii() {
        return None;
    }
    Some((
        u8::from_str_radix(&clean[0..2], 16).ok()?,
        u8::from_str_radix(&clean[2..4], 16).ok()?,
        u8::from_str_radix(&clean[4..6], 16).ok()?,
    ))
}

/// The tile takes a soft tint of the site's colour, over whatever the surface is.
fn tint(hex: &str, alpha: u8) -> Color {
    let (r, g, b) = parse_hex_rgb(hex).unwrap_or((90, 94, 105));
    Color {
        A: alpha,
        R: r,
        G: g,
        B: b,
    }
}

fn short_domain(url: &str) -> &str {
    let url = url.trim();
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_start_matches("www.")
        .split('/')
        .next()
        .unwrap_or(url)
}

/// First letter of the name, for a site that has no logo yet.
fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".into(), |c| c.to_uppercase().collect())
}

/// How many tiles are drawn: the pins (up to `MAX_PINS`) and the «add» tile after them.
fn pin_count(shared: &Shared) -> usize {
    shared.config.web.pins.len().min(MAX_PINS)
}

fn rows_for(pins: usize) -> usize {
    (pins + 1).div_ceil(COLUMNS)
}

/// Height of the card: the usual one, or taller when the tiles need three rows.
fn content_height(pins: usize) -> f32 {
    let rows = rows_for(pins) as f32;
    (TOP + rows * (TILE_H + GAP) + FOOT_H).max(CONTENT_HEIGHT)
}

/// (x, y, width, height) of tile `index`; the «add» tile is the one right after the last pin.
fn tile_rect(index: usize, width: f32, scale: f32) -> (f32, f32, f32, f32) {
    let m = MARGIN * scale;
    let g = GAP * scale;
    let tw = ((width - 2.0 * m - g * (COLUMNS as f32 - 1.0)) / COLUMNS as f32).max(1.0);
    let th = TILE_H * scale;
    let col = (index % COLUMNS) as f32;
    let row = (index / COLUMNS) as f32;
    (m + col * (tw + g), TOP * scale + row * (th + g), tw, th)
}

pub struct WebSites {
    last_width: f32,
    last_scale: f32,
    icons: Option<WebIconCache>,
    card_seen: bool,
    #[cfg(test)]
    preview_logos: Vec<(String, Arc<IconImage>)>,
}

impl WebSites {
    pub fn new() -> Self {
        Self {
            last_width: 400.0,
            last_scale: 1.0,
            icons: None,
            card_seen: false,
            #[cfg(test)]
            preview_logos: Vec::new(),
        }
    }

    /// Flat-colour stand-ins for the logos, so a preview can show the layout without network.
    #[cfg(test)]
    pub fn set_preview_logos(&mut self, logos: &[(&str, [u8; 3])]) {
        self.preview_logos = logos
            .iter()
            .map(|(url, [r, g, b])| {
                let bgra = [*b, *g, *r, 255].repeat(16 * 16);
                (
                    (*url).to_owned(),
                    Arc::new(IconImage {
                        width: 16,
                        height: 16,
                        bgra,
                    }),
                )
            })
            .collect();
    }

    /// The logo of a pin when it is already known. A missing one is fetched once in the
    /// background (never in tests) and the card is repainted when it arrives.
    fn logo(&mut self, url: &str) -> Option<Arc<IconImage>> {
        #[cfg(test)]
        {
            self.preview_logos
                .iter()
                .find(|(known, _)| known == url)
                .map(|(_, icon)| Arc::clone(icon))
        }
        #[cfg(not(test))]
        {
            self.icons.as_mut()?.get_or_fetch(url)
        }
    }
}

/// Where the drawer hangs: the centre of the island and the bottom of its pill, in screen pixels.
fn drawer_anchor(shared: &Shared) -> Option<(i32, i32)> {
    if shared.hwnd.is_invalid() {
        return None;
    }
    let mut rect = windows::Win32::Foundation::RECT::default();
    // SAFETY: Read-only query of the island's own window.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(shared.hwnd, &mut rect) }
        .ok()?;
    let pill_bottom = (shared.config.top_gap as f32
        + pixel_core::island::geometry::NOTCH_PILL_HEIGHT)
        * shared.scale;
    Some((
        (rect.left + rect.right) / 2,
        rect.top + pill_bottom.round() as i32,
    ))
}

impl Default for WebSites {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for WebSites {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        // Extensions of the drawer (store links download once, and only if added).
        crate::web_extensions::apply(
            &cx.shared.config.web.extension_folders,
            &cx.shared.config.web.extensions,
        );
        self.icons = Some(WebIconCache::new(cx.shared.hwnd));
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_WEB_ICON_READY
            && self.icons.as_mut().is_some_and(WebIconCache::poll)
            && self.card_seen
        {
            cx.effects.push(Effect::Invalidate(Part::Card(TabId::Web)));
        }
        Ok(())
    }

    fn seen(&mut self, seen: Seen, _cx: &mut Cx) -> Result<()> {
        self.card_seen = seen.card;
        Ok(())
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        shared.config.web.enabled.then_some(TabInfo {
            id: TabId::Web,
            glyph: GLYPH,
            height: content_height(pin_count(shared)),
        })
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        self.last_width = width;
        self.last_scale = cx.shared.scale;
        let scale = cx.shared.scale;
        let pins: Vec<_> = cx
            .shared
            .config
            .web
            .pins
            .iter()
            .take(MAX_PINS)
            .cloned()
            .collect();
        let logos: Vec<Option<Arc<IconImage>>> = pins.iter().map(|p| self.logo(&p.url)).collect();
        let visual = painted(&cx.shared.gfx, width, height, |c| {
            let name_style = TextStyle {
                size: 12.0 * scale,
                bold: true,
                mono: false,
                color: crate::gfx::ui_text(),
            };
            let url_style = TextStyle {
                size: 10.0 * scale,
                bold: false,
                mono: false,
                color: crate::gfx::ui_secondary(),
            };
            let logo_d = 28.0 * scale;
            for (i, pin) in pins.iter().enumerate() {
                let (x, y, w, h) = tile_rect(i, width, scale);
                c.fill_rounded(x, y, w, h, 14.0 * scale, tint(&pin.color, 120))?;
                c.stroke_rounded(
                    x + 0.5,
                    y + 0.5,
                    w - 1.0,
                    h - 1.0,
                    14.0 * scale,
                    1.0,
                    crate::gfx::ui_tile_border(),
                )?;
                let lx = x + 9.0 * scale;
                let ly = y + (h - logo_d) * 0.5;
                if let Some(icon) = &logos[i] {
                    c.fill_circle(
                        lx + logo_d * 0.5,
                        ly + logo_d * 0.5,
                        logo_d * 0.5,
                        crate::gfx::ui_text_alpha(235),
                    )?;
                    let inner = logo_d * 0.62;
                    c.image(
                        icon,
                        lx + (logo_d - inner) * 0.5,
                        ly + (logo_d - inner) * 0.5,
                        inner,
                        inner,
                        3.0 * scale,
                    )?;
                } else {
                    c.fill_circle(
                        lx + logo_d * 0.5,
                        ly + logo_d * 0.5,
                        logo_d * 0.5,
                        crate::gfx::ui_tile_bg(),
                    )?;
                    let letter = initial(&pin.name);
                    let style = TextStyle {
                        size: 13.0 * scale,
                        bold: true,
                        mono: false,
                        color: crate::gfx::ui_text(),
                    };
                    let (lw, lh) = c.measure(&letter, style, logo_d)?;
                    c.text(
                        &letter,
                        style,
                        lx + (logo_d - lw) * 0.5,
                        ly + (logo_d - lh) * 0.5,
                        logo_d,
                    )?;
                }
                let tx = lx + logo_d + 8.0 * scale;
                let tw = (x + w - tx - 8.0 * scale).max(1.0);
                c.text(&pin.name, name_style, tx, y + 7.0 * scale, tw)?;
                c.text(short_domain(&pin.url), url_style, tx, y + 23.0 * scale, tw)?;
            }
            // Dashed «add» tile, right after the last pin.
            let (x, y, w, h) = tile_rect(pins.len(), width, scale);
            c.stroke_rounded_dashed(
                x + 0.5,
                y + 0.5,
                w - 1.0,
                h - 1.0,
                14.0 * scale,
                1.0,
                crate::gfx::ui_text_alpha(95),
            )?;
            let add_style = TextStyle {
                size: 11.5 * scale,
                bold: true,
                mono: false,
                color: crate::gfx::ui_text(),
            };
            let td = crate::strings::tanda_d();
            let label = td.web_add_site;
            let (aw, ah) = c.measure(label, add_style, w - 36.0 * scale)?;
            let plus_w = 16.0 * scale;
            let start = x + (w - aw - plus_w) * 0.5;
            c.glyph(
                '\u{E710}',
                11.0 * scale,
                crate::gfx::ui_secondary(),
                start + 5.0 * scale,
                y + h * 0.5,
            )?;
            c.text(
                label,
                add_style,
                start + plus_w,
                y + (h - ah) * 0.5,
                aw + 2.0,
            )?;
            let foot = td.web_add_site_hint;
            let foot_style = TextStyle {
                size: 10.0 * scale,
                bold: false,
                mono: false,
                color: crate::gfx::ui_secondary_alpha(170),
            };
            c.text(
                foot,
                foot_style,
                MARGIN * scale,
                height - 22.0 * scale,
                width - 2.0 * MARGIN * scale,
            )?;
            Ok(())
        })?;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        let Pointer::Down { x, y } = event else {
            return Ok(false);
        };
        let count = pin_count(cx.shared);
        for (i, pin) in cx.shared.config.web.pins.iter().take(MAX_PINS).enumerate() {
            let (tx, ty, tw, th) = tile_rect(i, self.last_width, self.last_scale);
            if (tx..=tx + tw).contains(&x) && (ty..=ty + th).contains(&y) {
                // The site opens in the drawer under the pill (WebView2); without that runtime,
                // or outside a real window, in the default browser. Only http(s) addresses.
                match drawer_anchor(cx.shared) {
                    Some((x, bottom)) => crate::web_drawer::open(&pin.url, x, bottom),
                    None => {
                        open_web_url(&pin.url);
                    }
                }
                return Ok(true);
            }
        }
        let (tx, ty, tw, th) = tile_rect(count, self.last_width, self.last_scale);
        if (tx..=tx + tw).contains(&x) && (ty..=ty + th).contains(&y) {
            // The pins are edited in Ajustes, under Isla › Web.
            super::launcher::open_settings_app();
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::Gfx;
    use pixel_config::IslandConfig;
    use pixel_core::island::{
        agents::AgentStore, clipboard::ClipboardStore, history::History, shelf::ShelfStore,
        tiles::TileStore,
    };
    use windows::Win32::{
        Foundation::HWND,
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    };

    #[test]
    fn web_tab_renders_pinned_sites() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut cfg = IslandConfig::default();
        cfg.web.enabled = true;
        let mut shared = Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new()?,
            config: cfg,
            scale: 1.25,
            cover: Default::default(),
            history: History::new(),
            shelf: ShelfStore::default(),
            clipboard: ClipboardStore::default(),
            agents: AgentStore::default(),
            tiles: TileStore::default(),
            timer: None,
        };
        let mut effects = Vec::new();
        let mut cx = Cx {
            shared: &mut shared,
            effects: &mut effects,
        };
        let mut web = WebSites::new();
        assert!(web.tab(cx.shared).is_some());
        assert!(
            web.render(400.0 * 1.25, CONTENT_HEIGHT * 1.25, &mut cx)?
                .is_some()
        );
        Ok(())
    }
}
