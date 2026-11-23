// SPDX-License-Identifier: MPL-2.0

//! Deterministic test signal generators and audio file decoding for repeatable DSP auditioning.

use std::f64::consts::TAU;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::audio::SampleBuffer;
#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::errors::Error as SymphoniaError;
#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::formats::FormatOptions;
#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::meta::MetadataOptions;
#[cfg(not(target_arch = "wasm32"))]
use symphonia::core::probe::Hint;

use crate::music::{MusicGenerator, MusicStyle};

/// Built-in deterministic test signals and audio file playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceKind {
    /// Rich hi-fi procedural multi-instrument stereo music for realistic DSP auditioning.
    Music,
    /// Pure sine wave at a configurable frequency.
    Sine,
    /// Continuous logarithmic frequency sweep (20 Hz to 20 kHz).
    LogSweep,
    /// Deterministic decorrelated stereo white noise.
    WhiteNoise,
    /// Deterministic decorrelated stereo pink noise (-3 dB/oct).
    PinkNoise,
    /// Periodic single-sample impulse (plus manual one-shot trigger).
    Impulse,
    /// Alternating quiet (-24 dBFS) and loud (-3 dBFS) tone burst for dynamics testing.
    GatedBurst,
    /// Two-tone intermodulation test (`freq` + `60 Hz` sub-bass or 5th harmonic).
    TwoTone,
    /// Digital silence (for self-noise, DC offset, or tail decay checks).
    Silence,
    /// Decoded stereo audio file.
    AudioFile,
}

impl SourceKind {
    pub(crate) const ALL: [SourceKind; 10] = [
        SourceKind::Music,
        SourceKind::AudioFile,
        SourceKind::Sine,
        SourceKind::LogSweep,
        SourceKind::PinkNoise,
        SourceKind::WhiteNoise,
        SourceKind::Impulse,
        SourceKind::GatedBurst,
        SourceKind::TwoTone,
        SourceKind::Silence,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Music => "Hi-Fi Music",
            Self::Sine => "Sine",
            Self::LogSweep => "Log Sweep",
            Self::WhiteNoise => "White Noise",
            Self::PinkNoise => "Pink Noise",
            Self::Impulse => "Impulse",
            Self::GatedBurst => "Dynamic Burst",
            Self::TwoTone => "Two-Tone",
            Self::Silence => "Silence",
            Self::AudioFile => "Audio File",
        }
    }

    pub(crate) fn uses_frequency(self) -> bool {
        matches!(self, Self::Sine | Self::GatedBurst | Self::TwoTone)
    }

    pub(crate) fn uses_channel_mode(self) -> bool {
        !matches!(self, Self::Silence | Self::AudioFile)
    }
}

/// Stereo routing for synthesized test signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelMode {
    /// Identical or decorrelated stereo on both L and R.
    Stereo,
    /// Signal on Left channel only (Right silent).
    LeftOnly,
    /// Signal on Right channel only (Left silent).
    RightOnly,
    /// Polarity-inverted stereo (`R = -L`) for mid/side and karaoke checks.
    OutOfPhase,
}

impl ChannelMode {
    pub(crate) const ALL: [ChannelMode; 4] = [
        ChannelMode::Stereo,
        ChannelMode::LeftOnly,
        ChannelMode::RightOnly,
        ChannelMode::OutOfPhase,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Stereo => "L+R",
            Self::LeftOnly => "L Only",
            Self::RightOnly => "R Only",
            Self::OutOfPhase => "L = -R",
        }
    }
}

/// Configuration for the active test source.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SourceParams {
    pub(crate) kind: SourceKind,
    pub(crate) music_style: MusicStyle,
    pub(crate) freq_hz: f32,
    pub(crate) level_db: f32,
    pub(crate) channel_mode: ChannelMode,
    pub(crate) sweep_seconds: f32,
    pub(crate) impulse_seconds: f32,
    pub(crate) playing: bool,
    pub(crate) loop_file: bool,
}

impl Default for SourceParams {
    fn default() -> Self {
        Self {
            kind: SourceKind::Music,
            music_style: MusicStyle::NeoSoul,
            freq_hz: 440.0,
            level_db: -6.0,
            channel_mode: ChannelMode::Stereo,
            sweep_seconds: 4.0,
            impulse_seconds: 1.5,
            playing: false,
            loop_file: true,
        }
    }
}

/// Decoded stereo audio file ready for zero-allocation audio-thread playback.
#[derive(Debug, Clone)]
pub(crate) struct DecodedAudio {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) source_sample_rate: u32,
    pub(crate) target_sample_rate: u32,
    /// Interleaved stereo `f32` samples at `target_sample_rate`.
    pub(crate) samples: Arc<Vec<f32>>,
}

