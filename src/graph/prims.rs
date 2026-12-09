// SPDX-License-Identifier: MPL-2.0

//! What each primitive does to a sample: the arithmetic the engine's two ways of running a
//! program share, so that both make the same samples.

use super::{DENORMAL, LOOP_CEILING, NOISE_HALF, NOISE_MASK, NOISE_MULTIPLIER};
use std::f32::consts::LN_2;

#[inline(always)]
pub(super) fn sanitise(v: f32) -> f32 {
    if !v.is_finite() || v.abs() < DENORMAL {
        0.0
    } else {
        v
    }
}

#[inline(always)]
pub(super) fn clip(v: f32, low: f32, high: f32) -> f32 {
    if v < low {
        low
    } else if v > high {
        high
    } else {
        v
    }
}

/// What may go into a delay line or a feedback pair: finite, and held within the ceiling.
#[inline(always)]
pub(super) fn hold(v: f32) -> f32 {
    clip(sanitise(v), -LOOP_CEILING, LOOP_CEILING)
}

#[inline(always)]
pub(super) fn fraction(v: f32) -> f32 {
    v - v.floor()
}

/// Up to `knee` unchanged; above it bent smoothly toward 1, which it never reaches.
pub(super) fn softclip(x: f32, knee: f32) -> f32 {
    let magnitude = x.abs();
    if magnitude <= knee {
        return x;
    }
    let room = (1.0 - knee).max(1e-6);
    let over = magnitude - knee;
    let bent = knee + room * over / (over + room);
    if x < 0.0 {
        -bent
    } else {
        bent
    }
}

pub(super) fn math(which: u32, x: f32) -> f32 {
    match which {
        0 => 2f32.powf(x),
        1 => x.ln() / LN_2,
        2 => x.sin(),
        3 => x.cos(),
        4 => x.tan(),
        5 => x.tanh(),
        6 => x.sqrt(),
        7 => x.abs(),
        8 => 1.0 / x,
        9 => -x,
        10 => x.floor(),
        _ => x.round(),
    }
}

/// Double-precision denormal floor matching [`DENORMAL`].
const DENORMAL_F64: f64 = 1e-20;

#[inline(always)]
fn sanitise_f64(v: f64) -> f64 {
    if !v.is_finite() || v.abs() < DENORMAL_F64 {
        0.0
    } else {
        v
    }
}

/// Impulse-invariant pole placement for a second-order matched digital filter (Vicanek 2016).
fn matched_poles(w0: f64, q_pole: f64) -> (f64, f64) {
    let inv_2q = 1.0 / (2.0 * q_pole);
    let e = (-w0 * inv_2q).exp();
    let a1 = if inv_2q <= 1.0 {
        -2.0 * e * ((1.0 - inv_2q * inv_2q).max(0.0).sqrt() * w0).cos()
    } else {
        -2.0 * e * ((inv_2q * inv_2q - 1.0).max(0.0).sqrt() * w0).cosh()
    };
    (a1, e * e)
}

/// Recovers minimum-phase `(b0, b1, b2)` from squared basis weights `(B0, B1, B2)`.
fn matched_numerator(b0_sq: f64, b1_sq: f64, b2_weight: f64) -> (f64, f64, f64) {
    let sb0 = b0_sq.max(0.0).sqrt();
    let sb1 = b1_sq.max(0.0).sqrt();
    let w = f64::midpoint(sb0, sb1);
    let b1 = 0.5 * (sb0 - sb1);
    let sd = (w * w + b2_weight).max(0.0).sqrt();
    (f64::midpoint(w, sd), b1, 0.5 * (w - sd))
}

