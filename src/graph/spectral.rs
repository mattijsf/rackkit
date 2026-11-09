// SPDX-License-Identifier: MPL-2.0

//! Adaptive time-domain (`g.nlms`) and streaming overlap-add STFT (`g.spectral`) primitives.
//!
//! Both run in pure safe Rust with zero dependencies and zero audio-thread allocations:
//! every buffer and twiddle table is allocated once when [`super::Engine`] is constructed,
//! and every sample runs through identical arithmetic whether processed frame-by-frame or
//! block-by-block.

use super::prims::{clip, hold, sanitise};
use super::LOOP_CEILING;
use std::f64::consts::PI;

/// Maximum tap length allowed for a single `g.nlms` node.
pub(super) const MAX_NLMS_TAPS: usize = 128;
/// Maximum total NLMS taps across an entire graph.
pub(super) const MAX_TOTAL_NLMS_TAPS: usize = 512;
/// Maximum `g.spectral` nodes allowed in one graph.
pub(super) const MAX_SPECTRAL_NODES: usize = 8;
/// Allowed power-of-two FFT sizes for `g.spectral`.
pub(super) const SPECTRAL_SIZES: [usize; 4] = [256, 512, 1024, 2048];
/// Allowed mode words for `g.spectral`.
pub(super) const SPECTRAL_MODES: [&str; 5] = ["side", "center", "subtract", "vocoder", "gate"];

/// Build-time specification for one `g.nlms` node stored on [`super::Program`].
#[derive(Debug, Clone, Copy)]
pub(super) struct NlmsSpec {
    pub(super) taps: usize,
    pub(super) leak: f32,
}

/// Runtime state for one `g.nlms` adaptive FIR canceller.
pub(super) struct NlmsState {
    buf: Vec<f32>,
    weights: Vec<f32>,
    head: usize,
    leak: f32,
}

impl NlmsState {
    pub(super) fn new(spec: NlmsSpec) -> Self {
        Self {
            buf: vec![0.0; spec.taps],
            weights: vec![0.0; spec.taps],
            head: 0,
            leak: spec.leak.clamp(0.0, 0.1),
        }
    }

    pub(super) fn reset(&mut self) {
        self.buf.fill(0.0);
        self.weights.fill(0.0);
        self.head = 0;
    }

    /// Processes one sample `(target, reference, step_rate)` and returns the residual `e[n]`.
    #[inline]
    pub(super) fn process(&mut self, target: f32, reference: f32, rate: f32) -> f32 {
        let d = hold(target);
        let x = hold(reference);
        let taps = self.buf.len();
        self.buf[self.head] = x;

        let mut pred = 0.0_f32;
        let mut norm = 0.0_f32;
        let mut idx = self.head;
        for w in &self.weights {
            let s = self.buf[idx];
            pred += *w * s;
            norm += s * s;
            idx = if idx == 0 { taps - 1 } else { idx - 1 };
        }

        let err = sanitise(d - pred);
        let mu = clip(sanitise(rate), 0.0, 1.5);
        let step = mu * err / (norm + 1e-4);
        let decay = 1.0 - self.leak;

        let mut idx = self.head;
        for w in &mut self.weights {
            let s = self.buf[idx];
            *w = clip(sanitise(*w * decay + step * s), -4.0, 4.0);
            idx = if idx == 0 { taps - 1 } else { idx - 1 };
        }

        self.head = if self.head + 1 == taps {
            0
        } else {
            self.head + 1
        };
        clip(err, -LOOP_CEILING, LOOP_CEILING)
    }
}

/// Operation mode for a `g.spectral` overlap-add STFT node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpectralMode {
    /// Removes the coherent center phasor shared by `input` and `ref`, preserving panned audio.
    Side,
    /// Isolates the coherent center phasor shared by `input` and `ref`.
    Center,
    /// Subtracts `ref`'s magnitude spectrum from `input` while keeping `input`'s phase.
    Subtract,
    /// Imprints `ref`'s smoothed spectral envelope onto `input`'s phase/carrier.
    Vocoder,
    /// Per-bin spectral noise gate driven by `focus` threshold.
    Gate,
}

impl SpectralMode {
    pub(super) fn from_word(word: Option<&str>) -> Self {
        match word {
            Some("center") => Self::Center,
            Some("subtract") => Self::Subtract,
            Some("vocoder") => Self::Vocoder,
            Some("gate") => Self::Gate,
            _ => Self::Side,
        }
    }
}

/// Build-time specification for one `g.spectral` node stored on [`super::Program`].
#[derive(Debug, Clone, Copy)]
pub(super) struct SpectralSpec {
    pub(super) size: usize,
    pub(super) mode: SpectralMode,
}

