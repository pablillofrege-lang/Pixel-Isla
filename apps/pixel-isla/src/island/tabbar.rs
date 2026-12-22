//! Card tab bar renderer.

use anyhow::Result;
use pixel_core::island::geometry::{CARD_WIDTH, Metrics, tab_bar};
use windows::UI::Composition::ContainerVisual;

use super::{face, module::TabInfo};
use crate::gfx::{Gfx, line_icons};

// DIP at 100 % size.
const GLYPH: f32 = 14.0;
/// The outline icons fill less of their square than the ones of the font.
const OUTLINE: f32 = 15.4;
const DOT: f32 = 3.2;
/// Centre of the dot, from the centre of its glyph.
const DOT_DROP: f32 = 11.6;
const SEPARATOR: f32 = 12.0;

const SETTINGS_GLYPH: char = '\u{E713}';
/// Share of white of every glyph but the active one.
const IDLE: f32 = 0.55;
const FAINT: f32 = 0.20;

/// The tab bar, `CARD_WIDTH` × `TAB_BAR_HEIGHT` at scale. An `active` out of
/// range highlights nothing.
pub fn render(
    gfx: &Gfx,
    tabs: &[TabInfo],
    active: usize,
    metrics: Metrics,
) -> Result<ContainerVisual> {
    let s = metrics.card_scale();
    let bar = tab_bar(tabs.len(), metrics);
    face::painted(gfx, CARD_WIDTH * s, bar.height, |canvas| {
        for (index, (tab, &(x, y))) in tabs.iter().zip(&bar.tabs).enumerate() {
            let is_active = index == active;
            let ink = face::white(if is_active { 1.0 } else { IDLE });
            let size = match tab.glyph {
                line_icons::CLIPBOARD | line_icons::SLIDERS | line_icons::SIX_DOTS => OUTLINE,
                _ => GLYPH,
            };
            canvas.glyph(tab.glyph, size * s, ink, x, y)?;
            if is_active {
                let dot = DOT * s;
                let (left, top) = (x - dot * 0.5, y + DOT_DROP * s - dot * 0.5);
                canvas.fill_rounded(left, top, dot, dot, 0.0, ink)?;
            }
        }
        // Without tabs the gear is alone in the middle.
        if !tabs.is_empty() {
            let (width, height) = (s.round().max(1.0), (SEPARATOR * s).round());
            let left = (bar.separator_x - width * 0.5).round();
            let top = ((bar.height - height) * 0.5).round();
            canvas.fill_rounded(left, top, width, height, 0.0, face::white(FAINT))?;
        }
        let (x, y) = bar.settings;
        canvas.glyph(SETTINGS_GLYPH, GLYPH * s, face::white(IDLE), x, y)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::island::module::TabId;
    use pixel_core::island::{Shape, geometry::TAB_BAR_HEIGHT};
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    #[test]
    fn the_tab_bar_draws() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let metrics = Metrics {
            shape: Shape::Notch,
            dpi: 1.5,
            zoom: 1.06,
            top_gap: 6.0,
            roundness: 1.0,
            open_zoom: 1.0,
        };
        let tab = |id, glyph| TabInfo {
            id,
            glyph,
            height: 139.0,
        };
        let tabs = [
            tab(TabId::Music, '\u{E8D6}'),
            tab(TabId::Notifications, '\u{EA8F}'),
            tab(TabId::Limits, '\u{E9D9}'),
        ];
        for (tabs, active) in [(&tabs[..], 1), (&tabs[..1], 0), (&[], 0), (&tabs[..], 9)] {
            let size = render(&gfx, tabs, active, metrics)?.Size()?;
            let scale = metrics.scale();
            assert_eq!(
                (size.X, size.Y),
                (CARD_WIDTH * scale, TAB_BAR_HEIGHT * scale)
            );
        }
        Ok(())
    }
}
