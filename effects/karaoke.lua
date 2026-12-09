-- Karaoke: spectral center-vocal remover with protected bass/air and NLMS echo cleanup.
--
-- Splits stereo into three phase-aligned Linkwitz-Riley (LR4) bands:
--   * Bass below `low` and air/treble above `high` stay untouched in full stereo,
--     delayed by one FFT frame (`2048` samples) to stay sample-aligned with the vocal band.
--   * The vocal band runs through per-bin STFT center extraction (`g.spectral` in `"side"`
--     mode), subtracting only the coherent center phasor shared by L and R in each narrow
--     frequency bin. Panned instruments and single-channel signals stay on their original
--     side with no cross-channel bleed and minimal pumping.
--   * `echo` drives an adaptive NLMS canceller (`g.nlms`) against the extracted center
--     vocal to clean up phase-skewed bleed and early reflections, plus gentle tail
--     suppression for stereo vocal reverb.
--   * `balance` trims the L/R null point (and restores it on output) for off-center vocals.

plugin {
  id = "nl.mattix.rackkit.karaoke",
  name = "Karaoke",
  version = "3.0.0",
  author = "rackkit",
  about = "Spectral vocal remover (2048-pt STFT + adaptive NLMS echo cleanup) with bass and air protection.",
}

local level = param.number {
  id = "level", name = "Level", min = 0, max = 1, default = 1,
  unit = "pc", display = { scale = 100, zero = "OFF" }, smoothMs = 20,
  help = "Overall vocal removal amount. OFF bypasses the FFT path with zero latency.",
}

local focus = param.number {
  id = "focus", name = "Center Focus", min = 0, max = 1, default = 0.15,
  unit = "pc", display = { scale = 100, zero = "WIDE" }, smoothMs = 25,
  help = "Per-bin stereo selectivity. Lower values remove wider/buried center vocals; higher values spare lightly panned instruments.",
}

local echo = param.number {
  id = "echo", name = "Echo Clean", min = 0, max = 1, default = 0,
  unit = "pc", display = { scale = 100, zero = "OFF" }, smoothMs = 25,
  help = "Uses adaptive NLMS cancellation and vocal-keyed tail suppression against the extracted center voice to clean up phase-skewed bleed and vocal echo.",
}

local balance = param.number {
  id = "balance", name = "Center Pan", min = -6, max = 6, default = 0,
  unit = "db", decimals = 1, smoothMs = 25,
  help = "Shifts the cancellation null point left (positive) or right (negative) for slightly off-center vocals.",
}

local low = param.number {
  id = "low", name = "Keep Bass", min = 60, max = 400, default = 180,
  unit = "hz", taper = "log", decimals = 0, smoothMs = 30,
  help = "Low-end crossover below which kick and bass stay untouched in full stereo.",
}

local high = param.number {
  id = "high", name = "Keep Air", min = 2000, max = 12000, default = 5200,
  unit = "hz", taper = "log", decimals = 0, smoothMs = 30,
  help = "High-end crossover above which cymbals, hi-hats, and shimmer stay untouched in full stereo.",
}

ui {
  slider(level),
  group("Vocal Targeting", {
    slider(focus),
    slider(echo),
    slider(balance),
  }),
  group("Protected Bands", {
    slider(low),
    slider(high),
  }),
}

presets {
  {
    name = "Balanced (Default)",
    values = { level = 1, focus = 0.15, echo = 0, balance = 0, low = 180, high = 5200 },
  },
  {
    name = "Preserve Instruments",
    values = { level = 1, focus = 0.55, echo = 0, balance = 0, low = 220, high = 4200 },
  },
  {
    name = "Heavy Reverb / Echo",
    values = { level = 1, focus = 0.05, echo = 0.75, balance = 0, low = 150, high = 6200 },
  },
  {
    name = "Deep Center Cut",
    values = { level = 1, focus = 0, echo = 0.35, balance = 0, low = 130, high = 7500 },
  },
}

local BUTTERWORTH_Q = 0.70710677
local MAX_CUTOFF_FRACTION = 0.45
local FFT_SIZE = 2048
local NLMS_TAPS = 48
local CEILING = 1.5
local MAX_TAIL_DUCK = 0.78

--- 4th-order Linkwitz-Riley split whose sum equals a 2nd-order allpass at `freq`.
local function splitLR4(g, x, freq)
  local lp1 = g.biquad { input = x, kind = "lowpass", freq = freq, q = BUTTERWORTH_Q }
  local lp2 = g.biquad { input = lp1, kind = "lowpass", freq = freq, q = BUTTERWORTH_Q }
  local hp1 = g.biquad { input = x, kind = "highpass", freq = freq, q = BUTTERWORTH_Q }
  local hp2 = g.biquad { input = hp1, kind = "highpass", freq = freq, q = BUTTERWORTH_Q }
  return lp2, hp2
