-- 24-Band EQ: mastering-grade graphic equalizer with Accurate, Proportional-Q,
-- and Surgical voicings, Stereo/Mid/Side routing, and 24 dB/oct Low-Cut.
--
-- Design highlights:
--   * 24 geometrically spaced bands from 25 Hz to 18 kHz (0.4127 oct/band,
--     constant log ratio 1.3312x) organized into four 6-band frequency regions.
--   * Vicanek Nyquist-matched double-precision biquads (`design = "matched"`)
--     preserve analog-true bell symmetry and high-cut slope all the way up to
--     18 kHz even at 44.1 / 48 kHz, with bit-exact unity bypass on flat bands;
--     bands above 0.45 * sampleRate are gracefully omitted on low-rate streams.
--   * Three selectable filter voicings:
--       - Accurate (Flat-Sum): Q = 2.4 with control-rate 1st-neighbor gain
--         decoupling (Valimaki-style interaction compensation) so adjacent
--         boosted bands sum flat within ~0.3 dB instead of piling up by +5 dB,
--         while single bands hit exact target dB with near-zero neighbor bleed.
--       - Proportional-Q (Console): API-style musical response that uses wide,
--         low-phase-shift bells for subtle moves and tightens Q smoothly as
--         boost/cut increases.
--       - Surgical (Tight-Q): narrow Q = 4.5 bells for resonance notching.
--   * Linear Mid/Side matrix routing lets the same two biquad banks process
--     Stereo (L+R), Mid Only, or Side Only with zero phase error and no extra
--     filter overhead.
--   * Optional 24 dB/oct 4th-order Butterworth Low-Cut (15-120 Hz), 12 dB/oct
--     Butterworth High-Cut (6-20 kHz), master EQ Scale (0-200%), Auto-Headroom
--     peak-boost compensation, and Output Trim.

plugin {
  id = "nl.mattix.rackkit.eq_24",
  name = "24-Band EQ",
  version = "1.0.0",
  author = "rackkit",
  about = "Mastering 24-band graphic EQ (25 Hz - 18 kHz) with flat-sum decoupling, Proportional-Q, Stereo/Mid/Side routing, and Butterworth cuts.",
}

-- Master & voicing controls
local scale = param.number {
  id = "scale", name = "EQ Scale", min = 0, max = 2, default = 1,
  unit = "pc", display = { scale = 100, decimals = 0, zero = "FLAT" }, smooth = 20,
  help = "Proportional gain multiplier for all 24 bands. FLAT (0%) smoothly bypasses the EQ curve; 200% doubles it.",
}

local mode = param.choice {
  id = "mode", name = "Voicing",
  options = {
    ["Accurate (Flat-Sum)"] = 0,
    ["Proportional-Q (Console)"] = 1,
    ["Surgical (Tight-Q)"] = 2,
  },
  default = "Accurate (Flat-Sum)",
  help = "Accurate decouples adjacent bands for flat summation; Proportional-Q widens on gentle tweaks and tightens on deep cuts/boosts; Surgical uses narrow Q = 4.5 bells.",
}

local qScale = param.number {
  id = "q_scale", name = "Q Focus", min = 0.7, max = 1.8, default = 1,
  unit = "coef", taper = "log", display = { decimals = 2 }, smooth = 25,
  help = "Continuous logarithmic bandwidth multiplier across all 24 bands. Lower values widen bells; higher values focus them.",
}

local channelMode = param.choice {
  id = "channel_mode", name = "Channel Mode",
  options = {
    ["Stereo (L+R)"] = 0,
    ["Mid Only"] = 1,
    ["Side Only"] = 2,
  },
  default = "Stereo (L+R)",
  help = "Apply the EQ curve to both channels (Stereo), only the center/mono component (Mid), or only the stereo difference (Side).",
}

local autoGain = param.toggle {
  id = "auto_gain", name = "Auto-Headroom", default = true, smooth = 20,
  help = "Attenuates output by the largest positive band boost so full-scale tracks do not clip when boosting.",
}

local output = param.number {
  id = "output", name = "Output Trim", min = -12, max = 12, default = 0,
  unit = "db", display = { decimals = 1 }, smooth = 20,
  help = "Master output level trim applied after the EQ and optional auto-headroom.",
}