/// Runtime state for one streaming 4x overlap-add Hann^2 STFT processor.
///
/// Exact latency is `size` samples. With `amount = 0`, output equals `input` delayed by
/// `size` samples with unity gain (`COLA = 1.0`).
pub(super) struct SpectralState {
    size: usize,
    hop: usize,
    mode: SpectralMode,
    amount: f32,
    focus: f32,
    in_a: Vec<f32>,
    in_b: Vec<f32>,
    in_pos: usize,
    out_ring: Vec<f32>,
    out_pos: usize,
    hop_count: usize,
    window: Vec<f32>,
    synth_window: Vec<f32>,
    tw_re: Vec<f32>,
    tw_im: Vec<f32>,
    fft_re: Vec<f32>,
    fft_im: Vec<f32>,
    out_re: Vec<f32>,
    out_im: Vec<f32>,
    /// Per-bin temporally smoothed power/cross-power statistics (`size / 2 + 1`).
    s_aa: Vec<f32>,
    s_bb: Vec<f32>,
    s_ab: Vec<f32>,
    /// Temporally smoothed real gain mask (`size / 2 + 1`) to prevent musical noise.
    gain_smooth: Vec<f32>,
    /// Scratch buffer for smoothed magnitudes / masks.
    scratch: Vec<f32>,
}

impl SpectralState {
    pub(super) fn new(spec: SpectralSpec) -> Self {
        let size = spec.size;
        let hop = size / 4;
        let bins = size / 2 + 1;

        let mut window = Vec::with_capacity(size);
        let mut synth_window = Vec::with_capacity(size);
        for n in 0..size {
            let w = (0.5 * (1.0 - (2.0 * PI * n as f64 / size as f64).cos())) as f32;
            window.push(w);
            // 4x overlap Hann^2 sums to 1.5 at every sample; 2/3 gives exact unity COLA.
            synth_window.push(w * (2.0 / 3.0));
        }

        let half = size / 2;
        let mut tw_re = Vec::with_capacity(half);
        let mut tw_im = Vec::with_capacity(half);
        for k in 0..half {
            let angle = -2.0 * PI * k as f64 / size as f64;
            tw_re.push(angle.cos() as f32);
            tw_im.push(angle.sin() as f32);
        }

        Self {
            size,
            hop,
            mode: spec.mode,
            amount: 1.0,
            focus: 0.5,
            in_a: vec![0.0; size],
            in_b: vec![0.0; size],
            in_pos: 0,
            out_ring: vec![0.0; size],
            out_pos: 0,
            hop_count: 0,
            window,
            synth_window,
            tw_re,
            tw_im,
            fft_re: vec![0.0; size],
            fft_im: vec![0.0; size],
            out_re: vec![0.0; size],
            out_im: vec![0.0; size],
            s_aa: vec![0.0; bins],
            s_bb: vec![0.0; bins],
            s_ab: vec![0.0; bins],
            gain_smooth: vec![1.0; bins],
            scratch: vec![0.0; bins],
        }
    }

    pub(super) fn reset(&mut self) {
        self.in_a.fill(0.0);
        self.in_b.fill(0.0);
        self.in_pos = 0;
        self.out_ring.fill(0.0);
        self.out_pos = 0;
        self.hop_count = 0;
        self.s_aa.fill(0.0);
        self.s_bb.fill(0.0);
        self.s_ab.fill(0.0);
        self.gain_smooth.fill(1.0);
        self.scratch.fill(0.0);
    }

    #[inline]
    pub(super) fn set_params(&mut self, amount: f32, focus: f32) {
        self.amount = clip(sanitise(amount), 0.0, 1.0);
        self.focus = clip(sanitise(focus), 0.0, 1.0);
    }

    /// Consumes one stereo/pair frame `(input, ref)` and emits one output sample.
    #[inline]
    pub(super) fn process(&mut self, input: f32, reference: f32) -> f32 {
        let out = self.out_ring[self.out_pos];
        self.out_ring[self.out_pos] = 0.0;
        self.out_pos = if self.out_pos + 1 == self.size {
            0
        } else {
            self.out_pos + 1
        };

        self.in_a[self.in_pos] = hold(input);
        self.in_b[self.in_pos] = hold(reference);
        self.in_pos = if self.in_pos + 1 == self.size {
            0
        } else {
            self.in_pos + 1
        };

        self.hop_count += 1;
        if self.hop_count == self.hop {
            self.hop_count = 0;
            self.process_frame();
        }
        clip(sanitise(out), -LOOP_CEILING, LOOP_CEILING)
    }

