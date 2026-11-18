-- Phaser: six all-pass sections whose corner is swept by a slow oscillator, with
-- feedback round them, mixed with the dry sound.
--
-- The arithmetic is the Android app's Pitch Modulation in its phaser mode.

plugin {
  id = "nl.mattix.rackkit.phaser",
  name = "Phaser",
  version = "1.0.0",
  author = "rackkit",
  about = "Notches that sweep up and down: six all-pass sections over four octaves.",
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
  help = "How far the sweep travels, up to four octaves.",
}

local rate = param.number {
  id = "rate", name = "Rate", min = 0, max = 1, default = 0.25,
  help = "Sweep speed, 0.05 Hz to 8 Hz, exponential.",
}

local feedback = param.number {
  id = "feedback", name = "FBack", min = 0, max = 1, default = 0.4,
  help = "How much output returns to the input. More is more resonant.",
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
local MAX_FEEDBACK = 0.7
local SECTIONS = 6
local FLOOR_HZ = 200
local OCTAVES = 4
local MAX_CORNER_FRACTION = 0.45
local CEILING = 1.2

function build(g, ctx)
  local rateHz = ctx.sampleRate
  local hz = g.mul(MIN_RATE_HZ, g.math { input = g.mul(rate, RATE_OCTAVES), fn = "exp2" })
  local dry = g.sub(1, level)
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

    -- the corner goes from the floor up by octaves * (1 + sweep) / 2
    local exponent = g.mul(g.mul(g.mul(OCTAVES, depth), g.add(1, sweep)), 0.5)
    local corner = g.clip {
      input = g.mul(FLOOR_HZ, g.math { input = exponent, fn = "exp2" }),
      min = FLOOR_HZ,
      max = rateHz * MAX_CORNER_FRACTION,
    }
    local tangent = g.math { input = g.div(g.mul(math.pi, corner), rateHz), fn = "tan" }
    local coefficient = g.div(g.sub(tangent, 1), g.add(tangent, 1))

    local name = "fb" .. ch
    local fed = g.add(sample, g.mul(g.tapOut(name), gain))
    local voice = g.clip { input = g.sanitise(fed), min = -CEILING, max = CEILING }
    for _ = 1, SECTIONS do
      voice = g.allpass1 { input = voice, coeff = coefficient, ceiling = CEILING }
    end
    g.tapIn(name, voice)
    out[ch] = g.add(g.mul(sample, dry), g.mul(voice, level))
  end
  return out
end
