// The Rust side of the app. Every call is guarded so the UI also runs in a plain browser
// (`npm run dev`) for layout work, where there is no Tauri backend; there the calls
// return sample data instead.
import { convertFileSrc, invoke, isTauri } from '@tauri-apps/api/core';

export interface MonitorInfo {
  index: number;
  name: string;
  width: number;
  height: number;
  primary: boolean;
}

export interface Preset {
  id: string;
  label: string;
  description: string;
  maxHeight: number;
  fps: number;
  bitrateKbps: number;
}

/** A window that can be shared. */
export interface WindowInfo {
  /** Valid while the window is open. */
  id: string;
  title: string;
  /** The app's name, e.g. "Google Chrome". */
  app: string;
  exe: string;
  width: number;
  height: number;
  minimized: boolean;
  /** It looks like a game's window (the back end's `games`). */
  game: boolean;
}

export interface PresetList {
  presets: Preset[];
}

/** The parts of a quality the host can change; saved as the Custom preset. */
export interface CustomSettings {
  maxHeight: number;
  fps: number;
  bitrateKbps: number;
}

/** The id of the Custom preset, listed after the built-in ones once the host makes it. */
export const CUSTOM_PRESET = 'custom';

export interface PreviewInfo {
  width: number;
  height: number;
  captureWidth: number;
  captureHeight: number;
  fps: number;
  bitrateKbps: number;
  encoder: string;
  gpu: string;
  preset: Preset;
}

/** What feeds an audio track: everything the PC plays, one app, or an input. */
export type TrackKind = 'desktop' | 'app' | 'input';

/** Why a track has no sound. */
export interface TrackNote {
  kind: 'waiting' | 'failed';
  message: string;
}

/** One of the host's audio tracks, in the order viewers get them. */
export interface HostTrack {
  id: number;
  name: string;
  kind: TrackKind;
  /** App: its executable (Spotify.exe). Input: the device's id, or null for the Windows default. */
  target: string | null;
  send: boolean;
  /** 1 leaves it as captured; up to 4 (+12 dB). */
  gain: number;
  /** Sound is coming in. */
  available: boolean;
  note: TrackNote | null;
  /** For viewers: kept for clips only, with its own picture, or always. */
  plays: 'muted' | 'source' | 'always';
}

export interface TrackChange {
  name?: string;
  send?: boolean;
  gain?: number;
  target?: string | null;
}

/** An app with sound on this PC. */
export interface AudioApp {
  exe: string;
  name: string;
  playing: boolean;
}

/** One running copy of an app with sound, for Share Audio, with its open windows. */
export interface ShareApp extends AudioApp {
  /** The copy's process. */
  pid: number;
  windows: { title: string; exe: string; app: string }[];
  /** It has a window, minimized or not. */
  open: boolean;
}

export interface InputDevice {
  id: string;
  name: string;
  default: boolean;
}

export const MAX_TRACKS = 6;

/** One audio track as viewers see it. */
export interface TrackState {
  name: string;
  sending: boolean;
  available: boolean;
  /** Meant for clips or for another channel: silent unless the viewer turns it up. */
  muted?: boolean;
}

export interface StreamState {
  name: string;
  tracks: TrackState[];
  video: { width: number; height: number; fps: number } | null;
}

export interface HostProfile {
  name: string;
  tracks: HostTrack[];
  /** The quality chosen last time, or the default. */
  preset: string;
}

export interface LiveInfo {
  /** For people: K7Q-4MZ. */
  code: string;
  link: string;
  address: string;
  /** Viewers on the network can find the stream by code. */
  announced: boolean;
  announceError: string | null;
  internet: InternetView;
  /** Seconds since the stream moved to a new address (this PC's network changed). */
  movedSecondsAgo: number | null;
  /** The code on the rendezvous server, while viewers on the internet are let in. */
  rendezvous: { server: string; state: 'connecting' | 'registered' | 'trouble'; message: string | null } | null;
}

/** Whether a rendezvous server answered when it was set. */
export interface RendezvousCheck {
  server: string;
  reachable: boolean;
  message: string;
}

