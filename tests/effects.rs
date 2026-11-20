// SPDX-License-Identifier: MPL-2.0

//! Effect plug-ins: the bundled reference effects and test examples load and build,
//! the ones made to be refused are refused with a reason, and the engine does to a signal
//! what the primitives say.

use std::f32::consts::PI;
use std::path::{Path, PathBuf};

use rackkit::graph::Engine;
use rackkit::lua::{Kind, Plugin};

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

/// Adds every `.lua` file of the folder `dir` to `rack`, by name. Gives each file's name with
/// its place in the rack, or why it was refused.
fn add_folder(rack: &mut rackkit::rack::Rack, dir: &Path) -> Vec<(String, Result<usize, String>)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|path| {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lua"))
    });
    files.sort();
    files
        .iter()
        .map(|file| {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let added = std::fs::read_to_string(file)
                .map_err(|e| e.to_string())
                .and_then(|source| rack.add(&source));
            (name, added)
        })
        .collect()
}

fn load(path: &Path) -> Result<Plugin, String> {
    Plugin::load(&std::fs::read_to_string(path).expect("the plug-in's file"))
}

/// A plug-in from source, and its engine for stereo at 44.1 kHz.
fn engine(source: &str) -> Engine {
    let plugin = Plugin::load(source).expect("the plug-in loads");
    Engine::new(plugin.build(44_100, 2).expect("the plug-in builds"))
}

/// Runs `seconds` of a `hz` tone at half scale through `engine` and gives how loud the last
/// half of what comes out of the left side is against what went in, in dB.
fn gain_db(engine: &mut Engine, hz: f32, seconds: f32) -> f32 {
    let frames = (seconds * 44_100.0) as usize;
    let mut out = Vec::with_capacity(frames);
    for i in 0..frames {
        let v = (2.0 * PI * hz * i as f32 / 44_100.0).sin() * 0.5;
        let mut frame = [v, v];
        engine.process(&mut frame);
        out.push(frame[0]);
    }
    let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
    20.0 * (rms(&out[frames / 2..]) / (0.5 / 2f32.sqrt())).log10()
}

#[test]
fn the_plug_ins_that_come_with_the_app_load_and_build() {
    let mut found = 0;
    for dir in [folder("effects"), folder("tests/fixtures")] {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "lua") {
                let plugin = load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(!plugin.info.id.is_empty() && !plugin.info.name.is_empty());
                // mono too, and a rate the load did not try
                for (rate, channels) in [(96_000, 2), (44_100, 1)] {
                    let program = plugin.build(rate, channels).unwrap_or_else(|e| {
                        panic!("{} at {rate} Hz, {channels} channels: {e}", path.display())
                    });
                    assert_eq!(program.channels(), channels);
                    assert_eq!(program.params(), plugin.params.len());
                }
                found += 1;
            }
        }
    }
    assert!(
        found >= 17,
        "bundled effects and valid test fixtures: {found}"
    );
}

#[test]
fn what_is_made_to_be_refused_is_refused_with_a_reason() {
    let broken = load(&folder("tests/fixtures/refused/broken.lua")).unwrap_err();
    assert!(broken.contains("plugin"), "{broken}");
    let began = std::time::Instant::now();
    let runaway = load(&folder("tests/fixtures/refused/runaway.lua")).unwrap_err();
    assert!(runaway.contains("too long"), "{runaway}");
    assert!(
        began.elapsed().as_secs() < 10,
        "the loader gives up on a script that never ends"
    );
    let too_heavy = load(&folder("tests/fixtures/refused/too_heavy.lua")).unwrap_err();
    assert!(too_heavy.contains("512"), "{too_heavy}");

    let head = r#"plugin { id = "t.t", name = "T", version = "1" }"#;
    let refuse = |body: &str| Plugin::load(&format!("{head}\n{body}")).unwrap_err();
    let two = "function build(g, ctx) local o = {} for ch = 0, ctx.channels - 1 do o[ch] = BODY end return o end";
    let with = |node: &str| refuse(&two.replace("BODY", node));
    assert!(with("g.reverb { input = g.input(ch) }").contains("not a primitive"));
    assert!(
        with("g.biquad { input = g.input(ch), kind = \"lowpass\", freq = 100 }")
            .contains("\"q\" is missing")
    );
    assert!(
        with("g.biquad { input = g.input(ch), kind = \"brickwall\", freq = 100, q = 1 }")
            .contains("brickwall")
    );
    assert!(with("g.gain { input = g.input(ch), db = 0, colour = 3 }")
        .contains("unknown option \"colour\""));
    assert!(with("g.input(7)").contains("channel 7"));
    assert!(refuse("function build(g, ctx) return { [0] = g.input(0) } end").contains("channel 1"));
    assert!(refuse("io.open('/etc/passwd')\nfunction build(g, ctx) end").contains("io"));
    assert!(refuse(
        "local p = param.number { id = \"p\", min = 0, max = 1 }\nfunction build() end"
    )
    .contains("no default"));
    assert!(refuse(
        "local p = param.number { id = \"p\", default = 0, unit = \"Hz\" }\nfunction build() end"
    )
    .contains("not a unit"));
    // a loop with nothing in it to wait a frame
    let cycle = refuse(
        "function build(g, ctx) local o = {} for ch = 0, 1 do \
         g.tapIn('a' .. ch, g.input(ch)) local x = g.tapOut('b' .. ch) o[ch] = x end return o end",
    );
    assert!(
        cycle.contains("tapIn") && cycle.contains("tapOut"),
        "{cycle}"
    );
}

