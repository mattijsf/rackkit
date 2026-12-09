// SPDX-License-Identifier: MPL-2.0

//! The engine: a program's state, and the program run over a buffer of samples.

use super::prims::{
    allpass, biquad, biquad_block_in_place, biquad_stereo, biquad_stereo_block_in_place, clip,
    coefficients, crossfade, db_to_linear, envelope, gain, hold, lfo, math, noise, onepole,
    read_line, sanitise, softclip,
};
use super::program::{Instr, Op, Program};
use super::spectral::{NlmsState, SpectralState};
use super::{BLOCK, CLOSE, CONTROL_PERIOD};

/// Runs a program. It allocates when it is made and never after.
pub struct Engine {
    program: Program,
    bus: Vec<f32>,
    state: Vec<f32>,
    biquad_coeffs: Vec<[f64; 5]>,
    biquads: Vec<[f64; 4]>,
    biquads_stereo: Vec<[f64; 8]>,
    memory: Vec<f32>,
    head: Vec<usize>,
    nlms: Vec<NlmsState>,
    spectral: Vec<SpectralState>,
    /// Where each parameter is going, and where it is now.
    target: Vec<f32>,
    here: Vec<f32>,
    moved: bool,
    until_tick: i32,
    /// A block of frames for each slot of the bus, [`BLOCK`] apart; empty when the program
    /// runs a frame at a time.
    rows: Vec<f32>,
    /// Whether the rows of the parameters and the control instructions hold what the bus
    /// does. A control tick of a single frame leaves them behind.
    rows_held: bool,
}

impl Engine {
    /// An engine that runs `program`, with its state cleared.
    pub fn new(program: Program) -> Engine {
        let slots = program.slots;
        let mut rows = Vec::new();
        if program.block > 1 {
            rows = vec![0.0; slots * BLOCK];
            // a constant's row is filled once; nothing writes it after
            for (slot, value) in program.constants.iter().enumerate() {
                rows[slot * BLOCK..(slot + 1) * BLOCK].fill(*value);
            }
        }
        let nlms = program.nlms.iter().copied().map(NlmsState::new).collect();
        let spectral = program
            .spectral
            .iter()
            .copied()
            .map(SpectralState::new)
            .collect();
        let mut engine = Engine {
            bus: vec![0.0; slots],
            state: vec![0.0; program.state_size.max(1)],
            biquad_coeffs: vec![[0.0; 5]; program.biquad_coeffs],
            biquads: vec![[0.0; 4]; program.biquads],
            biquads_stereo: vec![[0.0; 8]; program.biquads_stereo],
            memory: vec![0.0; program.memory_size.max(1)],
            head: vec![0; program.lines.len().max(1)],
            nlms,
            spectral,
            target: program.param_default.clone(),
            here: program.param_default.clone(),
            moved: false,
            until_tick: 0,
            rows,
            rows_held: false,
            program,
        };
        engine.reset();
        engine
    }

    /// The program it runs.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Forgets everything heard so far and puts the parameters back at their defaults.
    pub fn reset(&mut self) {
        let constants = self.program.constants.len();
        self.bus[..constants].copy_from_slice(&self.program.constants);
        self.bus[constants..].fill(0.0);
        self.state.fill(0.0);
        for co in &mut self.biquad_coeffs {
            co.fill(0.0);
        }
        for bq in &mut self.biquads {
            bq.fill(0.0);
        }
        for bq in &mut self.biquads_stereo {
            bq.fill(0.0);
        }
        self.memory.fill(0.0);
        self.head.fill(0);
        for n in &mut self.nlms {
            n.reset();
        }
        for s in &mut self.spectral {
            s.reset();
        }
        self.target.copy_from_slice(&self.program.param_default);
        self.here.copy_from_slice(&self.program.param_default);
        self.until_tick = 0;
        self.rows_held = false;
    }

    /// Forgets what was heard, and keeps the parameters where they are.
    pub fn clear(&mut self) {
        let constants = self.program.constants.len();
        self.bus[constants..].fill(0.0);
        self.state.fill(0.0);
        for co in &mut self.biquad_coeffs {
            co.fill(0.0);
        }
        for bq in &mut self.biquads {
            bq.fill(0.0);
        }
        for bq in &mut self.biquads_stereo {
            bq.fill(0.0);
        }
        self.memory.fill(0.0);
        self.head.fill(0);
        for n in &mut self.nlms {
            n.reset();
        }
        for s in &mut self.spectral {
            s.reset();
        }
        self.until_tick = 0;
        self.settle();
    }

    /// Moves parameter `index` toward `value`, at its own pace.
    pub fn set_parameter(&mut self, index: usize, value: f32) {
        if let Some(target) = self.target.get_mut(index) {
            *target = value;
            self.moved = true;
        }
    }

