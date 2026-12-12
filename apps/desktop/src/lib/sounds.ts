// The sound board's side of the Rust app (sounds.rs), and playing bites with Web Audio.
//
// Bites are Ogg Opus files, which WebView2 decodes by itself (decodeAudioData). Each
// window has one player: at most 4 bites play at once, and each plays at its own volume
// (up to 200%). The main window also plays friends' bites when they play them
// (SoundDock), dropping a friend's plays that come closer than 300 ms. A sound belongs
// to the voice channel it was played in: it stops when this user leaves the channel, and
// a friend's stops when that friend leaves theirs. The intro (soundIntro) is the button
// that plays by itself on joining one.
//
// In a plain browser (`npm run dev`) the calls return a sample board, with a friend's,
// and the bites are made-up tones. `?mock=sound` has the friend play one now and then.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { soundIntro } from './soundIntro.svelte';
import { sounding } from './sounding.svelte';

/** One button on a sound board, as friends see it. */
export interface SoundCard {
  /** Like `Chris_000`. */
  id: string;
  /** 0–99, drawn when the bite was made; a new bite on an old ID gets a new one. */
  age: number;
  name: string;
  icon: string;
  /** Volume when played, 0–2 (200%). */
  gain: number;
  durationMs: number;
  /** A check of the file's bytes, from its owner: another one is another cut, name or look. 0: not said. */
  mark: number;
}

/** The part of the sound it was cut from that a button keeps, in milliseconds. */
export interface Crop {
  startMs: number;
  endMs: number;
}

/** One of this user's buttons. */
export interface OwnBite extends SoundCard {
  /** Changes whenever the file does. */
  version: number;
  /** Set when the sound it was cut from is kept: the part and its length can be chosen again. */
  source: Crop | null;
}

export interface FriendSound extends SoundCard {
  muted: boolean;
}

export interface FriendBoard {
  /** The friend's node ID. */
  node: string;
  name: string;
  online: boolean;
  sounds: FriendSound[];
}

export interface Mute {
  node: string;
  id: string;
  age: number;
}

export interface BoardView {
  bites: OwnBite[];
  mutes: Mute[];
  /** Why there is no board. */
  error: string | null;
}

/** What the editor sets. */
export interface BiteDetails {
  name: string;
  icon: string;
  gain: number;
}

export type NodeEvent = { type: 'members' } | { type: 'sound'; from: string; id: string; age: number; intro?: boolean };

export const MAX_SECONDS = 15;
/** The shortest crop, seconds. */
export const MIN_SECONDS = 0.1;
export const MAX_GAIN = 2;
export const MAX_NAME_CHARS = 40;
export const MAX_ICON_BYTES = 32;
export const MAX_PLAYING = 4;
/** A friend's plays closer together than this are dropped. */
export const FRIEND_GAP_MS = 300;
export const MAX_IMPORT_BYTES = 50 * 1024 * 1024;
const RATE = 48_000;

/** Files a drop is taken for. Video files are left alone. */
const AUDIO_EXTENSIONS = ['mp3', 'wav', 'wave', 'm4a', 'aac', 'ogg', 'oga', 'opus', 'flac', 'weba'];

export const isAudioPath = (path: string) => AUDIO_EXTENSIONS.includes(path.split('.').pop()?.toLowerCase() ?? '');
const baseName = (path: string) => path.split(/[\\/]/).pop() ?? path;

/** A name from a file name: no extension, spaces for underscores, 40 characters. */
export function nameFromFile(file: string): string {
  const stem = baseName(file).replace(/\.[^.]+$/, '');
  const name = [...stem.replace(/[_-]+/g, ' ').replace(/\s+/g, ' ').trim()].slice(0, MAX_NAME_CHARS).join('');
  return name || 'New sound';
}

export const utf8Length = (text: string) => new TextEncoder().encode(text).length;

/** Control characters and bidi overrides, as aw-sound's `is_text_control` counts them. Joiners (ZWNJ, ZWJ) and marks stay allowed: Persian and Urdu names need them. */
const CONTROL = /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/;

