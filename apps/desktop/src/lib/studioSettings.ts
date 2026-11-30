// Settings › Studio and the Studio's program (program.rs): the places it streams to,
// the canvas, how streaming and recording are encoded, which of the Studio's audio tracks
// each carries, and the recording and replay buffer. As everywhere, the calls also run in
// a plain browser (`npm run dev`) with sample data.
import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { setMockOutputs, stopOutput, type TargetStatus } from './backend';
import type { EncoderChoice } from './encoders';
import type { PlaybackControl, PlaybackView } from './group';
import { SERVICE_NAME, services, type ServiceId } from './streamServices.svelte';

export type RateMode = 'cbr' | 'vbr' | 'quality';
export type Scale = 'fastest' | 'balanced' | 'sharpest';
export type RecordMode = 'continuous' | 'cached';
export type Profile = 'baseline' | 'main' | 'high';
/** What a recording's pictures are encoded as; a stream's are always H.264. */
export type VideoCodec = 'h264' | 'hevc';

/** How streaming, or a recording, is encoded. */
export interface Encode {
  audioKbps: number;
  encoder: EncoderChoice;
  /** A recording's only. HEVC is made by a plugin's encoder (role `video.hevc-encoder`). */
  codec: VideoCodec;
  rateControl: RateMode;
  bitrateKbps: number;
  peakKbps: number;
  /** Constant quality, 1 to 100. */
  quality: number;
  keyframeS: number;
  /** The quality preset, 1 (P1, fastest) to 7 (P7, best pictures). */
  preset: number;
  profile: Profile;
  /** Each picture is looked over once before it is encoded. Only an encoder that has such a pass makes it (the NVENC plugin). */
  twoPass: boolean;
}

/** The quality presets, fastest first, as NVIDIA numbers them. */
export const PRESETS: [number, string][] = [
  [1, 'P1 · fastest'],
  [2, 'P2 · faster'],
  [3, 'P3 · fast'],
  [4, 'P4 · medium'],
  [5, 'P5 · slow'],
  [6, 'P6 · slower'],
  [7, 'P7 · slowest, best pictures'],
];

export type TargetKind = 'twitch' | 'youtube' | 'kick' | 'custom';

/** Somewhere Go Live can send the program: a service you are signed in to, or a server of your own. */
export interface Target {
  /** Names it (and a server of your own's saved stream key). */
  id: string;
  kind: TargetKind;
  name: string;
  /** A server of your own's address. A service has none: its address and stream key are asked of it, as your account, when a stream starts. */
  url: string;
  /** Go Live sends to it. */
  on: boolean;
}

/** The most places Go Live sends to at once, and the most servers of your own. */
export const MAX_LIVE = 4;
export const MAX_CUSTOM = 8;

export interface StudioConfig {
  /** The services and servers Go Live can send to; it sends to every one that is on. */
  targets: Target[];
  canvas: { width: number; height: number; fps: number; scale: Scale };
  stream: Encode;
  /** `mode` is which of the two Record starts, chosen beside the button; both are encoded as `encode` says. */
  record: { mode: RecordMode; encode: Encode; cacheMinutes: number };
  /** The one of the Studio's six audio tracks a service gets (0 is track 1). */
  streamTrack: number;
  /** The tracks a recording keeps, each on its own. */
  recordTracks: boolean[];
  /** A scene picked in the Studio is shown beside the program first, and goes on it with Switch. */
  previewScenes: boolean;
  /** A source moved or sized in the preview snaps to the canvas and to the other sources. */
  snap: boolean;
  /** How one scene takes another's place on the program. */
  transition: Transition;
}

export type TransitionKind = 'instant' | 'fade' | 'color' | 'cover';

export interface Transition {
  kind: TransitionKind;
  /** How long a fade, a color fade or a cover image takes, in milliseconds. */
  ms: number;
  /** A color fade's color (`#rrggbb`). */
  color: string;
  /** The cover's file (an image or a video); empty: none chosen. */
  cover: string;
  /** How far into the cover's time the scene changes under it, 0 to 1. */
  cut: number;
}

/** A fade, a color fade and a cover image last at least and at most this long (ms). */
export const TRANSITION_MS = [50, 10000] as const;

export const defaultTransition = (): Transition => ({ kind: 'fade', ms: 300, color: '#000000', cover: '', cut: 0.5 });

