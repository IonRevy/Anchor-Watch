// Plugins' games (a `game` part, role `game.app`): a page of the plugin's own that the
// people of a call are in together. Someone starts one from the game share window's Games
// tab and is its host; everyone in the call whose app has the same plugin on, in the same
// version, can join it from the call's widget. A person is in one game at a time.
//
// The app shows the page in a closed frame (`GameAppView`), tells it who is there, and
// carries its packets between the people in the game on the call's own connections
// (`rtc.ts`, the `apps` channel). It never reads a packet.
//
// On the channel, text is what a host says of its game and what the others ask of it:
//   host to everyone:  { t: 'on', id, part, name, version, players }   and   { t: 'off', id }
//   someone to a host: { t: 'join', id }   and   { t: 'leave', id }
// The host's word is who is in the game: a page's packet is taken only from one of them.
//
// Bytes are the pages' packets, cut into pieces: a flags byte (1: the last piece, 2: the
// packet is text), the game's id (four bytes), then the piece. The channel keeps order, so
// a packet's pieces follow each other and need no numbers.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { app } from './app.svelte';
import { plugins, type InstalledPlugin, type PluginPart } from './plugins.svelte';
import { voice } from './rtc';
import { pattern } from './pattern.svelte';
import { systemFonts } from './theme';

/** What the game's widget being made smaller is kept under, beside the plugins' widgets (`shares.isSmall`). */
export const GAME_APP_WIDGET = 'game-app';

/** A game that runs in the call, as its host says it. */
export interface GameApp {
  id: number;
  host: string;
  /** The game: `<plugin>/<part>`. */
  part: string;
  /** What it is called, for someone whose app does not have it. */
  name: string;
  /** Its plugin's version: joining takes the same one. */
  version: string;
  /** Who is in it, the host first, then as they joined. */
  players: string[];
}

/** A packet of a page, at most. */
const MOST_PACKET = 8 << 20;
/** A packet goes out in pieces of this many bytes. */
const PIECE = 32 << 10;
const STORE_KEY = 'aw.games.store';
const MOST_STORE = 64 << 10;
/** What the page is handed of the theme. */
const THEME_VARS = ['--c-base', '--c-surface', '--c-overlay', '--c-text', '--c-subtle', '--c-muted', '--c-love', '--c-gold', '--c-rose', '--c-foam', '--c-iris', '--c-hl-low', '--c-hl-med', '--c-hl-high', '--border', '--border-w', '--r-sm', '--r-md', '--r-lg', '--step', '--btn-gap', '--gap', '--fs-sm', '--fs-lg', '--font'];

/** What a host says, read from another PC's words: checked field by field. */
function gameFrom(host: string, m: Record<string, unknown>): GameApp | null {
  if (!Number.isInteger(m.id) || (m.id as number) < 0 || (m.id as number) > 0xffffffff) return null;
  if (typeof m.part !== 'string' || !/^[a-z][a-z0-9-]{2,31}\/[a-z][a-z0-9-]{2,31}$/.test(m.part)) return null;
  if (typeof m.name !== 'string' || typeof m.version !== 'string' || !Array.isArray(m.players)) return null;
  const players = [...new Set(m.players.filter((p): p is string => typeof p === 'string' && p.length <= 128))].slice(0, 64);
  if (players[0] !== host) return null;
  return { id: m.id as number, host, part: m.part, name: m.name.slice(0, 80), version: m.version.slice(0, 32), players };
}

function readStore(): Record<string, unknown> {
  try {
    const all = JSON.parse(localStorage.getItem(STORE_KEY) ?? '{}');
    return all && typeof all === 'object' && !Array.isArray(all) ? all : {};
  } catch {
    return {};
  }
}

/** The steps again as veils, for a page a pattern shows through (lib/patternColors.ts). */
const VEIL_VARS = ['--v-surface', '--v-overlay', '--v-hl-low', '--v-hl-med', '--v-hl-high', '--v-border'];

