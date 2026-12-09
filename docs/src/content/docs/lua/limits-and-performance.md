---
title: Limits & Performance
description: Sandbox limits, compiler caps, control-rate lifting, block sizing, and benchmarking.
---

## Sandbox & compiler limits

Scripts run with Lua 5.4's `base`, `math`, `string`, and `table` libraries only. `io`, `os`,
`debug`, `package`, `coroutine`, `dofile`, `loadfile`, `load`, `loadstring`, `require`, and
`collectgarbage` are removed.

| Limit | Value | Notes |
| --- | --- | --- |
| Source file size | `256 KiB` | Checked before Lua starts |
| Load/build timeout | `3 s` | Checked every 10 000 Lua VM instructions |
| Lua VM memory | `64 MiB` | Hard allocator cap |
| Audio-rate graph nodes | `512` | Per compiled stream format (runs every sample) |
| Total graph nodes | `2048` | Audio-rate + control-rate combined ceiling |
| Total delay memory | `262 144` samples | Sum of `maxTime` across all `g.delay` nodes (~5.46 s @ 48 kHz) |
| NLMS taps | `128` / node, `512` total | Across all `g.nlms` nodes in a graph |
| Spectral STFT nodes | `8` | Across all `g.spectral` nodes in a graph |
| Feedback / delay ceiling | `±16.0` | Writes to `g.delay` and `g.tapIn` are sanitised and clamped |
| Control tick period | `32` frames | Control-rate instructions update once per 32 frames |
| Required sample rates | `44 100`, `48 000`, `22 050` Hz | `Plugin::load` builds stereo graphs at all three rates |

## Writing fast effects

### 1. Let control-rate lifting work for you

Pure arithmetic, `g.math`, `g.gain`, `g.crossfade`, `g.clip`, and `g.softclip` nodes whose inputs
are only parameters and constants execute once every **32 samples**. Compute parameter curves
(`exp2`, dB headroom, mix weights) from parameter handles rather than mixing audio into them.

Similarly, `g.biquad` recomputes its 5 filter coefficients only once per 32 samples unless `freq`,
`q`, or `gainDb` is driven by an audio-rate node or `g.lfo`, and flat `peaking`/`lowshelf`/`highshelf`
bands (`gainDb == 0`) short-circuit bit-identically with zero MAC overhead. Control-rate nodes count
against the `2048` total node ceiling rather than the `512` audio-rate cap (`Program::audio_len()`
vs `Program::control_len()`).

### 2. Understand `block = 32` vs `block = 1`

`rackkit::graph::compile` picks the largest safe block size up to 32 frames:

- Feed-forward graphs and graphs whose delay reads are constant `>= 32` samples run at
  **`block = 32`**, which minimizes per-instruction dispatch overhead.
- Variable delay times (`time` fed by an LFO or parameter) or `g.tapIn`/`g.tapOut` feedback loops
  shorten the block size down to **`block = 1`**.
- Keep `block = 1` graphs lean when targeting mid-range mobile ARM CPUs or WebAssembly.

### 3. Verify & benchmark

- In [rackkit-studio](/rackkit/studio/), click **Verify & Bench** to check multi-rate builds,
  verify block-vs-frame bit-exactness, and see ballpark CPU budgets across Desktop, iPad/Flagship,
  WASM, and Mid ARM.
- From the command line:
  ```bash
  cargo run --release --example effectcost -- effects
  ```
