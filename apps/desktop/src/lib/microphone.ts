// A microphone opened by the page: the call's, the one tested in Settings, and the one a
// voice message is recorded from. The web view cancels the echo and evens the level (its
// own WebRTC audio processing, which hears what the app plays); the noise is taken out
// here on the audio thread, in place of the web view's suppressor: by aw-denoise (RNNoise,
// the nnnoiseless port), or by a plugin's part whose role is voice.noise-suppressor, when
// one is chosen in Settings › Voice and Video › Voice.
import { invoke } from '@tauri-apps/api/core';
import { plugins } from './plugins.svelte';

/** The rate the suppressor works at: every audio context a microphone goes into has it. */
export const MIC_RATE = 48_000;

/** Something that takes the noise out of a microphone: the sound goes through `node` (one channel). */
export interface Suppression {
  node: AudioNode;
  /** Called if it stops working after it started, with why. Set by whoever uses it. */
  onstop: ((why: string) => void) | null;
  close(): void;
}

export type Suppressor = (ctx: AudioContext) => Promise<Suppression>;

let compiled: Promise<WebAssembly.Module> | null = null;
const loaded = new WeakSet<AudioContext>();

/** The built-in suppressor. */
const rnnoise: Suppressor = async (ctx) => {
  if (ctx.sampleRate !== MIC_RATE) throw new Error(`it works at 48 kHz, not ${ctx.sampleRate} Hz`);
  compiled ??= fetch('/denoise/denoise.wasm')
    .then((r) => (r.ok ? r.arrayBuffer() : Promise.reject(new Error(`denoise.wasm: ${r.status}`))))
    .then((bytes) => WebAssembly.compile(bytes));
  const module = await compiled.catch((e) => {
    compiled = null;
    throw e;
  });
  if (!loaded.has(ctx)) {
    await ctx.audioWorklet.addModule('/denoise/worklet.js');
    loaded.add(ctx);
  }
  const node = new AudioWorkletNode(ctx, 'aw-denoise', {
    numberOfInputs: 1,
    numberOfOutputs: 1,
    outputChannelCount: [1],
    channelCount: 1,
    channelCountMode: 'explicit',
    processorOptions: { module },
  });
  // A processor that could not be made (the module did not arrive, say) passes nothing on.
  await new Promise<void>((ok, fail) => {
    const wait = setTimeout(ok, 300);
    node.onprocessorerror = () => {
      clearTimeout(wait);
      fail(new Error('its processor could not start'));
    };
  });
  const made: Suppression = {
    node,
    onstop: null,
    close() {
      // The processor lets go of its memory and ends.
      node.port.postMessage('close');
      node.disconnect();
    },
  };
  node.onprocessorerror = () => made.onstop?.('its processor stopped');
  return made;
};

/** A plugin's suppressor as the microphone runs it: its part, a version that changes with its files, its values in order, and its name. */
export interface SuppressorChoice {
  part: string;
  version: string;
  values: number[];
  name: string;
}

/** What the voice settings choose, if it is a plugin's part that is on and can work here; null: the built-in. */
export function suppressorChoice(s: { suppressor: string | null; suppressorValues: Record<string, Record<string, number>> }): SuppressorChoice | null {
  if (!s.suppressor) return null;
  const found = plugins.forRole('voice.noise-suppressor').find((x) => `${x.plugin.id}/${x.part.id}` === s.suppressor);
  if (!found) return null;
  const kept = s.suppressorValues[s.suppressor] ?? {};
  return {
    part: s.suppressor,
    version: found.plugin.fingerprint,
    values: found.part.settings.map((st) => kept[st.key] ?? found.part.values[st.key] ?? st.default),
    name: found.part.name,
  };
}

const modules = new Map<string, Promise<WebAssembly.Module>>();
const pluginLoaded = new WeakSet<AudioContext>();
/** The plugin suppressors running now, so their values can change without the microphone being opened again. */
const live = new Set<{ part: string; node: AudioWorkletNode }>();

