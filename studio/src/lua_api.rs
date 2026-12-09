// SPDX-License-Identifier: MPL-2.0

//! Complete `rackkit` v1 Lua API catalog, document symbol extractor, and context-aware
//! autocomplete / signature-help engine for the in-app code editor.

use std::collections::HashSet;

/// Category of an autocomplete suggestion, used for badge display and color coding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionKind {
    Primitive,
    Api,
    Option,
    EnumValue,
    ParamVar,
    LocalVar,
    Function,
    Keyword,
    Math,
}

impl CompletionKind {
    pub(crate) fn badge(self) -> &'static str {
        match self {
            Self::Primitive => "DSP",
            Self::Api => "API",
            Self::Option => "opt",
            Self::EnumValue => "val",
            Self::ParamVar => "prm",
            Self::LocalVar => "var",
            Self::Function => "fn",
            Self::Keyword => "kw",
            Self::Math => "mth",
        }
    }
}

/// One candidate shown in the autocomplete popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompletionItem {
    pub(crate) label: String,
    pub(crate) insert_text: String,
    /// Optional cursor offset (in chars) from the start of `insert_text` after insertion.
    pub(crate) cursor_offset: Option<usize>,
    pub(crate) detail: String,
    pub(crate) docs: String,
    pub(crate) kind: CompletionKind,
}

/// Static catalog entry for API reference, signature help, and completions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ApiEntry {
    pub(crate) category: &'static str,
    pub(crate) name: &'static str,
    pub(crate) signature: &'static str,
    pub(crate) snippet: &'static str,
    pub(crate) docs: &'static str,
    pub(crate) kind: CompletionKind,
}

/// Context-sensitive completion query result at the current caret position.
#[derive(Debug, Clone)]
pub(crate) struct CompletionResult {
    /// Start char index in the source text that will be replaced on acceptance.
    pub(crate) replace_start: usize,
    /// End char index (typically the current caret char index).
    pub(crate) replace_end: usize,
    /// Optional enclosing function signature & active parameter hint shown above candidates.
    pub(crate) signature_hint: Option<String>,
    /// Ordered, scored completion candidates.
    pub(crate) items: Vec<CompletionItem>,
}

/// Signature / contextual documentation shown in the editor footer for the symbol under the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContextHelp {
    pub(crate) title: String,
    pub(crate) signature: String,
    pub(crate) docs: String,
}

/// Rich hover documentation card shown when pointing at a function, option, enum, or symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HoverInfo {
    pub(crate) title: String,
    pub(crate) category: String,
    pub(crate) signature: String,
    pub(crate) docs: String,
    /// Optional argument / option breakdown `(name, type_hint, doc)`.
    pub(crate) fields: Vec<(&'static str, &'static str, &'static str)>,
}

pub(crate) const GRAPH_PRIMITIVES: &[ApiEntry] = &[
    ApiEntry {
        category: "Routing & Math",
        name: "input",
        signature: "g.input(ch)",
        snippet: "input(ch)",
        docs: "Audio input channel (0 .. ctx.channels - 1).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "add",
        signature: "g.add(a, b, ...)",
        snippet: "add(a, b)",
        docs: "Sum two or more audio nodes, parameters, or numbers.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "sub",
        signature: "g.sub(a, b)",
        snippet: "sub(a, b)",
        docs: "Subtract b from a.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "mul",
        signature: "g.mul(a, b, ...)",
        snippet: "mul(a, b)",
        docs: "Multiply two or more audio nodes, parameters, or numbers.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "div",
        signature: "g.div(a, b)",
        snippet: "div(a, b)",
        docs: "Divide a by b.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "min",
        signature: "g.min(a, b)",
        snippet: "min(a, b)",
        docs: "Sample-wise minimum of a and b.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "max",
        signature: "g.max(a, b)",
        snippet: "max(a, b)",
        docs: "Sample-wise maximum of a and b.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "crossfade",
        signature: "g.crossfade(a, b, t)",
        snippet: "crossfade(dry, wet, mix)",
        docs: "Linear mix between a (t = 0) and b (t = 1).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "gain",
        signature: "g.gain { input = x, db = d }",
        snippet: "gain { input = , db = 0 }",
        docs: "Scales input by d decibels (10^(db/20)).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Routing & Math",
        name: "math",
        signature: "g.math { input = x, fn = \"tanh\" }",
        snippet: "math { input = , fn = \"tanh\" }",
        docs: "Unary math: exp2, log2, sin, cos, tan, tanh, sqrt, abs, recip, neg, floor, round.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Filters",
        name: "biquad",
        signature: "g.biquad { input = x, kind = \"lowpass\", freq = f, q = 0.707 [, gainDb = 0, design = \"rbj\"|\"matched\"] }",
        snippet: "biquad { input = , kind = \"lowpass\", freq = 1000, q = 0.707 }",
        docs: "2nd-order f64 filter: lowpass, highpass, bandpass, notch, allpass, peaking, lowshelf, highshelf (design: rbj | matched).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Filters",
        name: "onepole",
        signature: "g.onepole { input = x, coeff = 0.5 }",
        snippet: "onepole { input = , coeff = 0.5 }",
        docs: "1st-order smoothing/damping lowpass (coeff 0 = pass, approaching 1 = heavy damping).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Filters",
        name: "allpass1",
        signature: "g.allpass1 { input = x, coeff = 0.5 [, ceiling = 16] }",
        snippet: "allpass1 { input = , coeff = 0.5 }",
        docs: "1st-order all-pass phase shifter / diffuser.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Delays & Feedback",
        name: "delay",
        signature: "g.delay { input = x, time = samples, maxTime = max [, interp = \"linear\"] }",
        snippet: "delay { input = , time = , maxTime =  }",
        docs: "Delay line in samples. Returns a handle readable by extra g.tap nodes (interp: linear | none).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Delays & Feedback",
        name: "tap",
        signature: "g.tap { line = delayNode, time = samples [, interp = \"linear\"] }",
        snippet: "tap { line = , time =  }",
        docs: "Additional read head on an existing g.delay line.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Delays & Feedback",
        name: "tapIn",
        signature: "g.tapIn(\"name\", source)",
        snippet: "tapIn(\"fb\", )",
        docs: "Write end of a 1-sample feedback pair (forces block=1). Paired with g.tapOut(\"name\").",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Delays & Feedback",
        name: "tapOut",
        signature: "g.tapOut(\"name\")",
        snippet: "tapOut(\"fb\")",
        docs: "Read end of a 1-sample feedback pair: returns the previous frame's tapIn value.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Modulation & Dynamics",
        name: "lfo",
        signature: "g.lfo { rate = hz [, shape = \"sine\", phase = 0] }",
        snippet: "lfo { rate = 1, shape = \"sine\" }",
        docs: "Low-frequency oscillator in [-1, 1] (shape: \"sine\" | \"triangle\", phase in 0..1 turns).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Modulation & Dynamics",
        name: "envelope",
        signature: "g.envelope { input = x [, attackMs = 5, releaseMs = 80, mode = \"peak\"] }",
        snippet: "envelope { input = , attackMs = 5, releaseMs = 80, mode = \"peak\" }",
        docs: "Amplitude envelope follower (mode: \"peak\" | \"rms\").",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Modulation & Dynamics",
        name: "softclip",
        signature: "g.softclip { input = x, drive = 1 [, knee = 0.8] }",
        snippet: "softclip { input = , drive = 1, knee = 0.8 }",
        docs: "Smooth rational soft-clipper: linear up to knee, asymptoting cleanly toward ±1.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Modulation & Dynamics",
        name: "clip",
        signature: "g.clip { input = x, min = -1, max = 1 }",
        snippet: "clip { input = , min = -1, max = 1 }",
        docs: "Hard clamp between min and max.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Modulation & Dynamics",
        name: "sanitise",
        signature: "g.sanitise(input)",
        snippet: "sanitise()",
        docs: "Replaces NaN, Inf, and subnormal values (< 1e-20) with 0.0.",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Modulation & Dynamics",
        name: "noise",
        signature: "g.noise { [seed = 1] }",
        snippet: "noise { seed = 1 }",
        docs: "Deterministic uniform white noise in [-1, 1].",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Adaptive & Spectral",
        name: "nlms",
        signature: "g.nlms { input = d, ref = x [, rate = 0.1, taps = 32, leak = 0.0005] }",
        snippet: "nlms { input = , ref = , rate = 0.1, taps = 32 }",
        docs: "Adaptive NLMS FIR canceller returning residual d - FIR(x) (taps 1..128, zero latency).",
        kind: CompletionKind::Primitive,
    },
    ApiEntry {
        category: "Adaptive & Spectral",
        name: "spectral",
        signature: "g.spectral { input = a [, ref = b, amount = 1, focus = 0.5], mode = \"side\" [, size = 1024] }",
        snippet: "spectral { input = , ref = , amount = 1, focus = 0.5, mode = \"side\", size = 1024 }",
        docs: "Overlap-add STFT processor (modes: side, center, subtract, vocoder, gate; latency = size samples).",
        kind: CompletionKind::Primitive,
    },
];

pub(crate) const PARAM_METHODS: &[ApiEntry] = &[
    ApiEntry {
        category: "Parameters",
        name: "number",
        signature: "param.number { id, name, min, max, default [, unit, smoothMs, decimals, help, display] }",
        snippet: "number { id = \"p\", name = \"Param\", min = 0, max = 1, default = 0.5 }",
        docs: "Declares a continuous slider parameter. Returns a handle usable directly in g.* calls.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Parameters",
        name: "toggle",
        signature: "param.toggle { id, name, default [, smoothMs, help] }",
        snippet: "toggle { id = \"on\", name = \"Enable\", default = false }",
        docs: "Declares a boolean 0/1 switch parameter (also usable as group enabledBy).",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Parameters",
        name: "choice",
        signature: "param.choice { id, name, options = { { \"Label\", val }, ... }, default [, help] }",
        snippet: "choice { id = \"mode\", name = \"Mode\", options = { { \"A\", 0 }, { \"B\", 1 } }, default = 0 }",
        docs: "Declares a discrete selector parameter emitting the chosen numeric value.",
        kind: CompletionKind::Api,
    },
];

pub(crate) const CTX_FIELDS: &[ApiEntry] = &[
    ApiEntry {
        category: "Context",
        name: "sampleRate",
        signature: "ctx.sampleRate",
        snippet: "sampleRate",
        docs: "Active stream sample rate in Hz (tested at 22050, 44100, 48000, 96000).",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Context",
        name: "channels",
        signature: "ctx.channels",
        snippet: "channels",
        docs: "Active stream channel count (1 for mono, 2 for stereo). Output table keys are 0..channels-1.",
        kind: CompletionKind::Api,
    },
];

