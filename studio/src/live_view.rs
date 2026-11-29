// SPDX-License-Identifier: MPL-2.0

//! Strudel-style live inline signal probes for the `rackkit-studio` Lua editor.
//!
//! Compiles an instrumented shadow copy of the active Lua script off the audio thread using
//! `Plugin::build(sample_rate, 2 + N)` — exporting internal `g.*` variables as extra output
//! channels with zero changes to `rackkit` core, zero extra DSP nodes, and zero impact on the
//! real-time audio callback. On each UI tick, the shadow engine consumes the latest dry audio
//! frames from telemetry to drive inline mini-scopes, modulation sparklines, RMS bars, and
//! live activity indicators directly inside the code editor.

use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use rackkit::graph::{Engine, Program};
use web_time::Instant;

use crate::engine_bridge::Plugin;

/// Maximum number of inline signal probes instrumented in one script.
pub(crate) const MAX_PROBES: usize = 24;
/// Number of waveform / sparkline points stored per probe for inline rendering.
pub(crate) const SPARKLINE_POINTS: usize = 48;

/// Visual category of an inline signal probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeKind {
    /// Audio-rate signal (`g.biquad`, `g.delay`, `g.softclip`, `out[ch]`, etc.):
    /// rendered as a live oscilloscope sparkline + RMS bar.
    Audio,
    /// Control / modulation signal (`g.lfo`, `g.envelope`, frequency/gain/phase math):
    /// rendered as a scrolling sparkline + live scalar readout.
    Mod,
}

/// Static metadata for one instrumented line in the user's Lua script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeSpec {
    /// 1-based probe slot index (`1..=N`, mapped to output channel `1 + slot`).
    pub(crate) slot: usize,
    /// 1-based line number in the original Lua script.
    pub(crate) line: usize,
    /// Variable or target name shown in hover/pinned scopes.
    pub(crate) label: String,
    /// Primary `g.*` primitive name if recognized (e.g. `"biquad"`, `"lfo"`).
    pub(crate) prim: String,
    pub(crate) kind: ProbeKind,
}

/// Static mapping from a `param.*` declaration line in Lua to its `Param::id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParamAnnotation {
    /// 1-based line number of `local x = param.number { ... }`.
    pub(crate) line: usize,
    /// `id = "..."` declared inside the parameter table.
    pub(crate) param_id: String,
}

/// Static mapping from a `presets { ... }` entry line in Lua to its preset `name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PresetAnnotation {
    /// 1-based line number of `{ name = "...", values = { ... } }`.
    pub(crate) line: usize,
    pub(crate) name: String,
}

/// Compiled shadow probe bundle returned by the background worker alongside `CompileStats`.
#[derive(Clone)]
pub(crate) struct CompiledProbe {
    pub(crate) specs: Vec<ProbeSpec>,
    pub(crate) param_annots: Vec<ParamAnnotation>,
    pub(crate) preset_annots: Vec<PresetAnnotation>,
    pub(crate) program: Option<Program>,
    pub(crate) heavy: bool,
}

/// Live telemetry snapshot for one probed line in the editor.
#[derive(Debug, Clone)]
pub(crate) struct ProbeReadout {
    pub(crate) spec: ProbeSpec,
    /// Latest waveform slice (for `Audio`) or scrolling history (for `Mod`).
    pub(crate) points: [f32; SPARKLINE_POINTS],
    history: VecDeque<f32>,
    pub(crate) rms: f32,
    pub(crate) peak: f32,
    pub(crate) disp_peak: f32,
    pub(crate) last: f32,
    pub(crate) min_val: f32,
    pub(crate) max_val: f32,
    pub(crate) disp_min: f32,
    pub(crate) disp_max: f32,
    pub(crate) clipped: bool,
    /// Smooth 0..1 activity glow used for the gutter indicator and sparkline tint.
    pub(crate) activity: f32,
    pub(crate) has_data: bool,
}

