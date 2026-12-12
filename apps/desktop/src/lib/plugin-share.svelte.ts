// Plugins' shares as they run: a share part's module (WebAssembly, `plugin_module`) runs
// here, on the page, for as long as something uses the share:
// - **the host** (the sharer): its program's sound is the call's shared audio track, and
//   the module turns the lines of the program's link (`plugin_link_open`) into packets for
//   the call and state for the widget. A Studio layer of its widget runs it too, with no
//   call;
// - **a listener**: someone in the call shares with a part this PC has (`voice.onplugins`);
//   the module turns the sharer's packets into the widget's state, and presses into
//   packets for the sharer.
//
// The app carries the packets on each voice connection's plugin channel, checks their size,
// their rate and the grant they need, and never reads them. Nothing here knows a plugin.
// The module's interface is in `Plugins/PLUGIN-FORMAT.md` (`aw_share_*`, `aw_widget_*`).
//
// Presses cannot be spammed, on either side. A listener's own app lets through a few
// presses at once and then two a second, and sends nothing while the sharer has restricted
// or paused them. The sharer's app does the same count again on what arrives (a changed
// app may not hold back), pauses for a minute anyone who keeps pressing past it, and drops
// everything from people on the plugin's restriction list (its window, at the bottom).
import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { plugins, type InstalledPlugin, type PluginPart } from './plugins.svelte';
import { voice } from './rtc';
import { merge, type Scope, type WidgetBundle } from './widget/layout';

/** One message on the plugin channel: a share's packet, the sharer's grants for whoever
 *  gets it, or a listener's session asking the sharer for everything it needs (it may have
 *  started after the sharer's first packets went by). */
const PACKET = 1;
const GRANTS = 2;
const HELLO = 3;
/** A listener's presses, on both sides: this many at once, then this many a second. */
const PRESS_BURST = 5;
const PRESS_PER_SECOND = 2;
/** On the sharer's PC: someone whose presses were turned away this many times within the
 *  window is paused (nothing of theirs is taken) for this long. */
const SPAM_STRIKES = 15;
const SPAM_WINDOW_MS = 10_000;
const PAUSE_MS = 60_000;
/** On a listener's PC: the sharer's packets taken a second, at most (positions, songs). */
const HOST_PER_SECOND = 60;
/** How long a widget says why a press did not go. */
const NOTE_MS = 3000;

const GRANTS_KEY = 'aw.grants';
const WIDGETS_KEY = 'aw.widgets';
/** The widgets the user made smaller (tabs), by widget part; the app's own by their names. */
const SMALL_KEY = 'aw.widgetsSmall';
const RESTRICTED_KEY = 'aw.restricted';

/** A few at once, then a steady rate: `take` says whether one more may go now. */
class Bucket {
  private tokens: number;
  private last = Date.now();
  constructor(
    private burst: number,
    private perSecond: number,
  ) {
    this.tokens = burst;
  }
  take(): boolean {
    const now = Date.now();
    this.tokens = Math.min(this.burst, this.tokens + ((now - this.last) / 1000) * this.perSecond);
    this.last = now;
    if (this.tokens < 1) return false;
    this.tokens -= 1;
    return true;
  }
}

/** What the sharer tells a listener they may do: the grants, or nothing at all while they
 *  are restricted, or paused (for how many more milliseconds). */
interface Access {
  grants: Record<string, boolean>;
  restricted: boolean;
  paused: number;
}

type Output = { to: number; name: string; data: Uint8Array };

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** A share part's module, loaded and started. */
class ShareModule {
  private memory: WebAssembly.Memory;
  private x: Record<string, (...a: number[]) => number>;

  constructor(instance: WebAssembly.Instance) {
    this.x = instance.exports as unknown as Record<string, (...a: number[]) => number>;
    this.memory = instance.exports.memory as WebAssembly.Memory;
    if (this.x.aw_api?.() !== 1) throw new Error('The plugin is made for another version of the share interface.');
  }

