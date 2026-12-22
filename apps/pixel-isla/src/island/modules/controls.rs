//! Quick Controls tab (`ControlsPanel`):
//! - Vertical Brightness (DDC/CI) & Volume sliders on the left.
//! - 3×2 tiles: Wi-Fi (› subpanel), Bluetooth (› subpanel), Night Light (› strength
//!   subpanel), Focus Assist, Mute, Audio Output (selector subpanel).
//! - Long-press (>= 450 ms) or clicking `›` opens the corresponding subpanel.
//! - Bottom Power Mode segmented row: Battery / Balanced / Performance.
//!
//! Uses `ControlsBackend` so unit tests and previews run against `MockControlsBackend`
//! without ever mutating real Wi-Fi, Bluetooth, Night Light, audio, or power state.

use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::Result;
use pixel_config::PowerRowMode;
use pixel_core::island::controls::{ControlsBackend, ControlsState, ControlsSubpanel, PowerMode};
use pixel_shell::{
    brightness,
    quick_controls::{self, WindowsControlsBackend},
};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Graphics::Direct2D::{Common::D2D_RECT_F, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE},
        UI::WindowsAndMessaging::PostMessageW,
    },
};

use crate::{
    gfx::{Canvas, TextStyle},
    island::{
        face::painted,
        ids::MSG_CONTROLS,
        module::{Command, Cx, Effect, Module, Part, Pointer, Seen, Shared, TabId, TabInfo},
    },
    strings,
};

const GLYPH: char = crate::gfx::line_icons::SLIDERS;
pub const CONTENT_HEIGHT: f32 = 175.0;
const MARGIN: f32 = 16.0;
const SLIDER_W: f32 = 56.0;
const SLIDER_GAP: f32 = 8.0;
const SLIDER_H: f32 = 120.0;
const TILE_GAP: f32 = 8.0;
const TILE_H: f32 = 56.0;
const POWER_H: f32 = 32.0;
const fn opaque(r: u8, g: u8, b: u8) -> Color {
    Color {
        A: 255,
        R: r,
        G: g,
        B: b,
    }
}

const ON_BG: Color = opaque(25, 48, 72);
const OFF_BG: Color = opaque(28, 28, 29);
const OFF_CIRCLE: Color = opaque(51, 51, 52);
const ROW_BG: Color = opaque(26, 26, 27);
const LONG_PRESS_MS: u64 = 450;
const BRIGHTNESS_COALESCE_MS: u64 = 150;

type BrightnessQueue = (Option<u8>, bool, bool);

