// SPDX-License-Identifier: MPL-2.0

//! Deterministic, studio-grade procedural music generator for hi-fi DSP auditioning.
//!
//! Pre-allocates all delay and reverb buffers once at stream initialization so audio-thread
//! rendering (`next_frame`) performs zero heap allocations. Combines physically modeled
//! Karplus-Strong plucked acoustic strings, micro-timed unison felt/Rhodes keys, warm
//! ensemble strings, organic electric/upright bass, studio drums (with zero aliased square
//! oscillators), stereo chorus, dark tape delay, an 8-channel modulated Hadamard FDN
//! studio reverb, and a linked-stereo VCA glue compressor.

use std::f64::consts::{PI, TAU};

/// Musical scene preset for [`SourceKind::Music`](crate::sources::SourceKind::Music).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MusicStyle {
    /// 90 BPM warm felt Rhodes, fingerpicked guitar fills, round P-bass & studio pocket drums.
    #[default]
    NeoSoul,
    /// 84 BPM Karplus-Strong acoustic guitar, felt piano, bowed low strings & brushed shimmer.
    AcousticPluck,
    /// 120 BPM warm deep-house groove with round sub-kick, lush dark chords & tape delay.
    DeepHouse,
    /// 102 BPM punchy studio drum kit, fingered electric bass & clean Rhodes comping.
    DrumsAndBass,
}

impl MusicStyle {
    pub(crate) const ALL: [MusicStyle; 4] = [
        MusicStyle::NeoSoul,
        MusicStyle::AcousticPluck,
        MusicStyle::DeepHouse,
        MusicStyle::DrumsAndBass,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NeoSoul => "Warm Rhodes",
            Self::AcousticPluck => "Acoustic & Strings",
            Self::DeepHouse => "Deep House",
            Self::DrumsAndBass => "Studio Kit & Bass",
        }
    }

    pub(crate) fn bpm(self) -> f64 {
        match self {
            Self::NeoSoul => 90.0,
            Self::AcousticPluck => 84.0,
            Self::DeepHouse => 120.0,
            Self::DrumsAndBass => 102.0,
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::NeoSoul => {
                "90 BPM humanized Rhodes, acoustic guitar fills, round P-bass & pocket drums"
            }
            Self::AcousticPluck => {
                "84 BPM Karplus-Strong acoustic guitar, felt piano, warm strings & studio hall"
            }
            Self::DeepHouse => {
                "120 BPM warm deep-house kick, filtered Moog bass, lush chorused chords & tape echo"
            }
            Self::DrumsAndBass => {
                "102 BPM tight studio drum room, articulated electric bass & clean comping"
            }
        }
    }
}

const MAX_KEYS_VOICES: usize = 8;
const MAX_PLUCK_VOICES: usize = 4;
const MAX_PAD_VOICES: usize = 5;
const MAX_PENDING_NOTES: usize = 16;
const FDN_LINES: usize = 8;

const SEED_L: u32 = 0x51A7_C0DE;
const SEED_R: u32 = 0xA341_316C;

const NEO_SOUL_GUITAR_FILLS: [Option<(f32, f32)>; 32] = [
    None,
    None,
    None,
    None,
    None,
    None,
    Some((69.0, 0.58)),
    None,
    None,
    Some((72.0, 0.52)),
    None,
    Some((74.0, 0.62)),
    None,
    None,
    Some((72.0, 0.44)),
    None,
    None,
    None,
    None,
    None,
    None,
    None,
    Some((67.0, 0.55)),
    None,
    None,
    Some((69.0, 0.58)),
    None,
    None,
    Some((64.0, 0.52)),
    None,
    None,
    None,
];

/// Zero-delay-feedback (Cytomic) state-variable filter for smooth, alias-free resonant filtering.
#[derive(Debug, Clone, Copy, Default)]
struct Svf {
    ic1eq: f32,
    ic2eq: f32,
    last_fc: f32,
    last_q: f32,
    last_sr: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl Svf {
    fn reset(&mut self) {
        self.ic1eq = 0.0;
        self.ic2eq = 0.0;
        self.last_sr = 0.0;
    }

    /// Processes one sample and returns `(lowpass, bandpass, highpass)`.
    fn process(&mut self, input: f32, cutoff_hz: f32, q: f32, sr: f32) -> (f32, f32, f32) {
        let nyq = (sr * 0.44).max(200.0);
        let fc = cutoff_hz.clamp(20.0, nyq);
        // Reuse cached filter coefficients while cutoff/Q/SR are steady (or within 1 Hz).
        if (fc - self.last_fc).abs() > 1.0 || q != self.last_q || sr != self.last_sr {
            let g = fast_tan_approx(PI as f32 * fc / sr);
            let k = 1.0 / q.clamp(0.5, 8.0);
            let a1 = 1.0 / (1.0 + g * (g + k));
            let a2 = g * a1;
            let a3 = g * a2;
            self.last_fc = fc;
            self.last_q = q;
            self.last_sr = sr;
            self.a1 = a1;
            self.a2 = a2;
            self.a3 = a3;
            self.k = k;
        }

        let v3 = input - self.ic2eq;
        let v1 = self.a1 * self.ic1eq + self.a2 * v3;
        let v2 = self.ic2eq + self.a2 * self.ic1eq + self.a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;

        let hp = input - self.k * v1 - v2;
        (v2, v1, hp)
    }
}

/// Simple DC-blocking / sub-rumble highpass filter (~26 Hz).
#[derive(Debug, Clone, Copy, Default)]
struct DcBlocker {
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    fn process(&mut self, x: f32, sr: f32) -> f32 {
        let r = (1.0 - (TAU as f32 * 26.0 / sr.max(1.0))).clamp(0.95, 0.9995);
        let y = x - self.x1 + r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
}

/// Three-stage warm pink-weighting filter for natural acoustic drum/hammer noise.
#[derive(Debug, Clone, Copy, Default)]
struct WarmNoiseFilter {
    b0: f32,
    b1: f32,
    b2: f32,
}

impl WarmNoiseFilter {
    fn reset(&mut self) {
        self.b0 = 0.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
    }

    fn next(&mut self, white: f32) -> f32 {
        self.b0 = 0.997 * self.b0 + white * 0.029;
        self.b1 = 0.985 * self.b1 + white * 0.032;
        self.b2 = 0.950 * self.b2 + white * 0.048;
        (self.b0 + self.b1 + self.b2 + white * 0.185) * 1.35
    }
}

/// Scheduled micro-timed note so chords roll naturally instead of hitting on one robotic sample.
#[derive(Debug, Clone, Copy, Default)]
struct PendingNote {
    active: bool,
    delay_samples: u32,
    is_pluck: bool,
    midi: f32,
    vel: f32,
    decay: f32,
    pan: f32,
    bright: f32,
}

/// Warm unison felt-piano / suitcase Rhodes voice with felt hammer thump & subtle detune.
#[derive(Debug, Clone, Copy, Default)]
struct WarmKeysVoice {
    active: bool,
    freq: f64,
    phase_a: f64,
    phase_b: f64,
    tine_phase: f64,
    vel: f32,
    env: f32,
    tine_env: f32,
    hammer_env: f32,
    attack_env: f32,
    decay_rate: f32,
    tine_decay: f32,
    hammer_decay: f32,
    pan_l: f32,
    pan_r: f32,
    bright: f32,
    age: u64,
    svf: Svf,
}

impl WarmKeysVoice {
    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        midi: f32,
        vel: f32,
        decay_secs: f32,
        pan: f32,
        bright: f32,
        sr: f32,
        age: u64,
    ) {
        self.active = true;
        self.freq = f64::from(midi_to_hz(midi));
        self.phase_a = 0.0;
        self.phase_b = 0.13; // Slight initial phase offset prevents sterile cancellation.
        self.tine_phase = 0.0;
        self.vel = vel.clamp(0.05, 1.0);
        self.env = 1.0;
        self.tine_env = 1.0;
        self.hammer_env = 1.0;
        self.attack_env = 0.0;
        self.decay_rate = (-1.0 / (decay_secs.max(0.12) * sr)).exp();
        self.tine_decay = (-1.0 / (0.065 * sr)).exp();
        self.hammer_decay = (-1.0 / (0.008 * sr)).exp();
        let (pl, pr) = pan_stereo(1.0, pan);
        self.pan_l = pl;
        self.pan_r = pr;
        self.bright = bright.clamp(0.0, 1.0);
        self.age = age;
        self.svf.reset();
    }

    fn next(&mut self, noise: f32, sr: f64, sr_f32: f32) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let atk_step = 1.0 / (0.006 * sr_f32).max(1.0);
        self.attack_env = (self.attack_env + atk_step).min(1.0);
        self.env *= self.decay_rate;
        self.tine_env *= self.tine_decay;
        self.hammer_env *= self.hammer_decay;

        if self.env < 1e-4 {
            self.active = false;
            return (0.0, 0.0);
        }

        // Unison pair detuned by ±1.6 cents for natural acoustic string/tine chorus warmth.
        let dt_a = (self.freq * 0.999_08) / sr;
        let dt_b = (self.freq * 1.000_92) / sr;
        self.phase_a = (self.phase_a + dt_a) % 1.0;
        self.phase_b = (self.phase_b + dt_b) % 1.0;

