-- Heavy Graph: stress-test fixture near the 512-node limit at block=1.
--
-- Runs 80 modulated biquad + all-pass + tanh stages per channel (480+ DSP nodes)
-- with a 1-sample feedback path (forcing block=1 frame-by-frame execution) to
-- exercise rackkit-studio's heavy-graph warnings, live DSP CPU meter, and 10s
-- benchmark.

plugin {
  id = "nl.mattix.rackkit.fixture.heavy",
  name = "Heavy Graph",
  version = "1.0.0",
  author = "rackkit",
  about = "Stress-test fixture (~495 nodes at block=1) to exercise heavy-graph warnings and real-time CPU metering.",
}

local mix = param.number {
  id = "mix", name = "Mix", min = 0, max = 1, default = 0.5,
  unit = "pc", display = { scale = 100, zero = "DRY" },
  help = "Dry/wet blend of the 80-stage modulated filter bank.",
}

local depth = param.number {
  id = "depth", name = "Depth", min = 0, max = 1, default = 0.6,
  unit = "pc", display = { scale = 100 },
  help = "Modulation swing and peak gain across all 80 stages.",
}

local rate = param.number {
  id = "rate", name = "Rate", min = 0.05, max = 4, default = 0.4,
  unit = "hz", decimals = 2,
  help = "LFO sweep speed driving every modulated biquad stage.",
}

local STAGES = 80

function build(g, ctx)
  local pos_gain = g.mul(depth, 2.0)
  local neg_gain = g.mul(depth, -2.0)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local dry = g.input(ch)
    local lfo = g.lfo { rate = rate, shape = "sine", phase = ch * 0.25 }
    local freq = g.add(1200, g.mul(lfo, g.mul(depth, 800)))
    local fb_name = "heavy_fb_" .. ch
    local fb = g.mul(g.tapOut(fb_name), 0.12)
    local x = g.add(dry, fb)
    for s = 1, STAGES do
      local gain = (s % 2 == 0) and neg_gain or pos_gain
      x = g.biquad { input = x, kind = "peaking", freq = freq, q = 2.0, gainDb = gain }
      x = g.allpass1 { input = x, coeff = 0.35, ceiling = 4 }
      x = g.math { input = x, fn = "tanh" }
    end
    g.tapIn(fb_name, x)
    out[ch] = g.sanitise(g.crossfade(dry, x, mix))
  end
  return out
end
