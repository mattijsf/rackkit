-- Too Heavy: exceeds rackkit's 512-node DSP graph limit on purpose.
--
-- Used to verify that the graph compiler refuses oversized graphs cleanly and
-- that rackkit-studio surfaces the DSP Graph Compiler refusal banner.

plugin {
  id = "nl.mattix.rackkit.fixture.too_heavy",
  name = "Too Heavy",
  version = "1.0.0",
  author = "rackkit",
  about = "Refused fixture: exceeds the 512-node graph limit on purpose.",
}

function build(g, ctx)
  local out = {}
  for ch = 0, ctx.channels - 1 do
    local x = g.input(ch)
    for s = 1, 280 do
      local freq = 100 + s * 30
      x = g.biquad { input = x, kind = "peaking", freq = freq, q = 2.0, gainDb = 0.2 }
    end
    out[ch] = x
  end
  return out
end