pub(crate) const TOP_LEVEL_API: &[ApiEntry] = &[
    ApiEntry {
        category: "Structure & UI",
        name: "plugin",
        signature: "plugin { id = \"...\", name = \"...\", version = \"1.0.0\", author = \"...\", about = \"...\" }",
        snippet: "plugin {\n  id      = \"example.effect\",\n  name    = \"My Effect\",\n  version = \"1.0.0\",\n  author  = \"You\",\n  about   = \"Description.\",\n}",
        docs: "Required plug-in metadata block.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "param",
        signature: "param.number / param.toggle / param.choice",
        snippet: "param.",
        docs: "Namespace for declaring plug-in controls.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "presets",
        signature: "presets { { name = \"...\", values = { id = val, ... } }, ... }",
        snippet: "presets {\n  { name = \"Default\", values = { } },\n}",
        docs: "Declares named factory presets.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "ui",
        signature: "ui { slider(p), fader(p), toggle(p), choice(p), label(\"...\"), row({ ... }), group(\"Name\", { ... }) }",
        snippet: "ui {\n  \n}",
        docs: "Optional custom UI layout ordering and grouping controls.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "slider",
        signature: "slider(param [, { label, help }])",
        snippet: "slider()",
        docs: "Horizontal slider widget for a param.number control.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "fader",
        signature: "fader(param [, { label, help }])",
        snippet: "fader()",
        docs: "Vertical console fader widget for a param.number control (pair with row { ... } for graphic EQ banks).",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "toggle",
        signature: "toggle(param [, { label, help }])",
        snippet: "toggle()",
        docs: "UI widget for a param.toggle control.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "choice",
        signature: "choice(param [, { label, help }])",
        snippet: "choice()",
        docs: "UI widget for a param.choice control.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "label",
        signature: "label(\"Text\")",
        snippet: "label(\"\")",
        docs: "Descriptive static text inside ui { }.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "row",
        signature: "row({ ... } [, { help }])",
        snippet: "row({\n  \n})",
        docs: "Horizontal strip arranging faders, groups, or controls side-by-side.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "group",
        signature: "group(\"Title\", { ... } [, { enabledBy, collapsed, label, help }])",
        snippet: "group(\"Section\", {\n  \n})",
        docs: "Visual group of widgets; optional enabledBy grays children when a toggle is off, collapsed starts folded.",
        kind: CompletionKind::Api,
    },
    ApiEntry {
        category: "Structure & UI",
        name: "build",
        signature: "function build(g, ctx) ... return out end",
        snippet: "function build(g, ctx)\n  local out = {}\n  for ch = 0, ctx.channels - 1 do\n    out[ch] = g.input(ch)\n  end\n  return out\nend",
        docs: "Builds the static DSP graph for ctx.sampleRate and ctx.channels; returns out[0..channels-1].",
        kind: CompletionKind::Api,
    },
];

pub(crate) const LUA_MATH_MEMBERS: &[(&str, &str)] = &[
    ("pi", "3.141592653589793"),
    ("abs", "math.abs(x) — absolute value (build-time)"),
    ("floor", "math.floor(x) — round down (build-time)"),
    ("ceil", "math.ceil(x) — round up (build-time)"),
    ("min", "math.min(a, b, ...) — minimum (build-time)"),
    ("max", "math.max(a, b, ...) — maximum (build-time)"),
    ("sqrt", "math.sqrt(x) — square root (build-time)"),
    ("sin", "math.sin(rad) — sine (build-time)"),
    ("cos", "math.cos(rad) — cosine (build-time)"),
    ("tan", "math.tan(rad) — tangent (build-time)"),
    ("exp", "math.exp(x) — e^x (build-time)"),
    ("log", "math.log(x [, base]) — logarithm (build-time)"),
    ("atan", "math.atan(y [, x]) — arctangent (build-time)"),
    ("fmod", "math.fmod(x, y) — floating remainder"),
    ("huge", "Positive infinity"),
];

pub(crate) const LUA_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

const BIQUAD_KINDS: &[(&str, &str)] = &[
    (
        "lowpass",
        "2nd-order low-pass filter (attenuates above freq)",
    ),
    (
        "highpass",
        "2nd-order high-pass filter (attenuates below freq)",
    ),
    ("bandpass", "2nd-order band-pass filter centered at freq"),
    ("notch", "2nd-order band-reject notch at freq"),
    ("allpass", "2nd-order all-pass phase shift at freq"),
    ("peaking", "Parametric EQ bell (uses gainDb)"),
    ("lowshelf", "Low-frequency shelving EQ (uses gainDb)"),
    ("highshelf", "High-frequency shelving EQ (uses gainDb)"),
];

const BIQUAD_DESIGNS: &[(&str, &str)] = &[
    ("rbj", "Audio EQ Cookbook (Robert Bristow-Johnson) bilinear biquad (default)"),
    (
        "matched",
        "Vicanek Nyquist-matched digital biquad (eliminates high-frequency cramping for peaking/lowpass/highpass)",
    ),
];

const PARAM_TAPERS: &[(&str, &str)] = &[
    (
        "linear",
        "Uniform linear slider travel across [min, max] (default)",
    ),
    (
        "log",
        "Logarithmic slider travel (requires min > 0, ideal for Hz and Q)",
    ),
];

const MATH_FNS: &[(&str, &str)] = &[
    (
        "exp2",
        "2^x (great for semitones/octaves and log frequency sweeps)",
    ),
    ("log2", "log2(x)"),
    ("sin", "sin(x) in radians"),
    ("cos", "cos(x) in radians"),
    ("tan", "tan(x) in radians"),
    ("tanh", "Smooth saturating hyperbolic tangent"),
    ("sqrt", "Square root"),
    ("abs", "Absolute value"),
    ("recip", "Reciprocal 1 / x"),
    ("neg", "Negation -x"),
    ("floor", "Floor (greatest integer <= x)"),
    ("round", "Round to nearest integer"),
];

const PARAM_UNITS: &[(&str, &str)] = &[
    ("db", "Decibels (dB)"),
    ("hz", "Hertz (Hz)"),
    ("khz", "Kilohertz (kHz)"),
    ("ms", "Milliseconds (ms)"),
    ("s", "Seconds (s)"),
    ("pc", "Percent (%) — 0..1 displays as 0..100"),
    ("semitone12TET", "12-TET Semitones (st)"),
    ("coef", "Dimensionless coefficient"),
    ("degree", "Degrees (°)"),
    ("bar", "Musical bars"),
];

const LFO_SHAPES: &[(&str, &str)] = &[
    ("sine", "Smooth sinusoidal LFO in [-1, 1]"),
    ("triangle", "Linear triangle LFO in [-1, 1]"),
];

const SPECTRAL_MODES: &[(&str, &str)] = &[
    (
        "side",
        "Remove coherent center shared by input and ref (surgical karaoke)",
    ),
    (
        "center",
        "Isolate coherent center shared by input and ref (vocal isolator)",
    ),
    (
        "subtract",
        "Spectral magnitude subtraction of ref from input",
    ),
    (
        "vocoder",
        "Imprint ref's smoothed spectral envelope onto input carrier",
    ),
    (
        "gate",
        "Per-bin spectral noise gate driven by focus threshold",
    ),
];

const INTERP_MODES: &[(&str, &str)] = &[
    (
        "linear",
        "Fractional linear interpolation (smooth modulated delays)",
    ),
    (
        "none",
        "Nearest integer delay (zero blur for fixed reverb combs)",
    ),
];

const ENVELOPE_MODES: &[(&str, &str)] = &[
    ("peak", "Absolute peak follower"),
    ("rms", "Root-mean-square loudness follower"),
];

/// Extracted local symbols from the currently open Lua script.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScriptSymbols {
    pub(crate) params: Vec<String>,
    pub(crate) locals: Vec<String>,
    pub(crate) functions: Vec<String>,
    pub(crate) tap_names: Vec<String>,
}

/// Fast single-pass heuristic parser extracting local variables, parameters, functions, and tap names.
pub(crate) fn extract_script_symbols(source: &str) -> ScriptSymbols {
    let mut out = ScriptSymbols::default();
    let mut seen_params = HashSet::new();
    let mut seen_locals = HashSet::new();
    let mut seen_fns = HashSet::new();
    let mut seen_taps = HashSet::new();

    for line in source.lines() {
        let code = strip_line_comment(line).trim();
        if code.is_empty() {
            continue;
        }
        extract_line_decls(
            code,
            &mut out,
            &mut seen_params,
            &mut seen_locals,
            &mut seen_fns,
        );
        extract_tap_names(code, &mut out.tap_names, &mut seen_taps);
    }
    out
}

fn extract_line_decls(
    code: &str,
    out: &mut ScriptSymbols,
    seen_params: &mut HashSet<String>,
    seen_locals: &mut HashSet<String>,
    seen_fns: &mut HashSet<String>,
) {
    if let Some(rest) = code.strip_prefix("local function ") {
        if let Some((name, params)) = parse_fn_header(rest) {
            push_unique(&mut out.functions, seen_fns, name);
            for p in params {
                push_unique(&mut out.locals, seen_locals, p);
            }
        }
        return;
    }
    if let Some(rest) = code.strip_prefix("function ") {
        if let Some((name, params)) = parse_fn_header(rest) {
            if name != "build" {
                push_unique(&mut out.functions, seen_fns, name);
            }
            for p in params {
                push_unique(&mut out.locals, seen_locals, p);
            }
        }
        return;
    }
    if let Some(rest) = code.strip_prefix("local ") {
        let (lhs, rhs) = rest.split_once('=').unwrap_or((rest, ""));
        let is_param = rhs.trim_start().starts_with("param.");
        for part in lhs.split(',') {
            let ident = part.trim();
            if is_valid_ident(ident) {
                if is_param {
                    push_unique(&mut out.params, seen_params, ident.to_string());
                } else {
                    push_unique(&mut out.locals, seen_locals, ident.to_string());
                }
            }
        }
        return;
    }
    if let Some(rest) = code.strip_prefix("for ") {
        let lhs = rest
            .split_once('=')
            .or_else(|| rest.split_once(" in "))
            .map_or("", |(l, _)| l);
        for part in lhs.split(',') {
            let ident = part.trim();
            if is_valid_ident(ident) {
                push_unique(&mut out.locals, seen_locals, ident.to_string());
            }
        }
    }
}