/** What is wrong with a bite's details, in words, or null. The same rules as aw-sound's. */
export function checkDetails(details: BiteDetails): string | null {
  const name = details.name.trim();
  if (!name) return 'Give it a name.';
  if ([...name].length > MAX_NAME_CHARS) return `Names fit ${MAX_NAME_CHARS} characters.`;
  if (CONTROL.test(name) || CONTROL.test(details.icon)) return 'Names and icons are one line of text.';
  if (utf8Length(details.icon.trim()) > MAX_ICON_BYTES) return 'One emoji or a few letters fit as the icon.';
  if (!(details.gain >= 0 && details.gain <= MAX_GAIN)) return 'The volume goes from 0% to 200%.';
  return null;
}

/** Whether a friend's button is muted. Another age is another button. */
export function isMuted(mutes: Mute[], node: string, id: string, age: number): boolean {
  const lower = id.toLowerCase();
  return mutes.some((m) => m.node === node && m.id.toLowerCase() === lower && m.age === age);
}

/** Lets a friend's play through unless their last one was under 300 ms ago. */
export class FriendGate {
  private last = new Map<string, number>();

  allow(from: string, now = performance.now()): boolean {
    const before = this.last.get(from);
    if (before !== undefined && now - before < FRIEND_GAP_MS) return false;
    this.last.set(from, now);
    return true;
  }
}

