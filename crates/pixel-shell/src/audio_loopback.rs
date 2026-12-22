//! WASAPI loopback capture for the island music visualizer.

use std::{
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicIsize, Ordering},
    },
    thread,
    time::Duration,
};

use pixel_core::island::spectrum::{self, Analyzer, BANDS};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
            IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
            WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::GUID,
};

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

const BUFFER_DURATION_100NS: i64 = 2_000_000; // 200 ms
const PASS_INTERVAL: Duration = Duration::from_millis(33);
const RETRY_WAIT: Duration = Duration::from_millis(2_000);
const DEVICE_CHECK_PASSES: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SampleFormat {
    Float32,
    Int16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Park,
    Capture,
    Reopen,
    Wait(Duration),
}

fn format_of(tag: u16, bits_per_sample: u16, sub_format: Option<GUID>) -> Option<SampleFormat> {
    match tag {
        WAVE_FORMAT_IEEE_FLOAT if bits_per_sample == 32 => Some(SampleFormat::Float32),
        WAVE_FORMAT_PCM if bits_per_sample == 16 => Some(SampleFormat::Int16),
        WAVE_FORMAT_EXTENSIBLE => match sub_format {
            Some(guid) if guid == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits_per_sample == 32 => {
                Some(SampleFormat::Float32)
            }
            Some(guid) if guid == KSDATAFORMAT_SUBTYPE_PCM && bits_per_sample == 16 => {
                Some(SampleFormat::Int16)
            }
            _ => None,
        },
        _ => None,
    }
}

fn mono(bytes: &[u8], format: SampleFormat, channels: u16) -> Vec<f32> {
    let ch = usize::from(channels);
    if ch == 0 {
        return Vec::new();
    }
    let scale = 1.0 / ch as f32;
    match format {
        SampleFormat::Float32 => {
            let frame_bytes = ch * 4;
            if frame_bytes == 0 {
                return Vec::new();
            }
            bytes
                .chunks_exact(frame_bytes)
                .map(|frame| {
                    let sum: f32 = frame
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|&sample| f32::from_le_bytes(sample))
                        .sum();
                    sum * scale
                })
                .collect()
        }
        SampleFormat::Int16 => {
            let frame_bytes = ch * 2;
            if frame_bytes == 0 {
                return Vec::new();
            }
            let norm = 1.0 / 32768.0;
            bytes
                .chunks_exact(frame_bytes)
                .map(|frame| {
                    let sum: f32 = frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&sample| f32::from(i16::from_le_bytes(sample)) * norm)
                        .sum();
                    sum * scale
                })
                .collect()
        }
    }
}

fn silence_for(sample_rate: u32) -> Vec<f32> {
    vec![0.0; (sample_rate as usize * 33) / 1000]
}

fn next_step(active: bool, capture_failed: bool, device_changed: bool) -> Step {
    if !active {
        Step::Park
    } else if capture_failed {
        Step::Wait(RETRY_WAIT)
    } else if device_changed {
        Step::Reopen
    } else {
        Step::Capture
    }
}

fn device_changed(opened: Option<&str>, current: Option<&str>) -> bool {
    match (opened, current) {
        (Some(a), Some(b)) => a != b,
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => false,
    }
}

struct Shared {
    active: bool,
    stop: bool,
}

pub struct Loopback {
    state: Arc<(Mutex<Shared>, Condvar)>,
    window: Arc<AtomicIsize>,
}

impl Loopback {
    #[must_use]
    pub fn start(window: isize, message: u32) -> Option<Self> {
        let state = Arc::new((
            Mutex::new(Shared {
                active: false,
                stop: false,
            }),
            Condvar::new(),
        ));
        let window = Arc::new(AtomicIsize::new(window));
        let (worker_state, worker_window) = (Arc::clone(&state), Arc::clone(&window));
        thread::Builder::new()
            .name("pixel-isla-loopback".into())
            .spawn(move || worker(&worker_window, message, &worker_state))
            .ok()?;
        Some(Self { state, window })
    }