fn extract_tap_names(code: &str, tap_names: &mut Vec<String>, seen: &mut HashSet<String>) {
    for needle in ["tapIn(\"", "tapOut(\"", "tapIn('", "tapOut('"] {
        let mut rest = code;
        while let Some(pos) = rest.find(needle) {
            let after = &rest[pos + needle.len()..];
            let quote = needle.as_bytes()[needle.len() - 1] as char;
            if let Some(end) = after.find(quote) {
                let name = &after[..end];
                if !name.is_empty() && name.len() <= 32 {
                    push_unique(tap_names, seen, name.to_string());
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
}

fn parse_fn_header(rest: &str) -> Option<(String, Vec<String>)> {
    let open = rest.find('(')?;
    let name = rest[..open].trim();
    if !is_valid_ident(name) {
        return None;
    }
    let after = &rest[open + 1..];
    let close = after.find(')')?;
    let args = after[..close]
        .split(',')
        .map(str::trim)
        .filter(|s| is_valid_ident(s))
        .map(ToString::to_string)
        .collect();
    Some((name.to_string(), args))
}

fn push_unique(list: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if seen.insert(value.clone()) {
        list.push(value);
    }
}

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_quote = Some(b);
        } else if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !LUA_KEYWORDS.contains(&s)
}

/// Computes context-aware autocomplete candidates at `caret_char_idx`.
/// When `explicit` is `false` (typing), triggers immediately after `.` or `"` enum keys,
/// or after 1–2 characters of an identifier.
pub(crate) fn compute_completions(
    source: &str,
    caret_char_idx: usize,
    explicit: bool,
) -> Option<CompletionResult> {
    let byte_idx = char_to_byte_idx(source, caret_char_idx);
    let prefix_src = &source[..byte_idx];

    // Do not auto-pop inside a line comment.
    let current_line = prefix_src.rsplit('\n').next().unwrap_or("");
    if is_inside_line_comment(current_line) {
        return None;
    }

    // 1. Enum string value completion, e.g. `kind = "lo|` or `unit = "|` or `fn = "|`
    if let Some(res) = try_string_enum_completions(prefix_src, caret_char_idx, explicit) {
        return Some(res);
    }

    // Extract current identifier prefix right before the caret.
    let word_chars = current_line
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .count();
    let replace_start = caret_char_idx.saturating_sub(word_chars);
    let word_byte_start = char_to_byte_idx(source, replace_start);
    let typed = &source[word_byte_start..byte_idx];
    let before_word = &source[..word_byte_start];

    // 2. Member completion after `g.`, `param.`, `ctx.`, `math.`
    if let Some(before_dot) = before_word.strip_suffix('.') {
        let owner = trailing_ident(before_dot);
        let items = member_completions(owner, typed);
        if !items.is_empty() {
            return Some(CompletionResult {
                replace_start,
                replace_end: caret_char_idx,
                signature_hint: None,
                items,
            });
        }
        return None;
    }

    // 3. Table option key / value completion inside `g.<prim> { ... }`, `param.<kind> { ... }`, `plugin { ... }`
    let enclosing_table = find_enclosing_table_call_with_brace(prefix_src);
    let enclosing_paren = find_enclosing_paren_call_before(prefix_src);
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    let in_key_position = enclosing_table.is_some() && is_option_key_position(before_word);
    let after_table_eq = enclosing_table.is_some() && is_option_value_position(before_word);
    let in_paren_arg_pos = enclosing_paren.is_some() && is_paren_arg_position(before_word);

    let signature_hint = build_completion_signature_hint(
        enclosing_table.as_ref().map(|(c, _)| c.as_str()),
        enclosing_paren.as_ref(),
    );

    if in_key_position {
        if let Some((call, open_brace)) = &enclosing_table {
            if call == "ui" {
                collect_ui_widget_completions(typed, &mut items, &mut seen);
            } else {
                let used = find_used_table_keys(prefix_src, *open_brace);
                for (opt, detail, docs) in options_for_call(call) {
                    if !used.contains(*opt)
                        && matches_prefix(opt, typed)
                        && seen.insert(opt.to_string())
                    {
                        items.push(CompletionItem {
                            label: opt.to_string(),
                            insert_text: format!("{opt} = "),
                            cursor_offset: None,
                            detail: detail.to_string(),
                            docs: docs.to_string(),
                            kind: CompletionKind::Option,
                        });
                    }
                }
            }
        }
    } else if after_table_eq {
        if let Some((call, _)) = &enclosing_table {
            collect_table_value_completions(
                source,
                call,
                before_word,
                typed,
                &mut items,
                &mut seen,
            );
        }
    } else if let Some((call, arg_idx)) = &enclosing_paren {
        if in_paren_arg_pos || explicit {
            collect_positional_arg_completions(
                source, call, *arg_idx, typed, &mut items, &mut seen,
            );
        }
    }

    // Trigger immediately on `{`, `,`, `(` or `=` inside calls (even with 0 chars typed),
    // or on explicit Ctrl+Space / Alt+Space; otherwise require >= 2 chars while typing freely.
    let instant_arg_trigger = (in_key_position && !items.is_empty())
        || (after_table_eq && !items.is_empty())
        || (in_paren_arg_pos && (!items.is_empty() || typed.is_empty()));
    if !explicit && !instant_arg_trigger && typed.len() < 2 {
        return None;
    }

    if !in_key_position || !typed.is_empty() || items.is_empty() {
        collect_general_completions(source, typed, &mut items, &mut seen);
    }
    if items.is_empty() {
        return None;
    }

    rank_completions(&mut items, typed);
    items.truncate(14);

    Some(CompletionResult {
        replace_start,
        replace_end: caret_char_idx,
        signature_hint,
        items,
    })
}

fn collect_general_completions(
    source: &str,
    typed: &str,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    let symbols = extract_script_symbols(source);
    for p in &symbols.params {
        if p != typed && matches_prefix(p, typed) && seen.insert(p.clone()) {
            items.push(CompletionItem {
                label: p.clone(),
                insert_text: p.clone(),
                cursor_offset: None,
                detail: "parameter".to_string(),
                docs: format!("Declared plug-in parameter `{p}`."),
                kind: CompletionKind::ParamVar,
            });
        }
    }
    for v in &symbols.locals {
        if v != typed && matches_prefix(v, typed) && seen.insert(v.clone()) {
            items.push(CompletionItem {
                label: v.clone(),
                insert_text: v.clone(),
                cursor_offset: None,
                detail: "local".to_string(),
                docs: format!("Local variable `{v}` in this script."),
                kind: CompletionKind::LocalVar,
            });
        }
    }
    for f in &symbols.functions {
        if f != typed && matches_prefix(f, typed) && seen.insert(f.clone()) {
            items.push(CompletionItem {
                label: format!("{f}()"),
                insert_text: format!("{f}()"),
                cursor_offset: Some(f.len() + 1),
                detail: "function".to_string(),
                docs: format!("Helper function `{f}` defined in this script."),
                kind: CompletionKind::Function,
            });
        }
    }

    for entry in TOP_LEVEL_API {
        if matches_prefix(entry.name, typed) && seen.insert(entry.name.to_string()) {
            items.push(api_to_completion(entry));
        }
    }
    for (name, detail, docs) in [
        (
            "g",
            "graph builder",
            "DSP graph builder passed to build(g, ctx). Type g. for primitives.",
        ),
        (
            "ctx",
            "build context",
            "Format context: ctx.sampleRate and ctx.channels.",
        ),
        (
            "math",
            "Lua math lib",
            "Standard Lua math library (build-time math).",
        ),
    ] {
        if matches_prefix(name, typed) && seen.insert(name.to_string()) {
            items.push(CompletionItem {
                label: name.to_string(),
                insert_text: name.to_string(),
                cursor_offset: None,
                detail: detail.to_string(),
                docs: docs.to_string(),
                kind: CompletionKind::Api,
            });
        }
    }
    for &kw in LUA_KEYWORDS {
        if matches_prefix(kw, typed) && seen.insert(kw.to_string()) {
            items.push(CompletionItem {
                label: kw.to_string(),
                insert_text: kw.to_string(),
                cursor_offset: None,
                detail: "keyword".to_string(),
                docs: "Lua 5.4 keyword.".to_string(),
                kind: CompletionKind::Keyword,
            });
        }
    }
}

fn rank_completions(items: &mut [CompletionItem], typed: &str) {
    let typed_lower = typed.to_ascii_lowercase();
    items.sort_by_key(|item| {
        let label_lower = item.label.to_ascii_lowercase();
        let exact_prefix = !label_lower.starts_with(&typed_lower);
        let priority = match item.kind {
            CompletionKind::Option => 0,
            CompletionKind::ParamVar => 1,
            CompletionKind::LocalVar => 2,
            CompletionKind::Function => 3,
            CompletionKind::Primitive | CompletionKind::Api => 4,
            CompletionKind::EnumValue => 5,
            CompletionKind::Math => 6,
            CompletionKind::Keyword => 7,
        };
        (exact_prefix, priority)
    });
}

/// Computes live signature / API help for the symbol or table call around `caret_char_idx`.
pub(crate) fn context_help_at_cursor(source: &str, caret_char_idx: usize) -> Option<ContextHelp> {
    let byte_idx = char_to_byte_idx(source, caret_char_idx);
    let prefix = &source[..byte_idx];

    // 1. Check word directly under cursor (including `g.biquad`, `param.number`, `ctx.sampleRate`).
    if let Some(qualified) = qualified_ident_at(source, byte_idx) {
        if let Some(help) = lookup_help(&qualified) {
            return Some(help);
        }
    }

    // 2. Fall back to enclosing table call `{ ... }` or positional call `( ... )`.
    if let Some(call) = find_enclosing_call(prefix) {
        if let Some(help) = lookup_help(&call) {
            return Some(help);
        }
    }
    if let Some((call, _)) = find_enclosing_paren_call_before(prefix) {
        if let Some(help) = lookup_help(&call) {
            return Some(help);
        }
    }
    None
}

/// Computes a rich API hover card for the function, option key, enum string, or symbol under `char_idx`.
pub(crate) fn hover_help_at_char(source: &str, char_idx: usize) -> Option<HoverInfo> {
    let byte_idx = char_to_byte_idx(source, char_idx);
    let bytes = source.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let probe = byte_idx.min(bytes.len().saturating_sub(1));
    let line_start = source[..probe].rfind('\n').map_or(0, |i| i + 1);
    if is_inside_line_comment(&source[line_start..probe]) {
        return None;
    }

    // 1. Hovering inside a quoted enum literal like `kind = "lowshelf"` or `fn = "tanh"`.
    if let Some(enum_hover) = hover_enum_literal_at(source, probe) {
        return Some(enum_hover);
    }

    // Only trigger symbol hover when pointer is actually over an identifier/dotted token.
    let on_ident = is_ident_or_dot(bytes[probe])
        || (probe > 0 && byte_idx == bytes.len() && is_ident_or_dot(bytes[probe - 1]));
    if !on_ident {
        return None;
    }

    let qualified = qualified_ident_at(source, probe)?;
    if let Some(info) = lookup_hover_info(&qualified) {
        return Some(info);
    }

    // 2. Hovering an option key (e.g. `freq`, `q`, `gainDb`, `smoothMs`) inside an enclosing call.
    if let Some(call) = find_enclosing_call(&source[..probe]) {
        if let Some((opt, detail, doc)) = options_for_call(&call)
            .iter()
            .find(|(opt, _, _)| *opt == qualified)
        {
            let parent_sig = lookup_help(&call).map_or_else(|| call.clone(), |h| h.signature);
            return Some(HoverInfo {
                title: (*opt).to_string(),
                category: format!("option · {call}"),
                signature: format!("{opt}: {detail}  —  in {parent_sig}"),
                docs: (*doc).to_string(),
                fields: Vec::new(),
            });
        }
    }

    // 3. Hovering a script-defined parameter or helper function.
    let symbols = extract_script_symbols(source);
    if symbols.params.iter().any(|p| p == &qualified) {
        return Some(HoverInfo {
            title: qualified.clone(),
            category: "plug-in parameter".to_string(),
            signature: format!("local {qualified} = param.* {{ ... }}"),
            docs: "Parameter handle declared in this script; evaluates as a smoothed control signal inside build(g, ctx).".to_string(),
            fields: Vec::new(),
        });
    }
    if symbols.functions.iter().any(|f| f == &qualified) {
        return Some(HoverInfo {
            title: format!("{qualified}()"),
            category: "local function".to_string(),
            signature: format!("function {qualified}(...)"),
            docs: "Helper function defined in this script.".to_string(),
            fields: Vec::new(),
        });
    }

    None
}

fn is_ident_or_dot(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.'
}

fn hover_enum_literal_at(source: &str, byte_idx: usize) -> Option<HoverInfo> {
    let line_start = source[..byte_idx].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[byte_idx..]
        .find('\n')
        .map_or(source.len(), |off| byte_idx + off);
    let line = &source[line_start..line_end];
    let rel = byte_idx.saturating_sub(line_start);
    let bytes = line.as_bytes();

    // Find enclosing `"..."` or `'...'` on this line.
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != q {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                i += 1;
            }
            let end = i;
            if rel >= start && rel <= end {
                let val = &line[start..end];
                let before = line[..start - 1].trim_end();
                let key = before
                    .strip_suffix('=')
                    .map(|s| trailing_ident(s.trim_end()))?;
                let list: &[(&str, &str)] = match key {
                    "kind" => {
                        let call = find_enclosing_call(&source[..line_start + start]);
                        if call.as_deref() == Some("g.envelope") {
                            ENVELOPE_MODES
                        } else {
                            BIQUAD_KINDS
                        }
                    }
                    "fn" => MATH_FNS,
                    "unit" => PARAM_UNITS,
                    "shape" => LFO_SHAPES,
                    "interp" => INTERP_MODES,
                    "mode" => SPECTRAL_MODES,
                    _ => return None,
                };
                if let Some((name, doc)) = list.iter().find(|(k, _)| *k == val) {
                    return Some(HoverInfo {
                        title: format!("\"{name}\""),
                        category: format!("enum · {key}"),
                        signature: format!("{key} = \"{name}\""),
                        docs: (*doc).to_string(),
                        fields: Vec::new(),
                    });
                }
                return None;
            }
        }
        i += 1;
    }
    None
}