impl DecodedAudio {
    pub(crate) fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    pub(crate) fn duration_secs(&self) -> f32 {
        if self.target_sample_rate == 0 {
            return 0.0;
        }
        self.frames() as f32 / self.target_sample_rate as f32
    }
}

/// Paul Kellet's 7-stage pink noise filter state for one channel.
#[derive(Debug, Clone, Default)]
struct PinkState {
    b0: f32,
    b1: f32,
    b2: f32,
    b3: f32,
    b4: f32,
    b5: f32,
    b6: f32,
}

impl PinkState {
    fn next(&mut self, white: f32) -> f32 {
        self.b0 = 0.99886 * self.b0 + white * 0.0555179;
        self.b1 = 0.99332 * self.b1 + white * 0.0750759;
        self.b2 = 0.96900 * self.b2 + white * 0.153_852;
        self.b3 = 0.86650 * self.b3 + white * 0.3104856;
        self.b4 = 0.55000 * self.b4 + white * 0.5329522;
        self.b5 = -0.7616 * self.b5 - white * 0.0168980;
        let pink =
            self.b0 + self.b1 + self.b2 + self.b3 + self.b4 + self.b5 + self.b6 + white * 0.5362;
        self.b6 = white * 0.115926;
        // Scale to roughly match unit-amplitude white noise RMS.
        pink * 0.11
    }
}

const SEED_L: u32 = 0x1234_5678;
const SEED_R: u32 = 0x9E37_79B9;

/// Real-time signal generator and file player owned by the audio thread.
pub(crate) struct SignalGenerator {
    params: SourceParams,
    music: MusicGenerator,
    phase: f64,
    phase_b: f64,
    sweep_pos: f64,
    impulse_counter: u64,
    manual_impulse: bool,
    burst_counter: u64,
    rng_l: u32,
    rng_r: u32,
    pink_l: PinkState,
    pink_r: PinkState,
    play_gain: f32,
    file: Option<Arc<Vec<f32>>>,
    file_frame: usize,
    /// Previous cursor position being crossfaded out during a clickless seek.
    seek_fade_from: usize,
    /// Remaining crossfade samples (counts down to `0`).
    seek_fade_rem: usize,
    /// Total length of the active seek crossfade in frames (~8 ms).
    seek_fade_len: usize,
}

impl SignalGenerator {
    pub(crate) fn new(params: SourceParams, sample_rate: u32) -> Self {
        let music = MusicGenerator::new(params.music_style, sample_rate);
        Self {
            params,
            music,
            phase: 0.0,
            phase_b: 0.0,
            sweep_pos: 0.0,
            impulse_counter: 0,
            manual_impulse: false,
            burst_counter: 0,
            rng_l: SEED_L,
            rng_r: SEED_R,
            pink_l: PinkState::default(),
            pink_r: PinkState::default(),
            play_gain: 0.0,
            file: None,
            file_frame: 0,
            seek_fade_from: 0,
            seek_fade_rem: 0,
            seek_fade_len: ((sample_rate as f32 * 0.008).round() as usize).max(16),
        }
    }

    pub(crate) fn set_params(&mut self, params: SourceParams) {
        self.music.set_style(params.music_style);
        self.params = params;
    }

    pub(crate) fn set_file(&mut self, samples: Option<Arc<Vec<f32>>>) {
        self.file = samples;
        self.file_frame = 0;
        self.seek_fade_rem = 0;
    }

    pub(crate) fn seek_file(&mut self, frame: usize) {
        let total = self.file.as_ref().map_or(0, |s| s.len() / 2);
        let next = frame.min(total);
        if next != self.file_frame && self.play_gain > 0.0 {
            self.seek_fade_from = self.file_frame;
            self.seek_fade_rem = self.seek_fade_len;
        }
        self.file_frame = next;
    }

    pub(crate) fn trigger_impulse(&mut self) {
        self.manual_impulse = true;
    }

    /// Resets oscillator phases, PRNG seeds, pink filter state, and playback cursor
    /// for 100% deterministic repeatability.
    pub(crate) fn reset(&mut self) {
        self.music.reset();
        self.phase = 0.0;
        self.phase_b = 0.0;
        self.sweep_pos = 0.0;
        self.impulse_counter = 0;
        self.manual_impulse = false;
        self.burst_counter = 0;
        self.rng_l = SEED_L;
        self.rng_r = SEED_R;
        self.pink_l = PinkState::default();
        self.pink_r = PinkState::default();
        self.file_frame = 0;
        self.seek_fade_rem = 0;
    }