    pub fn set_active(&self, active: bool) {
        let (lock, condvar) = &*self.state;
        let mut shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.active != active {
            shared.active = active;
            condvar.notify_all();
        }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        // Never join here: the worker may be inside a WASAPI call that takes
        // seconds on a waking or lost device, and this is the UI thread.
        self.window.store(0, Ordering::Release);
        let (lock, condvar) = &*self.state;
        let mut shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
        shared.stop = true;
        condvar.notify_all();
    }
}

/// Whether the bars were lit; leaves them flat so that silence is sent once.
fn put_out(last_sent: &mut [u8; BANDS]) -> bool {
    std::mem::take(last_sent) != [0; BANDS]
}

fn post_levels(window: &AtomicIsize, message: u32, levels: [u8; BANDS]) {
    let window = window.load(Ordering::Acquire);
    if window == 0 {
        return;
    }
    // SAFETY: Posts a value-only message; a destroyed window ignores it.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut _)),
            message,
            WPARAM(spectrum::pack(levels)),
            LPARAM(0),
        );
    }
}

fn default_device_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
    // SAFETY: COM calls on live objects; the returned string is freed with CoTaskMemFree.
    unsafe {
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let raw = device.GetId().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        id
    }
}

struct Capture {
    device_id: String,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: SampleFormat,
    channels: u16,
    sample_rate: u32,
    bytes_per_frame: usize,
    analyzer: Analyzer,
    passes: u32,
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: Stops the active loopback stream before releasing the COM object.
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

impl Capture {
    fn open(enumerator: &IMMDeviceEnumerator) -> Option<Self> {
        // SAFETY: COM is initialized in MTA on this thread; mix_format is freed before returning.
        unsafe {
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let raw_id = device.GetId().ok()?;
            let device_id = raw_id.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw_id.0.cast()));

            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).ok()?;
            let mix_ptr = client.GetMixFormat().ok()?;
            if mix_ptr.is_null() {
                return None;
            }
            let parsed = parse_wave_format(mix_ptr);
            let init_ok = parsed.is_some()
                && client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        BUFFER_DURATION_100NS,
                        0,
                        mix_ptr,
                        None,
                    )
                    .is_ok();
            CoTaskMemFree(Some(mix_ptr.cast()));

            let (format, channels, sample_rate) = parsed?;
            if !init_ok || channels == 0 || sample_rate == 0 {
                return None;
            }
            let capture: IAudioCaptureClient = client.GetService().ok()?;
            client.Start().ok()?;

            let bytes_per_sample = match format {
                SampleFormat::Float32 => 4,
                SampleFormat::Int16 => 2,
            };
            Some(Self {
                device_id,
                client,
                capture,
                format,
                channels,
                sample_rate,
                bytes_per_frame: usize::from(channels) * bytes_per_sample,
                analyzer: Analyzer::new(sample_rate),
                passes: 0,
            })
        }
    }

    fn drain(&mut self) -> Result<Option<[u8; BANDS]>, ()> {
        let mut latest = None;
        let mut had_packets = false;

        loop {
            // SAFETY: Live WASAPI capture client on its MTA thread.
            let next_frames = unsafe { self.capture.GetNextPacketSize() }.map_err(|_| ())?;
            if next_frames == 0 {
                break;
            }
            had_packets = true;
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            // SAFETY: `data` is valid until `ReleaseBuffer` is called below.
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .map_err(|_| ())?;
            }
            let samples = if frames == 0 {
                Vec::new()
            } else if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                vec![0.0f32; frames as usize]
            } else {
                let byte_len = (frames as usize).saturating_mul(self.bytes_per_frame);
                // SAFETY: WASAPI guarantees `frames * bytes_per_frame` readable bytes until ReleaseBuffer.
                let slice = unsafe { std::slice::from_raw_parts(data, byte_len) };
                mono(slice, self.format, self.channels)
            };
            // SAFETY: Matches the successful `GetBuffer` call above.
            let released = unsafe { self.capture.ReleaseBuffer(frames) };
            if !samples.is_empty()
                && let Some(levels) = self.analyzer.push(&samples)
            {
                latest = Some(levels);
            }
            released.map_err(|_| ())?;
        }

        Ok(end_pass(
            &mut self.analyzer,
            self.sample_rate,
            had_packets,
            latest,
        ))
    }
}

