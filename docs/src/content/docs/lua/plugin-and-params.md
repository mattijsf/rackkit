---
title: Plugin, Params & Presets
description: Metadata block, param.number, param.toggle, param.choice, unit formatting, and presets.
---

Every `.lua` plug-in declares its metadata, controls, and optional presets at top level before
defining `build(g, ctx)`.

## `plugin { ... }`

Required once at top level.

| Field | Required | Type | Description |
| --- | --- | --- | --- |
| `id` | yes | string | Globally unique reverse-DNS identifier (e.g. `"com.example.chorus"`) |
| `name` | yes | string | Display name shown in the rack |
| `version` | yes | string | Version string (e.g. `"1.0.0"`) |
| `author` | no | string | Author or organization |
| `about` | no | string | One- or two-sentence summary |
| `api` | no | number | Schema version; omit or set to `1` (other values are refused) |

```lua
plugin {
  id = "example.gain",
  name = "Gain",
  version = "1.0.0",
  author = "You",
  about = "Broadband gain control.",
}
```

## Parameters (`param.*`)

Each `param.*` call registers a control in declaration order and returns a handle that can be wired
directly into any `g.*` primitive (and referenced by `ui {}` widgets). Parameter `id`s must be
unique within a plug-in.

### `param.number { ... }`

Continuous numeric control rendered as a slider.

| Field | Required | Default | Description |
| --- | --- | --- | --- |
| `id` | yes | — | Unique key used by presets and state persistence |
| `name` | no | `id` | Display label |
| `min` | no | `0` | Minimum value |
| `max` | no | `1` | Maximum value |
| `default` | yes | — | Initial value (must be inside `[min, max]`) |
| `smooth` | no | `20` | Smoothing time in milliseconds (`0` jumps immediately) |
| `unit` | no | `""` | Unit symbol (see table below) |
| `taper` | no | `"linear"` | Slider travel curve: `"linear"` or `"log"` (`"log"` requires `min > 0`, ideal for Hz and Q) |
| `help` | no | `""` | Tooltip description |
| `display` | no | `{}` | Optional `{ scale = 1, decimals = nil, zero = "" }` |

#### Valid `unit` symbols

| `unit` | Rendered suffix |
| --- | --- |
| `""` | *(none; if `scale == 1` and `max <= 1`, renders `0..100`)* |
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

#### `display` formatting (`Param::readout`)

- When `zero` is non-empty and `value <= min`, displays `zero` (for example `"Off"` or `"-inf"`).
- Otherwise multiplies `value` by `scale` (default `1`), formats with `decimals` decimal places
  (inferred as `1` when `(max - min) * scale <= 50`, else `0`), and appends the unit symbol.

```lua
local mix = param.number {
  id = "mix",
  name = "Mix",
  min = 0,
  max = 1,
  default = 0.5,
  unit = "pc",
  display = { zero = "Dry" },
}
```

#### Logarithmic slider taper (`taper = "log"`)

Frequency, Q, rate, and decay-time controls span multiple octaves where linear travel crams the
low end into a few pixels. Set `taper = "log"` (requires `min > 0`) so hosts map slider and fader
travel logarithmically while keeping raw parameter values in natural units (Hz, s, coef):

```lua
local cutoff = param.number {
  id = "cutoff",
  name = "Low-Cut Freq",
  min = 15,
  max = 120,
  default = 30,
  unit = "hz",
  taper = "log",
  display = { decimals = 0 },
}
```

### `param.toggle { ... }`

Boolean switch represented as `0.0` (off) or `1.0` (on) inside the DSP graph.

| Field | Required | Default | Description |
| --- | --- | --- | --- |
| `id` | yes | — | Unique key |
| `name` | no | `id` | Display label |
| `default` | yes | — | Boolean `true` or `false` |
| `smooth` | no | `20` | Smoothing/crossfade time in ms (`0` = hard switch) |
| `help` | no | `""` | Tooltip description |

### `param.choice { ... }`

Discrete selector mapping named options to numeric values. Choices always use `smooth = 0` so
switching jumps directly between options without visiting intermediate values.

| Field | Required | Description |
| --- | --- | --- |
| `id` | yes | Unique key |
| `name` | no | Display label (defaults to `id`) |
| `options` | yes | Non-empty table `{ Label = number, ... }` (sorted ascending by value) |
| `default` | yes | Option label string matching a key in `options` |
| `help` | no | Tooltip description |

```lua
local shape = param.choice {
  id = "shape",
  name = "LFO Shape",
  options = { Sine = 0, Triangle = 1 },
  default = "Sine",
}
```

## `presets { ... }`

Optional sequence of named parameter snapshots. Each entry's `values` table maps parameter `id`s to
numbers or booleans (`true`/`false` for toggles). Parameters omitted from a preset keep their
current values.

```lua
presets {
  { name = "Subtle", values = { mix = 0.25, shape = 0 } },
  { name = "Deep",   values = { mix = 0.70, shape = 1 } },
}
```
