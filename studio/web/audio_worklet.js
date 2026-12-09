// SPDX-License-Identifier: MPL-2.0
//
// Real-time AudioWorklet output processor for rackkit-studio.
// Drains a stereo ring buffer on the browser's dedicated audio rendering thread so
// main-thread WebGL2 repaints, touch gestures, and GC pauses cannot crackle audio.

const RING_CAPACITY = 16384; // frames (~341 ms @ 48 kHz)
const FADE_SAMPLES = 32; // ~0.67 ms anti-click ramp on underrun recovery

class RackkitOutputProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const opts = (options && options.processorOptions) || {};
    this.targetFrames = Math.max(
      512,
      Math.min(RING_CAPACITY - 1024, opts.targetFrames || 1536),
    );
    this.chunkFrames = Math.max(256, Math.min(2048, opts.chunkFrames || 512));

    this.ringL = new Float32Array(RING_CAPACITY);
    this.ringR = new Float32Array(RING_CAPACITY);
    this.readIdx = 0;
    this.writeIdx = 0;
    this.avail = 0;
    this.inFlight = 0;
    this.stopped = false;
    this.lastL = 0;
    this.lastR = 0;
    this.fadeStep = FADE_SAMPLES; // FADE_SAMPLES => full gain (1.0)

    this.port.onmessage = (ev) => {
      const msg = ev.data;
      if (!msg) return;
      if (msg.type === "stop") {
        this.stopped = true;
        return;
      }
      if (msg.type === "pcm" && msg.data instanceof Float32Array) {
        const data = msg.data;
        const frames = data.length >> 1;
        this.inFlight = Math.max(0, this.inFlight - frames);
        const free = RING_CAPACITY - this.avail;
        const toWrite = Math.min(frames, free);
        let w = this.writeIdx;
        const rL = this.ringL;
        const rR = this.ringR;
        for (let i = 0; i < toWrite; i++) {
          const base = i << 1;
          rL[w] = data[base];
          rR[w] = data[base + 1];
          w = (w + 1) & (RING_CAPACITY - 1);
        }
        this.writeIdx = w;
        this.avail += toWrite;
      }
    };

    this.requestNeeded();
  }

  requestNeeded() {
    while (!this.stopped && this.avail + this.inFlight < this.targetFrames) {
      this.inFlight += this.chunkFrames;
      this.port.postMessage({ type: "need", frames: this.chunkFrames });
    }
  }

  process(_inputs, outputs) {
    if (this.stopped) return false;
    const output = outputs[0];
    if (!output || output.length === 0) return true;

    const outL = output[0];
    const outR = output.length > 1 ? output[1] : null;
    const n = outL.length;

    const rL = this.ringL;
    const rR = this.ringR;
    let r = this.readIdx;

    if (this.avail >= n) {
      for (let i = 0; i < n; i++) {
        let l = rL[r];
        let rr = rR[r];
        if (this.fadeStep < FADE_SAMPLES) {
          const g = this.fadeStep / FADE_SAMPLES;
          l *= g;
          rr *= g;
          this.fadeStep++;
        }
        outL[i] = l;
        if (outR) outR[i] = rr;
        this.lastL = l;
        this.lastR = rr;
        r = (r + 1) & (RING_CAPACITY - 1);
      }
      this.readIdx = r;
      this.avail -= n;
    } else {
      // Softly decay to zero instead of emitting a hard step/click on underrun.
      let i = 0;
      for (; i < this.avail; i++) {
        const l = rL[r];
        const rr = rR[r];
        outL[i] = l;
        if (outR) outR[i] = rr;
        this.lastL = l;
        this.lastR = rr;
        r = (r + 1) & (RING_CAPACITY - 1);
      }
      this.readIdx = r;
      this.avail = 0;
      let l = this.lastL;
      let rr = this.lastR;
      for (; i < n; i++) {
        l *= 0.85;
        rr *= 0.85;
        outL[i] = l;
        if (outR) outR[i] = rr;
      }
      this.lastL = l;
      this.lastR = rr;
      this.fadeStep = 0;
    }

    this.requestNeeded();
    return true;
  }
}

registerProcessor("rackkit-output", RackkitOutputProcessor);