struct BrightnessWorker {
    state: Arc<(Mutex<BrightnessQueue>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl BrightnessWorker {
    fn spawn() -> Option<Self> {
        // Tuple: (pending_percent, flush_now, shutdown)
        let state = Arc::new((Mutex::new((None, false, false)), Condvar::new()));
        let bg = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("pixel-brightness".into())
            .spawn(move || {
                let (lock, cv) = &*bg;
                loop {
                    let target = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        while guard.0.is_none() && !guard.2 {
                            let Ok(g) = cv.wait(guard) else {
                                return;
                            };
                            guard = g;
                        }
                        if guard.2 {
                            break;
                        }
                        if !guard.1 {
                            // Coalesce rapid drags for up to 150 ms unless flushed on pointer release.
                            let Ok((g, _)) = cv
                                .wait_timeout(guard, Duration::from_millis(BRIGHTNESS_COALESCE_MS))
                            else {
                                return;
                            };
                            guard = g;
                        }
                        if guard.2 {
                            break;
                        }
                        guard.1 = false;
                        guard.0.take()
                    };
                    if let Some(pct) = target {
                        let _ = brightness::set_primary_percent(pct);
                    }
                }
            })
            .ok()?;
        Some(Self {
            state,
            handle: Some(handle),
        })
    }

    fn queue(&self, pct: u8, flush: bool) {
        let (lock, cv) = &*self.state;
        if let Ok(mut guard) = lock.lock() {
            guard.0 = Some(pct);
            if flush {
                guard.1 = true;
            }
            cv.notify_one();
        }
    }
}

impl Drop for BrightnessWorker {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut guard) = lock.lock() {
            guard.2 = true;
            cv.notify_one();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragTarget {
    Brightness,
    Volume,
    NightStrength,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileAction {
    Wifi,
    Bluetooth,
    NightLight,
    Focus,
    Mute,
    Sound,
}

pub struct QuickControls {
    backend: Box<dyn ControlsBackend>,
    is_live: bool,
    state: ControlsState,
    subpanel: ControlsSubpanel,
    dragging: Option<DragTarget>,
    pressed_tile: Option<(TileAction, Rect, Instant)>,
    brightness_worker: Option<BrightnessWorker>,
    pending_snapshot: Arc<Mutex<Option<ControlsState>>>,
    snapshot_inflight: Arc<AtomicBool>,
    brightness_rect: Option<Rect>,
    volume_rect: Option<Rect>,
    night_slider_rect: Option<Rect>,
    tile_rects: Vec<(TileAction, Rect, Option<Rect>)>,
    power_rects: Vec<(PowerMode, Rect)>,
    subpanel_done_rect: Option<Rect>,
    subpanel_settings_rect: Option<Rect>,
    audio_device_rects: Vec<(String, Rect)>,
}

impl QuickControls {
    pub fn new() -> Self {
        let mut ctrl = Self::with_backend(Box::new(WindowsControlsBackend::new()));
        ctrl.is_live = true;
        ctrl
    }

    pub fn with_backend(backend: Box<dyn ControlsBackend>) -> Self {
        Self {
            backend,
            is_live: false,
            state: ControlsState::default(),
            subpanel: ControlsSubpanel::None,
            dragging: None,
            pressed_tile: None,
            brightness_worker: None,
            pending_snapshot: Arc::new(Mutex::new(None)),
            snapshot_inflight: Arc::new(AtomicBool::new(false)),
            brightness_rect: None,
            volume_rect: None,
            night_slider_rect: None,
            tile_rects: Vec::new(),
            power_rects: Vec::new(),
            subpanel_done_rect: None,
            subpanel_settings_rect: None,
            audio_device_rects: Vec::new(),
        }
    }

    pub fn refresh(&mut self) {
        self.state = self.backend.snapshot();
    }

    fn refresh_async(&mut self, hwnd: HWND, use_plans: bool) {
        if !self.is_live || hwnd.is_invalid() {
            self.refresh();
            return;
        }
        if self.snapshot_inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        let slot = Arc::clone(&self.pending_snapshot);
        let inflight = Arc::clone(&self.snapshot_inflight);
        let hwnd_raw = hwnd.0 as isize;
        let _ = thread::Builder::new()
            .name("pixel-controls-snap".into())
            .spawn(move || {
                let snap = quick_controls::take_live_snapshot(use_plans);
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(snap);
                }
                inflight.store(false, Ordering::Release);
                // SAFETY: Posting our app message to the island window handle.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut _)),
                        MSG_CONTROLS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
    }

    #[cfg(test)]
    pub fn set_subpanel(&mut self, subpanel: ControlsSubpanel) {
        self.subpanel = subpanel;
    }

    #[cfg(test)]
    pub fn state(&self) -> &ControlsState {
        &self.state
    }

    fn apply_vertical_slider(&mut self, target: DragTarget, y: f32, rect: Rect) {
        let ratio = (1.0 - ((y - rect.y) / rect.h.max(1.0))).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as u8;
        match target {
            DragTarget::Brightness => {
                if self.is_live {
                    if self.state.brightness.is_some() {
                        self.state.brightness = Some(pct);
                        if self.brightness_worker.is_none() {
                            self.brightness_worker = BrightnessWorker::spawn();
                        }
                        if let Some(ref w) = self.brightness_worker {
                            w.queue(pct, false);
                        }
                    }
                } else if let Some(actual) = self.backend.set_brightness(pct) {
                    self.state.brightness = Some(actual);
                }
            }
            DragTarget::Volume => {
                let actual = self.backend.set_volume(pct);
                self.state.volume = actual;
                if actual > 0 {
                    self.state.muted = false;
                }
            }
            DragTarget::NightStrength => {}
        }
    }

    fn apply_horizontal_night_slider(&mut self, x: f32, rect: Rect) {
        let ratio = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as u8;
        self.state.night_light_strength = self.backend.set_night_light_strength(pct);
    }

    fn subpanel_for_tile(tile: TileAction) -> Option<ControlsSubpanel> {
        match tile {
            TileAction::Wifi => Some(ControlsSubpanel::Wifi),
            TileAction::Bluetooth => Some(ControlsSubpanel::Bluetooth),
            TileAction::NightLight => Some(ControlsSubpanel::NightLight),
            TileAction::Sound => Some(ControlsSubpanel::AudioOutput),
            TileAction::Focus | TileAction::Mute => None,
        }
    }

    fn toggle_tile(&mut self, tile: TileAction) {
        match tile {
            TileAction::Wifi => {
                self.state.wifi_on = self.backend.set_wifi(!self.state.wifi_on);
            }
            TileAction::Bluetooth => {
                self.state.bluetooth_on = self.backend.set_bluetooth(!self.state.bluetooth_on);
            }
            TileAction::NightLight => {
                self.state.night_light_on =
                    self.backend.set_night_light(!self.state.night_light_on);
            }
            TileAction::Focus => {
                self.state.focus_assist_on =
                    self.backend.set_focus_assist(!self.state.focus_assist_on);
            }
            TileAction::Mute => {
                self.state.muted = self.backend.set_muted(!self.state.muted);
            }
            TileAction::Sound => {
                self.subpanel = ControlsSubpanel::AudioOutput;
            }
        }
    }
}

impl Default for QuickControls {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for QuickControls {
    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        shared.config.controls.enabled.then_some(TabInfo {
            id: TabId::Controls,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        if seen.card {
            let use_plans = cx.shared.config.controls.power_row == PowerRowMode::Plans;
            self.refresh_async(cx.shared.hwnd, use_plans);
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Controls)));
        } else {
            self.subpanel = ControlsSubpanel::None;
            self.dragging = None;
            self.pressed_tile = None;
        }
        Ok(())
    }

    fn message(&mut self, msg: u32, _w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        if msg == MSG_CONTROLS
            && let Ok(mut guard) = self.pending_snapshot.lock()
            && let Some(snap) = guard.take()
        {
            self.state = snap;
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Controls)));
        }
        Ok(())
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        if command == Command::CycleAudioOutput {
            if let Some(name) = self.backend.cycle_audio_output() {
                self.state.output_name = name;
                self.state = self.backend.snapshot();
                cx.effects
                    .push(Effect::Invalidate(Part::Card(TabId::Controls)));
            }
            return Ok(true);
        }
        if command == Command::CyclePowerMode {
            let next = self.state.power_mode.next();
            self.state.power_mode =
                if self.is_live && cx.shared.config.controls.power_row == PowerRowMode::Plans {
                    quick_controls::apply_power_plan(next)
                } else {
                    self.backend.set_power_mode(next)
                };
            cx.effects
                .push(Effect::Invalidate(Part::Card(TabId::Controls)));
            return Ok(true);
        }
        Ok(false)
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        let (width, height) = (width.max(1.0), height.max(1.0));
        let s = cx.shared.scale.max(0.01);
        let t = strings::tanda_d();