    /// Puts every parameter where it is going at once.
    pub fn settle(&mut self) {
        self.here.copy_from_slice(&self.target);
        for (slot, value) in self.program.param_slot.iter().zip(&self.here) {
            self.bus[*slot] = *value;
        }
        self.moved = true;
        self.rows_held = false;
    }

    /// Runs one frame: `frame` has a sample for each channel coming in, and going out.
    pub fn process(&mut self, frame: &mut [f32]) {
        if frame.len() != self.program.in_slot.len() {
            return;
        }
        for (slot, sample) in self.program.in_slot.iter().zip(frame.iter()) {
            self.bus[*slot] = *sample;
        }
        if self.until_tick <= 0 || self.moved {
            self.tick();
            self.rows_held = false;
        }
        self.until_tick -= 1;
        self.step(self.program.control_end, self.program.instrs.len());
        // written only after every instruction ran, so a node that reads another channel
        // sees the frame as it arrived
        for (slot, sample) in self.program.out_slot.iter().zip(frame.iter_mut()) {
            *sample = self.bus[*slot];
        }
    }

    /// Runs `samples`, the channels in turn, through the program, a block of frames through
    /// each instruction before the next where the program allows it.
    pub fn run(&mut self, samples: &mut [f32]) {
        let channels = self.program.in_slot.len().max(1);
        if self.rows.is_empty() {
            for frame in samples.chunks_exact_mut(channels) {
                self.process(frame);
            }
            return;
        }
        let frames = samples.len() / channels;
        let mut at = 0;
        while at < frames {
            if self.until_tick <= 0 || self.moved {
                self.tick();
                self.rows_held = false;
            }
            if !self.rows_held {
                self.hold_rows();
            }
            // a block ends where the next control tick is due
            let count = self
                .program
                .block
                .min(frames - at)
                .min(self.until_tick as usize);
            self.until_tick -= count as i32;
            let part = &mut samples[at * channels..(at + count) * channels];
            for (channel, slot) in self.program.in_slot.iter().enumerate() {
                let row = &mut self.rows[slot * BLOCK..slot * BLOCK + count];
                for (value, frame) in row.iter_mut().zip(part.chunks_exact(channels)) {
                    *value = frame[channel];
                }
            }
            run_block(
                &self.program,
                &mut self.rows,
                &mut self.state,
                &mut self.biquad_coeffs,
                &mut self.biquads,
                &mut self.biquads_stereo,
                &mut self.memory,
                &mut self.head,
                &mut self.nlms,
                &mut self.spectral,
                count,
            );
            for (channel, slot) in self.program.out_slot.iter().enumerate() {
                let row = &self.rows[slot * BLOCK..slot * BLOCK + count];
                for (value, frame) in row.iter().zip(part.chunks_exact_mut(channels)) {
                    frame[channel] = *value;
                }
            }
            at += count;
        }
    }

    /// A control tick: every parameter a step on its way, and the control instructions run.
    fn tick(&mut self) {
        self.moved = false;
        for i in 0..self.here.len() {
            let wanted = self.target[i];
            let next = if (wanted - self.here[i]).abs() < CLOSE {
                wanted
            } else {
                // on its way: every control tick takes it a step further
                self.here[i] + (wanted - self.here[i]) * self.program.param_step[i]
            };
            self.here[i] = next;
            self.bus[self.program.param_slot[i]] = next;
        }
        self.step(0, self.program.control_end);
        self.until_tick = CONTROL_PERIOD;
    }

    /// Fills the rows of the parameters and the control instructions with what the bus holds,
    /// which stays so until the next control tick.
    fn hold_rows(&mut self) {
        let control = self.program.instrs[..self.program.control_end]
            .iter()
            .map(|instr| instr.dst);
        for slot in self.program.param_slot.iter().copied().chain(control) {
            self.rows[slot * BLOCK..(slot + 1) * BLOCK].fill(self.bus[slot]);
        }
        self.rows_held = true;
    }