    /// Fills `out` with interleaved stereo dry audio and returns `(file_frame, file_finished)`.
    pub(crate) fn fill(&mut self, sample_rate: u32, out: &mut [f32]) -> (usize, bool) {
        let sr = f64::from(sample_rate.max(1));
        let amp = db_to_linear(self.params.level_db);
        let ramp_step = 1.0 / (0.005 * sr as f32).max(1.0);
        let mut file_finished = false;

        for frame in out.chunks_exact_mut(2) {
            let target_gain = if self.params.playing { 1.0 } else { 0.0 };
            if self.play_gain < target_gain {
                self.play_gain = (self.play_gain + ramp_step).min(target_gain);
            } else if self.play_gain > target_gain {
                self.play_gain = (self.play_gain - ramp_step).max(target_gain);
            }

            if self.play_gain == 0.0 && !self.manual_impulse {
                frame[0] = 0.0;
                frame[1] = 0.0;
                continue;
            }

            let fired_manual = self.params.kind == SourceKind::Impulse && self.manual_impulse;
            let (mut l, mut r) = match self.params.kind {
                SourceKind::Music => {
                    let (ml, mr) = self.music.next_frame(sr);
                    (ml * amp, mr * amp)
                }
                SourceKind::Sine => {
                    let v = self.next_sine(sr, f64::from(self.params.freq_hz)) * amp;
                    (v, v)
                }
                SourceKind::LogSweep => {
                    let v = self.next_log_sweep(sr) * amp;
                    (v, v)
                }
                SourceKind::WhiteNoise => {
                    let wl = next_lcg(&mut self.rng_l) * amp;
                    let wr = next_lcg(&mut self.rng_r) * amp;
                    (wl, wr)
                }
                SourceKind::PinkNoise => {
                    let wl = next_lcg(&mut self.rng_l);
                    let wr = next_lcg(&mut self.rng_r);
                    (self.pink_l.next(wl) * amp, self.pink_r.next(wr) * amp)
                }
                SourceKind::Impulse => {
                    let v = self.next_impulse(sample_rate) * amp;
                    (v, v)
                }
                SourceKind::GatedBurst => {
                    let v = self.next_gated_burst(sr) * amp;
                    (v, v)
                }
                SourceKind::TwoTone => {
                    let v = self.next_two_tone(sr) * amp;
                    (v, v)
                }
                SourceKind::Silence => (0.0, 0.0),
                SourceKind::AudioFile => {
                    let (fl, fr, done) = self.next_file_frame();
                    if done {
                        file_finished = true;
                    }
                    (fl * amp, fr * amp)
                }
            };

            if self.params.kind.uses_channel_mode() {
                match self.params.channel_mode {
                    ChannelMode::Stereo => {}
                    ChannelMode::LeftOnly => r = 0.0,
                    ChannelMode::RightOnly => l = 0.0,
                    ChannelMode::OutOfPhase => r = -l,
                }
            }

            // One-shot impulse fires even when transport is paused, for quick tail auditioning.
            let g = if fired_manual { 1.0 } else { self.play_gain };
            frame[0] = l * g;
            frame[1] = r * g;
        }
        (self.file_frame, file_finished)
    }

    fn next_sine(&mut self, sr: f64, freq: f64) -> f32 {
        let out = self.phase.sin() as f32;
        self.phase += TAU * freq / sr;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        out
    }

    fn next_log_sweep(&mut self, sr: f64) -> f32 {
        let duration = f64::from(self.params.sweep_seconds.clamp(0.5, 30.0));
        let f0 = 20.0_f64;
        let f1 = (sr * 0.45).min(20_000.0).max(f0 + 1.0);
        let t = self.sweep_pos / duration;
        let freq = f0 * (f1 / f0).powf(t);
        let out = self.phase.sin() as f32;
        self.phase += TAU * freq / sr;
        if self.phase >= TAU {
            self.phase -= TAU;
        }
        self.sweep_pos += 1.0 / sr;
        if self.sweep_pos >= duration {
            self.sweep_pos = 0.0;
        }
        out
    }

    fn next_impulse(&mut self, sample_rate: u32) -> f32 {
        if self.manual_impulse {
            self.manual_impulse = false;
            self.impulse_counter = 1;
            return 1.0;
        }
        let period =
            ((self.params.impulse_seconds.clamp(0.1, 10.0) * sample_rate as f32) as u64).max(1);
        let is_hit = self.impulse_counter == 0;
        self.impulse_counter = (self.impulse_counter + 1) % period;
        if is_hit {
            1.0
        } else {
            0.0
        }
    }