        // Subtle warm tine harmonic (3x or 5x, never harsh 7x metallic beep).
        let tine_mult = if self.freq * 5.0 < sr * 0.40 {
            5.0
        } else if self.freq * 3.0 < sr * 0.40 {
            3.0
        } else {
            1.0
        };
        self.tine_phase = (self.tine_phase + (self.freq * tine_mult) / sr) % 1.0;

        // Fast polynomial sin/cos + Chebyshev harmonics (zero libm calls per sample).
        let (sa, ca) = fast_sin_cos_turns(self.phase_a as f32);
        let (sb, cb) = fast_sin_cos_turns(self.phase_b as f32);
        let fund = f32::midpoint(sa, sb);
        let h2 = sa * ca + sb * cb;
        let h3 = sa * (3.0 - 4.0 * sa * sa) * (0.14 * self.bright * self.env);
        let tine =
            fast_sin_turns(self.tine_phase as f32) * self.tine_env * (0.10 + 0.14 * self.bright);

        // Soft felt hammer thump filtered warm.
        let hammer = noise * self.hammer_env * 0.16 * self.vel;
        let raw = 0.72 * fund + (0.20 + 0.16 * self.bright * self.vel) * h2 + h3 + tine + hammer;

        // Dynamic warmth filter: opens gently on attack, mellows as the note sustains.
        let cutoff = 750.0 + (1400.0 + 2800.0 * self.bright) * self.vel * (0.35 + 0.65 * self.env);
        let (warm, _, _) = self.svf.process(raw, cutoff, 0.72, sr_f32);

        let sample = warm * self.env * self.attack_env * self.vel;
        (sample * self.pan_l, sample * self.pan_r)
    }
}

/// Physically modeled Karplus-Strong nylon/acoustic plucked string voice.
struct PluckVoice {
    active: bool,
    buf: Vec<f32>,
    write_pos: usize,
    period: f32,
    damp: f32,
    lp_state: f32,
    prev_out: f32,
    energy: f32,
    attack_env: f32,
    pan_l: f32,
    pan_r: f32,
    age: u64,
    body_svf: Svf,
    dc: DcBlocker,
}

impl PluckVoice {
    fn new(sample_rate: u32) -> Self {
        // Enough for E1 (~41 Hz) at the active sample rate.
        let max_len = ((sample_rate as usize) / 38).max(512);
        Self {
            active: false,
            buf: vec![0.0; max_len],
            write_pos: 0,
            period: 200.0,
            damp: 0.996,
            lp_state: 0.0,
            prev_out: 0.0,
            energy: 0.0,
            attack_env: 0.0,
            pan_l: 0.707_106_77,
            pan_r: 0.707_106_77,
            age: 0,
            body_svf: Svf::default(),
            dc: DcBlocker::default(),
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.buf.fill(0.0);
        self.write_pos = 0;
        self.lp_state = 0.0;
        self.prev_out = 0.0;
        self.energy = 0.0;
        self.attack_env = 0.0;
        self.body_svf.reset();
        self.dc.reset();
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        midi: f32,
        vel: f32,
        brightness: f32,
        pan: f32,
        sr: f32,
        rng: &mut u32,
        age: u64,
    ) {
        let hz = midi_to_hz(midi).clamp(55.0, sr * 0.25);
        let max_period = (self.buf.len().saturating_sub(4)) as f32;
        let period = (sr / hz - 0.5).clamp(8.0, max_period);
        let len = (period.ceil() as usize).min(self.buf.len());

        // Fill initial string displacement with warm shaped noise + pick-position comb notch.
        self.buf.fill(0.0);
        let mut smooth = 0.0_f32;
        let alpha = (0.14 + 0.42 * brightness.clamp(0.0, 1.0)).clamp(0.1, 0.7);
        let pick_offset = ((len as f32 * 0.23) as usize).max(1);
        for slot in self.buf.iter_mut().take(len) {
            let n = xorshift_noise(rng);
            smooth += (n - smooth) * alpha;
            *slot = smooth * vel.clamp(0.08, 1.0);
        }
        // Comb filter simulates plucking ~23% from bridge (natural guitar harmonic warmth).
        for i in (pick_offset..len).rev() {
            self.buf[i] -= 0.42 * self.buf[i - pick_offset];
        }
        // Remove DC from burst so string doesn't thump on onset.
        let mean: f32 = self.buf[..len].iter().sum::<f32>() / len.max(1) as f32;
        for s in &mut self.buf[..len] {
            *s -= mean;
        }

        self.active = true;
        self.write_pos = len % self.buf.len();
        self.period = period;
        // Longer decay on lower strings, natural faster decay on high strings.
        let base_damp = 0.9965 - (hz / 4000.0).min(0.004);
        self.damp = base_damp.clamp(0.991, 0.9978);
        self.lp_state = 0.0;
        self.prev_out = 0.0;
        self.energy = 1.0;
        self.attack_env = 0.0;
        let (pl, pr) = pan_stereo(1.0, pan);
        self.pan_l = pl;
        self.pan_r = pr;
        self.age = age;
        self.body_svf.reset();
        self.dc.reset();
    }

    fn next(&mut self, sr_f32: f32) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let atk_step = 1.0 / (0.0025 * sr_f32).max(1.0);
        self.attack_env = (self.attack_env + atk_step).min(1.0);
        let n = self.buf.len();
        let read_pos = (self.write_pos as f32 - self.period + n as f32) % n as f32;
        let idx0 = read_pos as usize % n;
        let idx1 = (idx0 + 1) % n;
        let frac = read_pos - read_pos.floor();
        let delayed = self.buf[idx0] + (self.buf[idx1] - self.buf[idx0]) * frac;

        // Warm nylon bridge lowpass damping.
        let filtered = (0.52 * delayed + 0.48 * self.prev_out) * self.damp;
        self.prev_out = delayed;
        self.lp_state += (filtered - self.lp_state) * 0.72;
        self.buf[self.write_pos] = self.lp_state;
        self.write_pos = (self.write_pos + 1) % n;

        // Track energy to retire silent strings cleanly.
        self.energy = self.energy * 0.9992 + filtered.abs() * 0.002;
        if self.energy < 1e-4 {
            self.active = false;
            return (0.0, 0.0);
        }

        // Subtle acoustic guitar wood body resonance around 195 Hz.
        let clean = self.dc.process(filtered, sr_f32);
        let (_, body, _) = self.body_svf.process(clean, 195.0, 1.6, sr_f32);
        let out = (clean * 0.88 + body * 0.26) * self.attack_env;
        (out * self.pan_l, out * self.pan_r)
    }
}

/// Lush warm ensemble string / dark analog pad voice (pure harmonic blend, never harsh buzz).
#[derive(Debug, Clone, Copy, Default)]
struct WarmEnsembleVoice {
    active: bool,
    releasing: bool,
    freq: f64,
    phase_a: f64,
    phase_b: f64,
    phase_c: f64,
    env: f32,
    target_gain: f32,
}

impl WarmEnsembleVoice {
    fn trigger(&mut self, midi: f32, vel: f32) {
        self.active = true;
        self.releasing = false;
        self.freq = f64::from(midi_to_hz(midi));
        self.target_gain = vel.clamp(0.05, 1.0);
    }

    fn release(&mut self) {
        self.releasing = true;
    }

    fn next(&mut self, sr: f64, sr_f32: f32, detune: f64) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        if self.releasing {
            let rel = (1.0 - 1.0 / (1.35 * sr_f32)).clamp(0.99, 0.999_99);
            self.env *= rel;
            if self.env < 1e-4 {
                self.active = false;
                return (0.0, 0.0);
            }
        } else {
            let atk = (1.0 / (0.48 * sr_f32)).min(1.0);
            self.env += (self.target_gain - self.env) * atk;
        }

        let dt_a = (self.freq * (1.0 - detune)) / sr;
        let dt_b = self.freq / sr;
        let dt_c = (self.freq * (1.0 + detune)) / sr;
        self.phase_a = (self.phase_a + dt_a) % 1.0;
        self.phase_b = (self.phase_b + dt_b) % 1.0;
        self.phase_c = (self.phase_c + dt_c) % 1.0;

        // Warm triangle + soft-saw blend (naturally rolls off highs at -12 dB/oct).
        let tri_a = triangle_wave(self.phase_a);
        let tri_b = fast_sin_turns(self.phase_b as f32);
        let tri_c = triangle_wave(self.phase_c);
        let saw_a = poly_blep_saw(self.phase_a, dt_a) * 0.28;
        let saw_c = poly_blep_saw(self.phase_c, dt_c) * 0.28;

        let l = (0.48 * tri_a + 0.36 * tri_b + saw_a) * self.env;
        let r = (0.48 * tri_c + 0.36 * tri_b + saw_c) * self.env;
        (l, r)
    }
}

/// Round, organic electric P-bass / upright bass with woody finger attack & smooth legato glide.
#[derive(Debug, Clone, Copy, Default)]
struct OrganicBassVoice {
    active: bool,
    freq: f64,
    target_freq: f64,
    phase: f64,
    env: f32,
    pluck_env: f32,
    attack_env: f32,
    decay_rate: f32,
    pluck_decay: f32,
    vel: f32,
    growl: f32,
    base_cutoff: f32,
    env_cutoff: f32,
    svf: Svf,
    thump_svf: Svf,
}