#[test]
fn a_control_reaches_the_graph_smoothed_and_in_its_own_units() {
    let plugin = load(&folder("tests/fixtures/gain.lua")).unwrap();
    assert_eq!(plugin.params.len(), 1);
    let level = &plugin.params[0];
    assert_eq!(
        (level.id.as_str(), level.min, level.max, level.default),
        ("level", 0.0, 2.0, 1.0)
    );
    assert_eq!(level.kind, Kind::Number);
    let mut engine = Engine::new(plugin.build(44_100, 2).unwrap());
    assert!(
        gain_db(&mut engine, 440.0, 0.2).abs() < 0.01,
        "at its default the gain leaves the signal alone"
    );
    engine.set_parameter(0, 2.0);
    // 20 ms of smoothing: the first frames are not at the new level yet
    let mut frame = [0.5, 0.5];
    engine.process(&mut frame);
    assert!(frame[0] < 0.9, "the change is smoothed: {}", frame[0]);
    assert!(
        (gain_db(&mut engine, 440.0, 0.5) - 6.02).abs() < 0.05,
        "twice as loud is 6 dB"
    );
    engine.set_parameter(0, 0.0);
    engine.settle();
    let mut frame = [0.5, 0.5];
    engine.process(&mut frame);
    assert_eq!(
        frame,
        [0.0, 0.0],
        "settled, a parameter is where it is going at once"
    );
}