  static async load(part: string): Promise<ShareModule> {
    const bytes = await invoke<ArrayBuffer | number[]>('plugin_module', { part });
    const buf = bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes).buffer;
    const { instance } = await WebAssembly.instantiate(buf, {});
    return new ShareModule(instance);
  }

  /** Calls `fn`, with `input` in the module's buffer first; its outputs. */
  call(fn: string, input: Uint8Array | null, ...args: number[]): Output[] {
    if (input) {
      const at = this.x.aw_share_buffer(input.length);
      new Uint8Array(this.memory.buffer, at, input.length).set(input);
    }
    const n = this.x[fn](...args);
    const outs: Output[] = [];
    for (let i = 0; i < n; i++) {
      const at = this.x.aw_share_output(i);
      const len = this.x.aw_share_output_len(i);
      if (!at || len < 9) continue;
      const b = new Uint8Array(this.memory.buffer, at, len).slice();
      const dv = new DataView(b.buffer);
      const nl = dv.getUint32(1, true);
      const dl = dv.getUint32(5 + nl, true);
      outs.push({ to: b[0], name: decoder.decode(b.subarray(5, 5 + nl)), data: b.subarray(9 + nl, 9 + nl + dl) });
    }
    return outs;
  }
}

function frame(kind: number, part: string, name: string | null, data: Uint8Array): Uint8Array {
  const p = encoder.encode(part);
  const n = name === null ? null : encoder.encode(name);
  const out = new Uint8Array(1 + 2 + p.length + (n ? 2 + n.length : 0) + data.length);
  const dv = new DataView(out.buffer);
  out[0] = kind;
  dv.setUint16(1, p.length, true);
  out.set(p, 3);
  let at = 3 + p.length;
  if (n) {
    dv.setUint16(at, n.length, true);
    out.set(n, at + 2);
    at += 2 + n.length;
  }
  out.set(data, at);
  return out;
}

function unframe(b: Uint8Array): { kind: number; part: string; name: string | null; data: Uint8Array } | null {
  if (b.length < 3) return null;
  const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
  const pl = dv.getUint16(1, true);
  if (3 + pl > b.length) return null;
  const part = decoder.decode(b.subarray(3, 3 + pl));
  let at = 3 + pl;
  if (b[0] !== PACKET) return { kind: b[0], part, name: null, data: b.subarray(at) };
  if (at + 2 > b.length) return null;
  const nl = dv.getUint16(at, true);
  if (at + 2 + nl > b.length) return null;
  const name = decoder.decode(b.subarray(at + 2, at + 2 + nl));
  at += 2 + nl;
  return { kind: PACKET, part, name, data: b.subarray(at) };
}

function readJson<T>(key: string, fallback: T): T {
  try {
    const v = JSON.parse(localStorage.getItem(key) ?? 'null');
    return v && typeof v === 'object' ? (v as T) : fallback;
  } catch {
    return fallback;
  }
}

function writeJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Not kept: it holds until the app closes.
  }
}

/** A part by its full id, if its plugin is on and the part can work here. */
function usable(full: string): { plugin: InstalledPlugin; part: PluginPart } | null {
  const found = plugins.part(full);
  return found && found.plugin.on && found.part.runs && !found.part.unavailable ? found : null;
}

/** The widget part (full id) a share part fills, if any. */
export function widgetOf(share: string): string | null {
  const found = plugins.part(share);
  const w = found?.part.share?.widget;
  return found && w ? `${found.plugin.id}/${w}` : null;
}

/** The share parts that fill widget part `widget` (full id). */
function sharesOf(widget: string): string[] {
  const [id, w] = widget.split('/');
  const plugin = plugins.installed.find((p) => p.id === id);
  return plugin ? plugin.parts.filter((p) => p.share?.widget === w).map((p) => `${id}/${p.id}`) : [];
}

export type Use = 'call' | 'studio';