impl OrganicBassVoice {
    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        midi: f32,
        vel: f32,
        decay_secs: f32,
        growl: f32,
        base_cutoff: f32,
        env_cutoff: f32,
        sr: f32,
    ) {
        let f = f64::from(midi_to_hz(midi));
        let was_active = self.active;
        if was_active {
            // Legato retrigger: keep current envelope/attack continuous to avoid single-sample clicks.
            self.env = self.env.max(0.5);
        } else {
            self.freq = f;
            self.attack_env = 0.0;
            self.env = 1.0;
        }
        self.target_freq = f;
        self.active = true;
        self.vel = vel.clamp(0.05, 1.0);
        self.pluck_env = 1.0;
        self.decay_rate = (-1.0 / (decay_secs.max(0.10) * sr)).exp();
        self.pluck_decay = (-1.0 / (0.045 * sr)).exp();
        self.growl = growl.clamp(0.0, 1.0);
        self.base_cutoff = base_cutoff;
        self.env_cutoff = env_cutoff;
    }

    fn next(&mut self, noise: f32, sr: f64, sr_f32: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        let glide = (1.0 / (0.018 * sr)).min(1.0);
        self.freq += (self.target_freq - self.freq) * glide;

        let atk_step = 1.0 / (0.006 * sr_f32).max(1.0);
        self.attack_env = (self.attack_env + atk_step).min(1.0);
        // Smoothly pull env up toward 1.0 during the pluck transient on legato notes.
        if self.pluck_env > 0.72 && self.env < 1.0 {
            self.env = (self.env + atk_step).min(1.0);
        } else {
            self.env *= self.decay_rate;
        }
        self.pluck_env *= self.pluck_decay;

        if self.env < 1e-4 {
            self.active = false;
            return 0.0;
        }

        let dt = self.freq / sr;
        self.phase = (self.phase + dt) % 1.0;

        // Warm P-bass harmonic blend: strong fundamental + warm 2nd + filtered saw growl.
        let (fund, cos_p) = fast_sin_cos_turns(self.phase as f32);
        let h2 = 2.0 * fund * cos_p;
        let saw = poly_blep_saw(self.phase, dt);
        let body = 0.62 * fund + 0.24 * h2 + 0.42 * self.growl * saw;

        let cutoff = self.base_cutoff + self.env_cutoff * self.pluck_env * self.vel;
        let (lp, _, _) = self.svf.process(body, cutoff, 1.15, sr_f32);

        // Subtle finger-on-string woody attack transient.
        let (_, finger, _) = self.thump_svf.process(noise, 520.0, 1.8, sr_f32);
        let attack_wood = finger * self.pluck_env * 0.14 * self.vel;

        let driven = fast_tanh((lp + attack_wood) * 1.25) * 0.88;
        driven * self.env * self.attack_env * self.vel
    }
}

/// Layered weighted studio kick drum (deep sub body + 95 Hz punch + woody mic beater click).
#[derive(Debug, Clone, Copy, Default)]
struct StudioKick {
    active: bool,
    phase: f64,
    punch_phase: f64,
    pitch_env: f32,
    amp_env: f32,
    punch_env: f32,
    click_env: f32,
    base_hz: f32,
    amp_decay: f32,
    pitch_decay: f32,
    punch_decay: f32,
    click_decay: f32,
    vel: f32,
    click_svf: Svf,
}

impl StudioKick {
    fn trigger(&mut self, vel: f32, base_hz: f32, decay_secs: f32, sr: f32) {
        if !self.active || self.amp_env < 0.02 {
            self.phase = 0.0;
            self.punch_phase = 0.0;
        }
        self.active = true;
        self.pitch_env = 1.0;
        self.amp_env = 1.0;
        self.punch_env = 1.0;
        self.click_env = 1.0;
        self.base_hz = base_hz;
        self.pitch_decay = (-1.0 / (0.019 * sr)).exp();
        self.amp_decay = (-1.0 / (decay_secs.max(0.10) * sr)).exp();
        self.punch_decay = (-1.0 / (0.042 * sr)).exp();
        self.click_decay = (-1.0 / (0.004 * sr)).exp();
        self.vel = vel.clamp(0.1, 1.0);
    }

    fn next(&mut self, warm_noise: f32, sr: f64, sr_f32: f32) -> f32 {
        if !self.active {
            return 0.0;
        }
        let freq = f64::from(self.base_hz + 95.0 * self.pitch_env * self.pitch_env);
        self.phase = (self.phase + freq / sr) % 1.0;
        self.punch_phase = (self.punch_phase + 98.0 / sr) % 1.0;

        let sub = fast_sin_turns(self.phase as f32) * self.amp_env;
        let punch = fast_sin_turns(self.punch_phase as f32) * self.punch_env * 0.36;
        let (_, beater, _) = self.click_svf.process(warm_noise, 1850.0, 1.4, sr_f32);
        let click = beater * self.click_env * 0.32;

        self.pitch_env *= self.pitch_decay;
        self.amp_env *= self.amp_decay;
        self.punch_env *= self.punch_decay;
        self.click_env *= self.click_decay;
        if self.amp_env < 1e-4 {
            self.active = false;
        }
        (fast_tanh(sub * 1.25 + punch + click) * 0.90) * self.vel
    }
}

/// Acoustic-style studio snare & woody rimshot using pink-weighted stereo wire noise.
#[derive(Debug, Clone, Copy, Default)]
struct StudioSnare {
    active: bool,
    rim_mode: bool,
    phase_a: f64,
    phase_b: f64,
    body_env: f32,
    wire_env: f32,
    body_decay: f32,
    wire_decay: f32,
    vel: f32,
    hp_l: Svf,
    hp_r: Svf,
    lp_l: Svf,
    lp_r: Svf,
}

impl StudioSnare {
    fn trigger(&mut self, vel: f32, decay_secs: f32, rim_mode: bool, sr: f32) {
        self.active = true;
        self.rim_mode = rim_mode;
        self.phase_a = 0.0;
        self.phase_b = 0.0;
        self.body_env = 1.0;
        self.wire_env = 1.0;
        let body_t = if rim_mode { 0.022 } else { 0.058 };
        self.body_decay = (-1.0 / (body_t * sr)).exp();
        self.wire_decay = (-1.0 / (decay_secs.max(0.03) * sr)).exp();
        self.vel = vel.clamp(0.05, 1.0);
    }

    fn next(&mut self, warm_l: f32, warm_r: f32, sr: f64, sr_f32: f32) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let (f_a, f_b) = if self.rim_mode {
            (430.0, 910.0)
        } else {
            (188.0 + 48.0 * self.body_env, 318.0)
        };
        self.phase_a = (self.phase_a + f64::from(f_a) / sr) % 1.0;
        self.phase_b = (self.phase_b + f_b / sr) % 1.0;

        let shell = (fast_sin_turns(self.phase_a as f32) * 0.72
            + fast_sin_turns(self.phase_b as f32) * 0.28)
            * self.body_env
            * if self.rim_mode { 0.65 } else { 0.48 };

        // Band-shaped stereo snare wires (1.6 kHz – 8.2 kHz): warm & crisp, zero digital harshness.
        let (_, _, hi_l) = self.hp_l.process(warm_l, 1600.0, 0.75, sr_f32);
        let (_, _, hi_r) = self.hp_r.process(warm_r, 1600.0, 0.75, sr_f32);
        let (wires_l, _, _) = self.lp_l.process(hi_l, 8200.0, 0.8, sr_f32);
        let (wires_r, _, _) = self.lp_r.process(hi_r, 8200.0, 0.8, sr_f32);

        let wire_gain = if self.rim_mode { 0.22 } else { 0.92 };
        let l = fast_tanh((shell + wires_l * self.wire_env * wire_gain) * 1.15) * 0.82 * self.vel;
        let r = fast_tanh((shell + wires_r * self.wire_env * wire_gain) * 1.15) * 0.82 * self.vel;

        self.body_env *= self.body_decay;
        self.wire_env *= self.wire_decay;
        if self.wire_env < 1e-4 && self.body_env < 1e-4 {
            self.active = false;
        }
        (l, r)
    }
}

/// Silky band-shaped acoustic hi-hat / brushed shaker (100% filtered noise, zero aliased squares).
#[derive(Debug, Clone, Copy, Default)]
struct SilkyPercussion {
    active: bool,
    env: f32,
    attack_env: f32,
    attack_step: f32,
    decay_rate: f32,
    vel: f32,
    pan_l: f32,
    pan_r: f32,
    hp_hz: f32,
    lp_hz: f32,
    hp_l: Svf,
    hp_r: Svf,
    lp_l: Svf,
    lp_r: Svf,
}

impl SilkyPercussion {
    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        vel: f32,
        attack_secs: f32,
        decay_secs: f32,
        pan: f32,
        hp_hz: f32,
        lp_hz: f32,
        sr: f32,
    ) {
        self.active = true;
        self.env = 1.0;
        self.attack_env = 0.0;
        self.attack_step = 1.0 / (attack_secs.max(0.0005) * sr).max(1.0);
        self.decay_rate = (-1.0 / (decay_secs.max(0.015) * sr)).exp();
        self.vel = vel.clamp(0.05, 1.0);
        let (pl, pr) = pan_stereo(1.0, pan);
        self.pan_l = 0.5 + 0.65 * pl;
        self.pan_r = 0.5 + 0.65 * pr;
        self.hp_hz = hp_hz;
        self.lp_hz = lp_hz;
    }

    fn next(&mut self, noise_l: f32, noise_r: f32, sr_f32: f32) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        self.attack_env = (self.attack_env + self.attack_step).min(1.0);
        let (_, _, hi_l) = self.hp_l.process(noise_l, self.hp_hz, 0.85, sr_f32);
        let (_, _, hi_r) = self.hp_r.process(noise_r, self.hp_hz, 0.85, sr_f32);
        let (silky_l, _, _) = self.lp_l.process(hi_l, self.lp_hz, 0.75, sr_f32);
        let (silky_r, _, _) = self.lp_r.process(hi_r, self.lp_hz, 0.75, sr_f32);

        let amp = self.env * self.attack_env * self.vel * 0.42;
        self.env *= self.decay_rate;
        if self.env < 1e-4 {
            self.active = false;
        }
        (silky_l * amp * self.pan_l, silky_r * amp * self.pan_r)
    }
}

