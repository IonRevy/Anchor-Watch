// The group and watching channels: the commands behind a voice room's streams and POP
// windows (Rust: watch.rs, popout.rs). Like backend.ts, every call has a stand-in so the
// page also runs in a plain browser (`npm run dev`): three friends offering five channels.
import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import type { StreamState, WatchEvent } from './backend';

export type ChannelKind = 'display' | 'window' | 'camera' | 'external';

/** A node (a running Anchor Watch) as its group knows it. */
export interface NodeCard {
  /** Random, kept across restarts. */
  id: string;
  name: string;
  /** Its join code this run, without the dash. */
  code: string;
  addresses: string[];
  rendezvous: string | null;
}

/** One channel a member offers. */
export interface ChannelInfo {
  /** The voice room it is shared with (null: none). */
  scope: string | null;
  /** Its number at that member: 1, 2, 3... */
  id: number;
  /** Named after its source: "Monitor 1", "Fortnite", "HERO13 Black". */
  name: string;
  kind: ChannelKind;
  /** Its tracks; `video` is null while nobody watches it. */
  state: StreamState;
  /** The thumbnail's version; 0: none yet. */
  thumb: number;
  direct: number;
  directSlots: number;
  dedicated: number;
}

export interface RelayInfo {
  streamer: string;
  channel: number;
  parent: string;
  latencyMs: number;
  children: number;
  free: number;
}

export interface SoundCard {
  id: string;
  age: number;
  name: string;
  icon: string;
  gain: number;
  durationMs: number;
}

export interface NodeStatus {
  version: number;
  node: NodeCard;
  channels: ChannelInfo[];
  relays: RelayInfo[];
  sounds: SoundCard[];
  hostTimeMs: number;
}

/** A member of the group: online or away, with what it offers. */
export interface MemberView {
  card: NodeCard;
  /** Heard from within the last few seconds. */
  online: boolean;
  rttMs: number | null;
  status: NodeStatus | null;
  route: string | null;
}

/** A channel just watched. */
export interface WatchInfo {
  /** The subscription: the other watch commands take it. */
  sub: number;
  /** The streamer's node ID. */
  streamer: string;
  channel: number;
  state: StreamState;
  /** The node it comes from: the streamer, or a member passing it on. */
  parent: string;
  sameMachine: boolean;
  clockUncertaintyMs: number;
  /** Rewind and clips act on it. */
  focused: boolean;
}

/** A watched channel's events: its connection's, and focus moving to it. */
export type ChannelEvent = WatchEvent | { type: 'focused' };

/** One watched channel as a POP window needs it. */
export interface WatchedView {
  sub: number;
  streamer: string;
  channel: number;
  state: StreamState;
  sameMachine: boolean;
}


type Media = ArrayBuffer | number[];

export const MAX_WATCHED = 6;

function mediaChannel(onMedia: (message: Media) => void): Channel<Media> {
  const media = new Channel<Media>();
  media.onmessage = onMedia;
  return media;
}

function eventChannel(onEvent: (event: ChannelEvent) => void): Channel<ChannelEvent> {
  const events = new Channel<ChannelEvent>();
  events.onmessage = onEvent;
  return events;
}

// ---------------------------------------------------------------------------------
// The group

/** Every member, online or away, with what each offers. */
export async function groupMembers(): Promise<MemberView[]> {
  if (!isTauri()) return structuredClone(mock.members);
  return invoke<MemberView[]>('group');
}

/** A channel's thumbnail (a JPEG), fetched once per version. */
export async function channelThumbnail(member: string, channel: number, version: number): Promise<Blob> {
  if (!isTauri()) return mockThumbnail(member, channel);
  const bytes = await invoke<ArrayBuffer>('channel_thumbnail', { member, channel, version });
  return new Blob([bytes], { type: 'image/jpeg' });
}

/** Runs `handler` whenever the group, or what its members offer, changed. */
export async function onMembersChanged(handler: () => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<{ type: string }>('node', (e) => {
    if (e.payload?.type === 'members') handler();
  });
}

// ---------------------------------------------------------------------------------
// Watching

/**
 * Watches a member's channel next to any others. Frames arrive in `onMedia` in the
 * format of decoder.ts; connection changes in `onEvent`.
 */
