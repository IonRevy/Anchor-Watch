// Sharing in a call: the sources chosen in the share picker, each its own channel offered
// to the people in the voice room, and the quality they all go out at.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { addAudioTrack, autoTracks, endLive, goLive, hostProfile, listPresets, MAX_TRACKS, removeAudioTrack, saveCustomPreset, setHostPreset, setTrackPlays, type Preset, type TrackKind } from './backend';
import { programState } from './studioSettings';
import { setPresence } from './social';
import { addChannel, removeChannel, sameSource, setChannelAvailable, studioChannels, type SourceRef } from './studio';

/** The frame rates the picker offers. */
export const FPS_CHOICES = [5, 24, 30, 60] as const;
export type Fps = (typeof FPS_CHOICES)[number];

export interface ShareQuality {
  /** A built-in preset's id: its size and bitrate at 60 fps. */
  preset: string;
  fps: Fps;
}

const QUALITY_KEY = 'aw.shareQuality';
const DEFAULT_QUALITY: ShareQuality = { preset: 'low-latency', fps: 60 };

export function savedQuality(): ShareQuality {
  try {
    const q = JSON.parse(localStorage.getItem(QUALITY_KEY) ?? 'null');
    if (q && typeof q.preset === 'string' && FPS_CHOICES.includes(q.fps)) return q;
  } catch {
    // An unreadable choice: the default.
  }
  return { ...DEFAULT_QUALITY };
}

/** The built-in presets (Low latency, Balanced, Quality), without Custom. */
export async function qualityPresets(): Promise<Preset[]> {
  return (await listPresets()).presets.filter((p) => p.id !== 'custom');
}

/**
 * A bitrate for a preset at a lower frame rate: fewer frames need fewer bits, though not
 * in proportion (each frame then changes more), and never below 1 Mbit/s.
 */
export function bitrateAt(preset: Preset, fps: number): number {
  if (fps >= preset.fps) return preset.bitrateKbps;
  return Math.max(1000, Math.round((preset.bitrateKbps * Math.pow(fps / preset.fps, 0.6)) / 100) * 100);
}

/** Uses `q` for everything shared from now: the preset itself at its own rate, else a Custom one. */
export async function applyQuality(q: ShareQuality): Promise<void> {
  try {
    localStorage.setItem(QUALITY_KEY, JSON.stringify(q));
  } catch {
    // Not remembered; it still applies now.
  }
  const preset = (await qualityPresets()).find((p) => p.id === q.preset);
  if (!preset) return;
  if (q.fps === preset.fps) await setHostPreset(preset.id);
  else await saveCustomPreset({ maxHeight: preset.maxHeight, fps: q.fps, bitrateKbps: bitrateAt(preset, q.fps) });
}

/** The group a voice room (`group/channel`) is in: clips of its streams go in that group's folder. */
export function groupOf(room: string): string {
  return room.split('/')[0];
}

/** What is shared now: the channels offered while live. */
export async function sharedSources(): Promise<SourceRef[]> {
  const view = await studioChannels();
  return view.live ? view.channels.filter((c) => c.available).map((c) => c.source) : [];
}

/**
 * Shares exactly `sources` with the people in `room`, each on its own channel: channels
 * for sources no longer chosen are removed, new ones added, and all offered to that group
 * only. No sources stops sharing.
 */
export async function shareSources(room: string, sources: SourceRef[], quality?: ShareQuality): Promise<void> {
  if (!sources.length) return stopSharing();
  if (quality) await applyQuality(quality);
  await addSourceTracks(sources);
  // The Studio's program is its own channel: never shared, removed or matched here.
  const program = (await programState()).channel;
  // The Studio's program is never a share, whether or not the Studio is open.
  const shares = (v: Awaited<ReturnType<typeof studioChannels>>) => v.channels.filter((c) => c.id !== program && c.source.kind !== 'program');
  let view = await studioChannels();
  for (const c of shares(view)) if (!sources.some((s) => sameSource(s, c.source))) view = await removeChannel(c.id);
  for (const s of sources) if (!shares(view).some((c) => sameSource(c.source, s))) view = await addChannel(s);
  for (const c of shares(view)) if (!c.available) view = await setChannelAvailable(c.id, true);
  // The room itself, not its group: this PC then lets only who is in the room watch.
  if (isTauri()) await invoke('set_share_scope', { group: room });
  if (!view.live) await goLive();
  await setPresence({ live: true });
}