/// Lush Juno-style stereo analog chorus for keys and ensemble strings.
struct StereoChorus {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    write: usize,
    phase: f64,
}

impl StereoChorus {
    fn new(sample_rate: u32) -> Self {
        let len = ((sample_rate as usize) * 35 / 1000).max(256);
        Self {
            buf_l: vec![0.0; len],
            buf_r: vec![0.0; len],
            write: 0,
            phase: 0.0,
        }
    }

    fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
    }

    fn process(&mut self, in_l: f32, in_r: f32, sr: f64, mix: f32) -> (f32, f32) {
        let n = self.buf_l.len();
        self.buf_l[self.write] = in_l;
        self.buf_r[self.write] = in_r;

        self.phase = (self.phase + 0.42 / sr) % 1.0;
        let (mod_l, mod_r) = fast_sin_cos_turns(self.phase as f32);

        let max_d = (n.saturating_sub(4)) as f32;
        let d_l = ((0.0095 + 0.0032 * mod_l) * sr as f32).clamp(2.0, max_d);
        let d_r = ((0.0110 + 0.0032 * mod_r) * sr as f32).clamp(2.0, max_d);

        let wet_l = read_delay_linear(&self.buf_l, self.write, d_l);
        let wet_r = read_delay_linear(&self.buf_r, self.write, d_r);
        self.write = (self.write + 1) % n;

        (
            in_l * (1.0 - mix) + wet_l * mix,
            in_r * (1.0 - mix) + wet_r * mix,
        )
    }
}

/// Dark analog stereo tape echo for subtle rhythmic depth.
struct TapeDelay {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    write: usize,
    lp_l: f32,
    lp_r: f32,
    hp_l: DcBlocker,
    hp_r: DcBlocker,
}

impl TapeDelay {
    fn new(sample_rate: u32) -> Self {
        let len = ((sample_rate as usize) * 850 / 1000).max(1024);
        Self {
            buf_l: vec![0.0; len],
            buf_r: vec![0.0; len],
            write: 0,
            lp_l: 0.0,
            lp_r: 0.0,
            hp_l: DcBlocker::default(),
            hp_r: DcBlocker::default(),
        }
    }

    fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.hp_l.reset();
        self.hp_r.reset();
    }

    fn process(
        &mut self,
        in_l: f32,
        in_r: f32,
        delay_l_secs: f32,
        delay_r_secs: f32,
        feedback: f32,
        sr: f32,
    ) -> (f32, f32) {
        let n = self.buf_l.len();
        let max_d = (n.saturating_sub(4)) as f32;
        let dl = (delay_l_secs * sr).clamp(4.0, max_d);
        let dr = (delay_r_secs * sr).clamp(4.0, max_d);

        let tap_l = read_delay_linear(&self.buf_l, self.write, dl);
        let tap_r = read_delay_linear(&self.buf_r, self.write, dr);

        // Warm tape rolloff (~2.5 kHz) and gentle saturation in cross-fed feedback path.
        let w = TAU as f32 * 2500.0 / sr.max(1.0);
        let lp_a = (w / (1.0 + w)).clamp(0.05, 0.8);
        self.lp_l += (tap_l - self.lp_l) * lp_a;
        self.lp_r += (tap_r - self.lp_r) * lp_a;
        let fb_l = self.hp_l.process(self.lp_l, sr);
        let fb_r = self.hp_r.process(self.lp_r, sr);

        self.buf_l[self.write] = fast_tanh(in_l + fb_r * feedback);
        self.buf_r[self.write] = fast_tanh(in_r + fb_l * feedback);
        self.write = (self.write + 1) % n;

        (fb_l, fb_r)
    }
}

/// Allpass input diffuser used before the FDN tank for dense, smooth early reflections.
struct AllpassDiffuser {
    buf: Vec<f32>,
    pos: usize,
    coeff: f32,
}

impl AllpassDiffuser {
    fn new(samples: usize, coeff: f32) -> Self {
        Self {
            buf: vec![0.0; samples.max(8)],
            pos: 0,
            coeff,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }

    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.buf[self.pos];
        let v = input - self.coeff * delayed;
        self.buf[self.pos] = v;
        self.pos = (self.pos + 1) % self.buf.len();
        delayed + self.coeff * v
    }
}

/// Lush 8-channel modulated Hadamard FDN studio reverb with pre-delay, diffusion, and warm damping.
struct StudioReverb {
    pre_l: Vec<f32>,
    pre_r: Vec<f32>,
    pre_pos: usize,
    diff_l: [AllpassDiffuser; 2],
    diff_r: [AllpassDiffuser; 2],
    tanks: [Vec<f32>; FDN_LINES],
    tank_pos: [usize; FDN_LINES],
    tank_base_delays: [f32; FDN_LINES],
    tank_lp: [f32; FDN_LINES],
    tank_dc: [DcBlocker; FDN_LINES],
    mod_phases: [f64; FDN_LINES],
}

impl StudioReverb {
    fn new(sample_rate: u32) -> Self {
        const TANK_MS: [f32; FDN_LINES] = [29.7, 37.1, 41.3, 47.9, 53.3, 61.7, 67.3, 73.1];
        let sr = sample_rate.max(8000) as f32;
        let pre_len = ((sr * 0.018) as usize).max(16);

        let diff_l = [
            AllpassDiffuser::new((sr * 0.0047) as usize, 0.62),
            AllpassDiffuser::new((sr * 0.0113) as usize, 0.56),
        ];
        let diff_r = [
            AllpassDiffuser::new((sr * 0.0053) as usize, 0.62),
            AllpassDiffuser::new((sr * 0.0127) as usize, 0.56),
        ];

        let mut base = [0.0_f32; FDN_LINES];
        let tanks = std::array::from_fn(|i| {
            let d = (sr * TANK_MS[i] * 0.001).max(32.0);
            base[i] = d;
            vec![0.0_f32; (d as usize) + 64]
        });

        Self {
            pre_l: vec![0.0; pre_len],
            pre_r: vec![0.0; pre_len],
            pre_pos: 0,
            diff_l,
            diff_r,
            tanks,
            tank_pos: [0; FDN_LINES],
            tank_base_delays: base,
            tank_lp: [0.0; FDN_LINES],
            tank_dc: [DcBlocker::default(); FDN_LINES],
            mod_phases: [0.0, 0.13, 0.27, 0.41, 0.53, 0.67, 0.79, 0.91],
        }
    }

    fn reset(&mut self) {
        self.pre_l.fill(0.0);
        self.pre_r.fill(0.0);
        self.pre_pos = 0;
        for d in &mut self.diff_l {
            d.reset();
        }
        for d in &mut self.diff_r {
            d.reset();
        }
        for t in &mut self.tanks {
            t.fill(0.0);
        }
        self.tank_pos.fill(0);
        self.tank_lp.fill(0.0);
        for dc in &mut self.tank_dc {
            dc.reset();
        }
        self.mod_phases = [0.0, 0.13, 0.27, 0.41, 0.53, 0.67, 0.79, 0.91];
    }

    fn process(&mut self, in_l: f32, in_r: f32, decay: f32, damp_hz: f32, sr: f64) -> (f32, f32) {
        const MOD_RATES: [f64; FDN_LINES] = [0.31, 0.37, 0.43, 0.49, 0.53, 0.61, 0.67, 0.73];
        let sr_f32 = sr as f32;

        // Pre-delay + stereo input diffusion.
        let pd_l = self.pre_l[self.pre_pos];
        let pd_r = self.pre_r[self.pre_pos];
        self.pre_l[self.pre_pos] = in_l;
        self.pre_r[self.pre_pos] = in_r;
        self.pre_pos = (self.pre_pos + 1) % self.pre_l.len();

        let mut dl = pd_l;
        let mut dr = pd_r;
        for d in &mut self.diff_l {
            dl = d.process(dl);
        }
        for d in &mut self.diff_r {
            dr = d.process(dr);
        }

        // Read modulated tank taps + warm high-frequency damping.
        let w = TAU as f32 * damp_hz / sr_f32.max(1.0);
        let lp_a = (w / (1.0 + w)).clamp(0.05, 0.85);
        let mod_depth = (sr_f32 * 0.00055).min(20.0);
        let mut read = [0.0_f32; FDN_LINES];
        for i in 0..FDN_LINES {
            self.mod_phases[i] = (self.mod_phases[i] + MOD_RATES[i] / sr) % 1.0;
            let wobble = fast_sin_turns(self.mod_phases[i] as f32) * mod_depth;
            let max_d = (self.tanks[i].len().saturating_sub(4)) as f32;
            let delay = (self.tank_base_delays[i] + wobble).clamp(8.0, max_d);
            let raw = read_delay_linear(&self.tanks[i], self.tank_pos[i], delay);
            self.tank_lp[i] += (raw - self.tank_lp[i]) * lp_a;
            read[i] = self.tank_dc[i].process(self.tank_lp[i], sr_f32);
        }

        // Orthogonal 8x8 Walsh-Hadamard mixing matrix (energy-preserving).
        let mixed = hadamard_8(read);
        let fb = decay.clamp(0.25, 0.88) * 0.353_553_4; // 1 / sqrt(8)
        let inject = [dl, dr, dl, dr, -dl, -dr, dl, -dr];
        for i in 0..FDN_LINES {
            let pos = self.tank_pos[i];
            self.tanks[i][pos] = inject[i] * 0.35 + mixed[i] * fb;
            self.tank_pos[i] = (pos + 1) % self.tanks[i].len();
        }

        let out_l = (read[0] + read[2] - read[4] + read[6]) * 0.36;
        let out_r = (read[1] - read[3] + read[5] + read[7]) * 0.36;
        (out_l, out_r)
    }
}