export async function watchChannel(
  /** `record` false: not kept for rewind and clips (a face cam). */
  /** `dedicated`: straight from the streamer, never by way of another viewer (a game share). */
  request: { streamer: string; channel: number; record?: boolean; dedicated?: boolean },
  onMedia: (message: Media) => void,
  onEvent: (event: ChannelEvent) => void,
): Promise<WatchInfo> {
  if (!isTauri()) return mockWatch(request.streamer, request.channel, onEvent);
  return invoke<WatchInfo>('watch_channel', {
    request: { record: true, ...request },
    media: mediaChannel(onMedia),
    events: eventChannel(onEvent),
  });
}

export async function stopWatching(sub: number): Promise<void> {
  if (!isTauri()) {
    mock.watching.delete(sub);
    return;
  }
  await invoke('stop_watching', { sub });
}

/** Makes this the focused channel: rewind and clip commands that name no channel act on it from now on. */
export async function focusChannel(sub: number): Promise<void> {
  if (!isTauri()) {
    mock.focused = sub;
    return;
  }
  await invoke('focus_channel', { sub });
}

/** Sends a channel's frames to this page from now on (a keyframe is asked for). */
export async function retargetChannel(sub: number, onMedia: (message: Media) => void): Promise<void> {
  if (!isTauri()) return;
  await invoke('retarget_channel', { sub, media: mediaChannel(onMedia) });
}

/** One watched channel, for a POP window; null once it is no longer watched. */
export async function watched(sub: number): Promise<WatchedView | null> {
  if (!isTauri()) {
    const c = MOCK_SUBS[sub];
    if (!c) return null;
    const ch = mockChannel(c.streamer, c.channel);
    return { sub, streamer: c.streamer, channel: c.channel, state: { ...ch.state, video: { width: 1920, height: 1080, fps: 60 } }, sameMachine: false };
  }
  return invoke<WatchedView | null>('watched', { sub });
}

// ---------------------------------------------------------------------------------
// Rewind and clips (Rust: playback.rs, clips.rs). Only the focused channel is recorded.

/** Where a watched channel's playback is, and what can be played again. */
export interface PlaybackView {
  /** False for a channel that is not recorded (a face cam, or the rewind cache could not be used). */
  canRewind: boolean;
  mode: 'live' | 'joiningLive' | 'playing' | 'paused' | 'seeking';
  playing: boolean;
  /** Times are arrival times, ms since the Unix epoch. */
  positionMs: number | null;
  startMs: number | null;
  endMs: number | null;
  gaps: { startMs: number; endMs: number | null }[];
  bytes: number;
  error: string | null;
}

export type PlaybackControl = { action: 'pause' } | { action: 'play' } | { action: 'live' } | { action: 'seek'; positionMs: number } | { action: 'skip'; byMs: number };

export async function playbackState(sub: number): Promise<PlaybackView | null> {
  if (!isTauri()) return mock.watching.has(sub) ? mockPlayback(sub) : null;
  return invoke<PlaybackView | null>('playback_state', { sub });
}

export async function playbackControl(sub: number, control: PlaybackControl): Promise<PlaybackView> {
  if (!isTauri()) return mockControl(sub, control);
  return invoke<PlaybackView>('playback_control', { control, sub });
}

export interface ClipRequest {
  /** The watched channel it is cut from. */
  sub: number;
  inMs: number;
  outMs: number;
  /** Each audio track's level in the clip, 0 to 1. */
  volumes: number[];
  mix: boolean;
  /** The file's name, without `.mp4`. */
  name: string;
  /** The group whose folder it goes in (null: calls with friends). */
  group: string | null;
}

export interface SavedClip {
  id: number | null;
  path: string;
  fileName: string;
}

/** Cuts a clip from the recorded (focused) channel and saves it as an MP4. */
export async function saveClip(request: ClipRequest): Promise<SavedClip> {
  if (!isTauri()) {
    await new Promise((r) => setTimeout(r, 600));
    return { id: null, path: `C:\\Users\\Sam\\Videos\\Anchor Clips\\${request.name}.mp4`, fileName: `${request.name}.mp4` };
  }
  return invoke<SavedClip>('save_clip', { request });
}

// ---------------------------------------------------------------------------------
// POP windows