/** Whether viewers on the internet can join. */
export type InternetView =
  | { state: 'off' }
  | { state: 'opening' }
  /** The router forwards the stream: the link works from anywhere. */
  | { state: 'open'; link: string; address: string; how: string }
  /** The internet provider shares one address among many (CGNAT), or there is a second router. */
  | { state: 'shared'; routerIp: string; publicIp: string | null }
  /** The router did not forward; forwarding the ports by hand would make the link work. */
  | { state: 'notForwarded'; link: string; publicIp: string; localIp: string; signalPort: number; mediaPort: number; reason: string }
  | { state: 'offline'; reason: string };

export interface ViewerStatus {
  id: number;
  name: string;
  /** Receiving the stream. */
  connected: boolean;
  /** The connection dropped; the seat is held for the viewer to come back. */
  reconnecting: boolean;
  seconds: number;
  framesSent: number;
  keyframeRequests: number;
  /** The stream goes through the relay rather than straight to this viewer. */
  relayed: boolean;
}

/** This PC's code, link, reachability and viewers; there always is one, live or not. */
export interface LiveStatus extends LiveInfo {
  /** Everyone who gets a stream straight from this PC. */
  viewers: ViewerStatus[];
  /** The channels are offered to the group (sharing, streaming or recording). */
  live: boolean;
  /** This PC's node ID. */
  node: string;
}

export type WatchEvent =
  | { type: 'connected' }
  | { type: 'state'; state: StreamState }
  /** The connection dropped; attempt `attempt` starts in `retryInMs`. `connected` follows when it is back. */
  | { type: 'reconnecting'; attempt: number; retryInMs: number }
  /** For good: the host ended, or rejoining was refused (`message` says why). */
  | { type: 'ended'; reason: 'hostEnded' | 'lost' | 'refused' | 'noPath'; message?: string };

/** A clip in the library. Times are ms since the Unix epoch. */
export interface ClipInfo {
  id: number;
  path: string;
  fileName: string;
  hostName: string;
  /** Where the clip starts on the stream's timeline. */
  inMs: number;
  durationMs: number;
  /** Each audio track and the level it went in at. */
  tracks: { name: string; volume: number }[];
  mixed: boolean;
  bytes: number;
  createdAt: number;
  /** False once the file was moved or deleted outside Anchor Watch. */
  exists: boolean;
}

// ---------------------------------------------------------------------------------
// App

/** Tells the backend the UI has loaded. */
export async function uiReady(): Promise<void> {
  if (isTauri()) await invoke('ui_ready');
}

// ---------------------------------------------------------------------------------
// Host

export async function listMonitors(): Promise<MonitorInfo[]> {
  if (!isTauri()) return [{ index: 0, name: 'Display 1', width: 2560, height: 1440, primary: true }];
  return invoke<MonitorInfo[]>('list_monitors');
}

export async function listPresets(): Promise<PresetList> {
  if (!isTauri()) {
    // Browser preview only; the real list comes from Rust (presets.rs).
    return {
      presets: [
        { id: 'low-latency', label: 'Low latency', description: '720p at 60 fps, 3 Mbit/s: light on the network, so frames arrive sooner.', maxHeight: 720, fps: 60, bitrateKbps: 3000 },
        { id: 'balanced', label: 'Balanced', description: '1080p at 60 fps, 8 Mbit/s.', maxHeight: 1080, fps: 60, bitrateKbps: 8000 },
        { id: 'quality', label: 'Quality', description: "Your screen's own size, up to 4K, at 60 fps: 18 Mbit/s at 4K, less for a smaller screen. Needs a fast network.", maxHeight: 2160, fps: 60, bitrateKbps: 18000 },
        ...(mockCustom ? [mockCustom] : []),
      ],
    };
  }
  return invoke<PresetList>('list_presets');
}

export async function hostProfile(): Promise<HostProfile> {
  if (!isTauri()) {
    return { name: mockName, tracks: [...mockTracks], preset: mockPreset };
  }
  return invoke<HostProfile>('host_profile');
}

/** Sets and keeps the name hosts and viewers see; resolves to the name as stored. */
export async function setDisplayName(name: string): Promise<string> {
  if (!isTauri()) {
    const cleaned = name.trim().replace(/\s+/g, ' ').slice(0, 40);
    if (!cleaned) throw new Error('Enter a name people will recognize.');
    return (mockName = cleaned);
  }
  return invoke<string>('set_display_name', { name });
}