/// Linked-stereo VCA mix-bus glue compressor for cohesive, warm studio dynamics.
#[derive(Debug, Clone, Copy)]
struct BusCompressor {
    env: f32,
}

impl Default for BusCompressor {
    fn default() -> Self {
        Self { env: 0.0 }
    }
}

impl BusCompressor {
    fn reset(&mut self) {
        self.env = 0.0;
    }

    fn process(&mut self, l: f32, r: f32, sr: f32) -> (f32, f32) {
        // Soft-knee bus glue above ~-11 dBFS (0.28 linear).
        const THRESH: f32 = 0.28;
        let det = l.abs().max(r.abs());
        let coeff = if det > self.env {
            (1.0 - 1.0 / (0.014 * sr)).clamp(0.8, 0.9999)
        } else {
            (1.0 - 1.0 / (0.115 * sr)).clamp(0.8, 0.9999)
        };
        self.env = det + (self.env - det) * coeff;

        let gain = if self.env > THRESH {
            // Hardware/WASM-native sqrt gives smooth ~2:1 compression with zero libm powf calls.
            (THRESH / self.env).sqrt()
        } else {
            1.0
        };
        let makeup = 1.24;
        (l * gain * makeup, r * gain * makeup)
    }
}

/// Real-time deterministic hi-fi music generator owned by [`SignalGenerator`](crate::sources::SignalGenerator).
pub(crate) struct MusicGenerator {
    style: MusicStyle,
    step_index: u64,
    samples_until_step: f64,
    voice_age: u64,
    rng_l: u32,
    rng_r: u32,
    warm_l: WarmNoiseFilter,
    warm_r: WarmNoiseFilter,
    pad_lfo: f64,

    pending: [PendingNote; MAX_PENDING_NOTES],
    keys: [WarmKeysVoice; MAX_KEYS_VOICES],
    plucks: Vec<PluckVoice>,
    pads: [WarmEnsembleVoice; MAX_PAD_VOICES],
    pad_svf_l: Svf,
    pad_svf_r: Svf,
    bass: OrganicBassVoice,
    kick: StudioKick,
    snare: StudioSnare,
    hat: SilkyPercussion,
    shaker: SilkyPercussion,

    chorus: StereoChorus,
    tape_delay: TapeDelay,
    reverb: StudioReverb,
    bus_comp: BusCompressor,
    dc_l: DcBlocker,
    dc_r: DcBlocker,
}

impl MusicGenerator {
    pub(crate) fn new(style: MusicStyle, sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let plucks = (0..MAX_PLUCK_VOICES).map(|_| PluckVoice::new(sr)).collect();
        Self {
            style,
            step_index: 0,
            samples_until_step: 0.0,
            voice_age: 0,
            rng_l: SEED_L,
            rng_r: SEED_R,
            warm_l: WarmNoiseFilter::default(),
            warm_r: WarmNoiseFilter::default(),
            pad_lfo: 0.0,
            pending: [PendingNote::default(); MAX_PENDING_NOTES],
            keys: [WarmKeysVoice::default(); MAX_KEYS_VOICES],
            plucks,
            pads: [WarmEnsembleVoice::default(); MAX_PAD_VOICES],
            pad_svf_l: Svf::default(),
            pad_svf_r: Svf::default(),
            bass: OrganicBassVoice::default(),
            kick: StudioKick::default(),
            snare: StudioSnare::default(),
            hat: SilkyPercussion::default(),
            shaker: SilkyPercussion::default(),
            chorus: StereoChorus::new(sr),
            tape_delay: TapeDelay::new(sr),
            reverb: StudioReverb::new(sr),
            bus_comp: BusCompressor::default(),
            dc_l: DcBlocker::default(),
            dc_r: DcBlocker::default(),
        }
    }

    pub(crate) fn set_style(&mut self, style: MusicStyle) {
        if self.style != style {
            self.style = style;
            self.reset();
        }
    }

    pub(crate) fn reset(&mut self) {
        self.step_index = 0;
        self.samples_until_step = 0.0;
        self.voice_age = 0;
        self.rng_l = SEED_L;
        self.rng_r = SEED_R;
        self.warm_l.reset();
        self.warm_r.reset();
        self.pad_lfo = 0.0;
        self.pending = [PendingNote::default(); MAX_PENDING_NOTES];
        self.keys = [WarmKeysVoice::default(); MAX_KEYS_VOICES];
        for p in &mut self.plucks {
            p.reset();
        }
        self.pads = [WarmEnsembleVoice::default(); MAX_PAD_VOICES];
        self.pad_svf_l.reset();
        self.pad_svf_r.reset();
        self.bass = OrganicBassVoice::default();
        self.kick = StudioKick::default();
        self.snare = StudioSnare::default();
        self.hat = SilkyPercussion::default();
        self.shaker = SilkyPercussion::default();
        self.chorus.reset();
        self.tape_delay.reset();
        self.reverb.reset();
        self.bus_comp.reset();
        self.dc_l.reset();
        self.dc_r.reset();
    }

    /// Generates one stereo hi-fi studio sample pair at `sr` Hz.
    pub(crate) fn next_frame(&mut self, sr: f64) -> (f32, f32) {
        let sr_f32 = sr as f32;
        self.advance_sequencer(sr, sr_f32);

        let raw_l = xorshift_noise(&mut self.rng_l);
        let raw_r = xorshift_noise(&mut self.rng_r);
        let warm_l = self.warm_l.next(raw_l);
        let warm_r = self.warm_r.next(raw_r);

        // 1. Keys / Felt Rhodes bus -> lush stereo analog chorus
        let (mut keys_l, mut keys_r) = (0.0_f32, 0.0_f32);
        for v in &mut self.keys {
            let (vl, vr) = v.next(warm_l, sr, sr_f32);
            keys_l += vl;
            keys_r += vr;
        }
        let chorus_mix = match self.style {
            MusicStyle::NeoSoul => 0.34,
            MusicStyle::DeepHouse => 0.42,
            MusicStyle::AcousticPluck => 0.22,
            MusicStyle::DrumsAndBass => 0.20,
        };
        let (keys_l, keys_r) = self.chorus.process(keys_l, keys_r, sr, chorus_mix);

        // 2. Physically modeled acoustic plucked strings
        let (mut pluck_l, mut pluck_r) = (0.0_f32, 0.0_f32);
        for p in &mut self.plucks {
            let (pl, pr) = p.next(sr_f32);
            pluck_l += pl;
            pluck_r += pr;
        }

        // 3. Warm ensemble strings / dark analog pad
        let (pad_l, pad_r) = self.render_pad(sr, sr_f32);

        // 4. Organic bass & studio drum kit
        let bass = self.bass.next(warm_l, sr, sr_f32);
        let kick = self.kick.next(warm_l, sr, sr_f32);
        let (snare_l, snare_r) = self.snare.next(warm_l, warm_r, sr, sr_f32);
        let (hat_l, hat_r) = self.hat.next(raw_l, raw_r, sr_f32);
        let (shk_l, shk_r) = self.shaker.next(warm_l, warm_r, sr_f32);

        // 5. Studio sends & master console bus
        let (del_l, del_r, del_ret) =
            self.render_tape_delay((keys_l, keys_r), (pluck_l, pluck_r), sr_f32);
        let (rev_l, rev_r, rev_ret) = self.render_reverb(
            (keys_l, keys_r),
            (pluck_l, pluck_r),
            (pad_l, pad_r),
            (del_l, del_r),
            (snare_l + hat_l, snare_r + hat_r),
            sr,
        );

        let (k_g, pl_g, p_g, b_g, dr_g) = match self.style {
            MusicStyle::NeoSoul => (0.36, 0.34, 0.18, 0.44, 0.50),
            MusicStyle::AcousticPluck => (0.34, 0.48, 0.28, 0.34, 0.24),
            MusicStyle::DeepHouse => (0.30, 0.24, 0.30, 0.44, 0.56),
            MusicStyle::DrumsAndBass => (0.28, 0.20, 0.10, 0.46, 0.62),
        };
        let drums_l = kick + snare_l * 0.85 + hat_l * 0.65 + shk_l * 0.45;
        let drums_r = kick + snare_r * 0.85 + hat_r * 0.65 + shk_r * 0.45;

        let mix_l = keys_l * k_g
            + pluck_l * pl_g
            + pad_l * p_g
            + bass * b_g
            + drums_l * dr_g
            + del_l * del_ret
            + rev_l * rev_ret;
        let mix_r = keys_r * k_g
            + pluck_r * pl_g
            + pad_r * p_g
            + bass * b_g
            + drums_r * dr_g
            + del_r * del_ret
            + rev_r * rev_ret;

        let clean_l = self.dc_l.process(mix_l, sr_f32);
        let clean_r = self.dc_r.process(mix_r, sr_f32);
        let (glued_l, glued_r) = self.bus_comp.process(clean_l, clean_r, sr_f32);
        (
            fast_tanh(glued_l * 1.05) * 0.88,
            fast_tanh(glued_r * 1.05) * 0.88,
        )
    }