impl ProbeReadout {
    fn new(spec: ProbeSpec) -> Self {
        let mut history = VecDeque::with_capacity(SPARKLINE_POINTS);
        history.resize(SPARKLINE_POINTS, 0.0);
        Self {
            spec,
            points: [0.0; SPARKLINE_POINTS],
            history,
            rms: 0.0,
            peak: 0.0,
            disp_peak: 0.25,
            last: 0.0,
            min_val: 0.0,
            max_val: 0.0,
            disp_min: -1.0,
            disp_max: 1.0,
            clipped: false,
            activity: 0.0,
            has_data: false,
        }
    }

    fn decay(&mut self) {
        self.rms *= 0.85;
        self.peak *= 0.88;
        self.disp_peak = (self.disp_peak * 0.94).max(0.25);
        self.activity *= 0.84;
        if self.activity < 0.01 {
            self.activity = 0.0;
        }
        self.clipped = false;
        if self.spec.kind == ProbeKind::Audio {
            for p in &mut self.points {
                *p *= 0.82;
            }
        }
    }

    fn ingest_channel(&mut self, interleaved: &[f32], stride: usize, chan: usize) {
        let frames = interleaved.len() / stride.max(1);
        if frames == 0 || chan >= stride {
            return;
        }
        let mut sum_sq = 0.0_f64;
        let mut peak = 0.0_f32;
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        let mut last = 0.0_f32;

        for f in 0..frames {
            let s = interleaved[f * stride + chan];
            let s = if s.is_finite() { s } else { 0.0 };
            sum_sq += f64::from(s) * f64::from(s);
            peak = peak.max(s.abs());
            min_v = min_v.min(s);
            max_v = max_v.max(s);
            last = s;
        }

        let rms = (sum_sq / frames as f64).sqrt() as f32;
        let first_sample = !self.has_data;
        self.rms = self.rms * 0.45 + rms * 0.55;
        self.peak = self.peak * 0.50 + peak * 0.50;
        self.disp_peak = if peak > self.disp_peak {
            peak
        } else {
            self.disp_peak * 0.96 + peak * 0.04
        };
        self.last = last;
        self.has_data = true;

        match self.spec.kind {
            ProbeKind::Audio => {
                self.min_val = if first_sample {
                    min_v
                } else {
                    self.min_val * 0.92 + min_v * 0.08
                };
                self.max_val = if first_sample {
                    max_v
                } else {
                    self.max_val * 0.92 + max_v * 0.08
                };
                self.clipped = peak > 1.0;
                let db = if self.rms > 1e-5 {
                    20.0 * self.rms.log10()
                } else {
                    -96.0
                };
                let target_act = ((db + 54.0) / 48.0).clamp(0.0, 1.0);
                self.activity = self.activity * 0.6 + target_act * 0.4;

                // Triggered / phase-stabilized mini-scope slice across the latest chunk.
                let span = frames.min(256);
                let base = frames - span;
                let mut start = base;
                let search_end = (base + span / 2).min(frames.saturating_sub(2));
                for f in (base + 1)..search_end {
                    let prev = interleaved[(f - 1) * stride + chan];
                    let curr = interleaved[f * stride + chan];
                    if prev <= 0.0 && curr > 0.0 {
                        start = f;
                        break;
                    }
                }
                let avail = frames - start;
                for (i, dst) in self.points.iter_mut().enumerate() {
                    let off = (i * avail) / SPARKLINE_POINTS;
                    let sample = interleaved[(start + off).min(frames - 1) * stride + chan];
                    *dst = if sample.is_finite() { sample } else { 0.0 };
                }
            }
            ProbeKind::Mod => {
                self.clipped = false;
                if first_sample {
                    for h in &mut self.history {
                        *h = last;
                    }
                } else {
                    if self.history.len() >= SPARKLINE_POINTS {
                        self.history.pop_front();
                    }
                    self.history.push_back(last);
                }
                let mut win_min = f32::INFINITY;
                let mut win_max = f32::NEG_INFINITY;
                for (dst, &src) in self.points.iter_mut().zip(self.history.iter()) {
                    *dst = src;
                    win_min = win_min.min(src);
                    win_max = win_max.max(src);
                }
                if !win_min.is_finite() || !win_max.is_finite() {
                    win_min = last;
                    win_max = last;
                }
                self.min_val = win_min;
                self.max_val = win_max;
                if first_sample {
                    self.disp_min = win_min;
                    self.disp_max = win_max;
                } else {
                    // Fast expand so peaks never clip; very slow release so scrolling LFOs
                    // stay vertically rock-steady without Y-axis vibration.
                    self.disp_min = if win_min < self.disp_min {
                        win_min
                    } else {
                        self.disp_min * 0.992 + win_min * 0.008
                    };
                    self.disp_max = if win_max > self.disp_max {
                        win_max
                    } else {
                        self.disp_max * 0.992 + win_max * 0.008
                    };
                }
                let swing = (self.max_val - self.min_val).abs();
                let target_act = if swing > 1e-4 {
                    (0.35 + (swing / (self.max_val.abs().max(1.0))).min(0.65)).clamp(0.0, 1.0)
                } else if last.abs() > 1e-5 {
                    0.35
                } else {
                    0.08
                };
                self.activity = self.activity * 0.7 + target_act * 0.3;
            }
        }
    }
}

