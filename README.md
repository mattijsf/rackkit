<p align="left">
  <img src="https://raw.githubusercontent.com/mattijsf/rackkit/main/assets/icon.svg" alt="rackkit icon" width="56" height="56" />
</p>

# rackkit

[![crates.io](https://img.shields.io/crates/v/rackkit.svg)](https://crates.io/crates/rackkit)
[![docs.rs](https://docs.rs/rackkit/badge.svg)](https://docs.rs/rackkit)
[![license](https://img.shields.io/badge/license-MPL--2.0-blue.svg)](LICENSE)

**Write audio effects in Lua. Run them as compiled, zero-GC Rust DSP.**

Read the **[Guide & Lua Reference](https://mattijsf.github.io/rackkit/)** · Try the **[Interactive Browser Studio](https://mattijsf.github.io/rackkit/studio/)**

`rackkit` is a cross-platform, real-time audio DSP graph engine and effects rack scripted in sandboxed Lua.

- **Zero Lua on the audio thread:** A `.lua` plug-in runs once at load/build time in a restricted Lua 5.4 sandbox (no filesystem, no `require`, memory & instruction limits) to declare its parameters, UI layout, presets, and a static graph of DSP primitives. `rackkit` validates and compiles that graph into a flat native Rust instruction stream executed block-by-block over `&mut [f32]` interleaved audio buffers.
- **Lock-free real-time rack:** `Rack` (control thread) and `RackVoice` (audio thread) communicate over an SPSC ring buffer (`rtrb`) for glitch-free hot-swapping, toggling, and smoothed parameter updates — zero locks, zero allocations on the audio thread.
- **Tiny & portable:** `#![forbid(unsafe_code)]`, no audio device coupling, no threads, no file I/O. With `default-features = false`, the compiled [`graph`](src/graph/mod.rs) engine has **zero dependencies** and builds for macOS, Windows, Linux, Android, and WebAssembly (`wasm32-unknown-unknown`).
- **25 built-in DSP primitives:** `biquad`, `onepole`, `allpass1`, `delay`, `tap`/`tapIn`/`tapOut` (feedback loops), `lfo`, `envelope`, `softclip`, `clip`, `sanitise`, `noise`, `gain`, `crossfade`, `math`, arithmetic, `nlms` adaptive FIR cancellation, `spectral` overlap-add STFT processing, and smoothed `param` controls with automatic control-rate lifting.

Extracted from the [Alpaca](https://github.com/mattijsf) music player.

## Quick start

```rust
use rackkit::graph::Engine;
use rackkit::lua::Plugin;

let plugin = Plugin::load(r#"
plugin {
  id = "example.gain",
  name = "Gain",
  version = "1.0.0",
  author = "You",
  about = "Simple broadband gain.",
}

local db = param.number {
  id = "gain", name = "Gain", min = -12, max = 12, default = 0, unit = "db",
}

function build(g, ctx)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    out[ch] = g.gain { input = g.input(ch), db = db }
  end
  return out
end
"#)?;

let program = plugin.build(44_100, 2)?;
let mut engine = Engine::new(program);
engine.set_parameter(0, 6.0);

let mut samples = vec![0.25_f32; 512]; // interleaved stereo
engine.run(&mut samples);
```

For a multi-effect chain with live parameter changes across UI and audio threads, use `rackkit::rack::Rack` and `Rack::connect(sample_rate) -> RackVoice`.

See the **[Lua Effects Guide & Reference](https://mattijsf.github.io/rackkit/lua/primitives/)** for the full parameter & UI schema, sandbox limits, and all 25 `g.*` DSP primitives.

## Feature flags

| Feature | Default | Dependencies | What it enables |
| --- | --- | --- | --- |
| *(none)* | — | *(none)* | `rackkit::graph` — pure-Rust DSP graph compiler & block executor (`std` only, WASM/Android/desktop) |
| `lua` | yes | `mlua` (vendored Lua 5.4) | `rackkit::lua` — sandboxed `.lua` plug-in loader (`Plugin`, `Param`, `Preset`, `Widget`) |
| `rack` | yes | `lua`, `rtrb` | `rackkit::rack` — lock-free multi-effect chain (`Rack`, `RackVoice`) with state persistence |

## Included effects

[`effects/`](effects/) contains 15 ready-to-use `.lua` effects tested by the integration suite:

- `preamp.lua` — ±12 dB broadband gain
- `bass_treble.lua` — bass & treble shelving EQ
- `eq_24.lua` — mastering 24-band graphic EQ (25 Hz – 18 kHz) with flat-sum decoupling, Proportional-Q, Stereo/Mid/Side routing & Butterworth cuts
- `width.lua` — stereo mid/side width
- `crossfeed.lua` — Bauer headphone crossfeed
- `karaoke.lua` — 2048-pt spectral STFT vocal remover with bass/air protection, NLMS echo cleanup & pan trim
- `leveler.lua` — envelope-following dynamic leveler
- `chorus.lua` — modulated delay-line chorus
- `flanger.lua` — feedback flanger
- `phaser.lua` — multi-stage all-pass phaser
- `tremolo.lua` — LFO amplitude tremolo with stereo spread
- `reverb.lua` — Schroeder/Freeverb-style algorithmic reverb
- `virtual_bass.lua` — psychoacoustic harmonic bass synthesis
- `vinyl.lua` — turntable record emulation (wow/flutter, RIAA wear, crackle, rumble)
- `pitch_shifter.lua` — dual-tap delay-line pitch shifter, MicroPitch detuner & shimmer

Minimal Lua test fixtures (valid fixtures `gain.lua`, `ui_layout.lua`, `heavy.lua`, and negative refusal fixtures under `refused/`) live in [`tests/fixtures/`](tests/fixtures/).

Benchmark all effects on your machine (10 seconds of stereo 44.1 kHz audio each):

```bash
cargo run --release --example effectcost -- effects
```

## `rackkit-studio` (interactive authoring & testing GUI)

Try it in the browser (client-side WebAssembly + Lua 5.4): **[mattijsf.github.io/rackkit/studio](https://mattijsf.github.io/rackkit/studio/)**

The workspace includes [`studio/`](studio/) (`rackkit-studio`), a desktop & WebAssembly workbench for authoring, verifying, and auditioning `.lua` effects without pulling GUI or audio-device dependencies into the core `rackkit` crate:

```bash
cargo run --release -p rackkit-studio
# Or open specific scripts / a folder directly:
cargo run --release -p rackkit-studio -- effects/reverb.lua
```

- **Live authoring & hot-reload:** In-app syntax-highlighted Lua editor (auto-compile, `Cmd/Ctrl+Enter` apply, `Cmd/Ctrl+S` save) plus external file watching (`notify`) and clear script refusal banners that keep the previous working graph running.
- **Dynamic UI & presets:** Renders `Plugin::params` (including `taper = "log"`), `Plugin::ui` (`slider`, vertical `fader` banks, `toggle`, `choice`, `label`, horizontal `row`s, collapsible `group`s with `enabledBy` dimming), `Param::readout`, tooltips, and presets.
- **Repeatable test sources & verification:** Deterministic generators (sine, log sweep, pink/white noise, impulse + manual trigger, dynamic burst, two-tone, silence, stereo/mono/out-of-phase routing), audio file playback (`WAV`/`FLAC`/`MP3`/`OGG`/`M4A`/`AIFF`), and one-click multi-rate + block-exactness + 10 s CPU verification.
- **Real-time analyzers:** Dry/Wet stereo dBFS meters with peak hold, clip & `NaN`/`Inf` alerts, triggered oscilloscope, 2048-point Hann FFT spectrum analyzer, and live audio-thread DSP CPU cost.

## Building & testing

```bash
cargo test --release
cargo test --no-default-features
cargo clippy --all-targets -- -D warnings
cargo check --no-default-features --target wasm32-unknown-unknown
```

## License & attribution

`rackkit` is licensed under the **Mozilla Public License 2.0** (`MPL-2.0`). See [LICENSE](LICENSE) and [NOTICE](NOTICE).

- You may embed `rackkit` in open-source or proprietary applications, libraries, and games.
- Modifications to `rackkit`'s own files must remain under `MPL-2.0`.
- Please keep copyright and attribution notices intact when distributing software that uses `rackkit`.