-- End-of-spectrum filters
local hpfOn = param.toggle {
  id = "hpf_on", name = "Low-Cut", default = false, smooth = 20,
  help = "Engages a 24 dB/oct 4th-order Butterworth high-pass filter to clear subsonic rumble.",
}

local hpfFreq = param.number {
  id = "hpf_freq", name = "Low-Cut Freq", min = 15, max = 120, default = 30,
  unit = "hz", taper = "log", display = { decimals = 0 }, smooth = 25,
  help = "Corner frequency (-3 dB) of the 24 dB/oct Butterworth low-cut filter.",
}

local lpfOn = param.toggle {
  id = "lpf_on", name = "High-Cut", default = false, smooth = 20,
  help = "Engages a 12 dB/oct Nyquist-matched Butterworth low-pass filter to tame ultrasonic harshness or hiss.",
}

local lpfFreq = param.number {
  id = "lpf_freq", name = "High-Cut Freq", min = 6000, max = 20000, default = 18000,
  unit = "hz", taper = "log", display = { decimals = 0 }, smooth = 25,
  help = "Corner frequency (-3 dB) of the 12 dB/oct Butterworth high-cut filter.",
}

-- 24 geometrically spaced bands: 25 * (18000 / 25)^((i - 1) / 23)
-- Sub & Bass (25 - 105 Hz)
local b01 = param.number { id = "b01", name = "25 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 1 (25.0 Hz): deep sub-bass rumble and fundamental weight." }
local b02 = param.number { id = "b02", name = "33 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 2 (33.3 Hz): sub-bass floor and 808/organ fundamentals." }
local b03 = param.number { id = "b03", name = "44 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 3 (44.3 Hz): sub kick weight and low bass notes." }
local b04 = param.number { id = "b04", name = "59 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 4 (59.0 Hz): kick drum thump and bass body." }
local b05 = param.number { id = "b05", name = "79 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 5 (78.5 Hz): punchy bass warmth and kick chest." }
local b06 = param.number { id = "b06", name = "105 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 6 (104.5 Hz): upper bass fullness and snare bottom." }

-- Low-Mid (140 - 582 Hz)
local b07 = param.number { id = "b07", name = "140 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 7 (139.1 Hz): bass articulation and acoustic guitar warmth." }
local b08 = param.number { id = "b08", name = "185 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 8 (185.2 Hz): vocal chest, snare body, and low-mid richness." }
local b09 = param.number { id = "b09", name = "247 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 9 (246.5 Hz): warmth vs mud zone; gentle cuts open up dense mixes." }
local b10 = param.number { id = "b10", name = "328 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 10 (328.2 Hz): boxiness / room-mode region." }
local b11 = param.number { id = "b11", name = "437 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 11 (436.9 Hz): lower midrange weight and cardboard coloration." }
local b12 = param.number { id = "b12", name = "582 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 12 (581.6 Hz): midrange fullness and instrument body." }

-- Upper-Mid (774 Hz - 3.24 kHz)
local b13 = param.number { id = "b13", name = "774 Hz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 13 (774.3 Hz): center midrange focus and honk control." }
local b14 = param.number { id = "b14", name = "1.03 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 14 (1.03 kHz): vocal core, piano attack, and forwardness." }
local b15 = param.number { id = "b15", name = "1.37 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 15 (1.37 kHz): nasality control and guitar crunch." }
local b16 = param.number { id = "b16", name = "1.83 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 16 (1.83 kHz): upper-mid clarity and pick/string snap." }
local b17 = param.number { id = "b17", name = "2.43 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 17 (2.43 kHz): vocal intelligibility and snare crack." }
local b18 = param.number { id = "b18", name = "3.24 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 18 (3.24 kHz): presence peak and ear-sensitivity focus." }

-- Presence & Air (4.31 - 18.0 kHz)
local b19 = param.number { id = "b19", name = "4.31 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 19 (4.31 kHz): definition, percussive bite, and harshness trim." }
local b20 = param.number { id = "b20", name = "5.74 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 20 (5.74 kHz): vocal sibilance and hi-hat articulation." }
local b21 = param.number { id = "b21", name = "7.64 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 21 (7.64 kHz): crisp treble detail and de-essing region." }
local b22 = param.number { id = "b22", name = "10.2 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 22 (10.2 kHz): cymbal shimmer and acoustic sheen." }
local b23 = param.number { id = "b23", name = "13.5 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 23 (13.5 kHz): open top-end sparkle and hall air." }
local b24 = param.number { id = "b24", name = "18.0 kHz", min = -12, max = 12, default = 0, unit = "db", display = { decimals = 1 }, help = "Band 24 (18.0 kHz): ultra-high breath and mastering air." }

