//! Bluetooth accessories HUD module for the island.

use std::{collections::HashMap, time::Instant};

use anyhow::{Context, Result};
use pixel_config::Language;
use pixel_core::island::{
    hud::{Accessory, BluetoothLog, Link},
    toast::PRIORITY_HUD,
};
use pixel_shell::accessories::{BluetoothModel, Kind, Snapshot, State};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_POWERBROADCAST, WM_TIMER},
};

use crate::{
    accessories::Monitor,
    gfx::glyph,
    island::{
        ids::{KEY_BLUETOOTH, MSG_ACCESSORIES, TIMER_BLUETOOTH},
        module::{Cx, Effect, Icon, Module, Toast, ToastSize},
    },
    strings::{self, Strings},
};

const TOAST_MS: u32 = 3000;
/// The reader is created as "not visible" so it never runs its USB queries:
/// those are polling, and they list receiver mice that are not Bluetooth and
/// expire after 30 minutes, which would raise false "Disconnected" toasts.
/// Bluetooth connections still arrive through the watcher's events.
const MONITOR_VISIBLE: bool = false;
/// A reader that died is started again after this long, as the menu bar does.
const RETRY_MS: u32 = 60_000;
/// Consecutive restarts of a reader that never gets ready; a ready reading
/// starts the count again, so a broken reader does not become polling.
const MAX_RETRIES: u32 = 5;
/// `WM_POWERBROADCAST` wParam: `PBT_APMRESUMESUSPEND` and `PBT_APMRESUMEAUTOMATIC`.
const RESUMED: [usize; 2] = [7, 18];

/// What to do with the state the reader reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Nothing,
    Retry,
    GiveUp,
}

/// The reader process ends by itself (watcher stopped, a failed call, a
/// deadline). Only then is it started again, a limited number of times.
fn next_step(state: State, retries: u32) -> Next {
    match state {
        State::Unavailable if retries < MAX_RETRIES => Next::Retry,
        State::Unavailable => Next::GiveUp,
        _ => Next::Nothing,
    }
}

/// Announces Bluetooth accessories that connect or disconnect.
pub struct Bluetooth {
    monitor: Option<Monitor>,
    log: BluetoothLog,
    /// Kind of every accessory seen, so a disconnection keeps its icon.
    kinds: HashMap<String, Kind>,
    /// Seconds come from a monotonic clock: the system clock can go backwards.
    started: Instant,
    /// Restarts since the last ready reading.
    retries: u32,
    /// The window that holds the pending restart timer.
    timer_window: Option<HWND>,
}

impl Bluetooth {
    pub fn new() -> Self {
        Self {
            monitor: None,
            log: BluetoothLog::new(),
            kinds: HashMap::new(),
            started: Instant::now(),
            retries: 0,
            timer_window: None,
        }
    }

    /// Replaces the reader with a new one. The new reader's partial first
    /// readings are a baseline, so the log and the clock start again.
    fn launch(&mut self, hwnd: HWND) -> Result<()> {
        self.monitor = None;
        self.log = BluetoothLog::new();
        self.started = Instant::now();
        self.monitor = Some(
            Monitor::new(
                hwnd.0 as isize,
                MSG_ACCESSORIES,
                MONITOR_VISIBLE,
                true,
                true,
            )
            .context("No se pudo iniciar el lector de accesorios Bluetooth")?,
        );
        Ok(())
    }

    fn disarm(&mut self) {
        if let Some(hwnd) = self.timer_window.take() {
            // SAFETY: Kills the timer this module set on the same window.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_BLUETOOTH) };
        }
    }

    /// The reader is gone: starts one again in a minute, if the limit allows.
    fn schedule_retry(&mut self, hwnd: HWND) {
        if self.timer_window.is_some() {
            return;
        }
        match next_step(State::Unavailable, self.retries) {
            Next::Retry => {
                pixel_shell::log::line(
                    "El lector de accesorios Bluetooth de la isla se ha detenido: se reintenta en un minuto",
                );
                // SAFETY: A one-shot timer on the island window; `disarm` and
                // `Drop` kill it.
                if unsafe { SetTimer(Some(hwnd), TIMER_BLUETOOTH, RETRY_MS, None) } != 0 {
                    self.timer_window = Some(hwnd);
                }
            }
            Next::GiveUp => pixel_shell::log::line(
                "El lector de accesorios Bluetooth de la isla sigue sin arrancar: se deja de reintentar",
            ),
            Next::Nothing => {}
        }
    }

    /// Starts the reader again now (the timer fired, or the PC woke up).
    fn relaunch(&mut self, hwnd: HWND) {
        self.disarm();
        if let Err(error) = self.launch(hwnd) {
            pixel_shell::log::line(&format!("{error:#}"));
            self.schedule_retry(hwnd);
        }
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        self.disarm();
    }
}