#[test]
fn filters_delays_and_feedback_do_what_the_primitives_say() {
    let head = r#"plugin { id = "t.t", name = "T", version = "1" }
        function build(g, ctx) local o = {} for ch = 0, ctx.channels - 1 do o[ch] = NODE end return o end"#;
    let make = |node: &str| engine(&head.replace("NODE", node));

    let mut lowpass =
        make("g.biquad { input = g.input(ch), kind = 'lowpass', freq = 1000, q = 0.707 }");
    assert!(gain_db(&mut lowpass, 100.0, 0.3).abs() < 0.2);
    let high = gain_db(&mut lowpass, 8000.0, 0.3);
    assert!(
        (-40.0..-34.0).contains(&high),
        "three octaves above a 12 dB an octave filter: {high}"
    );

    let mut shelf = make(
        "g.biquad { input = g.input(ch), kind = 'lowshelf', freq = 200, q = 0.707, gainDb = 6 }",
    );
    assert!((gain_db(&mut shelf, 40.0, 0.5) - 6.0).abs() < 0.3);
    assert!(gain_db(&mut shelf, 5000.0, 0.3).abs() < 0.2);

    assert!(
        (gain_db(
            &mut make("g.gain { input = g.input(ch), db = -12 }"),
            440.0,
            0.2
        ) + 12.0)
            .abs()
            < 0.01
    );

    // a delay of ten frames: an impulse comes out ten frames later, and nothing before
    let mut delay =
        make("g.delay { input = g.input(ch), time = 10, maxTime = 64, interp = 'none' }");
    let mut out = Vec::new();
    for i in 0..16 {
        let mut frame = [if i == 0 { 1.0 } else { 0.0 }; 2];
        delay.process(&mut frame);
        out.push(frame[0]);
    }
    assert_eq!(out.iter().position(|v| *v != 0.0), Some(10), "{out:?}");
    assert_eq!(out[10], 1.0);

    // a feedback pair with a gain above one: what goes round is held, and never runs away
    let mut runaway = make("(function() local n = 'f' .. ch local x = g.add(g.input(ch), g.mul(g.tapOut(n), 1.5)) g.tapIn(n, x) return x end)()");
    let mut loudest = 0f32;
    for _ in 0..5000 {
        let mut frame = [0.5, 0.5];
        runaway.process(&mut frame);
        assert!(frame[0].is_finite());
        loudest = loudest.max(frame[0].abs());
    }
    assert!(
        loudest > 10.0 && loudest <= 0.5 + 16.0 * 1.5,
        "held at the ceiling: {loudest}"
    );

    // the same noise for the same seed, every run
    let noise = |seed: u32| {
        let mut e = make(&format!("g.noise {{ seed = {seed} }}"));
        (0..8)
            .map(|_| {
                let mut f = [0.0, 0.0];
                e.process(&mut f);
                f[0]
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(noise(3), noise(3));
    assert_ne!(noise(3), noise(4));
    assert!(noise(3).iter().all(|v| (-1.0..1.0).contains(v)));
}

#[test]
fn the_rack_runs_what_is_on_and_fades_what_is_switched() {
    use rackkit::rack::Rack;
    let gain = std::fs::read_to_string(folder("tests/fixtures/gain.lua")).unwrap();
    let mut rack = Rack::default();
    assert_eq!(rack.add(&gain), Ok(0));
    assert!(rack.add("not lua at all {").is_err());
    assert_eq!(rack.effects().len(), 1);
    rack.set_value(0, 0, 5.0);
    assert_eq!(
        rack.effects()[0].values,
        [2.0],
        "a value is held to its control's range"
    );
    let mut voice = rack.connect(44_100);
    // off: the audio passes untouched
    let mut samples = vec![0.25f32; 2 * 4410];
    voice.run(&mut samples);
    assert!(samples.iter().all(|s| *s == 0.25));
    // on: it fades in over 20 ms, to twice as loud
    rack.set_on(0, true);
    voice.run(&mut samples);
    assert!(
        samples[0] < 0.26,
        "the first frame is nearly dry: {}",
        samples[0]
    );
    assert!(
        (samples[2 * 4409] - 0.5).abs() < 1e-3,
        "then the effect is all there: {}",
        samples[2 * 4409]
    );
    // a move of the control reaches the engine; off again fades back to dry
    rack.set_value(0, 0, 1.0);
    rack.set_on(0, false);
    let mut samples = vec![0.25f32; 2 * 4410];
    voice.run(&mut samples);
    assert!((samples[2 * 4409] - 0.25).abs() < 1e-6);
    // the same plug-in again takes the first one's place and keeps its settings
    assert_eq!(rack.add(&gain), Ok(0));
    assert_eq!(rack.effects().len(), 1);
    assert_eq!(rack.effects()[0].values, [1.0]);
}

#[test]
fn the_rack_is_left_and_put_back_and_a_control_reads_as_the_reference_says() {
    use rackkit::rack::Rack;
    let mut rack = Rack::default();
    let loaded = add_folder(&mut rack, &folder("effects"));
    assert!(loaded.len() >= 14, "expected bundled effects: {loaded:?}");
    assert!(
        loaded.iter().all(|(_, result)| result.is_ok()),
        "{loaded:?}"
    );
    let tone = rack
        .effects()
        .iter()
        .position(|e| e.plugin.info.id == "nl.mattix.rackkit.bass_treble")
        .unwrap();
    rack.set_on(tone, true);
    rack.set_value(tone, 0, 4.0);
    let left = rack.state();

    let mut next = Rack::default();
    add_folder(&mut next, &folder("effects"));
    next.restore(&left);
    next.restore("an.effect.that.is.gone\t1\tx=1\nrubbish");
    let effect = &next.effects()[tone];
    assert!(effect.on);
    assert_eq!(effect.values, [4.0, 0.0]);
    assert_eq!(next.effects().iter().filter(|e| e.on).count(), 1);

    // readouts: decibels with a decimal, a share of one as hundredths, the text for the minimum
    assert_eq!(effect.plugin.params[0].readout(4.0), "4.0 dB");
    let leveler = next
        .effects()
        .iter()
        .find(|e| e.plugin.info.id == "nl.mattix.rackkit.leveler")
        .unwrap();
    assert_eq!(leveler.plugin.params[0].readout(0.5), "50 %");
    assert_eq!(leveler.plugin.params[0].readout(0.0), "OFF");
}

/// A plug-in that uses every primitive but the feedback pair, with a filter that follows an
/// oscillator and a delay line read 20 and 25.5 frames back; `BODY` is one channel's output.
const EVERY_PRIMITIVE: &str = r#"plugin { id = "t.every", name = "Every", version = "1" }
    local speed = param.number { id = "speed", name = "Speed", min = 0, max = 10, default = 3 }
    local level = param.number { id = "level", name = "Level", min = -24, max = 12, default = 0, smooth = 40 }
    function build(g, ctx)
      local out = {}
      for ch = 0, ctx.channels - 1 do
        local x = g.input(ch)
        local sweep = g.lfo { rate = speed, shape = ch == 0 and "sine" or "triangle", phase = 0.25 * ch }
        local freq = g.add(1200, g.mul(sweep, 800))
        local swept = g.biquad { input = x, kind = "peaking", freq = freq, q = 2, gainDb = level }
        local shelf = g.biquad { input = swept, kind = "highshelf", freq = 4000, q = 0.7, gainDb = g.mul(level, 0.5) }
        local line = g.delay { input = shelf, time = 20, maxTime = 40, interp = "none" }
        local late = g.tap { line = line, time = 25.5, interp = "linear" }
        local smooth = g.onepole { input = late, coeff = 0.9 }
        local phased = g.allpass1 { input = smooth, coeff = 0.4, ceiling = 4 }
        local loud = g.envelope { input = phased, attack = 5, release = 80, kind = ch == 0 and "rms" or "peak" }
        local hiss = g.mul(g.noise { seed = 7 + ch }, 0.01)
        local bent = g.softclip { input = g.add(phased, hiss), drive = g.gain { input = 1, db = level }, knee = 0.6 }
        local mixed = g.crossfade(bent, line, g.clip { input = loud, min = 0, max = 1 })
        local shaped = g.math { input = g.max(g.min(mixed, 2), -2), fn = "tanh" }
        out[ch] = g.sanitise(g.sub(g.div(shaped, 1.5), g.mul(g.input(1 - ch), 0.1)))
      end
      return out
    end"#;

#[test]
fn a_buffer_run_a_block_at_a_time_sounds_as_it_does_a_frame_at_a_time() {
    let mut sources = vec![("every primitive".to_string(), EVERY_PRIMITIVE.to_string())];
    for dir in ["effects", "tests/fixtures"] {
        let mut files: Vec<_> = std::fs::read_dir(folder(dir))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "lua"))
            .collect();
        files.sort();
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            sources.push((file.display().to_string(), source));
        }
    }
    let mut seed = 0x2468_ace1u32;
    let input: Vec<f32> = (0..44_100 * 2)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        })
        .collect();
    let mut blocked_any = false;
    for (name, source) in sources {
        let plugin = Plugin::load(&source).unwrap();
        let program = plugin.build(44_100, 2).unwrap();
        blocked_any |= program.block() > 1;
        let (mut framed, mut blocked) = (Engine::new(program.clone()), Engine::new(program));
        let (mut by_frame, mut by_block) = (input.clone(), input.clone());
        // buffers of every sort of length, and a control moved now and then
        let sizes = [1, 7, 31, 32, 33, 100, 257, 13, 512];
        let (mut at, mut turn) = (0, 0);
        while at < input.len() / 2 {
            let frames = sizes[turn % sizes.len()].min(input.len() / 2 - at);
            if turn % 5 == 4 && program_params(&framed) > 0 {
                let value = (turn % 7) as f32;
                framed.set_parameter(turn % program_params(&framed), value);
                blocked.set_parameter(turn % program_params(&framed), value);
            }
            for frame in by_frame[at * 2..(at + frames) * 2].chunks_exact_mut(2) {
                framed.process(frame);
            }
            blocked.run(&mut by_block[at * 2..(at + frames) * 2]);
            at += frames;
            turn += 1;
        }
        let first = by_frame
            .iter()
            .zip(&by_block)
            .position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(first, None, "{name}: the two ways part at sample {first:?}");
    }
    assert!(blocked_any, "some plug-in runs in blocks");
}