/** A file chosen as the cover of a scene switch. */
export interface CoverFile {
  path: string;
  name: string;
  kind: 'image' | 'video';
  /** A video's length in milliseconds. */
  ms: number | null;
}

/** Asks for the image or video that covers a scene switch; null if none was chosen. */
export async function pickTransitionCover(): Promise<CoverFile | null> {
  if (!isTauri()) return { path: 'C:\\Videos\\stinger.mp4', name: 'stinger.mp4', kind: 'video', ms: 1200 };
  return invoke<CoverFile | null>('pick_transition_cover');
}

/** What the saved cover file is now; rejects if it is gone or cannot be read. */
export async function transitionCover(path: string): Promise<CoverFile> {
  if (!isTauri()) return { path, name: path.split(/[\\/]/).pop() ?? path, kind: 'video', ms: 1200 };
  return invoke<CoverFile>('transition_cover', { path });
}

export type ProgramUse = 'stream' | 'record';

export interface ProgramView {
  channel: number | null;
  uses: ProgramUse[];
  /** When the stream that runs now began (ms since 1970); null while not live. */
  liveMs: number | null;
  recording: { mode: RecordMode; startedMs: number; bytes: number } | null;
  version: number;
  /**
   * The folder an earlier recording that was never saved was set aside in, for the
   * user to hear about once: only the view `startRecording` returns carries it.
   */
  unsavedRecording: string | null;
}

/**
 * The Studio's preview: hidden or not, how much smaller than the canvas it is, and how
 * many pictures a second. It is a stream of its own, made from the canvas apart from the
 * program, so none of this changes what is streamed or recorded.
 */
export interface PreviewOptions {
  hidden: boolean;
  /** The canvas's size is divided by this. */
  divide: 1 | 2 | 4;
  fps: 60 | 30 | 15;
}

export const PREVIEW_DEFAULT: PreviewOptions = { hidden: false, divide: 2, fps: 30 };
let mockPreview = PREVIEW_DEFAULT;

export async function studioPreview(): Promise<PreviewOptions> {
  if (!isTauri()) return mockPreview;
  return invoke<PreviewOptions>('studio_preview');
}

/** Resolves to the options as kept. The running program takes them in at its next picture. */
export async function setStudioPreview(preview: PreviewOptions): Promise<PreviewOptions> {
  if (!isTauri()) return (mockPreview = preview);
  return invoke<PreviewOptions>('set_studio_preview', { preview });
}

export interface SavedRecording {
  path: string | null;
  fileName: string | null;
  durationMs: number;
  bytes: number;
}

/** What a server of your own's address field says while it is empty. */
export const SERVER_HINT = 'rtmp://… or srt://…';

/** The service a place is, or null for a server of your own. */
export const serviceOf = (t: Target): ServiceId | null => (t.kind === 'custom' ? null : t.kind);

export function defaultTargets(): Target[] {
  return [
    { id: 'twitch', kind: 'twitch', name: 'Twitch', url: '', on: false },
    { id: 'youtube', kind: 'youtube', name: 'YouTube', url: '', on: false },
    { id: 'kick', kind: 'kick', name: 'Kick', url: '', on: false },
    { id: 'custom-1', kind: 'custom', name: 'Custom', url: '', on: false },
  ];
}

/** Another server of your own, with an id none of `targets` has. */
export function newCustomTarget(targets: Target[]): Target {
  let n = 1;
  while (targets.some((t) => t.id === `custom-${n}`)) n++;
  const count = targets.filter((t) => t.kind === 'custom').length;
  return { id: `custom-${n}`, kind: 'custom', name: count ? `Custom ${count + 1}` : 'Custom', url: '', on: false };
}

export const CANVAS_SIZES: [number, number][] = [
  [1280, 720],
  [1600, 900],
  [1920, 1080],
  [2560, 1440],
  [3840, 2160],
];
export const CANVAS_FPS = [24, 25, 30, 48, 50, 60];
/** What the AAC encoder offers, kbit/s. */
export const AUDIO_KBPS = [96, 128, 160, 192];

function encode(change: Partial<Encode> = {}): Encode {
  return {
    audioKbps: 160,
    encoder: { kind: 'automatic' },
    codec: 'h264',
    rateControl: 'cbr',
    bitrateKbps: 6000,
    peakKbps: 9000,
    quality: 70,
    keyframeS: 2,
    preset: 4,
    profile: 'high',
    twoPass: false,
    ...change,
  };
}

