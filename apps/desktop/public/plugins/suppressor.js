// A plugin's noise suppressor (role voice.noise-suppressor) on the voice microphone, on the
// page's audio thread: any WebAssembly module with the format's suppressor exports
// (Plugins/PLUGIN-FORMAT.md, "The suppressor part"). One channel at 48 kHz, in blocks of
// 128 samples. The module was compiled by the page; its values come with it, in order,
// and later as `{ set: [...] }`. Its `aw.log` lines go to the console.
//
// If it cannot start, the page is told (`{ failed }`) and the processor stops. If it traps
// while running, the sound goes through as it came and the page is told once.
class PluginSuppressor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const { module, values, name } = options.processorOptions;
    this.name = name;
    this.block = 128;
    this.closed = false;
    this.broken = false;
    try {
      let memory = null;
      const log = (ptr, len) => {
        try {
          // No TextDecoder on the audio thread: the bytes as UTF-8, by hand.
          const bytes = new Uint8Array(memory.buffer, ptr, len);
          let text = '';
          for (let i = 0; i < bytes.length; i++) text += String.fromCharCode(bytes[i]);
          console.log(`[${name}] ${decodeURIComponent(escape(text))}`);
        } catch {
          // A line that cannot be read is not worth stopping for.
        }
      };
      const wasm = new WebAssembly.Instance(module, { aw: { log } }).exports;
      memory = wasm.memory;
      if (wasm.aw_api() !== 1) throw new Error(`it is made for version ${wasm.aw_api()} of the plugin format`);
      this.wasm = wasm;
      this.handle = wasm.aw_suppressor_new(this.block);
      if (!this.handle) throw new Error('it could not start');
      this.set(values);
      this.at = wasm.aw_suppressor_buffer(this.handle);
      this.view = new Float32Array(wasm.memory.buffer, this.at, this.block);
      this.port.postMessage({ ready: true });
    } catch (e) {
      this.port.postMessage({ failed: String(e && e.message ? e.message : e) });
      this.closed = true;
    }
    this.port.onmessage = (e) => {
      if (e.data === 'close') this.closed = true;
      else if (e.data && Array.isArray(e.data.set)) this.set(e.data.set);
    };
  }

  set(values) {
    if (!this.handle) return;
    try {
      values.forEach((v, i) => this.wasm.aw_suppressor_set(this.handle, i, v));
    } catch (e) {
      this.fail(e);
    }
  }

  fail(e) {
    if (this.broken) return;
    this.broken = true;
    this.port.postMessage({ failed: `it stopped: ${e && e.message ? e.message : e}` });
  }

  process(inputs, outputs) {
    if (this.closed) {
      if (this.handle) {
        try {
          this.wasm.aw_suppressor_free(this.handle);
        } catch {
          // Gone with the processor anyway.
        }
      }
      this.handle = 0;
      return false;
    }
    const input = inputs[0][0];
    const output = outputs[0][0];
    if (!input || !output) return true;
    if (this.broken) {
      output.set(input.subarray(0, output.length));
      return true;
    }
    try {
      // The memory grew: the old view is of memory that is gone.
      if (this.view.buffer !== this.wasm.memory.buffer) this.view = new Float32Array(this.wasm.memory.buffer, this.at, this.block);
      const samples = Math.min(input.length, this.block);
      this.view.set(samples === input.length ? input : input.subarray(0, samples));
      this.wasm.aw_suppressor_process(this.handle, samples);
      output.set(this.view.subarray(0, Math.min(samples, output.length)));
    } catch (e) {
      this.fail(e);
      output.set(input.subarray(0, output.length));
    }
    return true;
  }
}

registerProcessor('aw-plugin-suppressor', PluginSuppressor);
