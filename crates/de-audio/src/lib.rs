//! Embedded sound bank, voice mixer, and `cpal` output for the overlay daemon.

pub mod wav;

mod mixer;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use de_core::types::{SoundEvent, SoundEventKind};
use wav::WavClip;

use crate::mixer::Mixer;

const DEFAULT_VOLUME: f32 = 0.85;
const OUTPUT_START_TIMEOUT: Duration = Duration::from_secs(3);

/// Three variants per bank, indexed by [`SoundEventKind`].
const EMBEDDED_BANKS: [[&[u8]; 3]; 5] = [
    [
        include_bytes!("../../../assets/sounds/icicle_snap_1.wav"),
        include_bytes!("../../../assets/sounds/icicle_snap_2.wav"),
        include_bytes!("../../../assets/sounds/icicle_snap_3.wav"),
    ],
    [
        include_bytes!("../../../assets/sounds/icicle_shatter_1.wav"),
        include_bytes!("../../../assets/sounds/icicle_shatter_2.wav"),
        include_bytes!("../../../assets/sounds/icicle_shatter_3.wav"),
    ],
    [
        include_bytes!("../../../assets/sounds/snow_brush_1.wav"),
        include_bytes!("../../../assets/sounds/snow_brush_2.wav"),
        include_bytes!("../../../assets/sounds/snow_brush_3.wav"),
    ],
    [
        include_bytes!("../../../assets/sounds/firework_burst_1.wav"),
        include_bytes!("../../../assets/sounds/firework_burst_2.wav"),
        include_bytes!("../../../assets/sounds/firework_burst_3.wav"),
    ],
    [
        include_bytes!("../../../assets/sounds/snow_burst_1.wav"),
        include_bytes!("../../../assets/sounds/snow_burst_2.wav"),
        include_bytes!("../../../assets/sounds/snow_burst_3.wav"),
    ],
];

/// Decoded WAV clips grouped by [`SoundEventKind`].
pub(crate) struct Banks {
    clips: [Vec<Arc<WavClip>>; 5],
}

impl Banks {
    pub(crate) fn embedded() -> Self {
        let clips = std::array::from_fn(|bank| {
            EMBEDDED_BANKS[bank]
                .iter()
                .map(|bytes| {
                    let clip =
                        wav::parse_wav(bytes).expect("embedded WAV asset is valid 16-bit PCM");
                    Arc::new(clip)
                })
                .collect()
        });
        Self { clips }
    }

    pub(crate) fn clips(&self, kind: SoundEventKind) -> &[Arc<WavClip>] {
        &self.clips[mixer::bank_index(kind)]
    }
}

/// Returns CPAL output device names suitable for the settings dropdown.
/// Virtual ALSA plumbing (rate converters, dmix/dsnoop, OSS/JACK) is filtered
/// out; the caller always adds a separate "system default" entry.
pub fn output_device_names() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for device in devices {
        let Ok(name) = device.name() else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || is_ignored_output_name(name) {
            continue;
        }
        if !names
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(name))
        {
            names.push(name.to_string());
        }
    }
    names.sort_by_key(|name| name.to_ascii_lowercase());
    names
}

fn is_ignored_output_name(name: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        matches!(
            name,
            "default"
                | "pulse"
                | "pipewire"
                | "lavrate"
                | "samplerate"
                | "speexrate"
                | "speex"
                | "upmix"
                | "vdownmix"
                | "oss"
                | "jack"
        ) || name.starts_with("dmix:")
            || name.starts_with("dsnoop:")
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = name;
        false
    }
}