/**
 * The theme as a page is handed it: the variables as they are now, and whether it is a
 * dark one. A page that is shown as a panel of the app's (it said so as it got ready) is
 * handed the colors the app's own panels have: under a pattern those are the set made
 * from the gradient, with its accents, and `backdrop` says the pattern shows through the
 * page, with the steps as veils beside the solid ones.
 */
function themeNow(panel: boolean): { dark: boolean; backdrop: boolean; vars: Record<string, string> } {
  const root = document.documentElement;
  const host = document.getElementById('app');
  const under = panel && !!host && root.classList.contains('patterned');
  const style = getComputedStyle(under ? host : root);
  const vars: Record<string, string> = {};
  for (const name of under ? [...THEME_VARS, ...VEIL_VARS] : THEME_VARS) {
    const value = style.getPropertyValue(name).trim();
    if (value) vars[name] = value;
  }
  const backdrop = under && !!vars['--v-surface'];
  // Under a pattern the words may be on the other side than the theme has them.
  const dark = backdrop && pattern.report ? pattern.report.light : getComputedStyle(root).colorScheme !== 'light';
  return { dark, backdrop, vars };
}

/** A packet of a page that is being put together from its pieces, from one person. */
interface Coming {
  game: number;
  text: boolean;
  pieces: Uint8Array[];
  bytes: number;
}

class GameApps {
  /** The games in the call, by host: this PC's own among them. */
  games = $state<Record<string, GameApp>>({});
  /** The game this PC is in, by its host; null: none. */
  inside = $state<string | null>(null);
  /** The game is shown over the middle of the window (it can be put away while it runs). */
  shown = $state(false);
  /** What the page says of the game as it stands. */
  status = $state('');
  /** The host this PC asked to be let into a game of, until it answers. */
  asking = $state<string | null>(null);
  /** The page asked to be shown as a panel of the app's: in its colors, and see-through under a pattern. */
  panel = $state(false);
  /** A pattern shows through the page now, and whether its colors are a dark set: the frame follows. */
  backdrop = $state(false);
  dark = $state(true);
  private askTimer: ReturnType<typeof setTimeout> | null = null;
  private watching: ReturnType<typeof setInterval> | null = null;

  /** The frame's window, once the view has one, and whether its page said it listens. */
  private frame: Window | null = null;
  private ready = false;
  /** Packets that came before the page listened. */
  private inbox: { from: string; data: string | ArrayBuffer }[] = [];
  /** Packets from people the host has not said are in the game yet: kept a moment, in case it is about to. */
  private early: { from: string; data: string | ArrayBuffer; at: number }[] = [];
  private coming = new Map<string, Coming>();
  private fonts: string[] | null = null;

  constructor() {
    voice.onapp = (from, data) => (typeof data === 'string' ? this.heard(from, data) : this.piece(from, new Uint8Array(data)));
    voice.onapppeer = (peer) => {
      const mine = this.mine;
      if (mine) this.say(peer, { t: 'on', ...$state.snapshot(mine) });
    };
    voice.onappgone = (peer) => this.gone(peer);
    if (typeof window !== 'undefined') {
      window.addEventListener('message', (e) => this.fromPage(e));
      // The theme changed (Settings, or another window's change taken over): the page follows.
      let told: ReturnType<typeof setTimeout> | null = null;
      const retheme = new MutationObserver(() => {
        if (told) clearTimeout(told);
        told = setTimeout(() => this.toPage({ aw: 'theme', theme: this.theme() }), 100);
      });
      // The theme is set on the page's root; a pattern's colors on the app's box under it.
      retheme.observe(document.documentElement, { attributes: true, attributeFilter: ['style', 'class'] });
      const host = document.getElementById('app');
      if (host) retheme.observe(host, { attributes: true, attributeFilter: ['style'] });
    }
  }