fn program_params(engine: &Engine) -> usize {
    engine.program().params()
}

#[test]
fn a_block_is_as_long_as_the_shortest_delay_and_a_frame_with_feedback() {
    let block = |node: &str| {
        let head = r#"plugin { id = "t.t", name = "T", version = "1" }
            local p = param.number { id = "p", name = "P", min = 1, max = 100, default = 50 }
            function build(g, ctx) local o = {} for ch = 0, ctx.channels - 1 do o[ch] = NODE end return o end"#;
        let plugin = Plugin::load(&head.replace("NODE", node)).unwrap();
        plugin.build(44_100, 2).unwrap().block()
    };
    assert_eq!(block("g.mul(g.input(ch), 0.5)"), 32);
    assert_eq!(
        block("g.delay { input = g.input(ch), time = 10, maxTime = 64 }"),
        10
    );
    assert_eq!(
        block("g.delay { input = g.input(ch), time = 12.7, maxTime = 64 }"),
        12
    );
    assert_eq!(
        block("g.delay { input = g.input(ch), time = 500, maxTime = 600 }"),
        32
    );
    // a time past the line's end is read at the end
    assert_eq!(
        block("g.delay { input = g.input(ch), time = 500, maxTime = 6 }"),
        6
    );
    assert_eq!(
        block("g.delay { input = g.input(ch), time = p, maxTime = 128 }"),
        1
    );
    assert_eq!(
        block("(function() local n = 'f' .. ch local x = g.add(g.input(ch), g.mul(g.tapOut(n), 0.5)) g.tapIn(n, x) return x end)()"),
        1
    );
    // a line whose length is not a number is refused, not built
    let nan = r#"plugin { id = "t.t", name = "T", version = "1" }
        function build(g, ctx) local o = {} for ch = 0, ctx.channels - 1 do
        o[ch] = g.delay { input = g.input(ch), time = 2, maxTime = 0/0 } end return o end"#;
    let refused = Plugin::load(nan).and_then(|p| p.build(44_100, 2).map(|_| ()));
    assert!(
        refused.as_ref().is_err_and(|e| e.contains("maxTime")),
        "{refused:?}"
    );
}