export function defaultStudioConfig(): StudioConfig {
  return {
    targets: defaultTargets(),
    canvas: { width: 1920, height: 1080, fps: 60, scale: 'fastest' },
    stream: encode(),
    record: { mode: 'continuous', encode: encode({ rateControl: 'quality', quality: 80, bitrateKbps: 12000, peakKbps: 18000, audioKbps: 192, preset: 7 }), cacheMinutes: 5 },
    streamTrack: 0,
    recordTracks: [true, false, false, false, false, false],
    previewScenes: true,
    snap: true,
    transition: defaultTransition(),
  };
}

export async function studioSettings(): Promise<StudioConfig> {
  if (!isTauri()) return structuredClone(mock.config);
  return invoke<StudioConfig>('studio_settings');
}

export async function saveStudioSettings(config: StudioConfig): Promise<void> {
  if (!isTauri()) {
    mock.config = structuredClone(config);
    return;
  }
  await invoke('set_studio_settings', { config });
}

export async function programState(): Promise<ProgramView> {
  if (!isTauri()) return structuredClone(mock.program);
  return invoke<ProgramView>('program_state');
}

/** Makes `channel` the Studio's program; null when the Studio closes. */
export async function setProgramChannel(channel: number | null): Promise<ProgramView> {
  if (!isTauri()) {
    mock.program.channel = channel;
    return programState();
  }
  return invoke<ProgramView>('set_program_channel', { channel });
}

/** Resolves to whether the program's picture restarted for the new encode. */
async function programBegin(what: ProgramUse): Promise<boolean> {
  if (!isTauri()) {
    if (!mock.program.uses.includes(what)) mock.program.uses.push(what);
    if (what === 'stream') mock.program.liveMs = Date.now();
    return false;
  }
  return invoke<boolean>('program_begin', { what });
}

async function programEnd(what: ProgramUse): Promise<void> {
  if (!isTauri()) {
    mock.program.uses = mock.program.uses.filter((u) => u !== what);
    if (what === 'stream') mock.program.liveMs = null;
    return;
  }
  await invoke('program_end', { what });
}

const protocolOf = (url: string) => (url.toLowerCase().startsWith('srt') ? 'srt' : /^https?:/i.test(url) ? 'whip' : 'rtmp') as 'srt' | 'whip' | 'rtmp';

/**
 * Sends the program to every place that is switched on: the picture is encoded once and
 * all of them get it. A service is asked for its address and stream key as the account
 * signed in to it; a server of your own is sent to with its saved key. Resolves to how
 * each is doing.
 */
