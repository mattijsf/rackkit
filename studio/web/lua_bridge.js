// SPDX-License-Identifier: MPL-2.0
//
// Synchronous Lua 5.4 WASM bridge for rackkit-studio (backed by wasmoon).
// Runs the exact same src/prelude.lua contract in a fresh sandboxed Lua 5.4 VM
// with Base + Math + String + Table libraries, a 64 MiB memory cap, and a 3s timeout.

const LOAD_MEMORY_BYTES = 64 * 1024 * 1024;
const LOAD_TIMEOUT_MS = 3000;

// Captured BEFORE user code runs so scripts cannot shadow serializer primitives.
const SERIALIZER_PRELUDE = `
local __rk_type = type
local __rk_pairs = pairs
local __rk_tostring = tostring
local __rk_concat = table.concat
local __rk_format = string.format
local __rk_gsub = string.gsub
local __rk_byte = string.byte
local __rk_floor = math.floor
local __rk_huge = math.huge

local __rk_esc_map = {
  ['"'] = '\\\\"',
  ['\\\\'] = '\\\\\\\\',
  ['\\b'] = '\\\\b',
  ['\\f'] = '\\\\f',
  ['\\n'] = '\\\\n',
  ['\\r'] = '\\\\r',
  ['\\t'] = '\\\\t',
}

local function __rk_esc(s)
  return __rk_gsub(s, '[%z\\1-\\31\\\\"]', function(c)
    return __rk_esc_map[c] or __rk_format('\\\\u%04x', __rk_byte(c))
  end)
end

local function __rk_enc(v, depth)
  if depth > 64 then return "null" end
  local t = __rk_type(v)
  if t == "nil" then return "null" end
  if t == "boolean" then return v and "true" or "false" end
  if t == "number" then
    if v ~= v or v == __rk_huge or v == -__rk_huge then return "null" end
    return __rk_format("%.17g", v)
  end
  if t == "string" then
    return '"' .. __rk_esc(v) .. '"'
  end
  if t == "table" then
    local count = 0
    local max_i = 0
    local all_int = true
    for k in __rk_pairs(v) do
      count = count + 1
      if __rk_type(k) ~= "number" or k < 1 or __rk_floor(k) ~= k then
        all_int = false
      elseif k > max_i then
        max_i = k
      end
    end
    if count == 0 then return "{}" end
    if all_int and max_i == count then
      local out = {}
      for i = 1, count do
        out[i] = __rk_enc(v[i], depth + 1)
      end
      return "[" .. __rk_concat(out, ",") .. "]"
    else
      local out = {}
      local n = 0
      for k, val in __rk_pairs(v) do
        if __rk_type(k) == "string" then
          n = n + 1
          out[n] = '"' .. __rk_esc(k) .. '":' .. __rk_enc(val, depth + 1)
        end
      end
      return "{" .. __rk_concat(out, ",") .. "}"
    end
  end
  return "null"
end

function __rackkit_json()
  return __rk_enc(__rackkit, 0)
end
`;

let luaWasmModule = null;
const workletModuleLoaded = new WeakMap();
const pendingPickedFiles = [];
let lastPickedBytes = null;
const pendingDecodedAudio = [];
let lastDecodedPcm = null;

// Optional lightweight profiler active only when URL has ?perf=1
const perfEnabled =
  typeof location !== "undefined" &&
  new URLSearchParams(location.search).has("perf");
const perfState = {
  enabled: perfEnabled,
  uiTimes: [],
  uiCpuMs: [],
  uiZeroTelemetry: 0,
  uiTotalFrames: 0,
  uiHistoryPts: 0,
  audioTimes: [],
  audioCpuMs: [],
  rafTimes: [],
};
globalThis.__rackkit_perf = perfState;

export function rackkitPerfFrame(updateMs, blocksDrained, historyAdded) {
  if (!perfEnabled) return;
  const now = performance.now();
  perfState.uiTimes.push(now);
  perfState.uiCpuMs.push(updateMs);
  perfState.uiTotalFrames++;
  if (blocksDrained === 0) perfState.uiZeroTelemetry++;
  perfState.uiHistoryPts += historyAdded;
}

export function rackkitPerfAudio(cbMs) {
  if (!perfEnabled) return;
  perfState.audioTimes.push(performance.now());
  perfState.audioCpuMs.push(cbMs);
}