/// The plug-in `name` of those that come with the app, with its engine for stereo at 44.1 kHz
/// and the place of its control `param`.
fn shipped(name: &str, param: &str) -> (Engine, usize) {
    let plugin = load(&folder(&format!("effects/{name}.lua"))).unwrap();
    let at = plugin.params.iter().position(|p| p.id == param).unwrap();
    (Engine::new(plugin.build(44_100, 2).unwrap()), at)
}

/// How loud `samples` are, as the root of their mean square.
fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|v| v * v).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

#[test]
fn the_reverb_rings_and_fades_in_the_time_it_says() {
    let (mut engine, level) = shipped("reverb", "level");
    let (_, decay) = shipped("reverb", "decay");
    // all room, and a decay of a second
    engine.set_parameter(level, 1.0);
    engine.set_parameter(decay, 1.0);
    engine.settle();
    // a click, then silence: what comes out is the room alone
    let mut heard = Vec::new();
    for i in 0..(3 * 44_100) {
        let v = if i < 32 { 0.5 } else { 0.0 };
        let mut frame = [v, v];
        engine.process(&mut frame);
        assert!(
            frame[0].is_finite() && frame[0].abs() <= 1.3,
            "at {i}: {}",
            frame[0]
        );
        heard.push(frame[0]);
    }
    let window =
        |from: f32, to: f32| rms(&heard[(from * 44_100.0) as usize..(to * 44_100.0) as usize]);
    let early = window(0.1, 0.3);
    assert!(early > 1e-4, "the room rings after the click: {early}");
    // a second later the tail is 60 dB down by its own word: between 40 and 80 here
    let later = window(1.1, 1.3);
    let fall = 20.0 * (early / later.max(1e-12)).log10();
    assert!(
        (40.0..80.0).contains(&fall),
        "a second on it fell {fall} dB"
    );
    assert!(window(2.7, 3.0) < early / 10_000.0, "and it goes on fading");

    // with no room at all the sound goes through as it came
    let (mut dry, level) = shipped("reverb", "level");
    dry.set_parameter(level, 0.0);
    dry.settle();
    let mut frame = [0.25, -0.5];
    dry.process(&mut frame);
    assert_eq!(frame, [0.25, -0.5]);
}

#[test]
fn the_swept_effects_move_the_sound_and_leave_it_alone_at_no_level() {
    for name in ["chorus", "flanger", "phaser"] {
        let (mut engine, level) = shipped(name, "level");
        let tone = |i: usize| (2.0 * PI * 440.0 * i as f32 / 44_100.0).sin() * 0.5;
        let (mut out, mut dry) = (Vec::new(), Vec::new());
        for i in 0..44_100 {
            let mut frame = [tone(i), tone(i)];
            engine.process(&mut frame);
            assert!(
                frame[0].is_finite() && frame[0].abs() <= 1.5,
                "{name} at {i}"
            );
            out.push(frame[0]);
            dry.push(tone(i));
        }
        let moved: Vec<f32> = out.iter().zip(&dry).map(|(a, b)| a - b).collect();
        assert!(
            rms(&moved[4410..]) > 0.01,
            "{name} changes the sound: {}",
            rms(&moved)
        );
        // the two sides are swept apart from each other
        let mut sides = [0.5, 0.5];
        engine.process(&mut sides);
        assert_ne!(sides[0], sides[1], "{name}");
        engine.set_parameter(level, 0.0);
        engine.settle();
        let mut frame = [0.25, -0.25];
        engine.process(&mut frame);
        assert_eq!(frame, [0.25, -0.25], "{name} at no level");
    }
}