    fn advance_sequencer(&mut self, sr: f64, sr_f32: f32) {
        if self.samples_until_step <= 0.0 {
            let step = self.step_index;
            self.trigger_step(step, sr_f32);
            self.step_index = self.step_index.wrapping_add(1);
            let sixteenth = 60.0 / self.style.bpm() / 4.0;
            let swing = match self.style {
                MusicStyle::NeoSoul => 0.085,
                MusicStyle::DrumsAndBass => 0.055,
                MusicStyle::AcousticPluck => 0.025,
                MusicStyle::DeepHouse => 0.03,
            };
            let mult = if step % 2 == 0 {
                1.0 + swing
            } else {
                1.0 - swing
            };
            self.samples_until_step += sixteenth * mult * sr;
        }
        self.samples_until_step -= 1.0;
        self.dispatch_pending_notes(sr_f32);
    }

    fn render_pad(&mut self, sr: f64, sr_f32: f32) -> (f32, f32) {
        self.pad_lfo = (self.pad_lfo + 0.14 / sr) % 1.0;
        let pad_mod = 0.5 + 0.5 * fast_sin_turns(self.pad_lfo as f32);
        let (mut pad_l, mut pad_r) = (0.0_f32, 0.0_f32);
        for v in &mut self.pads {
            let (vl, vr) = v.next(sr, sr_f32, 0.0038);
            pad_l += vl;
            pad_r += vr;
        }
        let pad_fc = match self.style {
            MusicStyle::DeepHouse => 720.0 + 1150.0 * pad_mod,
            MusicStyle::AcousticPluck => 850.0 + 950.0 * pad_mod,
            MusicStyle::NeoSoul => 650.0 + 600.0 * pad_mod,
            MusicStyle::DrumsAndBass => 700.0 + 500.0 * pad_mod,
        };
        let (l, _, _) = self.pad_svf_l.process(pad_l, pad_fc, 0.78, sr_f32);
        let (r, _, _) = self.pad_svf_r.process(pad_r, pad_fc, 0.78, sr_f32);
        (l, r)
    }

    fn render_tape_delay(
        &mut self,
        keys: (f32, f32),
        pluck: (f32, f32),
        sr_f32: f32,
    ) -> (f32, f32, f32) {
        let beat_secs = (60.0 / self.style.bpm()) as f32;
        let (in_l, in_r, fb, ret) = match self.style {
            MusicStyle::NeoSoul => (
                pluck.0 * 0.55 + keys.0 * 0.12,
                pluck.1 * 0.55 + keys.1 * 0.12,
                0.36,
                0.30,
            ),
            MusicStyle::AcousticPluck => (pluck.0 * 0.30, pluck.1 * 0.30, 0.32, 0.24),
            MusicStyle::DeepHouse => (
                keys.0 * 0.45 + pluck.0 * 0.35,
                keys.1 * 0.45 + pluck.1 * 0.35,
                0.46,
                0.38,
            ),
            MusicStyle::DrumsAndBass => (keys.0 * 0.22, keys.1 * 0.22, 0.28, 0.18),
        };
        let (l, r) =
            self.tape_delay
                .process(in_l, in_r, beat_secs * 0.75, beat_secs * 0.50, fb, sr_f32);
        (l, r, ret)
    }

    fn render_reverb(
        &mut self,
        keys: (f32, f32),
        pluck: (f32, f32),
        pad: (f32, f32),
        delay: (f32, f32),
        drums: (f32, f32),
        sr: f64,
    ) -> (f32, f32, f32) {
        let (decay, damp, ret, drum_room) = match self.style {
            MusicStyle::NeoSoul => (0.64, 3800.0, 0.32, 0.16),
            MusicStyle::AcousticPluck => (0.78, 4400.0, 0.44, 0.18),
            MusicStyle::DeepHouse => (0.72, 3400.0, 0.34, 0.14),
            MusicStyle::DrumsAndBass => (0.52, 3600.0, 0.22, 0.20),
        };
        let in_l =
            keys.0 * 0.38 + pluck.0 * 0.44 + pad.0 * 0.50 + delay.0 * 0.35 + drums.0 * drum_room;
        let in_r =
            keys.1 * 0.38 + pluck.1 * 0.44 + pad.1 * 0.50 + delay.1 * 0.35 + drums.1 * drum_room;
        let (l, r) = self.reverb.process(in_l, in_r, decay, damp, sr);
        (l, r, ret)
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_note(
        &mut self,
        delay_ms: f32,
        is_pluck: bool,
        midi: f32,
        vel: f32,
        decay: f32,
        pan: f32,
        bright: f32,
        sr: f32,
    ) {
        if let Some(slot) = self.pending.iter_mut().find(|n| !n.active) {
            *slot = PendingNote {
                active: true,
                delay_samples: (delay_ms.max(0.0) * 0.001 * sr) as u32,
                is_pluck,
                midi,
                vel,
                decay,
                pan,
                bright,
            };
        }
    }

    fn dispatch_pending_notes(&mut self, sr: f32) {
        for i in 0..MAX_PENDING_NOTES {
            if !self.pending[i].active {
                continue;
            }
            if self.pending[i].delay_samples > 0 {
                self.pending[i].delay_samples -= 1;
                continue;
            }
            let note = self.pending[i];
            self.pending[i].active = false;
            if note.is_pluck {
                self.trigger_pluck(note.midi, note.vel, note.bright, note.pan, sr);
            } else {
                self.trigger_keys(note.midi, note.vel, note.decay, note.pan, note.bright, sr);
            }
        }
    }

    fn trigger_keys(&mut self, midi: f32, vel: f32, decay: f32, pan: f32, bright: f32, sr: f32) {
        let slot = self.keys.iter().position(|v| !v.active).unwrap_or_else(|| {
            self.keys
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| a.env.total_cmp(&b.env))
                .map_or(0, |(i, _)| i)
        });
        self.voice_age = self.voice_age.wrapping_add(1);
        self.keys[slot].trigger(midi, vel, decay, pan, bright, sr, self.voice_age);
    }

