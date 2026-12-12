// The Studio's calls: channels and their thumbnails, cameras, external sources, and the
// preview of one channel. backend.ts has the rest (tracks, presets, going live, outputs).
// As there, every call also runs in a plain browser (`npm run dev`) with sample data.
import { Channel, invoke, isTauri } from '@tauri-apps/api/core';
import { listMonitors, liveStatus, type MonitorInfo, type PreviewInfo, type TrackNote } from './backend';

/** What a channel shows. */
export type SourceRef =
  /** A monitor by its Windows device name (`\\.\DISPLAY2`). */
  | { kind: 'display'; device: string }
  /** A window by its app and title; `app` names the channel. */
  | { kind: 'window'; exe: string; title: string; app: string }
  | { kind: 'camera'; id: string; name: string }
  /** A GoPro, an IP camera, or a streaming program on another PC sending RTMP or SRT here. */
  | { kind: 'external'; id: string; name: string }
  /** A plugin's widget part (`<plugin>/<part>`) as a picture: a layer of the Studio's scene only. */
  | { kind: 'widget'; part: string; name: string }
  /** A plugin's source part (`<plugin>/<part>`): a picture its helper draws, a layer of the Studio's scene only. `instance` tells two layers of one part apart. */
  | { kind: 'helper'; part: string; name: string; instance: number }
  /** The Studio's scene: what the Studio's program channel shows, and no other. */
  | { kind: 'program' };

export type ChannelKind = SourceRef['kind'];

/** A running picture, as the encoder makes it. */
export interface VideoInfo {
  width: number;
  height: number;
  captureWidth: number;
  captureHeight: number;
  fps: number;
  bitrateKbps: number;
  encoder: string;
  /** How the picture is had: "Windows Graphics Capture", "Desktop Duplication", ... */
  capture: string;
  /** Why the capture does not go the way it was meant to, if it does not. */
  captureNote: string | null;
  gpu: string;
}

export interface ChannelView {
  id: number;
  /** From its source: "Monitor 2", the app's name, the camera's. */
  name: string;
  kind: ChannelKind;
  source: SourceRef;
  /** Offered to the group while live. */
  available: boolean;
  /** Its picture runs now. */
  running: boolean;
  info: VideoInfo | null;
  /** How many get it straight from this PC. */
  direct: number;
  /** The thumbnail's version; 0 while there is none. */
  thumb: number;
  error: string | null;
}

export interface StudioView {
  channels: ChannelView[];
  live: boolean;
  /** The channel the Studio previews. */
  preview: number | null;
}

export const MAX_CHANNELS = 8;

export interface CameraInfo {
  id: string;
  name: string;
}

/** What the preview's events channel carries. */
export type StudioEvent =
  /** A voice share's track: how loud it is now, and why it has no sound. */
  | { type: 'level'; track: number; peakDb: number; rmsDb: number }
  | { type: 'trackNote'; track: number; note: TrackNote | null }
  /** One of the Studio's own audio sources: the same two. */
  | { type: 'studioLevel'; source: number; peakDb: number; rmsDb: number; leftDb: number; rightDb: number }
  | { type: 'studioAudioNote'; source: number; note: TrackNote | null }
  /** The channel's window closed; its last picture keeps going out. */
  | { type: 'sourceLost'; channel: number }
  /** The channel's picture stopped; with an error if something failed. */
  | { type: 'videoEnded'; channel: number; error: string | null }
  /** Something about the channels changed: ask for them again. */
  | { type: 'channels' }
  | { type: 'channelError'; channel: number; error: string }
  | { type: 'thumbnail'; channel: number };

export type ExternalKind = 'rtmp' | 'srt' | 'http' | 'gopro';

export interface ExternalView {
  id: string;
  name: string;
  kind: ExternalKind;
  /** What to point the device or the sending program at, or the camera's link. */
  address: string;
  /** RTMP's stream key or SRT's stream ID. */
  key: string | null;
  state: 'waiting' | 'receiving' | 'failed';
  error: string | null;
  video: { width: number; height: number; fps: number } | null;
  hasAudio: boolean;
  /**
   * How its channel makes its pictures: its own H.264 passed through to viewers, or
   * decoded and encoded again on this PC; unknown until it has sent a keyframe.
   */
  mode?: 'passthrough' | 'reencode' | 'unknown';
  /** Why it is re-encoded. */
  modeReason?: string | null;
}

export type ExternalRequest =
  | { kind: 'rtmp' | 'srt'; name: string }
  | { kind: 'http'; name: string; url: string }
  | { kind: 'gopro'; name: string; address: string };

