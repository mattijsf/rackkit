-- Reverb: a room. Six damped delay lines mixed through a Householder matrix, into
-- three all-passes, with a tapped line for the early reflections.
--
-- The lines feed each other through the matrix (Jot; Smith, Physical Audio Signal
-- Processing): six combs side by side would each hear only themselves and ring at
-- six pitches. The matrix is orthogonal, so it spreads the sound between the lines
-- with no gain or loss: y = x - (2/N) * sum(x). Each line has a diffuser inside its
-- loop, so the echoes grow denser on every pass, as a room's do, and a gain from its
-- own length (Jot's g = a^M), so every line fades over the same time.
--
-- The arithmetic is the Android app's Reverb. A feedback pair is a frame long here,
-- so each line is read a frame earlier than its time.

plugin {
  id = "nl.mattix.rackkit.reverb",
  name = "Reverb",
  version = "1.0.0",
  author = "rackkit",
  about = "A room: early reflections and a tail that fades in 0.3 to 6 seconds.",
}

local decay = param.number {
  id = "decay", name = "Decay", min = 0.3, max = 6, default = 1.2, unit = "s", taper = "log",
  help = "How long the tail takes to fade. Size sets how big the room sounds and this how long it rings.",
}

local level = param.number {
  id = "level", name = "Level", min = 0, max = 1, default = 0.25, unit = "pc",
  help = "Wet against dry: 0 is no room at all.",
}

local size = param.number {
  id = "size", name = "Size", min = 0, max = 1, default = 0.5,
  help = "How big the room is, roughly 9 ms to 59 ms between reflections.",
}

local near = param.number {
  id = "near", name = "Near", min = 0, max = 1, default = 0.5,
  help = "Balance of early reflections against the tail. Turning it up walks you towards the source.",
}

local air = param.number {
  id = "air", name = "Air", min = 0, max = 1, default = 0.5,
  help = "How much top end each bounce keeps. Low is a dead room, high a tiled one.",
}

presets {
  { name = "Room", values = { decay = 0.6, level = 0.2, size = 0.3, near = 0.6, air = 0.5 } },
  { name = "Hall", values = { decay = 2.2, level = 0.3, size = 0.8, near = 0.4, air = 0.5 } },
  { name = "Cathedral", values = { decay = 5, level = 0.35, size = 1, near = 0.2, air = 0.6 } },
  { name = "Bathroom", values = { decay = 0.9, level = 0.3, size = 0.15, near = 0.5, air = 0.9 } },
}

local REFERENCE_RATE = 44100
local COMB_LENGTHS = { 1116, 1188, 1277, 1356, 1491, 1617 }
local ALLPASS_LENGTHS = { 556, 441, 341 }
-- one diffuser a line, inside its loop: short prime lengths
local SCATTER_LENGTHS = { 131, 167, 211, 257, 307, 353 }
local STEREO_SPREAD = 23
local EARLY_TAPS_MS = { 6.7, 11.3, 17.9, 23.1 }
local EARLY_GAINS = { 1, 0.72, 0.53, 0.38 }
-- what the busiest line keeps on a pass, for scaling the input against
local LOUDEST_PASS = 0.84
local LOG2_OF_TEN = 3.321928
local DIFFUSION = 0.5
local MIN_SIZE, MAX_SIZE = 0.35, 1.6
local MIN_DAMPING, MAX_DAMPING = 0.05, 0.4
local TAIL_DUCK = 0.8
local TAIL_HEADROOM = 0.7
local KNEE = 0.8
local SOFT_CEILING = 1.25

local function round(x)
  return math.floor(x + 0.5)
end

function build(g, ctx)
  local rateHz, channels = ctx.sampleRate, ctx.channels
  local rateScale = rateHz / REFERENCE_RATE
  local spreadSamples = round(STEREO_SPREAD * rateScale)
  local combBuffer = math.floor(COMB_LENGTHS[6] * MAX_SIZE * rateScale) + 2
  local earlyBuffer = math.floor(EARLY_TAPS_MS[4] * MAX_SIZE * rateHz / 1000) + 2
  local earlyNormalise = 1 / (EARLY_GAINS[1] + EARLY_GAINS[2] + EARLY_GAINS[3] + EARLY_GAINS[4])
  -- scaled so a network that keeps most of what goes in does not come out louder
  local tailInput = TAIL_HEADROOM * math.sqrt((1 - LOUDEST_PASS * LOUDEST_PASS) / #COMB_LENGTHS)

  -- what a line keeps on a pass is 2^(-3 * log2(10) * M / (T60 * rate)): this is that
  -- exponent without M, the line's length, which each line multiplies in
  local perSample = g.mul(-3 * LOG2_OF_TEN / rateHz, g.math { input = decay, fn = "recip" })
  local scale = g.add(MIN_SIZE, g.mul(size, MAX_SIZE - MIN_SIZE))
  local damping = g.sub(MAX_DAMPING, g.mul(air, MAX_DAMPING - MIN_DAMPING))
  local tailGain = g.sub(1, g.mul(near, TAIL_DUCK))
  local dry = g.sub(1, level)

  local cleaned = {}
  for ch = 0, channels - 1 do
    cleaned[ch] = g.sanitise(g.input(ch))
  end
  local sum = cleaned[0]
  for ch = 1, channels - 1 do
    sum = g.add(sum, cleaned[ch])
  end
  local mono = g.sanitise(g.mul(sum, 1 / channels))
  local combInput = g.mul(mono, tailInput)

  -- a time in samples, a tie rounded up
  local function rounded(value)
    return g.math { input = g.add(value, 0.5), fn = "floor" }
  end

  -- a Schroeder all-pass of `frames` samples: a delay with some fed forward and back
  local function scatter(input, frames, name)
    local back = g.tapOut(name)
    local stored = g.sanitise(g.add(input, g.mul(back, DIFFUSION)))
    local line = g.delay { input = stored, time = frames - 1, maxTime = frames, interp = "none" }
    g.tapIn(name, line)
    return g.sub(back, g.mul(stored, DIFFUSION))
  end

  -- below the knee unchanged, the rest bent toward the ceiling, so a resonance in the
  -- network does not leave the effect above it
  local function soften(input)
    local magnitude = g.math { input = input, fn = "abs" }
    local over = g.max(g.sub(magnitude, KNEE), 0)
    local room = SOFT_CEILING - KNEE
    local bent = g.add(KNEE, g.div(g.mul(room, over), g.add(over, room)))
    local wanted = g.min(magnitude, bent)
    return g.clip { input = input, min = g.math { input = wanted, fn = "neg" }, max = wanted }
  end

  local out = {}
  for ch = 0, channels - 1 do
    local spread = ch * spreadSamples

    -- the early reflections: the line's own read is the first, the others are taps on it
    local delays = {}
    for i, ms in ipairs(EARLY_TAPS_MS) do
      local scaled = g.div(g.mul(g.mul(ms, scale), rateHz), 1000)
      delays[i] = g.add(rounded(scaled), spread - 1)
    end
    local early = g.delay {
      input = mono, time = delays[1], maxTime = earlyBuffer + spread, interp = "none",
    }
    local reflections = g.mul(early, EARLY_GAINS[1])
    for i = 2, #delays do
      local heard = g.tap { line = early, time = delays[i], interp = "none" }
      reflections = g.add(reflections, g.mul(heard, EARLY_GAINS[i]))
    end

    -- the six lines, each read at its time, which follows the size as it moves
    local times, lines, damped, names = {}, {}, {}, {}
    for i, length in ipairs(COMB_LENGTHS) do
      times[i] = g.add(rounded(g.mul(length * rateScale, scale)), spread)
      names[i] = "line" .. ch .. "_" .. i
      lines[i] = g.delay {
        input = g.add(combInput, g.tapOut(names[i])),
        time = g.sub(times[i], 1),
        maxTime = combBuffer + spread,
        interp = "none",
      }
      damped[i] = g.onepole { input = lines[i], coeff = damping }
    end
    local all = damped[1]
    for i = 2, #damped do
      all = g.add(all, damped[i])
    end
    local shared = g.mul(all, 2 / #COMB_LENGTHS)
    for i = 1, #lines do
      local frames = math.max(2, round(SCATTER_LENGTHS[i] * rateScale) + spread)
      local mixed = scatter(g.sub(damped[i], shared), frames, "scatter" .. ch .. "_" .. i)
      local kept = g.math { input = g.mul(times[i], perSample), fn = "exp2" }
      g.tapIn(names[i], g.mul(mixed, kept))
    end

    local tail = lines[1]
    for i = 2, #lines do
      tail = g.add(tail, lines[i])
    end
    for i, length in ipairs(ALLPASS_LENGTHS) do
      local frames = math.max(2, round(length * rateScale) + spread)
      tail = scatter(tail, frames, "pass" .. ch .. "_" .. i)
    end

    local room = g.add(
      g.mul(g.mul(reflections, earlyNormalise), near),
      g.mul(tail, tailGain)
    )
    out[ch] = g.add(g.mul(cleaned[ch], dry), g.mul(soften(room), level))
  end
  return out
end