/// Martin Vicanek's Nyquist-matched second-order filter coefficients for `peaking`, `lowpass`,
/// and `highpass`, eliminating bilinear-transform frequency cramping near Nyquist.
fn matched_coefficients(
    out: &mut [f64],
    kind: u32,
    frequency: f32,
    q: f32,
    gain_db: f32,
    sample_rate: u32,
) {
    let rate = f64::from(sample_rate);
    let w0 = 2.0 * std::f64::consts::PI * f64::from(frequency).clamp(1.0, rate * 0.49) / rate;
    let q = f64::from(q).max(0.05);
    let sin_half = (w0 * 0.5).sin();
    let phi1 = sin_half * sin_half;
    let phi0 = 1.0 - phi1;
    let phi2 = 4.0 * phi0 * phi1;

    match kind {
        // Peaking: exact match at DC (0 dB), w0 (gain_db), and Nyquist (analog skirt).
        // Negative gains invert the exact positive-gain boost for bit-accurate symmetry.
        5 => {
            let cut = gain_db < 0.0;
            let gain = 10f64.powf(f64::from(gain_db.abs()) / 20.0);
            let amp = gain.sqrt();
            let (a1, a2) = matched_poles(w0, amp * q);
            let a0_sq = (1.0 + a1 + a2).powi(2);
            let a1_sq = (1.0 - a1 + a2).powi(2);
            let a2_w = -4.0 * a2;
            let pi = std::f64::consts::PI;
            let diff = (w0 * w0 - pi * pi).powi(2);
            let mag2_nyq =
                (diff + (amp * pi * w0 / q).powi(2)) / (diff + (pi * w0 / (amp * q)).powi(2));
            let b0_sq = a0_sq;
            let b1_sq = a1_sq * mag2_nyq;
            let den_w0 = a0_sq * phi0 + a1_sq * phi1 + a2_w * phi2;
            let b2_w = (gain * gain * den_w0 - b0_sq * phi0 - b1_sq * phi1) / phi2.max(1e-18);
            let (b0, b1, b2) = matched_numerator(b0_sq, b1_sq, b2_w);
            if cut {
                let inv = 1.0 / b0.max(1e-18);
                out[0] = inv;
                out[1] = a1 * inv;
                out[2] = a2 * inv;
                out[3] = b1 * inv;
                out[4] = b2 * inv;
            } else {
                out[0] = b0;
                out[1] = b1;
                out[2] = b2;
                out[3] = a1;
                out[4] = a2;
            }
        }
        // Lowpass: exact match at DC (1), w0 (Q), and Nyquist (analog skirt).
        0 => {
            let (a1, a2) = matched_poles(w0, q);
            let a0_sq = (1.0 + a1 + a2).powi(2);
            let a1_sq = (1.0 - a1 + a2).powi(2);
            let a2_w = -4.0 * a2;
            let r = w0 / std::f64::consts::PI;
            let r2 = r * r;
            let mag2_nyq = (r2 * r2) / ((1.0 - r2).powi(2) + r2 / (q * q));
            let b0_sq = a0_sq;
            let b1_sq = a1_sq * mag2_nyq;
            let den_w0 = a0_sq * phi0 + a1_sq * phi1 + a2_w * phi2;
            let b2_w = (q * q * den_w0 - b0_sq * phi0 - b1_sq * phi1) / phi2.max(1e-18);
            let (b0, b1, b2) = matched_numerator(b0_sq, b1_sq, b2_w);
            out[0] = b0;
            out[1] = b1;
            out[2] = b2;
            out[3] = a1;
            out[4] = a2;
        }
        // Highpass: exact double zero at DC, exact magnitude Q at w0.
        _ => {
            let (a1, a2) = matched_poles(w0, q);
            let a0_sq = (1.0 + a1 + a2).powi(2);
            let a1_sq = (1.0 - a1 + a2).powi(2);
            let a2_w = -4.0 * a2;
            let den_w0 = a0_sq * phi0 + a1_sq * phi1 + a2_w * phi2;
            let b0 = q * den_w0.max(0.0).sqrt() / (4.0 * phi1).max(1e-18);
            out[0] = b0;
            out[1] = -2.0 * b0;
            out[2] = b0;
            out[3] = a1;
            out[4] = a2;
        }
    }
}

