---
title: How It Works
description: From sandboxed Lua script to compiled, block-executed Rust DSP.
---

`rackkit` separates **authoring** (Lua 5.4 at load/build time) from **execution** (a flat Rust
bytecode-like `Program` running on the audio thread).

## 1. Sandboxed load & validation

When `Plugin::load(source)` runs:

1. Source size is capped at **256 KiB**.
2. A fresh Lua 5.4 VM starts with only `base`, `math`, `string`, and `table` loaded. `dofile`,
   `loadfile`, `load`, `loadstring`, `require`, and `collectgarbage` are stripped by the prelude.
3. Hard caps enforce a **64 MiB** memory limit and a **3-second** wall-clock timeout (checked
   every 10 000 VM instructions).
4. The prelude records `plugin`, `param.*`, `presets`, and `ui` into an internal table, which Rust
   validates.
5. `Plugin::load` immediately runs `build(g, ctx)` and compiles the resulting graph for stereo
   (`channels = 2`) at **44 100 Hz**, **48 000 Hz**, and **22 050 Hz**. Every `enabledBy` toggle in
   `ui {}` is also checked to ensure the graph actually reads it.

If anything fails, the plug-in is refused with a single-line diagnostic—and in `rackkit-studio` or
`Rack`, the previously active graph keeps playing uninterrupted.

## 2. Graph compilation

`rackkit::graph::compile` converts the recorded graph into a `Program`:

- **Validation:** checks every primitive's required/optional options, enum words, ranges, feedback
  pair uniqueness (`tapIn`/`tapOut`), total delay memory (≤ 262 144 samples), node count
  (≤ 512 audio-rate, ≤ 2048 total), NLMS taps (≤ 512 total), spectral node count (≤ 8), and
  zero-delay cycles.
- **Topological ordering:** `g.delay` reads and `g.tapOut` reads break cycles cleanly; `g.delay`
  writes and `g.tapIn` writes are deferred to the end of each frame so feedback loops have exact
  delays.
- **Control-rate lifting:** pure nodes fed only by parameters and constants run once every
  **32 frames** (`CONTROL_PERIOD = 32`). `g.biquad` runs its filter state in double precision
  (`f64`), lifts coefficient updates to control rate whenever `freq`, `q`, and `gainDb` are
  control-rate, and short-circuits flat (`gainDb == 0`) peaking/shelf bands bit-identically.
- **Block sizing:** the compiler chooses the largest safe block size up to `32` frames
  (`Program::block()`):
  - Feed-forward graphs and graphs whose delay reads are constant `>= 32` samples run at
    **`block = 32`**, executing each instruction across 32 samples in a tight loop.
  - Variable delay times (`g.delay` / `g.tap` driven by an LFO or param) or `g.tapIn`/`g.tapOut`
    feedback pairs reduce the block size down to the shortest dependency (as low as **`block = 1`**).
  - Both paths share the exact same per-sample primitive arithmetic (`src/graph/prims.rs`), so
    block execution and frame-by-frame execution are bit-for-bit identical.

## 3. Lock-free real-time execution

`Engine::new(program)` allocates all working registers, filter states, delay lines, NLMS buffers,
and STFT FFT buffers **once** at construction time. `Engine::run(&mut samples)` never allocates.

When using `rackkit::rack::Rack`:

- The UI/control thread pushes `Plugin` swaps, parameter updates, bypass toggles, and order
  changes into an `rtrb` SPSC ring buffer.
- The audio thread's `RackVoice::run` drains pending commands, applies 20 ms equal-gain crossfades
  when toggling or swapping effects, and retires old engines back through a return ring buffer so
  `Rack::collect` drops them safely off the audio thread.