// ---------------------------------------------------------------------------------
// Words

/** "Monitor 2" from `\\.\DISPLAY2`, as the backend names the channel. */
export function monitorName(device: string): string {
  const digits = /(\d+)$/.exec(device)?.[1];
  return digits ? `Monitor ${digits}` : 'Monitor';
}

/** A source's name, as its channel would be called. */
export function sourceName(source: SourceRef): string {
  switch (source.kind) {
    case 'display':
      return monitorName(source.device);
    case 'window':
      return source.app.trim() || source.title.trim() || source.exe.replace(/\.exe$/i, '');
    case 'camera':
    case 'external':
    case 'widget':
    case 'helper':
      return source.name;
    case 'program':
      return 'Studio';
  }
}

/** Whether two sources are the same thing (the backend refuses one already used). */
export function sameSource(a: SourceRef, b: SourceRef): boolean {
  const same = (x: string, y: string) => x.toLowerCase() === y.toLowerCase();
  switch (a.kind) {
    case 'display':
      return b.kind === 'display' && a.device === b.device;
    case 'window':
      return b.kind === 'window' && same(a.exe, b.exe) && a.title === b.title;
    case 'camera':
      return b.kind === 'camera' && a.id === b.id;
    case 'external':
      return b.kind === 'external' && a.id === b.id;
    case 'widget':
      return b.kind === 'widget' && a.part === b.part;
    case 'helper':
      return b.kind === 'helper' && a.part === b.part && a.instance === b.instance;
    case 'program':
      return b.kind === 'program';
  }
}

export function externalStateText(e: ExternalView): string {
  switch (e.state) {
    case 'waiting':
      if (e.kind === 'http') return 'Connecting to the camera…';
      if (e.kind === 'gopro') return 'Waiting for the GoPro…';
      return 'Waiting for something to send here';
    case 'receiving': {
      const video = e.video ? ` · ${e.video.width}×${e.video.height} ${Math.round(e.video.fps)} fps` : '';
      return `Receiving${video}${e.hasAudio ? ' · with sound' : ''}`;
    }
    case 'failed':
      return e.error ? `Stopped: ${e.error}` : 'Stopped.';
  }
}

// ---------------------------------------------------------------------------------
// Channels

export async function studioChannels(): Promise<StudioView> {
  if (!isTauri()) return mockView();
  return invoke<StudioView>('studio_channels');
}

/**
 * Adds a channel for `source`, available at once unless `offered` is false (a camera
 * looked at before it is shared). Rejects at 8, or for a source already used, except that
 * the Studio's program (`program`, not offered) may show a monitor or window another
 * channel shows.
 */
export async function addChannel(source: SourceRef, program = false, offered?: boolean): Promise<StudioView> {
  const repeats = program && (source.kind === 'display' || source.kind === 'window' || source.kind === 'program');
  if (!isTauri()) {
    if (mock.channels.length >= MAX_CHANNELS) throw new Error(`You can have up to ${MAX_CHANNELS} channels.`);
    if (!repeats && mock.channels.some((c) => sameSource(c.source, source))) throw new Error('That source already has a channel.');
    mock.channels.push({ id: Math.max(0, ...mock.channels.map((c) => c.id)) + 1, source, available: offered ?? !program });
    return mockView();
  }
  return invoke<StudioView>('add_channel', { source, program, offered });
}

export async function removeChannel(id: number): Promise<StudioView> {
  if (!isTauri()) {
    mock.channels = mock.channels.filter((c) => c.id !== id);
    if (mock.preview === id) mock.preview = null;
    return mockView();
  }
  return invoke<StudioView>('remove_channel', { id });
}

/** What a channel shows; its picture restarts on the new source and its name follows. */
export async function setChannelSource(id: number, source: SourceRef): Promise<StudioView> {
  if (!isTauri()) {
    if (mock.channels.some((c) => c.id !== id && sameSource(c.source, source))) throw new Error('Another channel shows that already.');
    const c = mockChannel(id);
    c.source = source;
    return mockView();
  }
  return invoke<StudioView>('set_channel_source', { id, source });
}

/** Whether the group is offered the channel while live. */
export async function setChannelAvailable(id: number, available: boolean): Promise<StudioView> {
  if (!isTauri()) {
    mockChannel(id).available = available;
    return mockView();
  }
  return invoke<StudioView>('set_channel_available', { id, available });
}