export function rackkitIsMobile() {
  if (typeof navigator === "undefined") return false;
  const ua = navigator.userAgent || "";
  if (/Android|iPhone|iPad|iPod|Mobile/i.test(ua)) return true;
  return (
    typeof matchMedia === "function" &&
    matchMedia("(pointer: coarse)").matches
  );
}

/**
 * Starts a jitter-buffered AudioWorklet output node (falling back to ScriptProcessorNode
 * only on browsers/origins without AudioWorklet).
 */
export function rackkitStartAudioWorklet(ctx, isMobile, renderChunkCb) {
  const handle = {
    stopped: false,
    ctx,
    workletNode: null,
    fallbackNode: null,
    unlockHandler: null,
  };

  // Unlock suspended AudioContext directly inside native touch/pointer gestures on mobile.
  const unlock = () => {
    if (handle.stopped) return;
    if (ctx.state === "suspended") {
      ctx.resume().catch(() => {});
    }
  };
  handle.unlockHandler = unlock;
  if (typeof window !== "undefined") {
    window.addEventListener("pointerdown", unlock, { passive: true });
    window.addEventListener("touchstart", unlock, { passive: true });
    window.addEventListener("keydown", unlock, { passive: true });
  }

  const startFallback = () => {
    if (handle.stopped) return;
    const bufFrames = isMobile ? 2048 : 512;
    const node = ctx.createScriptProcessor(bufFrames, 0, 2);
    const left = new Float32Array(bufFrames);
    const right = new Float32Array(bufFrames);
    node.onaudioprocess = (ev) => {
      if (handle.stopped) return;
      const out = ev.outputBuffer;
      const frames = out.length;
      const pcm = renderChunkCb(frames);
      if (!(pcm instanceof Float32Array)) return;
      for (let i = 0; i < frames; i++) {
        left[i] = pcm[i << 1];
        right[i] = pcm[(i << 1) + 1];
      }
      out.copyToChannel(left.subarray(0, frames), 0);
      if (out.numberOfChannels > 1) {
        out.copyToChannel(right.subarray(0, frames), 1);
      }
    };
    node.connect(ctx.destination);
    handle.fallbackNode = node;
  };

  if (!ctx.audioWorklet || typeof AudioWorkletNode === "undefined") {
    startFallback();
    return handle;
  }

  const ver = globalThis.__rackkit_asset_ver;
  const workletUrl = ver
    ? `./audio_worklet.js?v=${encodeURIComponent(ver)}`
    : "./audio_worklet.js";

  let modPromise = workletModuleLoaded.get(ctx);
  if (!modPromise) {
    modPromise = ctx.audioWorklet.addModule(workletUrl);
    workletModuleLoaded.set(ctx, modPromise);
  }

  modPromise
    .then(() => {
      if (handle.stopped) return;
      const targetFrames = isMobile ? 6144 : 1536;
      const chunkFrames = isMobile ? 1024 : 512;
      const node = new AudioWorkletNode(ctx, "rackkit-output", {
        numberOfInputs: 0,
        numberOfOutputs: 1,
        outputChannelCount: [2],
        processorOptions: { targetFrames, chunkFrames },
      });
      node.port.onmessage = (ev) => {
        if (handle.stopped) return;
        const msg = ev.data;
        if (!msg || msg.type !== "need") return;
        const pcm = renderChunkCb(msg.frames);
        if (pcm instanceof Float32Array) {
          node.port.postMessage({ type: "pcm", data: pcm }, [pcm.buffer]);
        }
      };
      node.connect(ctx.destination);
      handle.workletNode = node;
    })
    .catch((err) => {
      console.warn("AudioWorklet unavailable, falling back to ScriptProcessorNode:", err);
      startFallback();
    });

  return handle;
}

export function rackkitStopAudioWorklet(handle) {
  if (!handle) return;
  handle.stopped = true;
  if (typeof window !== "undefined" && handle.unlockHandler) {
    window.removeEventListener("pointerdown", handle.unlockHandler);
    window.removeEventListener("touchstart", handle.unlockHandler);
    window.removeEventListener("keydown", handle.unlockHandler);
  }
  if (handle.workletNode) {
    try {
      handle.workletNode.port.onmessage = null;
      handle.workletNode.port.postMessage({ type: "stop" });
      handle.workletNode.disconnect();
    } catch (_) {}
    handle.workletNode = null;
  }
  if (handle.fallbackNode) {
    try {
      handle.fallbackNode.onaudioprocess = null;
      handle.fallbackNode.disconnect();
    } catch (_) {}
    handle.fallbackNode = null;
  }
}

