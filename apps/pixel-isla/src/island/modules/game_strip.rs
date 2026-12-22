//! Game Strip (Superposición gamer) module: thin metrics bar in the pill
//! (FPS, frametime, CPU, GPU, RAM, network, clock). 0 ms CPU when disabled/hidden.

use anyhow::Result;
use pixel_config::GameStripBackground;
use pixel_core::island::game_strip::{GameStripSnapshot, build_cells, strip_width_dip};
use pixel_shell::{
    gpu, monitor,
    present_trace::{PresentTrace, StartError},
    system,
};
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
        face::painted,
        ids::TIMER_GAME_STRIP,
        module::{Cx, Effect, Module, Part, PillFace, Seen},
    },
};

fn ink() -> Color {
    crate::gfx::ui_text()
}

fn gray() -> Color {
    crate::gfx::ui_secondary()
}

pub struct GameStrip {
    hwnd: HWND,
    sampler: monitor::Sampler,
    snapshot: GameStripSnapshot,
    seen: Seen,
    /// The frame-rate trace; only exists while the strip is on screen and shows FPS.
    trace: Option<PresentTrace>,
    /// Windows refused the trace for lack of rights; asking again changes nothing until the next show.
    trace_denied: bool,
}

impl GameStrip {
    pub fn new() -> Self {
        Self {
            hwnd: HWND::default(),
            sampler: monitor::Sampler::default(),
            snapshot: GameStripSnapshot::default(),
            seen: Seen::default(),
            trace: None,
            trace_denied: false,
        }
    }

    #[cfg(test)]
    pub fn set_preview_snapshot(&mut self, snap: GameStripSnapshot) {
        self.snapshot = snap;
    }

    /// Opens or closes the frame-rate trace to match what the strip shows.
    fn sync_trace(&mut self, wanted: bool) {
        if !wanted {
            self.trace = None;
            self.trace_denied = false;
            self.snapshot.fps = None;
            self.snapshot.frametime_ms = None;
            return;
        }
        if self.trace.is_none() && !self.trace_denied {
            match PresentTrace::start() {
                Ok(trace) => self.trace = Some(trace),
                Err(StartError::AccessDenied) => {
                    self.trace_denied = true;
                    pixel_shell::log::line(
                        "FPS: Windows pide ser administrador o estar en «Performance Log Users»; se muestra «–»",
                    );
                }
                Err(StartError::Other(code)) => {
                    self.trace_denied = true;
                    pixel_shell::log::line(&format!("FPS: no se pudo abrir la sesión ({code})"));
                }
            }
        }
    }

    fn sample_now(&mut self, games: &pixel_config::IslandGames) {
        self.sync_trace(games.show_fps || games.show_frametime);
        let rate = self.trace.as_ref().and_then(PresentTrace::rate);
        self.snapshot.fps = rate.map(|r| r.fps);
        self.snapshot.frametime_ms = rate.map(|r| r.frametime_ms);
        self.snapshot.gpu_temp_c = if games.show_gpu {
            gpu::temperature()
        } else {
            None
        };
        let s = self.sampler.sample();
        self.snapshot.cpu_percent = s.cpu.unwrap_or(0);
        self.snapshot.gpu_percent = s.gpu;
        self.snapshot.ram_percent = s.memory.unwrap_or(0);
        self.snapshot.down_bps = s.down.unwrap_or(0);
        self.snapshot.up_bps = s.up.unwrap_or(0);
        self.snapshot.clock = system::time_text(false);
    }

    fn is_active(shared: &crate::island::module::Shared) -> bool {
        let games = &shared.config.games;
        games.gamer_overlay
            && (games.everywhere || shared.cover == pixel_core::island::Cover::Fullscreen)
    }

    fn sync_timer(&self, active: bool) {
        if self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: Island window on UI thread.
        unsafe {
            if active && self.seen.pill {
                SetTimer(Some(self.hwnd), TIMER_GAME_STRIP, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_GAME_STRIP);
            }
        }
    }
}

impl Default for GameStrip {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for GameStrip {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            // SAFETY: Island window on UI thread.
            let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_GAME_STRIP) };
        }
    }
}