/// UI-thread runner for the active effect's shadow probe engine.
pub(crate) struct LiveProbeRuntime {
    slot_id: u64,
    engine: Option<Engine>,
    channels: usize,
    heavy: bool,
    pub(crate) readouts: Vec<ProbeReadout>,
    pub(crate) param_annots: Vec<ParamAnnotation>,
    pub(crate) preset_annots: Vec<PresetAnnotation>,
    scratch: Vec<f32>,
    last_dry_seq: u64,
    last_step: Instant,
    dry_l_buf: Vec<f32>,
    dry_r_buf: Vec<f32>,
}

impl LiveProbeRuntime {
    pub(crate) fn empty() -> Self {
        Self {
            slot_id: 0,
            engine: None,
            channels: 2,
            heavy: false,
            readouts: Vec::new(),
            param_annots: Vec::new(),
            preset_annots: Vec::new(),
            scratch: Vec::new(),
            last_dry_seq: 0,
            last_step: Instant::now(),
            dry_l_buf: Vec::new(),
            dry_r_buf: Vec::new(),
        }
    }

    pub(crate) fn slot_id(&self) -> u64 {
        self.slot_id
    }

    pub(crate) fn load(&mut self, slot_id: u64, compiled: &CompiledProbe) {
        self.slot_id = slot_id;
        self.heavy = compiled.heavy;
        self.param_annots.clone_from(&compiled.param_annots);
        self.preset_annots.clone_from(&compiled.preset_annots);
        self.readouts = compiled
            .specs
            .iter()
            .cloned()
            .map(ProbeReadout::new)
            .collect();
        self.channels = 2 + compiled.specs.len();
        self.engine = compiled.program.clone().map(Engine::new);
        self.last_dry_seq = 0;
        self.last_step = Instant::now();
    }

    pub(crate) fn clear(&mut self) {
        self.slot_id = 0;
        self.engine = None;
        self.readouts.clear();
        self.param_annots.clear();
        self.preset_annots.clear();
    }

    /// Steps the shadow probe engine on newly arrived dry audio frames from telemetry.
    pub(crate) fn update_from_telemetry(
        &mut self,
        telemetry: &crate::telemetry::TelemetryAnalyzer,
        param_values: &[f32],
        effect_active: bool,
        playing: bool,
    ) {
        if self.readouts.is_empty() {
            return;
        }
        let Some(engine) = &mut self.engine else {
            return;
        };

        // Always keep parameters synced with the active Rack effect.
        for (idx, &val) in param_values.iter().enumerate() {
            engine.set_parameter(idx, val);
        }

        if !playing || !effect_active {
            for r in &mut self.readouts {
                r.decay();
            }
            self.last_dry_seq = telemetry.total_frames_received;
            return;
        }

        // Throttle heavy graphs (~15 Hz, 256 frames) so the UI thread stays locked at 60 fps.
        let min_interval = if self.heavy {
            Duration::from_millis(65)
        } else {
            Duration::from_millis(16)
        };
        if self.last_step.elapsed() < min_interval {
            return;
        }
        let max_frames = if self.heavy { 256 } else { 1024 };
        let copied = telemetry.copy_dry_since(
            self.last_dry_seq,
            max_frames,
            &mut self.dry_l_buf,
            &mut self.dry_r_buf,
        );
        self.last_dry_seq = telemetry.total_frames_received;
        if copied == 0 {
            return;
        }
        self.last_step = Instant::now();

        let stride = self.channels;
        self.scratch.resize(copied * stride, 0.0);
        for f in 0..copied {
            let base = f * stride;
            self.scratch[base] = self.dry_l_buf[f];
            self.scratch[base + 1] = self.dry_r_buf[f];
            for ch in 2..stride {
                self.scratch[base + ch] = 0.0;
            }
        }

        engine.run(&mut self.scratch);

        for (i, readout) in self.readouts.iter_mut().enumerate() {
            readout.ingest_channel(&self.scratch, stride, 2 + i);
        }
    }