        self.tile_rects.clear();
        self.power_rects.clear();
        self.audio_device_rects.clear();
        self.subpanel_done_rect = None;
        self.subpanel_settings_rect = None;
        self.night_slider_rect = None;

        let state = self.state.clone();
        let subpanel = self.subpanel;
        let power_row_mode = cx.shared.config.controls.power_row;

        let bright_rect = Rect {
            x: MARGIN * s,
            y: 0.0,
            w: SLIDER_W * s,
            h: SLIDER_H * s,
        };
        let vol_rect = Rect {
            x: bright_rect.x + bright_rect.w + SLIDER_GAP * s,
            y: 0.0,
            w: SLIDER_W * s,
            h: SLIDER_H * s,
        };
        self.brightness_rect = Some(bright_rect);
        self.volume_rect = Some(vol_rect);

        let right_x = vol_rect.x + vol_rect.w + SLIDER_GAP * s;
        let right_w = (width - right_x - MARGIN * s).max(80.0);

        let mut tile_rects = Vec::new();
        let mut power_rects = Vec::new();
        let mut done_rect = None;
        let mut settings_rect = None;
        let mut night_rect = None;
        let mut audio_rects = Vec::new();

        let visual = painted(&cx.shared.gfx, width, height, |k| {
            // Left: Brightness vertical slider.
            paint_vertical_slider(
                k,
                bright_rect,
                state.brightness,
                state
                    .brightness
                    .map_or_else(|| t.ctrl_na.to_owned(), |v| format!("{v}%")),
                '\u{E706}',
                false,
                s,
            )?;

            // Left: Volume vertical slider.
            let vol_label = if state.muted {
                t.ctrl_muted.to_owned()
            } else {
                format!("{}%", state.volume)
            };
            paint_vertical_slider(
                k,
                vol_rect,
                if state.muted {
                    Some(0)
                } else {
                    Some(state.volume)
                },
                vol_label,
                if state.muted { '\u{E74F}' } else { '\u{E767}' },
                state.muted,
                s,
            )?;

            // Right: either 3×2 grid or active subpanel.
            if subpanel == ControlsSubpanel::None {
                let tile_w = (right_w - 2.0 * TILE_GAP * s) / 3.0;
                let tile_h = TILE_H * s;
                let tiles: [(TileAction, char, &str, String, Color, Color, bool); 6] = [
                    (
                        TileAction::Wifi,
                        '\u{E701}',
                        t.ctrl_wifi,
                        if state.wifi_on {
                            t.ctrl_on.to_owned()
                        } else {
                            t.ctrl_off.to_owned()
                        },
                        if state.wifi_on { ON_BG } else { OFF_BG },
                        if state.wifi_on {
                            Color {
                                A: 255,
                                R: 10,
                                G: 132,
                                B: 255,
                            }
                        } else {
                            OFF_CIRCLE
                        },
                        true,
                    ),
                    (
                        TileAction::Bluetooth,
                        '\u{E702}',
                        t.ctrl_bluetooth,
                        if state.bluetooth_on {
                            t.ctrl_on.to_owned()
                        } else {
                            t.ctrl_off.to_owned()
                        },
                        if state.bluetooth_on { ON_BG } else { OFF_BG },
                        if state.bluetooth_on {
                            Color {
                                A: 255,
                                R: 10,
                                G: 132,
                                B: 255,
                            }
                        } else {
                            OFF_CIRCLE
                        },
                        true,
                    ),
                    (
                        TileAction::NightLight,
                        crate::gfx::line_icons::MOON,
                        t.ctrl_night_light,
                        if state.night_light_on {
                            t.ctrl_on.to_owned()
                        } else {
                            t.ctrl_off.to_owned()
                        },
                        if state.night_light_on {
                            Color {
                                A: 255,
                                R: 82,
                                G: 56,
                                B: 20,
                            }
                        } else {
                            OFF_BG
                        },
                        if state.night_light_on {
                            Color {
                                A: 255,
                                R: 255,
                                G: 159,
                                B: 10,
                            }
                        } else {
                            OFF_CIRCLE
                        },
                        true,
                    ),
                    (
                        TileAction::Focus,
                        '\u{E7ED}',
                        t.ctrl_focus,
                        if state.focus_assist_on {
                            t.ctrl_on.to_owned()
                        } else {
                            "Ajustes".to_owned()
                        },
                        if state.focus_assist_on {
                            Color {
                                A: 255,
                                R: 62,
                                G: 38,
                                B: 92,
                            }
                        } else {
                            OFF_BG
                        },
                        if state.focus_assist_on {
                            Color {
                                A: 255,
                                R: 175,
                                G: 82,
                                B: 222,
                            }
                        } else {
                            OFF_CIRCLE
                        },
                        false,
                    ),
                    (
                        TileAction::Mute,
                        if state.muted { '\u{E74F}' } else { '\u{E767}' },
                        t.ctrl_mute,
                        if state.muted {
                            t.ctrl_muted.to_owned()
                        } else {
                            t.ctrl_sound_on.to_owned()
                        },
                        if state.muted {
                            Color {
                                A: 255,
                                R: 92,
                                G: 36,
                                B: 36,
                            }
                        } else {
                            OFF_BG
                        },
                        if state.muted {
                            Color {
                                A: 255,
                                R: 255,
                                G: 69,
                                B: 58,
                            }
                        } else {
                            OFF_CIRCLE
                        },
                        false,
                    ),
                    (
                        TileAction::Sound,
                        '\u{E7F6}',
                        t.ctrl_sound,
                        state.output_name.clone(),
                        OFF_BG,
                        OFF_CIRCLE,
                        false,
                    ),
                ];
                for (i, (action, glyph, title, sub, bg, circle, has_chevron)) in
                    tiles.iter().enumerate()
                {
                    let col = i % 3;
                    let row = i / 3;
                    let tx = right_x + col as f32 * (tile_w + TILE_GAP * s);
                    let ty = row as f32 * (tile_h + TILE_GAP * s);
                    let r = Rect {
                        x: tx,
                        y: ty,
                        w: tile_w,
                        h: tile_h,
                    };
                    let chev = paint_tile(k, r, *glyph, title, sub, *bg, *circle, *has_chevron, s)?;
                    tile_rects.push((*action, r, chev));
                }
            } else {
                let area = Rect {
                    x: right_x,
                    y: 0.0,
                    w: right_w,
                    h: SLIDER_H * s,
                };
                let (d_r, s_r, n_r, a_rs) = paint_subpanel(k, area, subpanel, &state, t, s)?;
                done_rect = Some(d_r);
                settings_rect = Some(s_r);
                night_rect = n_r;
                audio_rects = a_rs;
            }

            // Bottom Power Mode segmented bar (hidden inside subpanels).
            if subpanel == ControlsSubpanel::None {
                let py = (SLIDER_H + SLIDER_GAP) * s;
                let pw = width - 2.0 * MARGIN * s;
                let ph = POWER_H * s;
                k.fill_rounded(MARGIN * s, py, pw, ph, 13.0 * s, ROW_BG)?;
                let modes = if power_row_mode == PowerRowMode::Plans {
                    [
                        (PowerMode::Battery, "Ahorro"),
                        (PowerMode::Balanced, t.ctrl_power_balanced),
                        (PowerMode::Performance, "Alto rend."),
                    ]
                } else {
                    [
                        (PowerMode::Battery, t.ctrl_power_battery),
                        (PowerMode::Balanced, t.ctrl_power_balanced),
                        (PowerMode::Performance, t.ctrl_power_performance),
                    ]
                };
                let seg_w = pw / 3.0;
                for (idx, &(mode, label)) in modes.iter().enumerate() {
                    let sx = MARGIN * s + idx as f32 * seg_w;
                    let active = state.power_mode == mode;
                    if active {
                        k.fill_rounded(
                            sx + 3.0 * s,
                            py + 3.0 * s,
                            seg_w - 6.0 * s,
                            ph - 6.0 * s,
                            10.0 * s,
                            crate::gfx::ui_text(),
                        )?;
                    }
                    let style = TextStyle {
                        size: 11.5 * s,
                        bold: !active,
                        mono: false,
                        color: if active {
                            crate::gfx::ui_surface_body()
                        } else {
                            crate::gfx::ui_text_alpha(180)
                        },
                    };
                    let middle = (sx + seg_w * 0.5, py + ph * 0.5);
                    k.text_at(label, style, middle, 0.5, seg_w - 8.0 * s)?;
                    power_rects.push((
                        mode,
                        Rect {
                            x: sx,
                            y: py,
                            w: seg_w,
                            h: ph,
                        },
                    ));
                }
            }
            Ok(())
        })?;

