// Game share: someone in a call shares one application and lets the people they choose
// play it from where they are. The picture is an ordinary share of that application's
// window (the only one: starting a game share ends whatever else was shared); the input
// comes back on the call's own connections (`rtc.ts`: `game` for what the host says of the
// share, `input` for what the others press), and the host's back end hands it to Windows
// (`game.rs`).
//
// The host says of its share, to everyone in the call and again whenever it changes: which
// of its streams it is (none: controls only, where the picture comes some other way, a
// capture card for one), what it asks for (the keyboard and mouse, or a controller of one
// kind), who plays in what order, and which of each person's inputs are on. Nobody's is
// until the host switches it on, and only the host can.
//
// Everyone sends what the host asked for. Someone who holds something else has their own
// page make it of what they hold (`gameInput.ts`): a controller of the other kind, a
// controller where keys were asked for, the keyboard and mouse where a controller was. The
// host's PC translates nothing.
//
// The overlay (`GameOverlay`): a panel that slides in from the left over the game, on the
// host's PC as on a player's, with the key bound to it. While the host has it open nobody's
// input is taken (`held`: no one sends, and the host's back end takes none).
import { invoke, isTauri } from '@tauri-apps/api/core';
import { app } from './app.svelte';
import { saveCustomPreset, type CustomSettings } from './backend';
import { voice } from './rtc';
import { sharedSources, shareSources, stopSharing } from './share';
import { sameSource, sourceName, studioChannels, type SourceRef } from './studio';

/**
 * What the host asks for: the keyboard and mouse, or a controller, which the host's PC
 * then sees as an XInput (Xbox) or a PlayStation one. Controllers are made by a plugin
 * (role `game.controller`): the app itself knows no driver.
 */
/** What the game share's widget being made smaller is kept under, beside the plugins' widgets (`shares.isSmall`). */
export const GAME_WIDGET = 'game';

export type Controller = 'keyboard' | 'xbox' | 'playstation';

/** Whether this PC can make controllers for a game share, and why not if it cannot. */
export interface ControllerSupport {
  available: boolean;
  /** The plugin that makes them, when there is one. */
  plugin: string | null;
  problem: string | null;
}

export async function controllerSupport(): Promise<ControllerSupport> {
  if (!isTauri()) return { available: true, plugin: 'Virtual Controllers', problem: null };
  return invoke<ControllerSupport>('game_controllers');
}

export const controllerName = (c: Controller) => (c === 'xbox' ? 'XInput controller' : c === 'playstation' ? 'PlayStation controller' : 'Keyboard and mouse');

/** One of a person's inputs the host switches on or off: the keyboard and the mouse each by itself, or the controller. */
export type Device = 'keys' | 'mouse' | 'pad';
/** The inputs there are to switch for what the host asked for. */
export const devicesOf = (c: Controller): Device[] => (c === 'keyboard' ? ['keys', 'mouse'] : ['pad']);
export const DEVICE_NAME: Record<Device, string> = { keys: 'keyboard', mouse: 'mouse', pad: 'controller' };

/** What is shared: one application, the host's screens (remote desktop), or nothing (controls only). */
export type GameKind = 'app' | 'desktop' | 'controls';

/** What a game share is started with. */
export type GameTarget = { kind: 'app'; source: SourceRef } | { kind: 'desktop'; sources: SourceRef[] } | { kind: 'controls' };

export interface GameShareState {
  kind: GameKind;
  /** Which of the host's streams show it: the application's one, or each screen's. None for controls only. */
  channels: number[];
  /** The application's name, or what it is called instead. */
  name: string;
  controller: Controller;
  /** Everyone plays as one controller, for a game that takes only one. */
  single: boolean;
  /** The people who play, in the host's order: the first is controller 1, and so on. */
  order: string[];
  /** Which of each person's inputs are on, by person; someone not there has none on. */
  on: Record<string, Device[]>;
  /** Input waits: the game is not in front on the host's PC. */
  paused: boolean;
  /** It is not in front because it is minimized. */
  minimized: boolean;
  /** It runs as administrator on the host's PC and the app does not: keys and the mouse cannot reach it. */
  elevated: boolean;
  /** Input waits: the host has its overlay open. */
  held: boolean;
}