    pub(crate) fn readout_for_line(&self, line: usize) -> Option<&ProbeReadout> {
        self.readouts.iter().find(|r| r.spec.line == line)
    }

    pub(crate) fn param_for_line(&self, line: usize) -> Option<&ParamAnnotation> {
        self.param_annots.iter().find(|p| p.line == line)
    }

    pub(crate) fn preset_for_line(&self, line: usize) -> Option<&PresetAnnotation> {
        self.preset_annots.iter().find(|p| p.line == line)
    }
}

/// Compiles a shadow probe bundle from Lua source on the background worker thread.
///
/// Any instrumentation failure degrades gracefully to `program = None` so live view can never
/// break normal script compilation.
pub(crate) fn build_compiled_probe(source: &str, sample_rate: u32, heavy: bool) -> CompiledProbe {
    let lines: Vec<&str> = source.lines().collect();
    let preset_annots = extract_preset_annotations(&lines);
    let (instrumented, specs, param_annots) = instrument_lua_for_probes(source);
    if specs.is_empty() {
        return CompiledProbe {
            specs,
            param_annots,
            preset_annots,
            program: None,
            heavy,
        };
    }
    let channels = 2 + specs.len();
    let program = Plugin::load(&instrumented)
        .ok()
        .and_then(|plugin| plugin.build(sample_rate, channels).ok());
    CompiledProbe {
        specs,
        param_annots,
        preset_annots,
        program,
        heavy,
    }
}