/** One share running here. */
export class Session {
  /** The share part, `<plugin>/<part>`. */
  readonly part: string;
  /** The widget part it fills, if any. */
  readonly widget: string | null;
  /** On the sharer's PC; else a listener's, and `sharer` is who shares. */
  readonly host: boolean;
  readonly sharer: string | null;
  /** What uses it (the host's): the call, the Studio. A listener's is the call's. */
  uses = $state<Set<Use>>(new Set());
  /** The widget's state, as the module patched it. */
  state = $state<Record<string, unknown>>({});
  /** Pictures the module sent, by name, as object URLs. */
  resources = $state<Record<string, string>>({});
  /** On a listener's PC: what the sharer lets this PC do, and whether the sharer has
   *  restricted this PC, or paused it until then (ms since 1970). */
  grants = $state<Record<string, boolean>>({});
  restricted = $state(false);
  pausedUntil = $state(0);
  /** What went wrong (the program is not running, the module would not load). */
  problem = $state<string | null>(null);
  /** Why the last press did not go, for a moment ("Too many presses"). */
  note = $state<string | null>(null);
  private noteTimer: ReturnType<typeof setTimeout> | null = null;
  /** When each field of the state was last patched (ms since 1970). */
  stamps = $state<Record<string, number>>({});
  /** Changes whenever the state does: for the Studio's painter. */
  version = $state(0);
  module: ShareModule | null = null;
  link: number | null = null;
  /** On the host's PC: each listener's presses, the times theirs were turned away, and
   *  until when each is paused. */
  private presses = new Map<string, Bucket>();
  private strikes = new Map<string, number[]>();
  private paused = new Map<string, number>();
  /** On a listener's PC: its own presses, and the sharer's packets this second. */
  private ownPresses = new Bucket(PRESS_BURST, PRESS_PER_SECOND);
  private hostRate = { second: 0, n: 0 };
  stopped = false;

  constructor(part: string, host: boolean, sharer: string | null) {
    this.part = part;
    this.host = host;
    this.sharer = sharer;
    this.widget = widgetOf(part);
  }

  get packets() {
    return plugins.part(this.part)?.part.share?.packets ?? [];
  }

  async start() {
    try {
      this.module = await ShareModule.load(this.part);
      if (this.stopped) return;
      // The link first: the module's first words (its hello) go to the program.
      if (this.host && plugins.part(this.part)?.part.share?.link) await this.openLink();
      if (this.stopped) return;
      this.apply(this.module.call('aw_share_start', null, this.host ? 1 : 0));
      // A listener asks for the song and the rest: the sharer's first packets may have gone
      // by before this session was there to take them.
      if (!this.host && this.sharer) voice.sendPlugin(this.sharer, frame(HELLO, this.part, null, new Uint8Array()));
    } catch (e) {
      this.problem = e instanceof Error ? e.message : String(e);
    }
  }

  private async openLink() {
    const lines = new Channel<string>();
    lines.onmessage = (line) => {
      if (this.stopped || !this.module) return;
      if (!line) {
        this.link = null;
        this.problem = 'The program closed its link.';
        return;
      }
      this.apply(this.module.call('aw_share_from_link', encoder.encode(line), encoder.encode(line).length));
    };
    try {
      this.link = await invoke<number>('plugin_link_open', { part: this.part, out: lines });
      this.problem = null;
    } catch (e) {
      this.problem = String(e);
    }
    if (this.stopped && this.link !== null) void invoke('plugin_link_close', { link: this.link });
  }

  stop() {
    this.stopped = true;
    if (this.link !== null) void invoke('plugin_link_close', { link: this.link }).catch(() => {});
    this.link = null;
    for (const url of Object.values(this.resources)) URL.revokeObjectURL(url);
    this.module = null;
  }

