-- Chorus: a delay line whose length is swept by a slow oscillator, mixed with the
-- dry sound. Several of the same voice, a little apart: a 15 to 35 ms delay, swept.
--
-- The arithmetic is the Android app's Pitch Modulation in its chorus mode.

plugin {
  id = "nl.mattix.rackkit.chorus",
  name = "Chorus",
  version = "1.0.0",
  author = "rackkit",
  about = "Several of the same voice, a little apart: a 15 to 35 ms delay, swept.",
}

local level = param.number {
  id = "level", name = "Level", min = 0, max = 1, default = 0.5, unit = "pc",
  help = "Wet against dry: 0 is all dry, 1 all swept.",
}

local shape = param.number {
  id = "lfo", name = "LFO", min = 0, max = 1, default = 0,
  help = "Sweep shape, blending from a sine at 0 to a triangle at 1.",
}

local depth = param.number {
  id = "depth", name = "Depth", min = 0, max = 1, default = 0.5,
  help = "How far the sweep travels, 15 to 35 ms.",
}

local rate = param.number {
  id = "rate", name = "Rate", min = 0, max = 1, default = 0.25,
  help = "Sweep speed, 0.05 Hz to 8 Hz, exponential.",
}

local feedback = param.number {
  id = "feedback", name = "FBack", min = 0, max = 1, default = 0.4,
  help = "How much output returns to the input. A chorus keeps it low on purpose.",
}

local stereo = param.number {
  id = "stereo", name = "Stereo", min = 0, max = 1, default = 0.5,
  help = "Sweep offset between channels, from together at 0 to half a cycle apart at 1.",
}

presets {
  { name = "Gentle", values = { level = 0.3, depth = 0.3, rate = 0.2, feedback = 0.2 } },
  { name = "Classic", values = { level = 0.5, depth = 0.5, rate = 0.25, feedback = 0.4 } },
  { name = "Deep", values = { level = 0.6, depth = 0.9, rate = 0.15, feedback = 0.7 } },
}

local MIN_RATE_HZ = 0.05
local RATE_OCTAVES = 7.321928 -- log2(8 / 0.05)
local MAX_FEEDBACK = 0.25
local MAX_DELAY_MS = 40
local BASE_MS = 15
local SWEEP_MS = 20
local CEILING = 1.2

function build(g, ctx)
  local rateHz = ctx.sampleRate
  -- 2^(x * log2(160)): the primitives have no power of their own
  local hz = g.mul(MIN_RATE_HZ, g.math { input = g.mul(rate, RATE_OCTAVES), fn = "exp2" })
  local dry = g.sub(1, level)
  local lineSize = math.max(8, math.floor(rateHz * MAX_DELAY_MS / 1000))
  local base = rateHz * BASE_MS / 1000
  local reach = rateHz * SWEEP_MS / 1000
  local gain = g.mul(feedback, MAX_FEEDBACK)
  local offset = g.mul(stereo, 0.5)

  local out = {}
  for ch = 0, ctx.channels - 1 do
    local sine, triangle
    if ch % 2 == 1 then
      sine = g.lfo { rate = hz, shape = "sine", phase = offset }
      triangle = g.lfo { rate = hz, shape = "triangle", phase = offset }
    else
      sine = g.lfo { rate = hz, shape = "sine" }
      triangle = g.lfo { rate = hz, shape = "triangle" }
    end
    local sweep = g.crossfade(sine, triangle, shape)
    local sample = g.clip { input = g.sanitise(g.input(ch)), min = -CEILING, max = CEILING }

    -- base + span * (1 + sweep) / 2, in samples
    local travelled = g.mul(g.mul(g.mul(reach, depth), g.add(1, sweep)), 0.5)
    local time = g.clip { input = g.add(base, travelled), min = 1, max = lineSize - 2 }
    local name = "fb" .. ch
    local fed = g.add(sample, g.mul(g.tapOut(name), gain))
    local line = g.delay {
      input = g.clip { input = g.sanitise(fed), min = -CEILING, max = CEILING },
      time = time,
      maxTime = lineSize - 2,
    }
    g.tapIn(name, line)
    out[ch] = g.add(g.mul(sample, dry), g.mul(line, level))
  end
  return out
end
