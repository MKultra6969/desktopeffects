//! Software voice mixer ported from `WinterOverlay/src/sound.cpp`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use de_core::types::{SoundEvent, SoundEventKind};

use crate::Banks;
use crate::wav::WavClip;

const MAX_VOICES: usize = 24;
const STEAL_FADE_STEP: f32 = 1.0 / 441.0;
const START_RAMP_FRAMES: u32 = 64;
const HALF_PI: f32 = std::f32::consts::FRAC_PI_2;
const SQRT_2: f32 = std::f32::consts::SQRT_2;

const POLY_LIMITS: [usize; 5] = [
    4, // IcicleSnap
    4, // IcicleShatter
    2, // SnowBrush
    4, // FireworkBurst
    4, // SnowBurst
];

pub(crate) fn bank_index(kind: SoundEventKind) -> usize {
    match kind {
        SoundEventKind::IcicleSnap => 0,
        SoundEventKind::IcicleShatter => 1,
        SoundEventKind::SnowBrush => 2,
        SoundEventKind::FireworkBurst => 3,
        SoundEventKind::SnowBurst => 4,
    }
}

struct Voice {
    active: bool,
    fading_out: bool,
    kind: SoundEventKind,
    clip: Arc<WavClip>,
    position: f64,
    rate: f64,
    gain_l: f32,
    gain_r: f32,
    fade_out_gain: f32,
    age_frames: u32,
}

pub(crate) struct Mixer {
    banks: Banks,
    voices: Vec<Voice>,
    last_variant: [i32; 5],
    last_trigger: [Option<Instant>; 5],
    rng_state: u32,
    output_rate: u32,
}

impl Mixer {
    pub(crate) fn new(banks: Banks, output_rate: u32) -> Self {
        Self {
            banks,
            voices: Vec::with_capacity(MAX_VOICES),
            last_variant: [-1; 5],
            last_trigger: [None; 5],
            rng_state: 0x5EED_1234,
            output_rate: output_rate.max(1),
        }
    }

    pub(crate) fn set_output_rate(&mut self, output_rate: u32) {
        self.output_rate = output_rate.max(1);
    }

    pub(crate) fn clear(&mut self) {
        self.voices.clear();
        self.last_trigger = [None; 5];
    }

    pub(crate) fn play_event(&mut self, event: SoundEvent) -> bool {
        self.play_event_at(event, Instant::now())
    }

    fn play_event_at(&mut self, event: SoundEvent, now: Instant) -> bool {
        let bank = bank_index(event.kind);
        let intensity = if event.intensity.is_finite() {
            event.intensity
        } else {
            1.0
        };
        let pitch_scale = if event.pitch_scale.is_finite() {
            event.pitch_scale
        } else {
            1.0
        };
        let (cooldown, gain, pan_spread) = match event.kind {
            SoundEventKind::IcicleSnap => (Duration::from_millis(40), 0.25, 0.22),
            SoundEventKind::IcicleShatter => (
                Duration::from_millis(55),
                0.26 * intensity.clamp(0.45, 1.15),
                0.18,
            ),
            SoundEventKind::SnowBrush => (
                Duration::from_millis(185),
                0.21 * intensity.clamp(0.30, 1.0),
                0.18,
            ),
            SoundEventKind::FireworkBurst => (
                Duration::from_millis(75),
                0.24 * intensity.clamp(0.55, 1.10),
                0.16,
            ),
            SoundEventKind::SnowBurst => (
                Duration::from_millis(75),
                0.23 * intensity.clamp(0.55, 1.10),
                0.14,
            ),
        };

        if let Some(last) = self.last_trigger[bank]
            && now.duration_since(last) < cooldown
        {
            return false;
        }
        self.last_trigger[bank] = Some(now);

        let pitch = match event.kind {
            SoundEventKind::SnowBrush => 1.0,
            _ => pitch_scale,
        };
        self.trigger(event.kind, gain, pitch, pan_spread)
    }

