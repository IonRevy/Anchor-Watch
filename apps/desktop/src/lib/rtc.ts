// Voice rooms and the tunnel, over the page's own WebRTC.
//
// Voice: everyone in a voice channel connects to everyone else in it (a mesh), with the
// browser's echo cancellation and level control on the microphone, and our own noise
// suppression (`microphone.ts`).
// The offers and answers travel as sealed peer messages (`rtc_send`), so only friends
// can set up a connection, and the DTLS fingerprints in them come from who they say.
//
// Of every two people in a call, one makes their connection: the one with the lower ID.
// It numbers the connections it makes for the pair; the other follows the newest and
// ignores anything from an older one. The other asks for one when it has none (it joined,
// or its app started again) or when the one it has does not work, and the maker makes a
// new one when the one it has did not stand in time. So a connection that never came up,
// or went, is made again for as long as both are in the call, and never by both at once.
//
// Share Audio: one app's sound (captured by Rust, shareaudio.rs) goes out on a second
// track of every voice connection, so everyone in the channel hears it without watching
// a stream. Each side tells the other which of its streams that is (`music`), and it has
// its own volume here.
//
// Tunnel: a member who joins a game server's tunnel opens a data channel pair to its host
// ("tcp" reliable and ordered, "udp" unordered with no retransmits). The page passes the
// Rust side's frames (src-tauri/src/tunnel.rs) through unchanged.
import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { iceServers, STUN_SERVERS, type IceServer } from './backend';
import { MIC_RATE, openMicrophone, suppressorChoice, type Microphone } from './microphone';
import { onRtc, rtcSend } from './social';

/**
 * The STUN and TURN servers new connections start with. Two public STUN servers until
 * Rust's list (friends' relays among them) arrives; refreshIce and the `ice-servers`
 * event replace it, and the event also reaches every connection that is open.
 */
let ice: RTCIceServer[] = STUN_SERVERS;

/** Every connection that is open, so a new server list can be applied to it. */
const links = new Set<Link>();

/** Counts the lists Rust sent (the `ice-servers` event), so a fetch that was on its way
 *  while one came does not put an older list in its place. */
let iceGeneration = 0;

/** Asks Rust for the servers again; on an error the list in hand is kept. */
export async function refreshIce(): Promise<void> {
  const before = iceGeneration;
  try {
    const fetched = await iceServers();
    if (iceGeneration === before) ice = fetched;
  } catch (e) {
    console.warn('rtc: ice servers', e);
  }
}

/** Gives every open connection the servers in hand (a closed one throws and is skipped). */
function applyIce() {
  for (const link of links) {
    try {
      link.pc.setConfiguration({ iceServers: ice });
    } catch {
      /* closed, or mid-negotiation in a way the browser refuses; it keeps what it had */
    }
  }
}

/**
 * What one side of a connection says to set it up or change it: a description (offer or
 * answer), a candidate, or (voice) which of its streams carries an app's audio (null: none
 * any more; `plugin` is the share part, `<plugin>/<part>`, whose details and controls go
 * with it).
 */
type Item = { description: RTCSessionDescriptionInit } | { candidate: RTCIceCandidateInit } | { music: string | null; plugin?: string | null };

/**
 * A signal between two pages.
 *
 * - `items`: what a connection says, numbered. `link` names the sender's connection,
 *   `from` is the number of the first item, and `ack` how many of the other side's items
 *   this side has taken. Every signal carries everything not yet acknowledged, and is sent
 *   again until it is: one that is lost, or arrives twice or late, changes nothing.
 * - `bye`: the connection (or, with no `link`, any) is over.
 * - `want` (voice): from the one of a pair who does not make the connection, to the one
 *   who does: "I am in the room; the newest connection of yours I have is `seen`" (null:
 *   none), and with `redo` "and it does not work".
 */
type Signal =
  | { kind: 'voice' | 'tunnel'; room: string; link: string; from: number; ack: number; items: Item[] }
  | { kind: 'voice' | 'tunnel'; room: string; link?: string; bye: true }
  | { kind: 'voice'; room: string; want: true; seen: string | null; redo?: boolean };

function isItem(i: unknown): i is Item {
  if (!i || typeof i !== 'object') return false;
  const o = i as Record<string, unknown>;
  if ('description' in o) {
    const d = o.description as Record<string, unknown> | null;
    return !!d && typeof d === 'object' && ['offer', 'answer', 'pranswer', 'rollback'].includes(d.type as string);
  }
  if ('candidate' in o) return !!o.candidate && typeof o.candidate === 'object';
  if ('music' in o) return (o.music === null || typeof o.music === 'string') && (o.plugin === undefined || o.plugin === null || typeof o.plugin === 'string');
  return false;
}

/** Whether what a friend sent has the shape of a signal; anything else is ignored. */
function isSignal(data: unknown): data is Signal {
  if (!data || typeof data !== 'object') return false;
  const s = data as Record<string, unknown>;
  if ((s.kind !== 'voice' && s.kind !== 'tunnel') || typeof s.room !== 'string') return false;
  if (s.link !== undefined && (typeof s.link !== 'string' || s.link.length > 40)) return false;
  if ('items' in s) {
    const whole = (n: unknown) => typeof n === 'number' && Number.isInteger(n) && n >= 0;
    return typeof s.link === 'string' && whole(s.from) && whole(s.ack) && Array.isArray(s.items) && s.items.length <= MOST_ITEMS && s.items.every(isItem);
  }
  if ('want' in s) return s.kind === 'voice' && s.want === true && (s.seen === null || typeof s.seen === 'string') && (s.redo === undefined || typeof s.redo === 'boolean');
  return s.bye === true;
}

/**
 * Whether `peer` belongs in `room`: a member of its group, the friend of a two-person
 * call, or (for our own tunnel) a member of the group it was offered to. The page sets
 * it from what it knows of the groups (see app.svelte.ts).
 */
export type MayConnect = (peer: string, room: string) => boolean;

/** How long a packet takes to the other end of a connection and back, in milliseconds, as
 *  the connection last measured it (it asks every few seconds by itself); null until it has. */
async function roundTrip(pc: RTCPeerConnection): Promise<number | null> {
  try {
    let found: number | null = null;
    (await pc.getStats()).forEach((s) => {
      if (s.type === 'candidate-pair' && s.nominated && s.state === 'succeeded' && typeof s.currentRoundTripTime === 'number') found = Math.round(s.currentRoundTripTime * 1000);
    });
    return found;
  } catch {
    return null;
  }
}

/** The channel a connection's own signals travel on once it stands: negotiated, the same number on both sides. */
const SIGNAL_CHANNEL = 100;
/** The most items one signal carries; the rest follow once those are acknowledged. */
const MOST_ITEMS = 48;
/** How long after a signal went without being acknowledged it goes again: longer each time, up to the last. */
const RESEND_MS = [700, 1200, 2000, 3000];
/** Sent this many times with no answer at all, a signal is not sent again until there is something new to say. */
const RESEND_MOST = 12;
/** While a connection does not stand, each side says so this often: the other side's signals may only be able to come back in the answer. */
const BEAT_MS = 3000;
/** Not for longer than this after the connection was made or last stood. */
const BEAT_FOR_MS = 45_000;

/**
 * One connection, with perfect negotiation (the higher ID is polite), and signals that
 * arrive: what it says to the other side is numbered and kept until the other side says
 * it has it, and is sent again until then, as friends' sealed messages (`rtc_send`, which
 * finds a way: straight, through someone both know, or back in the answer to the other
 * side's next signal) or, once the connection stands, on a channel of the connection itself.
 */
class Link {
  pc: RTCPeerConnection;
  /** ICE was restarted once after a failure; the next failure closes the link. */
  restarted = false;
  private makingOffer = false;
  private ignoreOffer = false;
  /** This connection's name in its signals. Voice gives both sides' the same name (the pair's count of connections); else each has its own. */
  readonly id: string;
  /** The other side's name, once it has said one. */
  theirs: string | null = null;
  /** When it was made. */
  readonly made = Date.now();
  private closed = false;
  /** What the other side has not said it has yet; the first of them is number `base`. */
  private out: Item[] = [];
  private base = 0;
  /** How many of the other side's items were taken. */
  private taken = 0;
  /** A sealed message is on its way. */
  private sending = false;
  private again: ReturnType<typeof setTimeout> | null = null;
  private tries = 0;
  private beat: ReturnType<typeof setInterval> | null = null;
  private beatSince = Date.now();
  /** Signals on the connection itself. */
  private wire: RTCDataChannel;
  /** An item that is not the connection's own (voice: `music`). */
  onextra: (item: Item) => void = () => {};

  /** Whether a signal is from another connection than the one this one talks to: the other
   *  side closed that one and made a new one (it failed there, or their app started again). */
  isAnother(s: Signal): boolean {
    return 'link' in s && typeof s.link === 'string' && this.theirs !== null && s.link !== this.theirs;
  }