/** Apps with sound on this PC, playing ones first. */
export async function listAudioApps(): Promise<AudioApp[]> {
  if (!isTauri()) {
    return [
      { exe: 'MusicPlayer.exe', name: 'Music Player', playing: true },
      { exe: 'SkyRacers.exe', name: 'Sky Racers', playing: true },
      { exe: 'Talk.exe', name: 'Talk', playing: false },
    ];
  }
  return invoke<AudioApp[]>('list_audio_apps');
}

/** Apps with sound, each running copy on its own, for Share Audio. */
export async function listShareApps(): Promise<ShareApp[]> {
  if (!isTauri()) {
    const win = (title: string, exe: string, app: string) => ({ title, exe, app });
    return [
      { exe: 'MusicPlayer.exe', name: 'Music Player', playing: true, pid: 4100, windows: [win('Music Player', 'MusicPlayer.exe', 'Music Player')], open: true },
      { exe: 'VideoPlayer.exe', name: 'Video Player', playing: true, pid: 5200, windows: [win('Holiday 2025.mp4 - Video Player', 'VideoPlayer.exe', 'Video Player')], open: true },
      { exe: 'VideoPlayer.exe', name: 'Video Player', playing: false, pid: 5300, windows: [win('Lecture 4.mkv - Video Player', 'VideoPlayer.exe', 'Video Player')], open: true },
      { exe: 'Talk.exe', name: 'Talk', playing: false, pid: 6400, windows: [], open: false },
    ];
  }
  return invoke<ShareApp[]>('list_share_apps');
}

/** A plugin share part's program as it stands now (`voice.shared-audio` and the like). */
export interface ShareProgram {
  /** `<plugin>/<part>`. */
  part: string;
  /** Running, whether it plays anything now or not. */
  running: boolean;
  /** It sends its own sound now (its browser extension is linked, say): it can be shared before anything plays. */
  sends: boolean;
  /** What people call it ("Google Chrome"). */
  name: string;
}

/** The plugin share parts that can work here, with how each one's program stands. */
export async function pluginSharePrograms(): Promise<ShareProgram[]> {
  if (!isTauri()) return [];
  return invoke<ShareProgram[]>('plugin_share_programs');
}

export async function listInputs(): Promise<InputDevice[]> {
  if (!isTauri()) {
    return [
      { id: 'yeti', name: 'Microphone (Yeti Stereo Microphone)', default: true },
      { id: 'webcam', name: 'Microphone (HD Webcam)', default: false },
    ];
  }
  return invoke<InputDevice[]>('list_inputs');
}

/** Adds a track after the others. Only while not live. */
export async function addAudioTrack(track: { kind: TrackKind; target: string | null; name: string }): Promise<HostTrack> {
  if (!isTauri()) {
    const added: HostTrack = { id: Math.max(0, ...mockTracks.map((t) => t.id)) + 1, ...track, send: true, gain: 1, available: true, note: null, plays: track.kind === 'input' ? 'muted' : 'source' };
    mockTracks.push(added);
    return added;
  }
  return invoke<HostTrack>('add_audio_track', { track });
}

/** Changes a track; resolves to it as saved. */
export async function updateAudioTrack(id: number, change: TrackChange): Promise<HostTrack> {
  if (!isTauri()) {
    const t = mockTracks.find((x) => x.id === id);
    if (!t) throw new Error('There is no such track.');
    Object.assign(t, change);
    return { ...t };
  }
  return invoke<HostTrack>('update_audio_track', { id, change });
}

/** Removes a track. Only while not live. */
export async function removeAudioTrack(id: number): Promise<void> {
  if (isTauri()) await invoke('remove_audio_track', { id });
  else mockTracks = mockTracks.filter((t) => t.id !== id);
}

/** For viewers: kept for clips only, with its own picture, or always. */
export type TrackPlays = HostTrack['plays'];

/** Sets who hears a voice share's track. */
export async function setTrackPlays(id: number, plays: TrackPlays): Promise<void> {
  if (isTauri()) return invoke('set_track_plays', { id, plays });
  const t = mockTracks.find((x) => x.id === id);
  if (t) t.plays = plays;
}

/** Whether a track is added for each screen or app as it is shared. */
export async function autoTracks(): Promise<boolean> {
  if (!isTauri()) return mockAutoTracks;
  return invoke<boolean>('auto_tracks');
}

export async function setAutoTracks(on: boolean): Promise<void> {
  if (isTauri()) await invoke('set_auto_tracks', { on });
  else mockAutoTracks = on;
}