    fn trigger(
        &mut self,
        kind: SoundEventKind,
        gain: f32,
        pitch_scale: f32,
        pan_spread: f32,
    ) -> bool {
        let Some(clip) = self.pick_clip(kind) else {
            return false;
        };

        let pitch_mod = 1.0 + ((pitch_scale - 1.0) * 0.18).clamp(-0.10, 0.12);
        let jitter = 1.0 + self.next_rand_signed() * 0.025;
        let rate = (clip.sample_rate as f64 / self.output_rate.max(1) as f64)
            * f64::from((pitch_mod * jitter).clamp(0.88, 1.15));

        let pan = (self.next_rand_signed() * pan_spread).clamp(-0.35, 0.35);
        let theta = (pan + 1.0) * 0.5 * HALF_PI;
        let (sin, cos) = theta.sin_cos();

        let voice = Voice {
            active: true,
            fading_out: false,
            kind,
            clip,
            position: 0.0,
            rate,
            gain_l: gain * cos * SQRT_2,
            gain_r: gain * sin * SQRT_2,
            fade_out_gain: 1.0,
            age_frames: 0,
        };
        self.push_voice(voice);
        true
    }

    fn pick_clip(&mut self, kind: SoundEventKind) -> Option<Arc<WavClip>> {
        let bank = bank_index(kind);
        let len = self.banks.clips(kind).len();
        if len == 0 {
            return None;
        }
        if len == 1 {
            return Some(Arc::clone(&self.banks.clips(kind)[0]));
        }

        let mut idx = (self.next_rand_u32() % len as u32) as usize;
        if idx == self.last_variant[bank] as usize {
            idx = (idx + 1 + (self.next_rand_u32() % (len as u32 - 1)) as usize) % len;
        }
        self.last_variant[bank] = idx as i32;
        Some(Arc::clone(&self.banks.clips(kind)[idx]))
    }

    fn push_voice(&mut self, voice: Voice) {
        let bank = bank_index(voice.kind);
        let limit = POLY_LIMITS[bank];

        let mut bank_count = 0;
        let mut oldest = None;
        let mut oldest_age = 0;
        for (i, slot) in self.voices.iter().enumerate() {
            if slot.active && !slot.fading_out && slot.kind == voice.kind {
                bank_count += 1;
                if oldest.is_none() || slot.age_frames >= oldest_age {
                    oldest_age = slot.age_frames;
                    oldest = Some(i);
                }
            }
        }
        if bank_count >= limit
            && let Some(i) = oldest
        {
            self.voices[i].fading_out = true;
        }

        if let Some(slot) = self.voices.iter_mut().find(|slot| !slot.active) {
            *slot = voice;
            return;
        }

        if self.voices.len() < MAX_VOICES {
            self.voices.push(voice);
            return;
        }

        let mut best_idx = 0;
        let mut best_score = 0;
        for (i, slot) in self.voices.iter().enumerate() {
            let score = slot.age_frames + if slot.fading_out { 10_000_000 } else { 0 };
            if score >= best_score {
                best_score = score;
                best_idx = i;
            }
        }
        self.voices[best_idx] = voice;
    }

    /// Mixes interleaved stereo `f32` frames, applying the soft limiter.
    pub(crate) fn mix_block(&mut self, out: &mut [f32], frames: usize) {
        let frames = frames.min(out.len() / 2);
        for sample in &mut out[..frames * 2] {
            *sample = 0.0;
        }

        if !self.voices.iter().any(|voice| voice.active) {
            return;
        }

        for voice in &mut self.voices {
            if !voice.active {
                continue;
            }
            let clip = &voice.clip;
            let max_frame = clip.frame_count();
            if max_frame == 0 {
                voice.active = false;
                continue;
            }
            let channels = clip.channels as usize;

            for frame in 0..frames {
                let idx0 = voice.position as usize;
                if idx0 >= max_frame {
                    voice.active = false;
                    break;
                }
                let idx1 = (idx0 + 1).min(max_frame - 1);
                let frac = (voice.position - idx0 as f64) as f32;

                let start_env = if voice.age_frames < START_RAMP_FRAMES {
                    voice.age_frames as f32 / START_RAMP_FRAMES as f32
                } else {
                    1.0
                };
                let mut env = start_env;
                if voice.fading_out {
                    voice.fade_out_gain -= STEAL_FADE_STEP;
                    if voice.fade_out_gain <= 0.0 {
                        voice.active = false;
                        break;
                    }
                    env *= voice.fade_out_gain;
                }

                let (left, right) = if channels == 2 {
                    let l0 = clip.samples[idx0 * 2];
                    let r0 = clip.samples[idx0 * 2 + 1];
                    let l1 = clip.samples[idx1 * 2];
                    let r1 = clip.samples[idx1 * 2 + 1];
                    (
                        (l0 + (l1 - l0) * frac) * voice.gain_l * env,
                        (r0 + (r1 - r0) * frac) * voice.gain_r * env,
                    )
                } else {
                    let m0 = clip.samples[idx0];
                    let m1 = clip.samples[idx1];
                    let mono = (m0 + (m1 - m0) * frac) * env;
                    (mono * voice.gain_l, mono * voice.gain_r)
                };

                out[frame * 2] += left;
                out[frame * 2 + 1] += right;

                voice.position += voice.rate;
                voice.age_frames += 1;
            }
        }

        for sample in &mut out[..frames * 2] {
            *sample = (*sample * 0.92).tanh();
        }
    }