  /** What a module call gave: packets, link lines, state, pictures. `only`: the one person packets go to. */
  apply(outs: Output[], only: string | null = null): Output[] {
    const draws: Output[] = [];
    let changed = false;
    for (const o of outs) {
      if (o.to === 0) this.send(o.name, o.data, only);
      else if (o.to === 1 && this.host && this.link !== null) {
        const line = decoder.decode(o.data).replace(/\n$/, '');
        void invoke('plugin_link_write', { link: this.link, line }).catch((e) => (this.problem = String(e)));
      } else if (o.to === 2) {
        try {
          const patch: unknown = JSON.parse(decoder.decode(o.data));
          this.state = merge(this.state, patch);
          if (patch && typeof patch === 'object' && !Array.isArray(patch)) {
            const at = Date.now();
            this.stamps = { ...this.stamps, ...Object.fromEntries(Object.keys(patch).map((k) => [k, at])) };
          }
          changed = true;
        } catch {
          console.warn('plugin share: a state patch that is not JSON');
        }
      } else if (o.to === 3) {
        const jpeg = o.data[0] === 0xff && o.data[1] === 0xd8;
        const png = o.data[0] === 0x89 && o.data[1] === 0x50;
        if (!jpeg && !png) continue;
        const old = this.resources[o.name];
        if (old) URL.revokeObjectURL(old);
        this.resources = { ...this.resources, [o.name]: URL.createObjectURL(new Blob([o.data as Uint8Array<ArrayBuffer>], { type: jpeg ? 'image/jpeg' : 'image/png' })) };
        changed = true;
      } else if (o.to === 4) draws.push(o);
    }
    if (changed) this.version++;
    return draws;
  }

  /** A packet the module made: from the host to the call (or one person), from a listener to the sharer. */
  private send(name: string, data: Uint8Array, only: string | null) {
    const spec = this.packets.find((p) => p.name === name);
    if (!spec || spec.from !== (this.host ? 'host' : 'listener') || data.length > spec.size) {
      console.warn(`plugin share: ${this.part} made a packet ${name} it did not declare, or too large`);
      return;
    }
    if (this.host && !this.uses.has('call')) return;
    voice.sendPlugin(this.host ? only : this.sharer, frame(PACKET, this.part, name, data));
  }

  /** A packet from someone in the call, checked before the module sees it. */
  receive(from: string, name: string, data: Uint8Array, by: string) {
    if (!this.module) return;
    const spec = this.packets.find((p) => p.name === name);
    if (!spec || data.length > spec.size) return;
    if (this.host) {
      // Shared only into the Studio: nobody in a call has a say in it.
      if (!this.uses.has('call')) return;
      if (spec.from !== 'listener') return;
      if (shares.isRestricted(this.part, from) || this.pausedFor(from) > 0) return;
      if (spec.needs && !shares.granted(this.part, from).includes(spec.needs)) return;
      let bucket = this.presses.get(from);
      if (!bucket) this.presses.set(from, (bucket = new Bucket(PRESS_BURST, PRESS_PER_SECOND)));
      if (!bucket.take()) return this.strike(from);
    } else {
      if (spec.from !== 'host' || from !== this.sharer) return;
      const second = Math.floor(Date.now() / 1000);
      this.hostRate = this.hostRate.second === second ? { second, n: this.hostRate.n + 1 } : { second, n: 1 };
      if (this.hostRate.n > HOST_PER_SECOND) return;
    }
    const n = encoder.encode(name);
    const b = encoder.encode(by);
    const input = new Uint8Array(n.length + data.length + b.length);
    input.set(n);
    input.set(data, n.length);
    input.set(b, n.length + data.length);
    this.apply(this.module.call('aw_share_packet', input, n.length, data.length, b.length, this.host ? 0 : 1));
  }

  /** On the host's PC: how many more milliseconds `peer` is paused for (0: not paused). */
  pausedFor(peer: string): number {
    const until = this.paused.get(peer) ?? 0;
    return Math.max(0, until - Date.now());
  }