    fn trigger_pluck(&mut self, midi: f32, vel: f32, bright: f32, pan: f32, sr: f32) {
        let slot = self
            .plucks
            .iter()
            .position(|v| !v.active)
            .unwrap_or_else(|| {
                self.plucks
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.energy.total_cmp(&b.energy))
                    .map_or(0, |(i, _)| i)
            });
        self.voice_age = self.voice_age.wrapping_add(1);
        self.plucks[slot].trigger(midi, vel, bright, pan, sr, &mut self.rng_l, self.voice_age);
    }

    fn trigger_pad_chord(&mut self, notes: &[f32], vel: f32) {
        for (i, voice) in self.pads.iter_mut().enumerate() {
            if let Some(&midi) = notes.get(i) {
                voice.trigger(midi, vel);
            } else {
                voice.release();
            }
        }
    }

    fn trigger_step(&mut self, step: u64, sr: f32) {
        match self.style {
            MusicStyle::NeoSoul => self.step_neo_soul(step, sr),
            MusicStyle::AcousticPluck => self.step_acoustic(step, sr),
            MusicStyle::DeepHouse => self.step_deep_house(step, sr),
            MusicStyle::DrumsAndBass => self.step_drums_and_bass(step, sr),
        }
    }

    /// 8-bar Warm Rhodes & Pocket Groove (90 BPM): Dm9 -> G13 -> Cmaj9 -> A7#5 -> Dm9 -> Bbmaj7 -> Em7b5 -> A7b9.
    fn step_neo_soul(&mut self, step: u64, sr: f32) {
        const CHORDS: [[f32; 4]; 8] = [
            [53.0, 57.0, 60.0, 64.0], // Dm9
            [53.0, 57.0, 59.0, 64.0], // G13
            [52.0, 55.0, 59.0, 62.0], // Cmaj9
            [55.0, 59.0, 61.0, 65.0], // A7#5
            [53.0, 57.0, 60.0, 64.0], // Dm9
            [53.0, 57.0, 60.0, 62.0], // Bbmaj9
            [52.0, 55.0, 58.0, 62.0], // Em7b5
            [55.0, 58.0, 61.0, 64.0], // A7b9
        ];
        const ROOTS: [f32; 8] = [38.0, 43.0, 36.0, 33.0, 38.0, 34.0, 40.0, 33.0];

        let bar = ((step / 16) % 8) as usize;
        let s = (step % 16) as usize;
        let chord = CHORDS[bar];

        // Humanized rolled Rhodes chords (16 ms spread across notes, nuanced velocity).
        if s == 0 {
            let pans = [-0.46_f32, -0.14, 0.18, 0.48];
            let vels = [0.62_f32, 0.54, 0.58, 0.68];
            for (i, &note) in chord.iter().enumerate() {
                self.schedule_note(
                    i as f32 * 16.0,
                    false,
                    note,
                    vels[i],
                    2.2,
                    pans[i],
                    0.46,
                    sr,
                );
            }
            self.trigger_pad_chord(&[chord[0], chord[2], chord[3] + 12.0], 0.28);
        } else if s == 10 {
            for (i, &note) in chord.iter().enumerate() {
                self.schedule_note(
                    i as f32 * 12.0,
                    false,
                    note,
                    0.36,
                    0.85,
                    -0.36 + 0.24 * i as f32,
                    0.38,
                    sr,
                );
            }
        }

        // Sparse nylon-guitar response phrases echoing in stereo tape delay.
        if let Some((note, vel)) = NEO_SOUL_GUITAR_FILLS[(step % 32) as usize] {
            let pan = if step % 4 == 0 { -0.22 } else { 0.22 };
            self.schedule_note(8.0, true, note, vel, 1.5, pan, 0.52, sr);
        }

        // Deep round P-bass pocket.
        let root = ROOTS[bar];
        match s {
            0 => self.bass.trigger(root, 0.88, 0.72, 0.22, 180.0, 340.0, sr),
            7 => self
                .bass
                .trigger(root + 7.0, 0.58, 0.28, 0.20, 170.0, 280.0, sr),
            10 => self
                .bass
                .trigger(root + 12.0, 0.72, 0.42, 0.28, 200.0, 380.0, sr),
            14 => {
                let next_root = ROOTS[(bar + 1) % 8];
                let lead_in = if next_root > root {
                    next_root - 1.0
                } else {
                    next_root + 2.0
                };
                self.bass
                    .trigger(lead_in, 0.60, 0.24, 0.24, 185.0, 320.0, sr);
            }
            _ => {}
        }

        // Laid-back studio pocket drums (kick, crisp snare + woody rim ghosts, silky hats & shaker).
        match s {
            0 => self.kick.trigger(0.92, 46.0, 0.26, sr),
            7 => self.kick.trigger(0.48, 47.0, 0.18, sr),
            10 => self.kick.trigger(0.78, 46.0, 0.23, sr),
            _ => {}
        }
        match s {
            4 | 12 => self.snare.trigger(0.84, 0.15, false, sr),
            9 => self.snare.trigger(0.28, 0.055, true, sr),
            15 if bar % 2 == 1 => self.snare.trigger(0.24, 0.06, false, sr),
            _ => {}
        }
        if s == 14 {
            self.hat
                .trigger(0.52, 0.001, 0.22, 0.28, 6600.0, 14_500.0, sr);
        } else if s % 2 == 0 {
            let vel = if s % 4 == 0 { 0.44 } else { 0.26 };
            self.hat
                .trigger(vel, 0.0008, 0.042, 0.26, 7400.0, 15_000.0, sr);
        }
        let shk_vel = if s % 4 == 2 { 0.30 } else { 0.14 };
        self.shaker
            .trigger(shk_vel, 0.008, 0.045, -0.32, 4800.0, 11_000.0, sr);
    }

    /// 4-bar Acoustic Pluck & Strings (84 BPM): Ebmaj9 -> Cm9 -> Abmaj7 -> Bb13sus4.
    fn step_acoustic(&mut self, step: u64, sr: f32) {
        const GUITAR_ARPS: [[f32; 8]; 4] = [
            [51.0, 58.0, 62.0, 65.0, 70.0, 65.0, 62.0, 58.0], // Ebmaj9
            [48.0, 55.0, 58.0, 62.0, 67.0, 62.0, 58.0, 55.0], // Cm9
            [44.0, 51.0, 55.0, 60.0, 63.0, 60.0, 55.0, 51.0], // Abmaj7
            [46.0, 53.0, 58.0, 60.0, 65.0, 60.0, 58.0, 53.0], // Bb13sus4
        ];
        const PIANO_CHORDS: [[f32; 3]; 4] = [
            [62.0, 65.0, 70.0],
            [58.0, 62.0, 67.0],
            [60.0, 63.0, 67.0],
            [60.0, 65.0, 68.0],
        ];
        const BASS_ROOTS: [f32; 4] = [39.0, 36.0, 32.0, 34.0];

        let bar = ((step / 16) % 4) as usize;
        let s = (step % 16) as usize;

        // Warm fingerpicked acoustic guitar on 8th notes with subtle stereo placement & human feel.
        if s % 2 == 0 {
            let idx = s / 2;
            let note = GUITAR_ARPS[bar][idx];
            let vel = if idx == 0 {
                0.78
            } else if idx == 4 {
                0.68
            } else {
                0.52
            };
            let pan = -0.34 + 0.10 * (idx as f32);
            let micro_ms = if idx % 2 == 1 { 6.0 } else { 0.0 };
            self.schedule_note(micro_ms, true, note, vel, 1.8, pan, 0.56, sr);
        }

        // Felt piano resonant chords blooming gently on downbeat & beat 3.5.
        if s == 0 {
            let chord = PIANO_CHORDS[bar];
            self.trigger_pad_chord(&[chord[0] - 12.0, chord[1], chord[2]], 0.36);
            self.bass
                .trigger(BASS_ROOTS[bar], 0.76, 2.4, 0.10, 140.0, 180.0, sr);
            for (i, &note) in chord.iter().enumerate() {
                self.schedule_note(
                    i as f32 * 22.0,
                    false,
                    note,
                    0.46 + 0.05 * i as f32,
                    2.9,
                    -0.38 + 0.38 * i as f32,
                    0.34,
                    sr,
                );
            }
            // Delicate brushed cymbal swell on bar 1.
            if bar == 0 {
                self.hat
                    .trigger(0.32, 0.025, 0.55, 0.0, 5600.0, 13_500.0, sr);
            }
        } else if s == 10 {
            let top = PIANO_CHORDS[bar][2] + 5.0;
            self.schedule_note(5.0, false, top, 0.38, 2.0, 0.18, 0.40, sr);
        }

        // Gentle organic shaker pulse for airy stereo movement.
        if s % 4 == 0 {
            self.shaker
                .trigger(0.24, 0.015, 0.09, -0.40, 5200.0, 11_500.0, sr);
        } else if s % 4 == 2 {
            self.shaker
                .trigger(0.18, 0.012, 0.07, 0.40, 5600.0, 12_000.0, sr);
        }
    }

    /// 4-bar Warm Deep House (120 BPM): Fm9 -> Dbmaj9 -> Abmaj7 -> Eb6/9.
    fn step_deep_house(&mut self, step: u64, sr: f32) {
        const CHORDS: [[f32; 4]; 4] = [
            [53.0, 56.0, 60.0, 67.0], // Fm9
            [53.0, 56.0, 60.0, 63.0], // Dbmaj9
            [51.0, 56.0, 60.0, 67.0], // Abmaj7
            [51.0, 55.0, 58.0, 63.0], // Eb6/9
        ];
        const ROOTS: [f32; 4] = [41.0, 37.0, 32.0, 39.0];

        let bar = ((step / 16) % 4) as usize;
        let s = (step % 16) as usize;
        let chord = CHORDS[bar];

        // Lush dark chorused pad + syncopated deep-house Rhodes chord stabs into tape echo.
        if s == 0 {
            self.trigger_pad_chord(&chord, 0.38);
        }
        if s == 0 || s == 6 || s == 12 {
            let vel = if s == 0 { 0.56 } else { 0.42 };
            let dec = if s == 0 { 1.1 } else { 0.45 };
            for (i, &note) in chord.iter().enumerate() {
                self.schedule_note(
                    i as f32 * 9.0,
                    false,
                    note,
                    vel,
                    dec,
                    -0.48 + 0.32 * i as f32,
                    0.50,
                    sr,
                );
            }
        }

        // Subtle plucked acoustic harmonic accent on phrase turnarounds.
        if s == 10 && bar % 2 == 1 {
            self.schedule_note(0.0, true, chord[3] + 5.0, 0.48, 1.2, 0.34, 0.55, sr);
        }

        // Warm Moog-style sub bassline locking tightly with the 4/4 kick.
        let root = ROOTS[bar];
        match s {
            0 => self.bass.trigger(root, 0.78, 0.36, 0.42, 160.0, 480.0, sr),
            3 => self.bass.trigger(root, 0.86, 0.24, 0.50, 170.0, 560.0, sr),
            6 => self
                .bass
                .trigger(root + 7.0, 0.76, 0.26, 0.45, 175.0, 520.0, sr),
            10 => self
                .bass
                .trigger(root + 12.0, 0.80, 0.24, 0.52, 190.0, 620.0, sr),
            14 => self
                .bass
                .trigger(root + 5.0, 0.68, 0.20, 0.42, 165.0, 440.0, sr),
            _ => {}
        }

        // Tight deep-house 4/4 kick, crisp offbeat silky hats, warm clap-snare & driving shaker.
        if s % 4 == 0 {
            self.kick.trigger(0.96, 45.0, 0.23, sr);
        }
        if s == 4 || s == 12 {
            self.snare.trigger(0.76, 0.14, false, sr);
        }
        if s % 4 == 2 {
            self.hat
                .trigger(0.56, 0.001, 0.14, -0.26, 7200.0, 15_200.0, sr);
        } else if s % 2 == 1 {
            self.hat
                .trigger(0.24, 0.001, 0.032, 0.30, 8200.0, 15_500.0, sr);
        }
        let shk_vel = if s % 4 == 2 { 0.32 } else { 0.15 };
        self.shaker
            .trigger(shk_vel, 0.006, 0.038, 0.36, 5400.0, 12_500.0, sr);
    }

    /// 4-bar Studio Drum Kit & Articulated Bass (102 BPM): Em9 -> Cmaj7 -> Am9 -> B7#9.
    fn step_drums_and_bass(&mut self, step: u64, sr: f32) {
        const ROOTS: [f32; 4] = [40.0, 36.0, 33.0, 35.0];
        const STABS: [[f32; 3]; 4] = [
            [59.0, 62.0, 66.0], // Em9
            [59.0, 64.0, 67.0], // Cmaj7
            [55.0, 59.0, 64.0], // Am9
            [57.0, 62.0, 66.0], // B7#9
        ];

        let bar = ((step / 16) % 4) as usize;
        let s = (step % 16) as usize;
        let root = ROOTS[bar];

        // Funky articulated studio electric bass.
        match s {
            0 => self.bass.trigger(root, 0.94, 0.42, 0.48, 210.0, 740.0, sr),
            3 => self
                .bass
                .trigger(root + 12.0, 0.68, 0.18, 0.58, 240.0, 880.0, sr),
            6 => self
                .bass
                .trigger(root + 7.0, 0.74, 0.24, 0.46, 200.0, 680.0, sr),
            8 => self.bass.trigger(root, 0.84, 0.30, 0.48, 210.0, 720.0, sr),
            10 => self
                .bass
                .trigger(root + 10.0, 0.72, 0.20, 0.56, 230.0, 820.0, sr),
            14 => self
                .bass
                .trigger(root + 7.0, 0.66, 0.18, 0.50, 210.0, 700.0, sr),
            _ => {}
        }

        // Clean stereo Rhodes & muted acoustic-guitar chord accents.
        if s == 2 || s == 11 {
            let stab = STABS[bar];
            let pan_sign = if s == 2 { -1.0_f32 } else { 1.0_f32 };
            for (i, &note) in stab.iter().enumerate() {
                self.schedule_note(
                    i as f32 * 8.0,
                    false,
                    note,
                    0.50,
                    0.26,
                    pan_sign * (0.22 + 0.18 * i as f32),
                    0.62,
                    sr,
                );
            }
            self.schedule_note(4.0, true, stab[2], 0.46, 0.35, -pan_sign * 0.38, 0.68, sr);
        }
        if s == 0 && bar == 0 {
            self.trigger_pad_chord(&STABS[0], 0.16);
        }

        // Punchy realistic studio drum groove.
        match s {
            0 | 10 => self.kick.trigger(0.98, 48.0, 0.22, sr),
            6 => self.kick.trigger(0.68, 50.0, 0.16, sr),
            14 if bar == 3 => self.kick.trigger(0.76, 48.0, 0.18, sr),
            _ => {}
        }
        match s {
            4 | 12 => self.snare.trigger(0.92, 0.145, false, sr),
            7 | 15 => self.snare.trigger(0.28, 0.055, true, sr),
            13 if bar == 3 => self.snare.trigger(0.52, 0.095, false, sr),
            _ => {}
        }
        if s == 0 && bar == 0 {
            self.hat
                .trigger(0.54, 0.002, 0.42, -0.28, 6000.0, 14_500.0, sr);
        } else if s == 14 {
            self.hat
                .trigger(0.52, 0.001, 0.20, 0.32, 6800.0, 15_000.0, sr);
        } else if s % 2 == 0 {
            let vel = if s % 4 == 0 { 0.48 } else { 0.30 };
            self.hat
                .trigger(vel, 0.0007, 0.036, 0.30, 7600.0, 15_200.0, sr);
        } else {
            self.hat
                .trigger(0.18, 0.0008, 0.024, -0.20, 8200.0, 15_200.0, sr);
        }
    }
}