/** Opens (or brings forward) a POP window for a watched channel. */
export async function openPop(sub: number, title: string): Promise<void> {
  if (!isTauri()) return mockOpenPop(sub);
  await invoke('open_pop', { sub, title });
}

export async function closePop(sub: number): Promise<void> {
  if (!isTauri()) {
    if (new URLSearchParams(location.search).get('view') === 'pop') window.close();
    else mockPops.get(sub)?.close();
    return;
  }
  await invoke('close_pop', { sub });
}

/** From a POP window: its picture's shape (width over height), which the window takes and keeps. */
export async function setPopShape(ratio: number): Promise<void> {
  if (isTauri()) await invoke('set_pop_shape', { ratio });
}

/** From a POP window: fills the screen with it, or puts it back. */
export async function setPopFullscreen(on: boolean): Promise<void> {
  if (isTauri()) await invoke('set_pop_fullscreen', { on });
  else if (on) await document.documentElement.requestFullscreen();
  else await document.exitFullscreen();
}

/** From a POP window: closes it and opens the clip studio on its channel in the main window. */
export async function popClip(sub: number): Promise<void> {
  if (isTauri()) await invoke('pop_clip', { sub });
}

/** Runs `handler` with the channel when its POP window asked for the clip studio. */
export async function onPopClip(handler: (sub: number) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<number>('pop-clip', (e) => handler(Number(e.payload)));
}

/** Runs `handler` with the channel whenever a POP window closed. */
export async function onPopClosed(handler: (sub: number) => void): Promise<() => void> {
  if (!isTauri()) {
    mockPopHandlers.add(handler);
    return () => mockPopHandlers.delete(handler);
  }
  return listen<number>('pop-closed', (e) => handler(Number(e.payload)));
}

/** A watched channel's volume here: one setting, shown by its tile and by its POP window. */
export interface StreamVolume {
  sub: number;
  /** 0 to 1. */
  volume: number;
  muted: boolean;
  /** Who set it: the tile in the main window, or the POP window. */
  from: 'tile' | 'pop';
}

/** Tells the other window showing this channel (tile or POP) what the volume is now. */
export async function sendStreamVolume(v: StreamVolume): Promise<void> {
  if (isTauri()) await emit('stream-volume', v);
}

/** Runs `handler` when another window set this channel's volume. */
export async function onStreamVolume(sub: number, me: StreamVolume['from'], handler: (v: StreamVolume) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<StreamVolume>('stream-volume', (e) => {
    // Every window hears an event, the one that sent it too.
    if (e.payload.sub === sub && e.payload.from !== me) handler(e.payload);
  });
}

/** From a POP window once it plays: asks the main window for the channel's volume. */
export async function popHello(sub: number): Promise<void> {
  if (isTauri()) await emit('pop-hello', sub);
}

export async function onPopHello(handler: (sub: number) => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listen<number>('pop-hello', (e) => handler(Number(e.payload)));
}

// ---------------------------------------------------------------------------------
// Thumbnails as blob URLs, kept per channel and replaced when a newer one exists.

export class Thumbnails {
  #urls = new Map<string, { version: number; url: string }>();
  #fetching = new Set<string>();
  #onchange: () => void;

  constructor(onchange: () => void) {
    this.#onchange = onchange;
  }

  static key(member: string, channel: number): string {
    return `${member}/${channel}`;
  }

  url(member: string, channel: number): string | null {
    return this.#urls.get(Thumbnails.key(member, channel))?.url ?? null;
  }