export interface GameChoice extends CustomSettings {
  /** The input type the host asks for. */
  controller: Controller;
  /** Emulate a single controller: everyone plays as one. */
  single: boolean;
}

const CHOICE_KEY = 'aw.gameShare';
const DEFAULT_CHOICE: GameChoice = { maxHeight: 1080, fps: 60, bitrateKbps: 8000, controller: 'keyboard', single: false };
export const GAME_HEIGHTS = [720, 1080, 1440, 2160];
export const GAME_RATES = [30, 60, 120];
export const GAME_BITRATE = { min: 1000, max: 50000, step: 500 };

export function savedChoice(): GameChoice {
  try {
    const c = JSON.parse(localStorage.getItem(CHOICE_KEY) ?? 'null');
    if (c && GAME_HEIGHTS.includes(c.maxHeight) && GAME_RATES.includes(c.fps) && Number.isFinite(c.bitrateKbps)) {
      return {
        maxHeight: c.maxHeight,
        fps: c.fps,
        bitrateKbps: Math.min(GAME_BITRATE.max, Math.max(GAME_BITRATE.min, c.bitrateKbps)),
        controller: ['keyboard', 'xbox', 'playstation'].includes(c.controller) ? c.controller : 'keyboard',
        single: c.single === true,
      };
    }
  } catch {
    // An unreadable choice: the default.
  }
  return { ...DEFAULT_CHOICE };
}

/** What a host says, read from another PC's words: checked field by field. */
function stateFrom(m: Record<string, unknown>): GameShareState | null {
  if (!['app', 'desktop', 'controls'].includes(m.kind as string) || !Array.isArray(m.channels) || typeof m.name !== 'string' || !['keyboard', 'xbox', 'playstation'].includes(m.controller as string)) return null;
  const channels = m.channels.filter((c): c is number => Number.isInteger(c) && c >= 0).slice(0, 16);
  const order = Array.isArray(m.order) ? m.order.filter((a): a is string => typeof a === 'string').slice(0, 64) : [];
  const on: Record<string, Device[]> = {};
  if (m.on && typeof m.on === 'object') {
    for (const [who, devices] of Object.entries(m.on as Record<string, unknown>).slice(0, 64)) {
      if (Array.isArray(devices)) on[who] = (['keys', 'mouse', 'pad'] as Device[]).filter((d) => devices.includes(d));
    }
  }
  return { kind: m.kind as GameKind, channels, name: m.name.slice(0, 80), controller: m.controller as Controller, single: m.single === true, order, on, paused: m.paused === true, minimized: m.minimized === true, elevated: m.elevated === true, held: m.held === true };
}

class GameShare {
  /** The game this PC shares. */
  mine = $state<GameShareState | null>(null);
  /** The games others in the call share, by person. */
  theirs = $state<Record<string, GameShareState>>({});
  /** A game share is starting or stopping. */
  busy = $state(false);
  private sources: SourceRef[] = [];
  private watching: ReturnType<typeof setInterval> | null = null;
  /** What was last said to be wrong with the controllers: said once. */
  private problem: string | null = null;

  constructor() {
    voice.ongame = (from, text) => this.heard(from, text);
    voice.ongamepeer = (peer) => this.mine && this.tell(peer);
    voice.ongone = (peer) => {
      if (this.theirs[peer]) {
        const { [peer]: _, ...rest } = this.theirs;
        this.theirs = rest;
      }
      // Someone who comes back is asked for again: their input does not switch itself on.
      if (this.mine?.on[peer]?.length) for (const d of this.mine.on[peer]) void this.set(peer, d, false);
      this.place();
    };
  }

  private heard(from: string, text: string) {
    let m: Record<string, unknown>;
    try {
      m = JSON.parse(text);
    } catch {
      return;
    }
    if (!m || typeof m !== 'object') return;
    if (m.t === 'state') {
      const state = stateFrom(m);
      if (state) this.theirs = { ...this.theirs, [from]: state };
    } else if (m.t === 'end' && this.theirs[from]) {
      const { [from]: _, ...rest } = this.theirs;
      this.theirs = rest;
    }
  }