/**
 * Opens a native browser file/folder picker (<input type="file">) and queues selected files
 * for Rust WASM to drain via rackkit_take_picked_meta() + rackkit_take_picked_bytes().
 */
export function rackkitPickFiles(accept, multiple, directory, kind, group) {
  const input = document.createElement("input");
  input.type = "file";
  input.style.display = "none";
  if (accept) input.accept = accept;
  if (multiple) input.multiple = true;
  if (directory) {
    input.webkitdirectory = true;
    input.setAttribute("webkitdirectory", "");
    input.setAttribute("directory", "");
  }

  input.addEventListener("change", async () => {
    const files = Array.from(input.files || []);
    files.sort((a, b) => a.name.localeCompare(b.name));
    let first = true;
    for (const file of files) {
      try {
        const buf = await file.arrayBuffer();
        let folder = "";
        if (file.webkitRelativePath && file.webkitRelativePath.includes("/")) {
          folder = file.webkitRelativePath.split("/")[0];
        }
        pendingPickedFiles.push({
          meta: JSON.stringify({
            kind,
            group: group || "",
            folder,
            name: file.name,
            autoPlay: first,
          }),
          bytes: new Uint8Array(buf),
        });
        first = false;
      } catch (err) {
        console.error("rackkit-studio failed reading picked file:", file.name, err);
      }
    }
    input.remove();
  });

  document.body.appendChild(input);
  input.click();
}

export function rackkitTakePickedMeta() {
  if (pendingPickedFiles.length === 0) {
    lastPickedBytes = null;
    return "";
  }
  const next = pendingPickedFiles.shift();
  lastPickedBytes = next.bytes;
  return next.meta;
}

export function rackkitTakePickedBytes() {
  const bytes = lastPickedBytes;
  lastPickedBytes = null;
  return bytes || new Uint8Array(0);
}

/**
 * Decodes compressed audio bytes off the main thread using the browser's native
 * OfflineAudioContext.decodeAudioData() (hardware-accelerated + auto-resampled to targetRate),
 * then interleaves stereo PCM in tiny yielded slices so Web Audio playback never glitches or buzzes.
 */
export function rackkitDecodeAudio(pathKey, name, bytes, targetSampleRate) {
  const rate = targetSampleRate && targetSampleRate > 0 ? targetSampleRate : 48000;
  // Copy into a standalone ArrayBuffer because decodeAudioData detaches its input buffer.
  const copy = new Uint8Array(bytes.length);
  copy.set(bytes);

  (async () => {
    try {
      const OfflineCtx = globalThis.OfflineAudioContext || globalThis.webkitOfflineAudioContext;
      const decodeCtx = OfflineCtx
        ? new OfflineCtx(2, 1, rate)
        : new (globalThis.AudioContext || globalThis.webkitAudioContext)({ sampleRate: rate });

      const audioBuf = await decodeCtx.decodeAudioData(copy.buffer);
      if (typeof decodeCtx.close === "function") {
        decodeCtx.close().catch(() => {});
      }

      const frames = audioBuf.length;
      if (frames === 0) {
        throw new Error("audio file contained no decodable frames");
      }
      const left = audioBuf.getChannelData(0);
      const right = audioBuf.numberOfChannels > 1 ? audioBuf.getChannelData(1) : left;
      const interleaved = new Float32Array(frames * 2);

      // Interleave in ~250k-frame (~0.5ms) slices so ScriptProcessorNode never underruns/buzzes.
      const SLICE = 250000;
      for (let start = 0; start < frames; start += SLICE) {
        const end = Math.min(frames, start + SLICE);
        for (let i = start; i < end; i++) {
          interleaved[i * 2] = left[i];
          interleaved[i * 2 + 1] = right[i];
        }
        if (end < frames) {
          await new Promise((r) => setTimeout(r, 0));
        }
      }

      pendingDecodedAudio.push({
        meta: JSON.stringify({
          ok: true,
          pathKey,
          name,
          sampleRate: Math.round(audioBuf.sampleRate),
          targetSampleRate: rate,
        }),
        pcm: interleaved,
      });
    } catch (err) {
      const msg =
        err && typeof err === "object" && typeof err.message === "string"
          ? err.message
          : String(err);
      pendingDecodedAudio.push({
        meta: JSON.stringify({ ok: false, pathKey, name, err: `decode failed: ${msg}` }),
        pcm: new Float32Array(0),
      });
    }
  })();
}

