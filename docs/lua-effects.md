# Writing Lua Effects for `rackkit`

A `rackkit` effect is a single `.lua` file that runs **once at load/build time** inside a sandboxed
Lua 5.4 VM to declare its metadata, parameters, presets, optional UI layout, and a static graph of
built-in DSP primitives. `rackkit` validates and compiles that graph into a flat native Rust
instruction stream. **No Lua ever executes on the audio thread.**

You can author, inspect, and audition `.lua` effects live in the browser at
[mattijsf.github.io/rackkit](https://mattijsf.github.io/rackkit/) or locally via
`cargo run --release -p rackkit-studio`.

---

## Table of Contents

1. [Anatomy of a `.lua` Plug-in](#anatomy-of-a-lua-plug-in)
2. [Sandbox & Compiler Limits](#sandbox--compiler-limits)
3. [Metadata (`plugin {}`)](#metadata-plugin-)
4. [Parameters (`param.*`)](#parameters-param)
5. [Presets (`presets {}`)](#presets-presets-)
6. [UI Layout (`ui {}`)](#ui-layout-ui-)
7. [Building the Graph (`build(g, ctx)`)](#building-the-graph-buildg-ctx)
8. [DSP Primitives Reference (`g.*`)](#dsp-primitives-reference-g)
   - [Inputs & Arithmetic](#inputs--arithmetic)
   - [Gain, Mixing & Shaping](#gain-mixing--shaping)
   - [Math Functions (`g.math`)](#math-functions-gmath)
   - [Filters](#filters)
   - [Delays & Feedback Loops](#delays--feedback-loops)
   - [Modulation, Dynamics & Noise](#modulation-dynamics--noise)
   - [Adaptive & Spectral DSP](#adaptive--spectral-dsp)
9. [Performance, Block Size & Verification](#performance-block-size--verification)

---

## Anatomy of a `.lua` Plug-in

```lua
plugin {
  id = "example.tilt_tone",
  name = "Tilt Tone",
  version = "1.0.0",
  author = "You",
  about = "Simple bass and treble shelf EQ with headroom compensation.",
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

local bypass_bass = param.toggle {
  id = "bassOn",
  name = "Enable Bass",
  default = true,
}

presets {
  { name = "Flat", values = { bass = 0, treble = 0, bassOn = true } },
  { name = "Warm", values = { bass = 4, treble = -2, bassOn = true } },
}

ui {
  group("Low End", {
    slider(bass),
  }, { enabledBy = bypass_bass }),
  slider(treble),
}

function build(g, ctx)
  local activeBass = g.mul(bass, bypass_bass)
  local headroom = g.mul(g.max(g.max(activeBass, treble), 0), -1)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local low = g.biquad { input = g.input(ch), kind = "lowshelf", freq = 100, q = 1, gainDb = activeBass }
    local high = g.biquad { input = low, kind = "highshelf", freq = 8000, q = 1, gainDb = treble }
    out[ch] = g.gain { input = high, db = headroom }
  end
  return out
end
```

### Lifecycle

1. `Plugin::load(source)` executes the top-level script in a clean sandbox to collect `plugin`,
   `param.*`, `presets`, and `ui`.
2. `Plugin::load` immediately test-builds and compiles `build(g, ctx)` for stereo (`channels = 2`)
   at **44 100 Hz**, **48 000 Hz**, and **22 050 Hz** so invalid graphs, sample-rate bugs, or
   unused `enabledBy` switches are rejected upfront.
3. Whenever the audio stream connects or changes sample rate / channel count, the host calls
   `Plugin::build(sample_rate, channels)` to compile a native `Program` for that exact format.

---

## Sandbox & Compiler Limits

Scripts run with Lua 5.4's `base`, `math`, `string`, and `table` libraries only. `io`, `os`,
`debug`, `package`, `coroutine`, `dofile`, `loadfile`, `load`, `loadstring`, `require`, and
`collectgarbage` are unavailable.

| Limit | Value | Notes |
| --- | --- | --- |
| Source size | `256 KiB` | Refused before Lua executes |
| Load/build timeout | `3 s` | Checked every 10 000 VM instructions |
| Lua VM memory | `64 MiB` | Hard allocator limit |
| Graph nodes | `512` | Total compiled graph nodes per stream format |
| Total delay memory | `262 144` samples | Sum of `maxTime` across all `g.delay` lines (~5.46 s @ 48 kHz) |
| NLMS taps | `128` per node / `512` total | Across all `g.nlms` nodes in the graph |
| Spectral STFT nodes | `8` | Across all `g.spectral` nodes in the graph |
| Feedback / delay ceiling | `±16.0` | Signals written to delay lines or `tapIn` are clamped and sanitised |
| Control tick period | `32` frames | Control-rate nodes evaluate once per 32 frames |

---

## Metadata (`plugin {}`)

Every script must call `plugin { ... }` once at top level.

| Field | Required | Type | Description |
| --- | --- | --- | --- |
| `id` | yes | string | Globally unique reverse-DNS identifier (e.g. `"com.example.chorus"`) |
| `name` | yes | string | Human-readable name displayed in the rack |
| `version` | yes | string | Semantic version string (e.g. `"1.0.0"`) |
| `author` | no | string | Author or organization name |
| `about` | no | string | One- or two-sentence description of the effect |
| `api` | no | number | Schema version; omit or set to `1` (any other value is refused) |

---

## Parameters (`param.*`)

Declare parameters at top level before `build`. Each call returns a parameter handle that can be
passed directly as an edge into any DSP primitive (and referenced by `ui` widgets).

Parameter `id`s must be unique within a plug-in.

### `param.number { ... }`

Continuous numeric control rendered as a slider.

| Field | Required | Default | Description |
| --- | --- | --- | --- |
| `id` | yes | — | Unique key used for state persistence and presets |
| `name` | no | `id` | Display label |
| `min` | no | `0` | Minimum value |
| `max` | no | `1` | Maximum value |
| `default` | yes | — | Initial value (must be within `[min, max]`) |
| `smooth` | no | `20` | Smoothing time in milliseconds (`0` = instant jump) |
| `unit` | no | `""` | Display unit symbol (see valid units below) |
| `help` | no | `""` | Tooltip text |
| `display` | no | `{}` | Optional table: `{ scale = 1, decimals = nil, zero = "" }` |

**Valid `unit` values:**

| `unit` | Rendered suffix |
| --- | --- |
| `""` | *(none; if `scale == 1` and `max <= 1`, displays `0..100`)* |
| `"db"` | ` dB` |
| `"hz"` | ` Hz` |
| `"khz"` | ` kHz` |
| `"ms"` | ` ms` |
| `"s"` | ` s` |
| `"pc"` | ` %` *(if `scale == 1`, renders `value * 100` as an integer)* |
| `"semitone12TET"` | ` st` |
| `"coef"` | *(bare number)* |
| `"degree"` | `°` |
| `"bar"` | ` bars` |

**`display` formatting rules (`Param::readout`):**
- If `zero` is non-empty and `value <= min`, displays `zero` (e.g. `"Off"`).
- Otherwise multiplies `value` by `scale` (default `1`), formats with `decimals` decimal places
  (inferred as `1` if `(max - min) * scale <= 50`, else `0`), and appends the unit symbol.

### `param.toggle { ... }`

Boolean switch (`0.0` when off, `1.0` when on inside the DSP graph).

| Field | Required | Default | Description |
| --- | --- | --- | --- |
| `id` | yes | — | Unique key |
| `name` | no | `id` | Display label |
| `default` | yes | — | Boolean `true` or `false` |
| `smooth` | no | `20` | Crossfade/smoothing time in ms (`0` = hard switch) |
| `help` | no | `""` | Tooltip text |

### `param.choice { ... }`

Discrete selector mapping named options to numeric values. Choices always jump (`smooth = 0`) so
intermediate values are never visited.

```lua
local shape = param.choice {
  id = "shape",
  name = "LFO Shape",
  options = { Sine = 0, Triangle = 1 },
  default = "Sine",
}
```

| Field | Required | Description |
| --- | --- | --- |
| `id` | yes | Unique key |
| `name` | no | Display label (defaults to `id`) |
| `options` | yes | Non-empty table `{ Label = number, ... }` (sorted by numeric value) |
| `default` | yes | Option name string matching a key in `options` |
| `help` | no | Tooltip text |

---

## Presets (`presets {}`)

Optional list of named parameter snapshots. Keys in `values` match parameter `id`s and take numbers
or booleans (`true`/`false` for toggles). Unspecified parameters keep their current value (or
default when resetting).

```lua
presets {
  { name = "Subtle", values = { mix = 0.25, depth = 0.4 } },
  { name = "Lush",   values = { mix = 0.55, depth = 0.85, wide = true } },
}
```

---

## UI Layout (`ui {}`)

Optional declarative layout. When omitted, the host renders all parameters in declaration order.

| Helper | Signature | Options (`opts`) | Notes |
| --- | --- | --- | --- |
| `slider` | `slider(numParam, opts)` | `label`, `help` | Must receive a `param.number` |
| `toggle` | `toggle(togParam, opts)` | `label`, `help` | Must receive a `param.toggle` |
| `choice` | `choice(chParam, opts)` | `label`, `help` | Must receive a `param.choice` |
| `label` | `label(text, opts)` | `label` | Static caption / note text |
| `group` | `group(title, items, opts)` | `label`, `help`, `enabledBy` | Collapsible/bordered section; groups may nest |

**`enabledBy` rule:** Pass a `param.toggle` handle to `group("Title", { ... }, { enabledBy = sw })`.
The host shows the toggle on the group header and dims its controls when off. The loader verifies
that the graph actually reads `sw`—an unread `enabledBy` toggle is refused so a dimmed group can
never silently keep processing audio.

---

## Building the Graph (`build(g, ctx)`)

Every plug-in must define a global function `build(g, ctx)`:

- `ctx.sampleRate` — stream sample rate in Hz (e.g. `44100`, `48000`, `96000`).
- `ctx.channels` — number of interleaved channels (typically `2` for stereo, `1` for mono).
- Return a **0-indexed** table `{ [0] = node0, [1] = node1, ... }` with one output node (or number
  or parameter) for every channel `0 .. ctx.channels - 1`.

Any primitive input marked **Edge** accepts a node handle, a `param.*` handle, a Lua number, or a
Lua boolean (`true` → `1`, `false` → `0`). Any option marked **Const** must be fixed at build time
(a Lua number or string, computed freely from `ctx.sampleRate`, `math.*`, etc.).

---

## DSP Primitives Reference (`g.*`)

### Inputs & Arithmetic

| Primitive | Signature | Description |
| --- | --- | --- |
| `g.input` | `g.input(ch)` | Audio input for channel `ch` (`0 .. ctx.channels - 1`, Const integer) |
| `g.add` | `g.add(a, b, ...)` | Sum of 2 or more edges (folded left-to-right) |
| `g.sub` | `g.sub(a, b)` | Difference `a - b` |
| `g.mul` | `g.mul(a, b, ...)` | Product of 2 or more edges (folded left-to-right) |
| `g.div` | `g.div(a, b)` | Quotient `a / b` (division by ~0 returns `0`) |
| `g.min` | `g.min(a, b)` | Minimum of `a` and `b` |
| `g.max` | `g.max(a, b)` | Maximum of `a` and `b` |

### Gain, Mixing & Shaping

| Primitive | Arguments | Defaults & Notes |
| --- | --- | --- |
| `g.gain` | `{ input = Edge, db = Edge }` | Multiplies `input` by $10^{\text{db}/20}$ |
| `g.crossfade` | `g.crossfade(a, b, t)` | Linear blend `a + (b - a) * t` (`t = 0` → `a`, `t = 1` → `b`) |
| `g.clip` | `{ input = Edge, min = Edge, max = Edge }` | Hard clamps `input` to `[min, max]` |
| `g.softclip` | `{ input = Edge, drive = Edge, knee = Const? }` | Applies `input * drive`, unchanged up to `knee` (default `0`), smoothly saturates toward `±1` above `knee` |
| `g.sanitise` | `g.sanitise(input)` | Replaces `NaN`, `±Inf`, and denormals (`|x| < 1e-20`) with `0` |

### Math Functions (`g.math`)

```lua
local hz = g.mul(0.05, g.math { input = g.mul(rate, 10.27), fn = "exp2" })
```

| Option | Kind | Required | Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Input signal or control value |
| `fn` | Const | yes | `"exp2"`, `"log2"`, `"sin"`, `"cos"`, `"tan"`, `"tanh"`, `"sqrt"`, `"abs"`, `"recip"`, `"neg"`, `"floor"`, `"round"` |

### Filters

#### `g.biquad { input, kind, freq, q, gainDb? }`

RBJ Audio EQ Cookbook second-order IIR filter. When `freq`, `q`, and `gainDb` depend only on
parameters and constants, coefficients automatically update at control rate (every 32 frames)
instead of every sample.

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to filter |
| `kind` | Const | yes | `"lowpass"`, `"highpass"`, `"bandpass"`, `"notch"`, `"allpass"`, `"peaking"`, `"lowshelf"`, `"highshelf"` |
| `freq` | Edge | yes | Corner/center frequency in Hz (clamped to `[1, 0.49 * sampleRate]`) |
| `q` | Edge | yes | Quality factor (`>= 0.05`) |
| `gainDb` | Edge | no | Shelf/peaking gain in dB (default `0`) |

#### `g.onepole { input, coeff }`

First-order leaky integrator: `y[n] = x[n] + (y[n-1] - x[n]) * coeff`.
Use `coeff = math.exp(-2 * math.pi * fc / ctx.sampleRate)` for a low-pass cutoff `fc`.

#### `g.allpass1 { input, coeff, ceiling? }`

First-order all-pass filter (ideal for phasers and diffusion networks):
`y[n] = coeff * x[n] + x[n-1] - coeff * y[n-1]`, clamped to `±ceiling`.

| Option | Kind | Required | Default / Range |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to filter |
| `coeff` | Edge | yes | All-pass coefficient (typically `(-1, 1)`) |
| `ceiling` | Const | no | `1.0` (must be `> 0` and `<= 16.0`) |

### Delays & Feedback Loops

#### `g.delay { input, maxTime, time, interp? }`

Circular delay line holding up to `maxTime` samples (allocated once at compile time).

| Option | Kind | Required | Default / Range |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal written into the delay line |
| `maxTime` | Const | yes | Maximum delay in **samples** (`>= 1`; total across graph `<= 262 144`) |
| `time` | Edge | yes | Read delay in **samples** (clamped to `[1, maxTime]`) |
| `interp` | Const | no | `"linear"` (default, smooth modulated delays) or `"none"` (nearest sample) |

Delay lines read **before** writing each frame, so a loop that passes through a `g.delay` is legal
with an exact round-trip delay of `time` samples.

#### `g.tap { line, time, interp? }`

Additional read tap from an existing `g.delay` line handle (zero extra delay memory).

| Option | Kind | Required | Notes |
| --- | --- | --- | --- |
| `line` | Const | yes | Node handle returned directly by `g.delay` |
| `time` | Edge | yes | Tap delay in **samples** |
| `interp` | Const | no | `"linear"` (default) or `"none"` |

#### `g.tapIn(name, source)` & `g.tapOut(name)`

Single-sample (`z⁻¹`) named feedback pair for arbitrary feedback loops (flangers, FDN reverbs,
self-modulating filters).

- Each `name` (string) must have **exactly one** `g.tapIn` and **exactly one** `g.tapOut`.
- `g.tapIn` returns nothing (do not wire it into another node or channel output); read from
  `g.tapOut(name)` instead.
- Signals written to `g.tapIn` are sanitised and held within `±16.0`.

```lua
local fb = g.tapOut("loop0")
local fed = g.add(g.input(0), g.mul(fb, 0.5))
local delayed = g.delay { input = fed, maxTime = 2048, time = 480 }
g.tapIn("loop0", delayed)
```

### Modulation, Dynamics & Noise

#### `g.lfo { rate, shape, phase? }`

Low-frequency oscillator outputting values in `[-1, 1]`.

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `rate` | Edge | yes | Frequency in Hz |
| `shape` | Const | yes | `"sine"` or `"triangle"` |
| `phase` | Edge | no | Phase offset in turns (`0..1`, default `0`; use `0.25` for quadrature) |

#### `g.envelope { input, attack, release, kind? }`

Envelope follower outputting a non-negative amplitude estimate.

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Signal to measure |
| `attack` | Const | yes | Attack time in **milliseconds** (`0` = instant) |
| `release` | Const | yes | Release time in **milliseconds** (`0` = instant) |
| `kind` | Const | no | `"peak"` (default, rectified `|x|`) or `"rms"` (root-mean-square) |

#### `g.noise { seed? }`

Deterministic LCG white noise generator outputting uniform values in `[-1, 1]`. Pass distinct
integer `seed` values per channel for decorrelated stereo noise (default `0`).

### Adaptive & Spectral DSP

#### `g.nlms { input, ref, rate?, taps?, leak? }`

Adaptive Normalized Least-Mean-Squares (NLMS) FIR canceller. Adapts a `taps`-length FIR filter on
`ref` to predict and subtract correlated energy from `input`, returning the residual error signal.

| Option | Kind | Required | Default / Range |
| --- | --- | --- | --- |
| `input` | Edge | yes | Target signal `d[n]` |
| `ref` | Edge | yes | Reference signal `x[n]` |
| `rate` | Edge | no | Adaptation step size `μ` (default `0.1`, clamped to `[0, 1.5]`) |
| `taps` | Const | no | FIR length (default `32`, integer `1..128`; max `512` total across graph) |
| `leak` | Const | no | Weight leakage per sample (default `0.0005`, range `[0, 0.1]`) |

#### `g.spectral { input, mode, ref?, amount?, focus?, size? }`

Streaming 4×-overlap-add Hann-windowed STFT processor running in pure safe Rust with zero
audio-thread allocations. Latency is one FFT frame (`size` samples).

| Option | Kind | Required | Default / Values |
| --- | --- | --- | --- |
| `input` | Edge | yes | Primary audio channel |
| `mode` | Const | yes | `"side"`, `"center"`, `"subtract"`, `"vocoder"`, `"gate"` |
| `ref` | Edge | no | Secondary / reference channel (default `0`; required meaningfully for `side`, `center`, `subtract`, `vocoder`) |
| `amount` | Edge | no | Wet effect strength in `[0, 1]` (default `1.0`) |
| `focus` | Edge | no | Mode-specific selectivity / threshold in `[0, 1]` (default `0.5`) |
| `size` | Const | no | FFT frame size: `256`, `512`, `1024` (default), or `2048` |

**Modes:**
- `"side"` — Removes stereo-coherent center energy shared between `input` and `ref` while keeping
  panned instruments intact (used by [`effects/karaoke.lua`](../effects/karaoke.lua)). `focus`
  controls the coherence deadzone.
- `"center"` — Isolates stereo-coherent center energy shared between `input` and `ref`.
- `"subtract"` — Spectral subtraction attenuating bins where `ref` is strong (`focus` scales
  over-subtraction).
- `"vocoder"` — Imprints the smoothed spectral envelope of `ref` (modulator) onto `input`
  (carrier), with `focus` controlling envelope smoothing / formant bandwidth.
- `"gate"` — Per-bin spectral noise gate (`focus` maps threshold from `-72 dB` to `-12 dB`).

---

## Performance, Block Size & Verification

### Automatic Control-Rate Lifting

Any pure node (`add`, `sub`, `mul`, `div`, `min`, `max`, `crossfade`, `clip`, `sanitise`, `math`,
`gain`, `softclip`) whose inputs come only from `param.*` and constants is lifted automatically to
**control rate** (evaluated once every 32 frames). Likewise, `g.biquad` only recomputes its 5
coefficients every 32 frames unless `freq`, `q`, or `gainDb` is driven by an audio-rate signal or
LFO.

### Block Execution (`block = 32` vs `block = 1`)

The compiler automatically picks the largest safe block size up to `32` frames:
- Feed-forward graphs and graphs whose delay reads are all constant `>= 32` samples run at
  **`block = 32`** (fastest).
- A variable delay read (`time` driven by an LFO or param) or a `g.tapIn`/`g.tapOut` feedback loop
  reduces the block size to the shortest feedback/delay dependency, down to **`block = 1`**.
- Both paths execute the exact same arithmetic and produce identical output samples.

### Testing & Benchmarking

- **Interactive workbench:** Run `cargo run --release -p rackkit-studio -- path/to/effect.lua` (or
  open [mattijsf.github.io/rackkit](https://mattijsf.github.io/rackkit/)) to edit with live
  autocomplete, inline signal probes, analyzers, and one-click multi-rate + block-exactness
  verification.
- **CLI CPU benchmark** (10 seconds of stereo 44.1 kHz audio per script):
  ```bash
  cargo run --release --example effectcost -- effects
  ```
- **Bundled reference examples:** Browse [`effects/`](../effects/) for 14 idiomatic plug-ins
  ranging from 36-line [`preamp.lua`](../effects/preamp.lua) to modulated delays
  ([`chorus.lua`](../effects/chorus.lua), [`flanger.lua`](../effects/flanger.lua),
  [`pitch_shifter.lua`](../effects/pitch_shifter.lua)), Schroeder reverb
  ([`reverb.lua`](../effects/reverb.lua)), and 2048-pt STFT + NLMS vocal removal
  ([`karaoke.lua`](../effects/karaoke.lua)).