    fn step(&mut self, from: usize, to: usize) {
        let rate = self.program.sample_rate;
        for index in from..to {
            let Instr {
                op,
                dst,
                a,
                b,
                c,
                state,
                aux,
            } = self.program.instrs[index];
            let (x, y, z) = (self.bus[a], self.bus[b], self.bus[c]);
            let out = match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
                Op::Div => x / y,
                Op::Min => x.min(y),
                Op::Max => x.max(y),
                Op::Crossfade => crossfade(x, y, z),
                Op::Clip => clip(x, y, z),
                Op::Sanitise => sanitise(x),
                Op::Math => math(aux, x),
                Op::DbToLinear => db_to_linear(x),
                Op::Gain => gain(x, y),
                Op::Softclip => softclip(x * y, z),
                Op::Onepole => {
                    self.state[state] = onepole(self.state[state], x, y);
                    self.state[state]
                }
                Op::Allpass1 => allpass(&mut self.state[state..state + 2], x, y, z),
                Op::BiquadCoefficients => {
                    coefficients(&mut self.biquad_coeffs[state], aux, x, y, z, rate);
                    0.0
                }
                Op::Biquad => biquad(
                    &self.biquad_coeffs[aux as usize],
                    &mut self.biquads[state],
                    x,
                ),
                Op::BiquadStereo => {
                    let (out_l, out_r) = biquad_stereo(
                        &self.biquad_coeffs[aux as usize],
                        &mut self.biquads_stereo[state],
                        x,
                        y,
                    );
                    self.bus[c] = out_r;
                    out_l
                }
                Op::LfoSine | Op::LfoTriangle => {
                    lfo(&mut self.state[state], x, y, rate, op == Op::LfoSine)
                }
                Op::Envelope => envelope(&mut self.state[state], x, y, z, aux == 1),
                Op::Noise => noise(&mut self.state[state], aux),
                Op::DelayReadLinear | Op::DelayReadNearest => {
                    let (offset, length) = self.program.lines[state];
                    read_line(
                        &self.memory[offset..offset + length],
                        self.head[state],
                        x,
                        op == Op::DelayReadLinear,
                    )
                }
                Op::DelayWrite => {
                    let (offset, length) = self.program.lines[state];
                    let at = self.head[state];
                    self.memory[offset + at] = hold(x);
                    self.head[state] = if at + 1 == length { 0 } else { at + 1 };
                    0.0
                }
                Op::TapRead => self.state[state],
                Op::TapWrite => {
                    self.state[state] = hold(x);
                    0.0
                }
                Op::Nlms => self.nlms[state].process(x, y, z),
                Op::SpectralParams => {
                    self.spectral[state].set_params(x, y);
                    0.0
                }
                Op::Spectral => self.spectral[state].process(x, y),
            };
            self.bus[dst] = out;
        }
    }
}

