// SPDX-License-Identifier: MPL-2.0

//! A compiled graph: the instructions the engine runs, in order, and the room their state
//! and their delay lines take.

use super::spectral::{NlmsSpec, SpectralSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Crossfade,
    Clip,
    Sanitise,
    Math,
    DbToLinear,
    Gain,
    Onepole,
    Allpass1,
    BiquadCoefficients,
    Biquad,
    BiquadStereo,
    LfoSine,
    LfoTriangle,
    Envelope,
    Softclip,
    DelayReadLinear,
    DelayReadNearest,
    DelayWrite,
    TapRead,
    TapWrite,
    Noise,
    Nlms,
    SpectralParams,
    Spectral,
}

/// One instruction: what it does, the bus slot it writes, up to three slots it reads, where
/// its state or its delay line is, and one more small number (a math function, a filter's
/// kind, an envelope's kind, a noise seed).
#[derive(Debug, Clone, Copy)]
pub(super) struct Instr {
    pub(super) op: Op,
    pub(super) dst: usize,
    pub(super) a: usize,
    pub(super) b: usize,
    pub(super) c: usize,
    pub(super) state: usize,
    pub(super) aux: u32,
}

/// A checked graph as the engine runs it: a flat list of instructions over one bus of floats.
#[derive(Debug, Clone)]
pub struct Program {
    pub(super) instrs: Vec<Instr>,
    /// Instructions before this run once per control tick; the rest run every frame.
    pub(super) control_end: usize,
    /// The bus as it starts: the input and parameter slots, then the constants.
    pub(super) constants: Vec<f32>,
    pub(super) in_slot: Vec<usize>,
    pub(super) param_slot: Vec<usize>,
    /// The share of the distance left that each parameter moves per control tick.
    pub(super) param_step: Vec<f32>,
    pub(super) param_default: Vec<f32>,
    pub(super) out_slot: Vec<usize>,
    pub(super) slots: usize,
    pub(super) state_size: usize,
    pub(super) biquad_coeffs: usize,
    pub(super) biquads: usize,
    pub(super) biquads_stereo: usize,
    /// When `fuse_next[i]` is true, instruction `i + 1` is a biquad reading only `i`'s output
    /// (so `run_block` keeps the intermediate 32-sample buffer in stack registers).
    pub(super) fuse_next: Vec<bool>,
    /// Where each delay line starts in the shared memory, and how long it is.
    pub(super) lines: Vec<(usize, usize)>,
    pub(super) memory_size: usize,
    pub(super) nlms: Vec<NlmsSpec>,
    pub(super) spectral: Vec<SpectralSpec>,
    pub(super) sample_rate: u32,
    /// How many frames may run through one instruction before the next.
    pub(super) block: usize,
}

impl Program {
    /// How many frames a buffer may run through one instruction before the next: up to
    /// 32, fewer when a delay line is read sooner than that, and one with a feedback pair or
    /// a delay whose time is worked out as it plays.
    pub fn block(&self) -> usize {
        self.block
    }

    /// How many parameters the program reads.
    pub fn params(&self) -> usize {
        self.param_slot.len()
    }

    /// How many channels it was built for.
    pub fn channels(&self) -> usize {
        self.in_slot.len()
    }

    /// How many instructions it runs in total (control-rate plus audio-rate).
    pub fn len(&self) -> usize {
        self.instrs.len()
    }

    /// How many instructions run once per control tick (`CONTROL_PERIOD` frames).
    pub fn control_len(&self) -> usize {
        self.control_end
    }

    /// How many instructions run at audio rate (every frame).
    pub fn audio_len(&self) -> usize {
        self.instrs.len().saturating_sub(self.control_end)
    }

    /// Whether it runs no instruction at all.
    pub fn is_empty(&self) -> bool {
        self.instrs.is_empty()
    }
}