impl Default for Bluetooth {
    fn default() -> Self {
        Self::new()
    }
}

/// The accessories a reading lists, with their kind, and whether the reading
/// is usable. Only a ready, valid reading lists anything.
fn listing(snapshot: &Snapshot, language: Language) -> (bool, Vec<(Accessory, Kind)>) {
    if snapshot.state != State::Ready || !snapshot.valid() {
        return (false, Vec::new());
    }
    let mut found: Vec<(Accessory, Kind)> = snapshot
        .devices
        .iter()
        .map(|device| {
            (
                Accessory {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    percent: device.percent,
                },
                device.kind,
            )
        })
        .collect();
    for model in BluetoothModel::ALL {
        let Some(status) = snapshot.bluetooth.status(model) else {
            continue;
        };
        if !status.connected {
            continue;
        }
        let (id, name, kind) = match model {
            BluetoothModel::Sony => ("bluetooth:sony", "WH-1000XM5", Kind::Headset),
            BluetoothModel::AirPods => ("bluetooth:airpods", "AirPods Max", Kind::Headset),
            BluetoothModel::DualSense => (
                "bluetooth:dualsense",
                strings::bluetooth_devices(language).3,
                Kind::Gamepad,
            ),
        };
        found.push((
            Accessory {
                id: id.to_owned(),
                name: name.to_owned(),
                percent: status.percent,
            },
            kind,
        ));
    }
    (true, found)
}

/// Whether the reading is ready and the accessories it lists.
#[cfg(test)]
fn accessories_of(snapshot: &Snapshot, language: Language) -> (bool, Vec<Accessory>) {
    let (ready, found) = listing(snapshot, language);
    (ready, found.into_iter().map(|(item, _)| item).collect())
}

fn glyph_of(kind: Option<Kind>) -> char {
    match kind {
        Some(Kind::Mouse) => glyph::MOUSE,
        Some(Kind::Headset) => glyph::HEADSET,
        Some(Kind::Gamepad) => glyph::GAMEPAD,
        None => glyph::BLUETOOTH,
    }
}

fn toast_for(accessory: &Accessory, link: Link, kind: Option<Kind>, text: &Strings) -> Toast {
    let body = match (link, accessory.percent) {
        (Link::Connected, Some(percent)) => format!("{} · {percent} %", text.island_connected),
        (Link::Connected, None) => text.island_connected.to_owned(),
        (Link::Disconnected, _) => text.island_disconnected.to_owned(),
    };
    Toast {
        key: KEY_BLUETOOTH,
        priority: PRIORITY_HUD,
        duration_ms: TOAST_MS,
        size: ToastSize::Hud,
        icon: Icon::Glyph(glyph_of(kind)),
        title: accessory.name.clone(),
        body,
        meter: None,
        indicator: None,
        open_tab: None,
        log: false,
    }
}

impl Module for Bluetooth {
    fn start(&mut self, cx: &mut Cx) -> Result<()> {
        self.launch(cx.shared.hwnd)
    }