/** The channel's latest thumbnail as a JPEG; rejects while there is none. */
export async function studioThumbnail(id: number): Promise<Blob> {
  if (!isTauri()) {
    const c = mock.channels.find((x) => x.id === id);
    if (!c) throw new Error('no picture yet');
    return mockPicture(c.source, 640, 360);
  }
  const bytes = await invoke<ArrayBuffer | number[]>('studio_thumbnail', { id });
  return new Blob([bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes)], { type: 'image/jpeg' });
}

/**
 * One picture of a source before it is shared, as a JPEG (the share picker's thumbnails).
 * A source already on a channel gives that channel's latest picture.
 */
export async function sourceThumbnail(source: SourceRef): Promise<Blob> {
  if (!isTauri()) {
    await new Promise((r) => setTimeout(r, 150 + Math.random() * 300));
    return mockPicture(source, 480, 270);
  }
  const bytes = await invoke<ArrayBuffer | number[]>('source_thumbnail', { source });
  return new Blob([bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes)], { type: 'image/jpeg' });
}

/** Monitors; their `name` is the device name a display source takes. */
export async function listStudioMonitors(): Promise<MonitorInfo[]> {
  if (!isTauri()) {
    return [
      { index: 0, name: '\\\\.\\DISPLAY1', width: 2560, height: 1440, primary: true },
      { index: 1, name: '\\\\.\\DISPLAY2', width: 1920, height: 1080, primary: false },
    ];
  }
  return listMonitors();
}

/** Webcams and virtual cameras Windows knows (GoPro Webcam, a virtual camera). */
export async function listCameras(): Promise<CameraInfo[]> {
  if (!isTauri()) {
    await new Promise((r) => setTimeout(r, 300));
    return [
      { id: 'mock-cam-1', name: 'USB Webcam' },
      { id: 'mock-cam-2', name: 'Virtual Camera' },
    ];
  }
  return invoke<CameraInfo[]>('list_cameras');
}

/**
 * Previews a channel: its picture starts if it does not run. Encoded pictures arrive in
 * `onFrame` (see decoder.ts); levels and the channels' events arrive in `onEvent`.
 */
export async function startChannelPreview(
  channel: number,
  preset: string,
  onFrame: (message: ArrayBuffer | number[]) => void,
  onEvent: (event: StudioEvent) => void,
): Promise<PreviewInfo> {
  if (!isTauri()) return mockPreview(channel, preset);
  const frames = new Channel<ArrayBuffer | number[]>();
  frames.onmessage = onFrame;
  const events = new Channel<StudioEvent>();
  events.onmessage = onEvent;
  return invoke<PreviewInfo>('start_preview', { request: { channel, preset }, frames, events });
}

/** A look at one of this PC's own channels. */
export interface LookInfo {
  /** What `stopLook` takes. */
  look: number;
  width: number;
  height: number;
}

let mockLooks = 0;

/**
 * Looks at one of this PC's own channels (what is shared in the call, or a camera before
 * it is shared): its picture starts if it does not run, and its encoded pictures arrive
 * in `onFrame` (see decoder.ts) until `stopLook`. Any number at once; the channel itself
 * is not changed.
 */
export async function lookChannel(channel: number, onFrame: (message: ArrayBuffer | number[]) => void): Promise<LookInfo> {
  if (!isTauri()) {
    await new Promise((r) => setTimeout(r, 250));
    const [width, height] = mockSize(mockChannel(channel).source);
    return { look: ++mockLooks, width, height };
  }
  const frames = new Channel<ArrayBuffer | number[]>();
  frames.onmessage = onFrame;
  return invoke<LookInfo>('look_channel', { channel, frames });
}

export async function stopLook(look: number): Promise<void> {
  if (isTauri()) await invoke('stop_look', { look });
}

/** Stops previewing; channels someone watches carry on. */
export async function stopChannelPreview(): Promise<void> {
  if (isTauri()) await invoke('stop_preview');
  else mock.preview = null;
}

// ---------------------------------------------------------------------------------
// External sources

export async function listExternal(): Promise<ExternalView[]> {
  if (!isTauri()) return mockExternal.map((e) => ({ ...e }));
  return invoke<ExternalView[]>('list_external');
}