  constructor(
    readonly peer: string,
    readonly kind: 'voice' | 'tunnel',
    readonly room: string,
    readonly polite: boolean,
    id: string = crypto.randomUUID(),
  ) {
    this.id = id;
    this.pc = new RTCPeerConnection({ iceServers: ice });
    links.add(this);
    this.wire = this.pc.createDataChannel('signal', { negotiated: true, id: SIGNAL_CHANNEL });
    this.wire.onmessage = (e) => {
      if (typeof e.data !== 'string') return;
      try {
        const s: unknown = JSON.parse(e.data);
        if (isSignal(s) && 'items' in s) void this.take(s);
      } catch {
        // Not a signal.
      }
    };
    // What waits goes on the connection itself from now.
    this.wire.onopen = () => this.pump();
    this.pc.onicecandidate = (e) => {
      if (e.candidate) this.say({ candidate: e.candidate.toJSON() });
    };
    this.pc.onnegotiationneeded = async () => {
      try {
        this.makingOffer = true;
        await this.pc.setLocalDescription();
        if (this.pc.localDescription) this.say({ description: this.pc.localDescription.toJSON() });
      } catch (e) {
        console.warn('rtc: offer', e);
      } finally {
        this.makingOffer = false;
      }
    };
    this.pc.addEventListener('connectionstatechange', () => {
      if (this.pc.connectionState === 'connected') this.beatSince = Date.now();
    });
    this.beat = setInterval(() => {
      if (this.closed || this.pc.connectionState === 'connected') return;
      if (Date.now() - this.beatSince > BEAT_FOR_MS) return;
      if (!this.sending && !this.again) this.pump(true);
    }, BEAT_MS);
  }

  /** Says something to the other side: kept, and sent until they have it. */
  say(item: Item) {
    if (this.closed) return;
    this.out.push(item);
    this.tries = 0;
    this.pump();
  }

  /**
   * Sends what the other side has not acknowledged, with how much of theirs was taken.
   * `bare`: also with nothing to say (an acknowledgement, or "still here").
   */
  private pump(bare = false) {
    if (this.closed || this.sending) return;
    if (this.again) clearTimeout(this.again);
    this.again = null;
    if (!this.out.length && !bare) return;
    const signal: Signal = { kind: this.kind, room: this.room, link: this.id, from: this.base, ack: this.taken, items: this.out.slice(0, MOST_ITEMS) };
    const waits = this.out.length > 0;
    const after = () => {
      // Not acknowledged by then: once more, a little later each time, and not for ever.
      if (this.closed || !waits || this.again) return;
      if (this.tries >= RESEND_MOST) return;
      const wait = RESEND_MS[Math.min(this.tries, RESEND_MS.length - 1)];
      this.tries += 1;
      this.again = setTimeout(() => {
        this.again = null;
        this.pump();
      }, wait);
    };
    if (this.wire.readyState === 'open') {
      try {
        this.wire.send(JSON.stringify(signal));
        return after();
      } catch {
        // As a sealed message, then.
      }
    }
    this.sending = true;
    void rtcSend(this.peer, signal)
      .catch((e) => console.warn('rtc: send', e))
      .then(() => {
        this.sending = false;
        // More was said, or something came to acknowledge, while this one was on its way.
        if (this.out.length > signal.items.length || this.taken > signal.ack) this.pump(true);
        else after();
      });
  }

  /** What the other side said, taken one at a time and in the order it came. */
  private taking: Promise<void> = Promise.resolve();
  /** Candidates that came before the description they belong to: added once it is set. */
  private early: RTCIceCandidateInit[] = [];

  /**
   * Takes a signal from the other side. Its items are handled strictly one after another:
   * a candidate often arrives while its description is still being set (or before it),
   * and adding it then fails and loses a way to reach the other side, sometimes the only
   * one. Such candidates wait for their description. Items taken before are skipped.
   */
  take(s: Signal): Promise<void> {
    if (this.closed || !('items' in s)) return this.taking;
    this.theirs = s.link;
    // They have this many of ours.
    const have = s.ack - this.base;
    if (have > 0 && have <= this.out.length) {
      this.out.splice(0, have);
      this.base = s.ack;
      this.tries = 0;
      if (this.again) clearTimeout(this.again);
      this.again = null;
      // What did not fit in the last one.
      if (this.out.length) this.pump();
    }
    this.taking = this.taking
      .then(async () => {
        let fresh = false;
        for (let i = 0; i < s.items.length; i++) {
          const n = s.from + i;
          if (n < this.taken) continue;
          // One before it is missing (a signal from before the ones this side has seen): the next brings it.
          if (n > this.taken || this.closed) break;
          this.taken += 1;
          fresh = true;
          await this.handle(s.items[i]);
        }
        if (fresh) this.pump(true);
      })
      .catch((e) => console.warn('rtc: signal', e));
    return this.taking;
  }

  private async handle(item: Item) {
    if ('description' in item) {
      const offerCollision = item.description.type === 'offer' && (this.makingOffer || this.pc.signalingState !== 'stable');
      this.ignoreOffer = !this.polite && offerCollision;
      if (this.ignoreOffer) return;
      try {
        await this.pc.setRemoteDescription(item.description);
      } catch (e) {
        console.warn('rtc: description', e);
        return;
      }
      for (const candidate of this.early.splice(0)) await this.add(candidate);
      if (item.description.type === 'offer') {
        await this.pc.setLocalDescription();
        if (this.pc.localDescription) this.say({ description: this.pc.localDescription.toJSON() });
      }
    } else if ('candidate' in item) {
      if (!this.pc.remoteDescription) {
        // At most a connection's worth: more than that is not one side's candidates.
        if (this.early.length < 64) this.early.push(item.candidate);
        return;
      }
      await this.add(item.candidate);
    } else this.onextra(item);
  }

  private async add(candidate: RTCIceCandidateInit) {
    try {
      await this.pc.addIceCandidate(candidate);
    } catch (e) {
      // One that belongs to an offer we ignored, or to a description since replaced.
      if (!this.ignoreOffer) console.warn('rtc: candidate', e);
    }
  }

  /**
   * The connection failed. The first time, the servers are fetched again (a friend's
   * relay may have appeared) and ICE is restarted with them: the new offer goes out
   * through onnegotiationneeded, as any offer does. Whether that was done; false means
   * it had already been tried, and the link is for closing.
   */
  async retry(): Promise<boolean> {
    if (this.restarted || this.closed) return false;
    this.restarted = true;
    this.beatSince = Date.now();
    await refreshIce();
    try {
      this.pc.setConfiguration({ iceServers: ice });
      this.pc.restartIce();
    } catch (e) {
      console.warn('rtc: restart', e);
      return false;
    }
    return true;
  }

  close(sayBye: boolean) {
    if (this.closed) return;
    this.closed = true;
    links.delete(this);
    if (this.again) clearTimeout(this.again);
    if (this.beat) clearInterval(this.beat);
    this.again = this.beat = null;
    if (sayBye) void rtcSend(this.peer, { kind: this.kind, room: this.room, link: this.id, bye: true } satisfies Signal).catch((e) => console.warn('rtc: send', e));
    this.pc.close();
  }
}

// The servers Rust knows of: fetched once the page loads, and again whenever Rust says
// they changed (a friend's relay came or went), when every open connection gets them.
if (isTauri()) {
  void refreshIce().then(applyIce);
  void listen<IceServer[]>('ice-servers', (e) => {
    iceGeneration += 1;
    ice = e.payload;
    applyIce();
  });
}

// ---------------------------------------------------------------------------------
// Voice

export interface VoiceSettings {
  input: string | null;
  output: string | null;
  /** 0 to 2. */
  inputGain: number;
  /** Per person, 0 to 2. */
  volumes: Record<string, number>;
  /** Per person, 0 to 2: the app audio they share. */
  musicVolumes: Record<string, number>;
  /** Per person: the app audio they share is muted here. */
  musicMuted: Record<string, boolean>;
  noiseSuppression: boolean;
  /** The noise suppressor: a plugin's part (`<plugin>/<part>`, role voice.noise-suppressor), or null for the built-in. */
  suppressor: string | null;
  /** The microphone's own values for each plugin suppressor it has had, by part, then key. */
  suppressorValues: Record<string, Record<string, number>>;
  echoCancellation: boolean;
  /** The app audio others share is turned down here while someone talks. */
  duck: boolean;
  /** By how much, 0 (not at all) to 1 (to nothing). */
  duckAmount: number;
  /** Voices are evened out: each person's voice is brought to one loudness by itself
   *  (`public/leveler.js`), before the volume set for them here. */
  leveling: boolean;
  /** Per person, 0.05 to 5: the gain that evened their voice out last, taken up again in the next call. */
  levels: Record<string, number>;
  /** Per person, 0 to 5: their voice's gain set by hand, which takes the place of the
   *  evening out for them. No entry: evened out by itself. */
  manual: Record<string, number>;
  /** A microphone that is plugged in becomes the call's at once (`lib/devices.svelte.ts`); off: the user is asked. */
  autoInput: boolean;
  /** The same for speakers or headphones. */
  autoOutput: boolean;
}

const SETTINGS_KEY = 'aw.voice';
const STUDIO_LINK_KEY = 'aw.studio.linkMute';