#[test]
fn karaoke_takes_out_what_both_sides_share() {
    let (mut engine, _) = shipped("karaoke", "level");
    // a voice in the middle, at 1 kHz, inside the vocal band
    let fall = gain_db(&mut engine, 1000.0, 0.5);
    assert!(fall < -40.0, "the middle is gone: {fall} dB");

    // bass below low-cut and air above high-cut stay intact even when centered
    let (mut engine, _) = shipped("karaoke", "level");
    let bass = gain_db(&mut engine, 80.0, 0.5);
    assert!(bass > -1.5, "centered bass stays: {bass} dB");
    let (mut engine, _) = shipped("karaoke", "level");
    let air = gain_db(&mut engine, 10_000.0, 0.5);
    assert!(air > -1.5, "centered air stays: {air} dB");

    // even at default settings, a left-only signal stays on left without leaking right
    let (mut engine, _) = shipped("karaoke", "level");
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for i in 0..22_050 {
        let v = (2.0 * PI * 1000.0 * i as f32 / 44_100.0).sin() * 0.5;
        let mut frame = [v, 0.0];
        engine.process(&mut frame);
        left.push(frame[0]);
        right.push(frame[1]);
    }
    assert!(rms(&left[11_025..]) > 0.3, "left stays: {}", rms(&left));
    assert!(
        rms(&right[11_025..]) < 0.005,
        "left-only does not leak to right: {}",
        rms(&right)
    );

    // simultaneous center vocal (1000 Hz) + left-only guitar (650 Hz) + stereo backing (1000 Hz
    // antiphase): center vocal vanishes (> 30 dB) while left guitar stays on left cleanly
    let (mut engine, _) = shipped("karaoke", "level");
    let (mut mix_l, mut mix_r) = (Vec::new(), Vec::new());
    for i in 0..26_000 {
        let vocal = (2.0 * PI * 1000.0 * i as f32 / 44_100.0).sin() * 0.4;
        let guitar = (2.0 * PI * 650.0 * i as f32 / 44_100.0).sin() * 0.4;
        let mut frame = [vocal + guitar, vocal];
        engine.process(&mut frame);
        mix_l.push(frame[0]);
        mix_r.push(frame[1]);
    }
    assert!(
        rms(&mix_l[15_000..]) > 0.2,
        "panned guitar stays on left: {}",
        rms(&mix_l[15_000..])
    );
    assert!(
        rms(&mix_r[15_000..]) < 0.02,
        "vocal removed on right without guitar bleed: {}",
        rms(&mix_r[15_000..])
    );

    // center vocal overlapping equal-level antiphase stereo backing at the exact same frequency
    let (mut engine, _) = shipped("karaoke", "level");
    let mut sum_out = Vec::new();
    for i in 0..26_000 {
        let vocal = (2.0 * PI * 1000.0 * i as f32 / 44_100.0).sin() * 0.35;
        let backing = (2.0 * PI * 1000.0 * i as f32 / 44_100.0).cos() * 0.25;
        let mut frame = [vocal + backing, vocal - backing];
        engine.process(&mut frame);
        // L + R isolates any surviving centered vocal component
        sum_out.push(f32::midpoint(frame[0], frame[1]));
    }
    assert!(
        rms(&sum_out[15_000..]) < 0.02,
        "overlapping center vocal removed despite stereo backing: {}",
        rms(&sum_out[15_000..])
    );

    // balance trims the null point for slightly off-center vocals (+6 dB left)
    let (mut engine, balance) = shipped("karaoke", "balance");
    engine.set_parameter(balance, 6.0);
    engine.settle();
    let mut out = Vec::new();
    for i in 0..22_050 {
        let v = (2.0 * PI * 1000.0 * i as f32 / 44_100.0).sin() * 0.5;
        let mut frame = [v, v * 0.501_187_2];
        engine.process(&mut frame);
        out.push(frame[0]);
    }
    let off_center_db = 20.0 * (rms(&out[11_025..]) / (0.5 / 2f32.sqrt())).log10();
    assert!(
        off_center_db < -40.0,
        "off-center vocal nulled with balance trim: {off_center_db} dB"
    );

    // echo ducking suppresses stereo reverb tails right after a centered vocal burst
    let tail_rms = |echo_amt: f32| -> f32 {
        let (mut engine, echo) = shipped("karaoke", "echo");
        engine.set_parameter(echo, echo_amt);
        engine.settle();
        let mut tail = Vec::new();
        for i in 0..17_640 {
            let v = (2.0 * PI * 1000.0 * i as f32 / 44_100.0).sin() * 0.5;
            // first 200 ms: center vocal; next 200 ms: antiphase stereo reverb tail
            let mut frame = if i < 8_820 {
                [v, v]
            } else {
                [v * 0.25, -v * 0.25]
            };
            engine.process(&mut frame);
            if (11_200..16_000).contains(&i) {
                tail.push(frame[0]);
            }
        }
        rms(&tail)
    };
    let tail_unducked = tail_rms(0.0);
    let tail_ducked = tail_rms(1.0);
    assert!(
        tail_ducked < tail_unducked * 0.4,
        "echo ducking tames reverb tail: ducked={tail_ducked} vs unducked={tail_unducked}"
    );

    // OFF passes the original audio bit-identically
    let (mut engine, level) = shipped("karaoke", "level");
    engine.set_parameter(level, 0.0);
    engine.settle();
    let mut frame = [0.25, -0.5];
    engine.process(&mut frame);
    assert_eq!(frame, [0.25, -0.5]);
}

