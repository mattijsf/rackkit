---
title: Getting Started
description: Write, test, and audition your first Lua audio effect in rackkit.
---

A `rackkit` effect is a single `.lua` file with four optional/required top-level sections:

1. `plugin { ... }` — metadata (required)
2. `param.number` / `param.toggle` / `param.choice` — controls (optional)
3. `presets { ... }` and `ui { ... }` — presets and layout (optional)
4. `function build(g, ctx)` — wires inputs, parameters, and DSP primitives into outputs (required)

## Your first effect

Save this as `tilt_tone.lua` or paste it directly into [rackkit-studio](/rackkit/studio/):

```lua
plugin {
  id = "example.tilt_tone",
  name = "Tilt Tone",
  version = "1.0.0",
  author = "You",
  about = "Bass and treble shelves with automatic headroom compensation.",
}

local bass = param.number {
  id = "bass",
  name = "Bass",
  min = -12,
  max = 12,
  default = 0,
  unit = "db",
  help = "Low-shelf gain at 100 Hz.",
}

local treble = param.number {
  id = "treble",
  name = "Treble",
  min = -12,
  max = 12,
  default = 0,
  unit = "db",
  help = "High-shelf gain at 8 kHz.",
}

local bassOn = param.toggle {
  id = "bassOn",
  name = "Bass Shelf",
  default = true,
}

presets {
  { name = "Flat", values = { bass = 0, treble = 0, bassOn = true } },
  { name = "Warm", values = { bass = 4, treble = -2, bassOn = true } },
  { name = "Bright", values = { bass = 0, treble = 4, bassOn = true } },
}

ui {
  group("Low End", {
    slider(bass),
  }, { enabledBy = bassOn }),
  slider(treble),
}

function build(g, ctx)
  local activeBass = g.mul(bass, bassOn)
  local headroom = g.mul(g.max(g.max(activeBass, treble), 0), -1)

  local out = {}
  for ch = 0, ctx.channels - 1 do
    local low = g.biquad {
      input = g.input(ch),
      kind = "lowshelf",
      freq = 100,
      q = 1,
      gainDb = activeBass,
    }
    local high = g.biquad {
      input = low,
      kind = "highshelf",
      freq = 8000,
      q = 1,
      gainDb = treble,
    }
    out[ch] = g.gain { input = high, db = headroom }
  end
  return out
end
```

## Notice how `build(g, ctx)` works

- Channels are **0-indexed**: loop `for ch = 0, ctx.channels - 1 do` and return a table with
  `out[0]`, `out[1]`, etc.
- Parameters (`bass`, `treble`, `bassOn`) are passed **directly as edges** into `g.mul`, `g.max`,
  `g.biquad`, and `g.gain`. You do not read their values in Lua—Lua builds the wiring once, and
  the compiled Rust engine reads the smoothed parameter values in real time.
- Because `activeBass` and `headroom` depend only on parameters and constants, `rackkit`
  automatically lifts them to **control rate** (evaluated once every 32 samples).

## Running it from Rust

Add `rackkit` to `Cargo.toml`:

```toml
[dependencies]
rackkit = "0.1"
```

Load, build, and process an interleaved stereo `f32` buffer:

```rust
use rackkit::graph::Engine;
use rackkit::lua::Plugin;

fn main() -> Result<(), String> {
    let source = std::fs::read_to_string("tilt_tone.lua").map_err(|e| e.to_string())?;
    let plugin = Plugin::load(&source)?;

    let program = plugin.build(48_000, 2)?;
    let mut engine = Engine::new(program);
    engine.set_parameter(0, 4.0); // bass = +4 dB

    let mut samples = vec![0.25_f32; 512]; // 256 interleaved stereo frames
    engine.run(&mut samples);
    Ok(())
}
```

## Auditioning in Studio

- **In the browser:** open [rackkit-studio](/rackkit/studio/), click **+ New**, and start editing
  with live autocomplete, inline signal probes, and real-time analyzers.
- **On desktop:** run `cargo run --release -p rackkit-studio -- tilt_tone.lua` for external
  editor hot-reloading and native audio output.