export function loadVoiceSettings(): VoiceSettings {
  const fallback: VoiceSettings = { autoInput: false, autoOutput: false, input: null, output: null, inputGain: 1, volumes: {}, musicVolumes: {}, musicMuted: {}, noiseSuppression: true, suppressor: null, suppressorValues: {}, echoCancellation: true, duck: false, duckAmount: 0.6, leveling: true, levels: {}, manual: {} };
  try {
    return { ...fallback, ...JSON.parse(localStorage.getItem(SETTINGS_KEY) ?? '{}') };
  } catch {
    return fallback;
  }
}

export function saveVoiceSettings(s: VoiceSettings) {
  try {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify(s));
  } catch {
    /* kept in memory only */
  }
}

/** One stream from someone: their voice, or the app audio they share. */
interface Input {
  /** Keeps the stream flowing (it plays through Web Audio, for volumes above 100%). */
  audio: HTMLAudioElement;
  /** The stream as Web Audio reads it; disconnected when the person goes. */
  src: MediaStreamAudioSourceNode;
  /** What evens the voice out, once its code has loaded; before the volume. */
  leveler: AudioWorkletNode | null;
  /** The listener's volume for this person. */
  gain: GainNode;
  /** After the volume: a voice turned up five times over does not clip. */
  limiter: DynamicsCompressorNode;
  analyser: AnalyserNode;
}

interface Remote {
  link: Link;
  /** Which of the pair's connections this is: the maker's count (the link's name, as a number). */
  epoch: number;
  /** When it last stood, or was found not to; null while it has not stood yet. */
  stoodAt: number | null;
  downAt: number | null;
  /** Their streams, by stream ID. */
  inputs: Map<string, Input>;
  /** Which of their streams is the app audio they share, as they said. */
  musicId: string | null;
  /** Our app audio to them: the sender, and the stream ID they know it by. */
  musicSender: RTCRtpSender | null;
  musicSid: string | null;
  /** The share part that goes with their app audio, as they said. */
  musicPlugin: string | null;
  /** Plugins' packets to and from them (`plugin-share.svelte.ts`), on this connection. */
  data: RTCDataChannel;
  /** Game share (`gameShare.svelte.ts`): what a host says of its share. */
  game: RTCDataChannel;
  /** Game share: what is pressed here, to the host. Never waits for a lost packet. */
  input: RTCDataChannel;
  /** Plugins' games (`gameApps.svelte.ts`): what a host says of its game, and the pages' packets. */
  apps: RTCDataChannel;
  /** What waits to go out on `apps`, in order, and how many bytes that is. */
  appsWaiting: (string | Uint8Array)[];
  appsBytes: number;
}

/** The plugin data channel: negotiated, with the same number on both sides. */
const PLUGIN_CHANNEL = 7;
/** Game share's two, made the same way. */
const GAME_CHANNEL = 8;
const INPUT_CHANNEL = 9;
/** Plugins' games, made the same way. */
const APPS_CHANNEL = 10;
/** A game's packets are handed to the connection while it holds less than this, and wait here beyond it. */
const APPS_ROOM = 1 << 20;
const APPS_LOW = 1 << 18;
/** What may wait for one person, at most: a page that sends faster than the line takes it is dropped from, not kept for ever. */
export const APPS_MOST = 64 << 20;

/** A connection that has not stood this long after it was made is made again; longer each time in a row. */
const STAND_MS = [20_000, 25_000, 40_000, 60_000];
/** One that stood and went has this long to come back by itself (the browser, then one ICE restart). */
const BACK_MS = 12_000;
/** The maker leaves a connection this long before a request makes it make another. */
const SETTLE_MS = 5000;
/** The one who does not make the connection asks for it this often while it has none that works. */
const WANT_MS = 3000;
/** After a goodbye the maker waits this long before making a new connection unasked (presence is behind for a moment). */
const GONE_MS = 10_000;

/** An app's audio is counted as sounding above this level. */
const MUSIC_LEVEL = 0.01;
/** Shared audio stays turned down this long after the last word, so it does not pump between words. */
const DUCK_HOLD_MS = 700;
/** How fast it goes down and comes back (time constants, in seconds). */
const DUCK_DOWN_S = 0.06;
const DUCK_UP_S = 0.25;
/** The waveform's range: this many dB and below is nothing, the top is a full bar. */
const WAVE_FLOOR_DB = -80;
const WAVE_TOP_DB = -16;
/** The lowest and highest notes the waveform shows. */
const WAVE_LOW_HZ = 170;
const WAVE_TOP_HZ = 14_000;
/** Fine enough that the lowest of twenty bands is a few bins wide (12 Hz each at 48 kHz). */
const WAVE_FFT = 4096;

class Voice {
  me = '';
  room: string | null = null;
  settings = loadVoiceSettings();
  /** The microphone that is open. */
  private mic: Microphone | null = null;
  private sent: MediaStream | null = null;
  private ctx: AudioContext | null = null;
  private localAnalyser: AnalyserNode | null = null;
  /** The microphone's level control, and every node between it and what is sent. */
  private micGain: GainNode | null = null;
  private micNodes: AudioNode[] = [];
  private remotes = new Map<string, Remote>();
  /** Who is in the room with us, as the page last said. */
  private wanted = new Set<string>();
  /** The newest connection made for each person here (we make them): the next one's number is higher. */
  private epochs = new Map<string, number>();
  /** How many in a row did not stand, by person. */
  private failures = new Map<string, number>();
  /** When we last asked each person for a connection, and when each said goodbye. */
  private asked = new Map<string, number>();
  private gone = new Map<string, number>();
  private tending: ReturnType<typeof setInterval> | null = null;
  private muted = false;
  private deafened = false;
  /** The Studio's microphone is muted with the voice chat's (Settings, Studio, Audio). On unless switched off. */
  private studioLink = localStorage.getItem(STUDIO_LINK_KEY) !== '0';
  /** Who is talking now (by level), checked a few times a second. */
  speaking = new Set<string>();
  onspeaking: (ids: Set<string>) => void = () => {};
  /** The app whose audio we share (its exe), or null; and which running copy of it. */
  sharedApp: string | null = null;
  sharedPid: number | null = null;
  /** The share part whose details and controls go with the app audio we share. */
  sharedPlugin: string | null = null;
  /** Plugins' packets from someone in the call, and when someone's channel for them opens. */
  onplugin: (from: string, bytes: Uint8Array) => void = () => {};
  onpeer: (peer: string) => void = () => {};
  /** Who shares app audio with a plugin's share part going with it (by person). */
  onplugins: (m: Map<string, string>) => void = () => {};
  /** Game share: what a host in the call says of its share, and when someone's channel for it opens. */
  ongame: (from: string, text: string) => void = () => {};
  ongamepeer: (peer: string) => void = () => {};
  /** The connection to someone in the call ended. */
  ongone: (peer: string) => void = () => {};
  /** Plugins' games: what came from someone in the call, when someone's channel for it opens, and when their connection ended. */
  onapp: (from: string, data: string | ArrayBuffer) => void = () => {};
  onapppeer: (peer: string) => void = () => {};
  onappgone: (peer: string) => void = () => {};
  /** A connection of the call stood up, failed or went: who is in the call is looked at again. */
  onlinks: () => void = () => {};

  /** Whether the call's connection to someone stands now. */
  linked(peer: string): boolean {
    return this.remotes.get(peer)?.link.pc.connectionState === 'connected';
  }
  /** This PC shares a game: input packets from the call go to the back end as they come (it lets in only who the host switched on). */
  takesInput = false;
  /** Shared audio is turned down now (someone talks), and until when at least. */
  private ducked = false;
  private duckUntil = 0;
  private spectrum = new Float32Array(0);
  /** Who shares an app's audio now (we too), and whether it sounds. */
  music = new Map<string, boolean>();
  onmusic: (m: Map<string, boolean>) => void = () => {};
  private musicOut: MediaStreamAudioDestinationNode | null = null;
  private musicBus: GainNode | null = null;
  private musicAnalyser: AnalyserNode | null = null;
  /** When the next packet of the app's audio starts, on the audio clock. */
  private musicNext = 0;
  onerror: (message: string) => void = () => {};
  /** Who may connect to us in a room; set by startRtc. */
  allow: MayConnect = () => true;
  private timer: ReturnType<typeof setInterval> | null = null;

  private context(): AudioContext {
    if (!this.ctx) {
      // The rate the microphone's noise suppression works at.
      this.ctx = new AudioContext({ sampleRate: MIC_RATE });
      void this.applyOutput();
      this.levelerReady = this.ctx.audioWorklet.addModule('/leveler.js').then(
        () => true,
        (e) => (console.warn('rtc: the leveler did not load', e), false),
      );
    }
    return this.ctx;
  }

  /** Whether the code that evens voices out has loaded into the audio context. */
  private levelerReady: Promise<boolean> = Promise.resolve(false);
  /** The gain each person's voice is evened out with now (1: as it comes), as their leveler last said. */
  private leveled = new Map<string, number>();
  private levelsSaved = 0;

  /** The gain that evens `peer`'s voice out now, or null while nothing does (off, or not in the call). */
  levelOf(peer: string): number | null {
    if (!this.settings.leveling) return null;
    return this.leveled.get(peer) ?? null;
  }

