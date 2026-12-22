//! Platform-independent Quick Controls state, subpanels, and testable backend trait.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerMode {
    Battery,
    #[default]
    Balanced,
    Performance,
}

impl PowerMode {
    /// The mode the «recorrer los modos de energía» shortcut goes to: ahorro,
    /// equilibrado, rendimiento y vuelta al principio.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            PowerMode::Battery => PowerMode::Balanced,
            PowerMode::Balanced => PowerMode::Performance,
            PowerMode::Performance => PowerMode::Battery,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlsSubpanel {
    #[default]
    None,
    Wifi,
    Bluetooth,
    NightLight,
    AudioOutput,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub connected: bool,
    pub signal_percent: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BtDevice {
    pub name: String,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlsState {
    /// `None` when DDC/CI / WMI brightness is unavailable (`n/d`).
    pub brightness: Option<u8>,
    pub volume: u8,
    pub muted: bool,
    pub wifi_on: bool,
    pub wifi_ssid: Option<String>,
    pub bluetooth_on: bool,
    pub bluetooth_device: Option<String>,
    pub night_light_on: bool,
    /// Night light warmth intensity `0..=100` (higher = warmer).
    pub night_light_strength: u8,
    pub focus_assist_on: bool,
    pub output_name: String,
    pub power_mode: PowerMode,
    pub wifi_networks: Vec<WifiNetwork>,
    pub bt_devices: Vec<BtDevice>,
    pub audio_devices: Vec<AudioDevice>,
}

impl Default for ControlsState {
    fn default() -> Self {
        Self {
            brightness: None,
            volume: 50,
            muted: false,
            wifi_on: true,
            wifi_ssid: None,
            bluetooth_on: true,
            bluetooth_device: None,
            night_light_on: false,
            night_light_strength: 50,
            focus_assist_on: false,
            output_name: "Altavoces".into(),
            power_mode: PowerMode::Balanced,
            wifi_networks: Vec::new(),
            bt_devices: Vec::new(),
            audio_devices: Vec::new(),
        }
    }
}

/// Hardware/OS abstraction for Quick Controls so unit tests and previews never
/// toggle real Wi-Fi, Bluetooth, night light, power mode, or audio.
pub trait ControlsBackend {
    fn snapshot(&mut self) -> ControlsState;
    fn set_brightness(&mut self, percent: u8) -> Option<u8>;
    fn set_volume(&mut self, percent: u8) -> u8;
    fn set_muted(&mut self, muted: bool) -> bool;
    fn set_wifi(&mut self, enabled: bool) -> bool;
    fn set_bluetooth(&mut self, enabled: bool) -> bool;
    fn set_night_light(&mut self, enabled: bool) -> bool;
    fn set_night_light_strength(&mut self, strength: u8) -> u8;
    fn set_focus_assist(&mut self, enabled: bool) -> bool;
    fn select_audio_output(&mut self, id: &str) -> Option<String>;
    fn cycle_audio_output(&mut self) -> Option<String>;
    fn set_power_mode(&mut self, mode: PowerMode) -> PowerMode;
    fn open_windows_settings(&mut self, uri: &str);
}

/// Pure in-memory test double for `ControlsBackend`.
#[derive(Clone, Debug, Default)]
pub struct MockControlsBackend {
    pub state: ControlsState,
    pub opened_uris: Vec<String>,
}

impl MockControlsBackend {
    #[must_use]
    pub fn with_sample_data() -> Self {
        Self {
            state: ControlsState {
                brightness: Some(72),
                volume: 64,
                muted: false,
                wifi_on: true,
                wifi_ssid: Some("FibraCasa_5G".into()),
                bluetooth_on: true,
                bluetooth_device: Some("Auriculares BT".into()),
                night_light_on: false,
                night_light_strength: 45,
                focus_assist_on: false,
                output_name: "Monitor UHD".into(),
                power_mode: PowerMode::Balanced,
                wifi_networks: vec![
                    WifiNetwork {
                        ssid: "FibraCasa_5G".into(),
                        connected: true,
                        signal_percent: 92,
                    },
                    WifiNetwork {
                        ssid: "Oficina".into(),
                        connected: false,
                        signal_percent: 68,
                    },
                ],
                bt_devices: vec![
                    BtDevice {
                        name: "Auriculares BT".into(),
                        connected: true,
                    },
                    BtDevice {
                        name: "Mando inalámbrico".into(),
                        connected: false,
                    },
                ],
                audio_devices: vec![
                    AudioDevice {
                        id: "dev-1".into(),
                        name: "Monitor UHD".into(),
                        active: true,
                    },
                    AudioDevice {
                        id: "dev-2".into(),
                        name: "Auriculares USB".into(),
                        active: false,
                    },
                ],
            },
            opened_uris: Vec::new(),
        }
    }
}

impl ControlsBackend for MockControlsBackend {
    fn snapshot(&mut self) -> ControlsState {
        self.state.clone()
    }

    fn set_brightness(&mut self, percent: u8) -> Option<u8> {
        let v = percent.min(100);
        self.state.brightness = Some(v);
        Some(v)
    }

    fn set_volume(&mut self, percent: u8) -> u8 {
        let v = percent.min(100);
        self.state.volume = v;
        if v > 0 {
            self.state.muted = false;
        }
        v
    }

    fn set_muted(&mut self, muted: bool) -> bool {
        self.state.muted = muted;
        muted
    }

    fn set_wifi(&mut self, enabled: bool) -> bool {
        self.state.wifi_on = enabled;
        enabled
    }

    fn set_bluetooth(&mut self, enabled: bool) -> bool {
        self.state.bluetooth_on = enabled;
        enabled
    }

    fn set_night_light(&mut self, enabled: bool) -> bool {
        self.state.night_light_on = enabled;
        enabled
    }

    fn set_night_light_strength(&mut self, strength: u8) -> u8 {
        let v = strength.min(100);
        self.state.night_light_strength = v;
        v
    }

    fn set_focus_assist(&mut self, enabled: bool) -> bool {
        self.state.focus_assist_on = enabled;
        enabled
    }

    fn select_audio_output(&mut self, id: &str) -> Option<String> {
        let mut chosen = None;
        for dev in &mut self.state.audio_devices {
            dev.active = dev.id == id;
            if dev.active {
                chosen = Some(dev.name.clone());
            }
        }
        if let Some(ref name) = chosen {
            self.state.output_name = name.clone();
        }
        chosen
    }

    fn cycle_audio_output(&mut self) -> Option<String> {
        if self.state.audio_devices.is_empty() {
            return None;
        }
        let cur = self
            .state
            .audio_devices
            .iter()
            .position(|d| d.active)
            .unwrap_or(0);
        let next = (cur + 1) % self.state.audio_devices.len();
        let next_id = self.state.audio_devices[next].id.clone();
        self.select_audio_output(&next_id)
    }

    fn set_power_mode(&mut self, mode: PowerMode) -> PowerMode {
        self.state.power_mode = mode;
        mode
    }

    fn open_windows_settings(&mut self, uri: &str) {
        self.opened_uris.push(uri.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_controls_backend_updates_every_control_without_touching_os() {
        let mut backend = MockControlsBackend::with_sample_data();
        assert_eq!(backend.set_brightness(85), Some(85));
        assert_eq!(backend.set_volume(40), 40);
        assert!(backend.set_muted(true));
        assert!(!backend.set_wifi(false));
        assert!(!backend.set_bluetooth(false));
        assert!(backend.set_night_light(true));
        assert_eq!(backend.set_night_light_strength(80), 80);
        assert!(backend.set_focus_assist(true));
        assert_eq!(
            backend.cycle_audio_output(),
            Some("Auriculares USB".to_owned())
        );
        assert_eq!(
            backend.set_power_mode(PowerMode::Performance),
            PowerMode::Performance
        );
        let snap = backend.snapshot();
        assert_eq!(snap.brightness, Some(85));
        assert_eq!(snap.volume, 40);
        assert!(snap.muted);
        assert!(!snap.wifi_on);
        assert!(!snap.bluetooth_on);
        assert!(snap.night_light_on);
        assert_eq!(snap.night_light_strength, 80);
        assert!(snap.focus_assist_on);
        assert_eq!(snap.output_name, "Auriculares USB");
        assert_eq!(snap.power_mode, PowerMode::Performance);
    }

    #[test]
    fn the_power_shortcut_goes_round_the_three_modes() {
        let mut mode = PowerMode::Battery;
        let mut seen = Vec::new();
        for _ in 0..4 {
            mode = mode.next();
            seen.push(mode);
        }
        assert_eq!(
            seen,
            [
                PowerMode::Balanced,
                PowerMode::Performance,
                PowerMode::Battery,
                PowerMode::Balanced
            ]
        );
    }
}