    fn next_gated_burst(&mut self, sr: f64) -> f32 {
        let period = (sr * 1.5) as u64;
        let half = (period / 2).max(1);
        let loud = self.burst_counter < half;
        self.burst_counter = (self.burst_counter + 1) % period.max(2);
        // -18 dB relative quiet phase vs 0 dB loud phase (with 5ms cosine edge smoothing).
        let edge = (sr * 0.005) as u64;
        let pos_in_half = self.burst_counter % half;
        let fade = if edge > 0 && pos_in_half < edge {
            pos_in_half as f32 / edge as f32
        } else {
            1.0
        };
        let quiet_gain = 0.125_f32; // -18 dB
        let env = if loud {
            quiet_gain + (1.0 - quiet_gain) * fade
        } else {
            1.0 - (1.0 - quiet_gain) * fade
        };
        self.next_sine(sr, f64::from(self.params.freq_hz)) * env
    }

    fn next_two_tone(&mut self, sr: f64) -> f32 {
        let f_a = f64::from(self.params.freq_hz.clamp(20.0, 18_000.0));
        let f_b = (f_a * 0.25).clamp(55.0, 200.0);
        let a = self.phase.sin() as f32;
        let b = self.phase_b.sin() as f32;
        self.phase = (self.phase + TAU * f_a / sr) % TAU;
        self.phase_b = (self.phase_b + TAU * f_b / sr) % TAU;
        f32::midpoint(a, b)
    }

    fn next_file_frame(&mut self) -> (f32, f32, bool) {
        let Some(samples) = &self.file else {
            return (0.0, 0.0, false);
        };
        let total_frames = samples.len() / 2;
        if total_frames == 0 {
            return (0.0, 0.0, false);
        }
        if self.file_frame >= total_frames {
            if self.params.loop_file {
                self.file_frame = 0;
            } else {
                return (0.0, 0.0, true);
            }
        }
        let idx = self.file_frame * 2;
        let mut pair = (samples[idx], samples[idx + 1]);
        self.file_frame += 1;

        if self.seek_fade_rem > 0 {
            let fade_out = self.seek_fade_rem as f32 / self.seek_fade_len.max(1) as f32;
            let fade_in = 1.0 - fade_out;
            let old = if self.seek_fade_from < total_frames {
                let oidx = self.seek_fade_from * 2;
                self.seek_fade_from += 1;
                (samples[oidx], samples[oidx + 1])
            } else {
                (0.0, 0.0)
            };
            pair.0 = old.0 * fade_out + pair.0 * fade_in;
            pair.1 = old.1 * fade_out + pair.1 * fade_in;
            self.seek_fade_rem -= 1;
        }

        let finished = !self.params.loop_file && self.file_frame >= total_frames;
        (pair.0, pair.1, finished)
    }
}

/// Deterministic LCG returning uniform values in `[-1.0, 1.0)`.
fn next_lcg(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*state >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
}