/// Scans `source` for `param.*` declarations and `g.*` DSP assignments, returning
/// `(instrumented_lua, probe_specs, param_annotations)`.
pub(crate) fn instrument_lua_for_probes(
    source: &str,
) -> (String, Vec<ProbeSpec>, Vec<ParamAnnotation>) {
    let lines: Vec<&str> = source.lines().collect();
    let param_annots = extract_param_annotations(&lines);

    let mut specs: Vec<ProbeSpec> = Vec::new();
    let mut insertions: Vec<(usize, String)> = Vec::new();
    let mut control_vars: HashSet<String> = HashSet::new();
    let mut in_block_comment = false;
    let mut brace_depth = 0i32;

    let mut idx = 0usize;
    while idx < lines.len() && specs.len() < MAX_PROBES {
        let line = lines[idx];
        let trimmed = line.trim();

        if in_block_comment {
            if trimmed.contains("]]") {
                in_block_comment = false;
            }
            idx += 1;
            continue;
        }
        if trimmed.starts_with("--[[") {
            if !trimmed.contains("]]") {
                in_block_comment = true;
            }
            idx += 1;
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with("--") {
            idx += 1;
            continue;
        }

        if brace_depth == 0 {
            if let Some((target_expr, label)) = parse_probe_target(trimmed) {
                let end_idx = find_balanced_stmt_end(&lines, idx);
                let stmt_text = join_code_range(&lines, idx, end_idx);
                if let Some(prim) = detect_graph_primitive(&stmt_text) {
                    let slot = specs.len() + 1;
                    let kind = classify_probe_kind(&label, &prim, &stmt_text, &control_vars);
                    if is_valid_lua_ident(&label) {
                        if kind == ProbeKind::Mod {
                            control_vars.insert(label.clone());
                        } else {
                            control_vars.remove(&label);
                        }
                    }
                    specs.push(ProbeSpec {
                        slot,
                        line: idx + 1,
                        label,
                        prim,
                        kind,
                    });
                    insertions.push((end_idx, format!("__rackkit_probe({slot}, {target_expr})")));
                } else if is_valid_lua_ident(&label)
                    && is_control_scalar_assignment(&stmt_text, &control_vars)
                {
                    control_vars.insert(label);
                } else if is_valid_lua_ident(&label) {
                    control_vars.remove(&label);
                }
                for l in &lines[idx..=end_idx] {
                    brace_depth = (brace_depth + line_bracket_delta(l)).max(0);
                }
                idx = end_idx + 1;
                continue;
            }
        }

        brace_depth = (brace_depth + line_bracket_delta(line)).max(0);
        idx += 1;
    }

    if specs.is_empty() {
        return (source.to_string(), specs, param_annots);
    }

    let mut out = String::with_capacity(source.len() + 512);
    out.push_str(
        "local __rk_probes = nil\n\
         local function __rackkit_probe(i, s)\n\
           if __rk_probes and __rk_probes[i] == nil and (type(s) == \"number\" or (type(s) == \"table\" and (s.__n ~= nil or s.__p ~= nil))) then\n\
             __rk_probes[i] = s\n\
           end\n\
           return s\n\
         end\n",
    );

    let mut ins_cursor = 0usize;
    for (line_idx, line) in lines.iter().enumerate() {
        out.push_str(line);
        out.push('\n');
        while ins_cursor < insertions.len() && insertions[ins_cursor].0 == line_idx {
            out.push_str(&insertions[ins_cursor].1);
            out.push('\n');
            ins_cursor += 1;
        }
    }

    let probe_count = specs.len();
    out.push_str(&format!(
        "\nlocal __rk_orig_build = build\n\
         function build(g, ctx)\n\
           if ctx.channels == 2 then\n\
             __rk_probes = nil\n\
             return __rk_orig_build(g, ctx)\n\
           end\n\
           __rk_probes = {{}}\n\
           local __rk_out = __rk_orig_build(g, {{ sampleRate = ctx.sampleRate, channels = 2 }})\n\
           local __rk_res = {{ [0] = __rk_out[0], [1] = __rk_out[1] }}\n\
           for __rk_i = 1, {probe_count} do\n\
             __rk_res[1 + __rk_i] = __rk_probes[__rk_i] or 0\n\
           end\n\
           __rk_probes = nil\n\
           return __rk_res\n\
         end\n"
    ));

    (out, specs, param_annots)
}

/// Finds `local <var> = param.(number|toggle|choice) { ... }` lines and extracts their `id`.
fn extract_param_annotations(lines: &[&str]) -> Vec<ParamAnnotation> {
    let mut annots = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let code = strip_line_comment(line).trim();
        let Some(rest) = code.strip_prefix("local ") else {
            continue;
        };
        let Some((_, rhs)) = rest.split_once('=') else {
            continue;
        };
        let rhs = rhs.trim();
        if !(rhs.starts_with("param.number")
            || rhs.starts_with("param.toggle")
            || rhs.starts_with("param.choice"))
        {
            continue;
        }
        let end_idx = find_balanced_stmt_end(lines, idx);
        let stmt = join_code_range(lines, idx, end_idx);
        if let Some(id) = extract_lua_string_field(&stmt, "id") {
            annots.push(ParamAnnotation {
                line: idx + 1,
                param_id: id,
            });
        }
    }
    annots
}

/// Finds `{ name = "...", values = { ... } }` entries inside a `presets { ... }` block.
fn extract_preset_annotations(lines: &[&str]) -> Vec<PresetAnnotation> {
    let mut annots = Vec::new();
    let mut idx = 0usize;
    while idx < lines.len() {
        let trimmed = strip_line_comment(lines[idx]).trim();
        if trimmed.starts_with("presets") && trimmed.contains('{') {
            let end_idx = find_balanced_stmt_end(lines, idx);
            for (offset, line) in lines[idx..=end_idx].iter().enumerate() {
                let code = strip_line_comment(line);
                if code.contains("values") {
                    if let Some(name) = extract_lua_string_field(code, "name") {
                        annots.push(PresetAnnotation {
                            line: idx + offset + 1,
                            name,
                        });
                    }
                }
            }
            idx = end_idx + 1;
            continue;
        }
        idx += 1;
    }
    annots
}