fn lookup_hover_info(name: &str) -> Option<HoverInfo> {
    if let Some(prim) = name.strip_prefix("g.") {
        if let Some(e) = GRAPH_PRIMITIVES.iter().find(|e| e.name == prim) {
            return Some(HoverInfo {
                title: format!("g.{}", e.name),
                category: e.category.to_string(),
                signature: e.signature.to_string(),
                docs: e.docs.to_string(),
                fields: options_for_call(name).to_vec(),
            });
        }
    }
    if let Some(m) = name.strip_prefix("param.") {
        if let Some(e) = PARAM_METHODS.iter().find(|e| e.name == m) {
            return Some(HoverInfo {
                title: format!("param.{}", e.name),
                category: e.category.to_string(),
                signature: e.signature.to_string(),
                docs: e.docs.to_string(),
                fields: options_for_call(name).to_vec(),
            });
        }
    }
    if let Some(f) = name.strip_prefix("ctx.") {
        if let Some(e) = CTX_FIELDS.iter().find(|e| e.name == f) {
            return Some(HoverInfo {
                title: format!("ctx.{}", e.name),
                category: e.category.to_string(),
                signature: e.signature.to_string(),
                docs: e.docs.to_string(),
                fields: Vec::new(),
            });
        }
    }
    if let Some(m) = name.strip_prefix("math.") {
        if let Some((k, doc)) = LUA_MATH_MEMBERS.iter().find(|(k, _)| *k == m) {
            return Some(HoverInfo {
                title: format!("math.{k}"),
                category: "Lua math".to_string(),
                signature: format!("math.{k}"),
                docs: (*doc).to_string(),
                fields: Vec::new(),
            });
        }
    }
    if let Some(e) = TOP_LEVEL_API.iter().find(|e| e.name == name) {
        return Some(HoverInfo {
            title: e.name.to_string(),
            category: e.category.to_string(),
            signature: e.signature.to_string(),
            docs: e.docs.to_string(),
            fields: options_for_call(name).to_vec(),
        });
    }
    None
}

fn lookup_help(name: &str) -> Option<ContextHelp> {
    if let Some(prim) = name.strip_prefix("g.") {
        if let Some(e) = GRAPH_PRIMITIVES.iter().find(|e| e.name == prim) {
            return Some(entry_help(e));
        }
    }
    if let Some(m) = name.strip_prefix("param.") {
        if let Some(e) = PARAM_METHODS.iter().find(|e| e.name == m) {
            return Some(entry_help(e));
        }
    }
    if let Some(f) = name.strip_prefix("ctx.") {
        if let Some(e) = CTX_FIELDS.iter().find(|e| e.name == f) {
            return Some(entry_help(e));
        }
    }
    if let Some(m) = name.strip_prefix("math.") {
        if let Some((k, doc)) = LUA_MATH_MEMBERS.iter().find(|(k, _)| *k == m) {
            return Some(ContextHelp {
                title: format!("math.{k}"),
                signature: format!("math.{k}"),
                docs: (*doc).to_string(),
            });
        }
    }
    TOP_LEVEL_API
        .iter()
        .find(|e| e.name == name)
        .map(entry_help)
}

fn entry_help(e: &ApiEntry) -> ContextHelp {
    ContextHelp {
        title: e.name.to_string(),
        signature: e.signature.to_string(),
        docs: e.docs.to_string(),
    }
}

fn member_completions(owner: &str, typed: &str) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    match owner {
        "g" => {
            for e in GRAPH_PRIMITIVES {
                if matches_prefix(e.name, typed) {
                    items.push(api_to_completion(e));
                }
            }
        }
        "param" => {
            for e in PARAM_METHODS {
                if matches_prefix(e.name, typed) {
                    items.push(api_to_completion(e));
                }
            }
        }
        "ctx" => {
            for e in CTX_FIELDS {
                if matches_prefix(e.name, typed) {
                    items.push(api_to_completion(e));
                }
            }
        }
        "math" => {
            for &(name, doc) in LUA_MATH_MEMBERS {
                if matches_prefix(name, typed) {
                    let is_const = matches!(name, "pi" | "huge");
                    let insert = if is_const {
                        name.to_string()
                    } else {
                        format!("{name}()")
                    };
                    let cursor_offset = (!is_const).then_some(name.len() + 1);
                    items.push(CompletionItem {
                        label: name.to_string(),
                        insert_text: insert,
                        cursor_offset,
                        detail: "math".to_string(),
                        docs: doc.to_string(),
                        kind: CompletionKind::Math,
                    });
                }
            }
        }
        _ => {}
    }
    items
}

fn api_to_completion(entry: &ApiEntry) -> CompletionItem {
    let cursor_offset = entry
        .snippet
        .find("= ,")
        .map(|i| i + 2)
        .or_else(|| entry.snippet.find("()").map(|i| i + 1))
        .or_else(|| entry.snippet.find("\"\"").map(|i| i + 1));
    CompletionItem {
        label: entry.name.to_string(),
        insert_text: entry.snippet.to_string(),
        cursor_offset,
        detail: entry.signature.to_string(),
        docs: entry.docs.to_string(),
        kind: entry.kind,
    }
}

