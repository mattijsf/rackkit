---
title: DSP Primitives (g.*)
description: Complete reference for all 25 built-in rackkit DSP primitives.
---

Inside `function build(g, ctx)`, `g` exposes 25 built-in DSP primitives:

- **Edge** arguments accept a node handle, a `param.*` handle, a Lua number, or a Lua boolean
  (`true` → `1`, `false` → `0`).
- **Const** arguments must be fixed at build time (a Lua number or string, which may be computed
  from `ctx.sampleRate`, `ctx.channels`, and Lua's `math.*` library).
- `build(g, ctx)` must return a **0-indexed** table `{ [0] = node0, [1] = node1, ... }` covering
  every channel `0 .. ctx.channels - 1`.

---

## Inputs & arithmetic

| Primitive | Signature | Description |
| --- | --- | --- |
| `g.input` | `g.input(ch)` | Audio input for channel `ch` (`0 .. ctx.channels - 1`, Const integer) |
| `g.add` | `g.add(a, b, ...)` | Sum of two or more edges (folded left-to-right) |
| `g.sub` | `g.sub(a, b)` | Difference `a - b` |
| `g.mul` | `g.mul(a, b, ...)` | Product of two or more edges (folded left-to-right) |
| `g.div` | `g.div(a, b)` | Quotient `a / b` (division by ~0 yields `0`) |
| `g.min` | `g.min(a, b)` | Minimum of `a` and `b` |
| `g.max` | `g.max(a, b)` | Maximum of `a` and `b` |

---

## Gain, mixing & shaping

| Primitive | Arguments | Defaults & behavior |
| --- | --- | --- |
| `g.gain` | `{ input = Edge, db = Edge }` | Multiplies `input` by `10^(db / 20)` |
| `g.crossfade` | `g.crossfade(a, b, t)` | Linear blend `a + (b - a) * t` (`t = 0` → `a`, `t = 1` → `b`) |
| `g.clip` | `{ input = Edge, min = Edge, max = Edge }` | Hard-clamps `input` into `[min, max]` |
| `g.softclip` | `{ input = Edge, drive = Edge, knee = Const? }` | Applies `input * drive`; linear up to `knee` (default `0`), smoothly saturates toward `±1` above `knee` |
| `g.sanitise` | `g.sanitise(input)` | Replaces `NaN`, `±Inf`, and denormals (`|x| < 1e-20`) with `0` |

---

## Math functions (`g.math`)

```lua
local hz = g.mul(0.05, g.math { input = g.mul(rate, 10.27), fn = "exp2" })
```

| Option | Kind | Required | Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal or control edge |
| `fn` | Const | yes | `"exp2"`, `"log2"`, `"sin"`, `"cos"`, `"tan"`, `"tanh"`, `"sqrt"`, `"abs"`, `"recip"`, `"neg"`, `"floor"`, `"round"` |

---

## Filters

### `g.biquad`

Double-precision (`f64`) second-order IIR filter supporting classic RBJ Audio EQ Cookbook
(`design = "rbj"`, default) and Martin Vicanek's Nyquist-matched design (`design = "matched"`,
eliminating bilinear cramping near Nyquist for `peaking`, `lowpass`, and `highpass`). Coefficients
update automatically at control rate (every 32 frames) whenever `freq`, `q`, and `gainDb` depend
only on parameters and constants, and flat `peaking`/`lowshelf`/`highshelf` bands (`gainDb == 0`)
short-circuit bit-identically with zero MAC overhead.

```lua
local low = g.biquad {
  input = g.input(ch),
  kind = "peaking",
  design = "matched",
  freq = 1000,
  q = 2.4,
  gainDb = gain,
}
```

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to filter |
| `kind` | Const | yes | `"lowpass"`, `"highpass"`, `"bandpass"`, `"notch"`, `"allpass"`, `"peaking"`, `"lowshelf"`, `"highshelf"` |
| `design` | Const | no | `"rbj"` (default) or `"matched"` (Vicanek Nyquist-matched for `peaking`, `lowpass`, `highpass`) |
| `freq` | Edge | yes | Cutoff/center frequency in Hz (clamped to `[1, 0.49 * sampleRate]`) |
| `q` | Edge | yes | Quality factor (`>= 0.05`) |
| `gainDb` | Edge | no | Shelf/peaking gain in dB (default `0`) |

### `g.onepole`

First-order leaky integrator: `y[n] = x[n] + (y[n-1] - x[n]) * coeff`.
For a low-pass cutoff `fc`, compute `coeff = math.exp(-2 * math.pi * fc / ctx.sampleRate)`.

| Option | Kind | Required | Description |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to filter |
| `coeff` | Edge | yes | Smoothing / pole coefficient |

### `g.allpass1`

First-order all-pass filter (`y[n] = coeff * x[n] + x[n-1] - coeff * y[n-1]`), clamped to
`±ceiling`. Ideal for phaser stages and reverb diffusion.

