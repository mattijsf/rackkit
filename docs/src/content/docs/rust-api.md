---
title: Embedding in Rust
description: Using rackkit::graph, rackkit::lua, and rackkit::rack in your Rust application.
---

`rackkit` is structured into three layers controlled by Cargo features so you only pay for what
your host needs. For full type signatures, see the [generated rustdoc](/rackkit/api/rackkit/).

## 1. Single effect (`rackkit::lua` + `rackkit::graph`)

Use `Plugin` and `Engine` directly when your host manages its own routing or single-effect slots:

```rust
use rackkit::graph::Engine;
use rackkit::lua::Plugin;

let plugin = Plugin::load(source)?;
let program = plugin.build(48_000, 2)?;
let mut engine = Engine::new(program);

// Update parameter 0 (by index in `plugin.params`)
engine.set_parameter(0, 3.0);

// Process interleaved stereo f32 samples in place
engine.run(&mut interleaved_buffer);
```

## 2. Lock-free multi-effect rack (`rackkit::rack`)

`Rack` lives on your UI/control thread; `Rack::connect(sample_rate)` hands you a `RackVoice` to
move onto your audio callback thread.

```rust
use rackkit::lua::Plugin;
use rackkit::rack::Rack;

let mut rack = Rack::default();
rack.add(Plugin::load(source_a)?, true);
rack.add(Plugin::load(source_b)?, false);

// Move `voice` to the real-time audio callback
let mut voice = rack.connect(48_000);

// On the control thread:
rack.set_parameter(0, 0, 6.0);
rack.set_enabled(1, true);
rack.collect(); // reclaim retired engines off the audio thread

// On the audio thread (zero locks, zero allocations):
voice.run(&mut interleaved_stereo_buffer);
```

## 3. Core engine only (`default-features = false`)

For `wasm32-unknown-unknown` or minimal embedded hosts where graphs are constructed or deserialized
without bundling the vendored Lua 5.4 C runtime:

```toml
[dependencies]
rackkit = { version = "0.1", default-features = false }
```

This exposes `rackkit::graph::{compile, Arg, Edge, Engine, Graph, Node, ParamRate, Prim, Program}`
with zero third-party dependencies.