  /** Says what the share is now: to one person, or to everyone in the call. */
  private tell(to: string | null = null) {
    voice.sendGame(to, JSON.stringify(this.mine ? { t: 'state', ...$state.snapshot(this.mine) } : { t: 'end' }));
  }

  /**
   * Starts a game share in the call's room. An application goes out as the one stream
   * shared; a remote desktop as one stream for each screen chosen; either first ends
   * whatever else was shared, and goes out at the size, rate and bitrate chosen. Controls only
   * changes nothing shared, and input goes to whatever is in front on this PC.
   */
  async start(room: string, target: GameTarget, choice: GameChoice): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    try {
      try {
        localStorage.setItem(CHOICE_KEY, JSON.stringify(choice));
      } catch {
        // Not remembered; it still applies now.
      }
      if (this.mine) await this.end();
      const sources = target.kind === 'app' ? [target.source] : target.kind === 'desktop' ? target.sources : [];
      const shown: { channel: number; source: SourceRef }[] = [];
      if (sources.length) {
        // Whatever is shared now ends first, and whoever watches it is put out of it: a
        // game share is a stream of its own, not a running one changed under its viewers
        // (who then could not get into it).
        if ((await sharedSources()).length) {
          await stopSharing();
          await app.updateSharing();
          await new Promise((r) => setTimeout(r, 400));
        }
        await saveCustomPreset({ maxHeight: choice.maxHeight, fps: choice.fps, bitrateKbps: choice.bitrateKbps });
        await shareSources(room, sources);
        const view = await studioChannels();
        for (const source of sources) {
          const channel = view.channels.find((c) => sameSource(c.source, source))?.id;
          if (channel === undefined) throw new Error(`${sourceName(source)} could not be shared.`);
          shown.push({ channel, source });
        }
        // What is shared now, before anything looks whether it still is.
        await app.updateSharing();
      }
      const told =
        target.kind === 'app'
          ? { kind: 'app', source: target.source }
          : target.kind === 'desktop'
            ? { kind: 'desktop', screens: shown.flatMap((s) => (s.source.kind === 'display' ? [{ channel: s.channel, device: s.source.device }] : [])) }
            : { kind: 'controls' };
      if (isTauri()) await invoke('game_start', { target: told, controller: choice.controller, single: choice.single });
      this.sources = sources;
      const name = target.kind === 'app' ? sourceName(target.source) : target.kind === 'desktop' ? 'Remote desktop' : 'Controls only';
      this.mine = { kind: target.kind, channels: shown.map((s) => s.channel), name, controller: choice.controller, single: choice.single, order: [], on: {}, paused: false, minimized: false, elevated: false, held: false };
      voice.takesInput = true;
      this.place();
      this.tell();
      this.onhost(true);
      this.watching = setInterval(() => void this.look(), 1000);
    } finally {
      this.busy = false;
      await app.updateSharing();
    }
  }

  /** Ends the game share, and the stream with it. */
  async stop(): Promise<void> {
    if (!this.mine || this.busy) return;
    this.busy = true;
    const shared = this.mine.kind !== 'controls';
    try {
      await this.end();
      if (shared) await stopSharing();
    } finally {
      this.busy = false;
      await app.updateSharing();
    }
  }

  /** Input stops being taken and everyone is told; the stream is left as it is. */
  private async end() {
    if (this.watching) clearInterval(this.watching);
    this.watching = null;
    voice.takesInput = false;
    this.mine = null;
    this.sources = [];
    this.tell();
    this.onhost(false);
    if (isTauri()) await invoke('game_stop').catch(() => {});
  }

  /** Once a second while sharing: whether input waits, and whether the share is still there. */
  private async look() {
    const mine = this.mine;
    if (!mine || this.busy) return;
    // The call was left, or the stream was stopped or replaced some other way: no game share without it.
    const sources = this.sources;
    if (!app.me?.voice || (sources.length && !sources.some((source) => app.sharing.some((s) => sameSource(s, source))))) return void this.end();
    if (!isTauri()) return;
    const status = await invoke<{ active: boolean; paused: boolean; minimized: boolean; elevated: boolean; problem: string | null }>('game_status').catch(() => null);
    if (!status || this.mine !== mine) return;
    if (!status.active) return void this.end();
    this.place();
    if (status.problem !== this.problem) {
      this.problem = status.problem;
      if (status.problem) app.fail(status.problem);
    }
    if (status.elevated && !mine.elevated) app.fail(`${mine.name} runs as administrator, so the keyboard and mouse people send cannot reach it. Start it again without administrator rights, or run Anchor Watch as administrator.`);
    if (status.paused !== mine.paused || status.minimized !== mine.minimized || status.elevated !== mine.elevated) {
      this.mine = { ...mine, paused: status.paused, minimized: status.minimized, elevated: status.elevated };
      this.tell();
    }
  }

  /** The host's overlay is to open or close (the game share began or ended: `on`, then the key). Set by the page. */
  onhost: (on: boolean) => void = () => {};

  /** The host switches one of a person's inputs on or off. */
  async set(peer: string, device: Device, on: boolean): Promise<void> {
    const mine = this.mine;
    if (!mine || !devicesOf(mine.controller).includes(device)) return;
    const rest = (mine.on[peer] ?? []).filter((d) => d !== device);
    const now = on ? [...rest, device] : rest;
    const { [peer]: _, ...others } = mine.on;
    this.mine = { ...mine, on: now.length ? { ...others, [peer]: now } : others };
    this.tell();
    const allow = { keys: now.includes('keys'), mouse: now.includes('mouse'), pad: now.includes('pad') };
    if (isTauri()) await invoke('game_allow', { peer, allow }).catch((e) => app.fail(String(e)));
  }

  /** The people in the call who can play (everyone but the host), in the host's order; those it has not placed yet come last. */
  players(host: string, state: GameShareState): string[] {
    const there = app.inVoice(app.me?.voice ?? '').map((p) => p.id).filter((id) => id !== host);
    return [...state.order.filter((id) => there.includes(id)), ...there.filter((id) => !state.order.includes(id))];
  }

  /** Brings the host's order in line with who is in the call, and says so when it changed. */
  private place() {
    const mine = this.mine;
    if (!mine || !app.me) return;
    const order = this.players(app.me.id, mine);
    if (order.length === mine.order.length && order.every((id, i) => id === mine.order[i])) return;
    this.reordered(order);
  }

  private reordered(order: string[]) {
    if (!this.mine) return;
    this.mine = { ...this.mine, order };
    this.tell();
    if (isTauri()) void invoke('game_order', { order }).catch((e) => app.fail(String(e)));
  }

  /** The host puts `peer` where `onto` is in the order: the order is the controllers'. */
  move(peer: string, onto: string) {
    const mine = this.mine;
    if (!mine || !app.me) return;
    const order = this.players(app.me.id, mine);
    const [from, to] = [order.indexOf(peer), order.indexOf(onto)];
    if (from < 0 || to < 0 || from === to) return;
    order.splice(to, 0, ...order.splice(from, 1));
    this.reordered(order);
  }

  /** The host's overlay opened or closed: while it is open nobody's input is taken. */
  hold(on: boolean) {
    const mine = this.mine;
    if (!mine || mine.held === on) return;
    this.mine = { ...mine, held: on };
    this.tell();
    if (isTauri()) void invoke('game_hold', { on }).catch((e) => app.fail(String(e)));
  }

  /** The game share that `streamer`'s stream `channel` belongs to, if it does to one. */
  of(streamer: string, channel: number): GameShareState | null {
    const g = this.theirs[streamer];
    return g && (g.kind === 'controls' || g.channels.includes(channel)) ? g : null;
  }

  /** Which of this PC's inputs the host of that stream switched on. */
  devices(streamer: string, channel: number): Device[] {
    const g = this.of(streamer, channel);
    return (g && app.me && g.on[app.me.id]) || [];
  }

  /** Whether what is pressed here over that stream goes to its host. */
  mayPlay(streamer: string, channel: number): boolean {
    return this.devices(streamer, channel).length > 0;
  }
}

export const gameShare = new GameShare();
