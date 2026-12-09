# Changelog

## [0.2.0](https://github.com/mattijsf/rackkit/compare/v0.1.0...v0.2.0) (2026-12-09)


### New

* add rackkit icon across docs, studio, desktop app, and README ([c76a1d8](https://github.com/mattijsf/rackkit/commit/c76a1d8939fddf6b4a57702afba9abdcf966b1cc))
* **effects:** add core EQ, dynamics, and stereo Lua effects ([1cbc0b8](https://github.com/mattijsf/rackkit/commit/1cbc0b819e55e491ad91bfca9bce87c29f01f6f6))
* **effects:** add mastering 24-band EQ and log-taper controls ([54a2b49](https://github.com/mattijsf/rackkit/commit/54a2b49dee1a45873118ec4083adeaebd91f9664))
* **effects:** add modulation, reverb, vinyl, and pitch shifter ([93f56db](https://github.com/mattijsf/rackkit/commit/93f56db1de84974f60b1f156d90c0e4e64fa5b44))
* **graph:** add f64 matched biquads, unity bypass, and split node limits ([31e76d9](https://github.com/mattijsf/rackkit/commit/31e76d91afcbca2eaa196c6859418500b6c8d6ef))
* **graph:** add pure-Rust DSP graph compiler and executor ([8e76fdf](https://github.com/mattijsf/rackkit/commit/8e76fdfcf76419bf6d26fb728e10a2b590033eb3))
* **lua:** add log taper, fader, row, and collapsible group UI ([ca098d4](https://github.com/mattijsf/rackkit/commit/ca098d4948f173e53338d0961d4a9b89d428a73a))
* **lua:** add sandboxed Lua 5.4 plugin loader and UI schema ([8294e27](https://github.com/mattijsf/rackkit/commit/8294e27accd13c14f7d1bb016f1a2e720970bfca))
* **rack:** add lock-free Rack and RackVoice audio chain ([3cd8a7d](https://github.com/mattijsf/rackkit/commit/3cd8a7d65894ae621bb3bfa387711a09017c1586))
* **studio:** add audio engine, test sources, and track library ([7f4013f](https://github.com/mattijsf/rackkit/commit/7f4013f632c243d259598b9d788f35dfa9404a59))
* **studio:** add console fader banks, log sliders, and 24-band EQ ([3de2173](https://github.com/mattijsf/rackkit/commit/3de21737caf75707e440c7a959b803c2a1321d94))
* **studio:** add Lua editor, API inspector, formatter, and live probes ([ac60cf5](https://github.com/mattijsf/rackkit/commit/ac60cf5ca6a091108bb78c2e692cbb242d507486))
* **studio:** add telemetry ring, meters, and analyzer views ([ee7b43d](https://github.com/mattijsf/rackkit/commit/ee7b43dbfcc6bb25efd04f8f121aa2d60418524a))
* **studio:** wire up desktop authoring workbench ([1f570b1](https://github.com/mattijsf/rackkit/commit/1f570b165468a47adb27befff76dc60e6a925aa9))
* **web:** add WebAssembly studio shell and wasmoon bridge ([c9de5a5](https://github.com/mattijsf/rackkit/commit/c9de5a54a6a8dba81e1998b3e9b90150527666a5))
* **web:** switch Web Audio output to jitter-buffered AudioWorklet ([ee13551](https://github.com/mattijsf/rackkit/commit/ee1355174623f363f3231896a8ee29c64db2596f))


### Fixed

* **web:** reduce audio crackles on mobile browsers ([c8fa6e9](https://github.com/mattijsf/rackkit/commit/c8fa6e9551cfac3a65cc82ee612d7bafb7921172))
* **windows:** use wgpu DX12 with WARP fallback and skip dotfiles ([38662af](https://github.com/mattijsf/rackkit/commit/38662afe43d95c313775a62a7614d76ebee46cbb))


### Faster

* **graph:** lift gain exp, pair stereo biquads, and fuse filter chains ([8a47c24](https://github.com/mattijsf/rackkit/commit/8a47c243b8408603e4a22fb93628f88dc099c85d))
* **studio:** phase-lock scrolling history and skip silent FFTs ([51517f7](https://github.com/mattijsf/rackkit/commit/51517f7101c0904500d018b6f0fe12625d38ce26))
* **studio:** speed up Hi-Fi Music synth and fix retrigger clicks ([3a62ec2](https://github.com/mattijsf/rackkit/commit/3a62ec2c4578363c6afd576c22796698d7d65c5a))
