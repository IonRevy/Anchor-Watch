// A microphone through aw-denoise (RNNoise), on the page's audio thread. One channel at
// 48 kHz; the sound comes out 20 ms late (10 ms gathered into frames, 10 ms the
// suppressor's own). `denoise.wasm` beside this file is crates/aw-denoise/wasm, built
// with `npm run denoise`.
class Denoise extends AudioWorkletProcessor {
  constructor(options) {
    super();
    // The module was compiled by the page; making an instance of it is quick.
    const wasm = new WebAssembly.Instance(options.processorOptions.module, {}).exports;
    this.wasm = wasm;
    this.block = 128;
    this.denoiser = wasm.aw_denoise_new(this.block);
    this.at = wasm.aw_denoise_buffer(this.denoiser);
    this.view = new Float32Array(wasm.memory.buffer, this.at, this.block);
    // The microphone was closed: the page says so, and this goes with it.
    this.closed = false;
    this.port.onmessage = () => {
      this.closed = true;
    };
  }

  process(inputs, outputs) {
    if (this.closed) {
      if (this.denoiser) this.wasm.aw_denoise_free(this.denoiser);
      this.denoiser = 0;
      return false;
    }
    const input = inputs[0][0];
    const output = outputs[0][0];
    // Nothing coming in yet: silence goes out, and the suppressor waits.
    if (!input || !output) return true;
    // The memory grew: the old view is of memory that is gone.
    if (this.view.buffer !== this.wasm.memory.buffer) this.view = new Float32Array(this.wasm.memory.buffer, this.at, this.block);
    const samples = Math.min(input.length, this.block);
    this.view.set(samples === input.length ? input : input.subarray(0, samples));
    this.wasm.aw_denoise_process(this.denoiser, samples);
    output.set(this.view.subarray(0, Math.min(samples, output.length)));
    return true;
  }
}

registerProcessor('aw-denoise', Denoise);