export function rackkitTakeDecodedMeta() {
  if (pendingDecodedAudio.length === 0) {
    lastDecodedPcm = null;
    return "";
  }
  const next = pendingDecodedAudio.shift();
  lastDecodedPcm = next.pcm;
  return next.meta;
}

export function rackkitTakeDecodedPcm() {
  const pcm = lastDecodedPcm;
  lastDecodedPcm = null;
  return pcm || new Float32Array(0);
}

/**
 * Initializes the wasmoon Lua 5.4 WebAssembly runtime once before launching rackkit-studio.
 */
export async function initLuaBridge(wasmUri = "./vendor/wasmoon/glue.wasm") {
  const wasmoonApi = globalThis.wasmoon;
  if (!wasmoonApi || !wasmoonApi.LuaFactory) {
    throw new Error("wasmoon failed to load from ./vendor/wasmoon/index.js");
  }
  const factory = new wasmoonApi.LuaFactory(wasmUri);
  luaWasmModule = await factory.getLuaModule();
  globalThis.rackkit_eval_lua = rackkitEvalLua;
  globalThis.rackkit_pick_files = rackkitPickFiles;
  globalThis.rackkit_take_picked_meta = rackkitTakePickedMeta;
  globalThis.rackkit_take_picked_bytes = rackkitTakePickedBytes;
  globalThis.rackkit_decode_audio = rackkitDecodeAudio;
  globalThis.rackkit_take_decoded_meta = rackkitTakeDecodedMeta;
  globalThis.rackkit_take_decoded_pcm = rackkitTakeDecodedPcm;
  globalThis.rackkit_perf_frame = rackkitPerfFrame;
  globalThis.rackkit_perf_audio = rackkitPerfAudio;
  globalThis.rackkit_is_mobile = rackkitIsMobile;
  globalThis.rackkit_start_audio_worklet = rackkitStartAudioWorklet;
  globalThis.rackkit_stop_audio_worklet = rackkitStopAudioWorklet;
}

/**
 * Synchronous FFI entry point invoked by Rust WASM (`studio/src/engine_bridge.rs`).
 */
export function rackkitEvalLua(prelude, source, sampleRate, channels, runBuild) {
  if (!luaWasmModule) {
    return JSON.stringify({ err: "Lua 5.4 WASM VM is not initialized" });
  }
  const { LuaEngine, LuaLibraries, LuaTimeoutError } = globalThis.wasmoon;
  const lua = new LuaEngine(luaWasmModule, {
    openStandardLibs: false,
    injectObjects: false,
    enableProxy: false,
    traceAllocations: true,
    functionTimeout: LOAD_TIMEOUT_MS,
  });

  try {
    lua.global.loadLibrary(LuaLibraries.Base);
    lua.global.loadLibrary(LuaLibraries.Math);
    lua.global.loadLibrary(LuaLibraries.String);
    lua.global.loadLibrary(LuaLibraries.Table);
    lua.global.setMemoryMax(LOAD_MEMORY_BYTES);
    lua.global.setTimeout(Date.now() + LOAD_TIMEOUT_MS);

    // 1. Register internal JSON serializer before user code can shadow globals.
    lua.global.loadString(SERIALIZER_PRELUDE, "=rackkit_json");
    lua.global.runSync();

    // 2. Run the exact rackkit prelude.lua.
    lua.global.loadString(prelude, "=rackkit");
    lua.global.runSync();

    // 3. Run the user's plug-in script.
    lua.global.loadString(source, "=plugin");
    lua.global.runSync();

    // 4. Optionally invoke build(g, ctx) for (sampleRate, channels).
    if (runBuild) {
      lua.global.loadString(
        `__rackkit_build(${Number(sampleRate) | 0}, ${Number(channels) | 0})`,
        "=rackkit",
      );
      lua.global.runSync();
    }

    // 5. Serialize __rackkit directly in Lua -> JSON string.
    lua.global.loadString("return __rackkit_json()", "=rackkit_json");
    const res = lua.global.runSync();
    const json = res && res.length > 0 ? res[0] : "{}";
    return `{"ok":${json}}`;
  } catch (err) {
    if (LuaTimeoutError && err instanceof LuaTimeoutError) {
      return JSON.stringify({ err: "the plug-in took too long to load" });
    }
    const msg =
      err && typeof err === "object" && typeof err.message === "string"
        ? err.message
        : String(err);
    return JSON.stringify({ err: msg });
  } finally {
    lua.global.close();
  }
}
