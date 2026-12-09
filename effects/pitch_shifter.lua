-- Pitch Shifter: a stereo dual-tap constant-power delay-line pitch shifter and micro-pitch
-- detuner, built entirely from rackkit's graph primitives.
--
-- Each channel drives a sample-accurate 0..1 sawtooth phasor via a 1-sample feedback pair
-- (`tapOut` / `tapIn` wrapped with `floor`). Two linear-interpolated taps read a shared
-- delay line half a cycle apart, windowed by `sin(pi * phase)` so every wrap lands at zero
-- amplitude while `sin^2 + cos^2 = 1` keeps broadband RMS constant without tremolo.
--
-- Great for Eventide-style MicroPitch stereo widening, sub-octave thickening, fifth/octave
-- harmonies, and ascending shimmer spirals via damped feedback.

plugin {
  id = "nl.mattix.rackkit.pitch_shifter",
  name = "Pitch Shifter",
  version = "1.0.0",
  author = "rackkit",
  about = "Dual-tap delay-line pitch shifter, stereo micro-pitch detuner, and shimmer harmonizer.",
}

local shift = param.number {
  id = "shift", name = "Semitones", min = -12, max = 12, default = 0,
  unit = "semitone12TET", decimals = 0, smoothMs = 30,
  help = "Coarse pitch shift from one octave down (-12 st) to one octave up (+12 st).",
}

local fine = param.number {
  id = "fine", name = "Fine (cents)", min = -100, max = 100, default = 0,
  decimals = 0, smoothMs = 25,
  help = "Fine pitch offset in cents (100 cents = 1 semitone).",
}

local spread = param.number {
  id = "spread", name = "Stereo Detune", min = 0, max = 40, default = 0,
  decimals = 0, smoothMs = 30,
  help = "Detunes left downward and right upward in cents for lush MicroPitch stereo width.",
}

local window = param.number {
  id = "window", name = "Window", min = 20, max = 90, default = 45,
  unit = "ms", taper = "log", decimals = 0, smoothMs = 40,
  help = "Crossfade grain length: shorter (20-30 ms) keeps drums tight; longer (60-85 ms) smooths pads & keys.",
}

local feedback = param.number {
  id = "feedback", name = "Feedback", min = 0, max = 0.65, default = 0,
  unit = "pc", smoothMs = 25,
  help = "Feeds the shifted voice back into the shifter for cascading octave/fifth shimmer trails.",
}

local tone = param.number {
  id = "tone", name = "Tone", min = 0, max = 1, default = 0.85,
  smoothMs = 25,
  help = "Warm low-pass damping on the shifted voice (1.2 kHz to 19.2 kHz).",
}

local mix = param.number {
  id = "mix", name = "Mix", min = 0, max = 1, default = 1,
  unit = "pc", smoothMs = 20,
  help = "Wet against dry: 100 for pure pitch shift, 40-55 for harmonizer or stereo doubler.",
}

ui {
  group("Pitch", {
    slider(shift),
    slider(fine),
    slider(spread),
  }),
  group("Grain & Color", {
    slider(window),
    slider(feedback),
    slider(tone),
  }),
  slider(mix),
}

presets {
  {
    name = "MicroPitch Wide",
    values = { shift = 0, fine = 0, spread = 14, window = 38, feedback = 0, tone = 0.9, mix = 0.5 },
  },
  {
    name = "Sub Octave",
    values = { shift = -12, fine = 0, spread = 6, window = 55, feedback = 0, tone = 0.65, mix = 0.45 },
  },
  {
    name = "Fifth Harmony",
    values = { shift = 7, fine = 0, spread = 10, window = 50, feedback = 0, tone = 0.8, mix = 0.4 },
  },
  {
    name = "Octave Shimmer",
    values = { shift = 12, fine = 0, spread = 12, window = 62, feedback = 0.42, tone = 0.72, mix = 0.38 },
  },
  {
    name = "Deep (-3 st)",
    values = { shift = -3, fine = 0, spread = 0, window = 58, feedback = 0, tone = 0.85, mix = 1 },
  },
  {
    name = "Up (+5 st)",
    values = { shift = 5, fine = 0, spread = 0, window = 34, feedback = 0, tone = 0.85, mix = 1 },
  },
}