  /** On the host's PC: a press of `peer`'s turned away. Too many, and they are paused. */
  private strike(peer: string) {
    const now = Date.now();
    const recent = (this.strikes.get(peer) ?? []).filter((t) => t > now - SPAM_WINDOW_MS);
    recent.push(now);
    this.strikes.set(peer, recent);
    if (recent.length < SPAM_STRIKES) return;
    this.strikes.delete(peer);
    this.paused.set(peer, now + PAUSE_MS);
    this.tell(peer);
    // They are told again when the pause is over, so their buttons come back.
    setTimeout(() => !this.stopped && this.tell(peer), PAUSE_MS + 100);
  }

  /** On the host's PC: tells `peer` what they may do now. */
  tell(peer: string) {
    if (!this.host || !this.uses.has('call')) return;
    voice.sendPlugin(peer, frame(GRANTS, this.part, null, encoder.encode(JSON.stringify(shares.access(this.part, peer, this.pausedFor(peer))))));
  }

  /** Someone's channel opened: on the host's PC, everything they need, to them alone. */
  joined(peer: string) {
    if (!this.host || !this.module || !this.uses.has('call')) return;
    this.apply(this.module.call('aw_share_joined', null), peer);
    this.tell(peer);
  }

  /** Shows why a press did not go, for a moment. */
  private say(note: string) {
    this.note = note;
    if (this.noteTimer) clearTimeout(this.noteTimer);
    this.noteTimer = setTimeout(() => (this.note = null), NOTE_MS);
  }

  /** A press in this PC's widget. On a listener's PC it is held back here first: nothing
   *  while the sharer has restricted or paused this PC, and no more than the sharer takes. */
  action(action: string, value: unknown) {
    if (!this.module) return;
    if (!this.host) {
      if (this.restricted) return this.say('The person sharing has restricted you from these controls.');
      if (this.pausedUntil > Date.now()) return this.say('Paused for too many presses. Try again in a minute.');
      if (!this.ownPresses.take()) return this.say('Too many presses. Wait a moment.');
    }
    const json = encoder.encode(JSON.stringify(value === undefined ? { action } : { action, value }));
    this.apply(this.module.call('aw_widget_action', json, json.length));
  }

  /** On a listener's PC: what the sharer said this PC may do. */
  told(access: Partial<Access>) {
    this.grants = access.grants && typeof access.grants === 'object' ? access.grants : {};
    this.restricted = access.restricted === true;
    const paused = typeof access.paused === 'number' && access.paused > 0 ? Math.min(access.paused, PAUSE_MS) : 0;
    this.pausedUntil = paused ? Date.now() + paused : 0;
  }

  /** A custom element drawn by the module: its draw list. */
  draw(element: string, w: number, h: number): unknown[] {
    if (!this.module) return [];
    const e = encoder.encode(element);
    const out = this.apply(this.module.call('aw_widget_draw', e, e.length, Math.round(w), Math.round(h)));
    try {
      const list = out.length ? JSON.parse(decoder.decode(out[0].data)) : [];
      return Array.isArray(list) ? list : [];
    } catch {
      return [];
    }
  }

  /** What the widget's bindings read for grants: everything on the host's PC; nothing on
   *  a listener's while it is restricted or paused, so its buttons are off. */
  get widgetGrants(): Record<string, boolean> {
    if (!this.host) return this.restricted || this.pausedUntil > Date.now() ? {} : this.grants;
    const all: Record<string, boolean> = {};
    for (const g of plugins.part(this.part)?.part.share?.grants ?? []) all[g.id] = true;
    return all;
  }
}

