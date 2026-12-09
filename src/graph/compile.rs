// SPDX-License-Identifier: MPL-2.0

//! From a graph to a program: the checks that refuse a graph, the order its nodes run in,
//! and each node lowered to instructions.

use super::program::{Instr, Op, Program};
use super::spectral::{
    NlmsSpec, SpectralMode, SpectralSpec, MAX_NLMS_TAPS, MAX_SPECTRAL_NODES, MAX_TOTAL_NLMS_TAPS,
    SPECTRAL_SIZES,
};
use super::{
    Arg, Edge, Graph, Node, Prim, BIQUAD_KINDS, BLOCK, CONTROL_PERIOD, LOOP_CEILING, MATH_FNS,
    MAX_AUDIO_NODES, MAX_DELAY_SAMPLES, MAX_NODES, NOISE_SEEDS,
};
use std::collections::HashMap;

/// A slot while the program is put together: fixed in the bus already, or the result of an
/// instruction whose place is known only at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Fixed(usize),
    Result(usize),
}

struct Pending {
    op: Op,
    a: Slot,
    b: Slot,
    c: Slot,
    state: usize,
    aux: u32,
    control: bool,
}

/// Checks `graph` and arranges it into a program, or says everything that is wrong with it.
///
/// # Errors
/// Gives every reason the graph is refused: a node that is not wired right, a loop with no
/// delay in it, more nodes or more delay than the limits allow.
#[expect(
    clippy::too_many_lines,
    reason = "the checks, in the order a graph is refused by"
)]
pub fn compile(graph: &Graph) -> Result<Program, Vec<String>> {
    let mut errors = Vec::new();
    let n = graph.nodes.len();
    if n > MAX_NODES {
        errors.push(format!("the graph has {n} nodes; {MAX_NODES} is the most"));
    }
    for (index, node) in graph.nodes.iter().enumerate() {
        check_node(graph, index, node, &mut errors);
    }
    // every feedback name once on each side
    let mut taps: HashMap<&str, (usize, usize)> = HashMap::new();
    for node in &graph.nodes {
        if let (Prim::TapIn | Prim::TapOut, Some(name)) = (node.prim, node.text("name")) {
            let entry = taps.entry(name).or_default();
            if node.prim == Prim::TapIn {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
    }
    let mut names: Vec<_> = taps.into_iter().collect();
    names.sort_unstable();
    for (name, (ins, outs)) in names {
        if ins != 1 || outs != 1 {
            errors.push(format!(
                "feedback \"{name}\" has {ins} tapIn and {outs} tapOut; each name needs one of each"
            ));
        }
    }
    let delay: f32 = graph
        .nodes
        .iter()
        .filter(|node| node.prim == Prim::Delay)
        .filter_map(|node| node.number("maxTime"))
        .sum();
    if delay > MAX_DELAY_SAMPLES {
        errors.push(format!(
            "the graph asks for {delay} samples of delay memory; {MAX_DELAY_SAMPLES} is the most"
        ));
    }
    let nlms_taps: usize = graph
        .nodes
        .iter()
        .filter(|node| node.prim == Prim::Nlms)
        .map(|node| node.number("taps").unwrap_or(32.0).max(0.0) as usize)
        .sum();
    if nlms_taps > MAX_TOTAL_NLMS_TAPS {
        errors.push(format!(
            "the graph asks for {nlms_taps} total nlms taps; {MAX_TOTAL_NLMS_TAPS} is the most"
        ));
    }
    let spectral_count = graph
        .nodes
        .iter()
        .filter(|node| node.prim == Prim::Spectral)
        .count();
    if spectral_count > MAX_SPECTRAL_NODES {
        errors.push(format!(
            "the graph has {spectral_count} spectral nodes; {MAX_SPECTRAL_NODES} is the most"
        ));
    }
    if graph.outputs.len() != graph.channels {
        errors.push(format!(
            "build returned {} channels for a stream of {}",
            graph.outputs.len(),
            graph.channels
        ));
    }
    for (channel, out) in graph.outputs.iter().enumerate() {
        match out {
            Edge::Node(i) if *i >= n => errors.push(format!(
                "channel {channel} leaves by a node that is not there"
            )),
            Edge::Node(i) if graph.nodes[*i].prim == Prim::TapIn => {
                errors.push(format!(
                    "channel {channel} leaves by a tapIn, which gives nothing"
                ));
            }
            _ => {}
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    // what each node needs worked out before it this frame. A delay reads its line and a
    // tapOut its pair's last value, so neither waits for what is written into them: that is
    // what lets a loop go round.
    let needs = |index: usize| -> Vec<usize> {
        let node = &graph.nodes[index];
        node.edges
            .iter()
            .filter(|(key, _)| !(node.prim == Prim::Delay && key == "input"))
            .filter_map(|(_, edge)| match edge {
                Edge::Node(i) => Some(*i),
                Edge::Const(_) => None,
            })
            .collect()
    };
    let mut order = Vec::with_capacity(n);
    let mut placed = vec![false; n];
    // a tapIn only writes: it goes to the end of the frame with the delay lines' writes
    let writers: Vec<usize> = (0..n)
        .filter(|i| graph.nodes[*i].prim == Prim::TapIn)
        .collect();
    for &w in &writers {
        placed[w] = true;
    }
    loop {
        let before = order.len();
        for index in 0..n {
            if !placed[index]
                && needs(index)
                    .iter()
                    .all(|d| placed[*d] && graph.nodes[*d].prim != Prim::TapIn)
            {
                placed[index] = true;
                order.push(index);
            }
        }
        if order.len() == before {
            break;
        }
    }
    for index in 0..n {
        if needs(index)
            .iter()
            .any(|d| graph.nodes[*d].prim == Prim::TapIn)
        {
            errors.push(format!(
                "node {index} reads a tapIn, which gives nothing; read its tapOut"
            ));
        }
    }
    if order.len() + writers.len() < n && errors.is_empty() {
        let stuck: Vec<String> = (0..n)
            .filter(|i| !placed[*i])
            .map(|i| i.to_string())
            .collect();
        errors.push(format!(
            "nodes {} loop back on themselves with no delay line or feedback pair in the loop",
            stuck.join(", ")
        ));
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    // a node fed only by parameters, numbers and other such nodes runs once per control tick
    let mut control = vec![false; n];
    for &index in &order {
        let node = &graph.nodes[index];
        control[index] = match node.prim {
            Prim::Param => true,
            Prim::Input => false,
            prim if prim.stateful() => false,
            _ => node.edges.iter().all(|(_, edge)| match edge {
                Edge::Const(_) => true,
                Edge::Node(i) => control[*i],
            }),
        };
    }
    let audio_nodes = control.iter().filter(|is_ctrl| !**is_ctrl).count();
    if audio_nodes > MAX_AUDIO_NODES {
        return Err(vec![format!(
            "the graph has {audio_nodes} audio-rate nodes; {MAX_AUDIO_NODES} is the most"
        )]);
    }
    Ok(lower(graph, &order, &writers, &control))
}

fn check_node(graph: &Graph, index: usize, node: &Node, errors: &mut Vec<String>) {
    let prim = node.prim;
    let at = format!("node {index} ({})", prim.name());
    let known = |key: &str| prim.edge_keys().contains(&key) || prim.const_keys().contains(&key);
    for key in node
        .edges
        .iter()
        .map(|(k, _)| k)
        .chain(node.consts.iter().map(|(k, _)| k))
    {
        if !known(key) {
            errors.push(format!("{at}: unknown option \"{key}\""));
        }
    }
    for key in prim.edge_keys().iter().chain(prim.const_keys()) {
        let given =
            node.edges.iter().any(|(k, _)| k == key) || node.consts.iter().any(|(k, _)| k == key);
        if !given && !prim.optional().contains(key) {
            errors.push(format!("{at}: option \"{key}\" is missing"));
        }
    }
    for (key, edge) in &node.edges {
        if prim.const_keys().contains(&key.as_str()) {
            errors.push(format!(
                "{at}: \"{key}\" is fixed when the graph is built: a number or a word, not a node"
            ));
        }
        match edge {
            Edge::Node(i) if *i == index => {
                errors.push(format!("{at}: \"{key}\" reads the node itself"));
            }
            Edge::Node(i) if *i >= graph.nodes.len() => {
                errors.push(format!(
                    "{at}: \"{key}\" reads node {i}, which is not there"
                ));
            }
            _ => {}
        }
    }
    for (key, arg) in &node.consts {
        if prim.edge_keys().contains(&key.as_str()) {
            continue;
        }
        if prim.is_text(key) {
            match (arg, prim.words(key)) {
                (Arg::Text(word), Some(words)) if !words.contains(&word.as_str()) => {
                    errors.push(format!(
                        "{at}: \"{key}\" is \"{word}\"; it is one of {}",
                        words.join(", ")
                    ));
                }
                (Arg::Text(_), _) => {}
                (Arg::Num(_), _) => errors.push(format!("{at}: \"{key}\" is a word, not a number")),
            }
            continue;
        }
        let Arg::Num(value) = arg else {
            errors.push(format!("{at}: \"{key}\" is a number, not a word"));
            continue;
        };
        let whole_below =
            |count: usize| value.fract() == 0.0 && *value >= 0.0 && (*value as usize) < count;
        match (prim, key.as_str()) {
            (Prim::Input, "ch") if !whole_below(graph.channels) => {
                errors.push(format!(
                    "{at}: channel {value} of a stream with {}",
                    graph.channels
                ));
            }
            (Prim::Param, "index") if !whole_below(graph.params.len()) => {
                errors.push(format!("{at}: parameter {value} of {}", graph.params.len()));
            }
            (Prim::Allpass1, "ceiling") if *value <= 0.0 || *value > LOOP_CEILING => {
                errors.push(format!(
                    "{at}: a ceiling of {value}; it is above 0 and at most {LOOP_CEILING}"
                ));
            }
            (Prim::Delay, "maxTime") if value.is_nan() || *value < 1.0 => {
                errors.push(format!(
                    "{at}: a maxTime of {value} samples; it is at least 1"
                ));
            }
            (Prim::Tap, "line") => {
                let delay = whole_below(graph.nodes.len())
                    && graph.nodes[*value as usize].prim == Prim::Delay;
                if !delay {
                    errors.push(format!(
                        "{at}: \"line\" is the handle a g.delay returned, and nothing else"
                    ));
                }
            }
            (Prim::Nlms, "taps")
                if value.is_nan()
                    || value.fract() != 0.0
                    || *value < 1.0
                    || *value > MAX_NLMS_TAPS as f32 =>
            {
                errors.push(format!(
                    "{at}: taps of {value}; it is a whole number from 1 to {MAX_NLMS_TAPS}"
                ));
            }
            (Prim::Nlms, "leak") if value.is_nan() || *value < 0.0 || *value > 0.1 => {
                errors.push(format!("{at}: leak of {value}; it is between 0 and 0.1"));
            }
            (Prim::Spectral, "size")
                if value.is_nan()
                    || value.fract() != 0.0
                    || !SPECTRAL_SIZES.contains(&(*value as usize)) =>
            {
                errors.push(format!(
                    "{at}: size of {value}; it is one of 256, 512, 1024, 2048"
                ));
            }
            _ => {}
        }
    }
}

/// The slot of the constant `value`, added to the pool when it is not in it yet.
fn constant(constants: &mut Vec<f32>, pool_start: usize, value: f32) -> Slot {
    if let Some(at) = constants[pool_start..]
        .iter()
        .position(|c| c.to_bits() == value.to_bits())
    {
        return Slot::Fixed(pool_start + at);
    }
    constants.push(value);
    Slot::Fixed(constants.len() - 1)
}

/// Arranges a checked graph into a program: the control instructions, then the ones that run
/// every frame, then the writes into the delay lines and the feedback pairs.
#[expect(
    clippy::too_many_lines,
    reason = "an arm for each primitive, all in one place"
)]
fn lower(graph: &Graph, order: &[usize], writers: &[usize], control: &[bool]) -> Program {
    let rate = graph.sample_rate.max(1) as f32;
    let mut constants: Vec<f32> = Vec::new();
    let in_slot: Vec<usize> = (0..graph.channels)
        .map(|_| {
            constants.push(0.0);
            constants.len() - 1
        })
        .collect();
    let param_slot: Vec<usize> = graph
        .params
        .iter()
        .map(|p| {
            constants.push(p.default);
            constants.len() - 1
        })
        .collect();
    let pool_start = constants.len();
    let mut pending: Vec<Pending> = Vec::new();
    let mut slot_of: HashMap<usize, Slot> = HashMap::new();
    let mut state_words = 0usize;
    let mut biquad_coeff_count = 0usize;
    let mut biquad_state_count = 0usize;
    let mut biquad_coeff_cache: HashMap<(u32, Slot, Slot, Slot), usize> = HashMap::new();
    let mut db_to_lin_cache: HashMap<Slot, Slot> = HashMap::new();
    let mut tap_state: HashMap<String, usize> = HashMap::new();
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut line_of: HashMap<usize, usize> = HashMap::new();
    let mut nlms_specs: Vec<NlmsSpec> = Vec::new();
    let mut spectral_specs: Vec<SpectralSpec> = Vec::new();
    let mut memory = 0usize;
    let mut writes: Vec<(Op, Edge, usize)> = Vec::new();
    // every read of a delay line: the line, and its time when it is a number
    let mut reads: Vec<(usize, Option<f32>)> = Vec::new();

    // a time in milliseconds as the share of the distance an envelope keeps per frame
    let coefficient = |ms: f32| -> f32 {
        if ms <= 0.0 {
            0.0
        } else {
            (-1.0 / (f64::from(ms) / 1000.0 * f64::from(rate))).exp() as f32
        }
    };
    let zero = constant(&mut constants, pool_start, 0.0);

    for &index in order {
        let node = &graph.nodes[index];
        // the slot an option reads: a constant's, or the result of the node it names
        let slot = |key: &str, otherwise: f32, constants: &mut Vec<f32>| -> Slot {
            match node.edge(key) {
                Some(Edge::Node(i)) => slot_of[&i],
                Some(Edge::Const(v)) => constant(constants, pool_start, v),
                None => constant(constants, pool_start, otherwise),
            }
        };
        let steady = |key: &str| match node.edge(key) {
            Some(Edge::Node(i)) => control[i],
            _ => true,
        };
        let mut state = |words: usize| {
            let at = state_words;
            state_words += words;
            at
        };
        let emit = |pending: &mut Vec<Pending>,
                    op: Op,
                    a: Slot,
                    b: Slot,
                    c: Slot,
                    state: usize,
                    aux: u32,
                    control: bool| {
            pending.push(Pending {
                op,
                a,
                b,
                c,
                state,
                aux,
                control,
            });
            Slot::Result(pending.len() - 1)
        };
        let is_control = control[index];
        let result = match node.prim {
            Prim::Input => Slot::Fixed(in_slot[node.number("ch").unwrap_or(0.0) as usize]),
            Prim::Param => Slot::Fixed(param_slot[node.number("index").unwrap_or(0.0) as usize]),
            Prim::Add | Prim::Sub | Prim::Mul | Prim::Div | Prim::Min | Prim::Max => {
                let op = match node.prim {
                    Prim::Add => Op::Add,
                    Prim::Sub => Op::Sub,
                    Prim::Mul => Op::Mul,
                    Prim::Div => Op::Div,
                    Prim::Min => Op::Min,
                    _ => Op::Max,
                };
                let (a, b) = (
                    slot("a", 0.0, &mut constants),
                    slot("b", 0.0, &mut constants),
                );
                emit(&mut pending, op, a, b, zero, 0, 0, is_control)
            }
            Prim::Crossfade => {
                let (a, b, t) = (
                    slot("a", 0.0, &mut constants),
                    slot("b", 0.0, &mut constants),
                    slot("t", 0.0, &mut constants),
                );
                emit(&mut pending, Op::Crossfade, a, b, t, 0, 0, is_control)
            }
            Prim::Clip => {
                let (a, b, c) = (
                    slot("input", 0.0, &mut constants),
                    slot("min", 0.0, &mut constants),
                    slot("max", 0.0, &mut constants),
                );
                emit(&mut pending, Op::Clip, a, b, c, 0, 0, is_control)
            }
            Prim::Sanitise => {
                let a = slot("input", 0.0, &mut constants);
                emit(&mut pending, Op::Sanitise, a, zero, zero, 0, 0, is_control)
            }
            Prim::Math => {
                let a = slot("input", 0.0, &mut constants);
                let which = MATH_FNS
                    .iter()
                    .position(|f| Some(*f) == node.text("fn"))
                    .unwrap_or(0);
                emit(
                    &mut pending,
                    Op::Math,
                    a,
                    zero,
                    zero,
                    0,
                    which as u32,
                    is_control,
                )
            }
            Prim::Gain => {
                let (a, b) = (
                    slot("input", 0.0, &mut constants),
                    slot("db", 0.0, &mut constants),
                );
                if !is_control && steady("db") {
                    let lin = *db_to_lin_cache.entry(b).or_insert_with(|| {
                        emit(&mut pending, Op::DbToLinear, b, zero, zero, 0, 0, true)
                    });
                    emit(&mut pending, Op::Mul, a, lin, zero, 0, 0, false)
                } else {
                    emit(&mut pending, Op::Gain, a, b, zero, 0, 0, is_control)
                }
            }
            Prim::Softclip => {
                let (a, b) = (
                    slot("input", 0.0, &mut constants),
                    slot("drive", 1.0, &mut constants),
                );
                let knee = constant(
                    &mut constants,
                    pool_start,
                    node.number("knee").unwrap_or(0.0),
                );
                emit(&mut pending, Op::Softclip, a, b, knee, 0, 0, is_control)
            }
            Prim::Onepole => {
                let (a, b) = (
                    slot("input", 0.0, &mut constants),
                    slot("coeff", 0.0, &mut constants),
                );
                let at = state(1);
                emit(&mut pending, Op::Onepole, a, b, zero, at, 0, false)
            }
            Prim::Allpass1 => {
                let (a, b) = (
                    slot("input", 0.0, &mut constants),
                    slot("coeff", 0.0, &mut constants),
                );
                let ceiling = constant(
                    &mut constants,
                    pool_start,
                    node.number("ceiling").unwrap_or(1.0),
                );
                let at = state(2);
                emit(&mut pending, Op::Allpass1, a, b, ceiling, at, 0, false)
            }
            Prim::Biquad => {
                let kind = BIQUAD_KINDS
                    .iter()
                    .position(|k| Some(*k) == node.text("kind"))
                    .unwrap_or(0);
                let matched = u32::from(node.text("design") == Some("matched"));
                let spec = (kind as u32) | (matched << 8);
                // the coefficients follow a slider once per control tick, a signal every frame
                let slow = steady("freq") && steady("q") && steady("gainDb");
                let (f, q, g) = (
                    slot("freq", 1000.0, &mut constants),
                    slot("q", 0.707, &mut constants),
                    slot("gainDb", 0.0, &mut constants),
                );
                let coeff_idx = if slow {
                    *biquad_coeff_cache
                        .entry((spec, f, q, g))
                        .or_insert_with(|| {
                            let idx = biquad_coeff_count;
                            biquad_coeff_count += 1;
                            emit(
                                &mut pending,
                                Op::BiquadCoefficients,
                                f,
                                q,
                                g,
                                idx,
                                spec,
                                true,
                            );
                            idx
                        })
                } else {
                    let idx = biquad_coeff_count;
                    biquad_coeff_count += 1;
                    emit(
                        &mut pending,
                        Op::BiquadCoefficients,
                        f,
                        q,
                        g,
                        idx,
                        spec,
                        false,
                    );
                    idx
                };
                let state_idx = biquad_state_count;
                biquad_state_count += 1;
                let a = slot("input", 0.0, &mut constants);
                emit(
                    &mut pending,
                    Op::Biquad,
                    a,
                    zero,
                    zero,
                    state_idx,
                    coeff_idx as u32,
                    false,
                )
            }
            Prim::Lfo => {
                let op = if node.text("shape") == Some("triangle") {
                    Op::LfoTriangle
                } else {
                    Op::LfoSine
                };
                let (a, b) = (
                    slot("rate", 0.0, &mut constants),
                    slot("phase", 0.0, &mut constants),
                );
                let at = state(1);
                emit(&mut pending, op, a, b, zero, at, 0, false)
            }
            Prim::Envelope => {
                let a = slot("input", 0.0, &mut constants);
                let attack = constant(
                    &mut constants,
                    pool_start,
                    coefficient(node.number("attack").unwrap_or(0.0)),
                );
                let release = constant(
                    &mut constants,
                    pool_start,
                    coefficient(node.number("release").unwrap_or(0.0)),
                );
                let rms = u32::from(node.text("kind") == Some("rms"));
                let at = state(1);
                emit(
                    &mut pending,
                    Op::Envelope,
                    a,
                    attack,
                    release,
                    at,
                    rms,
                    false,
                )
            }
            Prim::Noise => {
                let seed =
                    (node.number("seed").unwrap_or(0.0) as i64).rem_euclid(NOISE_SEEDS) as u32;
                let at = state(1);
                emit(&mut pending, Op::Noise, zero, zero, zero, at, seed, false)
            }
            Prim::Delay => {
                // room for the longest delay asked for plus two frames
                let frames = node.number("maxTime").unwrap_or(1.0).ceil() as usize + 2;
                lines.push((memory, frames));
                memory += frames;
                let line = lines.len() - 1;
                line_of.insert(index, line);
                let op = if node.text("interp") == Some("none") {
                    Op::DelayReadNearest
                } else {
                    Op::DelayReadLinear
                };
                let time = slot("time", 1.0, &mut constants);
                reads.push((line, read_time(node)));
                // the write waits: every reader of the line runs before it, which makes a
                // loop through the line `time` frames long and not one more
                writes.push((
                    Op::DelayWrite,
                    node.edge("input").unwrap_or(Edge::Const(0.0)),
                    line,
                ));
                emit(&mut pending, op, time, zero, zero, line, 0, false)
            }
            Prim::Tap => {
                let line = line_of[&(node.number("line").unwrap_or(0.0) as usize)];
                let op = if node.text("interp") == Some("none") {
                    Op::DelayReadNearest
                } else {
                    Op::DelayReadLinear
                };
                let time = slot("time", 1.0, &mut constants);
                reads.push((line, read_time(node)));
                emit(&mut pending, op, time, zero, zero, line, 0, false)
            }
            Prim::TapOut => {
                let name = node.text("name").unwrap_or("").to_string();
                let at = *tap_state.entry(name).or_insert_with(|| state(1));
                emit(&mut pending, Op::TapRead, zero, zero, zero, at, 0, false)
            }
            Prim::Nlms => {
                let idx = nlms_specs.len();
                nlms_specs.push(NlmsSpec {
                    taps: node.number("taps").unwrap_or(32.0) as usize,
                    leak: node.number("leak").unwrap_or(0.0005),
                });
                let a = slot("input", 0.0, &mut constants);
                let b = slot("ref", 0.0, &mut constants);
                let c = slot("rate", 0.1, &mut constants);
                emit(&mut pending, Op::Nlms, a, b, c, idx, 0, false)
            }
            Prim::Spectral => {
                let idx = spectral_specs.len();
                spectral_specs.push(SpectralSpec {
                    size: node.number("size").unwrap_or(1024.0) as usize,
                    mode: SpectralMode::from_word(node.text("mode")),
                });
                let slow = steady("amount") && steady("focus");
                let amount = slot("amount", 1.0, &mut constants);
                let focus = slot("focus", 0.5, &mut constants);
                emit(
                    &mut pending,
                    Op::SpectralParams,
                    amount,
                    focus,
                    zero,
                    idx,
                    0,
                    slow,
                );
                let a = slot("input", 0.0, &mut constants);
                let b = slot("ref", 0.0, &mut constants);
                emit(&mut pending, Op::Spectral, a, b, zero, idx, 0, false)
            }
            Prim::TapIn => unreachable!("a tapIn is not in the order"),
        };
        slot_of.insert(index, result);
    }
    // a tap is lowered after its delay only when the plug-in made the delay first; the Lua
    // side hands out a line's handle from g.delay, so it always did
    for &index in writers {
        let node = &graph.nodes[index];
        let name = node.text("name").unwrap_or("").to_string();
        let at = *tap_state.entry(name).or_insert_with(|| {
            let at = state_words;
            state_words += 1;
            at
        });
        writes.push((
            Op::TapWrite,
            node.edge("source").unwrap_or(Edge::Const(0.0)),
            at,
        ));
    }
    for (op, source, state) in writes {
        let a = match source {
            Edge::Node(i) => slot_of[&i],
            Edge::Const(v) => constant(&mut constants, pool_start, v),
        };
        pending.push(Pending {
            op,
            a,
            b: zero,
            c: zero,
            state,
            aux: 0,
            control: false,
        });
    }

    // a channel that leaves by a number leaves by that constant's slot
    let outs: Vec<Slot> = graph
        .outputs
        .iter()
        .map(|out| match out {
            Edge::Node(i) => slot_of[i],
            Edge::Const(v) => constant(&mut constants, pool_start, *v),
        })
        .collect();
    // the control instructions first; a stable sort keeps each group in its own order
    let mut final_order: Vec<usize> = (0..pending.len()).collect();
    final_order.sort_by_key(|i| !pending[*i].control);
    let base = constants.len();
    let place = |slot: Slot| match slot {
        Slot::Fixed(at) => at,
        Slot::Result(p) => base + p,
    };
    let mut instrs: Vec<Instr> = final_order
        .iter()
        .map(|&p| {
            let at = &pending[p];
            Instr {
                op: at.op,
                dst: base + p,
                a: place(at.a),
                b: place(at.b),
                c: place(at.c),
                state: at.state,
                aux: at.aux,
            }
        })
        .collect();
    let control_end = pending.iter().filter(|p| p.control).count();
    let total_slots = base + pending.len();
    let (mono_biquads, stereo_biquads) =
        pair_stereo_biquads(&mut instrs, control_end, base, total_slots);
    let block = block_for(&instrs[control_end..], &lines, &reads, !writers.is_empty());
    let out_slot: Vec<usize> = outs.into_iter().map(place).collect();
    let fuse_next = compute_fuse_next(&instrs, control_end, total_slots, &out_slot);
    let ticks_per_second = rate / CONTROL_PERIOD as f32;
    Program {
        instrs,
        control_end,
        constants,
        in_slot,
        param_slot,
        param_step: graph
            .params
            .iter()
            .map(|p| {
                if p.smooth_ms <= 0.0 {
                    1.0
                } else {
                    (1.0 / (ticks_per_second * p.smooth_ms / 1000.0)).clamp(0.0, 1.0)
                }
            })
            .collect(),
        param_default: graph.params.iter().map(|p| p.default).collect(),
        out_slot,
        slots: total_slots,
        state_size: state_words,
        biquad_coeffs: biquad_coeff_count,
        biquads: mono_biquads,
        biquads_stereo: stereo_biquads,
        fuse_next,
        lines,
        memory_size: memory,
        nlms: nlms_specs,
        spectral: spectral_specs,
        sample_rate: graph.sample_rate.max(1),
        block,
    }
}

/// Bus slots read by one instruction.
fn instr_inputs(instr: &Instr) -> (usize, Option<usize>, Option<usize>) {
    match instr.op {
        Op::Sanitise
        | Op::Math
        | Op::DbToLinear
        | Op::Biquad
        | Op::DelayReadLinear
        | Op::DelayReadNearest
        | Op::DelayWrite
        | Op::TapWrite => (instr.a, None, None),
        Op::TapRead | Op::Noise => (0, None, None),
        Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div
        | Op::Min
        | Op::Max
        | Op::Gain
        | Op::Onepole
        | Op::LfoSine
        | Op::LfoTriangle
        | Op::BiquadStereo
        | Op::SpectralParams
        | Op::Spectral => (instr.a, Some(instr.b), None),
        Op::Crossfade
        | Op::Clip
        | Op::Softclip
        | Op::Allpass1
        | Op::BiquadCoefficients
        | Op::Envelope
        | Op::Nlms => (instr.a, Some(instr.b), Some(instr.c)),
    }
}

/// Pairs independent audio-rate `Op::Biquad` instructions sharing a control-rate coefficient set
/// into single `Op::BiquadStereo` instructions via dependency-preserving greedy scheduling.
fn pair_stereo_biquads(
    instrs: &mut Vec<Instr>,
    control_end: usize,
    base: usize,
    total_slots: usize,
) -> (usize, usize) {
    let audio = &instrs[control_end..];
    let write_start = audio
        .iter()
        .position(|i| matches!(i.op, Op::DelayWrite | Op::TapWrite))
        .unwrap_or(audio.len());
    let body = &audio[..write_start];
    let tail = audio[write_start..].to_vec();

    // Mark which body instructions are fused pairs with their immediately preceding param op.
    let mut follows_audio_coeffs = vec![false; body.len()];
    let mut is_param_lead = vec![false; body.len()];
    for i in 0..body.len() {
        if matches!(body[i].op, Op::BiquadCoefficients | Op::SpectralParams) && i + 1 < body.len() {
            is_param_lead[i] = true;
            follows_audio_coeffs[i + 1] = true;
        }
    }

    let mut ready = vec![false; total_slots];
    ready[..base].fill(true);
    for ctrl in &instrs[..control_end] {
        ready[ctrl.dst] = true;
    }

    let is_slot_ready = |instr: &Instr, ready: &[bool]| -> bool {
        let (a, b, c) = instr_inputs(instr);
        ready[a] && b.is_none_or(|s| ready[s]) && c.is_none_or(|s| ready[s])
    };
    let is_unit_ready = |i: usize, ready: &[bool]| -> bool {
        if is_param_lead[i] {
            is_slot_ready(&body[i], ready) && is_slot_ready(&body[i + 1], ready)
        } else {
            is_slot_ready(&body[i], ready)
        }
    };
    let is_pairable_biquad = |i: usize| body[i].op == Op::Biquad && !follows_audio_coeffs[i];

    let mut emitted = vec![false; body.len()];
    let mut remaining = body.len();
    let mut scheduled = Vec::with_capacity(body.len());
    let mut mono_count = 0usize;
    let mut stereo_count = 0usize;

    while remaining > 0 {
        // 1. Prefer pairing two ready control-rate-coeff biquads with matching coeff_idx.
        let mut paired = None;
        'outer: for i in 0..body.len() {
            if emitted[i] || !is_pairable_biquad(i) || !is_slot_ready(&body[i], &ready) {
                continue;
            }
            for j in (i + 1)..body.len() {
                if !emitted[j]
                    && is_pairable_biquad(j)
                    && body[j].aux == body[i].aux
                    && is_slot_ready(&body[j], &ready)
                {
                    paired = Some((i, j));
                    break 'outer;
                }
            }
        }
        if let Some((i, j)) = paired {
            let (il, ir) = (body[i], body[j]);
            scheduled.push(Instr {
                op: Op::BiquadStereo,
                dst: il.dst,
                a: il.a,
                b: ir.a,
                c: ir.dst,
                state: stereo_count,
                aux: il.aux,
            });
            stereo_count += 1;
            emitted[i] = true;
            emitted[j] = true;
            ready[il.dst] = true;
            ready[ir.dst] = true;
            remaining -= 2;
            continue;
        }

        // 2. Otherwise prefer non-biquad ready instructions so sibling channels can catch up.
        let next = (0..body.len())
            .find(|&i| {
                !emitted[i]
                    && !follows_audio_coeffs[i]
                    && !is_pairable_biquad(i)
                    && is_unit_ready(i, &ready)
            })
            .or_else(|| {
                (0..body.len())
                    .find(|&i| !emitted[i] && !follows_audio_coeffs[i] && is_unit_ready(i, &ready))
            })
            .expect("topological body always has a ready instruction");

        if is_param_lead[next] {
            let lead = body[next];
            let mut follower = body[next + 1];
            if follower.op == Op::Biquad {
                follower.state = mono_count;
                mono_count += 1;
            }
            scheduled.push(lead);
            scheduled.push(follower);
            emitted[next] = true;
            emitted[next + 1] = true;
            ready[lead.dst] = true;
            ready[follower.dst] = true;
            remaining -= 2;
        } else {
            let mut inst = body[next];
            if inst.op == Op::Biquad {
                inst.state = mono_count;
                mono_count += 1;
            }
            scheduled.push(inst);
            emitted[next] = true;
            ready[inst.dst] = true;
            remaining -= 1;
        }
    }

    instrs.truncate(control_end);
    instrs.extend(scheduled);
    instrs.extend(tail);
    (mono_count, stereo_count)
}

/// Marks consecutive biquad stages whose intermediate outputs are consumed only by the next
/// stage, allowing `run_block` to run whole cascades in-place in stack registers.
fn compute_fuse_next(
    instrs: &[Instr],
    control_end: usize,
    total_slots: usize,
    out_slot: &[usize],
) -> Vec<bool> {
    let mut uses = vec![0u32; total_slots];
    for instr in instrs {
        let (a, b, c) = instr_inputs(instr);
        if !matches!(instr.op, Op::TapRead | Op::Noise) {
            uses[a] += 1;
        }
        if let Some(s) = b {
            uses[s] += 1;
        }
        if let Some(s) = c {
            uses[s] += 1;
        }
    }
    for &s in out_slot {
        uses[s] += 1;
    }

    let mut fuse = vec![false; instrs.len()];
    for i in control_end..instrs.len().saturating_sub(1) {
        let cur = instrs[i];
        let next = instrs[i + 1];
        fuse[i] = match (cur.op, next.op) {
            (Op::BiquadStereo, Op::BiquadStereo) => {
                next.a == cur.dst
                    && next.b == cur.c
                    && uses[cur.dst] == 1
                    && uses[cur.c] == 1
                    && cur.dst != cur.c
            }
            (Op::Biquad, Op::Biquad) => next.a == cur.dst && uses[cur.dst] == 1,
            _ => false,
        };
    }
    fuse
}

/// A delay or a tap's time when it is a number, the same every frame.
fn read_time(node: &Node) -> Option<f32> {
    match node.edge("time") {
        Some(Edge::Const(v)) => Some(v),
        None => Some(1.0),
        Some(Edge::Node(_)) => None,
    }
}

/// How many frames can run through one instruction before the next (see [`Program::block`]).
///
/// A read of a delay line at `time` frames back needs only what was written before the block
/// while the block is at most `time` long: a read between two frames takes the later one
/// with no weight when the time is whole. A time worked out as it plays may get as short as
/// a frame. A feedback pair hands a value on from one frame to the next, so it needs a frame
/// at a time.
fn block_for(
    audio: &[Instr],
    lines: &[(usize, usize)],
    reads: &[(usize, Option<f32>)],
    feedback: bool,
) -> usize {
    if feedback {
        return 1;
    }
    // filter / spectral parameters worked out every frame run with their processor, frame by frame
    let paired = audio.iter().enumerate().all(|(i, instr)| match instr.op {
        Op::BiquadCoefficients => audio
            .get(i + 1)
            .is_some_and(|next| next.op == Op::Biquad && next.aux as usize == instr.state),
        Op::SpectralParams => audio
            .get(i + 1)
            .is_some_and(|next| next.op == Op::Spectral && next.state == instr.state),
        _ => true,
    });
    if !paired {
        return 1;
    }
    reads.iter().fold(BLOCK, |block, &(line, time)| {
        let longest = (lines[line].1 - 2) as f32;
        // read_line keeps the time between one frame and the line's length
        let frames = time.map_or(1, |t| t.max(1.0).min(longest).floor() as usize);
        block.min(frames.max(1))
    })
}