export async function addExternal(request: ExternalRequest): Promise<ExternalView> {
  if (!isTauri()) {
    await new Promise((r) => setTimeout(r, 250));
    const id = `ext-${mockExternal.length + 1}-${Date.now() % 1000}`;
    const key = null;
    const added: ExternalView =
      request.kind === 'http'
        ? { id, name: request.name, kind: 'http', address: request.url, key: null, state: 'waiting', error: null, video: null, hasAudio: false }
        : request.kind === 'gopro'
          ? { id, name: request.name, kind: 'gopro', address: request.address, key: null, state: 'waiting', error: null, video: null, hasAudio: true }
          : request.kind === 'rtmp'
            ? { id, name: request.name, kind: 'rtmp', address: 'rtmp://192.168.1.20:1935/live', key, state: 'waiting', error: null, video: null, hasAudio: false }
            : { id, name: request.name, kind: 'srt', address: 'srt://192.168.1.20:9710', key, state: 'waiting', error: null, video: null, hasAudio: false };
    mockExternal.push(added);
    return { ...added };
  }
  return invoke<ExternalView>('add_external', { request });
}

/** Gives an RTMP or SRT source a stream key; until then anything that reaches the server can send to it. */
export async function addExternalKey(id: string): Promise<ExternalView> {
  if (!isTauri()) {
    const e = mockExternal.find((x) => x.id === id);
    if (!e) throw new Error('There is no such source.');
    e.key = Math.random().toString(36).slice(2, 12);
    return { ...e };
  }
  return invoke<ExternalView>('add_external_key', { id });
}

export async function removeExternal(id: string): Promise<void> {
  if (!isTauri()) {
    mockExternal = mockExternal.filter((e) => e.id !== id);
    return;
  }
  await invoke('remove_external', { id });
}

// ---------------------------------------------------------------------------------
// Browser preview stand-ins: two monitors and a window, an RTMP source from another PC.

interface MockChannel {
  id: number;
  source: SourceRef;
  available: boolean;
}

const mock: { channels: MockChannel[]; preview: number | null } = {
  channels: [
    { id: 1, source: { kind: 'display', device: '\\\\.\\DISPLAY1' }, available: true },
    { id: 2, source: { kind: 'display', device: '\\\\.\\DISPLAY2' }, available: true },
    { id: 3, source: { kind: 'window', exe: 'SkyRacers.exe', title: 'Sky Racers', app: 'Sky Racers' }, available: true },
  ],
  preview: null,
};

let mockExternal: ExternalView[] = [
  {
    id: 'ext-1',
    name: 'Encoder on the laptop',
    kind: 'rtmp',
    address: 'rtmp://192.168.1.20:1935/live',
    key: 'k7f3q9m2xw',
    state: 'receiving',
    error: null,
    video: { width: 1920, height: 1080, fps: 60 },
    hasAudio: true,
    mode: 'passthrough',
    modeReason: null,
  },
];

function mockChannel(id: number): MockChannel {
  const c = mock.channels.find((x) => x.id === id);
  if (!c) throw new Error('There is no such channel.');
  return c;
}

function mockSize(source: SourceRef): [number, number] {
  if (source.kind === 'display') return source.device.endsWith('2') ? [1920, 1080] : [2560, 1440];
  if (source.kind === 'window') return [2560, 1440];
  return [1920, 1080];
}

async function mockView(): Promise<StudioView> {
  const live = (await liveStatus()).live;
  // While live, Sam and Jordan watch channel 1 and Alex channel 3.
  const direct = (id: number) => (!live ? 0 : id === 1 ? 2 : id === 3 ? 1 : 0);
  return {
    live,
    preview: mock.preview,
    channels: mock.channels.map((c) => {
      const running = mock.preview === c.id || (c.available && direct(c.id) > 0);
      const [width, height] = mockSize(c.source);
      const scaled = height > 1080 ? [1920, 1080] : [width, height];
      return {
        id: c.id,
        name: sourceName(c.source),
        kind: c.source.kind,
        source: c.source,
        available: c.available,
        running,
        info: running ? { width: scaled[0], height: scaled[1], captureWidth: width, captureHeight: height, fps: 60, bitrateKbps: 6000, encoder: 'Browser preview (no encoder)', capture: 'Browser preview', captureNote: null, gpu: '–' } : null,
        direct: c.available ? direct(c.id) : 0,
        thumb: 1,
        error: null,
      };
    }),
  };
}

