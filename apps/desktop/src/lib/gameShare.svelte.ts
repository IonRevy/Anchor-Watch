// Game share: someone in a call shares one application and lets the people they choose
// play it from where they are. The picture is an ordinary share of that application's
// window (the only one: starting a game share ends whatever else was shared); the input
// comes back on the call's own connections (`rtc.ts`: `game` for what the host says of the
// share, `input` for what the others press), and the host's back end hands it to Windows
// (`game.rs`).
//
// The host says of its share, to everyone in the call and again whenever it changes: which
// of its streams it is (none: controls only, where the picture comes some other way, a
// capture card for one), what to play with, and whose input is on. Nobody's is until the
// host switches it on, and only the host can.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { app } from './app.svelte';
import { saveCustomPreset, type CustomSettings } from './backend';
import { voice } from './rtc';
import { shareSources, stopSharing } from './share';
import { sameSource, sourceName, studioChannels, type SourceRef } from './studio';

/**
 * What people play with: the keyboard and mouse, or a controller, which the host's PC
 * then sees as an Xbox or a PlayStation one. Controllers are made by a plugin (role
 * `game.controller`): the app itself knows no driver.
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

export const controllerName = (c: Controller) => (c === 'xbox' ? 'Xbox controller' : c === 'playstation' ? 'PlayStation controller' : 'Keyboard and mouse');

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
  /** A controller of another kind is made to look like the kind chosen; else each is passed on as the kind it is. */
  emulate: boolean;
  /** Everyone plays as one controller, for a game that takes only one. */
  shared: boolean;
  /** The people whose input is on. */
  allowed: string[];
  /** Input waits: the game is not in front on the host's PC. */
  paused: boolean;
}

export interface GameChoice extends CustomSettings {
  controller: Controller;
  /** For a controller: sent as the kind it is, or made to look like the kind chosen. */
  emulate: boolean;
}

const CHOICE_KEY = 'aw.gameShare';
const DEFAULT_CHOICE: GameChoice = { maxHeight: 1080, fps: 60, bitrateKbps: 8000, controller: 'keyboard', emulate: true };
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
        emulate: c.emulate !== false,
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
  const allowed = Array.isArray(m.allowed) ? m.allowed.filter((a): a is string => typeof a === 'string').slice(0, 64) : [];
  return { kind: m.kind as GameKind, channels, name: m.name.slice(0, 80), controller: m.controller as Controller, emulate: m.emulate !== false, shared: m.shared === true, allowed, paused: m.paused === true };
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
      if (this.mine?.allowed.includes(peer)) void this.allow(peer, false);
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
   * shared; a remote desktop as one stream for each screen chosen; either ends whatever
   * else was shared, and goes out at the size, rate and bitrate chosen. Controls only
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
      if (isTauri()) await invoke('game_start', { target: told, controller: choice.controller, emulate: choice.emulate });
      this.sources = sources;
      const name = target.kind === 'app' ? sourceName(target.source) : target.kind === 'desktop' ? 'Remote desktop' : 'Controls only';
      this.mine = { kind: target.kind, channels: shown.map((s) => s.channel), name, controller: choice.controller, emulate: choice.emulate, shared: false, allowed: [], paused: false };
      voice.takesInput = true;
      this.tell();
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
    const status = await invoke<{ active: boolean; paused: boolean; problem: string | null }>('game_status').catch(() => null);
    if (!status || this.mine !== mine) return;
    if (!status.active) return void this.end();
    if (status.problem !== this.problem) {
      this.problem = status.problem;
      if (status.problem) app.say(status.problem);
    }
    if (status.paused !== mine.paused) {
      this.mine = { ...mine, paused: status.paused };
      this.tell();
    }
  }

  /** The host switches a person's input on or off. */
  async allow(peer: string, on: boolean): Promise<void> {
    if (!this.mine) return;
    const rest = this.mine.allowed.filter((p) => p !== peer);
    this.mine = { ...this.mine, allowed: on ? [...rest, peer] : rest };
    this.tell();
    if (isTauri()) await invoke('game_allow', { peer, on }).catch((e) => app.say(String(e)));
  }

  /** Everyone as one controller, or each as their own. */
  setShared(on: boolean) {
    if (!this.mine) return;
    this.mine = { ...this.mine, shared: on };
    this.tell();
    if (isTauri()) void invoke('game_shared', { on }).catch((e) => app.say(String(e)));
  }

  /** The game share that `streamer`'s stream `channel` belongs to, if it does to one. */
  of(streamer: string, channel: number): GameShareState | null {
    const g = this.theirs[streamer];
    return g && (g.kind === 'controls' || g.channels.includes(channel)) ? g : null;
  }

  /** Whether what is pressed here over that stream goes to its host. */
  mayPlay(streamer: string, channel: number): boolean {
    const g = this.of(streamer, channel);
    return !!g && !!app.me && g.allowed.includes(app.me.id);
  }
}

export const gameShare = new GameShare();