/** Raw bytes from a command: an ArrayBuffer, or a number array when IPC fell back to JSON. */
function toBuffer(data: ArrayBuffer | Uint8Array | number[]): ArrayBuffer {
  if (data instanceof ArrayBuffer) return data;
  const bytes = data instanceof Uint8Array ? data : Uint8Array.from(data);
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

// ---- Commands

export async function soundBoard(): Promise<BoardView> {
  if (!isTauri()) return mockBoard();
  return invoke('sound_board');
}

export async function friendSounds(): Promise<FriendBoard[]> {
  if (!isTauri()) return mockFriendBoards();
  return invoke('friend_sounds');
}

export async function ownBiteBytes(id: string): Promise<ArrayBuffer> {
  if (!isTauri()) return mockBytes(id);
  return toBuffer(await invoke('sound_bite', { id }));
}

/** The sound one of this user's buttons was cut from, as the file was. */
export async function ownSourceBytes(id: string): Promise<ArrayBuffer> {
  if (!isTauri()) return mockSource(id);
  return toBuffer(await invoke('sound_source', { id }));
}

/** `icon` and `mark` (from their card) tell a copy kept from before the button changed. */
export async function friendBiteBytes(member: string, id: string, age: number, durationMs: number | null, icon: string | null = null, mark: number | null = null): Promise<ArrayBuffer> {
  if (!isTauri()) return mockBytes(id);
  return toBuffer(await invoke('friend_bite', { member, id, age, durationMs, icon, mark }));
}

export async function readAudioFile(path: string): Promise<ArrayBuffer> {
  return toBuffer(await invoke('read_audio_file', { path }));
}

/** What a button keeps beside its sound, so its part can be chosen again. */
export interface Kept {
  /** The part of the source the samples are. */
  crop: Crop;
  /** The source, as the file was; null when the app keeps it already. */
  source: ArrayBuffer | null;
}

/**
 * The body `add_sound` takes: a JSON header's length (u32), the header (padded with
 * spaces so the samples start on a 4-byte boundary), then the samples as f32, then the
 * source when one is sent. Every PC this runs on is little-endian, as Float32Array
 * writes them.
 */
export function packUpload(details: BiteDetails, pcm: Float32Array, replace: string | null, kept: Kept | null = null): ArrayBuffer {
  const source = kept?.source ?? null;
  const header = new TextEncoder().encode(JSON.stringify({ ...details, replace, crop: kept?.crop ?? null, source: source?.byteLength ?? 0 }));
  const headerLen = header.length + ((4 - ((4 + header.length) % 4)) % 4);
  const buffer = new ArrayBuffer(4 + headerLen + pcm.length * 4 + (source?.byteLength ?? 0));
  new DataView(buffer).setUint32(0, headerLen, true);
  const bytes = new Uint8Array(buffer);
  bytes.set(header, 4);
  bytes.fill(0x20, 4 + header.length, 4 + headerLen);
  new Float32Array(buffer, 4 + headerLen, pcm.length).set(pcm);
  if (source) bytes.set(new Uint8Array(source), 4 + headerLen + pcm.length * 4);
  return buffer;
}

/**
 * Makes a bite from 48 kHz stereo samples; with `replace`, a new crop of that button.
 * `kept`: the sound it is cut from and the part these samples are, kept so the part can
 * be chosen again; null for a button that is its whole sound.
 */
export async function addSound(details: BiteDetails, pcm: Float32Array, replace: string | null, kept: Kept | null = null): Promise<OwnBite> {
  if (!isTauri()) return mockAdd(details, pcm, replace, kept);
  return invoke('add_sound', packUpload(details, pcm, replace, kept));
}

/** A new name, icon or volume for one of this user's buttons. */
export async function editSound(id: string, details: BiteDetails): Promise<OwnBite> {
  if (!isTauri()) return mockEdit(id, details);
  return invoke('edit_sound', { id, ...details });
}

export async function deleteSound(id: string): Promise<void> {
  if (!isTauri()) return mockDelete(id);
  await invoke('delete_sound', { id });
}

/** Plays one of this user's bites for every friend online. `intro`: as this user's intro, on joining a voice channel. */
export async function playSound(id: string, age: number, intro = false): Promise<void> {
  if (isTauri()) await invoke('play_sound', { id, age, intro });
}

/** How long after a copy from a friend before another can be taken from them. */
export const COPY_EVERY_MS = 10_000;

/**
 * Makes a friend's button one of this user's: the friend's PC is asked for a copy, which
 * it gives once every ten seconds, and this PC does not ask sooner. Rejects with how long is left.
 */
export async function copyFriendSound(member: string, id: string, age: number): Promise<OwnBite> {
  if (!isTauri()) return mockCopy(member, id, age);
  return invoke('copy_friend_sound', { member, id, age });
}

/** Seconds until another button can be copied from each of `members` who has to wait. */
export async function soundCopyWaits(members: string[]): Promise<Record<string, number>> {
  if (!isTauri()) return Object.fromEntries(members.flatMap((m) => (mockCopyWait(m) ? [[m, mockCopyWait(m)]] : [])));
  return invoke('sound_copy_waits', { members });
}

/** The seconds a refusal for "one download every 10 seconds" names, or null for any other error. */
export function waitSeconds(error: unknown): number | null {
  const found = /One download every 10 seconds from each person\. Try again in (\d+) s\./.exec(error instanceof Error ? error.message : String(error));
  return found ? Number(found[1]) : null;
}

export async function setSoundMute(member: string, id: string, age: number, muted: boolean): Promise<Mute[]> {
  if (!isTauri()) return mockMute(member, id, age, muted);
  return invoke('set_sound_mute', { member, id, age, muted });
}

// ---- Events

/** The board or the mutes changed, in any window. */
export async function onSoundsChanged(handler: () => void): Promise<UnlistenFn> {
  if (!isTauri()) return mockListen('changed', handler);
  return listen('sounds-changed', () => handler());
}

/** The group changed (`members`), or a friend played a bite (`sound`). */
export async function onNodeEvent(handler: (event: NodeEvent) => void): Promise<UnlistenFn> {
  if (!isTauri()) {
    startMockPlays();
    const off = mockListen('node', (e) => handler((e as CustomEvent<NodeEvent>).detail));
    return off;
  }
  return listen<NodeEvent>('node', (e) => handler(e.payload));
}

/** A file dropped on the app, read when needed. */
export interface DroppedFile {
  name: string;
  read: () => Promise<ArrayBuffer>;
}

export interface DropHandlers {
  /** Files are dragged over this window (`audio`: one of them looks like sound), or not any more. */
  over: (active: boolean, audio: boolean) => void;
  /** The first sound file dropped, or null with the names of what was dropped instead. */
  drop: (file: DroppedFile | null, names: string[]) => void;
}

/**
 * Files dropped on this window. In the app, Tauri's drag and drop gives their paths and
 * a command reads them; in a browser, the page's own drop events give the files.
 */
export async function onAudioDrop(handlers: DropHandlers): Promise<UnlistenFn> {
  if (isTauri()) {
    return getCurrentWebview().onDragDropEvent((event) => {
      const p = event.payload;
      if (p.type === 'enter') handlers.over(true, p.paths.some(isAudioPath));
      else if (p.type === 'leave') handlers.over(false, false);
      else if (p.type === 'drop') {
        handlers.over(false, false);
        const path = p.paths.find(isAudioPath);
        handlers.drop(path ? { name: baseName(path), read: () => readAudioFile(path) } : null, p.paths.map(baseName));
      }
    });
  }
  const hasFiles = (e: DragEvent) => e.dataTransfer?.types.includes('Files') ?? false;
  const over = (e: DragEvent) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    handlers.over(true, true);
  };
  const leave = (e: DragEvent) => {
    if (e.relatedTarget === null) handlers.over(false, false);
  };
  const drop = (e: DragEvent) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    handlers.over(false, false);
    const files = [...(e.dataTransfer?.files ?? [])];
    const file = files.find((f) => f.type.startsWith('audio/') || isAudioPath(f.name));
    handlers.drop(
      file
        ? {
            name: file.name,
            read: async () => {
              if (file.size > MAX_IMPORT_BYTES) throw new Error(`${file.name} is bigger than 50 MB. A sound button keeps 15 seconds at most, so cut it shorter first.`);
              return file.arrayBuffer();
            },
          }
        : null,
      files.map((f) => f.name),
    );
  };
  window.addEventListener('dragover', over);
  window.addEventListener('dragleave', leave);
  window.addEventListener('drop', drop);
  return () => {
    window.removeEventListener('dragover', over);
    window.removeEventListener('dragleave', leave);
    window.removeEventListener('drop', drop);
  };
}

