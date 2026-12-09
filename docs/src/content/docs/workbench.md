---
title: rackkit-studio
description: Interactive desktop and WebAssembly workbench for writing and auditioning Lua DSP effects.
---

`rackkit-studio` is the interactive workbench included in the workspace (`studio/`) for writing,
verifying, and auditioning `.lua` effects.

**[Launch rackkit-studio in your browser →](/rackkit/studio/)**

## Running on desktop

```bash
cargo run --release -p rackkit-studio
# Open one or more scripts or a directory directly:
cargo run --release -p rackkit-studio -- effects/reverb.lua
```

## Features

- **In-app Lua editor & hot reload:** syntax highlighting, error-line diagnostics, context-aware
  autocomplete, live signature help, parameter/literal Inspector scrubbing, opinionated Lua
  formatter (`Format` + `Fmt on Save`), and external editor file watching (`notify`).
- **Inline Live View probes:** Strudel-style live mini-scopes, modulation sparklines, and activity
  dots rendered right next to each DSP line in the editor (powered by an off-audio-thread shadow
  probe graph).
- **Dynamic UI & console fader banks:** renders `Plugin::ui` (`slider`, vertical `fader` banks with
  dB scales, `toggle`, `choice`, `label`, horizontal `row`s, collapsible `group`s with `enabledBy`
  dimming), logarithmic slider tapers (`taper = "log"`), and one-click presets.
- **Repeatable test sources:** deterministic Hi-Fi procedural music (4 scenes), sine, log sweep,
  pink/white noise, impulse + manual trigger, dynamic burst, two-tone, silence, stereo/mono/phase
  routing, and audio file playback with grouped track libraries.
- **Dual-pane real-time analyzers:** Dry/Wet stereo dBFS meters with peak hold and `NaN`/`Inf`
  alerts, plus 7 switchable analyzers (`Level History`, `Δ Gain & Stereo`, `Level Histogram`,
  `EQ Diff`, GPU-textured `Spectrogram`, 2048-pt Hann FFT `Spectrum`, and triggered `Scope`).
- **One-click verification:** multi-rate build checks, block-vs-frame bit-exactness verification,
  and 10-second CPU benchmarks with cross-platform budget estimates.