/** The tracks made here for shared apps (their ids), kept so they are taken away again even after the app was closed mid-share. */
const MADE_KEY = 'aw.share.madeTracks';

function madeTracks(): number[] {
  try {
    const made = JSON.parse(localStorage.getItem(MADE_KEY) ?? '[]');
    return Array.isArray(made) ? made.filter((id) => typeof id === 'number') : [];
  } catch {
    return [];
  }
}

function keepMade(ids: number[]) {
  try {
    localStorage.setItem(MADE_KEY, JSON.stringify(ids));
  } catch {
    // Not kept: a track made now stays if the app closes before the share ends.
  }
}

/**
 * Takes away the tracks made for shared apps, all of them or those whose app is not in
 * `keep`. Only while not live: a track cannot go from under the viewers' connections.
 */
async function dropMadeTracks(keep: SourceRef[] = []): Promise<void> {
  const made = madeTracks();
  if (!made.length) return;
  const tracks = (await hostProfile()).tracks;
  const left: number[] = [];
  for (const id of made) {
    const track = tracks.find((t) => t.id === id);
    if (!track) continue;
    const shared = keep.some((s) => s.kind === 'window' && !!s.exe && s.exe.toLowerCase() === track.target?.toLowerCase());
    if (shared || (await removeAudioTrack(id).then(() => false, () => true))) left.push(id);
  }
  keepMade(left);
}

/**
 * A track for each shared screen (the Desktop) and app (its own sound), when Settings ›
 * Voice and Video › Video says so. Tracks can only be added while not live (viewers'
 * connections are set up with the tracks there are), so a share that is running ends
 * for a moment and starts again with the new track; viewers reconnect on their own.
 * An app's track is the share's: it goes when the share ends (`dropMadeTracks`).
 */
async function addSourceTracks(sources: SourceRef[]): Promise<void> {
  // Left from a share that ended without saying so (the app was closed while sharing).
  if (!(await studioChannels()).live) await dropMadeTracks(sources);
  if (!(await autoTracks())) return;
  const tracks = (await hostProfile()).tracks;
  const wanted: { kind: TrackKind; target: string | null; name: string }[] = [];
  const has = (kind: TrackKind, target: string | null) =>
    [...tracks, ...wanted].some((t) => t.kind === kind && (target === null || t.target?.toLowerCase() === target.toLowerCase()));
  for (const s of sources) {
    if (s.kind === 'display' && !has('desktop', null)) wanted.push({ kind: 'desktop', target: null, name: 'Desktop' });
    if (s.kind === 'window' && s.exe && !has('app', s.exe)) wanted.push({ kind: 'app', target: s.exe, name: s.app || s.exe.replace(/\.exe$/i, '') });
  }
  const room = MAX_TRACKS - tracks.length;
  if (!wanted.length || room <= 0) return;
  if ((await studioChannels()).live) {
    await endLive();
    // The apps no longer shared: their tracks go while the share is down anyway.
    await dropMadeTracks(sources);
  }
  for (const t of wanted.slice(0, room)) {
    const added = await addAudioTrack(t);
    await setTrackPlays(added.id, 'source');
    if (t.kind === 'app') keepMade([...madeTracks(), added.id]);
  }
}

export async function stopSharing(): Promise<void> {
  // The Studio streams and records on its own: ending a share takes nothing from it.
  await endLive().catch(() => {});
  // A channel goes on capturing its screen, window or camera for as long as it exists,
  // offered or not (Windows keeps its border around what is captured): the shared ones
  // are removed. The Studio's program is its own channel and stays.
  const program = (await programState()).channel;
  const view = await studioChannels();
  for (const c of view.channels) {
    if (c.id !== program && c.source.kind !== 'program') await removeChannel(c.id).catch(() => {});
  }
  if (isTauri()) await invoke('set_share_scope', { group: null });
  // The tracks made for the apps that were shared go with the share.
  await dropMadeTracks().catch(() => {});
  await setPresence({ live: false });
}