// ---- Playing

/** Decoded bites kept per window: enough for every friend's board without growing forever. */
const MAX_DECODED = 96;

class BitePlayer {
  private context: AudioContext | null = null;
  private master: GainNode | null = null;
  /** What every button heard in the voice channel goes through: the board's own volume. */
  private board: GainNode | null = null;
  private decoded = new Map<string, Promise<AudioBuffer>>();
  /** What plays now, and whose button each is (a node ID). */
  private playing = new Map<AudioBufferSourceNode, string | null>();

  constructor() {
    // Web Audio may start suspended until the user has touched the page.
    if (typeof window !== 'undefined') window.addEventListener('pointerdown', () => void this.context?.resume(), { capture: true });
  }

  ctx(): AudioContext {
    if (!this.context) {
      this.context = new AudioContext();
      this.master = this.context.createGain();
      this.master.connect(this.context.destination);
      this.board = this.context.createGain();
      this.board.gain.value = boardVolume();
      this.board.connect(this.master);
    }
    if (this.context.state === 'suspended') void this.context.resume();
    return this.context;
  }

  /** Decodes any audio file (not kept). */
  decode(bytes: ArrayBuffer): Promise<AudioBuffer> {
    return this.ctx().decodeAudioData(bytes);
  }

  /** Decodes a bite once per key; a prefetch and a play of the same bite share one fetch. */
  load(key: string, fetch: () => Promise<ArrayBuffer>): Promise<AudioBuffer> {
    const known = this.decoded.get(key);
    if (known) {
      this.decoded.delete(key);
      this.decoded.set(key, known);
      return known;
    }
    const loading = fetch().then((bytes) => this.decode(bytes));
    loading.catch(() => this.decoded.delete(key));
    this.decoded.set(key, loading);
    while (this.decoded.size > MAX_DECODED) this.decoded.delete(this.decoded.keys().next().value as string);
    return loading;
  }