  /** The theme for the page as it is shown, noted for the frame too. */
  private theme() {
    const theme = themeNow(this.panel);
    this.backdrop = theme.backdrop;
    this.dark = theme.dark;
    return theme;
  }

  /** The game this PC hosts. */
  get mine(): GameApp | null {
    return (app.me && this.games[app.me.id]) || null;
  }

  /** The game this PC is in. */
  get current(): GameApp | null {
    return (this.inside && this.games[this.inside]) || null;
  }

  /** The games a plugin that is on here offers: the Games tab's cards. */
  get offered(): { plugin: InstalledPlugin; part: PluginPart }[] {
    return plugins.forRole('game.app').filter((x) => x.part.game);
  }

  /** The part a game in the call is, when this PC's app has it on in the same version. */
  partOf(game: GameApp): { plugin: InstalledPlugin; part: PluginPart } | null {
    const found = this.offered.find((x) => `${x.plugin.id}/${x.part.id}` === game.part);
    return found && found.plugin.version === game.version ? found : null;
  }

  /** Why this PC cannot join a game, in words; null when it can. */
  cannotJoin(game: GameApp): string | null {
    const [pluginId] = game.part.split('/');
    const plugin = plugins.installed.find((p) => p.id === pluginId);
    if (!plugin) return `It takes the ${pluginId} plugin, which this PC does not have.`;
    if (!this.partOf(game)) return plugin.on ? `It is played with version ${game.version} of ${plugin.name}; this PC has ${plugin.version}.` : `Turn ${plugin.name} on in Settings › System › Plugins to join.`;
    const most = this.partOf(game)?.part.game?.most ?? 16;
    if (game.players.length >= most && !game.players.includes(app.me?.id ?? '')) return 'It is full.';
    return null;
  }

  /** Where the frame of the game this PC is in loads its page from. */
  get address(): string | null {
    const game = this.current;
    const found = game && this.partOf(game);
    if (!found?.part.game || !isTauri()) return null;
    return `http://awgame.localhost/${found.plugin.id}/${found.plugin.fingerprint}/${found.part.game.page}`;
  }

  private say(to: string | null, message: object) {
    const text = JSON.stringify(message);
    for (const peer of to === null ? voice.appPeers() : [to]) voice.sendApps(peer, [text]);
  }

  /** Starts a game in the call, with this PC as its host. Whatever game it was in is left. */
  start(part: string) {
    const me = app.me;
    const found = plugins.part(part);
    if (!me?.voice || !found?.part.game || !found.plugin.on) return;
    this.leave();
    const game: GameApp = { id: crypto.getRandomValues(new Uint32Array(1))[0], host: me.id, part, name: found.part.name, version: found.plugin.version, players: [me.id] };
    this.games = { ...this.games, [me.id]: game };
    this.enter(me.id);
    this.say(null, { t: 'on', ...game });
  }

  /** Asks the host of a game in the call to be let in. */
  join(host: string) {
    const game = this.games[host];
    if (!game || !app.me || host === app.me.id) return;
    const why = this.cannotJoin(game);
    if (why) return app.fail(why);
    if (this.inside) this.leave();
    this.asking = host;
    if (this.askTimer) clearTimeout(this.askTimer);
    this.askTimer = setTimeout(() => {
      if (this.asking !== host) return;
      this.asking = null;
      app.fail(`${app.person(host)?.name ?? 'The host'} did not answer. Try again.`);
    }, 6000);
    this.say(host, { t: 'join', id: game.id });
  }

  /** Leaves the game this PC is in; its host leaving ends it for everyone. */
  leave() {
    const game = this.current;
    const me = app.me;
    if (!game || !me) return;
    if (game.host === me.id) {
      this.say(null, { t: 'off', id: game.id });
      const { [me.id]: _, ...rest } = this.games;
      this.games = rest;
    } else {
      this.say(game.host, { t: 'leave', id: game.id });
    }
    this.exit();
  }