fn normalize_device(device: Option<String>) -> Option<String> {
    device.and_then(|name| {
        let trimmed = name.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

/// Owns the audio output thread and forwards sound events into the mixer.
pub struct SoundEngine {
    mixer: Arc<Mutex<Mixer>>,
    volume: Arc<AtomicU32>,
    device: Option<String>,
    audio: Option<AudioHandle>,
}

impl Default for SoundEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SoundEngine {
    pub fn new() -> Self {
        let mixer = Mixer::new(Banks::embedded(), 44_100);
        Self {
            mixer: Arc::new(Mutex::new(mixer)),
            volume: Arc::new(AtomicU32::new(DEFAULT_VOLUME.to_bits())),
            device: None,
            audio: None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.audio.is_some()
    }

    /// Starts or stops the output stream. Returns whether audio is now enabled.
    /// A missing/broken device logs a warning and leaves sound disabled.
    pub fn set_enabled(&mut self, enabled: bool) -> bool {
        if enabled {
            if self.audio.is_some() {
                return true;
            }
            match start_audio(
                Arc::clone(&self.mixer),
                Arc::clone(&self.volume),
                self.device.clone(),
            ) {
                Ok(handle) => {
                    self.audio = Some(handle);
                    tracing::info!(device = ?self.device, "Sound effects enabled");
                    true
                }
                Err(err) => {
                    tracing::warn!(error = %err, "Sound effects unavailable; continuing without audio");
                    false
                }
            }
        } else {
            self.stop_audio();
            false
        }
    }

    /// Changes the requested output device. Restarts the stream when audio is
    /// already enabled so the next event goes to the new device.
    pub fn set_device(&mut self, device: Option<String>) {
        let device = normalize_device(device);
        if self.device == device {
            return;
        }
        self.device = device;
        if self.audio.is_some() {
            self.stop_audio();
            self.set_enabled(true);
        }
    }

    pub fn set_volume(&self, volume: f32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            DEFAULT_VOLUME
        };
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    /// Queues an event; no-op while audio output is disabled or unavailable.
    pub fn play(&self, event: SoundEvent) {
        if self.audio.is_none() {
            return;
        }
        let mut mixer = match self.mixer.lock() {
            Ok(mixer) => mixer,
            Err(poisoned) => poisoned.into_inner(),
        };
        mixer.play_event(event);
    }

    pub fn shutdown(&mut self) {
        self.stop_audio();
    }

    fn stop_audio(&mut self) {
        if let Some(handle) = self.audio.take() {
            drop(handle);
            tracing::info!("Sound effects disabled");
        }
        if let Ok(mut mixer) = self.mixer.lock() {
            mixer.clear();
        }
    }
}

impl Drop for SoundEngine {
    fn drop(&mut self) {
        self.stop_audio();
    }
}

struct AudioHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn start_audio(
    mixer: Arc<Mutex<Mixer>>,
    volume: Arc<AtomicU32>,
    device: Option<String>,
) -> Result<AudioHandle, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);

    let join = thread::Builder::new()
        .name("de-audio-output".into())
        .spawn(move || audio_thread(mixer, volume, device, thread_stop, ready_tx))
        .map_err(|err| format!("failed to spawn audio thread: {err}"))?;

    match ready_rx.recv_timeout(OUTPUT_START_TIMEOUT) {
        Ok(Ok(())) => Ok(AudioHandle {
            stop,
            join: Some(join),
        }),
        Ok(Err(err)) => {
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            let _ = join.join();
            Err("timed out while opening audio output".into())
        }
    }
}

fn audio_thread(
    mixer: Arc<Mutex<Mixer>>,
    volume: Arc<AtomicU32>,
    device: Option<String>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    ready_tx: mpsc::Sender<Result<(), String>>,
) {
    let _stream = match build_output_stream(mixer, volume, device.as_deref()) {
        Ok(stream) => stream,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    if ready_tx.send(Ok(())).is_err() {
        return;
    }

    while !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(50));
    }
}

fn build_output_stream(
    mixer: Arc<Mutex<Mixer>>,
    volume: Arc<AtomicU32>,
    requested: Option<&str>,
) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();

    if let Some(name) = requested {
        match find_output_device(&host, name) {
            Some(device) => {
                match build_output_stream_on(&device, Arc::clone(&mixer), Arc::clone(&volume)) {
                    Ok(stream) => return Ok(stream),
                    Err(err) => tracing::warn!(
                        device = name,
                        error = %err,
                        "Selected audio output failed; falling back to the system default"
                    ),
                }
            }
            None => tracing::warn!(
                device = name,
                "Selected audio output is no longer available; falling back to the system default"
            ),
        }
    }

    // ALSA's `default` often points at the motherboard output while the desktop
    // actually plays through PipeWire/PulseAudio. Prefer the server plugin so the
    // effects follow the same sink as the rest of the system.
    #[cfg(target_os = "linux")]
    if let Some(device) = preferred_linux_device(&host) {
        match build_output_stream_on(&device, Arc::clone(&mixer), Arc::clone(&volume)) {
            Ok(stream) => return Ok(stream),
            Err(err) => tracing::warn!(
                error = %err,
                "Pulse/PipeWire ALSA device failed; falling back to the ALSA default"
            ),
        }
    }

    let device = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
    build_output_stream_on(&device, mixer, volume)
}

fn find_output_device(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    host.output_devices().ok()?.find(|device| {
        device
            .name()
            .is_ok_and(|device_name| device_name.eq_ignore_ascii_case(name))
    })
}

#[cfg(target_os = "linux")]
fn preferred_linux_device(host: &cpal::Host) -> Option<cpal::Device> {
    let devices = host.devices().ok()?;
    for device in devices {
        let Ok(name) = device.name() else {
            continue;
        };
        if name.eq_ignore_ascii_case("pipewire") || name.eq_ignore_ascii_case("pulse") {
            return Some(device);
        }
    }
    None
}