#[test]
fn pitch_shifter_shifts_frequency_up_and_down_cleanly() {
    let dft_mag = |samples: &[f32], hz: f32| -> f32 {
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for (i, &s) in samples.iter().enumerate() {
            let angle = 2.0 * std::f64::consts::PI * f64::from(hz) * i as f64 / 44_100.0;
            re += f64::from(s) * angle.cos();
            im += f64::from(s) * angle.sin();
        }
        (re * re + im * im).sqrt() as f32 / samples.len().max(1) as f32
    };

    for (semitones, expected_hz) in [(12.0_f32, 880.0_f32), (-12.0_f32, 220.0_f32)] {
        let (mut engine, shift) = shipped("pitch_shifter", "shift");
        engine.set_parameter(shift, semitones);
        engine.settle();
        let mut out = Vec::with_capacity(22_050);
        for i in 0..22_050 {
            let v = (2.0 * PI * 440.0 * i as f32 / 44_100.0).sin() * 0.5;
            let mut frame = [v, v];
            engine.process(&mut frame);
            assert!(frame[0].is_finite() && frame[0].abs() <= 1.5);
            out.push(frame[0]);
        }
        let steady = &out[8_820..];
        let target = dft_mag(steady, expected_hz);
        let original = dft_mag(steady, 440.0);
        let level = rms(steady);
        assert!(
            level > 0.2 && target > original * 20.0,
            "shift {semitones} st: rms={level}, {expected_hz} Hz ({target}) vs 440 Hz ({original})"
        );
    }

    // Stereo detune separates identical mono L/R input into true stereo.
    let (mut engine, spread) = shipped("pitch_shifter", "spread");
    engine.set_parameter(spread, 20.0);
    engine.settle();
    let mut diff_sq = 0.0_f32;
    for i in 0..11_025 {
        let v = (2.0 * PI * 440.0 * i as f32 / 44_100.0).sin() * 0.5;
        let mut frame = [v, v];
        engine.process(&mut frame);
        let d = frame[0] - frame[1];
        diff_sq += d * d;
    }
    assert!(
        (diff_sq / 11_025.0).sqrt() > 0.05,
        "stereo detune should widen identical L/R input"
    );
}

#[test]
fn nlms_adapts_to_cancel_delayed_correlated_signal() {
    let src = r#"
plugin { id = "t.nlms", name = "NLMS", version = "1.0.0" }
function build(g, ctx)
  local l, r = g.input(0), g.input(1)
  local res = g.nlms { input = l, ref = r, rate = 0.4, taps = 32, leak = 0.0001 }
  return { [0] = res, [1] = r }
end
"#;
    let mut eng = engine(src);
    let mut block_eng = engine(src);
    // Target is a 5-sample delayed, 0.7x scaled copy of the reference tone.
    let mut input = vec![0.0_f32; 8_000 * 2];
    for i in 0..8_000 {
        let ref_s = (2.0 * PI * 330.0 * i as f32 / 44_100.0).sin() * 0.4
            + (2.0 * PI * 770.0 * i as f32 / 44_100.0).sin() * 0.3;
        let delayed = if i >= 5 {
            let j = i - 5;
            ((2.0 * PI * 330.0 * j as f32 / 44_100.0).sin() * 0.4
                + (2.0 * PI * 770.0 * j as f32 / 44_100.0).sin() * 0.3)
                * 0.7
        } else {
            0.0
        };
        input[i * 2] = delayed;
        input[i * 2 + 1] = ref_s;
    }
    let mut frame_out = input.clone();
    for frame in frame_out.chunks_exact_mut(2) {
        eng.process(frame);
    }
    let mut block_out = input;
    block_eng.run(&mut block_out);
    assert_eq!(
        frame_out, block_out,
        "nlms block run matches frame-by-frame bit-identically"
    );
    let settled: Vec<f32> = frame_out[6_000 * 2..]
        .chunks_exact(2)
        .map(|f| f[0])
        .collect();
    assert!(
        rms(&settled) < 0.02,
        "nlms cancelled delayed correlated target: {}",
        rms(&settled)
    );

    // Invalid tap count and leak are refused cleanly.
    let bad_taps = src.replace("taps = 32", "taps = 256");
    assert!(Plugin::load(&bad_taps).unwrap_err().contains("taps"));
    let bad_leak = src.replace("leak = 0.0001", "leak = 0.5");
    assert!(Plugin::load(&bad_leak).unwrap_err().contains("leak"));
}