  has(key: string): boolean {
    return this.decoded.has(key);
  }

  get busy(): boolean {
    return this.playing.size >= MAX_PLAYING;
  }

  /**
   * Plays a decoded bite at `gain` (0–2). Null when 4 already play. `owner`: whose button
   * it is. `inCall`: it is a button played in the voice channel (ours or a friend's), so
   * the board's volume is on top; one heard while it is made or edited is not.
   */
  play(buffer: AudioBuffer, gain: number, options: { from?: number; seconds?: number; onended?: () => void; owner?: string; inCall?: boolean } = {}): AudioBufferSourceNode | null {
    if (this.busy) return null;
    const ctx = this.ctx();
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    const level = ctx.createGain();
    level.gain.value = Math.min(MAX_GAIN, Math.max(0, gain));
    source.connect(level).connect((options.inCall ? this.board : this.master) as GainNode);
    this.playing.set(source, options.owner ?? null);
    source.onended = () => {
      this.playing.delete(source);
      level.disconnect();
      options.onended?.();
    };
    source.start(0, options.from ?? 0, options.seconds);
    return source;
  }

  stop(source: AudioBufferSourceNode) {
    try {
      source.stop();
    } catch {
      // It had ended already.
    }
  }

  /** The board's volume changed: what plays now follows it. */
  setBoard(volume: number) {
    if (this.board) this.board.gain.value = volume;
  }

  /** Stops everything that plays (this user left the voice channel), or only `owner`'s buttons. */
  stopAll(owner?: string) {
    for (const [source, whose] of [...this.playing]) if (owner === undefined || whose === owner) this.stop(source);
  }

  get now(): number {
    return this.ctx().currentTime;
  }
}

export const player = new BitePlayer();

export const ownKey = (bite: OwnBite) => `own/${bite.id}/${bite.age}/${bite.version}`;
export const friendKey = (node: string, card: SoundCard) => `friend/${node}/${card.id}/${card.age}/${card.durationMs}/${card.icon}/${card.mark}`;

export const loadOwn = (bite: OwnBite) => player.load(ownKey(bite), () => ownBiteBytes(bite.id));
export const loadFriend = (node: string, card: SoundCard) => player.load(friendKey(node, card), () => friendBiteBytes(node, card.id, card.age, card.durationMs, card.icon, card.mark));

let lastSent = -Infinity;

/**
 * Plays one of this user's bites here and for every friend online. Friends are told at
 * once, while it decodes here; not more often than they would take it. Null when 4
 * bites already play. While it plays, its icon stands in for this user's picture in the
 * voice channel's list.
 */
export async function playOwn(bite: OwnBite, onended?: () => void, intro = false): Promise<AudioBufferSourceNode | null> {
  if (player.busy) return null;
  const now = performance.now();
  if (now - lastSent >= FRIEND_GAP_MS) {
    lastSent = now;
    playSound(bite.id, bite.age, intro).catch((e) => console.warn('sound board: could not tell friends', errorText(e)));
  }
  const buffer = await loadOwn(bite);
  const done = sounding.started(sounding.me, bite.icon, () => sounding.own(bite));
  const source = player.play(buffer, bite.gain, {
    owner: sounding.me,
    inCall: true,
    onended: () => {
      done();
      onended?.();
    },
  });
  if (!source) done();
  return source;
}

/** Plays the intro, if one is chosen and its button still exists: on joining a voice channel. */
export async function playIntro(): Promise<void> {
  const id = soundIntro.id;
  if (!id) return;
  try {
    const bite = (await soundBoard()).bites.find((b) => b.id === id);
    if (bite) await playOwn(bite, undefined, true);
  } catch (e) {
    console.warn('sound board: could not play the intro', errorText(e));
  }
}