/// Parses a single-line assignment header: `local <ident> = ...`, `<ident> = ...`, or `out[ch] = ...`.
fn parse_probe_target(trimmed: &str) -> Option<(String, String)> {
    let code = strip_line_comment(trimmed).trim();
    if code.starts_with("local function ")
        || code.starts_with("function ")
        || code.starts_with("if ")
        || code.starts_with("for ")
        || code.starts_with("while ")
        || code.starts_with("return ")
    {
        return None;
    }

    if let Some(rest) = code.strip_prefix("local ") {
        let (lhs, rhs) = rest.split_once('=')?;
        if rhs.starts_with('=') {
            return None;
        }
        let ident = lhs.trim();
        if is_valid_lua_ident(ident) {
            return Some((ident.to_string(), ident.to_string()));
        }
        return None;
    }

    let (lhs, rhs) = code.split_once('=')?;
    if rhs.starts_with('=') {
        return None;
    }
    let lhs = lhs.trim();
    if is_valid_lua_ident(lhs) {
        return Some((lhs.to_string(), lhs.to_string()));
    }
    if lhs.starts_with("out[") && lhs.ends_with(']') && !lhs.contains(',') {
        return Some((lhs.to_string(), lhs.to_string()));
    }
    None
}

/// Finds the last line index where `{}` and `()` opened on `start_idx` balance back to 0.
/// If `start_idx` ends with `=` (multiline RHS starting on the next line), advances onto it first.
fn find_balanced_stmt_end(lines: &[&str], start_idx: usize) -> usize {
    let mut idx = start_idx;
    if strip_line_comment(lines[idx]).trim_end().ends_with('=') && idx + 1 < lines.len() {
        idx += 1;
    }
    let mut depth = 0i32;
    while idx < lines.len() {
        depth += line_bracket_delta(lines[idx]);
        if depth <= 0 {
            return idx;
        }
        idx += 1;
    }
    start_idx
}

fn line_bracket_delta(line: &str) -> i32 {
    let code = strip_line_comment(line);
    let mut depth = 0i32;
    let mut in_str: Option<char> = None;
    let mut escaped = false;
    for ch in code.chars() {
        if let Some(q) = in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_str = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_str = Some(ch),
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn join_code_range(lines: &[&str], start: usize, end: usize) -> String {
    let mut out = String::new();
    for line in &lines[start..=end.min(lines.len().saturating_sub(1))] {
        out.push_str(strip_line_comment(line));
        out.push(' ');
    }
    out
}

fn detect_graph_primitive(stmt: &str) -> Option<String> {
    let (_, rhs) = stmt.split_once('=')?;
    // Skip Lua table constructors (e.g. `local wet = { g.add(...), g.sub(...) }`), which are not nodes.
    if rhs.trim_start().starts_with('{') {
        return None;
    }
    let bytes = rhs.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == b'g'
            && bytes[i + 1] == b'.'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i + 2;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let prim = &rhs[start..end];
            if !prim.is_empty() && prim != "tapIn" {
                return Some(prim.to_string());
            }
        }
        i += 1;
    }
    None
}

fn classify_probe_kind(
    label: &str,
    prim: &str,
    stmt: &str,
    control_vars: &HashSet<String>,
) -> ProbeKind {
    if matches!(prim, "lfo" | "envelope") {
        return ProbeKind::Mod;
    }
    // Audio-only DSP processors always output audio streams.
    if matches!(
        prim,
        "biquad"
            | "delay"
            | "tap"
            | "softclip"
            | "allpass1"
            | "onepole"
            | "gain"
            | "sanitise"
            | "input"
            | "noise"
            | "tapOut"
            | "nlms"
            | "spectral"
    ) {
        return ProbeKind::Audio;
    }
    // Purely control-rate math derived from parameters, constants, and other modulation
    // signals (e.g. crossover frequencies in Hz, octave spans, dB offsets, detector gates)
    // is never an audio waveform and should not clip against ±1.0.
    if rhs_uses_only_control_vars(stmt, control_vars, true) {
        return ProbeKind::Mod;
    }
    // Control/modulation math and LFO blends (`g.mul`, `g.add`, `g.math`, `g.crossfade`, etc.).
    let lower = label.to_ascii_lowercase();
    if lower.contains("lfo")
        || lower.contains("env")
        || lower.contains("sweep")
        || lower.contains("offset")
        || lower.contains("travel")
        || lower.contains("cutoff")
        || lower.contains("freq")
        || lower.contains("hz")
        || lower.contains("rate")
        || lower.contains("phase")
        || lower.contains("time")
        || lower.contains("delay_s")
        || lower.contains("db")
        || lower.contains("gain")
        || lower.contains("headroom")
        || lower.contains("depth")
        || lower.contains("amount")
        || lower.contains("ratio")
        || lower.contains("step")
        || lower.contains("coeff")
        || lower.contains("win")
        || lower.contains("share")
        || lower.contains("keep")
        || lower.contains("drive")
        || lower.contains("stereoback")
        || lower.contains("mod")
        || lower.contains("pitch")
        || lower.contains("speed")
        || lower.contains("turn")
        || lower.contains("want")
        || lower.contains("held")
        || lower.contains("down")
    {
        return ProbeKind::Mod;
    }
    ProbeKind::Audio
}

