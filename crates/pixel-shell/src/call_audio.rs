//! Call helpers for the island: default device names, microphone state, who is
//! using the microphone and a short microphone level test.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{HWND, LPARAM, WPARAM},
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AudioSessionDisconnectReason,
            AudioSessionState, AudioSessionStateActive, EDataFlow, Endpoints::IAudioEndpointVolume,
            IAudioCaptureClient, IAudioClient, IAudioSessionControl, IAudioSessionControl2,
            IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionManager2,
            IAudioSessionNotification, IAudioSessionNotification_Impl, IMMDevice,
            IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole, eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize, STGM_READ,
            },
            Diagnostics::Debug::MessageBeep,
            Threading::GetCurrentProcessId,
        },
        UI::{
            Shell::PropertiesSystem::IPropertyStore,
            WindowsAndMessaging::{MB_ICONASTERISK, PostMessageW},
        },
    },
    core::{BOOL, GUID, Interface, PCWSTR, Ref, Result, implement},
};

use crate::audio_loopback::{SampleFormat, parse_wave_format};

/// Friendly names of the default output and input devices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallDevices {
    pub output: Option<String>,
    pub input: Option<String>,
    /// Mute state of the default microphone (`None` without a microphone).
    pub mic_muted: Option<bool>,
}

fn default_device(flow: EDataFlow) -> Option<IMMDevice> {
    // SAFETY: Standard Core Audio enumeration on a COM-initialised thread.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        enumerator.GetDefaultAudioEndpoint(flow, eConsole).ok()
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: The property store and the PROPVARIANT string live until the end of the call.
    unsafe {
        let store: IPropertyStore = device.OpenPropertyStore(STGM_READ).ok()?;
        let value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let text = windows::core::PCWSTR(value.Anonymous.Anonymous.Anonymous.pwszVal.0)
            .to_string()
            .ok();
        let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(
            &value as *const _ as *mut _,
        );
        text.filter(|name| !name.trim().is_empty())
    }
}

/// Reads the default output/input names and the microphone mute state.
#[must_use]
pub fn devices() -> CallDevices {
    let output = default_device(eRender).and_then(|d| friendly_name(&d));
    let capture = default_device(eCapture);
    let input = capture.as_ref().and_then(friendly_name);
    let mic_muted = capture.as_ref().and_then(|device| {
        // SAFETY: Activating the endpoint volume on a live device.
        unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            volume.GetMute().ok().map(|m| m.as_bool())
        }
    });
    CallDevices {
        output,
        input,
        mic_muted,
    }
}

/// Whether another process holds the default microphone open and is capturing.
/// This is what a call (Teams, Zoom, Meet, Discord…) looks like from outside.
#[must_use]
pub fn mic_in_use_by_other_app() -> bool {
    let Some(device) = default_device(eCapture) else {
        return false;
    };
    // SAFETY: Session enumeration on a live endpoint; every COM object is released by drop.
    unsafe {
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return false;
        };
        let Ok(sessions) = manager.GetSessionEnumerator() else {
            return false;
        };
        let count = sessions.GetCount().unwrap_or(0);
        let own = GetCurrentProcessId();
        for i in 0..count {
            let Ok(control) = sessions.GetSession(i) else {
                continue;
            };
            if control.GetState().ok() != Some(AudioSessionStateActive) {
                continue;
            }
            let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                continue;
            };
            if control2.IsSystemSoundsSession().0 == 0 {
                continue;
            }
            let pid = control2.GetProcessId().unwrap_or(0);
            if pid != 0 && pid != own {
                return true;
            }
        }
        false
    }
}

/// Plays the standard Windows notification sound on the default output.
pub fn play_output_test() {
    // SAFETY: Value-only call; it plays asynchronously through the default device.
    unsafe {
        let _ = MessageBeep(MB_ICONASTERISK);
    }
}

