// SPDX-License-Identifier: MPL-2.0

//! An effect as a graph of built-in primitives, and the engine that runs it.
//!
//! A [`Graph`] is checked and arranged into a flat [`Program`]; an [`Engine`] runs a program
//! with identical arithmetic across desktop, mobile, and WebAssembly targets. Nodes that only
//! parameters and constants feed run once every [`CONTROL_PERIOD`] frames; the rest run every
//! frame.
//!
//! Given a buffer, the engine runs each instruction over a block of frames before the next
//! ([`Program::block`]), which saves the dispatch per instruction per frame. That is valid
//! where nothing in the block needs a sample the block has not made yet: a delay line read
//! sooner than the block is long, or a feedback pair, makes the block shorter, down to one
//! frame. The arithmetic is the same either way, so both give the same samples.

mod compile;
mod engine;
mod prims;
mod program;
mod spectral;

pub use compile::compile;
pub use engine::Engine;
pub use program::Program;

/// Frames between control ticks.
pub const CONTROL_PERIOD: i32 = 32;
/// The most frames run through one instruction before the next. A control tick is never
/// inside a block, so the parameters move at the frames they move at a frame at a time.
const BLOCK: usize = CONTROL_PERIOD as usize;
/// How far a value written into a delay line or a feedback pair may go either way.
const LOOP_CEILING: f32 = 16.0;
/// The most audio-rate nodes a graph may have, the most total nodes (including control-rate),
/// and the most delay memory in samples.
const MAX_AUDIO_NODES: usize = 512;
const MAX_NODES: usize = 2048;
const MAX_DELAY_SAMPLES: f32 = 262_144.0;
/// A parameter this close to where it is going is there.
const CLOSE: f32 = 1e-6;
/// How many words of state a filter keeps: five coefficients, then x1 x2 y1 y2.
const BIQUAD_WORDS: usize = 9;
/// The noise generator: a step modulo 2^24, so its state is a whole number a float holds.
const NOISE_SEEDS: i64 = 1 << 22;
const NOISE_MULTIPLIER: i64 = 0x00EC_E66D;
const NOISE_MASK: i64 = (1 << 24) - 1;
const NOISE_HALF: f32 = (1 << 23) as f32;
/// Below this a value has gone denormal and is zero.
const DENORMAL: f32 = 1e-20;

/// One input to one node: a number, or the output of another node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edge {
    /// A number.
    Const(f32),
    /// The output of the node with this place in the graph.
    Node(usize),
}

/// A build-time argument: a number or a word.
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    /// A number.
    Num(f32),
    /// A word, such as a filter's kind.
    Text(String),
}

/// The built-in primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Prim {
    /// A channel of the audio coming in.
    Input,
    /// The value of one of the effect's controls, smoothed.
    Param,
    /// The sum of two inputs.
    Add,
    /// The difference of two inputs.
    Sub,
    /// The product of two inputs.
    Mul,
    /// One input divided by another.
    Div,
    /// The smaller of two inputs.
    Min,
    /// The larger of two inputs.
    Max,
    /// A mix of two inputs, by a third.
    Crossfade,
    /// An input kept between two bounds.
    Clip,
    /// An input with what is not a number, or too small to be one, made zero.
    Sanitise,
    /// A function of one input, by name: `tanh`, `abs`, `exp2` and the like.
    Math,
    /// An input made louder or softer by decibels.
    Gain,
    /// A second-order filter: lowpass, highpass, shelf and the like.
    Biquad,
    /// A first-order filter.
    Onepole,
    /// A first-order all-pass filter.
    Allpass1,
    /// A delay line: its input, a while later.
    Delay,
    /// A delay line read at another time.
    Tap,
    /// A slow oscillator.
    Lfo,
    /// How loud an input is, followed with an attack and a release.
    Envelope,
    /// Noise.
    Noise,
    /// An input bent towards a ceiling.
    Softclip,
    /// The writing end of a feedback pair.
    TapIn,
    /// The reading end of a feedback pair: what its writing end got a frame ago.
    TapOut,
    /// An adaptive normalized least-mean-squares FIR canceller; outputs the residual.
    Nlms,
    /// A streaming overlap-add STFT spectral processor (`side`, `center`, `subtract`, `vocoder`, `gate`).
    Spectral,
}