  private enter(host: string) {
    this.inside = host;
    this.shown = true;
    this.status = '';
    this.asking = null;
    this.ready = false;
    this.inbox = [];
    this.early = [];
    this.coming.clear();
    if (!this.watching) this.watching = setInterval(() => this.look(), 1000);
  }

  private exit() {
    this.inside = null;
    this.shown = false;
    this.status = '';
    this.frame = null;
    this.ready = false;
    this.inbox = [];
    this.early = [];
    this.coming.clear();
    if (this.watching) clearInterval(this.watching);
    this.watching = null;
  }

  /** Once a second while in a game: the call was left, or the game's plugin was turned off. */
  private look() {
    const game = this.current;
    if (!game) return;
    if (!app.me?.voice || !this.partOf(game)) this.leave();
  }

  /** Someone's connection ended: a host's game goes with it, and a player leaves ours. */
  private gone(peer: string) {
    this.coming.delete(peer);
    if (this.games[peer]) {
      const { [peer]: _, ...rest } = this.games;
      this.games = rest;
      if (this.inside === peer) this.exit();
    }
    if (this.asking === peer) this.asking = null;
    const mine = this.mine;
    if (mine?.players.includes(peer)) this.setPlayers(mine.players.filter((p) => p !== peer));
    // Leaving the call ends what this PC hosts: nobody is left to tell.
    if (!voice.room && this.inside) this.leave();
  }

  /** The host's list of who is in its game changed: everyone is told, and its own page. */
  private setPlayers(players: string[]) {
    const mine = this.mine;
    if (!mine) return;
    const game = { ...mine, players };
    this.games = { ...this.games, [mine.host]: game };
    this.say(null, { t: 'on', ...game });
    this.playersChanged();
  }

  private heard(from: string, text: string) {
    if (text.length > 16384) return;
    let m: Record<string, unknown>;
    try {
      m = JSON.parse(text);
    } catch {
      return;
    }
    if (!m || typeof m !== 'object') return;
    const me = app.me?.id;
    if (!me || from === me) return;
    if (m.t === 'on') {
      const game = gameFrom(from, m);
      if (!game) return;
      const was = this.games[from];
      this.games = { ...this.games, [from]: game };
      const inIt = game.players.includes(me);
      if (this.inside === from) {
        // Another game of the same host, or this PC is no longer in it: out.
        if (!inIt || was?.id !== game.id) this.exit();
        else this.playersChanged();
      } else if (this.asking === from && inIt) {
        if (this.askTimer) clearTimeout(this.askTimer);
        this.enter(from);
      }
    } else if (m.t === 'off') {
      if (!this.games[from] || this.games[from].id !== m.id) return;
      const { [from]: _, ...rest } = this.games;
      this.games = rest;
      if (this.inside === from) this.exit();
      if (this.asking === from) this.asking = null;
    } else if (m.t === 'join' || m.t === 'leave') {
      const mine = this.mine;
      if (!mine || mine.id !== m.id) return;
      const there = mine.players.includes(from);
      if (m.t === 'leave') {
        if (there) this.setPlayers(mine.players.filter((p) => p !== from));
        return;
      }
      const most = this.partOf(mine)?.part.game?.most ?? 16;
      const inCall = app.inVoice(app.me?.voice ?? '').some((p) => p.id === from);
      if (there || !inCall || mine.players.length >= most) {
        // Said again as it is, so someone who asked twice (or cannot come in) hears where it stands.
        this.say(from, { t: 'on', ...$state.snapshot(mine) });
        return;
      }
      this.setPlayers([...mine.players, from]);
    }
  }

  // The pages' packets.

