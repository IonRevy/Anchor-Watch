// New audio devices: a microphone or speakers plugged in while the app runs.
//
// Windows says when the list of devices changes. A device that was not in the list
// before is new. With "Auto switch" on for its kind (Settings › Voice and Video › Voice)
// the call's microphone or speakers change to it at once; otherwise the user is asked
// (`DevicePrompt.svelte`, above the call's panel), and no answer in ASK_MS is a no.
// A device that goes while it is the one in use is said, and Windows' own choice is
// taken in its place.
import { app } from './app.svelte';
import { voice } from './rtc';

export type DeviceKind = 'input' | 'output';

export interface DeviceAsk {
  kind: DeviceKind;
  id: string;
  name: string;
  /** When it goes away by itself (a time as `performance.now()` gives it). */
  until: number;
}

/** How long a question about a new device stays. */
export const ASK_MS = 30_000;

const KINDS: Record<string, DeviceKind> = { audioinput: 'input', audiooutput: 'output' };
/** Windows' own "default" and "communications" entries stand for another device in the list. */
const real = (d: MediaDeviceInfo) => !!d.deviceId && d.deviceId !== 'default' && d.deviceId !== 'communications';
const word = (kind: DeviceKind) => (kind === 'input' ? 'input device' : 'output device');

class Devices {
  /** The question on show, if any; a newer device takes the place of an older one of its kind. */
  asks = $state<DeviceAsk[]>([]);
  #known: Map<string, MediaDeviceInfo> | null = null;
  #timers = new Map<DeviceKind, number>();

  constructor() {
    // What goes wrong with the call's microphone or its noise suppression is said.
    voice.onerror = (message) => app.fail(message);
    const media = typeof navigator === 'undefined' ? undefined : navigator.mediaDevices;
    if (!media?.enumerateDevices) return;
    void this.#look();
    media.addEventListener('devicechange', () => void this.#look());
  }

  async #list(): Promise<Map<string, MediaDeviceInfo>> {
    const all = await navigator.mediaDevices.enumerateDevices().catch(() => []);
    return new Map(all.filter((d) => d.kind in KINDS && real(d)).map((d) => [`${d.kind} ${d.deviceId}`, d]));
  }

  async #look() {
    const now = await this.#list();
    const before = this.#known;
    this.#known = now;
    // The first look is what was there when the app started: nothing of it is new.
    if (!before) return;
    for (const [key, d] of now) if (!before.has(key)) this.#found(KINDS[d.kind], d);
    for (const [key, d] of before) if (!now.has(key)) this.#gone(KINDS[d.kind], d);
  }

  #found(kind: DeviceKind, d: MediaDeviceInfo) {
    const name = d.label || (kind === 'input' ? 'A microphone' : 'Speakers');
    const auto = kind === 'input' ? voice.settings.autoInput : voice.settings.autoOutput;
    if (auto) {
      void this.#use(kind, d.deviceId, name);
      return;
    }
    this.#drop(kind);
    this.asks = [...this.asks, { kind, id: d.deviceId, name, until: performance.now() + ASK_MS }];
    this.#timers.set(kind, window.setTimeout(() => this.answer(kind, false), ASK_MS));
  }

  #gone(kind: DeviceKind, d: MediaDeviceInfo) {
    // A question about it has nothing left to ask.
    if (this.asks.some((a) => a.kind === kind && a.id === d.deviceId)) this.#drop(kind);
    const used = kind === 'input' ? voice.settings.input : voice.settings.output;
    if (used !== d.deviceId) return;
    const name = d.label || (kind === 'input' ? 'Your microphone' : 'Your speakers');
    app.fail(`${name} was disconnected. Windows' default ${word(kind)} is used instead.`);
    void voice.updateSettings(kind === 'input' ? { input: null } : { output: null });
  }

  async #use(kind: DeviceKind, id: string, name: string) {
    try {
      await voice.updateSettings(kind === 'input' ? { input: id } : { output: id });
      app.say(`Switched to ${name}.`);
    } catch (e) {
      app.fail(`Could not switch to ${name}: ${e instanceof Error ? e.message : String(e)}`);
    }
  }

  #drop(kind: DeviceKind) {
    clearTimeout(this.#timers.get(kind));
    this.#timers.delete(kind);
    this.asks = this.asks.filter((a) => a.kind !== kind);
  }

  /** The user's answer to the question about a new device of `kind`, or none in time (no). */
  answer(kind: DeviceKind, yes: boolean) {
    const ask = this.asks.find((a) => a.kind === kind);
    this.#drop(kind);
    if (ask && yes) void this.#use(kind, ask.id, ask.name);
  }
}

export const devices = new Devices();