impl Module for GameStrip {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == WM_TIMER && w.0 == TIMER_GAME_STRIP && self.seen.pill {
            let games = cx.shared.config.games.clone();
            self.sample_now(&games);
            cx.effects.push(Effect::Invalidate(Part::Pill));
        }
        Ok(())
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        self.seen = seen;
        let active = Self::is_active(cx.shared);
        if seen.pill && active {
            let games = cx.shared.config.games.clone();
            self.sample_now(&games);
        } else {
            self.sync_trace(false);
        }
        self.sync_timer(active);
        Ok(())
    }

    fn pill(&mut self, height: f32, cx: &mut Cx) -> Result<Option<PillFace>> {
        if !Self::is_active(cx.shared) {
            return Ok(None);
        }
        let games = &cx.shared.config.games;
        if self.snapshot.clock.is_empty() {
            let games = games.clone();
            self.sample_now(&games);
        }
        let cells = build_cells(
            games,
            &self.snapshot,
            cx.shared.config.widgets.network_in_bits,
            cx.shared.config.widgets.stats_fahrenheit,
        );
        let width_dip = strip_width_dip(&cells);
        if width_dip <= 0.0 {
            return Ok(None);
        }
        let scale = cx.shared.scale;
        let w = width_dip * scale;
        let accent = crate::gfx::ui_accent_color();
        let bg_mode = games.background;
        let visual = painted(&cx.shared.gfx, w, height, |c| {
            if bg_mode == GameStripBackground::Glass {
                c.fill_rounded(
                    0.0,
                    0.0,
                    w,
                    height,
                    height * 0.5,
                    crate::gfx::ui_text_alpha(64),
                )?;
            }
            let lbl_style = TextStyle {
                size: 10.5 * scale,
                bold: false,
                mono: true,
                color: gray(),
            };
            let val_style = TextStyle {
                size: 10.5 * scale,
                bold: true,
                mono: true,
                color: ink(),
            };
            let mut x = 14.0 * scale;
            let gap = 12.0 * scale;
            for cell in &cells {
                if !cell.label.is_empty() {
                    let (lw, lh) = c.measure(&cell.label, lbl_style, w)?;
                    c.text(&cell.label, lbl_style, x, (height - lh) * 0.5, lw + 2.0)?;
                    x += lw + 4.0 * scale;
                }
                let (vw, vh) = c.measure(&cell.value, val_style, w)?;
                c.text(&cell.value, val_style, x, (height - vh) * 0.5, vw + 2.0)?;
                x += vw;
                if let Some(frac) = cell.bar {
                    let bx = x + 4.0 * scale;
                    let bw = 18.0 * scale;
                    let bh = 3.5 * scale;
                    let by = (height - bh) * 0.5;
                    c.fill_rounded(bx, by, bw, bh, bh * 0.5, crate::gfx::ui_text_alpha(55))?;
                    c.fill_rounded(
                        bx,
                        by,
                        (bw * frac.clamp(0.0, 1.0)).max(2.0),
                        bh,
                        bh * 0.5,
                        accent,
                    )?;
                    x = bx + bw;
                }
                x += gap;
            }
            Ok(())
        })?;
        Ok(Some(PillFace {
            visual,
            width: width_dip,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{gfx::Gfx, island::module::Shared};
    use pixel_config::IslandConfig;
    use pixel_core::island::{
        agents::AgentStore, clipboard::ClipboardStore, history::History, shelf::ShelfStore,
        tiles::TileStore,
    };
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions,
    };

    #[test]
    fn game_strip_renders_pill_when_enabled() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut cfg = IslandConfig::default();
        cfg.games.gamer_overlay = true;
        cfg.games.everywhere = true;
        cfg.games.show_bars = true;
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
        let mut strip = GameStrip::new();
        strip.set_preview_snapshot(GameStripSnapshot {
            fps: Some(144),
            frametime_ms: Some(6.9),
            cpu_percent: 12,
            gpu_percent: Some(46),
            gpu_temp_c: Some(52.0),
            ram_percent: 51,
            down_bps: 125_000,
            up_bps: 4_200,
            clock: "14:32".into(),
        });
        let face = strip.pill(36.0 * 1.25, &mut cx)?;
        assert!(face.is_some());
        Ok(())
    }
}