end

--- Phase-aligned 3-band LR4 split: returns (bass, vocalBand, air).
-- Passing `bass` through a matching allpass at `freqHi` keeps all three bands in phase.
local function split3(g, x, freqLo, freqHi)
  local bassRaw, midHi = splitLR4(g, x, freqLo)
  local vocal, air = splitLR4(g, midHi, freqHi)
  local bass = g.biquad { input = bassRaw, kind = "allpass", freq = freqHi, q = BUTTERWORTH_Q }
  return bass, vocal, air
end

function build(g, ctx)
  -- one channel has no stereo center to separate: pass through unchanged
  if ctx.channels < 2 then
    return { [0] = g.mul(g.input(0), 1) }
  end

  local left, right = g.input(0), g.input(1)

  local maxHz = ctx.sampleRate * MAX_CUTOFF_FRACTION
  local freqHi = g.min(high, maxHz)
  local freqLo = g.min(low, g.mul(freqHi, 0.25))

  -- complementary pre/post balance trim shifts the null point without shifting
  -- the stereo image of kept bands or panned instruments
  local halfBalDb = g.mul(balance, 0.5)
  local negHalfBalDb = g.mul(balance, -0.5)
  local lAdj = g.gain { input = left, db = negHalfBalDb }
  local rAdj = g.gain { input = right, db = halfBalDb }

  local lBass, lVoc, lAir = split3(g, lAdj, freqLo, freqHi)
  local rBass, rVoc, rAir = split3(g, rAdj, freqLo, freqHi)

  -- time-align untouched bass + air to the exact FFT_SIZE latency of g.spectral
  local lKept = g.delay { input = g.add(lBass, lAir), time = FFT_SIZE, maxTime = FFT_SIZE, interp = "none" }
  local rKept = g.delay { input = g.add(rBass, rAir), time = FFT_SIZE, maxTime = FFT_SIZE, interp = "none" }

  -- surgical per-bin STFT center removal on the vocal band
  local lSpec = g.spectral {
    input = lVoc, ref = rVoc, amount = level, focus = focus, mode = "side", size = FFT_SIZE,
  }
  local rSpec = g.spectral {
    input = rVoc, ref = lVoc, amount = level, focus = focus, mode = "side", size = FFT_SIZE,
  }

  -- isolate the removed center voice for free by subtracting the spectral output from
  -- the latency-matched vocal band, then drive optional NLMS + reverb-tail cleanup
  local lVocDelayed = g.delay { input = lVoc, time = FFT_SIZE, maxTime = FFT_SIZE, interp = "none" }
  local vocalRef = g.sub(lVocDelayed, lSpec)

  local nlmsRate = g.mul(echo, 0.35)
  local lNlms = g.nlms { input = lSpec, ref = vocalRef, rate = nlmsRate, taps = NLMS_TAPS, leak = 0.001 }
  local rNlms = g.nlms { input = rSpec, ref = vocalRef, rate = nlmsRate, taps = NLMS_TAPS, leak = 0.001 }

  local vocalEnv = g.envelope { input = vocalRef, attack = 45, release = 360, kind = "rms" }
  local tailRatio = g.div(vocalEnv, g.add(vocalEnv, 0.015))
  local tailDuckGain = g.mul(g.mul(tailRatio, echo), g.mul(level, MAX_TAIL_DUCK))
  local tailScale = g.sub(1, tailDuckGain)

  local echoMix = g.clip { input = g.mul(echo, 20), min = 0, max = 1 }
  local lVocOut = g.crossfade(lSpec, g.mul(lNlms, tailScale), echoMix)
  local rVocOut = g.crossfade(rSpec, g.mul(rNlms, tailScale), echoMix)

  local wet = {
    g.gain { input = g.add(lKept, lVocOut), db = halfBalDb },
    g.gain { input = g.add(rKept, rVocOut), db = negHalfBalDb },
  }

  -- at OFF (level = 0) bypass the FFT and delay path completely; above 0.05 stay
  -- inside the latency-matched path so level blends cleanly without comb-filtering
  local engagedGain = g.clip { input = g.mul(level, 20), min = 0, max = 1 }
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local dry = (ch % 2 == 0) and left or right
    out[ch] = g.clip {
      input = g.crossfade(dry, wet[(ch % 2) + 1], engagedGain),
      min = -CEILING,
      max = CEILING,
    }
  end
  return out
end