| Option | Kind | Required | Default / Range |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to filter |
| `coeff` | Edge | yes | All-pass coefficient (typically `(-1, 1)`) |
| `ceiling` | Const | no | `1.0` (must be `> 0` and `<= 16.0`) |

---

## Delays & feedback loops

### `g.delay`

Circular delay line holding up to `maxTime` samples. Reads happen **before** writes each frame, so
loops through a `g.delay` have an exact round-trip delay of `time` samples.

| Option | Kind | Required | Default / Range |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal written into the line |
| `maxTime` | Const | yes | Allocated capacity in **samples** (`>= 1`; graph sum `<= 262 144`) |
| `time` | Edge | yes | Read delay in **samples** (clamped to `[1, maxTime]`) |
| `interp` | Const | no | `"linear"` (default) or `"none"` (nearest sample) |

### `g.tap`

Additional read tap from an existing `g.delay` line handle (shares its buffer with zero extra
memory).

| Option | Kind | Required | Notes |
| --- | --- | --- | --- |
| `line` | Const | yes | Handle returned directly by `g.delay` |
| `time` | Edge | yes | Tap delay in **samples** |
| `interp` | Const | no | `"linear"` (default) or `"none"` |

### `g.tapIn` & `g.tapOut`

Named single-sample (`z^-1`) feedback pair:

```lua
local fb = g.tapOut("fb0")
local fed = g.add(g.input(0), g.mul(fb, 0.5))
local delayed = g.delay { input = fed, maxTime = 2048, time = 480 }
g.tapIn("fb0", delayed)
```

- Each string `name` must have **exactly one** `g.tapIn(name, source)` and **exactly one**
  `g.tapOut(name)`.
- `g.tapIn` writes only and returns nothing; do not wire it into another node or output.
- Values written into `g.tapIn` and `g.delay` are sanitised and clamped to `±16.0`.

---

## Modulation, dynamics & noise

### `g.lfo`

Low-frequency oscillator outputting values in `[-1, 1]`.

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `rate` | Edge | yes | Frequency in Hz |
| `shape` | Const | yes | `"sine"` or `"triangle"` |
| `phase` | Edge | no | Phase offset in turns (`0..1`, default `0`; `0.25` = quadrature) |

### `g.envelope`

Envelope follower outputting a non-negative amplitude estimate.

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to measure |
| `attack` | Const | yes | Attack time in **milliseconds** (`0` = instant) |
| `release` | Const | yes | Release time in **milliseconds** (`0` = instant) |
| `kind` | Const | no | `"peak"` (default, `|x|`) or `"rms"` |

### `g.noise`

Deterministic LCG white noise generator outputting values in `[-1, 1]`.

| Option | Kind | Required | Default |
| --- | --- | --- | --- |
| `seed` | Const | no | `0` (pass distinct integers per channel for stereo noise) |

---

## Adaptive & spectral DSP

### `g.nlms`

Adaptive Normalized Least-Mean-Squares FIR canceller. Adapts a `taps`-length FIR filter on `ref` to
predict and subtract correlated energy from `input`, returning the residual error signal.

| Option | Kind | Required | Default / Range |
| --- | --- | --- | --- |
| `input` | Edge | yes | Target signal `d[n]` |
| `ref` | Edge | yes | Reference signal `x[n]` |
| `rate` | Edge | no | Adaptation step size `mu` (default `0.1`, clamped to `[0, 1.5]`) |
| `taps` | Const | no | FIR tap count (default `32`, integer `1..128`; max `512` total) |
| `leak` | Const | no | Per-sample weight leakage (default `0.0005`, range `[0, 0.1]`) |

### `g.spectral`

Streaming 4×-overlap-add Hann-windowed STFT processor running in pure safe Rust with zero
audio-thread allocations. Processing latency is one FFT frame (`size` samples).

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Primary signal |
| `mode` | Const | yes | `"side"`, `"center"`, `"subtract"`, `"vocoder"`, `"gate"` |
| `ref` | Edge | no | Secondary / reference signal (default `0`) |
| `amount` | Edge | no | Wet effect mix in `[0, 1]` (default `1.0`) |
| `focus` | Edge | no | Mode-specific selectivity / threshold in `[0, 1]` (default `0.5`) |
| `size` | Const | no | FFT frame size: `256`, `512`, `1024` (default), or `2048` |

**Mode details:**

- `"side"` — Cancels stereo-coherent center energy shared by `input` and `ref` while preserving
  panned instruments (`focus` sets the coherence deadzone).
- `"center"` — Isolates stereo-coherent center energy shared by `input` and `ref`.
- `"subtract"` — Spectral subtraction attenuating bins strong in `ref` (`focus` scales
  over-subtraction).
- `"vocoder"` — Imprints the smoothed spectral envelope of `ref` (modulator) onto `input`
  (carrier), with `focus` controlling envelope smoothing and formant bandwidth.
- `"gate"` — Per-bin spectral noise gate (`focus` maps threshold logarithmically from `-72 dB` to
  `-12 dB`).