fn try_string_enum_completions(
    prefix_src: &str,
    caret_char_idx: usize,
    explicit: bool,
) -> Option<CompletionResult> {
    let line = prefix_src.rsplit('\n').next().unwrap_or("");
    let quote_pos = line.rfind(['"', '\''])?;
    // Ensure quotes before `quote_pos` are balanced (meaning we are currently INSIDE an open string).
    let quote_char = line.as_bytes()[quote_pos] as char;
    let count_before = line[..quote_pos]
        .chars()
        .filter(|&c| c == quote_char)
        .count();
    if count_before % 2 == 1 {
        return None;
    }

    let typed = &line[quote_pos + 1..];
    if typed.contains(' ') {
        return None;
    }
    let before_quote = line[..quote_pos].trim_end();
    let enum_list: &[(&str, &str)] = if let Some(before_eq) = before_quote.strip_suffix('=') {
        match trailing_ident(before_eq.trim_end()) {
            "kind" => BIQUAD_KINDS,
            "fn" => MATH_FNS,
            "unit" => PARAM_UNITS,
            "shape" => LFO_SHAPES,
            "interp" => INTERP_MODES,
            "mode" => SPECTRAL_MODES,
            _ => return None,
        }
    } else if before_quote.ends_with("tapIn(") || before_quote.ends_with("tapOut(") {
        // Complete existing tap names inside tapIn("...") / tapOut("...")
        let symbols = extract_script_symbols(prefix_src);
        let items: Vec<CompletionItem> = symbols
            .tap_names
            .into_iter()
            .filter(|t| matches_prefix(t, typed))
            .map(|t| CompletionItem {
                label: t.clone(),
                insert_text: t,
                cursor_offset: None,
                detail: "feedback tap".to_string(),
                docs: "Existing 1-sample feedback tap pair name.".to_string(),
                kind: CompletionKind::EnumValue,
            })
            .collect();
        if items.is_empty() || (!explicit && items.len() == 1 && items[0].label == typed) {
            return None;
        }
        let replace_start = caret_char_idx.saturating_sub(typed.chars().count());
        return Some(CompletionResult {
            replace_start,
            replace_end: caret_char_idx,
            signature_hint: None,
            items,
        });
    } else {
        return None;
    };

    let items: Vec<CompletionItem> = enum_list
        .iter()
        .filter(|(val, _)| matches_prefix(val, typed))
        .map(|(val, doc)| CompletionItem {
            label: (*val).to_string(),
            insert_text: (*val).to_string(),
            cursor_offset: None,
            detail: "enum".to_string(),
            docs: (*doc).to_string(),
            kind: CompletionKind::EnumValue,
        })
        .collect();
    if items.is_empty() || (!explicit && items.len() == 1 && items[0].label == typed) {
        return None;
    }
    let replace_start = caret_char_idx.saturating_sub(typed.chars().count());
    Some(CompletionResult {
        replace_start,
        replace_end: caret_char_idx,
        signature_hint: None,
        items,
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "static option catalog covering every rackkit Lua API call"
)]
fn options_for_call(call: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match call {
        "g.biquad" => &[
            ("input", "node", "Input audio node."),
            ("kind", "\"lowpass\"|...", "Filter type: lowpass, highpass, bandpass, notch, allpass, peaking, lowshelf, highshelf."),
            ("freq", "Hz (node|num)", "Corner or center frequency in Hz."),
            ("q", "node|num", "Quality factor Q (e.g. 0.707 for Butterworth)."),
            ("gainDb", "dB (optional)", "Shelf or peaking boost/cut in dB."),
            (
                "design",
                "\"rbj\"|\"matched\" (opt)",
                "Filter design: rbj (default) or Vicanek Nyquist-matched.",
            ),
        ],
        "g.gain" => &[
            ("input", "node", "Input audio node."),
            ("db", "node|num", "Gain in decibels."),
        ],
        "g.math" => &[
            ("input", "node", "Input audio/control node."),
            ("fn", "\"tanh\"|...", "Unary math op: exp2, log2, sin, cos, tan, tanh, sqrt, abs, recip, neg, floor, round."),
        ],
        "g.onepole" => &[
            ("input", "node", "Input audio node."),
            ("coeff", "0..1", "Feedback/damping coefficient (0 = transparent)."),
        ],
        "g.allpass1" => &[
            ("input", "node", "Input audio node."),
            ("coeff", "-1..1", "All-pass coefficient."),
            ("ceiling", "num (opt)", "Internal safety ceiling (default 16)."),
        ],
        "g.delay" => &[
            ("input", "node", "Audio written into the delay line."),
            ("time", "samples", "Read delay time in samples (1 .. maxTime)."),
            ("maxTime", "samples (const)", "Fixed maximum buffer length in samples at build time."),
            ("interp", "\"linear\"|\"none\"", "Interpolation mode (default \"linear\")."),
        ],
        "g.tap" => &[
            ("line", "delay handle", "Handle returned by g.delay."),
            ("time", "samples", "Tap delay time in samples."),
            ("interp", "\"linear\"|\"none\"", "Interpolation mode (default \"linear\")."),
        ],
        "g.lfo" => &[
            ("rate", "Hz", "Oscillator frequency in Hz."),
            ("shape", "\"sine\"|\"triangle\"", "Waveform shape (default \"sine\")."),
            ("phase", "0..1 (opt)", "Initial/modulated phase offset in turns."),
        ],
        "g.envelope" => &[
            ("input", "node", "Signal whose amplitude to track."),
            ("attack", "ms (const)", "Attack time constant in milliseconds."),
            ("release", "ms (const)", "Release time constant in milliseconds."),
            ("kind", "\"peak\"|\"rms\"", "Detector mode (default \"peak\")."),
        ],
        "g.softclip" => &[
            ("input", "node", "Input audio node."),
            ("drive", "node|num", "Pre-clipping drive multiplier."),
            ("knee", "0..1 (const)", "Linear threshold before smooth bending (default 0.8)."),
        ],
        "g.clip" => &[
            ("input", "node", "Input audio node."),
            ("min", "node|num", "Lower clamp bound."),
            ("max", "node|num", "Upper clamp bound."),
        ],
        "g.noise" => &[("seed", "int (const)", "Deterministic PRNG seed.")],
        "g.nlms" => &[
            ("input", "node", "Primary / target signal d[n]."),
            ("ref", "node", "Reference signal x[n] to adaptively cancel."),
            ("rate", "0..1.5 (opt)", "Adaptation step size mu (default 0.1)."),
            ("taps", "1..128 (const)", "Adaptive FIR filter length in samples (default 32)."),
            ("leak", "0..0.1 (const)", "Weight leakage per sample for stability (default 0.0005)."),
        ],
        "g.spectral" => &[
            ("input", "node", "Primary input audio signal."),
            ("ref", "node (opt)", "Secondary / reference audio signal (e.g. opposite channel)."),
            ("amount", "0..1 (opt)", "Effect strength (0 = exact delayed passthrough, default 1)."),
            ("focus", "0..1 (opt)", "Selectivity, sharpness, or gate threshold (default 0.5)."),
            ("mode", "\"side\"|\"center\"|...", "STFT processing mode."),
            ("size", "256..2048 (const)", "FFT frame size & exact latency in samples (default 1024)."),
        ],
        "param.number" => &[
            ("id", "string", "Stable parameter identifier."),
            ("name", "string", "Display label."),
            ("min", "number", "Minimum value."),
            ("max", "number", "Maximum value."),
            ("default", "number", "Initial default value."),
            ("unit", "\"db\"|\"hz\"|...", "Display unit symbol."),
            ("taper", "\"linear\"|\"log\"", "Slider taper (\"log\" requires min > 0)."),
            ("smooth", "ms", "Smoothing time (default 20 ms; 0 jumps)."),
            ("decimals", "int", "Fixed decimal places shown."),
            ("help", "string", "Hover tooltip text."),
            ("display", "table", "{ scale = 100, zero = \"OFF\" }."),
        ],
        "param.toggle" => &[
            ("id", "string", "Stable parameter identifier."),
            ("name", "string", "Display label."),
            ("default", "bool", "Initial state (true or false)."),
            ("smoothMs", "ms", "Smoothing time (0 for instant switch)."),
            ("help", "string", "Hover tooltip text."),
        ],
        "param.choice" => &[
            ("id", "string", "Stable parameter identifier."),
            ("name", "string", "Display label."),
            ("options", "table", "List of { \"Name\", value } pairs."),
            ("default", "number", "Initial chosen value."),
            ("help", "string", "Hover tooltip text."),
        ],
        "plugin" => &[
            ("id", "string", "Unique dotted plug-in ID."),
            ("name", "string", "Display name in the rack."),
            ("version", "string", "Version string (e.g. \"1.0.0\")."),
            ("author", "string", "Author name."),
            ("about", "string", "Short description."),
            ("api", "int", "API schema version (1)."),
        ],
        "slider" | "fader" | "toggle" | "choice" => &[
            ("label", "string", "Override the parameter's display label in this widget."),
            ("help", "string", "Override hover tooltip text for this widget."),
        ],
        "row" => &[("help", "string", "Hover tooltip text for the row.")],
        "group" => &[
            (
                "enabledBy",
                "toggle param",
                "Toggle parameter in the group header; grays the group when off.",
            ),
            ("collapsed", "bool", "Start the group folded when true."),
            ("label", "string", "Override the group heading."),
            ("help", "string", "Hover tooltip text for the group."),
        ],
        _ => &[],
    }
}

/// Finds the nearest unclosed `{` call before the cursor (e.g. `g.biquad`, `param.number`, `plugin`,
/// or an options table passed to `slider(p, { ... })` / `group("...", { ... }, { ... })`).
fn find_enclosing_call(prefix: &str) -> Option<String> {
    find_enclosing_table_call_with_brace(prefix).map(|(call, _)| call)
}

fn find_enclosing_table_call_with_brace(prefix: &str) -> Option<(String, usize)> {
    let bytes = prefix.as_bytes();
    let mut depth = 0i32;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b'}' => depth += 1,
            b'{' => {
                if depth == 0 {
                    let before = prefix[..i].trim_end();
                    let name = trailing_qualified_ident(before);
                    if !name.is_empty() {
                        return Some((name.to_string(), i));
                    }
                    if before.ends_with(',') {
                        if let Some((paren_call, arg_idx)) =
                            find_enclosing_paren_call_before(before)
                        {
                            match (paren_call.as_str(), arg_idx) {
                                ("slider" | "fader" | "toggle" | "choice", 1) => {
                                    return Some((paren_call, i));
                                }
                                ("row", 1) => return Some((paren_call, i)),
                                ("row", 0) => return Some(("ui".to_string(), i)),
                                ("group", 2) => return Some((paren_call, i)),
                                ("group", 1) => return Some(("ui".to_string(), i)),
                                _ => {}
                            }
                        }
                    }
                    return None;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// Finds the nearest unclosed `(` call before the cursor and the 0-based active argument index.
fn find_enclosing_paren_call_before(prefix: &str) -> Option<(String, usize)> {
    let bytes = prefix.as_bytes();
    let mut depth = 0i32;
    let mut commas = 0usize;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' | b'}' | b']' => depth += 1,
            b'{' | b'[' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            b',' if depth == 0 => commas += 1,
            b'(' => {
                if depth == 0 {
                    let before = prefix[..i].trim_end();
                    let name = trailing_qualified_ident(before);
                    if !name.is_empty() {
                        return Some((name.to_string(), commas));
                    }
                    return None;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn find_used_table_keys(prefix: &str, open_brace: usize) -> HashSet<String> {
    let mut used = HashSet::new();
    let body = &prefix[open_brace + 1..];
    for seg in body.split(',') {
        let trimmed = seg.trim();
        if let Some(eq) = trimmed.find('=') {
            let key = trimmed[..eq].trim();
            if is_valid_ident(key) {
                used.insert(key.to_string());
            }
        }
    }
    used
}

fn is_option_key_position(before_word: &str) -> bool {
    let trimmed = before_word.trim_end();
    matches!(trimmed.as_bytes().last(), Some(b'{' | b','))
}

fn is_option_value_position(before_word: &str) -> bool {
    let trimmed = before_word.trim_end();
    trimmed.ends_with('=') && !trimmed.ends_with("==") && !trimmed.ends_with("~=")
}

fn is_paren_arg_position(before_word: &str) -> bool {
    let trimmed = before_word.trim_end();
    matches!(trimmed.as_bytes().last(), Some(b'(' | b','))
}

fn build_completion_signature_hint(
    table_call: Option<&str>,
    paren_call: Option<&(String, usize)>,
) -> Option<String> {
    if let Some((call, arg_idx)) = paren_call {
        let help = lookup_help(call)?;
        let arg_name = positional_arg_label(call, *arg_idx);
        return Some(match arg_name {
            Some(a) => format!("{}  ·  arg {}: {a}", help.signature, arg_idx + 1),
            None => help.signature,
        });
    }
    if let Some(call) = table_call {
        return lookup_help(call).map(|h| h.signature);
    }
    None
}

fn positional_arg_label(call: &str, arg_idx: usize) -> Option<&'static str> {
    let names: &[&str] = match call {
        "g.input" => &["ch (0 = L, 1 = R)"],
        "g.add" | "g.sub" | "g.mul" | "g.div" | "g.min" | "g.max" => &["a", "b"],
        "g.pow" => &["base", "exp"],
        "g.crossfade" => &["a (dry)", "b (wet)", "mix (0..1)"],
        "g.sanitise" => &["input"],
        "g.tapOut" => &["name (string)"],
        "g.tapIn" => &["name (string)", "signal"],
        "slider" | "fader" | "toggle" | "choice" => &["param handle", "opts { label, help }"],
        "label" => &["text (string)"],
        "row" => &["children { ... }", "opts { help }"],
        "group" => &[
            "title (string)",
            "children { ... }",
            "opts { enabledBy, collapsed, label, help }",
        ],
        _ => return None,
    };
    names.get(arg_idx).copied()
}

fn collect_ui_widget_completions(
    typed: &str,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    for entry in TOP_LEVEL_API {
        if matches!(
            entry.name,
            "group" | "row" | "slider" | "fader" | "toggle" | "choice" | "label"
        ) && matches_prefix(entry.name, typed)
            && seen.insert(entry.name.to_string())
        {
            items.push(api_to_completion(entry));
        }
    }
}

fn collect_table_value_completions(
    source: &str,
    call: &str,
    before_word: &str,
    typed: &str,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    let Some(before_eq) = before_word.trim_end().strip_suffix('=') else {
        return;
    };
    let key = trailing_ident(before_eq.trim_end());
    if key == "enabledBy" {
        let symbols = extract_script_symbols(source);
        for p in &symbols.params {
            if matches_prefix(p, typed) && seen.insert(p.clone()) {
                items.push(CompletionItem {
                    label: p.clone(),
                    insert_text: p.clone(),
                    cursor_offset: None,
                    detail: "toggle param".to_string(),
                    docs: format!("Use `{p}` to enable/disable this UI group."),
                    kind: CompletionKind::ParamVar,
                });
            }
        }
        return;
    }
    if let Some(opts) = enum_options_for_call_key(call, key) {
        for &(val, doc) in opts {
            let quoted = format!("\"{val}\"");
            if matches_prefix(val, typed) && seen.insert(quoted.clone()) {
                items.push(CompletionItem {
                    label: quoted.clone(),
                    insert_text: quoted,
                    cursor_offset: None,
                    detail: "enum".to_string(),
                    docs: doc.to_string(),
                    kind: CompletionKind::EnumValue,
                });
            }
        }
    } else if call == "param.toggle" && key == "default" {
        for (val, doc) in [
            ("false", "Default toggle state: off."),
            ("true", "Default toggle state: on."),
        ] {
            if matches_prefix(val, typed) && seen.insert(val.to_string()) {
                items.push(CompletionItem {
                    label: val.to_string(),
                    insert_text: val.to_string(),
                    cursor_offset: None,
                    detail: "bool".to_string(),
                    docs: doc.to_string(),
                    kind: CompletionKind::EnumValue,
                });
            }
        }
    }
}

fn collect_positional_arg_completions(
    source: &str,
    call: &str,
    arg_idx: usize,
    typed: &str,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    let symbols = extract_script_symbols(source);
    match call {
        "g.input" if arg_idx == 0 => {
            for (val, doc) in [
                ("ch", "Loop channel index variable."),
                ("0", "Left channel input."),
                ("1", "Right channel input."),
            ] {
                if matches_prefix(val, typed) && seen.insert(val.to_string()) {
                    items.push(CompletionItem {
                        label: val.to_string(),
                        insert_text: val.to_string(),
                        cursor_offset: None,
                        detail: "channel".to_string(),
                        docs: doc.to_string(),
                        kind: CompletionKind::EnumValue,
                    });
                }
            }
        }
        "slider" | "fader" | "toggle" | "choice" => {
            for p in &symbols.params {
                if matches_prefix(p, typed) && seen.insert(p.clone()) {
                    items.push(CompletionItem {
                        label: p.clone(),
                        insert_text: p.clone(),
                        cursor_offset: None,
                        detail: "parameter".to_string(),
                        docs: format!("Declared plug-in parameter `{p}`."),
                        kind: CompletionKind::ParamVar,
                    });
                }
            }
        }
        "g.tapIn" | "g.tapOut" if arg_idx == 0 => {
            for t in &symbols.tap_names {
                let quoted = format!("\"{t}\"");
                if matches_prefix(t, typed) && seen.insert(quoted.clone()) {
                    items.push(CompletionItem {
                        label: quoted.clone(),
                        insert_text: quoted,
                        cursor_offset: None,
                        detail: "feedback tap".to_string(),
                        docs: "Existing 1-sample feedback tap pair name.".to_string(),
                        kind: CompletionKind::EnumValue,
                    });
                }
            }
        }
        _ => {}
    }
}

fn trailing_ident(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = bytes.len();
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    &s[start..]
}

fn trailing_qualified_ident(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = bytes.len();
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric()
            || bytes[start - 1] == b'_'
            || bytes[start - 1] == b'.')
    {
        start -= 1;
    }
    s[start..].trim_matches('.')
}

fn qualified_ident_at(source: &str, byte_idx: usize) -> Option<String> {
    let bytes = source.as_bytes();
    let mut start = byte_idx.min(bytes.len());
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric()
            || bytes[start - 1] == b'_'
            || bytes[start - 1] == b'.')
    {
        start -= 1;
    }
    let mut end = byte_idx.min(bytes.len());
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'.')
    {
        end += 1;
    }
    let slice = source[start..end].trim_matches('.');
    (!slice.is_empty()).then(|| slice.to_string())
}

fn is_inside_line_comment(line_prefix: &str) -> bool {
    strip_line_comment(line_prefix).len() < line_prefix.len()
}

fn matches_prefix(candidate: &str, typed: &str) -> bool {
    if typed.is_empty() {
        return true;
    }
    let c = candidate.to_ascii_lowercase();
    let t = typed.to_ascii_lowercase();
    c.starts_with(&t) || c.contains(&t)
}

pub(crate) fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_i, _)| byte_i)
}