/// Loopback delivers no packets while nothing plays: such a pass is silence.
fn end_pass(
    analyzer: &mut Analyzer,
    sample_rate: u32,
    had_packets: bool,
    latest: Option<[u8; BANDS]>,
) -> Option<[u8; BANDS]> {
    if had_packets {
        return latest;
    }
    analyzer.push(&silence_for(sample_rate)).or(latest)
}

/// # Safety
/// `ptr` must point to a valid `WAVEFORMATEX` returned by `IAudioClient::GetMixFormat`.
pub(crate) unsafe fn parse_wave_format(
    ptr: *const WAVEFORMATEX,
) -> Option<(SampleFormat, u16, u32)> {
    // SAFETY: Caller guarantees `ptr` is valid for reading `WAVEFORMATEX` (and
    // `WAVEFORMATEXTENSIBLE` when `wFormatTag == WAVE_FORMAT_EXTENSIBLE` and `cbSize >= 22`).
    unsafe {
        let header = ptr.read_unaligned();
        let sub_format = if header.wFormatTag == WAVE_FORMAT_EXTENSIBLE && header.cbSize >= 22 {
            let ext = ptr.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned();
            Some(ext.SubFormat)
        } else {
            None
        };
        let format = format_of(header.wFormatTag, header.wBitsPerSample, sub_format)?;
        Some((format, header.nChannels, header.nSamplesPerSec))
    }
}

fn worker(window: &AtomicIsize, message: u32, state: &(Mutex<Shared>, Condvar)) {
    crate::power::set_thread_efficiency(true);
    // SAFETY: Initializes MTA COM on this dedicated worker thread; balanced before exit.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }

    worker_loop(window, message, state);

    // SAFETY: Balances `CoInitializeEx` after all COM objects have been dropped.
    unsafe { CoUninitialize() };
}