        self.tile_rects = tile_rects;
        self.power_rects = power_rects;
        self.subpanel_done_rect = done_rect;
        self.subpanel_settings_rect = settings_rect;
        self.night_slider_rect = night_rect;
        self.audio_device_rects = audio_rects;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        match event {
            Pointer::Down { x, y } => {
                if let Some(r) = self.brightness_rect
                    && r.contains(x, y)
                {
                    self.dragging = Some(DragTarget::Brightness);
                    self.apply_vertical_slider(DragTarget::Brightness, y, r);
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                    return Ok(true);
                }
                if let Some(r) = self.volume_rect
                    && r.contains(x, y)
                {
                    self.dragging = Some(DragTarget::Volume);
                    self.apply_vertical_slider(DragTarget::Volume, y, r);
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                    return Ok(true);
                }
                if let Some(r) = self.night_slider_rect
                    && r.contains(x, y)
                {
                    self.dragging = Some(DragTarget::NightStrength);
                    self.apply_horizontal_night_slider(x, r);
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                    return Ok(true);
                }
                if self.subpanel_done_rect.is_some_and(|r| r.contains(x, y)) {
                    self.subpanel = ControlsSubpanel::None;
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                    return Ok(true);
                }
                if self
                    .subpanel_settings_rect
                    .is_some_and(|r| r.contains(x, y))
                {
                    let uri = match self.subpanel {
                        ControlsSubpanel::Wifi => "ms-settings:network-wifi",
                        ControlsSubpanel::Bluetooth => "ms-settings:bluetooth",
                        ControlsSubpanel::NightLight => "ms-settings:nightlight",
                        ControlsSubpanel::AudioOutput => "ms-settings:sound",
                        ControlsSubpanel::None => "ms-settings:display",
                    };
                    self.backend.open_windows_settings(uri);
                    return Ok(true);
                }
                for (id, r) in &self.audio_device_rects {
                    if r.contains(x, y) {
                        let id = id.clone();
                        if let Some(name) = self.backend.select_audio_output(&id) {
                            self.state.output_name = name;
                            self.state = self.backend.snapshot();
                            self.subpanel = ControlsSubpanel::None;
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                        }
                        return Ok(true);
                    }
                }
                for &(mode, r) in &self.power_rects {
                    if r.contains(x, y) {
                        if self.is_live
                            && cx.shared.config.controls.power_row == PowerRowMode::Plans
                        {
                            self.state.power_mode = quick_controls::apply_power_plan(mode);
                        } else {
                            self.state.power_mode = self.backend.set_power_mode(mode);
                        }
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                        return Ok(true);
                    }
                }
                for &(action, r, chevron) in &self.tile_rects {
                    if chevron.is_some_and(|c| c.contains(x, y)) {
                        if let Some(sp) = Self::subpanel_for_tile(action) {
                            self.subpanel = sp;
                            cx.effects
                                .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                        }
                        return Ok(true);
                    }
                    if r.contains(x, y) {
                        self.pressed_tile = Some((action, r, Instant::now()));
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Pointer::Move { x, y } => {
                if let Some(target) = self.dragging {
                    match target {
                        DragTarget::Brightness => {
                            if let Some(r) = self.brightness_rect {
                                self.apply_vertical_slider(target, y, r);
                            }
                        }
                        DragTarget::Volume => {
                            if let Some(r) = self.volume_rect {
                                self.apply_vertical_slider(target, y, r);
                            }
                        }
                        DragTarget::NightStrength => {
                            if let Some(r) = self.night_slider_rect {
                                self.apply_horizontal_night_slider(x, r);
                            }
                        }
                    }
                    cx.effects
                        .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                    return Ok(true);
                }
                Ok(false)
            }
            Pointer::Up { x, y } => {
                if self.dragging == Some(DragTarget::Brightness)
                    && self.is_live
                    && let Some(pct) = self.state.brightness
                    && let Some(ref w) = self.brightness_worker
                {
                    w.queue(pct, true);
                }
                self.dragging = None;
                if let Some((action, rect, pressed_at)) = self.pressed_tile.take() {
                    // Only trigger if pointer release is still inside the pressed tile (I4).
                    if rect.contains(x, y) {
                        if pressed_at.elapsed() >= Duration::from_millis(LONG_PRESS_MS)
                            && let Some(sp) = Self::subpanel_for_tile(action)
                        {
                            self.subpanel = sp;
                        } else {
                            self.toggle_tile(action);
                        }
                        cx.effects
                            .push(Effect::Invalidate(Part::Card(TabId::Controls)));
                    }
                    return Ok(true);
                }
                Ok(false)
            }
            Pointer::Leave => {
                self.dragging = None;
                self.pressed_tile = None;
                Ok(false)
            }
        }
    }
}

fn paint_vertical_slider(
    k: &Canvas<'_>,
    r: Rect,
    value: Option<u8>,
    label: String,
    glyph: char,
    muted: bool,
    s: f32,
) -> Result<()> {
    let radius = 18.0 * s;
    k.fill_rounded(r.x, r.y, r.w, r.h, radius, opaque(30, 30, 31))?;
    let share = f32::from(value.unwrap_or(0).min(100)) / 100.0;
    if share > 0.0 {
        // The level is cut flat; only the ends of the slider are round.
        let clip = D2D_RECT_F {
            left: r.x,
            top: r.y + r.h * (1.0 - share),
            right: r.x + r.w,
            bottom: r.y + r.h,
        };
        // SAFETY: The clip is popped right after the one shape it is for.
        unsafe {
            k.dc()
                .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let filled = k.fill_rounded(r.x, r.y, r.w, r.h, radius, crate::gfx::ui_text());
        // SAFETY: Paired with the push above.
        unsafe { k.dc().PopAxisAlignedClip() };
        filled?;
    }
    // Dark over the level, light over the empty part.
    let over = |y: f32| 1.0 - (y - r.y) / r.h < share;
    let label_y = r.y + 15.2 * s;
    let label_color = if over(label_y) {
        crate::gfx::ui_surface_body()
    } else {
        crate::gfx::ui_text_alpha(if value.is_some() { 255 } else { 115 })
    };
    k.text_at(
        &label,
        TextStyle {
            size: 11.0 * s,
            bold: !over(label_y),
            mono: true,
            color: label_color,
        },
        (r.x + r.w * 0.5, label_y),
        0.5,
        r.w - 6.0 * s,
    )?;
    let icon_y = r.y + r.h - 16.7 * s;
    let icon_color = if !muted && over(icon_y) {
        crate::gfx::ui_surface_body()
    } else {
        crate::gfx::ui_text_alpha(185)
    };
    k.glyph(glyph, 17.0 * s, icon_color, r.x + r.w * 0.5, icon_y)
}

#[allow(clippy::too_many_arguments)]
fn paint_tile(
    k: &Canvas<'_>,
    r: Rect,
    glyph: char,
    title: &str,
    sub: &str,
    bg: Color,
    circle: Color,
    has_chevron: bool,
    s: f32,
) -> Result<Option<Rect>> {
    let white = crate::gfx::ui_text_alpha;
    k.fill_rounded(r.x, r.y, r.w, r.h, 18.0 * s, bg)?;
    let (cx, cy) = (r.x + 18.9 * s, r.y + 17.8 * s);
    k.fill_circle(cx, cy, 11.4 * s, circle)?;
    k.glyph(glyph, 13.0 * s, white(255), cx, cy)?;

    let chevron = if has_chevron {
        let (x, half) = (r.x + r.w - 17.3 * s, 12.0 * s);
        k.glyph('\u{E76C}', 9.0 * s, white(150), x, cy)?;
        Some(Rect {
            x: x - half,
            y: cy - half,
            w: half * 2.0,
            h: half * 2.0,
        })
    } else {
        None
    };

    let room = r.w - 14.0 * s;
    for (text, bold, alpha, y) in [(title, true, 245, 35.3), (sub, false, 150, 46.7)] {
        let style = TextStyle {
            size: 11.0 * s,
            bold,
            mono: false,
            color: white(alpha),
        };
        k.text_at(text, style, (r.x + 9.3 * s, r.y + y * s), 0.0, room)?;
    }
    Ok(chevron)
}

type SubpanelHits = (Rect, Rect, Option<Rect>, Vec<(String, Rect)>);

fn paint_subpanel(
    k: &Canvas<'_>,
    area: Rect,
    subpanel: ControlsSubpanel,
    state: &ControlsState,
    t: &strings::TandaDText,
    s: f32,
) -> Result<SubpanelHits> {
    let white = crate::gfx::ui_text_alpha;
    let title = match subpanel {
        ControlsSubpanel::Wifi => t.ctrl_wifi,
        ControlsSubpanel::Bluetooth => t.ctrl_bluetooth,
        ControlsSubpanel::NightLight => t.ctrl_night_light,
        ControlsSubpanel::AudioOutput => t.ctrl_sound,
        ControlsSubpanel::None => "",
    };
    k.text(
        title,
        TextStyle {
            size: 11.5 * s,
            bold: true,
            mono: false,
            color: white(242),
        },
        area.x + 4.0 * s,
        area.y + 2.0 * s,
        90.0 * s,
    )?;
    let done_style = TextStyle {
        size: 10.5 * s,
        bold: true,
        mono: false,
        color: white(235),
    };
    let (dw, _) = k.measure(t.ctrl_done, done_style, 50.0 * s)?;
    let done_x = area.x + area.w - dw - 4.0 * s;
    k.text(t.ctrl_done, done_style, done_x, area.y + 2.5 * s, dw + 4.0)?;
    let done_rect = Rect {
        x: done_x - 4.0 * s,
        y: area.y,
        w: dw + 8.0 * s,
        h: 20.0 * s,
    };

    let set_style = TextStyle {
        size: 9.5 * s,
        bold: false,
        mono: false,
        color: white(150),
    };
    let (sw, _) = k.measure(t.ctrl_win_settings, set_style, 130.0 * s)?;
    let set_x = done_x - sw - 12.0 * s;
    k.text(
        t.ctrl_win_settings,
        set_style,
        set_x,
        area.y + 3.0 * s,
        sw + 4.0,
    )?;
    let settings_rect = Rect {
        x: set_x - 4.0 * s,
        y: area.y,
        w: sw + 8.0 * s,
        h: 20.0 * s,
    };

    let mut night_rect = None;
    let mut audio_rects = Vec::new();
    let body_y = area.y + 26.0 * s;

    match subpanel {
        ControlsSubpanel::Wifi => {
            if state.wifi_networks.is_empty() {
                k.text(
                    t.ctrl_wifi_hint,
                    TextStyle {
                        size: 9.5 * s,
                        bold: false,
                        mono: false,
                        color: white(150),
                    },
                    area.x + 4.0 * s,
                    body_y + 4.0 * s,
                    area.w - 8.0 * s,
                )?;
            } else {
                for (i, net) in state.wifi_networks.iter().take(3).enumerate() {
                    let ry = body_y + i as f32 * 30.0 * s;
                    k.fill_rounded(
                        area.x,
                        ry,
                        area.w,
                        26.0 * s,
                        8.0 * s,
                        if net.connected { ON_BG } else { OFF_BG },
                    )?;
                    k.text(
                        &net.ssid,
                        TextStyle {
                            size: 10.5 * s,
                            bold: net.connected,
                            mono: false,
                            color: white(235),
                        },
                        area.x + 10.0 * s,
                        ry + 5.5 * s,
                        area.w - 50.0 * s,
                    )?;
                }
            }
        }
        ControlsSubpanel::Bluetooth => {
            if state.bt_devices.is_empty() {
                k.text(
                    t.ctrl_bt_hint,
                    TextStyle {
                        size: 9.5 * s,
                        bold: false,
                        mono: false,
                        color: white(150),
                    },
                    area.x + 4.0 * s,
                    body_y + 4.0 * s,
                    area.w - 8.0 * s,
                )?;
            } else {
                for (i, dev) in state.bt_devices.iter().take(3).enumerate() {
                    let ry = body_y + i as f32 * 30.0 * s;
                    k.fill_rounded(
                        area.x,
                        ry,
                        area.w,
                        26.0 * s,
                        8.0 * s,
                        if dev.connected { ON_BG } else { OFF_BG },
                    )?;
                    k.text(
                        &dev.name,
                        TextStyle {
                            size: 10.5 * s,
                            bold: dev.connected,
                            mono: false,
                            color: white(235),
                        },
                        area.x + 10.0 * s,
                        ry + 5.5 * s,
                        area.w - 20.0 * s,
                    )?;
                }
            }
        }
        ControlsSubpanel::NightLight => {
            k.text(
                &format!("{}: {}%", t.ctrl_night_strength, state.night_light_strength),
                TextStyle {
                    size: 10.5 * s,
                    bold: false,
                    mono: false,
                    color: white(210),
                },
                area.x + 4.0 * s,
                body_y + 8.0 * s,
                area.w - 8.0 * s,
            )?;
            let track = Rect {
                x: area.x + 4.0 * s,
                y: body_y + 32.0 * s,
                w: area.w - 8.0 * s,
                h: 22.0 * s,
            };
            k.fill_rounded(
                track.x,
                track.y,
                track.w,
                track.h,
                11.0 * s,
                Color {
                    A: 255,
                    R: 34,
                    G: 34,
                    B: 38,
                },
            )?;
            let fill_w = (track.w * f32::from(state.night_light_strength) / 100.0).max(16.0 * s);
            k.fill_rounded(
                track.x,
                track.y,
                fill_w,
                track.h,
                11.0 * s,
                Color {
                    A: 255,
                    R: 255,
                    G: 159,
                    B: 10,
                },
            )?;
            night_rect = Some(track);
        }
        ControlsSubpanel::AudioOutput => {
            for (i, dev) in state.audio_devices.iter().take(3).enumerate() {
                let ry = body_y + i as f32 * 30.0 * s;
                let r = Rect {
                    x: area.x,
                    y: ry,
                    w: area.w,
                    h: 26.0 * s,
                };
                k.fill_rounded(
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    8.0 * s,
                    if dev.active {
                        Color {
                            A: 255,
                            R: 46,
                            G: 46,
                            B: 52,
                        }
                    } else {
                        Color {
                            A: 255,
                            R: 26,
                            G: 26,
                            B: 30,
                        }
                    },
                )?;
                if dev.active {
                    k.stroke_rounded(r.x, r.y, r.w, r.h, 8.0 * s, 1.0 * s, white(160))?;
                }
                k.text(
                    &dev.name,
                    TextStyle {
                        size: 10.5 * s,
                        bold: dev.active,
                        mono: false,
                        color: white(235),
                    },
                    r.x + 10.0 * s,
                    r.y + 5.5 * s,
                    r.w - 20.0 * s,
                )?;
                audio_rects.push((dev.id.clone(), r));
            }
        }
        ControlsSubpanel::None => {}
    }

    Ok((done_rect, settings_rect, night_rect, audio_rects))
}

#[cfg(test)]
mod tests {
    use pixel_core::island::controls::MockControlsBackend;

    use super::*;

    #[test]
    fn quick_controls_with_mock_backend_toggles_and_cycles_without_touching_os() {
        let mut ctrl =
            QuickControls::with_backend(Box::new(MockControlsBackend::with_sample_data()));
        ctrl.refresh();
        assert_eq!(ctrl.state().brightness, Some(72));
        assert_eq!(ctrl.state().volume, 64);
        assert!(!ctrl.state().night_light_on);

        ctrl.toggle_tile(TileAction::NightLight);
        assert!(ctrl.state().night_light_on);

        ctrl.toggle_tile(TileAction::Mute);
        assert!(ctrl.state().muted);

        assert_eq!(
            QuickControls::subpanel_for_tile(TileAction::Wifi),
            Some(ControlsSubpanel::Wifi)
        );
        assert_eq!(
            QuickControls::subpanel_for_tile(TileAction::NightLight),
            Some(ControlsSubpanel::NightLight)
        );
    }

    #[test]
    fn releasing_pointer_outside_tile_does_not_toggle_wifi() {
        let mut ctrl =
            QuickControls::with_backend(Box::new(MockControlsBackend::with_sample_data()));
        ctrl.refresh();
        assert!(ctrl.state().wifi_on);

        let wifi_rect = Rect {
            x: 100.0,
            y: 10.0,
            w: 80.0,
            h: 60.0,
        };
        ctrl.tile_rects = vec![(TileAction::Wifi, wifi_rect, None)];
        ctrl.pressed_tile = Some((TileAction::Wifi, wifi_rect, Instant::now()));

        // Release outside the tile: Wi-Fi must remain ON.
        let outside_x = 10.0;
        let outside_y = 10.0;
        if let Some((action, rect, _)) = ctrl.pressed_tile.take()
            && rect.contains(outside_x, outside_y)
        {
            ctrl.toggle_tile(action);
        }
        assert!(ctrl.state().wifi_on);

        // Release inside the tile: Wi-Fi toggles OFF.
        ctrl.pressed_tile = Some((TileAction::Wifi, wifi_rect, Instant::now()));
        if let Some((action, rect, _)) = ctrl.pressed_tile.take()
            && rect.contains(120.0, 30.0)
        {
            ctrl.toggle_tile(action);
        }
        assert!(!ctrl.state().wifi_on);
    }
}