  /** Voices are evened out, or left as they come. Switched off, every level goes back
   *  to 100% and what was kept for each person is forgotten: on again, it starts anew. */
  private levelingChanged() {
    if (!this.settings.leveling) {
      this.settings.levels = {};
      this.leveled.clear();
      saveVoiceSettings(this.settings);
      for (const r of this.remotes.values()) for (const input of r.inputs.values()) input.leveler?.port.postMessage({ reset: true });
    }
    for (const id of this.remotes.keys()) this.applyVolume(id);
  }

  /** Puts a leveler between someone's stream and their volume, once its code is there. */
  private async level(peer: string, r: Remote, input: Input) {
    if (!(await this.levelerReady) || !this.ctx || this.remotes.get(peer) !== r || ![...r.inputs.values()].includes(input)) return;
    const node = new AudioWorkletNode(this.ctx, 'aw-leveler', { processorOptions: { gain: this.settings.levels[peer], on: false } });
    node.port.onmessage = (e: MessageEvent<{ gain: number }>) => {
      // Only a voice is evened out, and only its gain is kept.
      if (typeof e.data?.gain !== 'number' || this.remotes.get(peer) !== r || [...r.inputs].find(([, i]) => i === input)?.[0] === r.musicId) return;
      this.leveled.set(peer, e.data.gain);
      const kept = this.settings.levels[peer] ?? 1;
      // Kept for the next call when it has moved by a dB or so, and not more often than every few seconds.
      if (Math.abs(Math.log10(e.data.gain / kept)) > 0.05 && Date.now() - this.levelsSaved > 5000) {
        this.levelsSaved = Date.now();
        this.settings.levels[peer] = Math.round(e.data.gain * 1000) / 1000;
        saveVoiceSettings(this.settings);
      }
    };
    input.leveler = node;
    input.src.disconnect(input.gain);
    input.src.connect(node).connect(input.gain);
    this.applyVolume(peer);
  }

  private async applyOutput() {
    const ctx = this.ctx as (AudioContext & { setSinkId?: (id: string) => Promise<void> }) | null;
    if (ctx?.setSinkId) await ctx.setSinkId(this.settings.output ?? '').catch(() => {});
  }

  /** No microphone could start: in the room, muted, hearing the others. */
  noMic: string | null = null;

  /** Joins a voice channel: the microphone starts. Without one (none plugged in, or
   *  it could not start) the room is joined anyway, muted, and the message says so:
   *  the caller shows it and keeps the mute on. */
  async join(room: string): Promise<string | null> {
    if (this.room === room) return this.noMic;
    this.leave();
    this.room = room;
    this.noMic = null;
    try {
      await this.startMic();
    } catch (e) {
      // Left (or gone to another channel) while the microphone was starting.
      if (this.room !== room) return null;
      this.noMic = `The microphone could not start: ${e instanceof Error ? e.message || e.name : e}. You are in the channel muted and can hear the others.`;
      this.muted = true;
      this.tellMute();
    }
    if (this.room !== room) return null;
    this.timer = setInterval(() => this.levels(), 150);
    this.tending = setInterval(() => this.tend(), 1000);
    return this.noMic;
  }

  private async startMic() {
    const s = this.settings;
    const room = this.room;
    const ctx = this.context();
    const open = (device: string | null) => openMicrophone(ctx, { device, noiseSuppression: s.noiseSuppression, suppressor: suppressorChoice(s), echoCancellation: s.echoCancellation });
    // The microphone chosen in Settings, or Windows' own if that one is gone (unplugged).
    const mic = await open(s.input).catch((e) => {
      if (!s.input) throw e;
      return open(null);
    });
    // The call was left, or another joined, while Windows was asked: this microphone is
    // for a call that is no more.
    if (this.room !== room) {
      mic.close();
      return;
    }
    // The microphone before this one goes, with its nodes.
    this.mic?.close();
    this.mic = mic;
    for (const node of this.micNodes) node.disconnect();
    if (mic.problem) this.onerror(mic.problem);
    mic.onproblem = (message) => this.mic === mic && this.onerror(message);
    // There is a microphone now, whatever went wrong before: unmuting works again.
    this.noMic = null;
    // The input level goes through a gain node; what is sent comes out of it.
    const src = mic.out;
    const gain = ctx.createGain();
    gain.gain.value = s.inputGain;
    const analyser = ctx.createAnalyser();
    analyser.fftSize = 512;
    const dest = ctx.createMediaStreamDestination();
    src.connect(gain).connect(dest);
    gain.connect(analyser);
    this.micNodes = [gain, analyser];
    this.micGain = gain;
    this.localAnalyser = analyser;
    const old = this.sent;
    this.sent = dest.stream;
    this.applyMute();
    for (const r of this.remotes.values()) this.attach(r.link, old);
  }

  private attach(link: Link, old: MediaStream | null) {
    const track = this.sent?.getAudioTracks()[0];
    if (!track) return;
    const music = this.remotes.get(link.peer)?.musicSender;
    const sender = link.pc.getSenders().find((x) => x !== music && (x.track?.kind === 'audio' || (old && x.track && old.getTracks().includes(x.track))));
    if (sender) void sender.replaceTrack(track);
    else link.pc.addTrack(track, this.sent!);
  }

  // ---- Share Audio

  /**
   * Shares `exe`'s sound with everyone in the room, in place of any other app's. Rust
   * sends it as 48 kHz stereo samples, which are played into a stream of their own.
   */
  async shareAudio(exe: string, pid: number | null = null, plugin: string | null = null): Promise<void> {
    if (!this.room) throw new Error('Join a voice channel first.');
    this.sharedPlugin = plugin;
    if (!isTauri()) {
      // The browser preview: shown as shared, with a made-up tune no one hears, so its
      // waveform has something to follow.
      await this.stopAudio();
      const ctx = this.context();
      const bus = ctx.createGain();
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 512;
      bus.connect(analyser);
      for (const [hz, beat] of [[110, 2], [440, 3.1], [1760, 4.3], [5200, 1.3]]) {
        const tone = ctx.createOscillator();
        const swell = ctx.createOscillator();
        const level = ctx.createGain();
        tone.frequency.value = hz;
        swell.frequency.value = beat;
        level.gain.value = 0.15;
        swell.connect(level.gain);
        tone.connect(level).connect(bus);
        tone.start();
        swell.start();
      }
      this.musicBus = bus;
      this.musicAnalyser = analyser;
      this.sharedApp = exe;
      this.sharedPid = pid;
      void ctx.resume();
      this.levels();
      return;
    }
    const ctx = this.context();
    const out = ctx.createMediaStreamDestination();
    const bus = ctx.createGain();
    const analyser = ctx.createAnalyser();
    analyser.fftSize = 512;
    bus.connect(out);
    bus.connect(analyser);
    const packets = new Channel<ArrayBuffer | number[]>();
    packets.onmessage = (m) => {
      if (this.musicOut !== out) return;
      const bytes = toBytes(m);
      // An empty message: the capture ended (the app closed).
      if (!bytes.byteLength) return void this.stopAudio();
      this.playMusic(bytes, bus);
    };
    await invoke('share_audio_start', { exe, pid, out: packets });
    this.musicOut = out;
    this.musicBus = bus;
    this.musicAnalyser = analyser;
    this.musicNext = 0;
    this.sharedApp = exe;
    this.sharedPid = pid;
    void ctx.resume();
    // To everyone connected now; who connects later gets it once their connection stands.
    for (const r of this.remotes.values()) if (r.link.pc.connectionState === 'connected') this.attachMusic(r);
    this.levels();
  }

  /** One packet of the app's audio, queued right after the one before. */
  private playMusic(bytes: Uint8Array, bus: GainNode) {
    const ctx = this.context();
    const samples = new Float32Array(bytes.slice().buffer);
    const frames = samples.length >> 1;
    if (!frames) return;
    const buffer = ctx.createBuffer(2, frames, 48_000);
    const left = buffer.getChannelData(0);
    const right = buffer.getChannelData(1);
    for (let i = 0; i < frames; i++) {
      left[i] = samples[2 * i];
      right[i] = samples[2 * i + 1];
    }
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(bus);
    // A little ahead of the clock, so packets that come unevenly still join up; after
    // silence, or when it drifted far ahead, it starts again from there.
    const now = ctx.currentTime;
    if (this.musicNext < now + 0.005 || this.musicNext > now + 0.3) this.musicNext = now + 0.04;
    source.start(this.musicNext);
    this.musicNext += frames / 48_000;
  }

  /** Gives a connection our app audio (or nothing, once it stopped), and says which stream it is. */
  private attachMusic(r: Remote) {
    const track = this.musicOut?.stream.getAudioTracks()[0] ?? null;
    if (!track && !r.musicSender) return;
    try {
      if (r.musicSender) void r.musicSender.replaceTrack(track);
      else if (track) {
        // Told first, so they know the stream for what it is when it arrives.
        r.musicSid = this.musicOut!.stream.id;
        r.musicSender = r.link.pc.addTrack(track, this.musicOut!.stream);
      }
    } catch (e) {
      console.warn('rtc: share audio', e);
      return;
    }
    r.link.say({ music: track ? r.musicSid : null, plugin: track ? this.sharedPlugin : null });
  }

