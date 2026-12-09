---
title: Included Effects
description: Overview of the 15 ready-to-use Lua effects bundled in the repository.
---

The repository includes 15 idiomatic `.lua` effects under
[`effects/`](https://github.com/mattijsf/rackkit/tree/main/effects), all verified by the
integration test suite (`cargo test --release`) and ready to open in [rackkit-studio](/rackkit/studio/).

| Effect | File | Highlights & primitives used |
| --- | --- | --- |
| **Preamp** | `preamp.lua` | Minimal ±12 dB broadband gain (`g.gain`, 36 lines) |
| **Bass & Treble** | `bass_treble.lua` | 100 Hz / 8 kHz shelves with headroom compensation (`g.biquad`, `g.max`) |
| **24-Band EQ** | `eq_24.lua` | Mastering 24-band graphic EQ (25 Hz – 18 kHz) with flat-sum decoupling, Proportional-Q, Stereo/Mid/Side routing & Butterworth cuts (`g.biquad`, `g.crossfade`, `g.max`) |
| **Width** | `width.lua` | Mid/side stereo width control (`g.add`, `g.sub`, `g.mul`) |
| **Crossfeed** | `crossfeed.lua` | Bauer headphone crossfeed (`g.onepole`, `g.delay`) |
| **Leveler** | `leveler.lua` | RMS envelope-following dynamic leveler (`g.envelope`, `g.math`, `g.gain`) |
| **Chorus** | `chorus.lua` | Modulated stereo delay-line chorus (`g.lfo`, `g.delay`, `g.crossfade`) |
| **Flanger** | `flanger.lua` | Swept feedback flanger (`g.lfo`, `g.delay`, `g.tapIn`/`g.tapOut`) |
| **Phaser** | `phaser.lua` | Multi-stage swept all-pass phaser (`g.allpass1`, `g.lfo`, `g.tapIn`/`g.tapOut`) |
| **Tremolo** | `tremolo.lua` | Stereo-spread LFO amplitude modulation (`g.lfo`, `g.crossfade`) |
| **Reverb** | `reverb.lua` | Schroeder/Freeverb-style algorithmic reverb (`g.delay`, `g.onepole`, `g.allpass1`, `g.tapIn`/`g.tapOut`) |
| **Virtual Bass** | `virtual_bass.lua` | Psychoacoustic harmonic bass synthesis (`g.biquad`, `g.softclip`) |
| **Vinyl** | `vinyl.lua` | Turntable emulation: wow/flutter, RIAA wear, crackle, rumble (`g.delay`, `g.noise`, `g.biquad`, `g.lfo`) |
| **Pitch Shifter** | `pitch_shifter.lua` | Dual-tap Hann-windowed delay-line pitch shifter, MicroPitch & shimmer (`g.delay`, `g.tap`, `g.lfo`, `g.math`) |
| **Karaoke** | `karaoke.lua` | 2048-pt STFT center vocal remover with bass/air protection, NLMS echo cleanup & pan trim (`g.spectral`, `g.nlms`, `g.biquad`) |

## Benchmarking all effects

Run 10 seconds of stereo 44.1 kHz audio through every effect and print node count, block size, and
CPU cost:

```bash
cargo run --release --example effectcost -- effects
```
