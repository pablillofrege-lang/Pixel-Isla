//! Calls tab for the island: microphone mute, output and input devices with a real
//! test, the camera mirror, the live call timer and the next-meeting countdown.
//!
//! 0 ms CPU in idle: a call is noticed through Core Audio session events and the
//! `TIMER_CALLS` timer runs only while the card is visible and something changes
//! with time (a call, a meeting or a running test).

use std::{
    sync::mpsc::{self, Receiver, Sender},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use pixel_shell::{
    call_audio::{self, CallDevices, CallWatch, MicTest},
    camera::{self, CameraError},
    launcher,
};
use windows::{
    UI::{Color, Composition::ContainerVisual},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_TIMER},
    },
};

use crate::{
    gfx::TextStyle,
    island::{
        face::painted,
        ids::{MSG_CALLS, TIMER_CALLS},
        module::{Command, Cx, Effect, Module, Part, Pointer, Seen, Shared, TabId, TabInfo},
    },
};

pub const CONTENT_HEIGHT: f32 = 148.0;
const GLYPH: char = '\u{E7F6}';
const MARGIN: f32 = 17.0;
const ROW_H: f32 = 27.0;
const CAMERA_H: f32 = 28.0;
/// The least the camera button takes; it grows with its text.
const CAMERA_W: f32 = 121.0;
const OUTPUT_ROW_Y: f32 = 44.0;
const INPUT_ROW_Y: f32 = 77.0;
const CAMERA_ROW_Y: f32 = 109.0;
const TEST_ZONE_W: f32 = 57.0;
const TICK_FAST_MS: u32 = 100;
const TICK_SLOW_MS: u32 = 1_000;
/// Meetings further away than this are not announced.
const MEETING_HORIZON_SECS: u64 = 12 * 3_600;

fn ink() -> Color {
    crate::gfx::ui_text()
}