    fn next_rand_u32(&mut self) -> u32 {
        let mut x = if self.rng_state == 0 {
            0x9E37_79B9
        } else {
            self.rng_state
        };
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        x
    }

    fn next_rand_signed(&mut self) -> f32 {
        (self.next_rand_u32() & 0x00FF_FFFF) as f32 / 0x0080_0000 as f32 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mixer() -> Mixer {
        Mixer::new(Banks::embedded(), 44_100)
    }

    fn event(kind: SoundEventKind, pitch_scale: f32, intensity: f32) -> SoundEvent {
        SoundEvent {
            kind,
            pitch_scale,
            intensity,
        }
    }

    #[test]
    fn anti_repeat_picker_never_repeats_a_variant() {
        let mut mixer = mixer();
        let mut previous = None;
        for _ in 0..50 {
            let clip = mixer.pick_clip(SoundEventKind::IcicleSnap).unwrap();
            let ptr = Arc::as_ptr(&clip);
            assert_ne!(Some(ptr), previous);
            previous = Some(ptr);
        }
    }

    #[test]
    fn start_ramp_and_voice_stealing_are_click_free() {
        let mut mixer = mixer();
        assert!(mixer.trigger(SoundEventKind::IcicleSnap, 1.0, 1.0, 0.0));

        let mut first = [0.0_f32; 2];
        mixer.mix_block(&mut first, 1);
        assert!(first[0].abs() < 0.02, "first frame should be ramped in");

        for _ in 0..4 {
            assert!(mixer.trigger(SoundEventKind::IcicleSnap, 1.0, 1.0, 0.0));
        }
        let stolen = mixer
            .voices
            .iter()
            .filter(|voice| voice.kind == SoundEventKind::IcicleSnap && voice.fading_out)
            .count();
        assert_eq!(stolen, 1, "only the oldest same-bank voice fades out");
    }

    #[test]
    fn cooldown_throttles_per_bank() {
        let mut mixer = mixer();
        let now = Instant::now();
        assert!(mixer.play_event_at(event(SoundEventKind::SnowBrush, 1.0, 1.0), now));
        assert!(!mixer.play_event_at(
            event(SoundEventKind::SnowBrush, 1.0, 1.0),
            now + Duration::from_millis(100)
        ));
        assert!(mixer.play_event_at(
            event(SoundEventKind::SnowBrush, 1.0, 1.0),
            now + Duration::from_millis(185)
        ));
    }

    #[test]
    fn mixed_output_is_finite_and_unclipped() {
        let mut mixer = mixer();
        let now = Instant::now();
        for (i, kind) in [
            SoundEventKind::IcicleSnap,
            SoundEventKind::IcicleShatter,
            SoundEventKind::SnowBrush,
            SoundEventKind::FireworkBurst,
            SoundEventKind::SnowBurst,
        ]
        .into_iter()
        .enumerate()
        {
            for n in 0..8 {
                mixer.play_event_at(
                    event(kind, 1.0, 1.0),
                    now + Duration::from_millis((i * 300 + n * 250) as u64),
                );
            }
        }

        let mut block = vec![0.0_f32; 2048];
        for _ in 0..50 {
            mixer.mix_block(&mut block, 1024);
            for sample in &block {
                assert!(sample.is_finite());
                assert!(sample.abs() <= 1.0);
            }
        }
    }
}
