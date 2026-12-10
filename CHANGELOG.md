# Changelog

## [1.1.0](https://github.com/mattijsf/rackkit/compare/v1.0.1...v1.1.0) (2026-12-10)

### New

* **studio:** responsive compact/mobile layout (`Rack`, `Controls`, `Code`, `Visuals`, `Source` bottom navigation tabs, single-row top transport bar with mini live stereo meter, horizontal portrait Dry/Wet meters, stacked full-width touch sliders, touch-friendly fader banks with scrollbar clearance, and mobile WebAssembly `100dvh` / `visualViewport` handling)

## [1.0.1](https://github.com/mattijsf/rackkit/releases/tag/v1.0.1) (2026-12-10)

### New

* **graph:** pure-Rust DSP graph compiler and block executor (`f64` biquads, Vicanek Nyquist-matched `design = "matched"`, bit-exact unity bypass, split 512 audio / 2048 total node budgets)
* **lua:** sandboxed Lua 5.4 plug-in loader, parameter schema with `taper = "log"`, presets, and declarative `ui {}` layout (`slider`, vertical `fader`, `toggle`, `choice`, `label`, `row`, collapsible `group` with `enabledBy`)
* **rack:** lock-free `Rack` and `RackVoice` audio chain with click-free crossfades and smoothed parameter updates
* **effects:** 15 bundled Lua DSP effects including a mastering 24-Band EQ (`eq_24.lua`) with flat-sum decoupling, Proportional-Q, Stereo/Mid/Side routing, and Butterworth cuts
* **studio:** desktop and WebAssembly (`AudioWorklet` + `wasmoon`) authoring workbench with console fader banks, inline live signal probes, 7 dual-pane real-time analyzers, and repeatable verification
* **docs:** Starlight guide, Lua reference, and rustdoc hosted alongside WebAssembly Studio on GitHub Pages

### Faster

* **graph:** lift `g.gain` `exp()` to control rate (`Op::DbToLinear`), deduplicate shared biquad coefficients, pair stereo biquads (`Op::BiquadStereo`), and fuse consecutive biquad chains in stack registers (up to 2× faster on multi-band EQs)
* **studio:** phase-locked analyzer history, silent FFT skipping, and faster procedural Hi-Fi Music synth with zero-click retriggers

### Fixed

* **web:** jitter-buffered `AudioWorklet` output eliminates crackles on mobile browsers
* **windows:** use `wgpu` DX12 with WARP fallback for reliable rendering on Windows