fn white(a: u8) -> Color {
    crate::gfx::ui_text_alpha(a)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `m:ss`, or `h:mm:ss` from one hour on.
fn format_elapsed(secs: u64) -> String {
    let (h, m, s) = (secs / 3_600, secs % 3_600 / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// What the meeting row says, or `None` when nothing is close enough.
fn meeting_label(summary: &str, start: u64, end: u64, now: u64) -> Option<String> {
    meeting_label_in(summary, start, end, now, crate::strings::text())
}

fn meeting_label_in(
    summary: &str,
    start: u64,
    end: u64,
    now: u64,
    t: &crate::strings::Strings,
) -> Option<String> {
    let title = summary.trim();
    let title = if title.is_empty() {
        t.calls.meeting_default
    } else {
        title
    };
    if now >= end {
        return None;
    }
    if now >= start {
        return Some(format!("{title} · {}", t.island_now));
    }
    let left = start - now;
    if left > MEETING_HORIZON_SECS {
        return None;
    }
    let minutes = left.div_ceil(60);
    let when = if minutes < 60 {
        t.calls.in_minutes.replace("{m}", &minutes.to_string())
    } else {
        t.calls
            .in_hours_minutes
            .replace("{h}", &(minutes / 60).to_string())
            .replace("{m}", &format!("{:02}", minutes % 60))
    };
    Some(format!("{title} · {when}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraState {
    Idle,
    Opening,
    Failed(CameraError),
}

pub struct Calls {
    muted: bool,
    last_size: (f32, f32),
    last_scale: f32,
    hwnd: HWND,
    devices: CallDevices,
    #[cfg_attr(test, allow(dead_code))]
    watch: Option<CallWatch>,
    call_since: Option<Instant>,
    mic_test: Option<MicTest>,
    mic_test_failed: bool,
    camera: CameraState,
    /// Width of its button as last painted, in DIP.
    camera_w: f32,
    camera_tx: Sender<Result<(), CameraError>>,
    camera_rx: Receiver<Result<(), CameraError>>,
    card_seen: bool,
    timer_ms: u32,
}

impl Calls {
    pub fn new() -> Self {
        let (camera_tx, camera_rx) = mpsc::channel();
        Self {
            muted: false,
            last_size: (400.0, CONTENT_HEIGHT),
            last_scale: 1.0,
            hwnd: HWND::default(),
            devices: CallDevices::default(),
            watch: None,
            call_since: None,
            mic_test: None,
            mic_test_failed: false,
            camera: CameraState::Idle,
            camera_w: CAMERA_W,
            camera_tx,
            camera_rx,
            card_seen: false,
            timer_ms: 0,
        }
    }

    #[cfg(test)]
    pub fn set_muted_for_preview(&mut self, muted: bool) {
        self.muted = muted;
    }

    fn mic_button_center(height: f32, scale: f32) -> (f32, f32, f32) {
        (79.4 * scale, height * 0.337, 32.0 * scale)
    }

    /// (x, width) of the right column.
    fn column(width: f32, scale: f32) -> (f32, f32) {
        let rx = 157.5 * scale;
        (rx, (width - rx - MARGIN * scale).max(1.0))
    }

    fn row_hit(y: f32, row_y: f32, scale: f32) -> bool {
        (row_y * scale..=(row_y + ROW_H) * scale).contains(&y)
    }

    /// Reads the devices and the call state from Windows. Silent: it plays and records nothing.
    fn refresh_system(&mut self, cx: &mut Cx) {
        #[cfg(not(test))]
        {
            self.devices = call_audio::devices();
            if let Some(muted) = self.devices.mic_muted {
                self.muted = muted;
            }
            let cfg = &cx.shared.config;
            if cfg.calls.meeting_countdown && !cfg.widgets.calendar_ics_url.trim().is_empty() {
                super::widgets::refresh_calendar(
                    &cfg.widgets.calendar_ics_url,
                    self.hwnd.0 as isize,
                    MSG_CALLS,
                );
            }
        }
        #[cfg(test)]
        let _ = &cx;
        self.refresh_call();
    }

    fn refresh_call(&mut self) {
        #[cfg(not(test))]
        {
            let active = call_audio::mic_in_use_by_other_app();
            match (active, self.call_since) {
                (true, None) => self.call_since = Some(Instant::now()),
                (false, Some(_)) => self.call_since = None,
                _ => {}
            }
        }
    }

    fn meeting(&self, cx: &Cx) -> Option<String> {
        if !cx.shared.config.calls.meeting_countdown {
            return None;
        }
        let event = super::widgets::next_timed_calendar_event()?;
        meeting_label(&event.summary, event.start_unix, event.end_unix, unix_now())
    }

    fn in_call(&self, cx: &Cx) -> bool {
        cx.shared.config.calls.call_timer && self.call_since.is_some()
    }

    /// The slowest timer that keeps what is on screen true.
    fn wanted_tick(&self, cx: &Cx) -> u32 {
        if !self.card_seen {
            0
        } else if self.mic_test.is_some() {
            TICK_FAST_MS
        } else if self.in_call(cx) || self.meeting(cx).is_some() {
            TICK_SLOW_MS
        } else {
            0
        }
    }

    fn sync_timer(&mut self, cx: &Cx) {
        let wanted = self.wanted_tick(cx);
        if wanted == self.timer_ms || self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: Timer of our own island window, killed when nothing needs it.
        unsafe {
            if wanted == 0 {
                let _ = KillTimer(Some(self.hwnd), TIMER_CALLS);
            } else {
                SetTimer(Some(self.hwnd), TIMER_CALLS, wanted, None);
            }
        }
        self.timer_ms = wanted;
    }

    fn start_mic_test(&mut self) {
        if self.mic_test.is_none() {
            self.mic_test_failed = false;
            #[cfg(not(test))]
            {
                self.mic_test = Some(MicTest::start());
            }
        }
    }

    fn toggle_camera(&mut self) {
        if camera::is_open() {
            camera::close_mirror();
            self.camera = CameraState::Idle;
            return;
        }
        if self.camera == CameraState::Opening {
            return;
        }
        self.camera = CameraState::Opening;
        #[cfg(not(test))]
        {
            let tx = self.camera_tx.clone();
            let window = self.hwnd.0 as isize;
            let spawned = std::thread::Builder::new()
                .name("pixel-isla-camera-open".into())
                .spawn(move || {
                    let result = camera::open_mirror(Some((window, MSG_CALLS)));
                    let _ = tx.send(result);
                    if window != 0 {
                        // SAFETY: Value-only message to the island window.
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                Some(HWND(window as *mut _)),
                                MSG_CALLS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                })
                .is_ok();
            if !spawned {
                self.camera = CameraState::Failed(CameraError::Unavailable);
            }
        }
        #[cfg(test)]
        {
            let _ = &self.camera_tx;
            self.camera = CameraState::Idle;
        }
    }

    fn camera_label(&self) -> &'static str {
        self.camera_label_in(&crate::strings::text().calls)
    }

    fn camera_label_in(&self, s: &crate::strings::CallsStrings) -> &'static str {
        if camera::is_open() {
            return s.camera_close;
        }
        match self.camera {
            CameraState::Idle => s.camera_check,
            CameraState::Opening => s.camera_opening,
            CameraState::Failed(CameraError::NoCamera) => s.camera_none,
            CameraState::Failed(CameraError::Unavailable | CameraError::AlreadyOpen) => {
                s.camera_unavailable
            }
        }
    }
}

impl Default for Calls {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Calls {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.hwnd = cx.shared.hwnd;
        #[cfg(not(test))]
        {
            if cx.shared.config.calls.enabled && !self.hwnd.is_invalid() {
                self.watch = CallWatch::new(self.hwnd.0 as isize, MSG_CALLS);
            }
        }
        self.refresh_call();
        Ok(())
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        let mut changed = false;
        if msg == MSG_CALLS {
            while let Ok(result) = self.camera_rx.try_recv() {
                self.camera = match result {
                    Ok(()) => CameraState::Idle,
                    Err(CameraError::AlreadyOpen) => CameraState::Idle,
                    Err(error) => CameraState::Failed(error),
                };
            }
            let before = self.call_since.is_some();
            self.refresh_call();
            changed = true;
            let _ = before;
        } else if msg == WM_TIMER && w.0 == TIMER_CALLS {
            if self.mic_test.as_ref().is_some_and(MicTest::finished) {
                self.mic_test_failed = self.mic_test.as_ref().is_some_and(MicTest::failed);
                self.mic_test = None;
            }
            changed = true;
        }
        if changed {
            self.sync_timer(cx);
            if self.card_seen {
                cx.effects.push(Effect::Invalidate(Part::Card(TabId::Call)));
            }
        }
        Ok(())
    }

    fn seen(&mut self, seen: Seen, cx: &mut Cx) -> Result<()> {
        let was = self.card_seen;
        self.card_seen = seen.card;
        if seen.card && !was {
            self.refresh_system(cx);
        }
        if !seen.card {
            // Closing the card ends a running test: the microphone is released at once.
            self.mic_test = None;
        }
        self.sync_timer(cx);
        Ok(())
    }

    fn tab(&self, shared: &Shared) -> Option<TabInfo> {
        shared.config.calls.enabled.then_some(TabInfo {
            id: TabId::Call,
            glyph: GLYPH,
            height: CONTENT_HEIGHT,
        })
    }

    fn command(&mut self, command: Command, cx: &mut Cx) -> Result<bool> {
        if let Command::SyncMicMuted(muted) = command {
            self.muted = muted;
            cx.effects.push(Effect::Invalidate(Part::Card(TabId::Call)));
        }
        Ok(false)
    }

    fn render(&mut self, width: f32, height: f32, cx: &mut Cx) -> Result<Option<ContainerVisual>> {
        self.last_size = (width, height);
        self.last_scale = cx.shared.scale;
        let scale = cx.shared.scale;
        let in_call = self.in_call(cx);
        let call_secs = self.call_since.map_or(0, |at| at.elapsed().as_secs());
        let meeting = self.meeting(cx);
        let camera_on = cx.shared.config.calls.camera_enabled;
        let camera_label = self.camera_label();
        let t = &crate::strings::text().calls;
        let output_name = self
            .devices
            .output
            .clone()
            .unwrap_or_else(|| t.audio_output.to_owned());
        let input_name = self
            .devices
            .input
            .clone()
            .unwrap_or_else(|| t.microphone.to_owned());
        let test_level = self.mic_test.as_ref().map(MicTest::level);
        let test_failed = self.mic_test_failed;
        let muted = self.muted;
        let mut camera_w = CAMERA_W;
        let visual = painted(&cx.shared.gfx, width, height, |c| {
            // Left big circular mic button.
            let (mcx, mcy, mr) = Self::mic_button_center(height, scale);
            let circle_fill = if muted {
                Color {
                    A: 225,
                    R: 220,
                    G: 38,
                    B: 38,
                }
            } else {
                crate::gfx::ui_tile_bg()
            };
            c.fill_circle(mcx, mcy, mr, circle_fill)?;
            let mic_glyph = if muted { '\u{F781}' } else { '\u{E720}' };
            c.glyph(mic_glyph, 24.0 * scale, ink(), mcx, mcy)?;
            let state_text = if muted { t.mic_muted } else { t.mic_active };
            let st_style = TextStyle {
                size: 11.5 * scale,
                bold: true,
                mono: false,
                color: white(215),
            };
            c.text_at(
                state_text,
                st_style,
                (mcx, mcy + mr + 16.9 * scale),
                0.5,
                126.0 * scale,
            )?;
            let hint = if muted {
                t.click_to_unmute
            } else {
                t.click_to_mute
            };
            let hint_style = TextStyle {
                size: 11.0 * scale,
                bold: false,
                mono: false,
                color: white(125),
            };
            c.text_at(
                hint,
                hint_style,
                (mcx, mcy + mr + 30.9 * scale),
                0.5,
                140.0 * scale,
            )?;

            // Right column: title, output row, mic row, camera button.
            let (rx, rw) = Self::column(width, scale);
            let title = if in_call {
                t.in_call.replace("{time}", &format_elapsed(call_secs))
            } else {
                t.ready_for_calls.to_owned()
            };
            let subtitle = if in_call {
                t.subtitle_in_call
            } else {
                t.subtitle_ready
            };
            for (text, size, alpha, y) in [
                (title.as_str(), 13.5, 245, 9.9),
                (subtitle, 11.5, 150, 27.9),
            ] {
                let style = TextStyle {
                    size: size * scale,
                    bold: false,
                    mono: false,
                    color: white(alpha),
                };
                c.text_at(text, style, (rx, y * scale), 0.0, rw)?;
            }

            for (i, (glyph, name)) in [('\u{E7F6}', &output_name), ('\u{E720}', &input_name)]
                .iter()
                .enumerate()
            {
                let ry = (OUTPUT_ROW_Y + i as f32 * (INPUT_ROW_Y - OUTPUT_ROW_Y)) * scale;
                let rh = ROW_H * scale;
                c.fill_rounded(rx, ry, rw, rh, 10.0 * scale, crate::gfx::ui_tile_bg())?;
                if i == 1
                    && let Some(level) = test_level
                {
                    // The level of the microphone fills the row from the left.
                    let fill = (rw * level.sqrt().clamp(0.0, 1.0)).max(rh);
                    let mut accent = crate::gfx::ui_accent_color();
                    accent.A = 120;
                    c.fill_rounded(rx, ry, fill.min(rw), rh, 10.0 * scale, accent)?;
                }
                let middle = ry + rh * 0.5;
                c.glyph(*glyph, 13.0 * scale, white(200), rx + 13.7 * scale, middle)?;
                let name_style = TextStyle {
                    size: 11.5 * scale,
                    bold: true,
                    mono: false,
                    color: ink(),
                };
                let room = (rw - (27.0 + 20.0 + TEST_ZONE_W) * scale).max(1.0);
                let nw = c.text_at(name, name_style, (rx + 27.0 * scale, middle), 0.0, room)?;
                c.glyph(
                    '\u{E70D}',
                    8.0 * scale,
                    white(140),
                    rx + 36.0 * scale + nw,
                    middle,
                )?;
                let test_lbl = match (i, test_level, test_failed) {
                    (1, Some(_), _) => t.test_speak,
                    (1, None, true) => t.test_no_access,
                    _ => t.test_button,
                };
                let ts = TextStyle {
                    size: 11.5 * scale,
                    bold: true,
                    mono: false,
                    color: white(235),
                };
                let (bw, bh) = ((TEST_ZONE_W - 4.0) * scale, 19.0 * scale);
                let bx = rx + rw - bw - 4.0 * scale;
                c.fill_rounded(bx, middle - bh * 0.5, bw, bh, bh * 0.5, white(18))?;
                c.text_at(test_lbl, ts, (bx + bw * 0.5, middle), 0.5, bw - 6.0 * scale)?;
            }

            let cy = CAMERA_ROW_Y * scale;
            let ch = CAMERA_H * scale;
            let camera_style = TextStyle {
                size: 11.5 * scale,
                bold: true,
                mono: false,
                color: ink(),
            };
            let (label_w, _) = c.measure(camera_label, camera_style, 170.0 * scale)?;
            let cw = (label_w + 43.0 * scale).max(CAMERA_W * scale);
            camera_w = cw / scale;
            if camera_on {
                c.fill_rounded(rx, cy, cw, ch, ch * 0.5, crate::gfx::ui_tile_bg())?;
                let middle = cy + ch * 0.5;
                c.glyph('\u{E722}', 14.0 * scale, ink(), rx + 16.7 * scale, middle)?;
                let at = (rx + 30.0 * scale, middle);
                c.text_at(camera_label, camera_style, at, 0.0, cw - 36.0 * scale)?;
            }
            if let Some(label) = &meeting {
                let mx = if camera_on {
                    rx + cw + 12.0 * scale
                } else {
                    rx
                };
                let room = (rx + rw - mx).max(1.0);
                c.glyph(
                    '\u{E787}',
                    11.0 * scale,
                    white(170),
                    mx + 6.0 * scale,
                    cy + ch * 0.5,
                )?;
                c.text(
                    label,
                    TextStyle {
                        size: 10.0 * scale,
                        bold: false,
                        mono: false,
                        color: white(200),
                    },
                    mx + 18.0 * scale,
                    cy + 7.0 * scale,
                    (room - 18.0 * scale).max(1.0),
                )?;
            }
            Ok(())
        })?;
        self.camera_w = camera_w;
        Ok(Some(visual))
    }

    fn pointer(&mut self, event: Pointer, cx: &mut Cx) -> Result<bool> {
        let Pointer::Down { x, y } = event else {
            return Ok(false);
        };
        let (width, height) = self.last_size;
        let scale = self.last_scale;
        let (mcx, mcy, mr) = Self::mic_button_center(height, scale);
        if (x - mcx).hypot(y - mcy) <= mr + 6.0 * scale {
            // Only what Windows confirms is shown: a failed toggle changes nothing.
            if let Some(next_muted) = pixel_shell::mic::toggle_all_mics() {
                self.muted = next_muted;
                cx.effects.push(Effect::Invalidate(Part::Card(TabId::Call)));
            }
            return Ok(true);
        }
        let (rx, rw) = Self::column(width, scale);
        if x < rx || x > rx + rw {
            return Ok(false);
        }
        let in_test_zone = x >= rx + rw - TEST_ZONE_W * scale;
        if Self::row_hit(y, OUTPUT_ROW_Y, scale) {
            if in_test_zone {
                call_audio::play_output_test();
            } else {
                launcher::open_sound();
            }
            return Ok(true);
        }
        if Self::row_hit(y, INPUT_ROW_Y, scale) {
            if in_test_zone {
                self.start_mic_test();
                self.sync_timer(cx);
                cx.effects.push(Effect::Invalidate(Part::Card(TabId::Call)));
            } else {
                launcher::open_sound();
            }
            return Ok(true);
        }
        if cx.shared.config.calls.camera_enabled
            && Self::row_hit(y, CAMERA_ROW_Y, scale)
            && x <= rx + self.camera_w * scale
        {
            self.toggle_camera();
            cx.effects.push(Effect::Invalidate(Part::Card(TabId::Call)));
            return Ok(true);
        }
        Ok(false)
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() && self.timer_ms != 0 {
            // SAFETY: Kills our own timer; a missing one is ignored.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_CALLS);
            }
        }
        camera::close_mirror();
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    #[test]
    fn elapsed_time_reads_like_a_stopwatch() {
        assert_eq!(format_elapsed(0), "0:00");
        assert_eq!(format_elapsed(75), "1:15");
        assert_eq!(format_elapsed(3_725), "1:02:05");
    }

    #[test]
    fn the_meeting_row_counts_down_and_ignores_far_or_past_events() {
        let now = 1_000_000;
        let es = crate::strings::text_in(pixel_config::Language::Es);
        let en = crate::strings::text_in(pixel_config::Language::En);
        assert_eq!(
            meeting_label_in("Daily", now + 600, now + 1_800, now, es).as_deref(),
            Some("Daily · en 10 min")
        );
        assert_eq!(
            meeting_label_in("Daily", now + 59, now + 1_800, now, es).as_deref(),
            Some("Daily · en 1 min")
        );
        assert_eq!(
            meeting_label_in("Daily", now + 4_500, now + 6_000, now, es).as_deref(),
            Some("Daily · en 1 h 15 min")
        );
        assert_eq!(
            meeting_label_in("", now - 60, now + 600, now, es).as_deref(),
            Some("Reunión · ahora")
        );
        assert_eq!(
            meeting_label_in("", now - 60, now + 600, now, en).as_deref(),
            Some("Meeting · now")
        );
        assert!(meeting_label_in("Daily", now + 13 * 3_600, now + 14 * 3_600, now, es).is_none());
        assert!(meeting_label_in("Daily", now - 900, now - 60, now, es).is_none());
    }

    #[test]
    fn a_failed_camera_never_claims_to_be_open() {
        let es = &crate::strings::text_in(pixel_config::Language::Es).calls;
        let en = &crate::strings::text_in(pixel_config::Language::En).calls;
        let mut calls = Calls::new();
        calls.camera = CameraState::Failed(CameraError::NoCamera);
        assert_eq!(calls.camera_label_in(es), "Sin cámara");
        assert_eq!(calls.camera_label_in(en), "No camera");
        calls.camera = CameraState::Opening;
        assert_eq!(calls.camera_label_in(es), "Abriendo…");
        assert_eq!(calls.camera_label_in(en), "Opening…");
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
    fn calls_tab_renders_active_and_muted_states() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let mut shared = Shared {
            hwnd: HWND::default(),
            gfx: Gfx::new()?,
            config: IslandConfig::default(),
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
        let mut calls = Calls::new();
        assert!(calls.tab(cx.shared).is_some());
        assert!(
            calls
                .render(400.0 * 1.25, CONTENT_HEIGHT * 1.25, &mut cx)?
                .is_some()
        );
        calls.set_muted_for_preview(true);
        assert!(
            calls
                .render(400.0 * 1.25, CONTENT_HEIGHT * 1.25, &mut cx)?
                .is_some()
        );
        Ok(())
    }
}
