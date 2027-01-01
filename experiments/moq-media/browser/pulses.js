// Non-musical PCM fixture: three simultaneous tone digits encode a 12-bit ID.
// The detector is only measurement instrumentation, outside the media stack.
const interval = 0.5;
const duration = 0.075;
const bands = [400, 2200, 4000];
const spacing = 100;

class Source extends AudioWorkletProcessor {
  constructor({ processorOptions }) {
    super();
    this.peer = processorOptions.peer;
    this.seed = this.peer === "A" ? 12345 : 67890;
    this.start = null;
    this.port.onmessage = () => { this.start = currentFrame; };
  }
  process(_, outputs) {
    const out = outputs[0][0];
    if (this.start === null) return true;
    const period = Math.round(sampleRate * interval);
    for (let i = 0; i < out.length; i++) {
      const frame = currentFrame + i - this.start;
      const seq = Math.floor(frame / period);
      const pos = frame % period;
      const id = seq * 2 + (this.peer === "B" ? 1 : 0);
      this.seed = (Math.imul(this.seed, 1664525) + 1013904223) >>> 0;
      out[i] = (this.seed / 4294967296 - 0.5) * 0.045;
      if (pos === 0) this.port.postMessage({ id, frame: currentFrame + i });
      if (pos < duration * sampleRate) {
        const t = pos / sampleRate;
        const envelope = Math.min(1, t / 0.003, (duration - t) / 0.003);
        for (let j = 0; j < bands.length; j++) {
          const f = bands[j] + spacing * ((id >> (j * 4)) & 15);
          out[i] += envelope * 0.27 * Math.sin(2 * Math.PI * f * t);
        }
      }
    }
    return true;
  }
}

class Detect extends AudioWorkletProcessor {
  constructor() {
    super();
    this.last = -Infinity;
    this.samples = [];
    this.window = Math.round(sampleRate * 0.045);
  }
  decode() {
    let id = 0;
    const confidence = [];
    for (let j = 0; j < bands.length; j++) {
      const powers = [];
      for (let digit = 0; digit < 16; digit++) {
        const w = 2 * Math.PI * (bands[j] + spacing * digit) / sampleRate;
        const coeff = 2 * Math.cos(w);
        let a = 0, b = 0;
        for (const sample of this.samples) {
          const next = sample + coeff * a - b;
          b = a;
          a = next;
        }
        powers.push(a * a + b * b - coeff * a * b);
      }
      const best = Math.max(...powers);
      const digit = powers.indexOf(best);
      const second = Math.max(...powers.filter((_, i) => i !== digit));
      confidence.push(best / Math.max(second, 1e-12));
      id |= digit << (j * 4);
    }
    this.port.postMessage({ id, frame: this.last, confidence });
  }
  process(inputs, outputs) {
    const input = inputs[0]?.[0];
    if (!input) return true;
    outputs[0][0].set(input);
    for (let i = 0; i < input.length; i++) {
      const frame = currentFrame + i;
      if (frame - this.last > sampleRate * 0.18 && Math.abs(input[i]) > 0.13) {
        this.last = frame;
        this.samples = [];
      }
      const age = frame - this.last;
      if (Number.isFinite(age) && age >= sampleRate * 0.006 && this.samples.length < this.window) {
        this.samples.push(input[i]);
        if (this.samples.length === this.window) this.decode();
      }
    }
    return true; // caller routes this digital playout to a non-speaker sink
  }
}
registerProcessor("pulse-source", Source);
registerProcessor("pulse-detect", Detect);