/** Samples `buffer` from `start` to `end` (s) as 48 kHz stereo, interleaved, for `add_sound`. */
export async function renderBite(buffer: AudioBuffer, start: number, end: number): Promise<Float32Array> {
  const frames = Math.min(MAX_SECONDS * RATE, Math.max(1, Math.round((end - start) * RATE)));
  // Mono comes out on both sides; more channels are mixed down to two.
  const offline = new OfflineAudioContext(2, frames, RATE);
  const source = offline.createBufferSource();
  source.buffer = buffer;
  source.connect(offline.destination);
  source.start(0, start, frames / RATE);
  const out = await offline.startRendering();
  const left = out.getChannelData(0);
  const right = out.getChannelData(1);
  const pcm = new Float32Array(frames * 2);
  for (let i = 0; i < frames; i++) {
    pcm[2 * i] = left[i];
    pcm[2 * i + 1] = right[i];
  }
  return pcm;
}

/** The loudest sample in each of `columns` slices of the sound, over all channels, 0–1. */
export function peaks(buffer: AudioBuffer, columns: number): Float32Array {
  const out = new Float32Array(Math.max(1, columns));
  const per = buffer.length / out.length;
  for (let ch = 0; ch < buffer.numberOfChannels; ch++) {
    const data = buffer.getChannelData(ch);
    for (let c = 0; c < out.length; c++) {
      const from = Math.floor(c * per);
      const to = Math.max(from + 1, Math.floor((c + 1) * per));
      // Long files: look at up to 2000 samples per column.
      const step = Math.max(1, Math.floor((to - from) / 2000));
      let peak = out[c];
      for (let i = from; i < to; i += step) {
        const v = Math.abs(data[i]);
        if (v > peak) peak = v;
      }
      out[c] = Math.min(1, peak);
    }
  }
  return out;
}

const BOARD_KEY = 'aw.soundBoardVolume';

/**
 * How loud the buttons heard in the voice channel are on this PC, 0 to 2 (200%): this
 * user's own and everyone else's, on top of each button's level. Not what a button
 * sounds like while it is made or edited, and not what the others hear.
 */
export function boardVolume(): number {
  const kept = Number(localStorage.getItem(BOARD_KEY) ?? 1);
  return kept >= 0 && kept <= MAX_GAIN ? kept : 1;
}

export function setBoardVolume(volume: number) {
  const v = Math.min(MAX_GAIN, Math.max(0, volume));
  player.setBoard(v);
  try {
    localStorage.setItem(BOARD_KEY, String(v));
  } catch {
    // Not kept between runs.
  }
}

const LEVELS_KEY = 'aw.friendSoundLevels';

function readLevels(): Record<string, number> {
  try {
    return JSON.parse(localStorage.getItem(LEVELS_KEY) ?? '{}');
  } catch {
    return {};
  }
}

/** How loud a friend's button plays on this PC, 0 to 2 (200%), on top of their own level. */
export function friendLevel(node: string, id: string): number {
  return readLevels()[`${node}/${id}`] ?? 1;
}

export function setFriendLevel(node: string, id: string, level: number) {
  const levels = readLevels();
  levels[`${node}/${id}`] = Math.min(MAX_GAIN, Math.max(0, level));
  try {
    localStorage.setItem(LEVELS_KEY, JSON.stringify(levels));
  } catch {
    // Not kept: the button stays at its own level.
  }
}

export const seconds = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

// ---- Browser mocks