local MAX_WINDOW_MS = 90
local MIN_DELAY = 2
local INPUT_CEILING = 1.25
local TONE_MIN_HZ = 1200
local TONE_OCTAVES = 4.0 -- 1.2 kHz * 2^4 = 19.2 kHz

function build(g, ctx)
  local sr = ctx.sampleRate
  local maxWindowSamples = math.max(32, math.ceil(sr * MAX_WINDOW_MS / 1000))
  local maxDelay = maxWindowSamples + MIN_DELAY + 4

  -- Grain length in samples, plus its reciprocal for phasor increment calculation.
  local winSamples = g.mul(window, sr / 1000)
  local invWin = g.math { input = winSamples, fn = "recip" }

  -- Base pitch offset in semitones: coarse + fine / 100.
  local baseSemi = g.add(shift, g.mul(fine, 0.01))
  -- Half the stereo detune in semitones: spread / 200.
  local halfSpreadSemi = g.mul(spread, 0.005)

  -- Warm low-pass tone cutoff: 1200 * 2^(tone * 4).
  local toneHz = g.mul(TONE_MIN_HZ, g.math { input = g.mul(tone, TONE_OCTAVES), fn = "exp2" })

  -- Fractional part in [0, 1): x - floor(x), clamped for strict safety.
  local function frac(x)
    local f = g.sub(x, g.math { input = x, fn = "floor" })
    return g.clip { input = f, min = 0, max = 1 }
  end

  -- Constant-power half-sine grain window: sin(pi * phase), zero at both wrap boundaries.
  local function windowGain(phase)
    return g.max(0, g.math { input = g.mul(phase, math.pi), fn = "sin" })
  end

  local out = {}
  for ch = 0, ctx.channels - 1 do
    -- In stereo, detune left slightly down and right slightly up; in mono, keep centered.
    local chSemi
    if ctx.channels >= 2 then
      if ch % 2 == 0 then
        chSemi = g.sub(baseSemi, halfSpreadSemi)
      else
        chSemi = g.add(baseSemi, halfSpreadSemi)
      end
    else
      chSemi = baseSemi
    end

    -- Target playback ratio r = 2^(semitones / 12); delay moves at (1 - r) samples/frame.
    local ratio = g.math { input = g.mul(chSemi, 1 / 12), fn = "exp2" }
    local phaseInc = g.mul(g.sub(1, ratio), invWin)

    -- 1-sample feedback phasor wrapped cleanly into [0, 1).
    local phName = "ph" .. ch
    local p0 = frac(g.tapOut(phName))
    g.tapIn(phName, frac(g.add(p0, phaseInc)))
    local p1 = frac(g.add(p0, 0.5))

    local d0 = g.clip {
      input = g.add(MIN_DELAY, g.mul(p0, winSamples)),
      min = 1,
      max = maxDelay - 2,
    }
    local d1 = g.clip {
      input = g.add(MIN_DELAY, g.mul(p1, winSamples)),
      min = 1,
      max = maxDelay - 2,
    }

    local dry = g.clip { input = g.sanitise(g.input(ch)), min = -INPUT_CEILING, max = INPUT_CEILING }

    -- Damped, soft-clipped feedback loop for smooth octave/fifth shimmer spirals.
    local fbName = "fb" .. ch
    local fed = g.add(dry, g.mul(g.tapOut(fbName), feedback))
    local lineIn = g.softclip { input = g.sanitise(fed), drive = 1, knee = 0.85 }

    -- Shared delay line with two constant-power windowed taps half a grain apart.
    local tap0 = g.delay { input = lineIn, time = d0, maxTime = maxDelay }
    local tap1 = g.tap { line = tap0, time = d1 }

    local shifted = g.add(g.mul(tap0, windowGain(p0)), g.mul(tap1, windowGain(p1)))
    local colored = g.biquad { input = shifted, kind = "lowpass", freq = toneHz, q = 0.707 }
    g.tapIn(fbName, colored)

    out[ch] = g.crossfade(dry, colored, mix)
  end
  return out
end