/// Runs the instructions after the control ones over `count` frames of `rows`, each over every
/// frame before the next. The program's block says this is valid ([`Program::block`]).
#[expect(
    clippy::too_many_arguments,
    reason = "borrows disjoint slices of Engine without re-borrowing self"
)]
#[expect(
    clippy::too_many_lines,
    reason = "an arm for each opcode in the block executor"
)]
fn run_block(
    program: &Program,
    rows: &mut [f32],
    state: &mut [f32],
    biquad_coeffs: &mut [[f64; 5]],
    biquads: &mut [[f64; 4]],
    biquads_stereo: &mut [[f64; 8]],
    memory: &mut [f32],
    head: &mut [usize],
    nlms: &mut [NlmsState],
    spectral: &mut [SpectralState],
    count: usize,
) {
    let rate = program.sample_rate;
    let mut index = program.control_end;
    while index < program.instrs.len() {
        let Instr {
            op,
            dst,
            a,
            b,
            c,
            state: at,
            aux,
        } = program.instrs[index];
        let row = |slot: usize| &rows[slot * BLOCK..slot * BLOCK + count];
        let (x, y, z) = (row(a), row(b), row(c));
        let mut out = [0.0f32; BLOCK];
        let out = &mut out[..count];
        // a filter whose coefficients follow a signal is worked out and run frame by frame
        let mut filtered = None;
        macro_rules! each {
            (|$x:ident, $y:ident, $z:ident| $value:expr) => {
                for (((o, $x), $y), $z) in out.iter_mut().zip(x).zip(y).zip(z) {
                    let ($x, $y, $z) = (*$x, *$y, *$z);
                    *o = $value;
                }
            };
        }
        match op {
            Op::Add => each!(|x, y, _z| x + y),
            Op::Sub => each!(|x, y, _z| x - y),
            Op::Mul => each!(|x, y, _z| x * y),
            Op::Div => each!(|x, y, _z| x / y),
            Op::Min => each!(|x, y, _z| x.min(y)),
            Op::Max => each!(|x, y, _z| x.max(y)),
            Op::Crossfade => each!(|x, y, z| crossfade(x, y, z)),
            Op::Clip => each!(|x, y, z| clip(x, y, z)),
            Op::Sanitise => each!(|x, _y, _z| sanitise(x)),
            Op::Math => each!(|x, _y, _z| math(aux, x)),
            Op::DbToLinear => each!(|x, _y, _z| db_to_linear(x)),
            Op::Gain => each!(|x, y, _z| gain(x, y)),
            Op::Softclip => each!(|x, y, z| softclip(x * y, z)),
            Op::Onepole => {
                let mut held = state[at];
                each!(|x, y, _z| {
                    held = onepole(held, x, y);
                    held
                });
                state[at] = held;
            }
            Op::Allpass1 => {
                let s = &mut state[at..at + 2];
                each!(|x, y, z| allpass(s, x, y, z));
            }
            Op::BiquadCoefficients => {
                let filter = program.instrs[index + 1];
                let input = row(filter.a);
                let co = &mut biquad_coeffs[at];
                let st = &mut biquads[filter.state];
                for (f, o) in out.iter_mut().enumerate() {
                    coefficients(co, aux, x[f], y[f], z[f], rate);
                    *o = biquad(co, st, input[f]);
                }
                filtered = Some(filter.dst);
                index += 1;
            }
            Op::Biquad => {
                out.copy_from_slice(x);
                biquad_block_in_place(&biquad_coeffs[aux as usize], &mut biquads[at], out, false);
                let mut final_dst = dst;
                while program.fuse_next[index] {
                    index += 1;
                    let next = program.instrs[index];
                    biquad_block_in_place(
                        &biquad_coeffs[next.aux as usize],
                        &mut biquads[next.state],
                        out,
                        true,
                    );
                    final_dst = next.dst;
                }
                filtered = Some(final_dst);
            }
            Op::BiquadStereo => {
                let mut out_r_buf = [0.0f32; BLOCK];
                let out_r = &mut out_r_buf[..count];
                out.copy_from_slice(x);
                out_r.copy_from_slice(y);
                biquad_stereo_block_in_place(
                    &biquad_coeffs[aux as usize],
                    &mut biquads_stereo[at],
                    out,
                    out_r,
                    false,
                );
                let mut final_dst_l = dst;
                let mut final_dst_r = c;
                while program.fuse_next[index] {
                    index += 1;
                    let next = program.instrs[index];
                    biquad_stereo_block_in_place(
                        &biquad_coeffs[next.aux as usize],
                        &mut biquads_stereo[next.state],
                        out,
                        out_r,
                        true,
                    );
                    final_dst_l = next.dst;
                    final_dst_r = next.c;
                }
                rows[final_dst_l * BLOCK..final_dst_l * BLOCK + count].copy_from_slice(out);
                rows[final_dst_r * BLOCK..final_dst_r * BLOCK + count].copy_from_slice(out_r);
                index += 1;
                continue;
            }
            Op::LfoSine | Op::LfoTriangle => {
                let sine = op == Op::LfoSine;
                let mut turn = state[at];
                each!(|x, y, _z| lfo(&mut turn, x, y, rate, sine));
                state[at] = turn;
            }
            Op::Envelope => {
                let mut held = state[at];
                each!(|x, y, z| envelope(&mut held, x, y, z, aux == 1));
                state[at] = held;
            }
            Op::Noise => {
                let mut step = state[at];
                each!(|_x, _y, _z| noise(&mut step, aux));
                state[at] = step;
            }
            Op::DelayReadLinear | Op::DelayReadNearest => {
                // every read of a line runs before its write, so the head is where the block
                // started and frame f reads from `head + f`
                let (offset, length) = program.lines[at];
                let line = &memory[offset..offset + length];
                let start = head[at];
                let interpolate = op == Op::DelayReadLinear;
                for (f, (o, time)) in out.iter_mut().zip(x).enumerate() {
                    *o = read_line(line, start + f, *time, interpolate);
                }
            }
            Op::DelayWrite => {
                let (offset, length) = program.lines[at];
                let mut place = head[at];
                for value in x {
                    memory[offset + place] = hold(*value);
                    place = if place + 1 == length { 0 } else { place + 1 };
                }
                head[at] = place;
            }
            // a program with a feedback pair runs a frame at a time
            Op::TapRead | Op::TapWrite => {}
            Op::Nlms => {
                let filter = &mut nlms[at];
                each!(|x, y, z| filter.process(x, y, z));
            }
            Op::SpectralParams => {
                let next = program.instrs[index + 1];
                let in_a = row(next.a);
                let in_b = row(next.b);
                let proc = &mut spectral[at];
                for (f, o) in out.iter_mut().enumerate() {
                    proc.set_params(x[f], y[f]);
                    *o = proc.process(in_a[f], in_b[f]);
                }
                filtered = Some(next.dst);
                index += 1;
            }
            Op::Spectral => {
                let proc = &mut spectral[at];
                each!(|x, y, _z| proc.process(x, y));
            }
        }
        let dst = filtered.unwrap_or(dst);
        rows[dst * BLOCK..dst * BLOCK + count].copy_from_slice(out);
        index += 1;
    }
}