local BANDS = {
  b01, b02, b03, b04, b05, b06,
  b07, b08, b09, b10, b11, b12,
  b13, b14, b15, b16, b17, b18,
  b19, b20, b21, b22, b23, b24,
}

ui {
  group("24-Band Graphic EQ (25 Hz - 18 kHz)", {
    row({
      fader(b01, { label = "25" }),
      fader(b02, { label = "33" }),
      fader(b03, { label = "44" }),
      fader(b04, { label = "59" }),
      fader(b05, { label = "79" }),
      fader(b06, { label = "105" }),
      fader(b07, { label = "140" }),
      fader(b08, { label = "185" }),
      fader(b09, { label = "247" }),
      fader(b10, { label = "328" }),
      fader(b11, { label = "437" }),
      fader(b12, { label = "582" }),
      fader(b13, { label = "774" }),
      fader(b14, { label = "1.0k" }),
      fader(b15, { label = "1.4k" }),
      fader(b16, { label = "1.8k" }),
      fader(b17, { label = "2.4k" }),
      fader(b18, { label = "3.2k" }),
      fader(b19, { label = "4.3k" }),
      fader(b20, { label = "5.7k" }),
      fader(b21, { label = "7.6k" }),
      fader(b22, { label = "10k" }),
      fader(b23, { label = "14k" }),
      fader(b24, { label = "18k" }),
    }, { help = "Drag vertically (Shift = fine), scroll to nudge, double-click any band to reset." }),
  }),
  row({
    group("Low-Cut (24 dB/oct)", { slider(hpfFreq) }, { enabledBy = hpfOn }),
    group("High-Cut (12 dB/oct)", { slider(lpfFreq) }, { enabledBy = lpfOn }),
  }),
  group("Master & Voicing", {
    slider(scale),
    choice(mode),
    slider(qScale),
    choice(channelMode),
    toggle(autoGain),
    slider(output),
  }),
}

local function presetValues(gains, opts)
  local v = {
    scale = 1,
    mode = 0,
    q_scale = 1,
    channel_mode = 0,
    auto_gain = true,
    output = 0,
    hpf_on = false,
    hpf_freq = 30,
    lpf_on = false,
    lpf_freq = 18000,
  }
  for i = 1, 24 do
    local key = string.format("b%02d", i)
    v[key] = gains[i] or 0
  end
  if opts then
    for k, val in pairs(opts) do
      v[k] = val
    end
  end
  return v
end

presets {
  {
    name = "Flat",
    values = presetValues({
      0, 0, 0, 0, 0, 0,
      0, 0, 0, 0, 0, 0,
      0, 0, 0, 0, 0, 0,
      0, 0, 0, 0, 0, 0,
    }),
  },
  {
    name = "Mastering Polish",
    values = presetValues({
      -0.5, 0.0, 0.5, 1.0, 1.0, 0.5,
      0.0, -0.5, -1.0, -0.8, -0.3, 0.0,
      0.0, 0.3, 0.5, 0.7, 0.8, 0.7,
      0.5, 0.4, 0.6, 1.2, 1.8, 2.0,
    }, { hpf_on = true, hpf_freq = 25 }),
  },
  {
    name = "Vocal Clarity",
    values = presetValues({
      -2.0, -1.5, -1.0, -0.5, 0.0, 0.0,
      -0.5, -1.2, -2.0, -1.8, -1.0, -0.3,
      0.0, 0.8, 1.5, 2.2, 2.8, 2.5,
      1.8, 0.5, 0.0, 1.0, 1.6, 1.2,
    }, { hpf_on = true, hpf_freq = 40 }),
  },
  {
    name = "Warm Analog",
    values = presetValues({
      0.5, 1.0, 1.5, 2.0, 2.0, 1.5,
      1.2, 0.8, 0.3, 0.0, 0.0, -0.2,
      -0.4, -0.6, -0.8, -1.2, -1.5, -1.6,
      -1.4, -1.2, -1.0, -1.2, -1.8, -2.5,
    }, { mode = 1, lpf_on = true, lpf_freq = 16500 }),
  },
  {
    name = "Loudness",
    values = presetValues({
      3.5, 4.0, 4.2, 3.8, 3.0, 2.0,
      1.0, 0.2, -0.5, -1.0, -1.2, -1.2,
      -1.0, -0.8, -0.5, 0.0, 0.6, 1.2,
      1.8, 2.2, 2.6, 3.0, 3.2, 3.0,
    }),
  },
  {
    name = "Acoustic & Jazz",
    values = presetValues({
      -1.0, -0.5, 0.0, 0.8, 1.2, 1.0,
      0.6, 0.0, -0.8, -0.6, 0.0, 0.3,
      0.5, 0.6, 0.5, 0.8, 1.0, 1.2,
      1.0, 0.8, 1.2, 1.8, 2.2, 1.8,
    }, { mode = 1, hpf_on = true, hpf_freq = 28 }),
  },
}