  /** Every URL held, by `member/channel`. */
  all(): Record<string, string> {
    return Object.fromEntries([...this.#urls].map(([key, { url }]) => [key, url]));
  }

  /** Fetches each channel's thumbnail whose version is newer than the one held. */
  update(members: MemberView[]): void {
    for (const m of members) {
      for (const c of m.status?.channels ?? []) {
        const key = Thumbnails.key(m.card.id, c.id);
        const held = this.#urls.get(key);
        if (c.thumb === 0 || (held && held.version >= c.thumb) || this.#fetching.has(key)) continue;
        this.#fetching.add(key);
        void channelThumbnail(m.card.id, c.id, c.thumb)
          .then((blob) => {
            const old = this.#urls.get(key);
            if (old) URL.revokeObjectURL(old.url);
            this.#urls.set(key, { version: c.thumb, url: URL.createObjectURL(blob) });
            this.#onchange();
          })
          // "No picture yet": the placeholder stays until the next version.
          .catch(() => {})
          .finally(() => this.#fetching.delete(key));
      }
    }
  }

  dispose(): void {
    for (const { url } of this.#urls.values()) URL.revokeObjectURL(url);
    this.#urls.clear();
  }
}

// ---------------------------------------------------------------------------------
// Browser preview stand-ins

// The same people the social stand-in (social.ts) puts in Group 1's voice room.
const MOCK_CHRIS = 'eeeeeeeeeeeeeeee';
const MOCK_ANA = 'rrrrrrrrrrrrrrrr';
const MOCK_KAI = 'nnnnnnnnnnnnnnnn';

const track = (name: string) => ({ name, sending: true, available: true });
const card = (id: string, name: string, code: string, address: string): NodeCard => ({ id, name, code, addresses: [address], rendezvous: null });
const status = (node: NodeCard, channels: ChannelInfo[], relays: RelayInfo[] = []): NodeStatus => ({
  version: 2,
  node,
  channels,
  relays,
  sounds: [],
  hostTimeMs: Date.now(),
});
const channelOf = (id: number, name: string, kind: ChannelKind, streamer: string, tracks: string[], thumb: number): ChannelInfo => ({
  // The voice room the social stand-in puts all three in.
  scope: 'g1/v1',
  id,
  name,
  kind,
  state: { name: streamer, tracks: tracks.map(track), video: null },
  thumb,
  direct: 0,
  directSlots: 1,
  dedicated: 0,
});

const chris = card(MOCK_CHRIS, 'Ana', 'H3T9PL', '192.168.1.20:47800');
const ana = card(MOCK_ANA, 'Ben', 'M4R7QX', '192.168.1.24:47800');
const kai = card(MOCK_KAI, 'Mira', 'W2D8FN', '192.168.1.40:47800');

const mock = {
  members: [
    {
      card: chris,
      online: true,
      rttMs: 3.1,
      route: chris.addresses[0],
      status: status(chris, [
        channelOf(1, 'Monitor 1', 'display', 'Ana', ['Desktop', 'Microphone'], 4),
        channelOf(2, 'Action camera', 'external', 'Ana', ['Desktop', 'Microphone', 'Action camera sound'], 2),
      ]),
    },
    {
      card: ana,
      online: true,
      rttMs: 5.4,
      route: ana.addresses[0],
      status: status(ana, [channelOf(1, 'Sky Racers', 'window', 'Ben', ['Desktop', 'Microphone'], 5), channelOf(2, 'Webcam', 'camera', 'Ben', ['Microphone'], 3)], [
        { streamer: MOCK_CHRIS, channel: 2, parent: MOCK_CHRIS, latencyMs: 21, children: 0, free: 2 },
      ]),
    },
    { card: kai, online: true, rttMs: 7.9, route: kai.addresses[0], status: status(kai, [channelOf(1, 'Face cam', 'camera', 'Mira', ['Microphone'], 1)]) },
  ] as MemberView[],
  watching: new Set<number>(),
  focused: null as number | null,
};

/** Each stand-in channel keeps one subscription number, so a POP window can find it. */
const MOCK_SUBS: Record<number, { streamer: string; channel: number; parent: string }> = {
  1: { streamer: MOCK_CHRIS, channel: 1, parent: MOCK_CHRIS },
  // Through Ana.
  2: { streamer: MOCK_CHRIS, channel: 2, parent: MOCK_ANA },
  3: { streamer: MOCK_ANA, channel: 1, parent: MOCK_ANA },
  4: { streamer: MOCK_ANA, channel: 2, parent: MOCK_ANA },
  5: { streamer: MOCK_KAI, channel: 1, parent: MOCK_KAI },
};

function mockChannel(streamer: string, channel: number): ChannelInfo {
  const found = mock.members.find((m) => m.card.id === streamer)?.status?.channels.find((c) => c.id === channel);
  if (!found) throw new Error('That channel is not offered any more.');
  return found;
}

async function mockWatch(streamer: string, channel: number, onEvent: (event: ChannelEvent) => void): Promise<WatchInfo> {
  await new Promise((r) => setTimeout(r, 400));
  const sub = Number(Object.entries(MOCK_SUBS).find(([, c]) => c.streamer === streamer && c.channel === channel)?.[0] ?? 0);
  if (!sub) throw new Error('That channel is not offered any more.');
  if (mock.watching.has(sub)) throw new Error('You are watching that channel already.');
  if (mock.watching.size >= MAX_WATCHED) throw new Error(`You can watch up to ${MAX_WATCHED} channels at once.`);
  const info = mockChannel(streamer, channel);
  mock.watching.add(sub);
  const focused = mock.focused === null || !mock.watching.has(mock.focused);
  if (focused) mock.focused = sub;
  setTimeout(() => onEvent({ type: 'connected' }), 300);
  return {
    sub,
    streamer,
    channel,
    state: { ...info.state, video: { width: 1920, height: 1080, fps: 60 } },
    parent: MOCK_SUBS[sub].parent,
    sameMachine: false,
    clockUncertaintyMs: 0.4,
    focused,
  };
}

/** The stand-in rewind: four minutes are there already, and time moves on. */
const mockPlay = new Map<number, { start: number; behind: number; paused: number | null }>();

function mockPlayback(sub: number): PlaybackView {
  const end = Date.now();
  let p = mockPlay.get(sub);
  if (!p) mockPlay.set(sub, (p = { start: end - 240_000, behind: 0, paused: null }));
  const canRewind = true;
  const mode = p.paused !== null ? 'paused' : p.behind > 0 ? 'playing' : 'live';
  return { canRewind, mode, playing: p.paused === null, positionMs: p.paused ?? end - p.behind, startMs: p.start, endMs: end, gaps: [], bytes: 180e6, error: null };
}

function mockControl(sub: number, control: PlaybackControl): PlaybackView {
  const now = mockPlayback(sub);
  const p = mockPlay.get(sub)!;
  const end = Date.now();
  const seek = (to: number) => {
    const at = Math.max(p.start, to);
    if (end - at < 500) [p.behind, p.paused] = [0, null];
    else if (p.paused !== null) p.paused = at;
    else p.behind = end - at;
  };
  if (control.action === 'pause') p.paused = now.positionMs;
  else if (control.action === 'play' && p.paused !== null) [p.behind, p.paused] = [end - p.paused, null];
  else if (control.action === 'live') [p.behind, p.paused] = [0, null];
  else if (control.action === 'seek') seek(control.positionMs);
  else if (control.action === 'skip') seek((now.positionMs ?? end) + control.byMs);
  return mockPlayback(sub);
}

/** A made-up picture for a channel: a few shapes in its own colors, and its name. */
async function mockThumbnail(member: string, channel: number): Promise<Blob> {
  const kind = mock.members.find((m) => m.card.id === member)?.status?.channels.find((c) => c.id === channel)?.kind ?? 'display';
  const hue = (member.charCodeAt(0) * 37 + channel * 71) % 360;
  // A desktop with two windows, a game, or someone in front of a camera.
  const scene =
    kind === 'display'
      ? `<rect width="1280" height="720" fill="url(#g)"/>
  <rect x="70" y="60" width="700" height="460" rx="14" fill="#f3f1f7"/><rect x="70" y="60" width="700" height="44" rx="14" fill="#d9d5e4"/>
  <rect x="100" y="134" width="300" height="20" rx="6" fill="#b9b3cc"/><rect x="100" y="174" width="560" height="14" rx="6" fill="#d3cfe0"/><rect x="100" y="204" width="500" height="14" rx="6" fill="#d3cfe0"/><rect x="100" y="234" width="540" height="14" rx="6" fill="#d3cfe0"/>
  <rect x="100" y="280" width="260" height="190" rx="10" fill="hsl(${hue} 45% 70%)"/><rect x="390" y="280" width="340" height="14" rx="6" fill="#d3cfe0"/><rect x="390" y="310" width="300" height="14" rx="6" fill="#d3cfe0"/><rect x="390" y="340" width="320" height="14" rx="6" fill="#d3cfe0"/>
  <rect x="640" y="250" width="560" height="360" rx="14" fill="#1d1b2a"/><rect x="640" y="250" width="560" height="44" rx="14" fill="#2b2840"/>
  <rect x="670" y="320" width="240" height="14" rx="6" fill="#8bd5ca"/><rect x="670" y="350" width="420" height="14" rx="6" fill="#6e6a86"/><rect x="700" y="380" width="360" height="14" rx="6" fill="#c4a7e7"/><rect x="700" y="410" width="300" height="14" rx="6" fill="#6e6a86"/><rect x="670" y="440" width="380" height="14" rx="6" fill="#f6c177"/><rect x="670" y="470" width="200" height="14" rx="6" fill="#6e6a86"/>
  <rect y="664" width="1280" height="56" fill="#14121f" fill-opacity="0.85"/><rect x="24" y="678" width="28" height="28" rx="6" fill="#c4a7e7"/><rect x="72" y="678" width="28" height="28" rx="6" fill="#8bd5ca"/><rect x="120" y="678" width="28" height="28" rx="6" fill="#f6c177"/>`
      : kind === 'window'
        ? `<rect width="1280" height="720" fill="#8fd0e8"/><rect width="1280" height="330" fill="url(#sky)"/>
  <path d="M0 400 Q200 280 420 370 T860 350 T1280 380 V720 H0Z" fill="#3f7f5a"/><path d="M0 450 Q300 380 640 430 T1280 420 V720 H0Z" fill="#2f6247"/>
  <path d="M560 430 H720 L1380 720 H-100Z" fill="#34363f"/>
  <rect x="634" y="440" width="10" height="16" fill="#f2f2f2"/><rect x="630" y="480" width="18" height="34" fill="#f2f2f2"/><rect x="624" y="550" width="30" height="60" fill="#f2f2f2"/><rect x="616" y="650" width="46" height="70" fill="#f2f2f2"/>
  <g fill="#e0566f"><rect x="300" y="520" width="240" height="80" rx="22"/><rect x="350" y="474" width="130" height="60" rx="18"/></g><circle cx="354" cy="604" r="26" fill="#15161a"/><circle cx="486" cy="604" r="26" fill="#15161a"/>
  <g fill="#f0c24b"><rect x="770" y="480" width="180" height="60" rx="16"/><rect x="806" y="446" width="100" height="44" rx="14"/></g><circle cx="810" cy="542" r="20" fill="#15161a"/><circle cx="910" cy="542" r="20" fill="#15161a"/>`
        : `<rect width="1280" height="720" fill="url(#g)"/>
  <rect x="80" y="90" width="260" height="190" rx="10" fill="hsl(${hue} 30% 85% / 0.25)"/><rect x="940" y="60" width="240" height="330" rx="10" fill="hsl(${hue} 30% 85% / 0.18)"/>
  <rect x="0" y="560" width="1280" height="160" fill="hsl(${hue} 30% 14%)"/>
  <circle cx="640" cy="300" r="120" fill="hsl(${(hue + 30) % 360} 45% 78%)"/>
  <path d="M380 720 Q390 470 640 460 Q890 470 900 720Z" fill="hsl(${(hue + 180) % 360} 40% 55%)"/>`;
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 720">
  <defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0" stop-color="hsl(${hue} 55% 42%)"/><stop offset="1" stop-color="hsl(${(hue + 60) % 360} 50% 18%)"/>
  </linearGradient><linearGradient id="sky" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1f3b73"/><stop offset="1" stop-color="#8fd0e8"/></linearGradient></defs>
  ${scene}
</svg>`;
  await new Promise((r) => setTimeout(r, 150));
  return new Blob([svg], { type: 'image/svg+xml' });
}

// In the browser preview a POP is a popup window; the page notices when it closes.
const mockPops = new Map<number, Window>();
const mockPopHandlers = new Set<(sub: number) => void>();

function mockOpenPop(sub: number): void {
  const open = mockPops.get(sub);
  if (open && !open.closed) {
    open.focus();
    return;
  }
  const w = window.open(`${location.pathname}?view=pop&sub=${sub}`, `pop-${sub}`, 'popup,width=480,height=300');
  if (!w) throw new Error('The browser blocked the pop-out window.');
  mockPops.set(sub, w);
  const timer = setInterval(() => {
    if (!w.closed) return;
    clearInterval(timer);
    mockPops.delete(sub);
    for (const handler of mockPopHandlers) handler(sub);
  }, 300);
}