const MATH_FNS: [&str; 12] = [
    "exp2", "log2", "sin", "cos", "tan", "tanh", "sqrt", "abs", "recip", "neg", "floor", "round",
];
const BIQUAD_KINDS: [&str; 8] = [
    "lowpass",
    "highpass",
    "bandpass",
    "notch",
    "allpass",
    "peaking",
    "lowshelf",
    "highshelf",
];
const BIQUAD_DESIGNS: [&str; 2] = ["rbj", "matched"];

impl Prim {
    /// The primitive a plug-in names, as `g.<name>`.
    pub fn named(name: &str) -> Option<Prim> {
        Some(match name {
            "input" => Prim::Input,
            "param" => Prim::Param,
            "add" => Prim::Add,
            "sub" => Prim::Sub,
            "mul" => Prim::Mul,
            "div" => Prim::Div,
            "min" => Prim::Min,
            "max" => Prim::Max,
            "crossfade" => Prim::Crossfade,
            "clip" => Prim::Clip,
            "sanitise" => Prim::Sanitise,
            "math" => Prim::Math,
            "gain" => Prim::Gain,
            "biquad" => Prim::Biquad,
            "onepole" => Prim::Onepole,
            "allpass1" => Prim::Allpass1,
            "delay" => Prim::Delay,
            "tap" => Prim::Tap,
            "lfo" => Prim::Lfo,
            "envelope" => Prim::Envelope,
            "noise" => Prim::Noise,
            "softclip" => Prim::Softclip,
            "tapIn" => Prim::TapIn,
            "tapOut" => Prim::TapOut,
            "nlms" => Prim::Nlms,
            "spectral" => Prim::Spectral,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Prim::Input => "input",
            Prim::Param => "param",
            Prim::Add => "add",
            Prim::Sub => "sub",
            Prim::Mul => "mul",
            Prim::Div => "div",
            Prim::Min => "min",
            Prim::Max => "max",
            Prim::Crossfade => "crossfade",
            Prim::Clip => "clip",
            Prim::Sanitise => "sanitise",
            Prim::Math => "math",
            Prim::Gain => "gain",
            Prim::Biquad => "biquad",
            Prim::Onepole => "onepole",
            Prim::Allpass1 => "allpass1",
            Prim::Delay => "delay",
            Prim::Tap => "tap",
            Prim::Lfo => "lfo",
            Prim::Envelope => "envelope",
            Prim::Noise => "noise",
            Prim::Softclip => "softclip",
            Prim::TapIn => "tapIn",
            Prim::TapOut => "tapOut",
            Prim::Nlms => "nlms",
            Prim::Spectral => "spectral",
        }
    }

    /// The options that take a parameter, a node or a number.
    fn edge_keys(self) -> &'static [&'static str] {
        match self {
            Prim::Add | Prim::Sub | Prim::Mul | Prim::Div | Prim::Min | Prim::Max => &["a", "b"],
            Prim::Crossfade => &["a", "b", "t"],
            Prim::Clip => &["input", "min", "max"],
            Prim::Sanitise | Prim::Math | Prim::Envelope => &["input"],
            Prim::Gain => &["input", "db"],
            Prim::Biquad => &["input", "freq", "q", "gainDb"],
            Prim::Onepole | Prim::Allpass1 => &["input", "coeff"],
            Prim::Delay => &["input", "time"],
            Prim::Tap => &["time"],
            Prim::Lfo => &["rate", "phase"],
            Prim::Softclip => &["input", "drive"],
            Prim::TapIn => &["source"],
            Prim::Nlms => &["input", "ref", "rate"],
            Prim::Spectral => &["input", "ref", "amount", "focus"],
            Prim::Input | Prim::Param | Prim::Noise | Prim::TapOut => &[],
        }
    }

