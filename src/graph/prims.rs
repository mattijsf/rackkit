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

/// The biquad coefficients of the Audio EQ Cookbook (Robert Bristow-Johnson), worked out in
/// double and written, divided by a0, into `out`: b0 b1 b2 a1 a2.
pub(super) fn coefficients(
    out: &mut [f32],
    kind: u32,
    frequency: f32,
    q: f32,
    gain_db: f32,
    sample_rate: u32,
) {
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
    out[0] = (b[0] / a[0]) as f32;
    out[1] = (b[1] / a[0]) as f32;
    out[2] = (b[2] / a[0]) as f32;
    out[3] = (a[1] / a[0]) as f32;
    out[4] = (a[2] / a[0]) as f32;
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
pub(super) fn gain(x: f32, db: f32) -> f32 {
    x * (db * (std::f32::consts::LN_10 / 20.0)).exp()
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

/// `s` is the five coefficients, then x1 x2 y1 y2.
#[inline(always)]
pub(super) fn biquad(s: &mut [f32], x: f32) -> f32 {
    let input = sanitise(x);
    let output = sanitise(s[0] * input + s[1] * s[5] + s[2] * s[6] - s[3] * s[7] - s[4] * s[8]);
    s[6] = s[5];
    s[5] = input;
    s[8] = s[7];
    s[7] = output;
    output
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