  async stopAudio(): Promise<void> {
    if (!this.sharedApp) return;
    this.sharedApp = null;
    this.sharedPid = null;
    this.sharedPlugin = null;
    this.musicOut?.stream.getTracks().forEach((t) => t.stop());
    this.musicBus?.disconnect();
    this.musicOut = null;
    this.musicBus = null;
    this.musicAnalyser = null;
    for (const r of this.remotes.values()) this.attachMusic(r);
    if (isTauri()) await invoke('share_audio_stop').catch(() => {});
    this.levels();
  }

  /** We make the connection to `peer` (the lower ID does); else they do, and we ask. */
  private makes(peer: string): boolean {
    return this.me < peer;
  }

  /** Who is in the room now: connections to those who left go, and the rest are seen to (`tend`). */
  reconcile(participants: string[]) {
    if (!this.room) return;
    this.wanted = new Set(participants.filter((p) => p !== this.me));
    for (const [id, r] of this.remotes) {
      if (!this.wanted.has(id)) this.drop(id, r);
    }
    for (const map of [this.failures, this.asked, this.gone]) for (const id of map.keys()) if (!this.wanted.has(id)) map.delete(id);
    this.tend();
  }

  /**
   * Once a second in a call, and whenever who is in it changes: everyone in the room has
   * a connection that stands, or one on its way. The maker makes one where there is none,
   * and another where one did not stand in time; the other side asks until it has one
   * that works.
   */
  private tend() {
    // Not while a connection is being put in another's place: what is told of the old one going comes back here.
    if (!this.room || this.swapping) return;
    const now = Date.now();
    for (const id of [...this.wanted]) {
      const r = this.remotes.get(id);
      const state = r?.link.pc.connectionState;
      if (r && state === 'connected') {
        if (r.downAt !== null || r.stoodAt === null) r.stoodAt = now;
        r.downAt = null;
        // Stood for a while: the next trouble starts counting from nothing.
        if (now - r.stoodAt > 10_000) this.failures.delete(id);
        continue;
      }
      if (r && r.stoodAt !== null && r.downAt === null) r.downAt = now;
      // Too long: never stood since it was made, or went and did not come back.
      const late = !!r && (r.downAt !== null ? now - r.downAt > BACK_MS : now - r.link.made > STAND_MS[Math.min(this.failures.get(id) ?? 0, STAND_MS.length - 1)]);
      if (this.makes(id)) {
        if (!r) {
          if (now - (this.gone.get(id) ?? 0) > GONE_MS) this.make(id);
        } else if (late) {
          this.failures.set(id, (this.failures.get(id) ?? 0) + 1);
          this.make(id);
        }
      } else if ((!r || late) && now - (this.asked.get(id) ?? 0) >= WANT_MS) {
        this.asked.set(id, now);
        void rtcSend(id, { kind: 'voice', room: this.room, want: true, seen: r ? r.link.id : null, redo: late || undefined } satisfies Signal).catch(() => {});
      }
    }
  }

  private swapping = false;

  /** Ends the connection to `peer`, if there is one, for another that is made right after. */
  private replace(peer: string) {
    const before = this.remotes.get(peer);
    if (!before) return;
    this.swapping = true;
    try {
      this.drop(peer, before);
    } finally {
      this.swapping = false;
    }
  }

  /** Makes the pair's next connection to `peer`, in place of any before it. */
  private make(peer: string) {
    this.replace(peer);
    const epoch = Math.max(Date.now(), (this.epochs.get(peer) ?? 0) + 1);
    this.epochs.set(peer, epoch);
    this.gone.delete(peer);
    this.connect(peer, epoch);
  }

  /** Ends the connection to someone and lets go of what played them: the audio elements
   *  and Web Audio nodes would otherwise stay for as long as the app runs. */
  private drop(id: string, r: Remote, bye = false) {
    r.link.close(bye);
    if (this.remotes.get(id) === r) {
      this.remotes.delete(id);
      this.leveled.delete(id);
    }
    this.ongone(id);
    this.onappgone(id);
    this.onlinks();
    for (const input of r.inputs.values()) {
      input.src.disconnect();
      input.leveler?.disconnect();
      input.gain.disconnect();
      input.limiter.disconnect();
      input.analyser.disconnect();
      input.audio.srcObject = null;
    }
    r.inputs.clear();
    if (r.musicPlugin) this.onplugins(this.musicPlugins());
  }

  private connect(peer: string, epoch: number): Remote {
    const link = new Link(peer, 'voice', this.room!, this.me > peer, String(epoch));
    // Both sides make it with the same number, so neither waits for the other to offer it.
    const data = link.pc.createDataChannel('plugin', { negotiated: true, id: PLUGIN_CHANNEL });
    data.binaryType = 'arraybuffer';
    data.onmessage = (e) => {
      if (e.data instanceof ArrayBuffer) this.onplugin(peer, new Uint8Array(e.data));
    };
    data.onopen = () => this.onpeer(peer);
    const game = link.pc.createDataChannel('game', { negotiated: true, id: GAME_CHANNEL });
    game.onmessage = (e) => {
      if (typeof e.data === 'string') this.ongame(peer, e.data);
    };
    game.onopen = () => this.ongamepeer(peer);
    // Input is only good now: a packet lost is not sent again, and none waits for another.
    const input = link.pc.createDataChannel('input', { negotiated: true, id: INPUT_CHANNEL, ordered: false, maxRetransmits: 0 });
    input.binaryType = 'arraybuffer';
    input.onmessage = (e) => {
      if (this.takesInput && e.data instanceof ArrayBuffer) inputIn.push(peer, new Uint8Array(e.data));
    };
    const apps = link.pc.createDataChannel('apps', { negotiated: true, id: APPS_CHANNEL });
    apps.binaryType = 'arraybuffer';
    apps.bufferedAmountLowThreshold = APPS_LOW;
    apps.onmessage = (e) => {
      if (typeof e.data === 'string' || e.data instanceof ArrayBuffer) this.onapp(peer, e.data);
    };
    apps.onopen = () => this.onapppeer(peer);
    const r: Remote = { link, epoch, stoodAt: null, downAt: null, inputs: new Map(), musicId: null, musicSender: null, musicSid: null, musicPlugin: null, data, game, input, apps, appsWaiting: [], appsBytes: 0 };
    apps.onbufferedamountlow = () => this.pumpApps(r);
    // Which of their streams is the app audio they share, as they say.
    link.onextra = (item) => {
      if (!('music' in item) || this.remotes.get(peer) !== r) return;
      r.musicId = item.music;
      r.musicPlugin = item.music ? (item.plugin ?? null) : null;
      this.onplugins(this.musicPlugins());
      this.applyVolume(peer);
      this.levels();
    };
    link.pc.ontrack = (e) => {
      const stream = e.streams[0] ?? new MediaStream([e.track]);
      if (r.inputs.has(stream.id)) return;
      const audio = new Audio();
      audio.autoplay = true;
      audio.muted = true; // played through Web Audio (volumes above 100%), kept alive here
      audio.srcObject = stream;
      const ctx = this.context();
      const src = ctx.createMediaStreamSource(stream);
      const gain = ctx.createGain();
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 512;
      src.connect(analyser);
      // The stream, evened out (a voice: `level`), then at the listener's volume, then
      // kept from clipping: a hard limit just under full scale, fast in and out.
      const limiter = ctx.createDynamicsCompressor();
      limiter.threshold.value = -2;
      limiter.knee.value = 0;
      limiter.ratio.value = 20;
      limiter.attack.value = 0.002;
      limiter.release.value = 0.08;
      src.connect(gain).connect(limiter).connect(ctx.destination);
      // Their voice, or (by what they said, before or after) the app audio they share.
      const input: Input = { audio, src, leveler: null, gain, limiter, analyser };
      r.inputs.set(stream.id, input);
      void this.level(peer, r, input);
      this.applyVolume(peer);
      void ctx.resume();
    };
    link.pc.onconnectionstatechange = () => {
      // Our app audio joins a connection once it stands: a track added while the first
      // offer and answer were still crossing did not always reach the other side. From
      // here it is the same step as starting to share with someone already connected.
      if (link.pc.connectionState === 'connected') this.attachMusic(r);
      this.onlinks();
      // 'disconnected' is left alone: the browser recovers by itself, and fails if it
      // cannot. A failure gets one ICE restart; a connection that still does not stand
      // after that is made again (`tend`).
      if (link.pc.connectionState === 'failed') void link.retry();
    };
    this.remotes.set(peer, r);
    this.attach(link, null);
    return r;
  }