/// Editable value of one argument inside a `g.* { ... }`, `param.* { ... }`, or numeric `local`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CallArgValue {
    Number {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        integer: bool,
    },
    Enum {
        current: String,
        options: &'static [(&'static str, &'static str)],
        quote: char,
    },
    Bool(bool),
    Expr(String),
}

/// One parsed argument inside an inspected Lua call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CallArg {
    pub(crate) key: String,
    pub(crate) val_start: usize,
    pub(crate) val_end: usize,
    pub(crate) value: CallArgValue,
}

/// Live-editable view of the `g.*`, `param.*`, `ui` widget, `plugin`, or `local CONST = <num>` at the cursor.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CallInspection {
    pub(crate) call_name: String,
    pub(crate) close_brace_byte: Option<usize>,
    /// Closing `)` byte when a positional UI widget call has no trailing `{ ... }` options table yet.
    pub(crate) close_paren_byte: Option<usize>,
    pub(crate) args: Vec<CallArg>,
    pub(crate) missing_options: Vec<(&'static str, &'static str)>,
}

/// Inspects a `local NAME = <number>` declaration on 1-based `line_no`, returning its editable arg.
pub(crate) fn inspect_numeric_local_at_line(source: &str, line_no: usize) -> Option<CallArg> {
    let line_start = line_start_byte_idx(source, line_no)?;
    let mut insp = inspect_numeric_local_on_line(source, line_start)?;
    insp.args.pop()
}

/// Returns all live-editable literal arguments (`Number`, `Enum`, `Bool`) whose value span
/// lies on 1-based `line_no` (from `local CONST = <num>`, `g.* { ... }`, `g.*(...)`, or `param.*`).
pub(crate) fn inspect_line_literals(source: &str, line_no: usize) -> Vec<CallArg> {
    let Some(line_start) = line_start_byte_idx(source, line_no) else {
        return Vec::new();
    };
    let line_end = source[line_start..]
        .find('\n')
        .map_or(source.len(), |off| line_start + off);
    let mid = line_start + (line_end - line_start) / 2;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for probe in [line_start, mid, line_end.saturating_sub(1).max(line_start)] {
        let Some(insp) = inspect_call_at_byte(source, probe) else {
            continue;
        };
        for arg in insp.args {
            let editable = matches!(
                arg.value,
                CallArgValue::Number { .. } | CallArgValue::Enum { .. } | CallArgValue::Bool(_)
            );
            if editable
                && arg.val_start >= line_start
                && arg.val_end <= line_end
                && seen.insert((arg.val_start, arg.val_end))
            {
                out.push(arg);
            }
        }
    }
    out.sort_by_key(|a| a.val_start);
    out
}

fn line_start_byte_idx(source: &str, line_no: usize) -> Option<usize> {
    if line_no == 0 {
        return None;
    }
    if line_no == 1 {
        return Some(0);
    }
    let mut cur = 1usize;
    for (idx, b) in source.bytes().enumerate() {
        if b == b'\n' {
            cur += 1;
            if cur == line_no {
                return Some(idx + 1);
            }
        }
    }
    None
}

fn inspect_call_at_byte(source: &str, byte_pos: usize) -> Option<CallInspection> {
    if let Some(call) = inspect_enclosing_table_call(source, byte_pos) {
        return Some(call);
    }
    if let Some(call) = inspect_enclosing_paren_call(source, byte_pos) {
        return Some(call);
    }
    inspect_numeric_local_on_line(source, byte_pos)
}

/// Inspects the `g.* { ... }`, positional `g.*(...)`, `param.* { ... }`, or numeric `local`
/// assignment at `cursor_char` so the editor can offer live sliders, enum pickers, toggles,
/// inline text edits, and `+ option` inserters.
pub(crate) fn inspect_call_at_cursor(source: &str, cursor_char: usize) -> Option<CallInspection> {
    let byte_pos = char_to_byte_idx(source, cursor_char);
    inspect_call_at_byte(source, byte_pos)
}

/// Replaces `source[start..end]` with `replacement` and returns the character-count delta.
pub(crate) fn replace_byte_range(
    source: &mut String,
    start: usize,
    end: usize,
    replacement: &str,
) -> isize {
    if start > end || end > source.len() {
        return 0;
    }
    let old_chars = source[start..end].chars().count() as isize;
    let new_chars = replacement.chars().count() as isize;
    source.replace_range(start..end, replacement);
    new_chars - old_chars
}

/// Formats a scrubbed numeric value cleanly for insertion back into Lua source.
pub(crate) fn format_lua_number(val: f64, integer: bool) -> String {
    if integer {
        return format!("{}", val.round() as i64);
    }
    let abs = val.abs();
    let raw = if abs >= 100.0 {
        format!("{val:.1}")
    } else if abs >= 10.0 {
        format!("{val:.2}")
    } else {
        format!("{val:.3}")
    };
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" || trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Picks a stable fixed decimal precision for active slider dragging so trailing text never jumps.
pub(crate) fn drag_decimals_for_step(step: f64, integer: bool) -> usize {
    if integer || step >= 1.0 {
        0
    } else if step >= 0.2 {
        1
    } else if step >= 0.02 {
        2
    } else {
        3
    }
}

/// Formats a numeric value with a fixed decimal width (no trailing-zero stripping) during active drag.
pub(crate) fn format_lua_number_fixed(val: f64, decimals: usize) -> String {
    if decimals == 0 {
        return format!("{}", val.round() as i64);
    }
    let formatted = format!("{val:.decimals$}");
    if formatted.starts_with("-0.") && formatted[3..].chars().all(|c| c == '0') {
        format!("0.{}", "0".repeat(decimals))
    } else {
        formatted
    }
}

/// Inserts `, key = default` cleanly right before `close_brace_byte` in a Lua table call.
pub(crate) fn insert_missing_table_option(
    source: &mut String,
    close_brace_byte: usize,
    key: &str,
    default_expr: &str,
) -> Option<(usize, usize)> {
    if close_brace_byte > source.len() {
        return None;
    }
    let before = &source[..close_brace_byte];
    let trimmed_before = before.trim_end();
    let needs_comma = !trimmed_before.ends_with('{') && !trimmed_before.ends_with(',');
    let insert_at = trimmed_before.len();
    let snippet = if needs_comma {
        format!(", {key} = {default_expr}")
    } else {
        format!(" {key} = {default_expr}")
    };
    source.insert_str(insert_at, &snippet);
    Some((insert_at, snippet.len()))
}

/// Inserts `, { key = default }` right before `close_paren_byte` when a UI call has no opts table yet.
pub(crate) fn insert_missing_paren_option(
    source: &mut String,
    close_paren_byte: usize,
    key: &str,
    default_expr: &str,
) -> Option<(usize, usize)> {
    if close_paren_byte > source.len() {
        return None;
    }
    let before = &source[..close_paren_byte];
    let trimmed_before = before.trim_end();
    let insert_at = trimmed_before.len();
    let snippet = format!(", {{ {key} = {default_expr} }}");
    source.insert_str(insert_at, &snippet);
    Some((insert_at, snippet.len()))
}

fn inspect_enclosing_table_call(source: &str, byte_pos: usize) -> Option<CallInspection> {
    let bytes = source.as_bytes();
    let open_brace = find_enclosing_or_line_open_brace(source, byte_pos)?;
    let close_brace = find_matching_close_brace(bytes, open_brace)?;

    let before_brace = source[..open_brace].trim_end();
    let call_name = extract_table_call_name(before_brace)?;
    if !is_editable_api_call(&call_name) {
        return None;
    }

    let body_start = open_brace + 1;
    let raw_fields = split_top_level_table_fields(source, body_start, close_brace);
    let mut args = Vec::new();
    let mut present_keys = HashSet::new();

    for (key, val_start, val_end) in raw_fields {
        present_keys.insert(key.clone());
        let val_str = source[val_start..val_end].trim();
        let value = classify_call_arg_value(&call_name, &key, val_str);
        args.push(CallArg {
            key,
            val_start,
            val_end,
            value,
        });
    }

    let missing_options = optional_specs_for_call(&call_name)
        .iter()
        .copied()
        .filter(|(k, _)| !present_keys.contains(*k))
        .collect();

    Some(CallInspection {
        call_name,
        close_brace_byte: Some(close_brace),
        close_paren_byte: None,
        args,
        missing_options,
    })
}

fn inspect_enclosing_paren_call(source: &str, byte_pos: usize) -> Option<CallInspection> {
    let bytes = source.as_bytes();
    let open_paren = find_enclosing_or_line_open_paren(source, byte_pos)?;
    let close_paren = find_matching_close_delim(bytes, open_paren, b'(', b')')?;
    let call_name = extract_table_call_name(source[..open_paren].trim_end())?;
    let param_names = positional_param_names(&call_name)?;

    let spans = split_top_level_comma_spans(source, open_paren + 1, close_paren);
    let mut args = Vec::new();
    let mut present_opts = HashSet::new();
    let mut opts_close_brace: Option<usize> = None;

    for (idx, (s, e)) in spans.into_iter().enumerate() {
        let raw = &source[s..e];
        let lead = raw.len() - raw.trim_start().len();
        let trimmed = strip_line_comment(raw.trim()).trim();
        if trimmed.is_empty() {
            continue;
        }
        let val_start = s + lead;
        let val_end = (val_start + trimmed.len()).min(e);
        if val_start >= val_end {
            continue;
        }
        let key = param_names
            .get(idx)
            .map_or_else(|| format!("arg{}", idx + 1), |&n| n.to_string());

        if matches!(call_name.as_str(), "group" | "row") && key == "items" {
            continue;
        }
        if key == "opts" && trimmed.starts_with('{') && trimmed.ends_with('}') {
            let close_b = val_end - 1;
            opts_close_brace = Some(close_b);
            for (opt_key, os, oe) in split_top_level_table_fields(source, val_start + 1, close_b) {
                present_opts.insert(opt_key.clone());
                let opt_val = source[os..oe].trim();
                let value = classify_call_arg_value(&call_name, &opt_key, opt_val);
                args.push(CallArg {
                    key: opt_key,
                    val_start: os,
                    val_end: oe,
                    value,
                });
            }
            continue;
        }

        let value = classify_call_arg_value(&call_name, &key, trimmed);
        args.push(CallArg {
            key,
            val_start,
            val_end,
            value,
        });
    }
    if args.is_empty() {
        return None;
    }

    let missing_options = optional_specs_for_call(&call_name)
        .iter()
        .copied()
        .filter(|(k, _)| !present_opts.contains(*k))
        .collect();
    let close_paren_byte = opts_close_brace.is_none().then_some(close_paren);

    Some(CallInspection {
        call_name,
        close_brace_byte: opts_close_brace,
        close_paren_byte,
        args,
        missing_options,
    })
}

fn positional_param_names(call_name: &str) -> Option<&'static [&'static str]> {
    match call_name {
        "g.add" | "g.sub" | "g.mul" | "g.div" | "g.min" | "g.max" => Some(&["a", "b"]),
        "g.pow" => Some(&["base", "exp"]),
        "g.crossfade" => Some(&["a", "b", "mix"]),
        "slider" | "fader" | "toggle" | "choice" => Some(&["param", "opts"]),
        "label" => Some(&["text"]),
        "row" => Some(&["items", "opts"]),
        "group" => Some(&["title", "items", "opts"]),
        _ => None,
    }
}