const MOCK_ANA = 'a1b2c3d4e5f60708';
const MOCK_KAI = '0f0e0d0c0b0a0908';
const mockBus = new EventTarget();
const mockAudio = new Map<string, ArrayBuffer>();
const mockSources = new Map<string, ArrayBuffer>();
let mockVersion = 1;
let mockBites: OwnBite[] = [
  { id: 'Chris_000', age: 47, name: 'Airhorn', icon: '📯', gain: 1.5, durationMs: 1200, mark: 1, version: 1, source: null },
  { id: 'Chris_001', age: 12, name: 'Drum roll', icon: '🥁', gain: 1, durationMs: 2400, mark: 1, version: 1, source: null },
  { id: 'Chris_002', age: 83, name: 'Sad trombone', icon: '🎺', gain: 0.9, durationMs: 1800, mark: 1, version: 1, source: null },
  { id: 'Chris_003', age: 5, name: 'GG', icon: '👏', gain: 1.2, durationMs: 900, mark: 1, version: 1, source: null },
];
let mockMutes: Mute[] = [{ node: MOCK_ANA, id: 'Ana_002', age: 31 }];
const mockFriends: { node: string; name: string; online: boolean; sounds: SoundCard[] }[] = [
  {
    node: MOCK_ANA,
    name: 'Ana',
    online: true,
    sounds: [
      { id: 'Ana_000', age: 64, name: 'Boo', icon: '👻', gain: 1, durationMs: 1100, mark: 1 },
      { id: 'Ana_001', age: 8, name: 'Wow', icon: 's:wave', gain: 1.3, durationMs: 800, mark: 1 },
      { id: 'Ana_002', age: 31, name: 'Laugh track', icon: '😂', gain: 1, durationMs: 2600, mark: 1 },
    ],
  },
  { node: MOCK_KAI, name: 'Kai', online: false, sounds: [{ id: 'Kai_000', age: 77, name: 'Bonk', icon: '🔨', gain: 2, durationMs: 500, mark: 1 }] },
];

function mockChanged() {
  mockBus.dispatchEvent(new Event('changed'));
}

function mockListen(type: string, handler: (e: Event) => void): UnlistenFn {
  mockBus.addEventListener(type, handler);
  return () => mockBus.removeEventListener(type, handler);
}

function mockBoard(): BoardView {
  return { bites: mockBites.map((b) => ({ ...b })), mutes: [...mockMutes], error: null };
}

function mockFriendBoards(): FriendBoard[] {
  return mockFriends.map((f) => ({ ...f, sounds: f.sounds.map((s) => ({ ...s, muted: isMuted(mockMutes, f.node, s.id, s.age) })) }));
}

function mockMute(node: string, id: string, age: number, muted: boolean): Mute[] {
  mockMutes = mockMutes.filter((m) => !(m.node === node && m.id === id));
  if (muted) mockMutes.push({ node, id, age });
  mockChanged();
  return [...mockMutes];
}

const mockCopied = new Map<string, number>();

function mockCopyWait(member: string): number {
  const left = COPY_EVERY_MS - (Date.now() - (mockCopied.get(member) ?? -Infinity));
  return left > 0 ? Math.ceil(left / 1000) : 0;
}

function mockCopy(member: string, id: string, age: number): OwnBite {
  const card = mockFriends.find((f) => f.node === member)?.sounds.find((s) => s.id === id && s.age === age);
  if (!card) throw new Error('There is no such sound here.');
  const wait = mockCopyWait(member);
  if (wait) throw new Error(`One download every 10 seconds from each person. Try again in ${wait} s.`);
  mockCopied.set(member, Date.now());
  let own: string | undefined;
  for (let n = 0; n < 1000 && !own; n++) {
    const candidate = `Chris_${String(n).padStart(3, '0')}`;
    if (!mockBites.some((b) => b.id === candidate)) own = candidate;
  }
  if (!own) throw new Error('all 1000 sound buttons are in use; delete one to make another');
  const bite: OwnBite = { ...card, id: own, age: Math.floor(Math.random() * 100), version: ++mockVersion, source: null };
  mockAudio.set(own, mockBytes(id));
  mockBites = [...mockBites, bite].sort((a, b) => a.id.localeCompare(b.id));
  mockChanged();
  return bite;
}

let mockPlaying = false;

/** `?mock=sound`: Ana plays a bite 3 s in, then every 12 s. */
function startMockPlays() {
  if (mockPlaying || !location.search.includes('mock=sound')) return;
  mockPlaying = true;
  let n = 0;
  const play = () => {
    const card = mockFriends[0].sounds[n++ % 2];
    mockBus.dispatchEvent(new CustomEvent<NodeEvent>('node', { detail: { type: 'sound', from: MOCK_ANA, id: card.id, age: card.age } }));
  };
  setTimeout(play, 3000);
  setInterval(play, 12_000);
}