  /** A signal from someone for this room. */
  async take(from: string, s: Signal) {
    if (this.room === null || s.room !== this.room) return;
    const r = this.remotes.get(from);
    if ('bye' in s) {
      // A goodbye from a connection before the one we have now says nothing of this one.
      if (r && (s.link === undefined || s.link === r.link.id)) {
        this.gone.set(from, Date.now());
        this.drop(from, r);
      }
      return;
    }
    // Only someone who belongs in the room, and whose own state says they are in it now,
    // gets a connection (and our microphone): being in the group is not enough to listen.
    // They go on asking, or we go on offering, so it comes about once we know they are in.
    if (!this.allow(from, this.room) || !this.wanted.has(from)) return;
    if ('want' in s) {
      // They ask the maker. One made a moment ago is on its way to them: it is left to arrive.
      if (!this.makes(from)) return;
      if (!r) return this.make(from);
      if (Date.now() - r.link.made < SETTLE_MS) return;
      if (s.seen !== r.link.id || s.redo) this.make(from);
      return;
    }
    if (!('items' in s)) return;
    const epoch = Number(s.link);
    if (!Number.isFinite(epoch)) return;
    if (this.makes(from)) {
      // Only the connection we made last counts.
      if (r && s.link === r.link.id) await r.link.take(s);
      return;
    }
    // They make the connections: the newest is the one, and anything older is ignored
    // (unless ours never stood and theirs counts from an earlier number: their clock was set back).
    if (r && epoch === r.epoch) return void (await r.link.take(s));
    if (r && epoch < r.epoch && (r.link.pc.connectionState === 'connected' || Date.now() - r.link.made < STAND_MS[0])) return;
    this.replace(from);
    await this.connect(from, epoch).link.take(s);
  }

  leave() {
    void this.stopAudio();
    // Nothing is made in place of what goes now.
    this.swapping = true;
    try {
      for (const [id, r] of [...this.remotes]) this.drop(id, r, true);
    } finally {
      this.swapping = false;
    }
    this.remotes.clear();
    this.wanted.clear();
    this.failures.clear();
    this.asked.clear();
    this.gone.clear();
    if (this.tending) clearInterval(this.tending);
    this.tending = null;
    this.mic?.close();
    this.mic = null;
    this.sent = null;
    for (const node of this.micNodes) node.disconnect();
    this.micNodes = [];
    this.micGain = null;
    this.localAnalyser = null;
    this.room = null;
    this.ducked = false;
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    this.speaking.clear();
    this.onspeaking(this.speaking);
    if (this.music.size) {
      this.music = new Map();
      this.onmusic(this.music);
    }
    this.onplugins(new Map());
  }

  /** Who shares app audio with a share part going with it, and which part. */
  musicPlugins(): Map<string, string> {
    const out = new Map<string, string>();
    for (const [id, r] of this.remotes) if (r.musicPlugin) out.set(id, r.musicPlugin);
    return out;
  }

  /** Sends a plugin's packet to one person in the call, or to everyone whose channel is open. */
  sendPlugin(to: string | null, bytes: Uint8Array): void {
    for (const [id, r] of this.remotes) {
      if ((to === null || id === to) && r.data.readyState === 'open') {
        try {
          r.data.send(bytes as Uint8Array<ArrayBuffer>);
        } catch (e) {
          console.warn('rtc: plugin packet', e);
        }
      }
    }
  }

  /** Game share: tells one person in the call, or everyone, what this PC's share is now. */
  sendGame(to: string | null, text: string): void {
    for (const [id, r] of this.remotes) {
      if ((to === null || id === to) && r.game.readyState === 'open') {
        try {
          r.game.send(text);
        } catch (e) {
          console.warn('rtc: game share', e);
        }
      }
    }
  }

  /**
   * Plugins' games: messages for one person, in order, all of them or none. They wait here
   * while the connection is full and go as it empties. False when that person's channel is
   * not open, or more than `APPS_MOST` would be waiting for them.
   */
  sendApps(to: string, messages: (string | Uint8Array)[]): boolean {
    const r = this.remotes.get(to);
    if (r?.apps.readyState !== 'open') return false;
    const bytes = messages.reduce((n, m) => n + m.length, 0);
    if (r.appsBytes + bytes > APPS_MOST) return false;
    r.appsWaiting.push(...messages);
    r.appsBytes += bytes;
    this.pumpApps(r);
    return true;
  }

  private pumpApps(r: Remote) {
    while (r.appsWaiting.length && r.apps.readyState === 'open' && r.apps.bufferedAmount < APPS_ROOM) {
      const m = r.appsWaiting.shift()!;
      r.appsBytes -= m.length;
      try {
        if (typeof m === 'string') r.apps.send(m);
        else r.apps.send(m as Uint8Array<ArrayBuffer>);
      } catch (e) {
        console.warn('rtc: game packet', e);
      }
    }
    if (r.apps.readyState !== 'open') {
      r.appsWaiting = [];
      r.appsBytes = 0;
    }
  }

  /** The people in the call whose channel for plugins' games is open. */
  appPeers(): string[] {
    return [...this.remotes].filter(([, r]) => r.apps.readyState === 'open').map(([id]) => id);
  }

  /** Game share: one packet of what is pressed here, to the host. Dropped if it cannot go now. */
  sendInput(to: string, bytes: Uint8Array): void {
    const r = this.remotes.get(to);
    if (r?.input.readyState !== 'open') return;
    try {
      r.input.send(bytes as Uint8Array<ArrayBuffer>);
    } catch {
      // The next packet says it all again.
    }
  }

  /** How far away someone in the call is (`roundTrip`); null when there is no connection to them. */
  latency(peer: string): Promise<number | null> {
    const r = this.remotes.get(peer);
    return r ? roundTrip(r.link.pc) : Promise.resolve(null);
  }

  /** The people in the call whose plugin channel is open. */
  pluginPeers(): string[] {
    return [...this.remotes].filter(([, r]) => r.data.readyState === 'open').map(([id]) => id);
  }

  /** Whether our microphone is muted, and whether we are deafened, as they are now. */
  get isMuted(): boolean {
    return this.muted;
  }

  get isDeafened(): boolean {
    return this.deafened;
  }

  /** Mutes or unmutes; without a microphone the mute stays, and the reason is given. */
  setMuted(m: boolean): string | null {
    if (!m && this.noMic) {
      this.muted = true;
      return this.noMic;
    }
    this.muted = m;
    this.applyMute();
    return null;
  }

  get studioLinked(): boolean {
    return this.studioLink;
  }

  setStudioLinked(on: boolean) {
    this.studioLink = on;
    try {
      localStorage.setItem(STUDIO_LINK_KEY, on ? '1' : '0');
    } catch {
      // Not kept between runs.
    }
    this.tellMute();
  }

  setDeafened(d: boolean) {
    this.deafened = d;
    this.applyMute();
    for (const id of this.remotes.keys()) this.applyVolume(id);
  }

  private applyMute() {
    this.sent?.getAudioTracks().forEach((t) => (t.enabled = !this.muted && !this.deafened));
    this.tellMute();
  }

  /**
   * A voice share's microphone track follows the mute (deafened is muted too), in a call
   * or out of one: nothing said meanwhile is in a stream or a clip. The Studio's
   * microphone does as well while the two are linked, and never while they are not.
   */
  private tellMute() {
    const off = this.muted || this.deafened;
    if (isTauri()) void invoke('set_mic_muted', { muted: off, studio: this.studioLink && off }).catch(() => {});
  }

  /** Sets what is heard of `id`: at once, or (`glide`, in seconds) eased there. */
  private applyVolume(id: string, glide = 0) {
    const r = this.remotes.get(id);
    if (!r) return;
    for (const [stream, input] of r.inputs) {
      const music = stream === r.musicId;
      // A voice is evened out; the app audio someone shares is left as it is.
      const manual = music ? undefined : this.settings.manual[id];
      input.leveler?.port.postMessage({ on: this.settings.leveling && !music && manual === undefined });
      const volumes = music ? this.settings.musicVolumes : this.settings.volumes;
      let v = this.deafened || (music && this.settings.musicMuted[id]) ? 0 : (volumes[id] ?? 1);
      // Set by hand, it stands where the evening out would: before their volume.
      v *= manual ?? 1;
      if (music && this.ducked) v *= 1 - this.settings.duckAmount;
      const gain = input.gain.gain;
      const now = this.ctx?.currentTime ?? 0;
      gain.cancelScheduledValues(now);
      if (glide) gain.setTargetAtTime(v, now, glide);
      else gain.value = v;
    }
  }

  /** Turns shared audio down while anyone talks (we too), and back up a moment after. */
  private duck(talking: boolean) {
    if (talking) this.duckUntil = Date.now() + DUCK_HOLD_MS;
    const down = this.settings.duck && (talking || Date.now() < this.duckUntil);
    if (down === this.ducked) return;
    this.ducked = down;
    for (const id of this.remotes.keys()) this.applyVolume(id, down ? DUCK_DOWN_S : DUCK_UP_S);
  }