/** DXGI: Desktop Duplication, which draws nothing on the screen. WGC: Windows Graphics Capture. */
export type CaptureMethod = 'dxgi' | 'wgc';

/** How a screen or a window is captured. */
export interface CaptureChoice {
  method: CaptureMethod;
  /** WGC only: Windows' yellow border is wanted. Not wanted, Windows is asked to leave it out, which Windows 11 does. */
  outline: boolean;
}

export const CAPTURE_DEFAULT: CaptureChoice = { method: 'dxgi', outline: false };

/** How what is shared in a call is captured. The Studio's sources each have their own choice. */
export async function shareCapture(): Promise<CaptureChoice> {
  if (!isTauri()) return mockCapture;
  return invoke<CaptureChoice>('share_capture_choice');
}

/** Takes effect for what is shared from now on. */
export async function setShareCapture(capture: CaptureChoice): Promise<void> {
  if (isTauri()) await invoke('set_share_capture', { capture });
  else mockCapture = capture;
}

export type GpuChoice = 'auto' | 'saving' | 'performance';

/** Windows' graphics preference for the app: which card it is started on, where a PC has more than one. */
export interface GpuPreferenceView {
  preference: GpuChoice;
  /** Not what the app was started with: it takes effect at the next start. */
  pending: boolean;
  cards: number;
  savingCard: string | null;
  performanceCard: string | null;
}

let mockGpu: GpuPreferenceView = { preference: 'auto', pending: false, cards: 2, savingCard: 'Graphics card B', performanceCard: 'Graphics card A' };

export async function gpuPreference(): Promise<GpuPreferenceView> {
  if (!isTauri()) return mockGpu;
  return invoke<GpuPreferenceView>('gpu_preference');
}

/** Windows keeps the choice for the app and reads it when the app next starts. */
export async function setGpuPreference(preference: GpuChoice): Promise<GpuPreferenceView> {
  if (!isTauri()) return (mockGpu = { ...mockGpu, preference, pending: preference !== 'auto' });
  return invoke<GpuPreferenceView>('set_gpu_preference', { preference });
}

let mockShareHevc = false;

/** Whether this PC's shares go out in HEVC while everyone watching can show it (they are H.264 otherwise). */
export async function shareHevc(): Promise<boolean> {
  if (!isTauri()) return mockShareHevc;
  return invoke<boolean>('share_hevc');
}

/** Takes effect within a couple of seconds, on what is being shared too. */
export async function setShareHevc(on: boolean): Promise<void> {
  if (isTauri()) await invoke('set_share_hevc', { on });
  else mockShareHevc = on;
}

/**
 * For someone watching `streamer`: the id of the plugin to ask them for, when their shares
 * would be HEVC and this PC, having nothing to show HEVC with, is what keeps them in H.264.
 */
export async function hevcNotice(streamer: string): Promise<string | null> {
  if (!isTauri()) return null;
  return invoke<string | null>('hevc_notice', { streamer });
}

let hidesBorder: Promise<boolean> | null = null;

/** Whether this Windows leaves the yellow border out of a WGC capture when asked (Windows 11 does). */
export function captureHidesBorder(): Promise<boolean> {
  return (hidesBorder ??= isTauri() ? invoke<boolean>('capture_hides_border').catch(() => false) : Promise.resolve(false));
}

/** Windows that can be shared. */
export async function listWindows(): Promise<WindowInfo[]> {
  if (!isTauri()) {
    return [
      { id: '101', title: 'Sky Racers', app: 'Sky Racers', exe: 'SkyRacers.exe', width: 2560, height: 1440, minimized: false, game: true },
      { id: '102', title: 'Inbox - Mail', app: 'Mail', exe: 'Mail.exe', width: 1400, height: 900, minimized: false, game: false },
      { id: '103', title: 'Music Player', app: 'Music Player', exe: 'MusicPlayer.exe', width: 1200, height: 800, minimized: true, game: false },
    ];
  }
  return invoke<WindowInfo[]>('list_windows');
}

/** Remembers the quality preset. */
export async function setHostPreset(preset: string): Promise<void> {
  if (isTauri()) await invoke('set_host_preset', { preset });
  else mockPreset = preset;
}