  /** One piece of a packet from someone in the call. */
  private piece(from: string, bytes: Uint8Array) {
    if (bytes.length < 5) return;
    const flags = bytes[0];
    const game = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(1, true);
    let c = this.coming.get(from);
    if (!c) {
      c = { game, text: (flags & 2) !== 0, pieces: [], bytes: 0 };
      this.coming.set(from, c);
    }
    c.pieces.push(bytes.subarray(5));
    c.bytes += bytes.length - 5;
    if (c.game !== game || c.bytes > MOST_PACKET) {
      // Pieces that do not belong together, or more than a packet may be: what came is dropped.
      this.coming.delete(from);
      return;
    }
    if (!(flags & 1)) return;
    this.coming.delete(from);
    const current = this.current;
    if (!current || current.id !== game) return;
    const whole = new Uint8Array(c.bytes);
    let at = 0;
    for (const p of c.pieces) {
      whole.set(p, at);
      at += p.length;
    }
    const data = c.text ? new TextDecoder().decode(whole) : whole.buffer;
    if (current.players.includes(from)) this.deliver(from, data);
    else {
      const now = Date.now();
      this.early = [...this.early.filter((e) => now - e.at < 5000).slice(-63), { from, data, at: now }];
    }
  }

  private deliver(from: string, data: string | ArrayBuffer) {
    if (this.ready) this.toPage({ aw: 'packet', from, data });
    else if (this.inbox.length < 4096) this.inbox.push({ from, data });
  }

  /** A packet of this PC's page, to one person in the game or to everyone else in it. */
  private send(data: string | ArrayBuffer, to: string | undefined) {
    const game = this.current;
    const me = app.me?.id;
    if (!game || !me) return;
    const text = typeof data === 'string';
    const body = text ? new TextEncoder().encode(data) : new Uint8Array(data);
    if (body.length > MOST_PACKET) return console.warn('game: a packet over 8 MB was not sent');
    const pieces: Uint8Array[] = [];
    for (let at = 0; at === 0 || at < body.length; at += PIECE) {
      const part = body.subarray(at, at + PIECE);
      const piece = new Uint8Array(5 + part.length);
      piece[0] = (at + PIECE >= body.length ? 1 : 0) | (text ? 2 : 0);
      new DataView(piece.buffer).setUint32(1, game.id, true);
      piece.set(part, 5);
      pieces.push(piece);
    }
    for (const peer of game.players) {
      if (peer === me || (to !== undefined && peer !== to)) continue;
      if (!voice.sendApps(peer, pieces)) console.warn('game: a packet could not go to', peer);
    }
  }

  // The page.

  /** The view's frame is there (or gone): its page is talked to from now. */
  attach(frame: Window | null) {
    // A new page says for itself how it is shown.
    this.panel = false;
    this.backdrop = false;
    this.frame = frame;
    this.ready = false;
  }

  private toPage(message: Record<string, unknown>) {
    if (!this.ready || !this.frame) return;
    // The frame's origin is one of its own, which cannot be named; it can only ever hold the game's page.
    this.frame.postMessage(message, '*');
  }

  private people(game: GameApp) {
    return game.players.map((id) => ({ id, name: app.person(id)?.name ?? 'Someone' }));
  }

  private playersChanged() {
    const game = this.current;
    if (!game) return;
    this.toPage({ aw: 'players', players: this.people(game) });
    // What came from someone the host had not named yet.
    const early = this.early;
    this.early = early.filter((e) => !game.players.includes(e.from));
    for (const e of early) if (game.players.includes(e.from)) this.deliver(e.from, e.data);
  }