  /**
   * The app audio `id` shares as it sounds now: `out.length` bands from low notes to
   * high, each 0 to 1. False: there is none to read.
   */
  musicBands(id: string, out: Float32Array): boolean {
    const r = this.remotes.get(id);
    const analyser = id === this.me ? this.musicAnalyser : r?.musicId ? r.inputs.get(r.musicId)?.analyser : null;
    if (!analyser || !this.ctx) return false;
    if (analyser.fftSize !== WAVE_FFT) analyser.fftSize = WAVE_FFT;
    const bins = analyser.frequencyBinCount;
    if (this.spectrum.length !== bins) this.spectrum = new Float32Array(bins);
    analyser.getFloatFrequencyData(this.spectrum);
    // Bands as wide in notes as each other, from the lowest note shown to the highest.
    const binHz = this.ctx.sampleRate / 2 / bins;
    const ratio = Math.pow(WAVE_TOP_HZ / WAVE_LOW_HZ, 1 / out.length);
    let from = Math.round(WAVE_LOW_HZ / binHz);
    for (let i = 0; i < out.length; i++) {
      const to = Math.max(from + 1, Math.round((WAVE_LOW_HZ * Math.pow(ratio, i + 1)) / binHz));
      let peak = -Infinity;
      for (let b = from; b < to && b < bins; b++) peak = Math.max(peak, this.spectrum[b]);
      out[i] = Math.min(1, Math.max(0, (peak - WAVE_FLOOR_DB) / (WAVE_TOP_DB - WAVE_FLOOR_DB)));
      from = to;
    }
    return true;
  }

  /** How loud the app audio `id` shares is here, 0 to 2. */
  setMusicVolume(id: string, v: number) {
    this.settings.musicVolumes[id] = v;
    saveVoiceSettings(this.settings);
    this.applyVolume(id);
  }

  /** Mutes the app audio `id` shares, here only. */
  setMusicMuted(id: string, muted: boolean) {
    this.settings.musicMuted[id] = muted;
    saveVoiceSettings(this.settings);
    this.applyVolume(id);
  }

  /** The gain set by hand for `id`'s voice (0 to 5), or null while it is evened out by itself. */
  manualOf(id: string): number | null {
    return this.settings.manual[id] ?? null;
  }

  /** Sets `id`'s voice by hand (0 to 5), or (null) hands it back to the evening out,
   *  which has gone on listening meanwhile and takes up where it now stands. */
  setManual(id: string, v: number | null) {
    if (v === null) delete this.settings.manual[id];
    else this.settings.manual[id] = Math.min(5, Math.max(0, v));
    saveVoiceSettings(this.settings);
    this.applyVolume(id);
  }

  setVolume(id: string, v: number) {
    this.settings.volumes[id] = v;
    saveVoiceSettings(this.settings);
    this.applyVolume(id);
  }

  async updateSettings(change: Partial<VoiceSettings>) {
    const restartMic = 'input' in change || 'noiseSuppression' in change || 'suppressor' in change || 'echoCancellation' in change;
    this.settings = { ...this.settings, ...change };
    saveVoiceSettings(this.settings);
    if ('duck' in change || 'duckAmount' in change) {
      if (!this.settings.duck) this.ducked = false;
      for (const id of this.remotes.keys()) this.applyVolume(id, DUCK_DOWN_S);
    }
    if ('leveling' in change) this.levelingChanged();
    if ('output' in change) await this.applyOutput();
    if (restartMic && this.room) await this.startMic().catch((e) => this.onerror(String(e)));
    // The level is a setting of the microphone that is open, not a reason to open it again.
    else if ('inputGain' in change && this.micGain) this.micGain.gain.value = this.settings.inputGain;
  }

  private levels() {
    const now = new Set<string>();
    // Deafened is muted too: the analyser is before the mute, so it must be asked.
    if (this.localAnalyser && !this.muted && !this.deafened && level(this.localAnalyser) > 0.06) now.add(this.me);
    const music = new Map<string, boolean>();
    if (this.sharedApp) music.set(this.me, !!this.musicAnalyser && level(this.musicAnalyser) > MUSIC_LEVEL);
    for (const [id, r] of this.remotes) {
      for (const [stream, input] of r.inputs) {
        if (stream === r.musicId) music.set(id, level(input.analyser) > MUSIC_LEVEL);
        else if (level(input.analyser) > 0.06) now.add(id);
      }
    }
    this.duck(now.size > 0);
    const changed = now.size !== this.speaking.size || [...now].some((x) => !this.speaking.has(x));
    if (changed) {
      this.speaking = now;
      this.onspeaking(now);
    }
    if (music.size !== this.music.size || [...music].some(([id, on]) => this.music.get(id) !== on)) {
      this.music = music;
      this.onmusic(music);
    }
  }
}

function level(a: AnalyserNode): number {
  const buf = new Uint8Array(a.fftSize);
  a.getByteTimeDomainData(buf);
  let peak = 0;
  for (const v of buf) peak = Math.max(peak, Math.abs(v - 128));
  return peak / 128;
}

/** The most packets of one person's input that wait for a call; past it the oldest go (each packet repeats what the ones before it said). */
const INPUT_WAITING = 32;

/**
 * Game share input on the host's PC, from the page to Rust: for each person one call at a
 * time, carrying every packet that came from them while the last call was on its way (two
 * bytes of length before each). A call for every packet is hundreds of calls a second;
 * the web view lets only a few run side by side and queues the rest, so what was pressed
 * reached the game late and in bursts.
 */
class InputIn {
  private waiting = new Map<string, Uint8Array[]>();
  private busy = new Set<string>();

  push(peer: string, packet: Uint8Array) {
    let list = this.waiting.get(peer);
    if (!list) this.waiting.set(peer, (list = []));
    list.push(packet);
    if (list.length > INPUT_WAITING) list.shift();
    if (!this.busy.has(peer)) void this.run(peer, list);
  }

  private async run(peer: string, list: Uint8Array[]) {
    this.busy.add(peer);
    while (list.length) {
      const packets = list.splice(0);
      const body = new Uint8Array(packets.reduce((n, p) => n + p.length + 2, 0));
      let at = 0;
      for (const p of packets) {
        body[at] = p.length & 0xff;
        body[at + 1] = p.length >> 8;
        body.set(p, at + 2);
        at += p.length + 2;
      }
      await invoke('game_input', body, { headers: { 'x-peer': peer } }).catch(() => {});
    }
    this.busy.delete(peer);
  }
}
const inputIn = new InputIn();

export const voice = new Voice();

// ---------------------------------------------------------------------------------
// Tunnel

const toBytes = (m: ArrayBuffer | number[]) => (m instanceof ArrayBuffer ? new Uint8Array(m) : new Uint8Array(m));

/** A frame's kind is its first byte; 4 is a UDP packet (tunnel.rs). */
const DATAGRAM = 4;
/** A data channel takes more to send while less than this waits in it; the web view throws away what is sent past 16 MB. */
const SEND_ROOM = 2 * 1024 * 1024;
const SEND_LOW = 512 * 1024;
/** One call to Rust carries at most about this much. */
const CALL_BYTES = 1024 * 1024;

/**
 * Frames from the other side, handed to Rust in the order they came: one call at a time,
 * each carrying every frame that came while the last was on its way (four bytes of length
 * before each). Calls made side by side can overtake one another, and a connection's bytes
 * out of order are a broken connection.
 */
class FramesIn {
  private waiting: Uint8Array[] = [];
  private busy = false;
  constructor(
    private command: string,
    private headers?: Record<string, string>,
  ) {}

  push(frame: Uint8Array) {
    this.waiting.push(frame);
    if (!this.busy) void this.run();
  }

  private async run() {
    this.busy = true;
    while (this.waiting.length) {
      let size = 0;
      let n = 0;
      while (n < this.waiting.length && (n === 0 || size + this.waiting[n].length + 4 <= CALL_BYTES)) size += this.waiting[n++].length + 4;
      const frames = this.waiting.splice(0, n);
      const body = new Uint8Array(size);
      const dv = new DataView(body.buffer);
      let at = 0;
      for (const f of frames) {
        dv.setUint32(at, f.length, true);
        body.set(f, at + 4);
        at += f.length + 4;
      }
      try {
        await invoke(this.command, body, this.headers ? { headers: this.headers } : undefined);
      } catch {
        // The tunnel was left or the offer ended: what came for it is nothing to anyone.
      }
    }
    this.busy = false;
  }
}

/**
 * Frames from Rust, sent to the other side over the tunnel's two data channels. A TCP
 * connection's frames wait here in order until the channel has room: the web view throws
 * away what is sent into a full one. They never pile up, as Rust reads a connection no
 * further ahead than its window. A UDP packet that finds no room is dropped, as on a network.
 */
class FramesOut {
  private waiting: Uint8Array[] = [];
  private watched: RTCDataChannel | null = null;
  constructor(private channels: () => { tcp?: RTCDataChannel; udp?: RTCDataChannel }) {}

  push(frame: Uint8Array) {
    if (frame[0] === DATAGRAM) {
      const udp = this.channels().udp;
      if (udp?.readyState === 'open' && udp.bufferedAmount < SEND_ROOM) this.send(udp, frame);
      return;
    }
    this.waiting.push(frame);
    this.drain();
  }

  /** Sends what waits while there is room; called again when the channel opens or has room once more. */
  drain = () => {
    const tcp = this.channels().tcp;
    if (!tcp) return;
    if (tcp !== this.watched) {
      this.watched = tcp;
      tcp.bufferedAmountLowThreshold = SEND_LOW;
      tcp.addEventListener('bufferedamountlow', this.drain);
      tcp.addEventListener('open', this.drain);
    }
    while (this.waiting.length && tcp.readyState === 'open' && tcp.bufferedAmount < SEND_ROOM) {
      if (!this.send(tcp, this.waiting[0])) break;
      this.waiting.shift();
    }
    // A channel that closed for good takes what waits with it.
    if (tcp.readyState === 'closing' || tcp.readyState === 'closed') this.waiting = [];
  };