fn find_enclosing_or_line_open_paren(source: &str, byte_pos: usize) -> Option<usize> {
    // 1. If cursor sits right on a call name / `(` on the current line (e.g. `slider|(x)` inside `group(...)`),
    // prefer that call over an outer enclosing call.
    let line_end = source[byte_pos..]
        .find('\n')
        .map_or(source.len(), |off| byte_pos + off);
    let ahead = &source[byte_pos..line_end];
    if let Some(off) = ahead.find('(') {
        let between = &ahead[..off];
        if between
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b' '))
        {
            let idx = byte_pos + off;
            let before = source[..idx].trim_end();
            if extract_table_call_name(before).is_some_and(|n| positional_param_names(&n).is_some())
            {
                return Some(idx);
            }
        }
    }

    // 2. Otherwise scan backward for the nearest unclosed `(` enclosing `byte_pos`.
    let bytes = source.as_bytes();
    let mut depth = 0i32;
    let mut i = byte_pos.min(bytes.len());
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    let before = source[..i].trim_end();
                    if extract_table_call_name(before)
                        .is_some_and(|n| positional_param_names(&n).is_some())
                    {
                        return Some(i);
                    }
                } else {
                    depth -= 1;
                }
            }
            _ => {}
        }
    }
    None
}

fn find_matching_close_delim(bytes: &[u8], open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_str: Option<u8> = None;
    let mut escaped = false;
    let mut i = open_idx;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_str = Some(b);
        } else if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_top_level_comma_spans(source: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut segments = Vec::new();
    let mut seg_start = start;
    let mut depth = 0i32;
    let mut in_str: Option<u8> = None;
    let mut escaped = false;
    let mut i = start;

    while i < end {
        let b = bytes[i];
        if let Some(q) = in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < end && bytes[i + 1] == b'-' {
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_str = Some(b),
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth -= 1,
            b',' if depth == 0 => {
                segments.push((seg_start, i));
                seg_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if seg_start < end {
        segments.push((seg_start, end));
    }
    segments
}

fn inspect_numeric_local_on_line(source: &str, byte_pos: usize) -> Option<CallInspection> {
    let line_start = source[..byte_pos].rfind('\n').map_or(0, |i| i + 1);
    let line_end = source[byte_pos..]
        .find('\n')
        .map_or(source.len(), |i| byte_pos + i);
    let line = &source[line_start..line_end];
    let code = strip_line_comment(line);
    let trimmed_start = code.len() - code.trim_start().len();
    let rest = code[trimmed_start..].strip_prefix("local ")?;
    let eq_rel = rest.find('=')?;
    let lhs = rest[..eq_rel].trim();
    if !is_valid_ident(lhs) {
        return None;
    }
    let rhs_raw = &rest[eq_rel + 1..];
    if rhs_raw.starts_with('=') {
        return None;
    }
    let rhs_trim = rhs_raw.trim();
    let value: f64 = rhs_trim.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let leading_ws = rhs_raw.len() - rhs_raw.trim_start().len();
    let val_start = line_start + trimmed_start + "local ".len() + eq_rel + 1 + leading_ws;
    let val_end = val_start + rhs_trim.len();
    let (min, max, step, integer) = numeric_range_for_key(lhs, value);

    Some(CallInspection {
        call_name: "local".to_string(),
        close_brace_byte: None,
        close_paren_byte: None,
        args: vec![CallArg {
            key: lhs.to_string(),
            val_start,
            val_end,
            value: CallArgValue::Number {
                value,
                min,
                max,
                step,
                integer,
            },
        }],
        missing_options: Vec::new(),
    })
}

fn find_enclosing_or_line_open_brace(source: &str, byte_pos: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    // 1. Scan backward for an unclosed `{` enclosing `byte_pos`.
    let mut depth = 0i32;
    let mut i = byte_pos.min(bytes.len());
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b'}' => depth += 1,
            b'{' => {
                if depth == 0 {
                    let before = source[..i].trim_end();
                    if extract_table_call_name(before).is_some_and(|n| is_editable_api_call(&n)) {
                        return Some(i);
                    }
                    // Keep walking outward if this was a nested table like `display = { ... }`.
                } else {
                    depth -= 1;
                }
            }
            _ => {}
        }
    }

    // 2. If cursor sits on the call name right before `{` on the same line, grab that `{`.
    let line_end = source[byte_pos..]
        .find('\n')
        .map_or(source.len(), |off| byte_pos + off);
    let ahead = &source[byte_pos..line_end];
    if let Some(off) = ahead.find('{') {
        let idx = byte_pos + off;
        let before = source[..idx].trim_end();
        if extract_table_call_name(before).is_some_and(|n| is_editable_api_call(&n)) {
            return Some(idx);
        }
    }
    None
}

fn find_matching_close_brace(bytes: &[u8], open_brace: usize) -> Option<usize> {
    find_matching_close_delim(bytes, open_brace, b'{', b'}')
}

fn extract_table_call_name(before_brace: &str) -> Option<String> {
    let s = before_brace.trim_end();
    let bytes = s.as_bytes();
    let mut start = bytes.len();
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'_' | b'.'))
    {
        start -= 1;
    }
    let name = s[start..].trim_matches('.');
    (!name.is_empty()).then(|| name.to_string())
}

fn is_editable_api_call(name: &str) -> bool {
    matches!(
        name,
        "g.biquad"
            | "g.delay"
            | "g.tap"
            | "g.lfo"
            | "g.envelope"
            | "g.softclip"
            | "g.clip"
            | "g.gain"
            | "g.onepole"
            | "g.allpass1"
            | "g.math"
            | "g.noise"
            | "g.nlms"
            | "g.spectral"
            | "param.number"
            | "param.toggle"
            | "param.choice"
            | "plugin"
    )
}

fn split_top_level_table_fields(
    source: &str,
    start: usize,
    end: usize,
) -> Vec<(String, usize, usize)> {
    let segments = split_top_level_comma_spans(source, start, end);
    let mut out = Vec::new();
    for (s, e) in segments {
        let raw = &source[s..e];
        let trimmed_lead = raw.len() - raw.trim_start().len();
        let slice = raw.trim();
        if slice.is_empty() || slice.starts_with("--") {
            continue;
        }
        let Some(eq_pos) = find_top_level_eq(slice) else {
            continue;
        };
        let key = slice[..eq_pos].trim();
        if !is_valid_ident(key) {
            continue;
        }
        let rhs_raw = &slice[eq_pos + 1..];
        let rhs_lead = rhs_raw.len() - rhs_raw.trim_start().len();
        let rhs_trim = strip_line_comment(rhs_raw.trim()).trim();
        if rhs_trim.is_empty() {
            continue;
        }
        let val_start = s + trimmed_lead + eq_pos + 1 + rhs_lead;
        let val_end = (val_start + rhs_trim.len()).min(e);
        if val_start < val_end {
            out.push((key.to_string(), val_start, val_end));
        }
    }
    out
}