/** A plugin's suppressor: its module from the app, compiled once for each version, run by the generic worklet. */
function pluginSuppressor(choice: SuppressorChoice): Suppressor {
  return async (ctx) => {
    if (ctx.sampleRate !== MIC_RATE) throw new Error(`it works at 48 kHz, not ${ctx.sampleRate} Hz`);
    const key = `${choice.part}@${choice.version}`;
    if (!modules.has(key)) modules.set(key, invoke<ArrayBuffer>('plugin_module', { part: choice.part }).then((bytes) => WebAssembly.compile(bytes)));
    const module = await modules.get(key)!.catch((e) => {
      modules.delete(key);
      throw e;
    });
    if (!pluginLoaded.has(ctx)) {
      await ctx.audioWorklet.addModule('/plugins/suppressor.js');
      pluginLoaded.add(ctx);
    }
    const node = new AudioWorkletNode(ctx, 'aw-plugin-suppressor', {
      numberOfInputs: 1,
      numberOfOutputs: 1,
      outputChannelCount: [1],
      channelCount: 1,
      channelCountMode: 'explicit',
      processorOptions: { module, values: choice.values, name: choice.name },
    });
    // A plugin's suppressor may take a moment to start (a model to read): it says when it has.
    await new Promise<void>((ok, fail) => {
      const wait = setTimeout(() => fail(new Error('it did not start within 5 seconds')), 5000);
      node.port.onmessage = (e) => {
        if (e.data?.ready) (clearTimeout(wait), ok());
        else if (e.data?.failed) (clearTimeout(wait), fail(new Error(e.data.failed)));
      };
      node.onprocessorerror = () => (clearTimeout(wait), fail(new Error('its processor could not start')));
    });
    const entry = { part: choice.part, node };
    live.add(entry);
    node.port.onmessage = (e) => {
      if (e.data?.failed) made.onstop?.(String(e.data.failed));
    };
    node.onprocessorerror = () => made.onstop?.('its processor stopped');
    const made: Suppression = {
      node,
      onstop: null,
      close() {
        live.delete(entry);
        node.port.postMessage('close');
        node.disconnect();
      },
    };
    return made;
  };
}

/** New values for a plugin's suppressor, in order: every microphone running it takes them at once. */
export function retuneSuppressor(part: string, values: number[]) {
  for (const l of live) if (l.part === part) l.node.port.postMessage({ set: values });
}

export interface Microphone {
  /** The microphone as Windows gives it; its tracks are stopped by close. */
  stream: MediaStream;
  /** What to connect on from: the microphone, with its noise taken out if asked. */
  out: AudioNode;
  /** Why noise suppression is not on though it was asked for, or null. */
  problem: string | null;
  /** Called with what went wrong after it opened: the microphone was unplugged or stopped,
   *  or its noise suppression stopped (the voice then goes through as it comes). Set by
   *  whoever opened it. */
  onproblem: ((message: string) => void) | null;
  close(): void;
}

export interface MicrophoneWish {
  /** The device's id; null: Windows' own choice. */
  device: string | null;
  noiseSuppression: boolean;
  /** A plugin's suppressor in the built-in one's place; null: the built-in. */
  suppressor: SuppressorChoice | null;
  echoCancellation: boolean;
}

/** Opens a microphone into `ctx` (made with `sampleRate: MIC_RATE`). */
export async function openMicrophone(ctx: AudioContext, want: MicrophoneWish): Promise<Microphone> {
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: {
      deviceId: want.device ? { exact: want.device } : undefined,
      echoCancellation: want.echoCancellation,
      // The web view's own suppressor is never used.
      noiseSuppression: false,
      autoGainControl: true,
    },
  });
  const src = ctx.createMediaStreamSource(stream);
  let out: AudioNode = src;
  let suppression: Suppression | null = null;
  let problem: string | null = null;
  if (want.noiseSuppression) {
    const why = (e: unknown) => (e instanceof Error ? e.message : String(e));
    try {
      suppression = await (want.suppressor ? pluginSuppressor(want.suppressor) : rnnoise)(ctx);
    } catch (e) {
      if (!want.suppressor) {
        // The microphone still works; whoever opened it says why its noise stays.
        problem = `Noise suppression could not start: ${why(e)}.`;
      } else {
        // The plugin's could not start: the built-in one takes its place.
        problem = `${want.suppressor.name} could not start (${why(e)}), so the built-in noise suppression is on instead.`;
        suppression = await rnnoise(ctx).catch((e2) => {
          problem = `Noise suppression could not start: ${why(e2)}.`;
          return null;
        });
      }
    }
  }
  let closed = false;
  if (suppression) {
    // Through a node of its own, so the microphone can be taken straight to it if the
    // suppressor stops: a stopped processor passes nothing on.
    const through = ctx.createGain();
    src.connect(suppression.node).connect(through);
    out = through;
    const name = want.suppressor?.name ?? 'Noise suppression';
    const stopped = suppression;
    stopped.onstop = (why) => {
      if (closed || suppression !== stopped) return;
      suppression = null;
      src.disconnect();
      stopped.close();
      src.connect(through);
      mic.onproblem?.(`${name} stopped working (${why}). Your voice goes through without noise suppression until the microphone is opened again.`);
    };
  }
  const mic: Microphone = {
    stream,
    out,
    problem,
    onproblem: null,
    close() {
      closed = true;
      stream.getTracks().forEach((t) => t.stop());
      src.disconnect();
      suppression?.close();
    },
  };
  // Unplugged, or taken away by Windows: the track ends by itself.
  for (const track of stream.getAudioTracks()) {
    track.addEventListener('ended', () => !closed && mic.onproblem?.(`${track.label || 'The microphone'} stopped or was disconnected.`));
  }
  return mic;
}