    fn process_frame(&mut self) {
        let n = self.size;
        let half = n / 2;
        let mask = n - 1;

        // Pack both real windowed signals into one complex FFT: z[i] = w[i] * (a[i] + j*b[i]).
        let start = self.in_pos;
        for i in 0..n {
            let ring_idx = (start + i) & mask;
            let w = self.window[i];
            self.fft_re[i] = self.in_a[ring_idx] * w;
            self.fft_im[i] = self.in_b[ring_idx] * w;
        }
        fft_in_place(&mut self.fft_re, &mut self.fft_im, &self.tw_re, &self.tw_im);

        match self.mode {
            SpectralMode::Side | SpectralMode::Center => self.apply_stereo_center(),
            SpectralMode::Subtract => self.apply_subtract(),
            SpectralMode::Vocoder => self.apply_vocoder(),
            SpectralMode::Gate => self.apply_gate(),
        }

        // Enforce Hermitian symmetry so the inverse FFT produces a purely real frame.
        self.out_im[0] = 0.0;
        self.out_im[half] = 0.0;
        for k in 1..half {
            self.out_re[n - k] = self.out_re[k];
            self.out_im[n - k] = -self.out_im[k];
        }

        // IFFT(Y) = conj(FFT(conj(Y))) / N; only the real part is needed.
        for im in &mut self.out_im {
            *im = -*im;
        }
        fft_in_place(&mut self.out_re, &mut self.out_im, &self.tw_re, &self.tw_im);

        let inv_n = 1.0 / n as f32;
        let out_start = self.out_pos;
        for i in 0..n {
            let ring_idx = (out_start + i) & mask;
            self.out_ring[ring_idx] += self.out_re[i] * inv_n * self.synth_window[i];
        }
    }

    fn unpack_pair(&self, k: usize) -> (f32, f32, f32, f32) {
        let n = self.size;
        let mirror = if k == 0 { 0 } else { n - k };
        let z_re = self.fft_re[k];
        let z_im = self.fft_im[k];
        let m_re = self.fft_re[mirror];
        let m_im = self.fft_im[mirror];
        let a_re = f32::midpoint(z_re, m_re);
        let a_im = 0.5 * (z_im - m_im);
        let b_re = f32::midpoint(z_im, m_im);
        let b_im = 0.5 * (m_re - z_re);
        (a_re, a_im, b_re, b_im)
    }

    fn apply_stereo_center(&mut self) {
        let bins = self.size / 2 + 1;
        // Smooth power/cross-power statistics in time so uncorrelated stereo instruments
        // average close to zero coherence without musical-noise chatter.
        let keep_old = 0.70_f32;
        let take_new = 1.0 - keep_old;

        for k in 0..bins {
            let (a_re, a_im, b_re, b_im) = self.unpack_pair(k);
            let aa = a_re * a_re + a_im * a_im;
            let bb = b_re * b_re + b_im * b_im;
            let ab = a_re * b_re + a_im * b_im;
            self.s_aa[k] = sanitise(self.s_aa[k] * keep_old + aa * take_new);
            self.s_bb[k] = sanitise(self.s_bb[k] * keep_old + bb * take_new);
            self.s_ab[k] = sanitise(self.s_ab[k] * keep_old + ab * take_new);
        }

        // Smooth linear M/S blend (`A - gain * M`) rather than nonlinear unit-phasor subtraction:
        // - `gain = 1` gives exact algebraic vocal cancellation (`(A - B) / 2`) even when a
        //   center vocal overlaps loud stereo instruments in the same bin.
        // - `gain = 0` keeps `A` untouched on its original side with zero cross-channel bleed.
        // - `deadzone` keeps uncorrelated stereo noise below threshold at `gain = 0` (no shimmer).
        let deadzone = 0.02 + 0.30 * self.focus;
        let knee = (deadzone + 0.20).min(0.95);
        let inv_span = 1.0 / (knee - deadzone).max(1e-4);
        let amount = self.amount;
        let is_center = self.mode == SpectralMode::Center;
        let last = bins - 1;

        for k in 0..bins {
            let km = k.saturating_sub(1);
            let kp = (k + 1).min(last);
            let p_aa = 0.25 * self.s_aa[km] + 0.5 * self.s_aa[k] + 0.25 * self.s_aa[kp];
            let p_bb = 0.25 * self.s_bb[km] + 0.5 * self.s_bb[k] + 0.25 * self.s_bb[kp];
            let p_ab = 0.25 * self.s_ab[km] + 0.5 * self.s_ab[k] + 0.25 * self.s_ab[kp];

            let denom = f32::midpoint(p_aa, p_bb) + 1e-12;
            let coh = (p_ab.max(0.0) / denom).clamp(0.0, 1.0);
            let t = ((coh - deadzone) * inv_span).clamp(0.0, 1.0);
            let target_w = t * t * (3.0 - 2.0 * t);

            let w = sanitise(self.gain_smooth[k] * 0.55 + target_w * 0.45);
            self.gain_smooth[k] = w;

            let (a_re, a_im, b_re, b_im) = self.unpack_pair(k);
            let m_re = f32::midpoint(a_re, b_re);
            let m_im = f32::midpoint(a_im, b_im);

            if is_center {
                let c_re = m_re * w;
                let c_im = m_im * w;
                self.out_re[k] = a_re + (c_re - a_re) * amount;
                self.out_im[k] = a_im + (c_im - a_im) * amount;
            } else {
                let cut = w * amount;
                self.out_re[k] = a_re - m_re * cut;
                self.out_im[k] = a_im - m_im * cut;
            }
        }
    }