    fn message(&mut self, msg: u32, w: WPARAM, _l: LPARAM, cx: &mut Cx) -> Result<()> {
        let hwnd = cx.shared.hwnd;
        if (msg == WM_TIMER && w.0 == TIMER_BLUETOOTH)
            || (msg == WM_POWERBROADCAST && RESUMED.contains(&w.0))
        {
            // Waking up always starts a fresh reader, with a fresh count.
            self.retries = if msg == WM_TIMER { self.retries + 1 } else { 0 };
            self.relaunch(hwnd);
            return Ok(());
        }
        if msg != MSG_ACCESSORIES {
            return Ok(());
        }
        let Some(monitor) = &self.monitor else {
            return Ok(());
        };
        let snapshot = monitor.snapshot();
        match snapshot.state {
            State::Ready => self.retries = 0,
            State::Unavailable => self.schedule_retry(hwnd),
            _ => {}
        }
        let (ready, found) = listing(&snapshot, strings::language());
        for (item, kind) in &found {
            self.kinds.insert(item.id.clone(), *kind);
        }
        let devices: Vec<Accessory> = found.into_iter().map(|(item, _)| item).collect();
        // Seconds since `start`; the log only compares differences.
        let now = self.started.elapsed().as_secs();
        let text = strings::text();
        for (item, link) in self.log.observe(ready, &devices, now) {
            let kind = self.kinds.get(&item.id).copied();
            cx.effects
                .push(Effect::Toast(toast_for(&item, link, kind, text)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pixel_shell::accessories::{BluetoothDevices, Device};

    use super::*;
    use crate::strings::text_in;

    fn ready(devices: Vec<Device>, bluetooth: BluetoothDevices) -> Snapshot {
        Snapshot {
            state: State::Ready,
            devices,
            bluetooth,
            received_at: Some(1),
        }
    }

    fn mouse() -> Device {
        Device {
            id: "mouse-1".to_owned(),
            name: "Ratón".to_owned(),
            kind: Kind::Mouse,
            percent: Some(80),
            conflicting: false,
            active_audio: false,
        }
    }

    #[test]
    fn only_a_ready_reading_lists_accessories() {
        let loading = Snapshot::default();
        assert_eq!(accessories_of(&loading, Language::Es), (false, vec![]));

        let mut bluetooth = BluetoothDevices::default();
        bluetooth.observe(BluetoothModel::Sony, true, Some(60));
        bluetooth.observe(BluetoothModel::DualSense, false, None);
        let (ok, list) = accessories_of(&ready(vec![mouse()], bluetooth), Language::Es);
        assert!(ok);
        assert_eq!(list.len(), 2);
        assert_eq!(
            (list[0].name.as_str(), list[0].percent),
            ("Ratón", Some(80))
        );
        assert_eq!(
            (list[1].name.as_str(), list[1].percent),
            ("WH-1000XM5", Some(60))
        );
    }

    #[test]
    fn an_unavailable_reading_lists_nothing() {
        let mut snapshot = ready(vec![mouse()], BluetoothDevices::default());
        snapshot.state = State::Unavailable;
        assert_eq!(accessories_of(&snapshot, Language::Es), (false, vec![]));
    }

    #[test]
    fn the_gamepad_takes_its_name_from_the_language() {
        let mut bluetooth = BluetoothDevices::default();
        bluetooth.observe(BluetoothModel::DualSense, true, None);
        let snapshot = ready(vec![], bluetooth);
        let (_, es) = accessories_of(&snapshot, Language::Es);
        let (_, en) = accessories_of(&snapshot, Language::En);
        assert_eq!(es[0].name, "Mando DualSense");
        assert_eq!(en[0].name, "DualSense controller");
    }

    #[test]
    fn connection_toasts_name_the_device_and_its_battery() {
        let es = text_in(Language::Es);
        let mut headset = Accessory {
            id: "a".to_owned(),
            name: "Cascos".to_owned(),
            percent: Some(80),
        };
        let toast = toast_for(&headset, Link::Connected, Some(Kind::Headset), es);
        assert_eq!(toast.title, "Cascos");
        assert_eq!(toast.body, "Conectado · 80 %");
        assert_eq!((toast.duration_ms, toast.key), (3000, KEY_BLUETOOTH));
        assert!(matches!(toast.icon, Icon::Glyph(g) if g == glyph::HEADSET));
        assert_eq!((toast.priority, toast.log), (PRIORITY_HUD, false));

        headset.percent = None;
        let bare = toast_for(&headset, Link::Connected, Some(Kind::Headset), es);
        assert_eq!(bare.body, "Conectado");

        let gone = toast_for(&headset, Link::Disconnected, Some(Kind::Mouse), es);
        assert_eq!(gone.body, "Desconectado");
        assert!(matches!(gone.icon, Icon::Glyph(g) if g == glyph::MOUSE));
        assert_eq!(gone.key, KEY_BLUETOOTH);
    }

    #[test]
    fn an_unknown_kind_gets_the_bluetooth_glyph() {
        assert_eq!(glyph_of(None), glyph::BLUETOOTH);
        assert_eq!(glyph_of(Some(Kind::Gamepad)), glyph::GAMEPAD);
    }

    #[test]
    fn only_a_dead_reader_is_restarted_and_only_a_few_times() {
        for state in [State::Ready, State::Loading] {
            assert_eq!(next_step(state, 0), Next::Nothing);
        }
        for retries in 0..MAX_RETRIES {
            assert_eq!(next_step(State::Unavailable, retries), Next::Retry);
        }
        assert_eq!(next_step(State::Unavailable, MAX_RETRIES), Next::GiveUp);
        assert_eq!(next_step(State::Unavailable, u32::MAX), Next::GiveUp);
    }

    #[test]
    fn the_resume_codes_are_the_windows_ones() {
        use windows::Win32::UI::WindowsAndMessaging::{
            PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
        };
        assert_eq!(
            RESUMED,
            [
                PBT_APMRESUMESUSPEND as usize,
                PBT_APMRESUMEAUTOMATIC as usize
            ]
        );
    }

    #[test]
    fn the_reader_never_runs_its_usb_queries() {
        const { assert!(!MONITOR_VISIBLE) };
    }
}