fn build_output_stream_on(
    device: &cpal::Device,
    mixer: Arc<Mutex<Mixer>>,
    volume: Arc<AtomicU32>,
) -> Result<cpal::Stream, String> {
    let supported = device
        .default_output_config()
        .map_err(|err| format!("failed to query default output config: {err}"))?;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();

    {
        let mut mixer = match mixer.lock() {
            Ok(mixer) => mixer,
            Err(poisoned) => poisoned.into_inner(),
        };
        mixer.set_output_rate(config.sample_rate.0);
    }

    let stream = match sample_format {
        cpal::SampleFormat::F32 => build_stream::<f32>(device, &config, mixer, volume),
        cpal::SampleFormat::I16 => build_stream::<i16>(device, &config, mixer, volume),
        cpal::SampleFormat::U16 => build_stream::<u16>(device, &config, mixer, volume),
        cpal::SampleFormat::I32 => build_stream::<i32>(device, &config, mixer, volume),
        cpal::SampleFormat::U32 => build_stream::<u32>(device, &config, mixer, volume),
        cpal::SampleFormat::F64 => build_stream::<f64>(device, &config, mixer, volume),
        cpal::SampleFormat::I8 => build_stream::<i8>(device, &config, mixer, volume),
        cpal::SampleFormat::U8 => build_stream::<u8>(device, &config, mixer, volume),
        cpal::SampleFormat::I64 => build_stream::<i64>(device, &config, mixer, volume),
        cpal::SampleFormat::U64 => build_stream::<u64>(device, &config, mixer, volume),
        other => Err(format!("unsupported output sample format: {other:?}")),
    }?;
    stream
        .play()
        .map_err(|err| format!("failed to start audio output stream: {err}"))?;
    Ok(stream)
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mixer: Arc<Mutex<Mixer>>,
    volume: Arc<AtomicU32>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = config.channels as usize;
    let mut scratch: Vec<f32> = Vec::new();

    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                if channels == 0 {
                    return;
                }
                let frames = data.len() / channels;
                if frames == 0 {
                    return;
                }
                scratch.resize(frames * 2, 0.0);
                {
                    let mut mixer = match mixer.lock() {
                        Ok(mixer) => mixer,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    mixer.mix_block(&mut scratch, frames);
                }

                let volume = f32::from_bits(volume.load(Ordering::Relaxed));
                for frame in 0..frames {
                    let left = (scratch[frame * 2] * volume).clamp(-1.0, 1.0);
                    let right = (scratch[frame * 2 + 1] * volume).clamp(-1.0, 1.0);
                    let base = frame * channels;
                    if channels == 1 {
                        data[base] = T::from_sample((left + right) * 0.5);
                    } else {
                        data[base] = T::from_sample(left);
                        data[base + 1] = T::from_sample(right);
                        for channel in 2..channels {
                            data[base + channel] = T::from_sample(0.0);
                        }
                    }
                }
            },
            |err| tracing::warn!(?err, "Audio output stream error"),
            None,
        )
        .map_err(|err| format!("failed to build output stream: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_bank_parses() {
        let banks = Banks::embedded();
        for kind in [
            SoundEventKind::IcicleSnap,
            SoundEventKind::IcicleShatter,
            SoundEventKind::SnowBrush,
            SoundEventKind::FireworkBurst,
            SoundEventKind::SnowBurst,
        ] {
            let clips = banks.clips(kind);
            assert_eq!(clips.len(), 3, "{kind:?} should embed three variants");
            for clip in clips {
                assert_eq!(clip.sample_rate, 44_100);
                assert!(clip.channels == 1 || clip.channels == 2);
                assert!(clip.frame_count() > 0);
                assert!(clip.samples.iter().all(|s| (-1.0..=1.0).contains(s)));
            }
        }
    }

    #[test]
    fn enabling_audio_without_a_device_is_graceful() {
        let mut engine = SoundEngine::new();
        engine.set_enabled(true);
        engine.play(SoundEvent {
            kind: SoundEventKind::SnowBurst,
            pitch_scale: 1.0,
            intensity: 1.0,
        });
        engine.shutdown();
        assert!(!engine.is_enabled());
    }

    #[test]
    fn disabled_engine_ignores_events() {
        let engine = SoundEngine::new();
        assert!(!engine.is_enabled());
        engine.play(SoundEvent {
            kind: SoundEventKind::FireworkBurst,
            pitch_scale: 1.0,
            intensity: 1.0,
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn output_filter_hides_alsa_plumbing() {
        assert!(is_ignored_output_name("default"));
        assert!(is_ignored_output_name("pulse"));
        assert!(is_ignored_output_name("dmix:CARD=PCH,DEV=0"));
        assert!(!is_ignored_output_name("hw:CARD=PCH,DEV=0"));
        assert!(!is_ignored_output_name("hdmi:CARD=HDMI,DEV=0"));
    }
}