/** Saves the Custom preset and chooses it; resolves to it as the preset list shows it. */
export async function saveCustomPreset(custom: CustomSettings): Promise<Preset> {
  if (!isTauri()) {
    mockPreset = CUSTOM_PRESET;
    const mbps = custom.bitrateKbps / 1000;
    return (mockCustom = {
      id: CUSTOM_PRESET,
      label: 'Custom',
      description: `Up to ${custom.maxHeight}p at ${custom.fps} fps, ${mbps} Mbit/s. Your own settings.`,
      ...custom,
    });
  }
  return invoke<Preset>('save_custom_preset', { custom });
}

/** Offers the available channels to the group. */
export async function goLive(): Promise<LiveInfo> {
  if (!isTauri()) {
    mockLive = true;
    return mockInfo();
  }
  return invoke<LiveInfo>('go_live');
}

/** The rendezvous server, if one is set. */
export async function rendezvousServer(): Promise<string | null> {
  if (!isTauri()) return mockRendezvous;
  return invoke<string | null>('rendezvous_server');
}

/** Sets the rendezvous server (null: none) and checks that it answers. */
export async function setRendezvousServer(url: string | null): Promise<RendezvousCheck | null> {
  if (!isTauri()) {
    mockRendezvous = url;
    return url ? { server: url.replace(/^https?:\/\//, ''), reachable: true, message: 'It answers.' } : null;
  }
  return invoke<RendezvousCheck | null>('set_rendezvous_server', { url });
}

/**
 * Lets friends and viewers on other networks reach this PC (the router is asked to
 * forward the app's ports), or stops it. The choice is remembered.
 */
export async function setInternet(on: boolean): Promise<InternetView> {
  if (!isTauri()) {
    mockInternet = on ? { state: 'open', link: 'anchorwatch://join/K7Q4MZ?at=203.0.113.7:47800', address: '203.0.113.7:47800', how: 'UPnP on Router' } : { state: 'off' };
    return mockInternet;
  }
  return invoke<InternetView>('set_internet', { on });
}

let mockDht = true;

/** Whether friends are also found through the BitTorrent Mainline DHT. */
export async function dhtEnabled(): Promise<boolean> {
  if (!isTauri()) return mockDht;
  return invoke<boolean>('dht_enabled');
}

/** Switches finding friends through the DHT on or off. */
export async function setDhtEnabled(on: boolean): Promise<boolean> {
  if (!isTauri()) return (mockDht = on);
  return invoke<boolean>('set_dht_enabled', { on });
}

/** A STUN or TURN server for the page's WebRTC connections, as RTCPeerConnection takes it. */
export type IceServer = { urls: string[]; username?: string; credential?: string };

/** The public STUN servers, as Rust lists them too (`aw_transport::nat::stun::DEFAULT_SERVERS`): what the page has before Rust's list arrives, and outside the app. */
export const STUN_SERVERS: IceServer[] = [{ urls: ['stun:stun.cloudflare.com:3478', 'stun:stun.l.google.com:19302'] }];

/** The STUN and TURN servers to connect with right now (friends' relays among them). */
export async function iceServers(): Promise<IceServer[]> {
  if (!isTauri()) return STUN_SERVERS;
  return invoke<IceServer[]>('ice_servers');
}

/** A friend whose calls or streams go through this PC's relay. */
export type RelayUser = { id: string; name: string; rateMbps: number; totalMb: number; expiresInS: number };

/** Settings › Network › Help friends connect: the relay this PC offers its friends. */
export type RelayStatus = {
  /** The switch, as the user set it. */
  on: boolean;
  /** Whether this PC can relay right now: the switch above is on and the router forwards. */
  eligible: boolean;
  /** Why not, in a sentence, when not eligible ('' when eligible). */
  why: string;
  /** The address friends reach the relay at, while it runs; null otherwise. */
  address: string | null;
  /** Mbit/s the relay may use in all, both directions. */
  capMbps: number;
  /** How many friends can use it at once. */
  slots: number;
  users: RelayUser[];
};

let mockRelay: RelayStatus = { on: false, eligible: false, why: '', address: null, capMbps: 20, slots: 4, users: [] };

/** The relay as the browser preview shows it: it runs whenever the internet switch is open. */
function mockRelayView(): RelayStatus {
  const open = mockInternet.state === 'open';
  return {
    ...mockRelay,
    eligible: mockRelay.on && open,
    why: mockRelay.on && !open ? 'The router does not forward to this PC, so friends cannot reach a relay here.' : '',
    address: mockRelay.on && open ? '203.0.113.7:47801' : null,
    users: mockRelay.on && open ? [{ id: 'eeeeeeeeeeeeeeee', name: 'Ana', rateMbps: 2.4, totalMb: 118, expiresInS: 540 }] : [],
  };
}

/** Whether and how this PC relays friends' calls and streams. */
export async function relayStatus(): Promise<RelayStatus> {
  if (!isTauri()) return mockRelayView();
  return invoke<RelayStatus>('relay_status');
}

/** Switches relaying for friends on or off; the choice is remembered. */
export async function setHelpFriends(on: boolean): Promise<RelayStatus> {
  if (!isTauri()) {
    mockRelay = { ...mockRelay, on };
    return mockRelayView();
  }
  return invoke<RelayStatus>('set_help_friends', { on });
}

/** Caps what the relay may use, in Mbit/s both directions together. */
export async function setRelayCap(mbps: number): Promise<RelayStatus> {
  if (!isTauri()) {
    mockRelay = { ...mockRelay, capMbps: mbps };
    return mockRelayView();
  }
  return invoke<RelayStatus>('set_relay_cap', { mbps });
}

export type OutputProtocol = 'whip' | 'rtmp' | 'srt';

/** Sending to a server as well as to viewers. */
export type OutputStatus = {
  protocol: OutputProtocol;
  server: string;
  framesSent: number;
  /** Pictures left out because the connection could not keep up. */
  framesDropped: number;
  keyframeRequests: number;
  kbps: number;
  /** Video frames sent a second, over the last few seconds. */
  fps: number;
} & (
  | { state: 'connecting' }
  | { state: 'listening'; port: number }
  | { state: 'sending' }
  | { state: 'retrying'; attempt: number; inMs: number; reason: string }
  | { state: 'failed'; reason: string }
);

export async function stopOutput(): Promise<void> {
  if (isTauri()) await invoke('stop_output');
  else mockOutputs = [];
}

/** The plain browser's outputs: what a stream started there is "sent" to. */
let mockOutputs: TargetStatus[] = [];
export function setMockOutputs(list: TargetStatus[]) {
  mockOutputs = list;
}

/** How sending to one of the places in Settings › Studio › Connections goes. */
export type TargetStatus = OutputStatus & { id: string };

/** Every place the program is sent to now; empty when nothing is sent. */
export async function outputStatuses(): Promise<TargetStatus[]> {
  // The plain browser: figures that move a little, as real ones do.
  if (!isTauri()) return (mockOutputs = mockOutputs.map((o) => ({ ...o, framesSent: o.framesSent + 60, kbps: Math.round(o.kbps * (0.98 + Math.random() * 0.04)) })));
  return invoke<TargetStatus[]>('output_status');
}

/**
 * Several outputs as one, for where there is room for one line: sending if any of them
 * is (with all their bitrates together), else whatever the first that has not failed is
 * doing, else the first failure. null when nothing is sent.
 */
export function outputSummary(all: OutputStatus[]): OutputStatus | null {
  if (!all.length) return null;
  const sending = all.filter((o) => o.state === 'sending');
  const shown = sending[0] ?? all.find((o) => o.state !== 'failed') ?? all[0];
  return {
    ...shown,
    server: all.length > 1 ? `${sending.length || all.length} of ${all.length} services` : shown.server,
    kbps: sending.reduce((sum, o) => sum + o.kbps, 0) || shown.kbps,
    framesSent: Math.max(...all.map((o) => o.framesSent)),
    framesDropped: all.reduce((sum, o) => sum + o.framesDropped, 0),
  };
}

export async function outputStatus(): Promise<OutputStatus | null> {
  return outputSummary(await outputStatuses());
}

export async function endLive(): Promise<void> {
  if (isTauri()) await invoke('end_live');
  else mockLive = false;
}

/** This PC's code, link, reachability and viewers; `live` says whether the channels are offered. */
export async function liveStatus(): Promise<LiveStatus> {
  if (!isTauri()) {
    return {
      ...mockInfo(),
      live: mockLive,
      node: 'aaaaaaaaaaaaaaaa',
      viewers: !mockLive
        ? []
        : [
            { id: 1, name: 'Ana', connected: true, reconnecting: false, seconds: 95, framesSent: 5700, keyframeRequests: 0, relayed: true },
            { id: 2, name: 'Alex', connected: false, reconnecting: false, seconds: 1, framesSent: 0, keyframeRequests: 0, relayed: false },
            { id: 3, name: 'Jordan', connected: false, reconnecting: true, seconds: 412, framesSent: 0, keyframeRequests: 0, relayed: false },
          ],
    };
  }
  return invoke<LiveStatus>('live_status');
}

// ---------------------------------------------------------------------------------
// Clips

/** Every clip saved, newest first. */
export async function listClips(): Promise<ClipInfo[]> {
  if (!isTauri()) return [...mockClips];
  return invoke<ClipInfo[]>('list_clips');
}

/** A URL the page can play a clip from (listClips lets the page read the clip files). */
export function clipUrl(path: string): string | null {
  return isTauri() ? convertFileSrc(path) : (mockClipUrls.get(path) ?? null);
}

/** Opens Explorer with the clip selected. */
export async function showClip(id: number): Promise<void> {
  if (isTauri()) await invoke('show_clip', { id });
}

/** Opens one of the clip browser's folders in Explorer, by its tab's key (`ClipFolder.key`). */
export async function openClipsFolder(key: string): Promise<void> {
  if (isTauri()) await invoke('open_clips_folder', { key });
}

/** Moves the clip's file to the Recycle Bin and takes it off the list. */
export async function deleteClip(id: number): Promise<void> {
  if (isTauri()) await invoke('delete_clip', { id });
  else mockClips = mockClips.filter((c) => c.id !== id);
}

// ---------------------------------------------------------------------------------
// Browser preview stand-ins

let mockLive = false;
let mockInternet: InternetView = { state: 'off' };

function mockInfo(): LiveInfo {
  return {
    code: 'K7Q-4MZ',
    link: 'anchorwatch://join/K7Q4MZ?at=192.168.1.20:47800',
    address: '192.168.1.20:47800',
    announced: mockLive,
    announceError: null,
    internet: mockInternet,
    rendezvous: null,
    movedSecondsAgo: null,
  };
}
let mockTracks: HostTrack[] = [
  { id: 2, name: 'Microphone', kind: 'input', target: null, send: true, gain: 1.41, available: true, note: null, plays: 'muted' },
  { id: 4, name: 'Voice chat', kind: 'app', target: 'Anchor Watch.exe', send: true, gain: 1, available: true, note: null, plays: 'muted' },
  { id: 1, name: 'Desktop', kind: 'desktop', target: null, send: true, gain: 1, available: true, note: null, plays: 'source' },
  { id: 3, name: 'Sky Racers', kind: 'app', target: 'SkyRacers.exe', send: true, gain: 1, available: false, note: { kind: 'waiting', message: "SkyRacers isn't running. The track picks it up when it starts." }, plays: 'source' },
];
let mockAutoTracks = true;
let mockCapture: CaptureChoice = CAPTURE_DEFAULT;
let mockName = 'Sam';
let mockRendezvous: string | null = null;
let mockPreset = 'low-latency';
let mockCustom: Preset | null = null;
let mockClips: ClipInfo[] = [
  { id: 8, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Harbor Crew\\Photo finish.mp4', fileName: 'Photo finish.mp4', hostName: 'Ben', inMs: Date.now() - 730000, durationMs: 30000, tracks: [{ name: 'Desktop', volume: 1 }, { name: 'Microphone', volume: 1 }], mixed: true, bytes: 24e6, createdAt: Date.now() - 720000, exists: true },
  { id: 7, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Harbor Crew\\Ana wins the lap.mp4', fileName: 'Ana wins the lap.mp4', hostName: 'Ana', inMs: Date.now() - 11410000, durationMs: 45000, tracks: [{ name: 'Desktop', volume: 1 }, { name: 'Microphone', volume: 1 }], mixed: true, bytes: 37e6, createdAt: Date.now() - 11400000, exists: true },
  { id: 6, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Harbor Crew\\Mira laughing.mp4', fileName: 'Mira laughing.mp4', hostName: 'Mira', inMs: Date.now() - 90010000, durationMs: 12000, tracks: [{ name: 'Microphone', volume: 1 }], mixed: true, bytes: 9e6, createdAt: Date.now() - 90000000, exists: true },
  { id: 5, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Harbor Crew\\Summit view.mp4', fileName: 'Summit view.mp4', hostName: 'Ana', inMs: Date.now() - 264010000, durationMs: 62000, tracks: [{ name: 'Desktop', volume: 1 }], mixed: true, bytes: 51e6, createdAt: Date.now() - 264000000, exists: true },
  { id: 4, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Ben explains the map.mp4', fileName: 'Ben explains the map.mp4', hostName: 'Ben', inMs: Date.now() - 180010000, durationMs: 95000, tracks: [{ name: 'Desktop', volume: 1 }, { name: 'Microphone', volume: 1 }], mixed: true, bytes: 70e6, createdAt: Date.now() - 180000000, exists: true },
  { id: 3, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Late night build.mp4', fileName: 'Late night build.mp4', hostName: 'Ana', inMs: Date.now() - 540010000, durationMs: 20000, tracks: [{ name: 'Desktop', volume: 1 }], mixed: true, bytes: 15e6, createdAt: Date.now() - 540000000, exists: true },
  { id: 2, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Studio\\Stream highlight.mp4', fileName: 'Stream highlight.mp4', hostName: 'Sam', inMs: Date.now() - 36010000, durationMs: 30000, tracks: [{ name: 'Stream', volume: 1 }], mixed: true, bytes: 28e6, createdAt: Date.now() - 36000000, exists: true },
  { id: 1, path: 'C:\\Users\\Sam\\Videos\\Anchor Clips\\Recordings\\Recording 2026-12-10 20.14.mp4', fileName: 'Recording 2026-12-10 20.14.mp4', hostName: 'Sam', inMs: Date.now() - 82810000, durationMs: 2710000, tracks: [{ name: 'Stream', volume: 1 }], mixed: true, bytes: 1900e6, createdAt: Date.now() - 82800000, exists: true },
];
/** The browser preview's clips as the page can play them: a second of a painted scene each, recorded here once. */
const mockClipUrls = new Map<string, string>();
async function mockClipVideo(path: string, n: number): Promise<void> {
  const canvas = document.createElement('canvas');
  canvas.width = 640;
  canvas.height = 360;
  const g = canvas.getContext('2d')!;
  const hue = (n * 67) % 360;
  const draw = (t: number) => {
    const sky = g.createLinearGradient(0, 0, 0, 360);
    sky.addColorStop(0, `hsl(${hue} 45% 26%)`);
    sky.addColorStop(1, `hsl(${(hue + 40) % 360} 60% 68%)`);
    g.fillStyle = sky;
    g.fillRect(0, 0, 640, 360);
    g.fillStyle = `hsl(${(hue + 20) % 360} 80% 88%)`;
    g.beginPath();
    g.arc(470 - n * 30, 110, 34, 0, Math.PI * 2);
    g.fill();
    for (const [i, top] of [0.52, 0.62, 0.74].entries()) {
      g.fillStyle = `hsl(${(hue + 150 + i * 12) % 360} 32% ${34 - i * 9}%)`;
      g.beginPath();
      g.moveTo(0, 360);
      for (let x = 0; x <= 640; x += 8) g.lineTo(x, 360 * top + Math.sin(x / (70 + i * 40) + n + i * 2) * 22);
      g.lineTo(640, 360);
      g.fill();
    }
    g.fillStyle = '#e0566f';
    g.beginPath();
    g.roundRect(120 + t * 40 + n * 25, 286, 84, 28, 8);
    g.roundRect(138 + t * 40 + n * 25, 270, 46, 22, 7);
    g.fill();
  };
  draw(0);
  const recorder = new MediaRecorder(canvas.captureStream(15), { mimeType: 'video/webm' });
  const parts: Blob[] = [];
  recorder.ondataavailable = (e) => parts.push(e.data);
  const done = new Promise<void>((ok) => (recorder.onstop = () => ok()));
  recorder.start();
  for (let i = 1; i <= 12; i++) {
    await new Promise((r) => setTimeout(r, 70));
    draw(i / 12);
  }
  recorder.stop();
  await done;
  mockClipUrls.set(path, URL.createObjectURL(new Blob(parts, { type: 'video/webm' })));
}
if (!isTauri() && typeof MediaRecorder !== 'undefined') for (const c of mockClips) void mockClipVideo(c.path, c.id).catch(() => {});