  private send(channel: RTCDataChannel, frame: Uint8Array): boolean {
    try {
      channel.send(frame as Uint8Array<ArrayBuffer>);
      return true;
    } catch (e) {
      console.warn('rtc: tunnel send', e);
      return false;
    }
  }
}

class Tunnel {
  me = '';
  private hosting = new Map<string, { link: Link; tcp?: RTCDataChannel; udp?: RTCDataChannel }>();
  private guest: { host: string; link: Link; tcp: RTCDataChannel; udp: RTCDataChannel; address: string | null } | null = null;
  /** Guests the host kicked: not let back in until the tunnel is shared anew. */
  private kicked = new Set<string>();
  private listeners = new Set<() => void>();

  /** Calls `heard` whenever who is connected changes (the tunnel window and the tunnel's widget both listen). */
  subscribe(heard: () => void): () => void {
    this.listeners.add(heard);
    return () => this.listeners.delete(heard);
  }

  private changed() {
    for (const heard of this.listeners) heard();
  }
  /** Who may join our tunnel (a member of the group it was offered to); set by startRtc. */
  allow: MayConnect = () => true;

  /** Joins `host`'s tunnel: opens the port here and the data channels to them. */
  async join(host: string, port: number, proto: 'tcp' | 'udp' | 'both'): Promise<{ port: number; address: string }> {
    this.leave();
    const link = new Link(host, 'tunnel', `tunnel:${host}`, this.me > host);
    const tcp = link.pc.createDataChannel('tcp', { ordered: true });
    const udp = link.pc.createDataChannel('udp', { ordered: false, maxRetransmits: 0 });
    tcp.binaryType = udp.binaryType = 'arraybuffer';
    const out = new Channel<ArrayBuffer | number[]>();
    const sending = new FramesOut(() => ({ tcp, udp }));
    out.onmessage = (m) => sending.push(toBytes(m));
    const taking = new FramesIn('tunnel_join_frame');
    tcp.onmessage = udp.onmessage = (e: MessageEvent) => taking.push(new Uint8Array(e.data as ArrayBuffer));
    link.pc.onconnectionstatechange = () => {
      // The first failure gets an ICE restart; the next one leaves the tunnel, so the
      // port here closes rather than leading nowhere.
      if (link.pc.connectionState !== 'failed') return;
      void link.retry().then((again) => {
        if (!again && this.guest?.link === link) this.leave();
      });
    };
    const guest = { host, link, tcp, udp, address: null as string | null };
    this.guest = guest;
    try {
      const joined = await invoke<{ port: number; address: string }>('tunnel_join', { host, port, proto, out });
      guest.address = joined.address;
      this.changed();
      return joined;
    } catch (e) {
      // No port could be opened here: the connection to the host goes too, with a bye so
      // the host forgets us.
      this.guest = null;
      link.close(true);
      throw e;
    }
  }

  leave() {
    if (!this.guest) return;
    this.guest.link.close(true);
    this.guest = null;
    if (isTauri()) void invoke('tunnel_leave');
    this.changed();
  }

  get joinedHost(): string | null {
    return this.guest?.host ?? null;
  }

  /** Where the game connects on this PC while a tunnel is joined (`localhost:25565`). */
  get joinedAddress(): string | null {
    return this.guest?.address ?? null;
  }

  /** How far away a guest is, or the host of the tunnel joined (`roundTrip`). */
  latency(peer: string): Promise<number | null> {
    const link = this.hosting.get(peer)?.link ?? (this.guest?.host === peer ? this.guest.link : null);
    return link ? roundTrip(link.pc) : Promise.resolve(null);
  }

  /** The host puts a guest out: their connections close, they are told, and they are not
   *  let back in while this tunnel is shared. */
  kick(peer: string) {
    const h = this.hosting.get(peer);
    if (!h) return;
    this.kicked.add(peer);
    h.link.close(true);
    this.hosting.delete(peer);
    if (isTauri()) void invoke('tunnel_host_detach', { peer });
    this.changed();
  }

  /** A signal about a tunnel: to the host (from a guest) or to the guest (from the host). */
  async take(from: string, s: Signal) {
    if (this.guest && from === this.guest.host && s.room === `tunnel:${from}`) {
      // A goodbye from a connection before the one we have now says nothing of this one.
      if ('bye' in s) return this.guest.link.isAnother(s) ? undefined : this.leave();
      // The host started over: its tunnel is another one now.
      if (this.guest.link.isAnother(s)) return this.leave();
      return void (await this.guest.link.take(s));
    }
    if (s.room !== `tunnel:${this.me}`) return;
    // A goodbye from the connection they had before (they left and joined again at once,
    // and the goodbye came in after the new connection's first signal) is not for this one.
    if ('bye' in s) return this.hosting.get(from)?.link.isAnother(s) ? undefined : this.dropGuest(from);
    if (!('items' in s)) return;
    let h = this.hosting.get(from);
    // They started over (their app started again): so does their place here.
    if (h?.link.isAnother(s)) {
      this.dropGuest(from);
      h = undefined;
    }
    if (!h) {
      // Only a member of the group the tunnel was offered to may join; a bye closes the
      // other side's attempt.
      if (!this.allow(from, s.room) || this.kicked.has(from)) {
        void rtcSend(from, { kind: 'tunnel', room: s.room, bye: true } satisfies Signal).catch(() => {});
        return;
      }
      const link = new Link(from, 'tunnel', `tunnel:${this.me}`, this.me > from);
      const entry: { link: Link; tcp?: RTCDataChannel; udp?: RTCDataChannel } = { link };
      const out = new Channel<ArrayBuffer | number[]>();
      const sending = new FramesOut(() => entry);
      out.onmessage = (m) => sending.push(toBytes(m));
      const taking = new FramesIn('tunnel_host_frame', { 'x-peer': from });
      try {
        await invoke('tunnel_host_attach', { peer: from, out });
      } catch {
        link.close(true);
        return;
      }
      link.pc.ondatachannel = (e) => {
        const ch = e.channel;
        ch.binaryType = 'arraybuffer';
        if (ch.label === 'tcp') entry.tcp = ch;
        if (ch.label === 'udp') entry.udp = ch;
        ch.onmessage = (ev) => taking.push(new Uint8Array(ev.data as ArrayBuffer));
        // What Rust already handed over for this member goes out now that there is a channel.
        sending.drain();
      };
      link.pc.onconnectionstatechange = () => {
        // As for voice: 'disconnected' is left to the browser, the first failure gets an
        // ICE restart, and the next one (or a close) forgets the guest.
        const state = link.pc.connectionState;
        if (state === 'closed') return this.dropGuest(from);
        if (state !== 'failed') return;
        void link.retry().then((again) => {
          if (!again && this.hosting.get(from)?.link === link) this.dropGuest(from);
        });
      };
      h = entry;
      this.hosting.set(from, h);
      this.changed();
    }
    await h.link.take(s);
  }

  /**
   * Forgets a guest. With `sayBye` it is our doing (the Rust side dropped them because
   * they are no longer a member of the group the tunnel was offered to): the guest is
   * told, so it leaves and closes its port, and Rust has already let go of its entry.
   * Without it the guest went away by itself, and only Rust still needs telling.
   */
  dropGuest(peer: string, sayBye = false) {
    const h = this.hosting.get(peer);
    if (!h) return;
    h.link.close(sayBye);
    this.hosting.delete(peer);
    if (!sayBye && isTauri()) void invoke('tunnel_host_detach', { peer });
    this.changed();
  }

  stopHosting() {
    for (const [peer, h] of this.hosting) {
      h.link.close(true);
      if (isTauri()) void invoke('tunnel_host_detach', { peer });
    }
    this.hosting.clear();
    this.kicked.clear();
    this.changed();
  }

  get guests(): string[] {
    return [...this.hosting.keys()];
  }
}

export const tunnel = new Tunnel();
/** What the tunnel's widget being made smaller is kept under, beside the plugins' widgets (`shares.isSmall`). */
export const TUNNEL_WIDGET = 'tunnel';

/**
 * Routes signals from friends to voice or the tunnel. Call once. `allow` says who
 * belongs in a room; without it anyone who can reach us does.
 */
export async function startRtc(me: string, allow: MayConnect = () => true): Promise<() => void> {
  voice.me = me;
  tunnel.me = me;
  voice.allow = allow;
  tunnel.allow = allow;
  const offRtc = await onRtc((from, data) => {
    if (!isSignal(data)) return;
    if (data.kind === 'voice') void voice.take(from, data);
    else void tunnel.take(from, data);
  });
  // The Rust side drops a tunnel guest who stopped being a member of the group the
  // tunnel was offered to; the page then says goodbye to them.
  const offDropped = isTauri() ? await listen<string>('tunnel-guest-dropped', (e) => tunnel.dropGuest(e.payload, true)) : () => {};
  return () => {
    offRtc();
    offDropped();
  };
}