    fn apply_subtract(&mut self) {
        let bins = self.size / 2 + 1;
        let over_sub = 0.5 + 2.0 * self.focus;
        let amount = self.amount;

        for k in 0..bins {
            let (a_re, a_im, b_re, b_im) = self.unpack_pair(k);
            let a_mag = (a_re * a_re + a_im * a_im).sqrt();
            let b_mag = (b_re * b_re + b_im * b_im).sqrt();
            self.s_bb[k] = sanitise(self.s_bb[k] * 0.4 + b_mag * 0.6);
            let ratio = (over_sub * self.s_bb[k]) / (a_mag + 1e-9);
            let target_gain = (1.0 - ratio).clamp(0.02, 1.0);
            self.s_aa[k] = sanitise(self.s_aa[k] * 0.35 + target_gain * 0.65);
            let gain = 1.0 + (self.s_aa[k] - 1.0) * amount;
            self.out_re[k] = a_re * gain;
            self.out_im[k] = a_im * gain;
        }
    }

    fn apply_vocoder(&mut self) {
        let bins = self.size / 2 + 1;
        let amount = self.amount;
        let smooth_alpha = 0.25 + 0.55 * self.focus;

        for k in 0..bins {
            let (_, _, b_re, b_im) = self.unpack_pair(k);
            let b_mag = (b_re * b_re + b_im * b_im).sqrt();
            self.s_bb[k] = sanitise(self.s_bb[k] * smooth_alpha + b_mag * (1.0 - smooth_alpha));
        }

        // Smooth modulator magnitude across neighbor bins for formant-like vocoder bands.
        let radius = 1 + ((self.focus * 4.0) as usize);
        for k in 0..bins {
            let lo = k.saturating_sub(radius);
            let hi = (k + radius).min(bins - 1);
            let sum: f32 = self.s_bb[lo..=hi].iter().sum();
            self.scratch[k] = sum / (hi - lo + 1) as f32;
        }

        for k in 0..bins {
            let (a_re, a_im, _, _) = self.unpack_pair(k);
            let a_mag = (a_re * a_re + a_im * a_im).sqrt();
            let (v_re, v_im) = if a_mag > 1e-9 {
                let scale = self.scratch[k] / a_mag;
                (a_re * scale, a_im * scale)
            } else {
                (0.0, 0.0)
            };
            self.out_re[k] = a_re + (v_re - a_re) * amount;
            self.out_im[k] = a_im + (v_im - a_im) * amount;
        }
    }

    fn apply_gate(&mut self) {
        let bins = self.size / 2 + 1;
        let amount = self.amount;
        // Map focus 0..1 logarithmically from -72 dB to -12 dB per-bin threshold.
        let thresh_db = -72.0 + 60.0 * self.focus;
        let thresh = 10.0_f32.powf(thresh_db / 20.0) * (self.size as f32 * 0.25);

        for k in 0..bins {
            let (a_re, a_im, _, _) = self.unpack_pair(k);
            let mag = (a_re * a_re + a_im * a_im).sqrt();
            let ratio = mag / (thresh + 1e-9);
            let target = (ratio * ratio / (1.0 + ratio * ratio)).clamp(0.0, 1.0);
            self.s_aa[k] = sanitise(self.s_aa[k] * 0.4 + target * 0.6);
            let gain = 1.0 + (self.s_aa[k] - 1.0) * amount;
            self.out_re[k] = a_re * gain;
            self.out_im[k] = a_im * gain;
        }
    }
}

/// In-place iterative radix-2 Cooley-Tukey forward FFT (`re.len()` must be a power of two).
fn fft_in_place(re: &mut [f32], im: &mut [f32], tw_re: &[f32], tw_im: &[f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let step = n / len;
        let mut base = 0usize;
        while base < n {
            for k in 0..half {
                let tw = k * step;
                let wr = tw_re[tw];
                let wi = tw_im[tw];
                let i0 = base + k;
                let i1 = i0 + half;
                let tr = re[i1] * wr - im[i1] * wi;
                let ti = re[i1] * wi + im[i1] * wr;
                re[i1] = re[i0] - tr;
                im[i1] = im[i0] - ti;
                re[i0] += tr;
                im[i0] += ti;
            }
            base += len;
        }
        len <<= 1;
    }
}