class Shares {
  sessions = $state<Session[]>([]);
  private bundles = new Map<string, Promise<WidgetBundle>>();
  /** What the host has let each person do, by share part and person. */
  private grantsKept = $state<Record<string, Record<string, string[]>>>(readJson(GRANTS_KEY, {}));
  /** Each widget part's own settings (its switches), as this user set them. */
  widgetValues = $state<Record<string, Record<string, number>>>(readJson(WIDGETS_KEY, {}));
  /** The widgets made smaller: each is a tab at the top of the call's widgets. */
  private smallKept = $state<Record<string, boolean>>(readJson(SMALL_KEY, {}));
  /** People restricted from each plugin's widget controls, by plugin id (this PC's list). */
  private restrictedKept = $state<Record<string, string[]>>(readJson(RESTRICTED_KEY, {}));
  /** The order the user dragged the call's widgets into, by box (`slotOf`). Not kept: it
   *  lasts while the widgets do. */
  private order = $state<string[]>([]);
  /** How tall the widgets over the chat and the call are now: the chat makes room for them. */
  layerHeight = $state(0);
  /** A person's name, for "Ana skipped": set by the app. */
  nameOf: (id: string) => string = (id) => id;
  /** When each person last asked for a share's details, by person and part. */
  private hellos = new Map<string, number>();

  constructor() {
    voice.onplugin = (from, bytes) => this.fromCall(from, bytes);
    voice.onpeer = (peer) => {
      for (const s of this.sessions) if (s.host) s.joined(peer);
    };
    voice.onplugins = (m) => this.listen(m);
  }

  private find(part: string, host: boolean, sharer: string | null = null) {
    return this.sessions.find((s) => s.part === part && s.host === host && s.sharer === sharer);
  }

  /** Starts (or adds a use to) the host's session of share part `part`. */
  use(part: string, use: Use): Session | null {
    if (!isTauri() || !usable(part)) return null;
    let s = this.find(part, true);
    if (!s) {
      s = new Session(part, true, null);
      this.sessions = [...this.sessions, s];
      void s.start();
    }
    s.uses = new Set([...s.uses, use]);
    // Joining the call with the module already running: everyone gets what they need.
    if (use === 'call') for (const peer of voice.pluginPeers()) s.joined(peer);
    return s;
  }

  /** Takes a use away; a session nothing uses stops. */
  release(part: string, use: Use) {
    const s = this.find(part, true);
    if (!s) return;
    const uses = new Set(s.uses);
    uses.delete(use);
    s.uses = uses;
    if (!uses.size) this.end(s);
  }

  private end(s: Session) {
    s.stop();
    this.sessions = this.sessions.filter((x) => x !== s);
    // Its box's place goes with it: shared again, it comes back as a new one.
    const slot = this.slotOf(s);
    if (this.order.includes(slot)) this.order = this.order.filter((k) => k !== slot);
  }

  /** Who shares with which part in the call: a listener's session for each part this PC has. */
  /** Who in the call shares with a part that cannot be used here, and the part. */
  lacking = $state<Record<string, string>>({});

  private listen(m: Map<string, string>) {
    for (const s of this.sessions.filter((s) => !s.host)) {
      if (m.get(s.sharer!) !== s.part) this.end(s);
    }
    // What is shared with a part this PC cannot use: the notice of a plugin it lacks reads it.
    const lacking: Record<string, string> = {};
    for (const [peer, part] of m) if (!usable(part)) lacking[peer] = part;
    if (JSON.stringify(lacking) !== JSON.stringify(this.lacking)) this.lacking = lacking;
    for (const [peer, part] of m) {
      if (this.find(part, false, peer) || !usable(part)) continue;
      const s = new Session(part, false, peer);
      s.uses = new Set(['call']);
      this.sessions = [...this.sessions, s];
      void s.start();
    }
  }