async function mockPreview(channel: number, preset: string): Promise<PreviewInfo> {
  await new Promise((r) => setTimeout(r, 250));
  const c = mockChannel(channel);
  mock.preview = channel;
  const [width, height] = mockSize(c.source);
  const p = { 'low-latency': [720, 3000], balanced: [1080, 8000], quality: [2160, 18000] }[preset] ?? [720, 3000];
  const h = Math.min(p[0], height);
  return {
    width: Math.round((h * width) / height) & ~1,
    height: h,
    captureWidth: width,
    captureHeight: height,
    fps: 60,
    bitrateKbps: p[1],
    encoder: 'Browser preview (no encoder)',
    gpu: '–',
    preset: { id: preset, label: preset, description: '', maxHeight: p[0], fps: 60, bitrateKbps: p[1] },
  };
}

/** In the browser only: paints a stand-in picture where the decoder would draw. */
export async function paintMockPreview(canvas: HTMLCanvasElement, source: SourceRef): Promise<void> {
  if (isTauri()) return;
  const bitmap = await createImageBitmap(await mockPicture(source, 1280, 720));
  canvas.width = 1280;
  canvas.height = 720;
  canvas.getContext('2d')?.drawImage(bitmap, 0, 0);
  bitmap.close();
}

/** In the browser only: a simple made-up picture of a source: a desktop, a game, a camera's view. */
export function mockPicture(source: SourceRef, width: number, height: number): Promise<Blob> {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const g = canvas.getContext('2d');
  if (!g) return Promise.reject(new Error('no picture yet'));
  const u = width / 640;
  const sky = g.createLinearGradient(0, 0, 0, height);
  if (source.kind === 'window') {
    // A game: sky, hills, a sun.
    sky.addColorStop(0, '#6fb7ff');
    sky.addColorStop(1, '#d9f0ff');
    g.fillStyle = sky;
    g.fillRect(0, 0, width, height);
    g.fillStyle = '#ffe27a';
    g.beginPath();
    g.arc(500 * u, 80 * u, 34 * u, 0, Math.PI * 2);
    g.fill();
    g.fillStyle = '#4caf50';
    g.beginPath();
    g.ellipse(160 * u, 380 * u, 320 * u, 140 * u, 0, 0, Math.PI * 2);
    g.fill();
    g.fillStyle = '#3d8f41';
    g.beginPath();
    g.ellipse(520 * u, 400 * u, 300 * u, 150 * u, 0, 0, Math.PI * 2);
    g.fill();
    g.fillStyle = '#7b4bd6';
    g.fillRect(300 * u, 220 * u, 26 * u, 46 * u);
  } else if (source.kind === 'display') {
    // A desktop: wallpaper, two windows, a taskbar.
    const second = source.device.endsWith('2');
    sky.addColorStop(0, second ? '#2b3a55' : '#0f4c5c');
    sky.addColorStop(1, second ? '#5b6b8c' : '#3aa39a');
    g.fillStyle = sky;
    g.fillRect(0, 0, width, height);
    const win = (x: number, y: number, w: number, h: number, bar: string) => {
      g.fillStyle = '#f4f6f8';
      g.fillRect(x * u, y * u, w * u, h * u);
      g.fillStyle = bar;
      g.fillRect(x * u, y * u, w * u, 18 * u);
      g.fillStyle = '#d6dbe0';
      for (let i = 0; i < 4; i++) g.fillRect((x + 14) * u, (y + 34 + i * 22) * u, (w - 28 - i * 30) * u, 9 * u);
    };
    win(second ? 60 : 40, 40, 300, 200, second ? '#5865f2' : '#2f7de1');
    win(second ? 300 : 280, 120, 280, 180, '#178a6c');
    g.fillStyle = 'rgba(10, 12, 14, 0.85)';
    g.fillRect(0, height - 26 * u, width, 26 * u);
  } else {
    sky.addColorStop(0, '#2a2f36');
    sky.addColorStop(1, '#4a525c');
    g.fillStyle = sky;
    g.fillRect(0, 0, width, height);
    g.fillStyle = '#c9a26b';
    g.fillRect(0, height * 0.7, width, height * 0.3);
    g.fillStyle = '#e8eaed';
    g.beginPath();
    g.arc(320 * u, 190 * u, 60 * u, 0, Math.PI * 2);
    g.fill();
  }
  g.fillStyle = 'rgba(0, 0, 0, 0.45)';
  g.fillRect(16 * u, 16 * u, 200 * u, 30 * u);
  g.fillStyle = '#fff';
  g.font = `${16 * u}px system-ui, sans-serif`;
  g.fillText(sourceName(source), 26 * u, 37 * u);
  return new Promise((resolve, reject) => canvas.toBlob((b) => (b ? resolve(b) : reject(new Error('no picture yet'))), 'image/jpeg', 0.85));
}