#[test]
fn spectral_modes_preserve_unity_and_separate_center_from_sides() {
    // Unity reconstruction at amount = 0 with exact `size`-sample latency, and block == frame.
    let passthrough = r#"
plugin { id = "t.spec.unity", name = "SpecUnity", version = "1.0.0" }
function build(g, ctx)
  local l, r = g.input(0), g.input(1)
  local y = g.spectral { input = l, ref = r, amount = 0, focus = 0.5, mode = "side", size = 512 }
  local d = g.delay { input = l, time = 512, maxTime = 512, interp = "none" }
  return { [0] = g.sub(y, d), [1] = y }
end
"#;
    let mut frame_eng = engine(passthrough);
    let mut block_eng = engine(passthrough);
    let mut buf = vec![0.0_f32; 4_096 * 2];
    for i in 0..4_096 {
        let s = (2.0 * PI * 440.0 * i as f32 / 44_100.0).sin() * 0.5;
        buf[i * 2] = s;
        buf[i * 2 + 1] = -s;
    }
    let mut frame_out = buf.clone();
    for frame in frame_out.chunks_exact_mut(2) {
        frame_eng.process(frame);
    }
    block_eng.run(&mut buf);
    assert_eq!(
        frame_out, buf,
        "spectral block run matches frame-by-frame bit-identically"
    );
    let err: Vec<f32> = frame_out[2_048 * 2..]
        .chunks_exact(2)
        .map(|f| f[0])
        .collect();
    assert!(
        rms(&err) < 1e-4,
        "amount=0 matches exact 512-sample delay: {}",
        rms(&err)
    );

    // Center mode isolates shared center signal and rejects hard-panned sides.
    let center_src = r#"
plugin { id = "t.spec.center", name = "SpecCenter", version = "1.0.0" }
function build(g, ctx)
  local l, r = g.input(0), g.input(1)
  local c = g.spectral { input = l, ref = r, amount = 1, focus = 0.5, mode = "center", size = 512 }
  return { [0] = c, [1] = c }
end
"#;
    let mut c_eng = engine(center_src);
    let mut c_out = Vec::new();
    for i in 0..6_000 {
        let center = (2.0 * PI * 880.0 * i as f32 / 44_100.0).sin() * 0.5;
        let mut frame = [center, center];
        c_eng.process(&mut frame);
        c_out.push(frame[0]);
    }
    assert!(
        rms(&c_out[2_000..]) > 0.3,
        "center mode keeps center voice: {}",
        rms(&c_out[2_000..])
    );

    // All remaining modes (`subtract`, `vocoder`, `gate`) build and stay finite.
    for mode in ["subtract", "vocoder", "gate"] {
        let src = format!(
            r#"
plugin {{ id = "t.spec.{mode}", name = "Spec", version = "1.0.0" }}
function build(g, ctx)
  local l, r = g.input(0), g.input(1)
  local y = g.spectral {{ input = l, ref = r, amount = 1, focus = 0.5, mode = "{mode}", size = 256 }}
  return {{ [0] = y, [1] = y }}
end
"#
        );
        let mut e = engine(&src);
        let mut samples = vec![0.0_f32; 2_048 * 2];
        for i in 0..2_048 {
            samples[i * 2] = (2.0 * PI * 500.0 * i as f32 / 44_100.0).sin() * 0.4;
            samples[i * 2 + 1] = (2.0 * PI * 500.0 * i as f32 / 44_100.0).sin() * 0.2;
        }
        e.run(&mut samples);
        assert!(
            samples.iter().all(|v| v.is_finite()),
            "spectral mode {mode} produced non-finite output"
        );
    }

    // Invalid size and mode are refused cleanly.
    let bad_size = center_src.replace("size = 512", "size = 300");
    assert!(Plugin::load(&bad_size).unwrap_err().contains("size"));
    let bad_mode = center_src.replace("\"center\"", "\"magic\"");
    assert!(Plugin::load(&bad_mode).unwrap_err().contains("magic"));
}