  /** A message on someone's plugin channel. */
  private fromCall(from: string, bytes: Uint8Array) {
    const m = unframe(bytes);
    if (!m) return;
    if (m.kind === PACKET && m.name) {
      // To our share (from a listener), or from the sharer of the share we listen to.
      for (const s of this.sessions) {
        if (s.part === m.part && (s.host || s.sharer === from)) s.receive(from, m.name, m.data, this.nameOf(from));
      }
    } else if (m.kind === HELLO) {
      // At most a few times a minute per person, so asking cannot flood the sharer.
      // Only for a part shared here is anything kept: the part's name is the sender's
      // word, and made-up ones must not pile up.
      const session = this.find(m.part, true);
      if (!session) return;
      const key = `${from} ${m.part}`;
      const now = Date.now();
      if ((this.hellos.get(key) ?? 0) > now - 10_000) return;
      this.hellos.set(key, now);
      session.joined(from);
    } else if (m.kind === GRANTS) {
      const s = this.find(m.part, false, from);
      if (!s) return;
      try {
        const a = JSON.parse(decoder.decode(m.data));
        s.told(a && typeof a === 'object' ? a : {});
      } catch {
        s.told({});
      }
    }
  }

  /** The grants the host gave `peer` for share part `part`. */
  granted(part: string, peer: string): string[] {
    return this.grantsKept[part]?.[peer] ?? [];
  }

  /** What `peer` may do with share part `part`, as the sharer tells them. */
  access(part: string, peer: string, paused: number): Access {
    if (this.isRestricted(part, peer)) return { grants: {}, restricted: true, paused: 0 };
    const grants: Record<string, boolean> = {};
    for (const g of this.granted(part, peer)) grants[g] = true;
    return { grants, restricted: false, paused };
  }

  /** The host lets `peer` do `grant` with share part `part`, or stops letting them. */
  setGrant(part: string, peer: string, grant: string, on: boolean) {
    const now = new Set(this.granted(part, peer));
    if (on) now.add(grant);
    else now.delete(grant);
    this.grantsKept = { ...this.grantsKept, [part]: { ...(this.grantsKept[part] ?? {}), [peer]: [...now] } };
    writeJson(GRANTS_KEY, this.grantsKept);
    this.find(part, true)?.tell(peer);
  }

  // ---- The restriction list: people kept from a plugin's widget controls, by plugin.

  /** Everyone restricted from plugin `plugin`'s controls (its id). */
  restrictedFrom(plugin: string): string[] {
    return this.restrictedKept[plugin] ?? [];
  }

  /** Whether `peer` is restricted from share part `part`'s controls (`<plugin>/<part>`). */
  isRestricted(part: string, peer: string): boolean {
    return this.restrictedFrom(part.split('/')[0]).includes(peer);
  }

  /** Restricts `peer` from plugin `plugin`'s controls, or lifts it; they are told at once. */
  setRestricted(plugin: string, peer: string, on: boolean) {
    const now = new Set(this.restrictedFrom(plugin));
    if (on) now.add(peer);
    else now.delete(peer);
    this.restrictedKept = { ...this.restrictedKept, [plugin]: [...now] };
    writeJson(RESTRICTED_KEY, this.restrictedKept);
    for (const s of this.sessions) if (s.host && s.part.split('/')[0] === plugin) s.tell(peer);
  }

  /** A plugin was deleted: its restriction list and grants go with it. */
  forget(plugin: string) {
    const { [plugin]: _, ...rest } = this.restrictedKept;
    this.restrictedKept = rest;
    writeJson(RESTRICTED_KEY, rest);
    this.grantsKept = Object.fromEntries(Object.entries(this.grantsKept).filter(([part]) => part.split('/')[0] !== plugin));
    writeJson(GRANTS_KEY, this.grantsKept);
  }

  // ---- Where the widgets sit: the user's own first, then the others as they came, until
  // the user drags them into another order.

  /** A widget's box among the call's widgets: its share part and whose share it is. */
  slotOf(s: Session): string {
    return `${s.part} ${s.sharer ?? ''}`;
  }

  /** Moves the box `key` just before or after the box `target`, among `shown` (the boxes
   *  shown now, in order). Says whether anything moved. */
  move(key: string, target: string, after: boolean, shown: string[]): boolean {
    const list = shown.filter((k) => k !== key);
    const at = list.indexOf(target);
    if (at < 0) return false;
    list.splice(after ? at + 1 : at, 0, key);
    if (list.every((k, i) => k === shown[i])) return false;
    this.order = list;
    return true;
  }