/// Peak (0..=1) of a block of little-endian samples.
#[must_use]
pub(crate) fn peak_of(bytes: &[u8], format: SampleFormat) -> f32 {
    match format {
        SampleFormat::Float32 => bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&s| f32::from_le_bytes(s).abs())
            .fold(0.0, f32::max)
            .min(1.0),
        SampleFormat::Int16 => bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&s| f32::from(i16::from_le_bytes(s)).abs() / 32768.0)
            .fold(0.0, f32::max)
            .min(1.0),
    }
}

fn notify(window: isize, message: u32) {
    // SAFETY: Posts a value-only message to our own window; a destroyed one ignores it.
    unsafe {
        let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
    }
}

#[implement(IAudioSessionEvents)]
struct SessionEvents {
    window: isize,
    message: u32,
}

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(&self, _name: &PCWSTR, _context: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _path: &PCWSTR, _context: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(
        &self,
        _volume: f32,
        _mute: BOOL,
        _context: *const GUID,
    ) -> Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(
        &self,
        _count: u32,
        _volumes: *const f32,
        _changed: u32,
        _context: *const GUID,
    ) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _param: *const GUID, _context: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _state: AudioSessionState) -> Result<()> {
        notify(self.window, self.message);
        Ok(())
    }
    fn OnSessionDisconnected(&self, _reason: AudioSessionDisconnectReason) -> Result<()> {
        notify(self.window, self.message);
        Ok(())
    }
}

/// A session control kept alive so its events keep arriving.
struct Kept(IAudioSessionControl);
// SAFETY: Core Audio session controls are free-threaded; they are only registered
// and unregistered, never used for anything thread-affine.
unsafe impl Send for Kept {}

#[implement(IAudioSessionNotification)]
struct NewSession {
    window: isize,
    message: u32,
    events: IAudioSessionEvents,
    kept: Arc<Mutex<Vec<Kept>>>,
}

impl IAudioSessionNotification_Impl for NewSession_Impl {
    fn OnSessionCreated(&self, session: Ref<'_, IAudioSessionControl>) -> Result<()> {
        if let Ok(control) = session.ok() {
            // SAFETY: Registers our callback; balanced in `CallWatch::drop`.
            unsafe {
                let _ = control.RegisterAudioSessionNotification(&self.events);
            }
            if let Ok(mut kept) = self.kept.lock() {
                kept.push(Kept(control.clone()));
            }
        }
        notify(self.window, self.message);
        Ok(())
    }
}

/// Wakes the island when an app opens, uses or closes the default microphone.
/// Event driven: nothing runs while no call starts or ends (0 ms in idle).
pub struct CallWatch {
    manager: IAudioSessionManager2,
    notification: IAudioSessionNotification,
    events: IAudioSessionEvents,
    kept: Arc<Mutex<Vec<Kept>>>,
}

impl CallWatch {
    #[must_use]
    pub fn new(window: isize, message: u32) -> Option<Self> {
        let device = default_device(eCapture)?;
        // SAFETY: Core Audio session manager on a COM-initialised thread; balanced in `Drop`.
        unsafe {
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
            let events: IAudioSessionEvents = SessionEvents { window, message }.into();
            let kept = Arc::new(Mutex::new(Vec::new()));
            if let Ok(sessions) = manager.GetSessionEnumerator() {
                for i in 0..sessions.GetCount().unwrap_or(0) {
                    if let Ok(control) = sessions.GetSession(i) {
                        let _ = control.RegisterAudioSessionNotification(&events);
                        if let Ok(mut list) = kept.lock() {
                            list.push(Kept(control));
                        }
                    }
                }
            }
            let notification: IAudioSessionNotification = NewSession {
                window,
                message,
                events: events.clone(),
                kept: Arc::clone(&kept),
            }
            .into();
            manager.RegisterSessionNotification(&notification).ok()?;
            Some(Self {
                manager,
                notification,
                events,
                kept,
            })
        }
    }
}

