---
title: Introduction
description: Overview of rackkit's architecture, features, and design goals.
---

`rackkit` is a cross-platform, real-time audio DSP graph engine and effects rack scripted in
sandboxed Lua.

Instead of interpreting Lua per audio sample—or shipping platform-specific native plug-in
binaries—a `.lua` plug-in runs **once** at load/build time to describe its controls, presets,
UI layout, and a static graph of built-in DSP primitives. `rackkit` checks the graph and compiles
it into a flat instruction stream executed in pure, safe Rust (`#![forbid(unsafe_code)]`).

## Key properties

- **No Lua on the audio thread:** Lua runs only during `Plugin::load` and `Plugin::build`. Once
  compiled into a `Program`, `Engine::run` executes pure Rust with zero heap allocations and zero
  garbage collection.
- **Deterministic & portable:** With `default-features = false`, `rackkit::graph` has **zero
  dependencies** (standard library only) and builds identically for macOS, Windows, Linux, Android,
  and `wasm32-unknown-unknown`.
- **Safe sandboxing:** Untrusted `.lua` plug-ins cannot access files, OS APIs, or `require`, and
  are bounded by strict memory (64 MiB), timeout (3 s), node count (512 audio-rate / 2048 total),
  and delay-line limits.
- **Composable rack:** `rackkit::rack` connects a control thread (`Rack`) to an audio thread
  (`RackVoice`) over a lock-free SPSC ring buffer (`rtrb`) with click-free toggling and smoothed
  parameter updates.
- **No audio device coupling:** `rackkit` opens no files, spawns no threads, and ties itself to no
  audio backend. Hand it script text and interleaved `&mut [f32]` sample buffers.

## Feature flags

| Feature | Default | Dependencies | Enables |
| --- | --- | --- | --- |
| *(none)* | — | *(none)* | `rackkit::graph` — pure-Rust DSP graph compiler & block executor |
| `lua` | yes | `mlua` (vendored Lua 5.4) | `rackkit::lua` — sandboxed `.lua` plug-in loader (`Plugin`, `Param`, `Preset`, `Widget`) |
| `rack` | yes | `lua`, `rtrb` | `rackkit::rack` — lock-free multi-effect chain (`Rack`, `RackVoice`) |

## Next steps

- [Getting Started](/rackkit/getting-started/) — write and test your first `.lua` effect.
- [DSP Primitives Reference](/rackkit/lua/primitives/) — full catalog of all 25 `g.*` primitives.
- [Launch rackkit-studio](/rackkit/studio/) — edit and audition effects live in your browser.