/** 16-bit WAV, which every browser decodes. */
function wav(samples: Float32Array, rate: number, channels: number): ArrayBuffer {
  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const v = new DataView(buffer);
  const text = (at: number, s: string) => [...s].forEach((c, i) => v.setUint8(at + i, c.charCodeAt(0)));
  text(0, 'RIFF');
  v.setUint32(4, 36 + samples.length * 2, true);
  text(8, 'WAVE');
  text(12, 'fmt ');
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true);
  v.setUint16(22, channels, true);
  v.setUint32(24, rate, true);
  v.setUint32(28, rate * channels * 2, true);
  v.setUint16(32, channels * 2, true);
  v.setUint16(34, 16, true);
  text(36, 'data');
  v.setUint32(40, samples.length * 2, true);
  samples.forEach((s, i) => v.setInt16(44 + i * 2, Math.max(-1, Math.min(1, s)) * 32767, true));
  return buffer;
}

/** A few notes that differ per button, so each sample bite sounds like itself. */
function mockBytes(id: string): ArrayBuffer {
  const own = mockAudio.get(id);
  if (own) return own.slice(0);
  const card = [...mockBites, ...mockFriends.flatMap((f) => f.sounds)].find((c) => c.id === id);
  const rate = 22_050;
  const length = Math.round(((card?.durationMs ?? 800) / 1000) * rate);
  let hash = 0;
  for (const c of id) hash = (hash * 31 + c.charCodeAt(0)) >>> 0;
  const base = 220 + (hash % 9) * 55;
  const notes = [1, 1.25, 1.5, 2].map((r) => base * r);
  const samples = new Float32Array(length);
  for (let i = 0; i < length; i++) {
    const t = i / rate;
    const note = notes[Math.min(notes.length - 1, Math.floor((i / length) * notes.length))];
    const fade = Math.min(1, i / 400, (length - i) / 2000);
    samples[i] = Math.sin(t * note * 2 * Math.PI) * 0.3 * fade;
  }
  return wav(samples, rate, 1);
}

function mockSource(id: string): ArrayBuffer {
  const source = mockSources.get(id);
  if (!source) throw new Error('that sound button was not cut from a longer sound');
  return source.slice(0);
}

function mockAdd(details: BiteDetails, pcm: Float32Array, replace: string | null, kept: Kept | null): OwnBite {
  const old = replace ? mockBites.find((b) => b.id === replace) : undefined;
  let id = old?.id;
  if (!id) {
    for (let n = 0; n < 1000 && !id; n++) {
      const candidate = `Chris_${String(n).padStart(3, '0')}`;
      if (!mockBites.some((b) => b.id === candidate)) id = candidate;
    }
  }
  if (!id) throw new Error('all 1000 sound buttons are in use; delete one to make another');
  const bite: OwnBite = {
    id,
    age: old?.age ?? Math.floor(Math.random() * 100),
    ...details,
    gain: Math.round(details.gain * 100) / 100,
    durationMs: Math.ceil((pcm.length / 2 / RATE) * 1000),
    mark: mockVersion + 1,
    version: ++mockVersion,
    source: null,
  };
  if (kept?.source) mockSources.set(id, kept.source.slice(0));
  if (kept && mockSources.has(id)) bite.source = kept.crop;
  else mockSources.delete(id);
  mockAudio.set(id, wav(pcm, RATE, 2));
  mockBites = [...mockBites.filter((b) => b.id !== id), bite].sort((a, b) => a.id.localeCompare(b.id));
  mockChanged();
  return bite;
}

function mockEdit(id: string, details: BiteDetails): OwnBite {
  const old = mockBites.find((b) => b.id === id);
  if (!old) throw new Error('that sound button is gone');
  const bite = { ...old, ...details, version: ++mockVersion };
  mockBites = mockBites.map((b) => (b.id === id ? bite : b));
  mockChanged();
  return bite;
}

function mockDelete(id: string) {
  mockBites = mockBites.filter((b) => b.id !== id);
  mockAudio.delete(id);
  mockSources.delete(id);
  mockChanged();
}
