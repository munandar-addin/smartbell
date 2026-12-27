class Pcm24kProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.targetRate = 24000;
    this.chunkSamples = 960; // 40ms @ 24kHz
    this.outBuffer = new Int16Array(this.chunkSamples);
    this.outIndex = 0;
    this.resamplePos = 0;
  }

  process(inputs) {
    const input = inputs[0];
    if (!input || input.length === 0 || input[0].length === 0) {
      return true;
    }

    const channel = input[0];
    const ratio = sampleRate / this.targetRate;

    // Linear interpolation resampler to 24kHz mono 16-bit PCM
    while (this.resamplePos < channel.length) {
      const idx = Math.floor(this.resamplePos);
      const frac = this.resamplePos - idx;
      const s0 = channel[idx];
      const s1 = idx + 1 < channel.length ? channel[idx + 1] : s0;
      const interp = s0 + (s1 - s0) * frac;
      const clamped = Math.max(-1, Math.min(1, interp));
      this.outBuffer[this.outIndex++] = clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff;

      if (this.outIndex >= this.chunkSamples) {
        const copy = new Int16Array(this.outBuffer);
        this.port.postMessage(copy.buffer, [copy.buffer]);
        this.outIndex = 0;
      }

      this.resamplePos += ratio;
    }

    this.resamplePos -= channel.length;
    return true;
  }
}

registerProcessor("pcm-24k-processor", Pcm24kProcessor);