export async function studioGoLive(config: StudioConfig, channel: number): Promise<TargetStatus[]> {
  const on = config.targets.filter((t) => t.on);
  if (!on.length) throw new Error('Switch a service on in Settings › Studio › Connections first.');
  if (on.length > MAX_LIVE) throw new Error(`The Studio sends to ${MAX_LIVE} places at once at most: switch some off in Settings › Studio › Connections.`);
  await services.load();
  for (const t of on) {
    const service = serviceOf(t);
    if (service && !services.of(service)?.who) throw new Error(`Sign in to ${SERVICE_NAME[service]} in Settings › Studio › Connections first.`);
    // A server of your own may take no key (or have it in its address).
    if (!service && !t.url.trim()) throw new Error(`Add ${t.name}'s server address in Settings › Studio › Connections first.`);
  }
  // A new encode restarts the picture; the services get the new one from its first frame.
  if (await programBegin('stream')) await new Promise((r) => setTimeout(r, 1500));
  // Only the ids go: the back end has each place's address, and no key ever leaves it.
  const targets = on.map((t) => t.id);
  if (!isTauri()) {
    const sent: TargetStatus[] = on.map((t) => ({ id: t.id, state: 'sending', protocol: serviceOf(t) ? 'rtmp' : protocolOf(t.url.trim()), server: serviceOf(t) ? t.name : t.url.replace(/^[a-z]+:\/\//i, '').split(/[/?]/)[0], framesSent: 0, framesDropped: 0, keyframeRequests: 0, kbps: config.stream.bitrateKbps, fps: config.canvas.fps }));
    setMockOutputs(sent);
    return sent;
  }
  try {
    return await invoke<TargetStatus[]>('start_outputs', { request: { channel, targets } });
  } catch (e) {
    await programEnd('stream');
    throw e;
  }
}

export async function studioEndLive(): Promise<void> {
  await stopOutput().catch(() => {});
  await programEnd('stream');
}

/** Starts recording the program: all of it (`continuous`), or only the last minutes, for clips (`cached`). */
export async function startRecording(mode: RecordMode): Promise<ProgramView> {
  if (!isTauri()) {
    mock.program.recording = { mode, startedMs: Date.now(), bytes: 0 };
    return programBegin('record').then(programState);
  }
  return invoke<ProgramView>('start_recording', { mode });
}

/** A continuous recording is saved in Recordings; a replay buffer is let go. */
export async function stopRecording(): Promise<SavedRecording> {
  if (!isTauri()) {
    const was = mock.program.recording;
    mock.program.recording = null;
    await programEnd('record');
    const ms = was ? Date.now() - was.startedMs : 0;
    return was?.mode === 'continuous'
      ? { path: 'C:\\Users\\Chris\\Videos\\Anchor Clips\\Recordings\\Recording.mp4', fileName: 'Recording.mp4', durationMs: ms, bytes: ms * 1500 }
      : { path: null, fileName: null, durationMs: 0, bytes: 0 };
  }
  return invoke<SavedRecording>('stop_recording');
}

// ---- The clip studio, on what is being recorded

/** Opens the recording for the clip studio: its pictures arrive in `onFrame` as it moves about. */
export async function studioClipOpen(onFrame: (message: ArrayBuffer | number[]) => void): Promise<PlaybackView> {
  if (!isTauri()) return mockClipView();
  const media = new Channel<ArrayBuffer | number[]>();
  media.onmessage = onFrame;
  return invoke<PlaybackView>('studio_clip_open', { media });
}

/** Where the clip studio's playback is; null once the recording has stopped. */
export async function studioClipState(): Promise<PlaybackView | null> {
  if (!isTauri()) return mock.program.recording ? mockClipView() : null;
  return invoke<PlaybackView | null>('studio_clip_state');
}

export async function studioClipControl(control: PlaybackControl): Promise<void> {
  if (!isTauri()) {
    if (control.action === 'seek') mockClip.at = control.positionMs;
    mockClip.playing = control.action === 'play';
    mockClip.since = Date.now();
    return;
  }
  await invoke('studio_clip_control', { control });
}

export async function studioClipClose(): Promise<void> {
  if (isTauri()) await invoke('studio_clip_close');
}

/** Cuts the part chosen into a clip in Videos › Anchor Clips › Studio, its tracks mixed into one. */
export async function studioClipSave(request: { name: string; inMs: number; outMs: number; volumes: number[] }): Promise<SavedRecording> {
  if (!isTauri()) {
    await new Promise((r) => setTimeout(r, 600));
    return { path: `C:\\Users\\Chris\\Videos\\Anchor Clips\\Studio\\${request.name}.mp4`, fileName: `${request.name}.mp4`, durationMs: request.outMs - request.inMs, bytes: (request.outMs - request.inMs) * 1500 };
  }
  return invoke<SavedRecording>('studio_clip_save', { request });
}

const mockClip = { at: null as number | null, playing: false, since: 0 };

function mockClipView(): PlaybackView {
  const end = Date.now();
  const start = mock.program.recording?.startedMs ?? end - 90_000;
  const at = mockClip.at === null ? end : mockClip.playing ? mockClip.at + (end - mockClip.since) : mockClip.at;
  return { canRewind: true, mode: mockClip.playing ? 'playing' : 'paused', playing: mockClip.playing, positionMs: Math.min(end, at), startMs: start, endMs: end, gaps: [], bytes: 40e6, error: null };
}

/** Which servers of your own have a stream key saved, by id. The keys themselves never reach the page. */
export async function serviceKeys(): Promise<Record<string, boolean>> {
  if (!isTauri()) return { ...mock.keys };
  return invoke<Record<string, boolean>>('service_keys');
}

/** Saves a server of your own's stream key (null removes it). */
export async function setServiceKey(service: string, key: string | null): Promise<void> {
  if (!isTauri()) {
    mock.keys[service] = !!key?.trim();
    return;
  }
  await invoke('set_service_key', { service, key });
}

const mock: { config: StudioConfig; program: ProgramView; keys: Record<string, boolean> } = {
  config: defaultStudioConfig(),
  program: { channel: null, uses: [], liveMs: null, recording: null, version: 0, unsavedRecording: null },
  keys: { 'custom-1': false },
};