pub(crate) fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Decodes an audio file with `symphonia` into interleaved stereo `f32` resampled to `target_sample_rate`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn decode_audio_file(
    path: &Path,
    target_sample_rate: u32,
) -> Result<DecodedAudio, String> {
    let file = File::open(path).map_err(|e| format!("could not open audio file: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
    let ext = path.extension().and_then(|e| e.to_str());
    let name = path
        .file_name()
        .map_or_else(|| "audio".to_string(), |n| n.to_string_lossy().into_owned());
    decode_audio_stream(mss, ext, name, path.to_path_buf(), target_sample_rate)
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_audio_stream(
    mss: MediaSourceStream,
    ext: Option<&str>,
    name: String,
    path: PathBuf,
    target_sample_rate: u32,
) -> Result<DecodedAudio, String> {
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("unsupported or unreadable audio format: {e}"))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "no supported audio track found".to_string())?;
    let track_id = track.id;
    let source_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| "audio track has unknown sample rate".to_string())?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("could not initialize decoder: {e}"))?;

    let mut stereo = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(format!("error reading audio stream: {err}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(format!("decode error: {err}")),
        };

        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let capacity = decoded.capacity() as u64;
        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::new(capacity, spec));
        if buf.capacity() < decoded.frames() * channels {
            *buf = SampleBuffer::new(capacity, spec);
        }
        buf.copy_interleaved_ref(decoded);
        append_as_stereo(buf.samples(), channels, &mut stereo);
    }

    if stereo.is_empty() {
        return Err("audio file contained no decodable frames".to_string());
    }

    let samples = if source_rate == target_sample_rate || target_sample_rate == 0 {
        stereo
    } else {
        resample_stereo_cubic(&stereo, source_rate, target_sample_rate)
    };

    Ok(DecodedAudio {
        name,
        path,
        source_sample_rate: source_rate,
        target_sample_rate,
        samples: Arc::new(samples),
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn append_as_stereo(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        1 => {
            out.reserve(interleaved.len() * 2);
            for &s in interleaved {
                out.push(s);
                out.push(s);
            }
        }
        2 => out.extend_from_slice(interleaved),
        n => {
            out.reserve((interleaved.len() / n) * 2);
            for frame in interleaved.chunks_exact(n) {
                out.push(frame[0]);
                out.push(frame[1]);
            }
        }
    }
}

/// Resamples interleaved stereo audio using Catmull-Rom cubic interpolation.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resample_stereo_cubic(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    let in_frames = input.len() / 2;
    if in_frames == 0 || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let out_frames = ((in_frames as f64 / ratio).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_frames * 2);

    let sample_at = |frame: isize, ch: usize| -> f32 {
        let clamped = frame.clamp(0, in_frames as isize - 1) as usize;
        input[clamped * 2 + ch]
    };

    for i in 0..out_frames {
        let pos = i as f64 * ratio;
        let base = pos.floor() as isize;
        let t = (pos - base as f64) as f32;
        for ch in 0..2 {
            let y0 = sample_at(base - 1, ch);
            let y1 = sample_at(base, ch);
            let y2 = sample_at(base + 1, ch);
            let y3 = sample_at(base + 2, ch);
            out.push(catmull_rom(y0, y1, y2, y3, t));
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generators_are_deterministic_after_reset() {
        for kind in [
            SourceKind::Music,
            SourceKind::Sine,
            SourceKind::PinkNoise,
            SourceKind::WhiteNoise,
            SourceKind::LogSweep,
            SourceKind::Impulse,
        ] {
            let params = SourceParams {
                kind,
                playing: true,
                ..SourceParams::default()
            };
            let mut a = SignalGenerator::new(params.clone(), 44_100);
            let mut b = SignalGenerator::new(params, 44_100);
            let mut buf_a = vec![0.0_f32; 1024];
            let mut buf_b = vec![0.0_f32; 1024];
            a.fill(44_100, &mut buf_a);
            b.fill(44_100, &mut buf_b);
            assert_eq!(buf_a, buf_b, "{kind:?} should be identical from start");

            a.reset();
            let mut buf_a2 = vec![0.0_f32; 1024];
            a.fill(44_100, &mut buf_a2);
            // Skip the initial 5ms fade-in ramp check by comparing after reset on fresh gain
            let mut fresh = SignalGenerator::new(a.params.clone(), 44_100);
            fresh.play_gain = a.play_gain;
            let mut buf_fresh = vec![0.0_f32; 1024];
            fresh.fill(44_100, &mut buf_fresh);
            assert_eq!(buf_a2, buf_fresh, "{kind:?} should match after reset");
        }
    }

    #[test]
    fn out_of_phase_inverts_right_channel() {
        let params = SourceParams {
            kind: SourceKind::Sine,
            channel_mode: ChannelMode::OutOfPhase,
            playing: true,
            ..SourceParams::default()
        };
        let mut gen = SignalGenerator::new(params, 44_100);
        let mut buf = vec![0.0_f32; 512];
        gen.fill(44_100, &mut buf);
        for frame in buf.chunks_exact(2) {
            assert!((frame[0] + frame[1]).abs() < 1e-6);
        }
    }

    #[test]
    fn cubic_resampler_preserves_length_ratio() {
        let input = vec![0.25_f32; 44_100 * 2];
        let out = resample_stereo_cubic(&input, 44_100, 48_000);
        assert_eq!(out.len(), 48_000 * 2);
        assert!(out.iter().all(|s| (*s - 0.25).abs() < 1e-5));
    }

    #[test]
    fn manual_impulse_fires_while_paused() {
        let params = SourceParams {
            kind: SourceKind::Impulse,
            level_db: 0.0,
            playing: false,
            ..SourceParams::default()
        };
        let mut gen = SignalGenerator::new(params, 48_000);
        gen.trigger_impulse();
        let mut buf = vec![0.0_f32; 64];
        gen.fill(48_000, &mut buf);
        assert!((buf[0] - 1.0).abs() < 1e-6, "left impulse should be 1.0");
        assert!((buf[1] - 1.0).abs() < 1e-6, "right impulse should be 1.0");
        assert!(
            buf[2..].iter().all(|&s| s == 0.0),
            "samples after impulse should be silence while paused"
        );
    }
}