/// Fast orthogonal 8x8 Walsh-Hadamard transform (unnormalized).
fn hadamard_8(mut x: [f32; 8]) -> [f32; 8] {
    for i in (0..8).step_by(2) {
        let (a, b) = (x[i], x[i + 1]);
        x[i] = a + b;
        x[i + 1] = a - b;
    }
    for i in (0..8).step_by(4) {
        for j in 0..2 {
            let (a, b) = (x[i + j], x[i + j + 2]);
            x[i + j] = a + b;
            x[i + j + 2] = a - b;
        }
    }
    for j in 0..4 {
        let (a, b) = (x[j], x[j + 4]);
        x[j] = a + b;
        x[j + 4] = a - b;
    }
    x
}

fn read_delay_linear(buf: &[f32], write_pos: usize, delay: f32) -> f32 {
    let n = buf.len();
    let read_pos = (write_pos as f32 - delay + n as f32) % n as f32;
    let i0 = read_pos as usize % n;
    let i1 = (i0 + 1) % n;
    let frac = read_pos - read_pos.floor();
    buf[i0] + (buf[i1] - buf[i0]) * frac
}

fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2.0_f32.powf((midi - 69.0) / 12.0)
}

fn triangle_wave(phase: f64) -> f32 {
    1.0 - 4.0 * (phase as f32 - 0.5).abs()
}

/// Constant-power stereo panner (`pan = -1.0` full left, `0.0` center, `+1.0` full right).
fn pan_stereo(sample: f32, pan: f32) -> (f32, f32) {
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * PI as f32;
    (sample * angle.cos(), sample * angle.sin())
}

/// Fast pure-arithmetic sine for phase in turns `[0.0, 1.0)` (< 2e-6 error, zero `libm` calls).
#[inline]
fn fast_sin_turns(turns: f32) -> f32 {
    let x = turns - turns.floor();
    // Fold [0, 1) -> [-0.25, 0.25] using sine symmetry.
    let folded = if x < 0.25 {
        x
    } else if x < 0.75 {
        0.5 - x
    } else {
        x - 1.0
    };
    let t = folded * TAU as f32;
    let t2 = t * t;
    t * (1.0 + t2 * (-0.166_666_67 + t2 * (0.008_333_334 - t2 * 0.000_198_412_7)))
}

/// Fast pure-arithmetic `(sin, cos)` for phase in turns `[0.0, 1.0)` (zero `libm` calls).
#[inline]
fn fast_sin_cos_turns(turns: f32) -> (f32, f32) {
    (fast_sin_turns(turns), fast_sin_turns(turns + 0.25))
}

/// Fast rational `tanh` saturator (Padé approximant, smooth C1, zero `libm` calls).
#[inline]
fn fast_tanh(x: f32) -> f32 {
    let c = x.clamp(-3.0, 3.0);
    let c2 = c * c;
    c * (27.0 + c2) / (27.0 + 9.0 * c2)
}

/// Fast rational `tan(x)` for `x in [0, 0.44 * PI]` used by SVF cutoff updates.
#[inline]
fn fast_tan_approx(x: f32) -> f32 {
    let x2 = x * x;
    x * (15.0 - x2) / (15.0 - 6.0 * x2).max(0.1)
}

/// `PolyBLEP` residual to suppress aliasing at waveform discontinuities.
fn poly_blep(t: f64, dt: f64) -> f64 {
    if dt <= 0.0 {
        return 0.0;
    }
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

fn poly_blep_saw(phase: f64, dt: f64) -> f32 {
    let naive = 2.0 * phase - 1.0;
    (naive - poly_blep(phase, dt)) as f32
}

/// Deterministic Xorshift32 PRNG returning uniform white noise in `[-1.0, 1.0]`.
fn xorshift_noise(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    ((x >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_styles_are_deterministic_stereo_and_finite() {
        for style in MusicStyle::ALL {
            for rate in [22_050u32, 44_100, 48_000, 96_000] {
                let sr = f64::from(rate);
                let mut a = MusicGenerator::new(style, rate);
                let mut b = MusicGenerator::new(style, rate);
                let frames = (sr * 1.2) as usize;
                let mut energy = 0.0_f64;
                let mut diff_energy = 0.0_f64;
                let mut peak = 0.0_f32;

                for _ in 0..frames {
                    let (al, ar) = a.next_frame(sr);
                    let (bl, br) = b.next_frame(sr);
                    assert_eq!(
                        al.to_bits(),
                        bl.to_bits(),
                        "{style:?} L determinism @ {rate}"
                    );
                    assert_eq!(
                        ar.to_bits(),
                        br.to_bits(),
                        "{style:?} R determinism @ {rate}"
                    );
                    assert!(
                        al.is_finite() && ar.is_finite(),
                        "{style:?} finite @ {rate}"
                    );
                    peak = peak.max(al.abs()).max(ar.abs());
                    energy += f64::from(al * al + ar * ar);
                    let side = al - ar;
                    diff_energy += f64::from(side * side);
                }

                let rms = (energy / (frames * 2) as f64).sqrt();
                assert!(rms > 0.03, "{style:?} RMS too quiet: {rms}");
                assert!(peak <= 0.96, "{style:?} peak too hot: {peak}");
                assert!(
                    diff_energy > 1e-3,
                    "{style:?} should have genuine stereo image"
                );

                a.reset();
                let mut fresh = MusicGenerator::new(style, rate);
                for _ in 0..256 {
                    assert_eq!(a.next_frame(sr), fresh.next_frame(sr));
                }
            }
        }
    }
}
