// The Studio's own audio sources (studio_audio.rs). A voice share's tracks are another
// thing (backend.ts): the two share the mute button and nothing else. Each source has a
// volume, a mute, effects and the tracks it is in; streaming sends one of the six tracks,
// a recording keeps the ones chosen for it. As everywhere, the calls also run in a plain
// browser with sample data.
import { invoke, isTauri } from '@tauri-apps/api/core';
import type { TrackKind, TrackNote } from './backend';

export type AudioEffect =
  | { kind: 'gain'; db: number }
  | { kind: 'noiseGate'; thresholdDb: number; attackMs: number; holdMs: number; releaseMs: number }
  | { kind: 'compressor'; thresholdDb: number; ratio: number; attackMs: number; releaseMs: number; makeupDb: number }
  | { kind: 'limiter'; ceilingDb: number; releaseMs: number }
  | { kind: 'equalizer'; lowDb: number; midDb: number; highDb: number }
  | { kind: 'highPass'; hz: number }
  | { kind: 'noiseSuppression' }
  /** For the Desktop: apps left out of it. `sources`: the apps that are audio sources of their own; `apps`: these, by executable. */
  | { kind: 'leaveOut'; sources: boolean; apps: string[] }
  /** A plugin's audio filter (role studio.audio-filter): `part` is `<plugin id>/<part id>`, `settings` its values by key. */
  | { kind: 'plugin'; part: string; settings: Record<string, number> };

/** One effect in a source's list: the first is on top, and is applied last. */
export type AudioEffectItem = AudioEffect & { id: number; on: boolean };

export interface StudioAudioSource {
  id: number;
  name: string;
  kind: TrackKind;
  /** App: its executable. Input: the device's id, or null for the Windows default. */
  target: string | null;
  /** 1 leaves it as captured; up to 4. */
  gain: number;
  muted: boolean;
  /** Not shown in the Studio's Audio panel (it still sounds). */
  hidden: boolean;
  /** The six tracks: which it is in. */
  tracks: boolean[];
  effects: AudioEffectItem[];
  /** One channel: left and right mixed into one. Otherwise the two stay apart, each with its own level. */
  mono: boolean;
  /** Sound is coming in. */
  available: boolean;
  note: TrackNote | null;
}

export interface StudioAudioChange {
  name?: string;
  gain?: number;
  muted?: boolean;
  hidden?: boolean;
  tracks?: boolean[];
  effects?: AudioEffectItem[];
  mono?: boolean;
}

export const STUDIO_TRACKS = 6;
export const MAX_AUDIO_SOURCES = 12;

export async function studioAudioSources(): Promise<StudioAudioSource[]> {
  if (!isTauri()) return structuredClone(mock);
  return invoke<StudioAudioSource[]>('studio_audio_sources');
}

/** Adds a source after the others, on track 1. Rejects for one the Studio has already. */
export async function addStudioAudio(source: { kind: TrackKind; target: string | null; name: string }): Promise<StudioAudioSource> {
  if (!isTauri()) {
    if (mock.some((s) => s.kind === source.kind && (s.target ?? '').toLowerCase() === (source.target ?? '').toLowerCase())) throw new Error('The Studio has that audio source already.');
    const added: StudioAudioSource = { id: Math.max(0, ...mock.map((s) => s.id)) + 1, ...source, gain: 1, muted: false, hidden: false, tracks: [true, false, false, false, false, false], effects: [], mono: source.kind === 'input', available: true, note: null };
    mock.push(added);
    return structuredClone(added);
  }
  return invoke<StudioAudioSource>('add_studio_audio', { source });
}

export async function updateStudioAudio(id: number, change: StudioAudioChange): Promise<StudioAudioSource> {
  if (!isTauri()) {
    const s = mock.find((x) => x.id === id);
    if (!s) throw new Error('There is no such audio source.');
    Object.assign(s, structuredClone(change));
    return structuredClone(s);
  }
  return invoke<StudioAudioSource>('update_studio_audio', { id, change });
}

/**
 * Which sources sound: those of the scene on the program (when scenes have audio sources
 * of their own), or every one (null).
 */
export async function setStudioAudioScene(sources: number[] | null): Promise<void> {
  if (isTauri()) await invoke('set_studio_audio_scene', { sources });
}

/** Moves a source to place `to` in the list (0 first). */
export async function moveStudioAudio(id: number, to: number): Promise<StudioAudioSource[]> {
  if (!isTauri()) {
    const from = mock.findIndex((s) => s.id === id);
    if (from >= 0) mock.splice(Math.min(to, mock.length - 1), 0, mock.splice(from, 1)[0]);
    return structuredClone(mock);
  }
  return invoke<StudioAudioSource[]>('move_studio_audio', { id, to });
}

export async function removeStudioAudio(id: number): Promise<void> {
  if (!isTauri()) {
    mock = mock.filter((s) => s.id !== id);
    return;
  }
  await invoke('remove_studio_audio', { id });
}

let mock: StudioAudioSource[] = [
  { id: 1, name: 'Desktop', kind: 'desktop', target: null, gain: 1, muted: false, hidden: false, tracks: [true, false, false, false, false, false], effects: [], mono: false, available: true, note: null },
  { id: 2, name: 'Microphone', kind: 'input', target: null, gain: 1, muted: false, hidden: false, tracks: [true, true, false, false, false, false], effects: [], mono: true, available: true, note: null },
];