fn worker_loop(window: &AtomicIsize, message: u32, state: &(Mutex<Shared>, Condvar)) {
    let (lock, condvar) = state;
    // SAFETY: COM is initialized in MTA on this thread.
    let Ok(enumerator) = (unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }) else {
        return;
    };

    let mut capture: Option<Capture> = None;
    let mut last_sent = [0u8; BANDS];
    let mut was_active = false;

    loop {
        let active = {
            let shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.stop {
                break;
            }
            shared.active
        };

        if !active {
            capture = None;
            if was_active {
                last_sent = [0u8; BANDS];
                post_levels(window, message, last_sent);
                was_active = false;
            }
            let mut shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
            while !shared.stop && !shared.active {
                shared = condvar.wait(shared).unwrap_or_else(PoisonError::into_inner);
            }
            if shared.stop {
                break;
            }
            continue;
        }

        was_active = true;
        let mut capture_failed = false;
        let mut changed = false;

        if capture.is_none() {
            capture = Capture::open(&enumerator);
            if capture.is_none() {
                capture_failed = true;
            }
        }

        if let Some(active_capture) = capture.as_mut() {
            match active_capture.drain() {
                Ok(Some(levels)) if levels != last_sent => {
                    last_sent = levels;
                    post_levels(window, message, levels);
                }
                Ok(_) => {}
                Err(()) => {
                    capture_failed = true;
                }
            }
            if !capture_failed {
                active_capture.passes += 1;
                if active_capture.passes >= DEVICE_CHECK_PASSES {
                    active_capture.passes = 0;
                    let current = default_device_id(&enumerator);
                    changed = device_changed(Some(&active_capture.device_id), current.as_deref());
                }
            }
        }

        let current_active = {
            let shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
            if shared.stop {
                break;
            }
            shared.active
        };

        match next_step(current_active, capture_failed, changed) {
            Step::Park => {
                capture = None;
            }
            Step::Reopen => {
                capture = None;
            }
            Step::Wait(delay) => {
                capture = None;
                // The bars would otherwise stay frozen until the device returns.
                if put_out(&mut last_sent) {
                    post_levels(window, message, last_sent);
                }
                let shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if !shared.stop && shared.active {
                    let _ = condvar.wait_timeout(shared, delay);
                }
            }
            Step::Capture => {
                let shared = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if !shared.stop && shared.active {
                    let _ = condvar.wait_timeout(shared, PASS_INTERVAL);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn stereo_float_is_averaged() {
        let samples = [1.0f32, 0.0, 0.5, 0.5];
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(mono(&bytes, SampleFormat::Float32, 2), vec![0.5, 0.5]);
    }

    #[test]
    fn int16_is_scaled_to_unit() {
        let samples = [i16::MAX, i16::MIN];
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let out = mono(&bytes, SampleFormat::Int16, 1);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 1.0).abs() < 0.001);
        assert!((out[1] + 1.0).abs() < 0.001);
    }

    #[test]
    fn an_unknown_format_gives_nothing() {
        assert_eq!(format_of(0x55, 16, None), None);
        assert_eq!(format_of(WAVE_FORMAT_EXTENSIBLE, 32, None), None);
    }

    #[test]
    fn a_failed_capture_waits_before_retrying() {
        assert_eq!(
            next_step(true, true, false),
            Step::Wait(Duration::from_millis(2_000))
        );
        assert_eq!(
            next_step(true, true, true),
            Step::Wait(Duration::from_millis(2_000))
        );
        assert_eq!(next_step(true, false, false), Step::Capture);
        assert_eq!(next_step(false, false, false), Step::Park);
        assert_eq!(next_step(false, true, true), Step::Park);
    }

    #[test]
    fn a_new_default_device_reopens_the_capture() {
        assert_eq!(next_step(true, false, true), Step::Reopen);
        assert!(device_changed(Some("a"), Some("b")));
        assert!(device_changed(Some("a"), None));
        assert!(!device_changed(Some("a"), Some("a")));
    }

    #[test]
    fn a_pass_without_packets_counts_as_silence() {
        let silence = silence_for(48_000);
        assert_eq!(silence.len(), 1584);
        assert!(silence.iter().all(|&s| s == 0.0));

        let mut analyzer = Analyzer::new(48_000);
        let tone: Vec<f32> = (0..spectrum::WINDOW)
            .map(|i| 0.8 * (2.0 * PI * 100.0 * i as f32 / 48_000.0).sin())
            .collect();
        let lit = analyzer.push(&tone);
        assert!(matches!(lit, Some(l) if l[0] >= 3));

        let mut last = None;
        for _ in 0..4 {
            last = end_pass(&mut analyzer, 48_000, false, None);
        }
        assert_eq!(last, Some([0; BANDS]));
        assert_eq!(
            end_pass(&mut analyzer, 48_000, true, Some([1; BANDS])),
            Some([1; BANDS])
        );
    }

    #[test]
    fn a_failed_capture_puts_the_bars_out_once() {
        let mut last_sent = [3; BANDS];
        assert!(put_out(&mut last_sent));
        assert_eq!(last_sent, [0; BANDS]);
        assert!(!put_out(&mut last_sent));
    }

    #[test]
    #[ignore = "Captura el audio del sistema"]
    fn loopback_starts_and_stops() {
        let Some(loopback) = Loopback::start(0, 0) else {
            panic!("loopback thread should start");
        };
        loopback.set_active(true);
        thread::sleep(Duration::from_millis(100));
        loopback.set_active(false);
    }
}