    /// The options fixed when the graph is built: a number or a word.
    fn const_keys(self) -> &'static [&'static str] {
        match self {
            Prim::Input => &["ch"],
            Prim::Param => &["index"],
            Prim::Math => &["fn"],
            Prim::Biquad => &["kind", "design"],
            Prim::Allpass1 => &["ceiling"],
            Prim::Delay => &["maxTime", "interp"],
            Prim::Tap => &["line", "interp"],
            Prim::Lfo => &["shape"],
            Prim::Envelope => &["attack", "release", "kind"],
            Prim::Noise => &["seed"],
            Prim::Softclip => &["knee"],
            Prim::TapIn | Prim::TapOut => &["name"],
            Prim::Nlms => &["taps", "leak"],
            Prim::Spectral => &["mode", "size"],
            _ => &[],
        }
    }

    fn optional(self) -> &'static [&'static str] {
        match self {
            Prim::Biquad => &["gainDb", "design"],
            Prim::Delay | Prim::Tap => &["interp"],
            Prim::Lfo => &["phase"],
            Prim::Envelope => &["kind"],
            Prim::Noise => &["seed"],
            Prim::Softclip => &["knee"],
            Prim::Nlms => &["rate", "taps", "leak"],
            Prim::Spectral => &["ref", "amount", "focus", "size"],
            _ => &[],
        }
    }

    /// The words option `key` may be, when it is a word from a list.
    fn words(self, key: &str) -> Option<&'static [&'static str]> {
        match (self, key) {
            (Prim::Math, "fn") => Some(&MATH_FNS),
            (Prim::Biquad, "kind") => Some(&BIQUAD_KINDS),
            (Prim::Biquad, "design") => Some(&BIQUAD_DESIGNS),
            (Prim::Delay | Prim::Tap, "interp") => Some(&["none", "linear"]),
            (Prim::Lfo, "shape") => Some(&["sine", "triangle"]),
            (Prim::Envelope, "kind") => Some(&["peak", "rms"]),
            (Prim::Spectral, "mode") => Some(&spectral::SPECTRAL_MODES),
            _ => None,
        }
    }

    fn is_text(self, key: &str) -> bool {
        self.words(key).is_some() || (matches!(self, Prim::TapIn | Prim::TapOut) && key == "name")
    }

    /// Whether its output depends on its own past, so that it runs every frame.
    fn stateful(self) -> bool {
        matches!(
            self,
            Prim::Biquad
                | Prim::Onepole
                | Prim::Allpass1
                | Prim::Delay
                | Prim::Tap
                | Prim::Lfo
                | Prim::Envelope
                | Prim::Noise
                | Prim::TapIn
                | Prim::TapOut
                | Prim::Nlms
                | Prim::Spectral
        )
    }
}

/// One node of a graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// What it does.
    pub prim: Prim,
    /// Its inputs, by name.
    pub edges: Vec<(String, Edge)>,
    /// Its build-time arguments, by name.
    pub consts: Vec<(String, Arg)>,
}

impl Node {
    fn edge(&self, key: &str) -> Option<Edge> {
        self.edges.iter().find(|(k, _)| k == key).map(|(_, e)| *e)
    }

    fn number(&self, key: &str) -> Option<f32> {
        self.consts.iter().find_map(|(k, a)| match a {
            Arg::Num(v) if k == key => Some(*v),
            _ => None,
        })
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.consts.iter().find_map(|(k, a)| match a {
            Arg::Text(v) if k == key => Some(v.as_str()),
            _ => None,
        })
    }
}

/// What the engine needs of a parameter: where it starts and how fast it follows a change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamRate {
    /// Where it starts.
    pub default: f32,
    /// Milliseconds of smoothing; 0 jumps.
    pub smooth_ms: f32,
}

/// An effect for one audio format: its nodes, its parameters and the node each channel leaves by.
#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    /// The nodes; an edge names one by its place here.
    pub nodes: Vec<Node>,
    /// The controls, in the plug-in's order.
    pub params: Vec<ParamRate>,
    /// What each channel leaves by.
    pub outputs: Vec<Edge>,
    /// How many channels the audio has.
    pub channels: usize,
    /// Frames a second.
    pub sample_rate: u32,
}