/// Biquad coefficients in double precision, written normalized by `a0` into `out`:
/// `b0 b1 b2 a1 a2`. `spec` packs `kind` in the low byte and `matched` design in bit 8.
pub(super) fn coefficients(
    out: &mut [f64],
    spec: u32,
    frequency: f32,
    q: f32,
    gain_db: f32,
    sample_rate: u32,
) {
    let kind = spec & 0xff;
    let matched = (spec >> 8) != 0;

    // Exact unity short-circuit for flat peaking/shelf bands: lets the audio loop skip MACs
    // while keeping filter state warm for click-free movement off 0 dB.
    if matches!(kind, 5..=7) && gain_db.abs() < 1e-6 {
        out[0] = 1.0;
        out[1] = 0.0;
        out[2] = 0.0;
        out[3] = 0.0;
        out[4] = 0.0;
        return;
    }

    if matched && matches!(kind, 0 | 1 | 5) {
        matched_coefficients(out, kind, frequency, q, gain_db, sample_rate);
        return;
    }

    let rate = f64::from(sample_rate);
    let w = 2.0 * std::f64::consts::PI * f64::from(frequency).clamp(1.0, rate * 0.49) / rate;
    let alpha = w.sin() / (2.0 * f64::from(q).max(0.05));
    let cos = w.cos();
    let amp = 10f64.powf(f64::from(gain_db) / 40.0);
    let root = 2.0 * amp.sqrt() * alpha;
    let plain = [1.0 + alpha, -2.0 * cos, 1.0 - alpha];
    let (b, a) = match kind {
        0 => ([(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0], plain),
        1 => (
            [
                f64::midpoint(1.0, cos),
                -(1.0 + cos),
                f64::midpoint(1.0, cos),
            ],
            plain,
        ),
        2 => ([alpha, 0.0, -alpha], plain),
        3 => ([1.0, -2.0 * cos, 1.0], plain),
        4 => ([1.0 - alpha, -2.0 * cos, 1.0 + alpha], plain),
        5 => (
            [1.0 + alpha * amp, -2.0 * cos, 1.0 - alpha * amp],
            [1.0 + alpha / amp, -2.0 * cos, 1.0 - alpha / amp],
        ),
        6 => (
            [
                amp * ((amp + 1.0) - (amp - 1.0) * cos + root),
                2.0 * amp * ((amp - 1.0) - (amp + 1.0) * cos),
                amp * ((amp + 1.0) - (amp - 1.0) * cos - root),
            ],
            [
                (amp + 1.0) + (amp - 1.0) * cos + root,
                -2.0 * ((amp - 1.0) + (amp + 1.0) * cos),
                (amp + 1.0) + (amp - 1.0) * cos - root,
            ],
        ),
        _ => (
            [
                amp * ((amp + 1.0) + (amp - 1.0) * cos + root),
                -2.0 * amp * ((amp - 1.0) + (amp + 1.0) * cos),
                amp * ((amp + 1.0) + (amp - 1.0) * cos - root),
            ],
            [
                (amp + 1.0) - (amp - 1.0) * cos + root,
                2.0 * ((amp - 1.0) - (amp + 1.0) * cos),
                (amp + 1.0) - (amp - 1.0) * cos - root,
            ],
        ),
    };
    out[0] = b[0] / a[0];
    out[1] = b[1] / a[0];
    out[2] = b[2] / a[0];
    out[3] = a[1] / a[0];
    out[4] = a[2] / a[0];
}

/// Reads a delay line `delay` frames behind its head, between neighbors when `interpolate`.
pub(super) fn read_line(line: &[f32], head: usize, delay: f32, interpolate: bool) -> f32 {
    let length = line.len();
    let wanted = delay.clamp(1.0, (length - 2) as f32);
    let back = (head % length) as f32 - wanted + length as f32;
    let whole = back as usize;
    let mut first = whole;
    if first >= length {
        first -= length;
    }
    if !interpolate {
        return line[first];
    }
    let mut second = first + 1;
    if second >= length {
        second = 0;
    }
    let a = line[first];
    a + (line[second] - a) * (back - whole as f32)
}

// What the instructions with state do to one frame, shared by the engine's two ways of
// running a program so that both make the same samples.

#[inline(always)]
pub(super) fn crossfade(a: f32, b: f32, t: f32) -> f32 {
    if t == 0.0 {
        a
    } else if t == 1.0 {
        b
    } else {
        a + (b - a) * t
    }
}

#[inline(always)]
pub(super) fn db_to_linear(db: f32) -> f32 {
    (db * (std::f32::consts::LN_10 / 20.0)).exp()
}

#[inline(always)]
pub(super) fn gain(x: f32, db: f32) -> f32 {
    x * db_to_linear(db)
}

#[inline(always)]
pub(super) fn onepole(held: f32, x: f32, coefficient: f32) -> f32 {
    sanitise(x + (held - x) * coefficient)
}

/// `s` is the last input, then the last output.
#[inline(always)]
pub(super) fn allpass(s: &mut [f32], x: f32, coefficient: f32, ceiling: f32) -> f32 {
    let next = clip(
        sanitise(coefficient * x + s[0] - coefficient * s[1]),
        -ceiling,
        ceiling,
    );
    s[0] = x;
    s[1] = next;
    next
}

/// Whether the 5 biquad coefficients represent exact unity passthrough (`y = x`).
#[inline(always)]
pub(super) fn biquad_is_unity(co: &[f64; 5]) -> bool {
    co[0] == 1.0 && co[1] == 0.0 && co[2] == 0.0 && co[3] == 0.0 && co[4] == 0.0
}

/// Single-sample `f64` biquad (`co = [b0, b1, b2, a1, a2]`, `st = [x1, x2, y1, y2]`).
#[inline(always)]
pub(super) fn biquad(co: &[f64; 5], st: &mut [f64; 4], x: f32) -> f32 {
    let input = f64::from(sanitise(x));
    let output = if biquad_is_unity(co) {
        input
    } else {
        sanitise_f64(co[0] * input + co[1] * st[0] + co[2] * st[1] - co[3] * st[2] - co[4] * st[3])
    };
    st[1] = st[0];
    st[0] = input;
    st[3] = st[2];
    st[2] = output;
    output as f32
}

/// Single-sample paired stereo `f64` biquad (`st = [x1_l, x1_r, x2_l, x2_r, y1_l, y1_r, y2_l, y2_r]`).
#[inline(always)]
pub(super) fn biquad_stereo(co: &[f64; 5], st: &mut [f64; 8], xl: f32, xr: f32) -> (f32, f32) {
    let in_l = f64::from(sanitise(xl));
    let in_r = f64::from(sanitise(xr));
    let (out_l, out_r) = if biquad_is_unity(co) {
        (in_l, in_r)
    } else {
        let [b0, b1, b2, a1, a2] = *co;
        (
            sanitise_f64(b0 * in_l + b1 * st[0] + b2 * st[2] - a1 * st[4] - a2 * st[6]),
            sanitise_f64(b0 * in_r + b1 * st[1] + b2 * st[3] - a1 * st[5] - a2 * st[7]),
        )
    };
    st[2] = st[0];
    st[3] = st[1];
    st[0] = in_l;
    st[1] = in_r;
    st[6] = st[4];
    st[7] = st[5];
    st[4] = out_l;
    st[5] = out_r;
    (out_l as f32, out_r as f32)
}

/// In-place mono biquad over `buf[..count]` with O(1) unity bypass when `already_sanitised`.
#[inline(always)]
pub(super) fn biquad_block_in_place(
    co: &[f64; 5],
    st: &mut [f64; 4],
    buf: &mut [f32],
    already_sanitised: bool,
) {
    if biquad_is_unity(co) {
        if !already_sanitised {
            for sample in buf.iter_mut() {
                *sample = sanitise(*sample);
            }
        }
        let n = buf.len();
        if n >= 2 {
            let prev = f64::from(buf[n - 2]);
            let last = f64::from(buf[n - 1]);
            st[1] = prev;
            st[0] = last;
            st[3] = prev;
            st[2] = last;
        } else if n == 1 {
            let last = f64::from(buf[0]);
            st[1] = st[0];
            st[0] = last;
            st[3] = st[2];
            st[2] = last;
        }
        return;
    }
    let [b0, b1, b2, a1, a2] = *co;
    let [mut x1, mut x2, mut y1, mut y2] = *st;
    for sample in buf.iter_mut() {
        let input = f64::from(if already_sanitised {
            *sample
        } else {
            sanitise(*sample)
        });
        let output = sanitise_f64(b0 * input + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2);
        x2 = x1;
        x1 = input;
        y2 = y1;
        y1 = output;
        *sample = output as f32;
    }
    *st = [x1, x2, y1, y2];
}

/// In-place paired stereo `f64` biquad over `buf_l` and `buf_r` (auto-vectorizes to `f64x2`).
#[inline(always)]
pub(super) fn biquad_stereo_block_in_place(
    co: &[f64; 5],
    st: &mut [f64; 8],
    buf_l: &mut [f32],
    buf_r: &mut [f32],
    already_sanitised: bool,
) {
    if biquad_is_unity(co) {
        if !already_sanitised {
            for (l, r) in buf_l.iter_mut().zip(buf_r.iter_mut()) {
                *l = sanitise(*l);
                *r = sanitise(*r);
            }
        }
        let n = buf_l.len();
        if n >= 2 {
            let (pl, pr) = (f64::from(buf_l[n - 2]), f64::from(buf_r[n - 2]));
            let (ll, lr) = (f64::from(buf_l[n - 1]), f64::from(buf_r[n - 1]));
            st[2] = pl;
            st[3] = pr;
            st[0] = ll;
            st[1] = lr;
            st[6] = pl;
            st[7] = pr;
            st[4] = ll;
            st[5] = lr;
        } else if n == 1 {
            let (ll, lr) = (f64::from(buf_l[0]), f64::from(buf_r[0]));
            st[2] = st[0];
            st[3] = st[1];
            st[0] = ll;
            st[1] = lr;
            st[6] = st[4];
            st[7] = st[5];
            st[4] = ll;
            st[5] = lr;
        }
        return;
    }
    let [b0, b1, b2, a1, a2] = *co;
    let [mut x1_l, mut x1_r, mut x2_l, mut x2_r, mut y1_l, mut y1_r, mut y2_l, mut y2_r] = *st;
    for (sl, sr) in buf_l.iter_mut().zip(buf_r.iter_mut()) {
        let in_l = f64::from(if already_sanitised {
            *sl
        } else {
            sanitise(*sl)
        });
        let in_r = f64::from(if already_sanitised {
            *sr
        } else {
            sanitise(*sr)
        });
        let out_l = sanitise_f64(b0 * in_l + b1 * x1_l + b2 * x2_l - a1 * y1_l - a2 * y2_l);
        let out_r = sanitise_f64(b0 * in_r + b1 * x1_r + b2 * x2_r - a1 * y1_r - a2 * y2_r);
        x2_l = x1_l;
        x2_r = x1_r;
        x1_l = in_l;
        x1_r = in_r;
        y2_l = y1_l;
        y2_r = y1_r;
        y1_l = out_l;
        y1_r = out_r;
        *sl = out_l as f32;
        *sr = out_r as f32;
    }
    *st = [x1_l, x1_r, x2_l, x2_r, y1_l, y1_r, y2_l, y2_r];
}

#[inline(always)]
pub(super) fn lfo(at: &mut f32, hz: f32, phase: f32, sample_rate: u32, sine: bool) -> f32 {
    let turn = fraction(*at + phase);
    *at = fraction(*at + hz / sample_rate as f32);
    if sine {
        (2.0 * std::f32::consts::PI * turn).sin()
    } else {
        1.0 - 4.0 * (fraction(turn + 0.25) - 0.5).abs()
    }
}

#[inline(always)]
pub(super) fn envelope(held: &mut f32, x: f32, attack: f32, release: f32, rms: bool) -> f32 {
    let level = if rms { x * x } else { x.abs() };
    *held = sanitise(level + (*held - level) * if level > *held { attack } else { release });
    if rms {
        held.sqrt()
    } else {
        *held
    }
}

#[inline(always)]
pub(super) fn noise(at: &mut f32, seed: u32) -> f32 {
    *at = ((*at as i64 * NOISE_MULTIPLIER + 2 * i64::from(seed) + 1) & NOISE_MASK) as f32;
    *at / NOISE_HALF - 1.0
}