local MIN_FREQ = 25.0
local MAX_FREQ = 18000.0
local BAND_COUNT = 24
local NYQUIST_GUARD = 0.45

-- Accurate mode decoupling coefficients calibrated for 0.4127-oct spacing at Q = 2.4
local ACCURATE_Q = 2.4
local ACCURATE_C0_DELTA = 0.271
local ACCURATE_C0_EDGE_DELTA = 0.135
local ACCURATE_C1 = 0.392
local MAX_DECOUPLED_DB = 18.0

-- Proportional-Q and Surgical voicing constants
local PROP_BASE_Q = 1.35
local PROP_SLOPE_Q = 0.19
local SURGICAL_Q = 4.5

-- 4th-order maximally flat Butterworth HPF section Qs + 2nd-order LPF Q
local BW4_Q1 = 0.5411961
local BW4_Q2 = 1.3065630
local BW2_Q = 0.70710677

--- Balanced binary reduction of a non-empty list of graph nodes using `fn`.
local function reduce(items, fn)
  local cur = items
  while #cur > 1 do
    local nextLevel = {}
    for i = 1, #cur, 2 do
      if cur[i + 1] then
        nextLevel[#nextLevel + 1] = fn(cur[i], cur[i + 1])
      else
        nextLevel[#nextLevel + 1] = cur[i]
      end
    end
    cur = nextLevel
  end
  return cur[1]
end

function build(g, ctx)
  local sr = ctx.sampleRate
  local maxHz = sr * NYQUIST_GUARD

  -- Exact geometric band centers; skip bands too close to Nyquist on low-rate streams
  local activeIdx = {}
  local activeFreq = {}
  for i = 1, BAND_COUNT do
    local fc = MIN_FREQ * (MAX_FREQ / MIN_FREQ) ^ ((i - 1) / (BAND_COUNT - 1))
    if fc < maxHz then
      activeIdx[#activeIdx + 1] = i
      activeFreq[#activeFreq + 1] = fc
    end
  end
  local activeCount = #activeIdx

  -- One-hot voicing weights (control-rate, computed once globally)
  local isAcc = g.sub(1, g.clip { input = mode, min = 0, max = 1 })
  local isSurg = g.clip { input = g.sub(mode, 1), min = 0, max = 1 }
  local isProp = g.sub(1, g.add(isAcc, isSurg))

  -- Scale decoupling inversely with Q Focus so tighter Q reduces neighbor subtraction
  local decouple = g.clip { input = g.div(isAcc, qScale), min = 0, max = 1.15 }
  local c0 = g.add(1, g.mul(decouple, ACCURATE_C0_DELTA))
  local c0Edge = g.add(1, g.mul(decouple, ACCURATE_C0_EDGE_DELTA))
  local c1 = g.mul(decouple, ACCURATE_C1)

  -- Global Q base and proportional-Q slope, already multiplied by Q Focus
  local rawBaseQ = g.add(
    g.mul(isAcc, ACCURATE_Q),
    g.mul(isProp, PROP_BASE_Q),
    g.mul(isSurg, SURGICAL_Q)
  )
  local baseQ = g.mul(rawBaseQ, qScale)
  local propSlope = g.mul(g.mul(isProp, PROP_SLOPE_Q), qScale)

  -- Per-band scaled gains (control-rate, shared by all channels)
  local scaled = {}
  for k = 1, activeCount do
    scaled[k] = g.mul(BANDS[activeIdx[k]], scale)
  end

  -- Auto-headroom: largest positive scaled band boost across active bands
  local peakBoost = g.max(reduce(scaled, g.max), 0)
  local totalTrimDb = g.sub(output, g.mul(peakBoost, autoGain))

  -- Per-band decoupled effective gains and proportional/constant Qs (control-rate)
  local effGain = {}
  local bandQ = {}
  for k = 1, activeCount do
    local gK = scaled[k]
    local eff
    if activeCount == 1 then
      eff = gK
    elseif k == 1 then
      eff = g.sub(g.mul(gK, c0Edge), g.mul(scaled[2], c1))
    elseif k == activeCount then
      eff = g.sub(g.mul(gK, c0Edge), g.mul(scaled[k - 1], c1))
    else
      eff = g.sub(g.mul(gK, c0), g.mul(g.add(scaled[k - 1], scaled[k + 1]), c1))
    end
    effGain[k] = g.clip { input = eff, min = -MAX_DECOUPLED_DB, max = MAX_DECOUPLED_DB }

    local absG = g.math { input = gK, fn = "abs" }
    bandQ[k] = g.add(baseQ, g.mul(absG, propSlope))
  end

  local safeHpf = g.min(hpfFreq, maxHz * 0.5)
  local safeLpf = g.min(lpfFreq, maxHz)

  --- Runs one channel through optional 24 dB/oct HPF, 24 Nyquist-matched peaking
  --- bands, optional 12 dB/oct matched LPF, and headroom/output trim.
  local function processChain(x)
    local sig = x

    -- 24 dB/oct 4th-order Butterworth low-cut (crossfaded cleanly by hpfOn)
    local hp1 = g.biquad { input = sig, kind = "highpass", freq = safeHpf, q = BW4_Q1, design = "matched" }
    local hp2 = g.biquad { input = hp1, kind = "highpass", freq = safeHpf, q = BW4_Q2, design = "matched" }
    sig = g.crossfade(sig, hp2, hpfOn)

    -- 24-band cascaded Nyquist-matched peaking EQ (with automatic unity bypass at 0 dB)
    for k = 1, activeCount do
      sig = g.biquad {
        input = sig,
        kind = "peaking",
        design = "matched",
        freq = activeFreq[k],
        q = bandQ[k],
        gainDb = effGain[k],
      }
    end

    -- 12 dB/oct Nyquist-matched Butterworth high-cut (crossfaded cleanly by lpfOn)
    local lp = g.biquad { input = sig, kind = "lowpass", freq = safeLpf, q = BW2_Q, design = "matched" }
    sig = g.crossfade(sig, lp, lpfOn)

    return g.gain { input = sig, db = totalTrimDb }
  end

  -- Stereo streams use an exact linear Mid/Side matrix so Stereo (L+R), Mid Only,
  -- and Side Only share the same two biquad banks with zero phase mismatch.
  if ctx.channels == 2 then
    local left, right = g.input(0), g.input(1)
    local mid = g.mul(g.add(left, right), 0.5)
    local side = g.mul(g.sub(left, right), 0.5)

    local midEq = processChain(mid)
    local sideEq = processChain(side)

    -- channelMode: 0 = Stereo (both EQ), 1 = Mid Only (side dry), 2 = Side Only (mid dry)
    local isSideOnly = g.clip { input = g.sub(channelMode, 1), min = 0, max = 1 }
    local isMidOnly = g.sub(g.clip { input = channelMode, min = 0, max = 1 }, isSideOnly)

    local midOut = g.crossfade(midEq, mid, isSideOnly)
    local sideOut = g.crossfade(sideEq, side, isMidOnly)

    return {
      [0] = g.add(midOut, sideOut),
      [1] = g.sub(midOut, sideOut),
    }
  end

  -- Mono or multi-channel fallback: direct per-channel EQ chain
  local out = {}
  for ch = 0, ctx.channels - 1 do
    out[ch] = processChain(g.input(ch))
  end
  return out
end