  private fromPage(e: MessageEvent) {
    const m = e.data;
    if (!this.frame || e.source !== this.frame || !m || typeof m !== 'object' || typeof m.aw !== 'string') return;
    const game = this.current;
    const me = app.me;
    if (!game || !me) return;
    if (m.aw === 'ready') {
      if (this.ready) return;
      const hello = (fonts: string[]) => {
        if (this.current !== game || this.ready || e.source !== this.frame) return;
        this.ready = true;
        this.panel = m.panel === true;
        this.toPage({ aw: 'hello', api: 1, me: { id: me.id, name: me.name }, host: game.host, players: this.people(this.current), theme: this.theme(), fonts, store: readStore()[game.part] ?? null });
        const inbox = this.inbox;
        this.inbox = [];
        for (const p of inbox) this.toPage({ aw: 'packet', from: p.from, data: p.data });
      };
      if (this.fonts) hello(this.fonts);
      else
        void systemFonts()
          .catch(() => [] as string[])
          .then((fonts) => hello((this.fonts = fonts)));
    } else if (!this.ready) {
      return;
    } else if (m.aw === 'send') {
      if (typeof m.data !== 'string' && !(m.data instanceof ArrayBuffer)) return;
      if (m.to !== undefined && typeof m.to !== 'string') return;
      this.send(m.data, m.to);
    } else if (m.aw === 'status') {
      if (typeof m.text === 'string') this.status = m.text.slice(0, 80);
    } else if (m.aw === 'files' || m.aw === 'write' || m.aw === 'read' || m.aw === 'remove' || m.aw === 'show') {
      void this.kept(game, m);
    } else if (m.aw === 'store') {
      try {
        const text = JSON.stringify(m.value);
        if (text === undefined || text.length > MOST_STORE) return;
        localStorage.setItem(STORE_KEY, JSON.stringify({ ...readStore(), [game.part]: JSON.parse(text) }));
      } catch {
        // Not kept: the page goes on with what it has.
      }
    }
  }

  /**
   * Files the user dropped on the game's frame, at a spot of it (in its own pixels): the
   * page is handed their names and bytes (`drop`). Only what was dropped is read
   * (`dropped.rs`), up to 20 files; one that cannot be read is left out.
   */
  async dropped(paths: string[], x: number, y: number) {
    const game = this.current;
    if (!game || !this.ready || !isTauri()) return;
    const files: { name: string; data: ArrayBuffer }[] = [];
    for (const path of paths.slice(0, 20)) {
      try {
        const data = await invoke<ArrayBuffer>('game_file_dropped', { path });
        files.push({ name: path.split(/[\\/]/).pop() ?? '', data });
      } catch (e) {
        app.fail(typeof e === 'string' ? e : 'That file could not be read.');
      }
    }
    // Still the same game: a file never reaches another one's page.
    if (files.length && this.current?.id === game.id) this.toPage({ aw: 'drop', files, x, y });
  }

  /**
   * The page asks about the files this game keeps on this PC (`gamepages.rs`): their list,
   * one's bytes (or a part of them), to keep one, to delete one, to show one in Explorer. Each ask carries an `id` the answer (`kept`)
   * hands back, with the list as it is now, the bytes, or why it could not be done.
   */
  private async kept(game: GameApp, m: Record<string, unknown>) {
    const answer: Record<string, unknown> = { aw: 'kept', id: m.id };
    const name = typeof m.name === 'string' ? m.name : '';
    const count = (v: unknown) => (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0 ? v : null);
    try {
      if (m.aw === 'files') answer.files = await invoke('game_files', { part: game.part });
      else if (m.aw === 'read') answer.data = await invoke<ArrayBuffer>('game_file_read', { part: game.part, name, from: count(m.from), len: count(m.len) });
      else if (m.aw === 'remove') answer.files = await invoke('game_file_remove', { part: game.part, name });
      else if (m.aw === 'show') await invoke('game_file_show', { part: game.part, name });
      else if (!(m.data instanceof ArrayBuffer)) answer.error = 'A file is kept as bytes.';
      else answer.files = await invoke('game_file_write', new Uint8Array(m.data), { headers: { part: encodeURIComponent(game.part), name: encodeURIComponent(name) } });
    } catch (e) {
      answer.error = typeof e === 'string' ? e : 'That could not be done.';
    }
    // Still the same game: an answer never reaches another one's page.
    if (this.current?.id === game.id) this.toPage(answer);
  }
}

export const gameApps = new GameApps();