/// Returns true if a non-graph assignment defines a parameter handle (`param.*`) or a pure
/// scalar control constant (e.g. `local EPS = 1e-5`, `local maxHz = ctx.sampleRate * 0.45`).
fn is_control_scalar_assignment(stmt: &str, control_vars: &HashSet<String>) -> bool {
    let Some((_, rhs)) = stmt.split_once('=') else {
        return false;
    };
    let rhs = rhs.trim();
    if rhs.starts_with("param.number")
        || rhs.starts_with("param.toggle")
        || rhs.starts_with("param.choice")
    {
        return true;
    }
    if rhs.starts_with('{') || rhs.contains("function") {
        return false;
    }
    rhs_uses_only_control_vars(stmt, control_vars, false)
}

/// Checks whether all value identifiers on the RHS of `stmt` belong to `control_vars`
/// (ignoring `g`, `ctx`, `math`, Lua keywords, string literals, `.field` accesses, and
/// `key =` table field names). When `require_var` is true, at least one identifier from
/// `control_vars` must appear so bare expressions don't match accidentally.
fn rhs_uses_only_control_vars(
    stmt: &str,
    control_vars: &HashSet<String>,
    require_var: bool,
) -> bool {
    let Some((_, rhs)) = stmt.split_once('=') else {
        return false;
    };
    let bytes = rhs.as_bytes();
    let mut i = 0usize;
    let mut found_control = false;
    let mut in_str: Option<u8> = None;
    let mut escaped = false;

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
        if b == b'"' || b == b'\'' {
            in_str = Some(b);
            i += 1;
            continue;
        }
        if b.is_ascii_digit() {
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                if (bytes[i] == b'e' || bytes[i] == b'E')
                    && i + 1 < bytes.len()
                    && (bytes[i + 1] == b'+' || bytes[i + 1] == b'-')
                {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            let preceded_by_dot = start > 0 && bytes[start - 1] == b'.';
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if preceded_by_dot {
                continue;
            }
            let ident = &rhs[start..i];
            let mut look = i;
            while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            let is_table_key =
                look < bytes.len() && bytes[look] == b'=' && bytes.get(look + 1) != Some(&b'=');
            if is_table_key {
                continue;
            }
            if matches!(
                ident,
                "g" | "ctx" | "math" | "and" | "or" | "not" | "true" | "false" | "nil"
            ) {
                continue;
            }
            if control_vars.contains(ident) {
                found_control = true;
            } else {
                return false;
            }
            continue;
        }
        i += 1;
    }

    !require_var || found_control
}

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str: Option<u8> = None;
    let mut escaped = false;
    let mut i = 0usize;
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
        if b == b'"' || b == b'\'' {
            in_str = Some(b);
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn extract_lua_string_field(stmt: &str, field: &str) -> Option<String> {
    let mut rest = stmt;
    while let Some(pos) = rest.find(field) {
        let before_ok = pos == 0
            || !rest.as_bytes()[pos - 1].is_ascii_alphanumeric()
                && rest.as_bytes()[pos - 1] != b'_';
        let after = &rest[pos + field.len()..];
        let trimmed = after.trim_start();
        if before_ok && trimmed.starts_with('=') {
            let val = trimmed[1..].trim_start();
            let quote = val.chars().next()?;
            if quote == '"' || quote == '\'' {
                let inner = &val[1..];
                if let Some(end) = inner.find(quote) {
                    return Some(inner[..end].to_string());
                }
            }
        }
        rest = after;
    }
    None
}

fn is_valid_lua_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Formats a compact human-readable scalar value for inline modulation probes.
pub(crate) fn format_probe_scalar(val: f32) -> String {
    let abs = val.abs();
    if abs >= 1000.0 {
        format!("{:.2}k", val / 1000.0)
    } else if abs >= 100.0 {
        format!("{val:.0}")
    } else if abs >= 10.0 {
        format!("{val:.1}")
    } else {
        format!("{val:+.2}")
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn instruments_and_runs_all_bundled_effects_cleanly() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let effects_dir = root.join("effects");
        let mut count = 0usize;

        for entry in std::fs::read_dir(&effects_dir).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "lua") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let compiled = build_compiled_probe(&src, 44_100, false);
            assert!(
                !compiled.specs.is_empty(),
                "{} produced zero probes",
                path.display()
            );
            assert!(
                !compiled.param_annots.is_empty(),
                "{} produced zero param annotations",
                path.display()
            );
            let (inst, specs, _) = instrument_lua_for_probes(&src);
            let prog = compiled.program.as_ref().unwrap_or_else(|| {
                let err = Plugin::load(&inst)
                    .and_then(|p| p.build(44_100, 2 + specs.len()).map(|_| ()))
                    .unwrap_err();
                panic!("{} failed to compile shadow probe: {err}", path.display())
            });
            assert_eq!(prog.channels(), 2 + compiled.specs.len());

            // Run 256 stereo frames through the shadow probe engine and confirm all finite.
            let mut engine = Engine::new(prog.clone());
            let stride = prog.channels();
            let mut buf = vec![0.0_f32; 256 * stride];
            for f in 0..256 {
                let s = (2.0 * std::f32::consts::PI * 440.0 * f as f32 / 44_100.0).sin() * 0.5;
                buf[f * stride] = s;
                buf[f * stride + 1] = s;
            }
            engine.run(&mut buf);
            assert!(
                buf.iter().all(|v| v.is_finite()),
                "{} emitted non-finite probe output",
                path.display()
            );
            count += 1;
        }
        assert!(count >= 14, "expected all 14 bundled effects, got {count}");
    }

    #[test]
    fn classifies_control_rate_math_as_mod_regardless_of_variable_name() {
        let src = r#"
plugin { id = "t.ctrl", name = "Ctrl", version = "1.0.0" }
local low = param.number { id = "low", name = "Low", min = 60, max = 400, default = 160 }
local high = param.number { id = "high", name = "High", min = 2000, max = 12000, default = 5500 }
local MAX_FRAC = 0.45
function build(g, ctx)
  local left = g.input(0)
  local maxHz = ctx.sampleRate * MAX_FRAC
  local f4 = g.min(high, maxHz)
  local f0 = g.min(low, g.mul(f4, 0.25))
  local logLo = g.math { input = f0, fn = "log2" }
  local span = g.sub(g.math { input = f4, fn = "log2" }, logLo)
  local f1 = g.mul(f0, g.math { input = g.mul(span, 0.25), fn = "exp2" })
  local shaped = g.biquad { input = left, kind = "lowpass", freq = f1, q = 0.707 }
  local mixed = g.mul(g.add(left, shaped), 0.5)
  return { [0] = mixed }
end
"#;
        let (_, specs, _) = instrument_lua_for_probes(src);

        let kind_of = |name: &str| {
            specs
                .iter()
                .find(|s| s.label == name)
                .unwrap_or_else(|| panic!("missing probe for {name}"))
                .kind
        };

        for ctrl in ["f4", "f0", "logLo", "span", "f1"] {
            assert_eq!(kind_of(ctrl), ProbeKind::Mod, "{ctrl} should be Mod");
        }
        for audio in ["shaped", "mixed"] {
            assert_eq!(kind_of(audio), ProbeKind::Audio, "{audio} should be Audio");
        }
    }
}