fn find_top_level_eq(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth -= 1,
            b'=' if depth == 0 => {
                let next_eq = i + 1 < bytes.len() && bytes[i + 1] == b'=';
                if !next_eq {
                    return Some(i);
                }
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn classify_call_arg_value(call_name: &str, key: &str, val_str: &str) -> CallArgValue {
    if let Some(options) = enum_options_for_call_key(call_name, key) {
        let bytes = val_str.as_bytes();
        if bytes.len() >= 2
            && (bytes[0] == b'"' || bytes[0] == b'\'')
            && bytes[bytes.len() - 1] == bytes[0]
        {
            let quote = bytes[0] as char;
            let current = val_str[1..val_str.len() - 1].to_string();
            return CallArgValue::Enum {
                current,
                options,
                quote,
            };
        }
    }
    if val_str == "true" {
        return CallArgValue::Bool(true);
    }
    if val_str == "false" {
        return CallArgValue::Bool(false);
    }
    if let Ok(value) = val_str.parse::<f64>() {
        if value.is_finite() {
            let (min, max, step, integer) = numeric_range_for_key(key, value);
            return CallArgValue::Number {
                value,
                min,
                max,
                step,
                integer,
            };
        }
    }
    CallArgValue::Expr(val_str.to_string())
}

fn enum_options_for_call_key(
    call_name: &str,
    key: &str,
) -> Option<&'static [(&'static str, &'static str)]> {
    match (call_name, key) {
        ("g.biquad", "kind") => Some(BIQUAD_KINDS),
        ("g.biquad", "design") => Some(BIQUAD_DESIGNS),
        ("g.math", "fn") => Some(MATH_FNS),
        ("g.lfo", "shape") => Some(LFO_SHAPES),
        ("g.delay" | "g.tap", "interp") => Some(INTERP_MODES),
        ("g.envelope", "kind") => Some(ENVELOPE_MODES),
        ("g.spectral", "mode") => Some(SPECTRAL_MODES),
        ("param.number", "unit") => Some(PARAM_UNITS),
        ("param.number", "taper") => Some(PARAM_TAPERS),
        _ => None,
    }
}

fn optional_specs_for_call(call_name: &str) -> &'static [(&'static str, &'static str)] {
    match call_name {
        "g.biquad" => &[("gainDb", "0"), ("design", "\"matched\"")],
        "g.delay" | "g.tap" => &[("interp", "\"linear\"")],
        "g.lfo" => &[("shape", "\"sine\""), ("phase", "0")],
        "g.envelope" => &[("kind", "\"rms\"")],
        "g.softclip" => &[("knee", "0.5")],
        "g.allpass1" => &[("ceiling", "4")],
        "g.nlms" => &[("rate", "0.1"), ("taps", "32"), ("leak", "0.0005")],
        "g.spectral" => &[("amount", "1"), ("focus", "0.5"), ("size", "1024")],
        "param.number" => &[("unit", "\"db\""), ("taper", "\"log\""), ("smooth", "20")],
        "plugin" => &[("author", "\"You\""), ("about", "\"\""), ("api", "1")],
        "slider" | "fader" | "toggle" | "choice" => &[("label", "\"Label\""), ("help", "\"\"")],
        "row" => &[("help", "\"\"")],
        "group" => &[
            ("enabledBy", "toggle"),
            ("collapsed", "true"),
            ("label", "\"Group\""),
            ("help", "\"\""),
        ],
        _ => &[],
    }
}

fn numeric_range_for_key(key: &str, value: f64) -> (f64, f64, f64, bool) {
    let lower = key.to_ascii_lowercase();
    if lower == "freq" || lower.ends_with("_hz") || lower.ends_with("hz") {
        return (
            20.0,
            20_000.0,
            (value.abs() * 0.02).clamp(1.0, 200.0),
            false,
        );
    }
    match key {
        "q" => (0.1, 20.0, 0.02, false),
        "gainDb" | "db" => (-24.0, 24.0, 0.25, false),
        "coeff" => (-0.99, 0.99, 0.01, false),
        "ceiling" => (0.1, 16.0, 0.1, false),
        "drive" => (0.1, 20.0, 0.1, false),
        "knee" | "phase" | "mix" => (0.0, 1.0, 0.01, false),
        "rate" => (0.05, 40.0, 0.05, false),
        "attack" | "release" | "smoothMs" => (0.1, 1000.0, 1.0, false),
        "time" | "maxTime" => (1.0, 88_200.0, 1.0, false),
        "decimals" => (0.0, 4.0, 1.0, true),
        "seed" => (0.0, 4_194_303.0, 1.0, true),
        _ => {
            let mag = value.abs().max(1.0);
            let bound = (mag * 4.0).max(10.0);
            let step = (mag * 0.015).max(0.01);
            (-bound, bound, step, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_g_calls_param_tables_and_numeric_locals() {
        let src = r#"
local BASS_HZ = 100
local bass = param.number { id = "bass", name = "Bass", min = -12, max = 12, default = 0, unit = "db" }
function build(g, ctx)
  local low = g.biquad { input = g.input(0), kind = "lowshelf", freq = 100, q = 0.707 }
  return { [0] = low, [1] = low }
end
"#;
        // 1. Inspect `local BASS_HZ = 100`
        let pos = src.find("BASS_HZ").unwrap();
        let insp = inspect_call_at_cursor(src, src[..pos].chars().count()).expect("local const");
        assert_eq!(insp.call_name, "local");
        assert_eq!(insp.args.len(), 1);
        assert_eq!(insp.args[0].key, "BASS_HZ");
        assert_eq!(&src[insp.args[0].val_start..insp.args[0].val_end], "100");

        // 2. Inspect `g.biquad { ... }`
        let pos = src.find("lowshelf").unwrap();
        let insp = inspect_call_at_cursor(src, src[..pos].chars().count()).expect("biquad call");
        assert_eq!(insp.call_name, "g.biquad");
        assert!(insp.args.iter().any(|a| {
            a.key == "kind"
                && matches!(&a.value, CallArgValue::Enum { current, .. } if current == "lowshelf")
        }));
        assert!(insp.args.iter().any(|a| {
            a.key == "freq" && matches!(a.value, CallArgValue::Number { value, .. } if (value - 100.0).abs() < 1e-6)
        }));
        assert!(insp.missing_options.iter().any(|(k, _)| *k == "gainDb"));

        // 3. Insert missing option `, gainDb = 0` cleanly before `}`
        let mut edited = src.to_string();
        insert_missing_table_option(&mut edited, insp.close_brace_byte.unwrap(), "gainDb", "0");
        assert!(edited.contains("q = 0.707, gainDb = 0"));

        // 4. Inspect positional `g.crossfade(dry, wet, 0.35)`
        let pos_src = "local out = g.crossfade(dry, wet, 0.35)";
        let pos_idx = pos_src.find("0.35").unwrap();
        let insp = inspect_call_at_cursor(pos_src, pos_idx).expect("positional call");
        assert_eq!(insp.call_name, "g.crossfade");
        assert_eq!(insp.args.len(), 3);
        assert_eq!(insp.args[2].key, "mix");
        assert!(matches!(
            insp.args[2].value,
            CallArgValue::Number { value, .. } if (value - 0.35).abs() < 1e-6
        ));

        // 5. Inspect `ui { ... }` widgets (`slider`, `group`, `label`) + nested option tables
        let ui_src = r#"
local tilt = param.number { id = "tilt", default = 0 }
local ringOn = param.toggle { id = "ringOn", default = false }
ui {
  group("Tone", {
    slider(tilt),
    slider(tilt, { label = "Ring" }),
  }, { enabledBy = ringOn }),
}
"#;
        let s_pos = ui_src.find("slider(tilt, { label").unwrap() + "slider".len();
        let insp = inspect_call_at_cursor(ui_src, s_pos).expect("slider with opts");
        assert_eq!(insp.call_name, "slider");
        assert!(insp.args.iter().any(|a| a.key == "param"));
        assert!(insp.args.iter().any(|a| a.key == "label"));
        assert!(insp.missing_options.iter().any(|(k, _)| *k == "help"));

        let s0_pos = ui_src.find("slider(tilt),").unwrap() + 7;
        let insp0 = inspect_call_at_cursor(ui_src, s0_pos).expect("plain slider");
        assert_eq!(insp0.call_name, "slider");
        assert!(insp0.close_paren_byte.is_some());
        let mut ui_edited = ui_src.to_string();
        insert_missing_paren_option(
            &mut ui_edited,
            insp0.close_paren_byte.unwrap(),
            "label",
            "\"Tilt\"",
        );
        assert!(ui_edited.contains("slider(tilt, { label = \"Tilt\" }),"));

        let g_pos = ui_src.find("enabledBy").unwrap();
        let g_insp = inspect_call_at_cursor(ui_src, g_pos).expect("group opts");
        assert_eq!(g_insp.call_name, "group");
        assert!(g_insp.args.iter().any(|a| a.key == "title"));
        assert!(g_insp.args.iter().any(|a| a.key == "enabledBy"));

        let s_comp_src = "ui { slider(tilt, { ";
        let s_comp = compute_completions(s_comp_src, s_comp_src.chars().count(), false)
            .expect("slider opts completion");
        assert!(s_comp.items.iter().any(|i| i.label == "label"));
        assert!(s_comp.items.iter().any(|i| i.label == "help"));

        let u_comp_src = "ui { ";
        let u_comp = compute_completions(u_comp_src, u_comp_src.chars().count(), false)
            .expect("ui widget completion");
        assert!(u_comp.items.iter().any(|i| i.label == "group"));
        assert!(u_comp.items.iter().any(|i| i.label == "slider"));
    }

    #[test]
    fn completes_graph_primitives_options_enums_and_local_vars() {
        let src = r#"
local cutoff = param.number { id = "cutoff", name = "Cutoff", min = 20, max = 20000, default = 1000 }
local function helper(x) return x end
function build(g, ctx)
  local dry = g.input(0)
  local y = g.bi
"#;
        // Caret right after `g.bi`
        let pos = src.trim_end().chars().count();
        let res = compute_completions(src, pos, false).expect("g.bi completions");
        assert!(res.items.iter().any(|i| i.label == "biquad"));

        // Enum completion inside `kind = "lo`
        let enum_src = "local y = g.biquad { input = x, kind = \"lo";
        let res = compute_completions(enum_src, enum_src.chars().count(), false)
            .expect("biquad kind enum");
        assert!(res.items.iter().any(|i| i.label == "lowpass"));
        assert!(res.items.iter().any(|i| i.label == "lowshelf"));

        // Option key completion inside `g.biquad { `
        let opt_src = "local y = g.biquad { input = x, fr";
        let res =
            compute_completions(opt_src, opt_src.chars().count(), false).expect("biquad options");
        assert_eq!(res.items[0].label, "freq");

        // Local param & function completion
        let var_src = format!("{src}  local z = cut");
        let res =
            compute_completions(&var_src, var_src.chars().count(), false).expect("local param");
        assert!(res
            .items
            .iter()
            .any(|i| i.label == "cutoff" && i.kind == CompletionKind::ParamVar));

        // Signature help inside `g.biquad { ... }`
        let help = context_help_at_cursor(opt_src, opt_src.chars().count()).expect("help");
        assert_eq!(help.title, "biquad");

        // Comma-triggered option completion with 0 typed chars (skips already-present `input`)
        let comma_src = "local y = g.biquad { input = x, ";
        let res =
            compute_completions(comma_src, comma_src.chars().count(), false).expect("comma opts");
        assert!(!res.items.iter().any(|i| i.label == "input"));
        assert!(res.items.iter().any(|i| i.label == "kind"));
        assert!(res.items.iter().any(|i| i.label == "freq"));
        assert!(res
            .signature_hint
            .as_deref()
            .is_some_and(|s| s.contains("g.biquad")));

        // Comma-triggered positional call completion & signature hint
        let paren_src = "local dry = g.input(0)\nlocal y = g.crossfade(dry, ";
        let res =
            compute_completions(paren_src, paren_src.chars().count(), false).expect("paren comma");
        assert!(res
            .signature_hint
            .as_deref()
            .is_some_and(|s| s.contains("arg 2")));
        assert!(res.items.iter().any(|i| i.label == "dry"));

        // Hover API reference lookup on function, option key, and enum literal
        let hover_src =
            "local y = g.biquad { input = x, kind = \"lowshelf\", freq = 100, q = 0.707 }";
        let fn_hover =
            hover_help_at_char(hover_src, hover_src.find("biquad").unwrap()).expect("fn hover");
        assert_eq!(fn_hover.title, "g.biquad");
        assert!(!fn_hover.fields.is_empty());

        let opt_hover =
            hover_help_at_char(hover_src, hover_src.find("freq").unwrap()).expect("opt hover");
        assert_eq!(opt_hover.title, "freq");

        let enum_hover =
            hover_help_at_char(hover_src, hover_src.find("lowshelf").unwrap()).expect("enum hover");
        assert_eq!(enum_hover.title, "\"lowshelf\"");
    }
}