  /** What a widget's layout reads over the chat and the call. */
  chatScope(s: Session): Scope {
    return { state: s.state, settings: s.widget ? this.settingsOf(s.widget) : {}, grants: s.widgetGrants, place: 'chat', told: s.stamps };
  }

  /** Whether the user made widget `widget` smaller: a widget part (`<plugin>/<part>`), or
   *  one of the app's own by its name. Making a widget smaller is the app's, the same for
   *  every widget: no layout has a say in it. */
  isSmall(widget: string): boolean {
    return !!this.smallKept[widget];
  }

  /** Makes a widget smaller, or whole again. */
  fold(widget: string) {
    const { [widget]: was, ...rest } = this.smallKept;
    this.smallKept = was ? rest : { ...rest, [widget]: true };
    writeJson(SMALL_KEY, this.smallKept);
  }

  private bundleKey(widget: string): string {
    return `${widget} ${plugins.part(widget)?.plugin.fingerprint ?? ''}`;
  }

  /** A widget part's layout, glyphs and pictures (once per version of its plugin). */
  bundle(widget: string): Promise<WidgetBundle> {
    const key = this.bundleKey(widget);
    let b = this.bundles.get(key);
    if (!b) {
      b = invoke<WidgetBundle>('plugin_widget', { part: widget });
      b.catch(() => this.bundles.delete(key));
      this.bundles.set(key, b);
    }
    return b;
  }

  /** A widget part's settings: what this user set, else what the plugin's window set. */
  settingsOf(widget: string): Record<string, number> {
    return { ...(plugins.part(widget)?.part.values ?? {}), ...(this.widgetValues[widget] ?? {}) };
  }

  /** Flips one of a widget's switches (`toggle:<key>`). */
  toggle(widget: string, key: string) {
    const now = this.settingsOf(widget);
    this.widgetValues = { ...this.widgetValues, [widget]: { ...(this.widgetValues[widget] ?? {}), [key]: now[key] ? 0 : 1 } };
    writeJson(WIDGETS_KEY, this.widgetValues);
  }

  /** The sessions whose widget shows over the chat and the call: those of the call, with a
   *  widget whose role is `chat.widget`, the sharer's own among them. The user's own come
   *  first and others' after, in the order they came (`sessions` is in that order); once the
   *  user drags them, in theirs, with a new one of their own at the front and others' at the end. */
  get chat(): Session[] {
    const shown = this.sessions.filter(
      (s) => s.uses.has('call') && s.widget && usable(s.widget)?.part.roles.some((r) => r.name === 'chat.widget'),
    );
    const at = (s: Session) => this.order.indexOf(this.slotOf(s));
    const placed = shown.filter((s) => at(s) >= 0).sort((a, b) => at(a) - at(b));
    return [...shown.filter((s) => s.host && at(s) < 0), ...placed, ...shown.filter((s) => !s.host && at(s) < 0)];
  }

  /** The session that fills widget part `widget` here: the host's first, else a listener's. */
  forWidget(widget: string): Session | null {
    return this.sessions.find((s) => s.host && s.widget === widget) ?? this.sessions.find((s) => s.widget === widget) ?? null;
  }

  /** The Studio shows these widget parts as layers: their shares run, for the Studio. */
  studio(widgets: string[]) {
    const want = new Set(widgets.flatMap((w) => sharesOf(w)).filter((p) => usable(p)));
    for (const s of this.sessions.filter((s) => s.host && s.uses.has('studio') && !want.has(s.part))) this.release(s.part, 'studio');
    for (const part of want) if (!this.find(part, true)?.uses.has('studio')) this.use(part, 'studio');
  }

  /** Plugins changed (one turned off): sessions whose part cannot run any more stop. */
  check() {
    for (const s of this.sessions.filter((s) => !usable(s.part))) this.end(s);
  }
}

export const shares = new Shares();
