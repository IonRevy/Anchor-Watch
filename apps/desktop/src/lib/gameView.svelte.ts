// What a game share shows of its players, put together from the share and the call for
// whatever shows it: the widget, a player's overlay, the host's overlay (which is a window
// of its own and gets it sent: `OverlayWindow`).
import { app } from './app.svelte';
import { controllerName, gameShare, type Controller, type Device, type GameShareState } from './gameShare.svelte';
import { voice } from './rtc';
import { displayName } from './social';

/** Someone in the call, and how loud their voice is here (0 to 2). */
export interface VoiceRow {
  id: string;
  name: string;
  volume: number;
}

/** A game share's player is the whole screen on this PC now: keys that close things elsewhere leave it alone. */
export const gameMode = $state({ on: false });

/** Counts the volumes set from an overlay, so what shows them follows. */
const volumes = $state({ set: 0 });

/** How loud `id`'s voice is here, set from an overlay. */
export function setVoiceVolume(id: string, v: number) {
  voice.setVolume(id, Math.min(2, Math.max(0, v)));
  volumes.set += 1;
}

export interface PlayerRow {
  id: string;
  name: string;
  ping: string;
  on: Device[];
}

/** A game share as an overlay or a widget shows it. */
export interface GameView {
  title: string;
  status: string;
  players: PlayerRow[];
  /** Everyone else in the call: their voices' volumes here. */
  voices: VoiceRow[];
  controller: Controller;
  single: boolean;
  host: boolean;
}

/**
 * How far away people are, asked every two seconds while something shows it: on the
 * host's PC each player, on anyone else's the host. Call in a component's `$effect`; it
 * gives what stops it.
 */
export function watchPings(ids: () => string[], got: (pings: Record<string, number | null>) => void): () => void {
  let gone = false;
  const ask = async () => {
    const all = await Promise.all(ids().map(async (id) => [id, await voice.latency(id)] as const));
    if (!gone) got(Object.fromEntries(all));
  };
  void ask();
  const timer = setInterval(ask, 2000);
  return () => {
    gone = true;
    clearInterval(timer);
  };
}

const nameOf = (id: string) => (id === app.me?.id ? 'You' : displayName(app.person(id) ?? { name: 'Someone' }));

/** `host`'s game share as this PC shows it, with what is known of how far away people are. */
export function gameView(host: string, share: GameShareState, pings: Record<string, number | null>): GameView {
  const mine = host === app.me?.id;
  const ping = (id: string) => (typeof pings[id] === 'number' ? `${pings[id]} ms` : '');
  const players = gameShare.players(host, share).map((id) => ({ id, name: nameOf(id), ping: mine ? ping(id) : id === app.me?.id ? ping(host) : '', on: share.on[id] ?? [] }));
  const asked = controllerName(share.controller);
  let status: string;
  if (mine) {
    if (share.held) status = 'Input is paused while this is open.';
    else if (share.minimized) status = `Input is paused while ${share.name} is minimized.`;
    else if (share.elevated) status = `${share.name} runs as administrator: keyboard and mouse input cannot reach it. Start it without administrator rights, or run Anchor Watch as administrator.`;
    else if (share.paused) status = `${share.name} is not in front on this PC: input waits until it is.`;
    else if (share.kind === 'controls') status = `Controls only, ${asked.toLowerCase()}: what people press goes to whatever is in front on this PC.`;
    else if (share.kind === 'desktop') status = `${asked}. The people you switch on control this PC.`;
    else status = `${asked}${share.single ? ', everyone as one controller' : ''}. Switch on who may play.`;
  } else {
    const me = app.me?.id ?? '';
    if (!share.on[me]?.length) status = 'Your input is off. The host switches it on.';
    else if (share.held) status = 'The host has paused input.';
    else if (share.minimized) status = `Input is paused while ${share.name} is minimized.`;
    else if (share.elevated) status = `${share.name} runs as administrator on the host’s PC: keyboard and mouse input cannot reach it.`;
    else if (share.paused) status = 'The game is not in front on the host’s PC: input waits until it is.';
    else status = `Your input is on: the host asked for ${asked === 'Keyboard and mouse' ? 'the keyboard and mouse' : `a${asked.startsWith('X') ? 'n' : ''} ${asked}`}. Whatever you hold is made into that.`;
  }
  const whose = displayName(app.person(host) ?? { name: 'Someone' });
  const title = share.kind === 'desktop' ? (mine ? 'Remote desktop' : `${whose}’s remote desktop`) : mine ? `Game share · ${share.name}` : `${whose}’s game · ${share.name}`;
  void volumes.set;
  const voices = app
    .inVoice(app.me?.voice ?? '')
    .filter((p) => p.id !== app.me?.id)
    .map((p) => ({ id: p.id, name: nameOf(p.id), volume: voice.settings.volumes[p.id] ?? 1 }));
  return { title, status, players, voices, controller: share.controller, single: share.single, host: mine };
}