impl Drop for CallWatch {
    fn drop(&mut self) {
        // SAFETY: Matches the registrations made in `new` and `OnSessionCreated`.
        unsafe {
            let _ = self
                .manager
                .UnregisterSessionNotification(&self.notification);
            if let Ok(mut list) = self.kept.lock() {
                for kept in list.drain(..) {
                    let _ = kept.0.UnregisterAudioSessionNotification(&self.events);
                }
            }
        }
    }
}
const TEST_SECONDS: u64 = 4;

/// A short microphone level test running on its own thread.
pub struct MicTest {
    peak_bits: Arc<AtomicU32>,
    done: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    started: Instant,
}

impl MicTest {
    /// Opens the default microphone for a few seconds. Nothing is recorded or saved:
    /// only the loudest sample of each pass is kept.
    #[must_use]
    pub fn start() -> Self {
        let peak_bits = Arc::new(AtomicU32::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let (p, d, f) = (peak_bits.clone(), done.clone(), failed.clone());
        let spawned = thread::Builder::new()
            .name("pixel-isla-mic-test".into())
            .spawn(move || {
                // SAFETY: Balanced with the CoUninitialize below on this thread.
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                if !run_test(&p) {
                    f.store(true, Ordering::Release);
                }
                d.store(true, Ordering::Release);
                if com {
                    // SAFETY: Matches the successful CoInitializeEx.
                    unsafe { CoUninitialize() };
                }
            })
            .is_ok();
        if !spawned {
            failed.store(true, Ordering::Release);
            done.store(true, Ordering::Release);
        }
        Self {
            peak_bits,
            done,
            failed,
            started: Instant::now(),
        }
    }

    /// Latest level, 0..=1.
    #[must_use]
    pub fn level(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// The microphone could not be opened (busy, denied or missing).
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

fn run_test(peak: &AtomicU32) -> bool {
    // SAFETY: COM is initialised on this thread; the mix format is freed before returning.
    unsafe {
        let Some(device) = default_device(eCapture) else {
            return false;
        };
        let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) else {
            return false;
        };
        let Ok(mix) = client.GetMixFormat() else {
            return false;
        };
        if mix.is_null() {
            return false;
        }
        let parsed = parse_wave_format(mix);
        let init = parsed.is_some()
            && client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, mix, None)
                .is_ok();
        CoTaskMemFree(Some(mix.cast()));
        let Some((format, channels, _)) = parsed else {
            return false;
        };
        if !init || channels == 0 {
            return false;
        }
        let Ok(capture) = client.GetService::<IAudioCaptureClient>() else {
            return false;
        };
        let bytes_per_sample = match format {
            SampleFormat::Float32 => 4,
            SampleFormat::Int16 => 2,
        };
        let bytes_per_frame = usize::from(channels) * bytes_per_sample;
        if client.Start().is_err() {
            return false;
        }
        let end = Instant::now() + Duration::from_secs(TEST_SECONDS);
        while Instant::now() < end {
            thread::sleep(Duration::from_millis(60));
            let mut loudest = 0.0f32;
            while capture.GetNextPacketSize().unwrap_or(0) > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                if capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .is_err()
                {
                    let _ = client.Stop();
                    return false;
                }
                if frames > 0
                    && !data.is_null()
                    && flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) == 0
                {
                    let len = (frames as usize).saturating_mul(bytes_per_frame);
                    let bytes = std::slice::from_raw_parts(data, len);
                    loudest = loudest.max(peak_of(bytes, format));
                }
                let _ = capture.ReleaseBuffer(frames);
            }
            peak.store(loudest.to_bits(), Ordering::Release);
        }
        let _ = client.Stop();
        peak.store(0f32.to_bits(), Ordering::Release);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_reads_both_sample_formats() {
        let float: Vec<u8> = [0.1f32, -0.5, 0.25]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert!((peak_of(&float, SampleFormat::Float32) - 0.5).abs() < 1e-6);
        let int: Vec<u8> = [1000i16, -16384, 200]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert!((peak_of(&int, SampleFormat::Int16) - 0.5).abs() < 1e-4);
        assert!(peak_of(&[], SampleFormat::Int16).abs() < f32::EPSILON);
    }
}
