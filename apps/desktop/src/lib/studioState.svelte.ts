// The Studio's state, shared by its view (the preview and the scenes, sources and audio
// panels) and its panel under the member list (Launch Studio, Record, Go Live).
//
// A scene is a list of video sources, layered: the first is on top. Each has a place on
// the canvas (moved, sized and turned in the preview; none: as large as fits), effects,
// and can be switched off without being removed. The scene picked in the list is the one
// on the program: there is no separate preview. The page keeps the scenes and hands the
// one on the program to the back end, which draws it.
//
// With "preview scene before transition" on (Settings › Studio › Canvas), a scene clicked
// in the list is the next one: shown beside the program, the one Sources and the canvas
// work on, and put on the program with Switch. Off, a clicked scene goes on at once.
//
// The Studio's audio sources are its own (studio_audio.rs): nothing here touches a voice
// share's tracks. They are the same in every scene, or, with "unique per scene audio
// sources" on, each scene has the ones added to it and only the scene on the program's
// sound. Either way a source is one source with one set of tracks and settings.
//
// The program is one channel of this PC's, not offered to anyone in a call. A stream to a
// service and a recording carry on with the Studio closed; they are ended from here.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { app } from './app.svelte';
import { hostProfile, outputStatuses, outputSummary, type CaptureChoice, type OutputStatus, type TargetStatus, type TrackKind } from './backend';
import { StreamDecoder, unbatch } from './decoder';
import { moved } from './reorder';
import { addChannel, listStudioMonitors, removeChannel, sameSource, sourceName, startChannelPreview, stopChannelPreview, studioChannels, type SourceRef } from './studio';
import { addStudioAudio, moveStudioAudio, removeStudioAudio, setStudioAudioScene, studioAudioSources, updateStudioAudio, type AudioEffectItem, type StudioAudioChange, type StudioAudioSource } from './studioAudio';
import { fitPlace, followsSize, isCaptured, keptShare, MAX_LAYERS, paintMockScene, programLayers, recrop, reshaped, setNextScene, setProgramScene, sizedPlace, type LayerStatus, type Place, type SceneLayer, type Size, type VideoEffectItem } from './studioScene';
import {
  PREVIEW_DEFAULT,
  programState,
  setProgramChannel,
  setStudioPreview,
  startRecording,
  stopRecording,
  studioEndLive,
  studioGoLive,
  studioPreview,
  saveStudioSettings,
  studioSettings,
  type PreviewOptions,
  type ProgramView,
  type RecordMode,
  type StudioConfig,
} from './studioSettings';

/** One layer of a scene. */
export type Layer = SceneLayer;

export interface Scene {
  id: number;
  name: string;
  /** Top first. */
  layers: Layer[];
  /** Its audio sources, by id, while scenes have audio sources of their own. */
  audio?: number[];
}

interface Saved {
  scenes: Scene[];
  /** The scene on the program. */
  active: number;
  /** The program channel, while the Studio has one. */
  channel: number | null;
  /** The first scene was given the main monitor once, so it does not open empty. */
  seeded: boolean;
  /** Each scene has the audio sources added to it, rather than all scenes all of them. */
  sceneAudio: boolean;
}

const KEY = 'aw.studio.scenes';
export const MAX_NAME = 40;
const PROGRAM: SourceRef = { kind: 'program' };

function fresh(): Saved {
  return { scenes: [{ id: 1, name: 'Scene 1', layers: [] }], active: 1, channel: null, seeded: false, sceneAudio: false };
}

/** The scenes in `raw`, if it is text that holds scenes as this page keeps them. */
function read(raw: string | null): Saved | null {
  try {
    const s = JSON.parse(raw ?? 'null') as Saved | null;
    const whole =
      s &&
      Array.isArray(s.scenes) &&
      s.scenes.length &&
      s.scenes.every((x) => Array.isArray(x.layers) && x.layers.every((l) => Array.isArray(l.effects) && 'place' in l)) &&
      s.scenes.some((x) => x.id === s.active);
    return whole ? { ...s, sceneAudio: !!s.sceneAudio } : null;
  } catch {
    return null;
  }
}

/** The page's own copy was missing or could not be used: the back end's is asked for (`restore`). */
let lost = false;

function load(): Saved {
  let raw: string | null = null;
  try {
    raw = localStorage.getItem(KEY);
  } catch {
    // No storage: the back end's copy is all there is.
  }
  const s = read(raw);
  if (s) return s;
  lost = true;
  // What is there and cannot be used is kept in a file, not thrown away.
  if (raw && isTauri()) void invoke('keep_unreadable_scenes', { text: raw }).catch(() => {});
  return fresh();
}

const text = (e: unknown) => (e instanceof Error ? e.message : String(e));
const text_of = text;

class Studio {
  saved = $state<Saved>(load());
  config = $state<StudioConfig | null>(null);
  program = $state<ProgramView | null>(null);
  output = $state<OutputStatus | null>(null);
  /** How sending goes to each service that is on, while live: `output` is these as one. */
  outputs = $state<TargetStatus[]>([]);
  /** The Studio's audio sources, in the order they are listed. */
  audio = $state<StudioAudioSource[]>([]);
  /** Each audio source's loudness now, in dB, by its id. */
  levels = $state<Record<number, number>>({});
  /** The same for its left and its right channel. */
  sides = $state<Record<number, [number, number]>>({});
  /** How each layer of the scene on the program is doing, by its id. */
  status = $state<Record<number, LayerStatus>>({});
  /** The canvas the program draws on. */
  canvas = $state<Size>({ width: 1920, height: 1080 });
  /** The layer picked in Sources or in the preview: the one moved and sized there. */
  selected = $state<number | null>(null);
  /** The scene picked to go on the program next, shown beside it meanwhile. */
  next = $state<number | null>(null);
  busy = $state(false);
  /** What the record button starts: a recording, or the clip buffer. Chosen from the button's own list. */
  recordMode = $state<RecordMode>('continuous');
  /** The preview's own options: hidden, its size and its frame rate. */
  preview = $state<PreviewOptions>(PREVIEW_DEFAULT);
  /** What the preview says while it has no picture. */
  note = $state('');
  /** The preview has a picture. */
  picture = $state(false);
  now = $state(Date.now());

  #decoder: StreamDecoder | null = null;
  #canvas: HTMLCanvasElement | null = null;
  #timers: ReturnType<typeof setInterval>[] = [];
  #watch: ReturnType<typeof setInterval> | null = null;
  /** How each place the stream is sent to was doing at the last look, by its id. */
  #sent: Record<string, string> = {};
  /** Counts opens: what an earlier open was still doing when it closed is dropped. */
  #opened = 0;
  #applying: Promise<void> = Promise.resolve();
  /** A scene is on its way to the back end, and another waits to follow it. */
  #sending = false;
  #unsent = false;

  get active(): Scene {
    return this.saved.scenes.find((s) => s.id === this.saved.active) ?? this.saved.scenes[0];
  }
  /** The scene Sources and the canvas work on: the next one while one is picked. */
  get edited(): Scene {
    return this.saved.scenes.find((s) => s.id === this.next) ?? this.active;
  }
  /** A picked scene is shown beside the program before it goes on. */
  get previewing(): boolean {
    return this.config?.previewScenes ?? true;
  }
  #sounds(scene: Scene): StudioAudioSource[] {
    return this.saved.sceneAudio ? this.audio.filter((s) => scene.audio?.includes(s.id)) : this.audio;
  }
  /** The audio sources of the scene being worked on, and of the one on the program. */
  get editedSounds(): StudioAudioSource[] {
    return this.#sounds(this.edited);
  }
  get liveSounds(): StudioAudioSource[] {
    return this.#sounds(this.active);
  }
  get streaming(): boolean {
    return !!this.program?.uses.includes('stream');
  }
  get recording() {
    return this.program?.recording ?? null;
  }
  get serviceName(): string {
    // Every service that is switched on: Go Live sends to them all.
    const on = this.config?.targets.filter((t) => t.on).map((t) => t.name) ?? [];
    return on.length ? on.join(', ') : 'the service';
  }

  /** Set while the back end's copy is still being asked for: nothing is written over it. */
  #restoring = lost && isTauri();
  #filed = 0;

  #keep() {
    const text = JSON.stringify($state.snapshot(this.saved));
    try {
      localStorage.setItem(KEY, text);
    } catch {
      // The file below still has them.
    }
    // And in a file in the data folder (`scenes_kept.rs`), a moment after the last
    // change: the page's storage alone can be lost, and a scene is a lot of work.
    if (!isTauri() || this.#restoring) return;
    clearTimeout(this.#filed);
    this.#filed = window.setTimeout(() => void invoke('keep_scenes', { text }).catch((e) => app.fail(`The scenes could not be saved to a file: ${text_of(e)}`)), 800);
  }

  /** At start: the back end's copy takes the place of one this page lost, and gets one it lacks. */
  async restore() {
    if (!isTauri()) return;
    if (this.#restoring) {
      const kept = read(await invoke<string | null>('kept_scenes').catch(() => null));
      this.#restoring = false;
      if (kept) {
        this.saved = { ...kept, channel: null };
        app.say('Your scenes were restored from the copy in the app’s data folder.');
      }
    }
    this.#keep();
  }

  // ---- Whether it is live or recording, for the panel, Studio open or not

  /** Starts looking at the program every few seconds; returns what stops it. */
  watch(): () => void {
    const look = async () => {
      this.program = await programState().catch(() => this.program);
      // While it is live: a place it is sent to that dropped or refused it is said, once.
      if (!this.streaming) return void (this.#sent = {});
      const sent: Record<string, string> = {};
      for (const o of await outputStatuses().catch(() => [])) {
        sent[o.id] = o.state;
        const was = this.#sent[o.id];
        if (o.state === was) continue;
        if (o.state === 'failed') app.fail(`${o.server} refused the stream.`, { stay: true, key: `output ${o.id}` });
        else if (o.state === 'retrying' && was === 'sending') app.fail(`The stream to ${o.server} dropped. Connecting again.`, { stay: true, key: `output ${o.id}` });
        else if (o.state === 'sending') app.clear(`output ${o.id}`);
      }
      this.#sent = sent;
    };
    void look();
    // What the record button starts, as it was left.
    void studioSettings().then(
      (c) => (this.recordMode = c.record.mode),
      () => {},
    );
    if (!this.#watch) this.#watch = setInterval(look, 3000);
    return () => {
      if (this.#watch) clearInterval(this.#watch);
      this.#watch = null;
    };
  }

  // ---- Opening and closing

  /** The Studio's view is there: the program starts, drawn on `canvas`. */
  async open(canvas: HTMLCanvasElement) {
    const opened = ++this.#opened;
    this.#canvas = canvas;
    this.note = 'Starting the program…';
    this.picture = false;
    try {
      this.config = await studioSettings();
      this.preview = await studioPreview();
      this.audio = await studioAudioSources();
    } catch (e) {
      this.note = text(e);
    }
    if (opened !== this.#opened) return;
    if (!this.saved.seeded) {
      const monitors = await listStudioMonitors().catch(() => []);
      const main = monitors.find((m) => m.primary) ?? monitors[0];
      this.saved = { ...this.saved, seeded: true };
      if (main && !this.active.layers.length) this.addLayer({ kind: 'display', device: main.name });
      else this.#keep();
    }
    await this.#start();
    this.#send();
    await this.refresh();
    // Closed while all that was read: timers started now would have nothing to stop them.
    if (opened !== this.#opened) return;
    this.#timers.push(setInterval(() => void this.refresh(), 1000));
    this.#timers.push(setInterval(() => (this.now = Date.now()), 1000));
    this.#timers.push(setInterval(() => void this.loadAudio(), 5000));
  }

  close() {
    this.#opened++;
    this.#timers.forEach(clearInterval);
    this.#timers = [];
    this.#decoder?.close();
    this.#decoder = null;
    this.#canvas = null;
    this.selected = null;
    this.next = null;
    this.levels = {};
    this.sides = {};
    void setNextScene(null).catch(() => {});
    void stopChannelPreview();
    // A stream or recording carries on with the Studio closed; otherwise the program goes.
    void this.#queue(async () => {
      const state = await programState().catch(() => null);
      if (state?.uses.length) return;
      await setProgramChannel(null).catch(() => {});
      if (this.saved.channel !== null) await removeChannel(this.saved.channel).catch(() => {});
      this.saved = { ...this.saved, channel: null };
      this.#keep();
    });
  }

  async refresh() {
    this.program = await programState().catch(() => this.program);
    this.outputs = await outputStatuses().catch(() => []);
    this.output = outputSummary(this.outputs);
    await this.#look();
    // In a plain browser there is no decoder: the stand-in picture is painted instead.
    this.picture = (this.#decoder?.stats()?.decoded ?? 0) > 0 || (!isTauri() && this.saved.channel !== null);
    const layers = this.active.layers;
    if (this.picture) this.note = !layers.length ? 'Add a source to this scene with + in Sources.' : layers.every((l) => !l.on) ? 'Every source in this scene is switched off.' : '';
  }

  /** How the layers are doing, and the canvas's size. */
  async #look() {
    const view = await programLayers().catch(() => null);
    if (!view) return;
    if (view.width > 0 && view.height > 0 && (view.width !== this.canvas.width || view.height !== this.canvas.height)) this.canvas = { width: view.width, height: view.height };
    this.status = Object.fromEntries(view.layers.map((l) => [l.id, l]));
    this.#settle();
  }

  /** The size of a layer's source's picture now, for a source whose place follows it; null before its first picture. */
  #sourceSize(l: Layer): [number, number] | null {
    const s = this.status[l.id];
    return followsSize(l) && s && s.width > 0 && s.height > 0 ? [s.width, s.height] : null;
  }

  /**
   * Keeps what the sources' sizes have changed: a place set for another size of picture
   * becomes the place it is drawn at now, and a source that took another's place is
   * fitted into the frame the other had.
   */
  #settle() {
    let changed = false;
    const scenes = this.saved.scenes.map((s) => {
      if (s.id !== this.saved.active && s.id !== this.next) return s;
      const layers = s.layers.map((l) => {
        const now = this.#sourceSize(l);
        if (!l.place || !now) return l;
        if (l.refit) {
          const [left, top, right, bottom] = keptShare(l.effects);
          changed = true;
          return { ...l, refit: undefined, size: now, place: reshaped(l.place, { width: now[0] * (right - left), height: now[1] * (bottom - top) }, this.canvas) };
        }
        if (l.size && l.size[0] === now[0] && l.size[1] === now[1]) return l;
        changed = true;
        return { ...l, size: now, place: sizedPlace(l.place, l.size, now) };
      });
      return { ...s, layers };
    });
    if (!changed) return;
    this.#setScenes(scenes);
    this.#send();
  }

  async loadAudio() {
    this.audio = (await studioAudioSources().catch(() => null)) ?? this.audio;
  }

  // ---- The program

  /** One change to the program at a time, in the order asked for. */
  #queue(run: () => Promise<void>): Promise<void> {
    this.#applying = this.#applying.then(run, run);
    return this.#applying;
  }

  /** Makes the program channel if there is none and starts looking at it. */
  #start(): Promise<void> {
    const opened = this.#opened;
    return this.#queue(async () => {
      if (opened !== this.#opened || !this.#canvas) return;
      try {
        const view = await studioChannels();
        let id = this.saved.channel !== null && view.channels.some((c) => c.id === this.saved.channel && c.source.kind === 'program') ? this.saved.channel : null;
        if (id === null) {
          // One left by a run that did not close the Studio is taken over.
          const left = view.channels.find((c) => c.source.kind === 'program');
          const before = new Set(view.channels.map((c) => c.id));
          const made = left ?? (await addChannel(PROGRAM, true, false)).channels.find((c) => !before.has(c.id));
          if (!made) throw new Error('The program could not start.');
          id = made.id;
          this.saved = { ...this.saved, channel: id };
          this.#keep();
        }
        await setProgramScene($state.snapshot(this.active.layers) as Layer[]);
        if (view.preview !== id || !this.#decoder) await this.#preview(id);
        this.note = '';
      } catch (e) {
        this.note = text(e);
      }
    });
  }

  /** Changes the preview's options; the program takes them in at its next picture. */
  async setPreview(change: Partial<PreviewOptions>) {
    this.preview = { ...this.preview, ...change };
    try {
      this.preview = await setStudioPreview($state.snapshot(this.preview));
    } catch (e) {
      app.fail(text(e));
    }
  }

  async #preview(id: number) {
    const canvas = this.#canvas;
    if (!canvas) return;
    this.program = await setProgramChannel(id);
    const preset = (await hostProfile()).preset;
    const decoder = this.#decoder ?? new StreamDecoder(canvas, true);
    this.#decoder = decoder;
    await startChannelPreview(
      id,
      preset,
      (message) => {
        for (const m of unbatch(message)) decoder.push(m);
      },
      (e) => {
        if (e.type === 'studioLevel') {
          this.levels = { ...this.levels, [e.source]: e.peakDb };
          this.sides = { ...this.sides, [e.source]: [e.leftDb, e.rightDb] };
        }
        if (e.type === 'studioAudioNote') this.audio = this.audio.map((s) => (s.id === e.source ? { ...s, note: e.note, available: e.note === null } : s));
        if (e.type === 'videoEnded' && e.channel === id && e.error) this.note = e.error;
      },
    );
  }

  /**
   * Hands the scene on the program to the back end. While one is on its way the newest
   * waits, so dragging a source about sends as many as get through and always the last.
   */
  /** The scene about to be sent is another than the one on the program. */
  #switched = false;

  #send() {
    if (this.#sending) {
      this.#unsent = true;
      return;
    }
    this.#sending = true;
    const layers = $state.snapshot(this.active.layers) as Layer[];
    const next = this.next !== null && this.next !== this.active.id ? ($state.snapshot(this.edited.layers) as Layer[]) : null;
    const sounds = this.saved.sceneAudio ? [...(this.active.audio ?? [])] : null;
    if (this.#canvas) void paintMockScene(this.#canvas, layers);
    const switched = this.#switched;
    this.#switched = false;
    void Promise.all([setProgramScene(layers, switched), setNextScene(next), setStudioAudioScene(sounds)])
      .catch((e) => (this.note = text(e)))
      .finally(() => {
        this.#sending = false;
        if (this.#unsent) {
          this.#unsent = false;
          this.#send();
        }
      });
  }

  // ---- Scenes

  #setScenes(scenes: Scene[], active = this.saved.active) {
    this.saved = { ...this.saved, scenes, active };
    this.#keep();
  }

  #edit(id: number, change: (s: Scene) => Scene) {
    this.#setScenes(this.saved.scenes.map((s) => (s.id === id ? change(s) : s)));
    if (id === this.saved.active || id === this.next) this.#send();
  }

  addScene() {
    const id = Math.max(0, ...this.saved.scenes.map((s) => s.id)) + 1;
    // With audio sources of its own, a new scene starts with those of the one on the program.
    const audio = this.saved.sceneAudio ? [...(this.active.audio ?? [])] : undefined;
    const scenes = [...this.saved.scenes, { id, name: `Scene ${id}`, layers: [], audio }];
    this.selected = null;
    if (this.previewing) {
      // On the program only once it is switched to.
      this.#setScenes(scenes);
      this.next = id;
    } else {
      this.#setScenes(scenes, id);
    }
    this.#send();
  }

  removeScene(id: number) {
    if (this.saved.scenes.length < 2) return;
    const scenes = this.saved.scenes.filter((s) => s.id !== id);
    if (this.next === id) this.next = null;
    this.#setScenes(scenes, this.saved.active === id ? scenes[0].id : this.saved.active);
    if (this.next === this.saved.active) this.next = null;
    this.selected = null;
    this.#send();
    void this.#dropUnusedAudio();
  }

  renameScene(id: number, name: string) {
    const tidy = name.trim().slice(0, MAX_NAME);
    if (tidy) this.#edit(id, (s) => ({ ...s, name: tidy }));
  }

  /** Puts a scene on the program. */
  activate(id: number) {
    if (this.next === id) this.next = null;
    if (id === this.saved.active) return;
    this.#setScenes(this.saved.scenes, id);
    this.selected = null;
    // Another scene, not this one changed: it comes in with the transition.
    this.#switched = true;
    this.#send();
    void this.#look();
  }

  /**
   * A scene was clicked in the list. While scenes are previewed first, it becomes the
   * next one; clicking it again, or the one on the program, lets it go. Otherwise it
   * goes on the program at once.
   */
  pick(id: number) {
    if (!this.previewing) return this.activate(id);
    this.next = id === this.saved.active || id === this.next ? null : id;
    this.selected = null;
    this.#send();
    void this.#look();
  }

  /** Puts the next scene on the program. */
  switchToNext() {
    if (this.next !== null) this.activate(this.next);
  }

  /** Moves a scene to where another is in the list. */
  moveScene(id: number, onto: number | string) {
    this.#setScenes(moved(this.saved.scenes, id, onto));
  }

  // ---- The active scene's video sources

  layer(id: number | null): Layer | null {
    return this.edited.layers.find((l) => l.id === id) ?? null;
  }

  #layer(id: number, change: (l: Layer) => Layer) {
    this.#edit(this.edited.id, (s) => ({ ...s, layers: s.layers.map((l) => (l.id === id ? change(l) : l)) }));
  }

  /**
   * Adds a source on top of the others. False when the scene has it already, or is full.
   * `size` is for an element: its own size in canvas pixels, which it starts at in the
   * middle (no larger than the canvas); without one a layer is as large as fits.
   */
  addLayer(source: SourceRef, size?: [number, number] | null, game = false, capture?: CaptureChoice): boolean {
    // A plugin's source can be in a scene more than once (two goals): each layer is one of its own.
    if (this.edited.layers.length >= MAX_LAYERS || (source.kind !== 'helper' && this.edited.layers.some((l) => sameSource(l.source, source)))) return false;
    const id = Math.max(0, ...this.saved.scenes.flatMap((s) => s.layers.map((l) => l.id))) + 1;
    const added: SourceRef = source.kind === 'helper' ? { ...source, instance: id } : source;
    let place: Place | null = null;
    if (size && size[0] > 0 && size[1] > 0) {
      const scale = Math.min(1, this.canvas.width / size[0], this.canvas.height / size[1]);
      place = { x: 0.5, y: 0.5, w: (size[0] * scale) / this.canvas.width, h: (size[1] * scale) / this.canvas.height, rotation: 0, flipH: false, flipV: false };
    }
    this.#edit(this.edited.id, (s) => ({ ...s, layers: [{ id, source: added, on: true, place, effects: [], ...(game && source.kind === 'window' ? { game: true } : {}), ...(capture && isCaptured({ source }) ? { capture } : {}) }, ...s.layers] }));
    this.selected = id;
    return true;
  }

  /** Names a layer; no name, or its source's own, and it goes by its source's again. */
  renameLayer(id: number, name: string) {
    const tidy = name.trim().slice(0, MAX_NAME);
    this.#layer(id, (l) => ({ ...l, name: tidy && tidy !== sourceName(l.source) ? tidy : undefined }));
  }

  /** Locks a layer where it is, or lets it go. */
  lockLayer(id: number, locked: boolean) {
    this.#layer(id, (l) => ({ ...l, locked: locked || undefined }));
  }

  /**
   * Has a layer show another source of its kind: its name, effects and place stay, and
   * the new picture is fitted into the frame the old one had. False when the scene has
   * that source already.
   */
  setLayerSource(id: number, source: SourceRef, game = false): boolean {
    if (this.edited.layers.some((l) => l.id !== id && sameSource(l.source, source))) return false;
    this.#layer(id, (l) => ({ ...l, source, game: (game && source.kind === 'window') || undefined, refit: l.place ? true : undefined }));
    // The new source's size comes with its first picture.
    for (const ms of [300, 800]) setTimeout(() => void this.#look(), ms);
    return true;
  }

  /** Has a screen or a window captured another way from now on; its picture comes back in a moment. */
  setLayerCapture(id: number, capture: CaptureChoice) {
    this.#layer(id, (l) => (isCaptured(l) ? { ...l, capture } : l));
    for (const ms of [300, 800]) setTimeout(() => void this.#look(), ms);
  }

  /** Gives a layer its picture's own shape again, as large as fits the frame it has. */
  resetAspect(id: number) {
    const l = this.layer(id);
    const size = l && this.sizeOf(l);
    const place = l && this.placeOf(l);
    if (size && place) this.place(id, reshaped(place, size, this.canvas));
  }

  /**
   * A widget's picture has this shape (`ratio`: its height over its width): each layer
   * that shows it keeps its width and takes the height that goes with it, so a widget is
   * never drawn stretched. A pixel or so of difference is left alone.
   */
  reshapeWidget(part: string, ratio: number) {
    let changed = false;
    const scenes = this.saved.scenes.map((s) => ({
      ...s,
      layers: s.layers.map((l) => {
        if (l.source.kind !== 'widget' || l.source.part !== part || !l.place) return l;
        const [left, top, right, bottom] = keptShare(l.effects);
        const h = (l.place.w * this.canvas.width * ratio * (bottom - top)) / ((right - left) * this.canvas.height);
        if (!Number.isFinite(h) || Math.abs(h - l.place.h) * this.canvas.height < 1.5) return l;
        changed = true;
        return { ...l, place: { ...l.place, h } };
      }),
    }));
    if (!changed) return;
    this.#setScenes(scenes);
    this.#send();
  }

  removeLayer(id: number) {
    this.#edit(this.edited.id, (s) => ({ ...s, layers: s.layers.filter((l) => l.id !== id) }));
    if (this.selected === id) this.selected = null;
  }

  toggleLayer(id: number) {
    this.#layer(id, (l) => ({ ...l, on: !l.on }));
  }

  /** Moves a layer to where another is (dragged onto it), or one place up (-1) or down (1). */
  moveLayer(id: number, to: { onto: number | string } | { by: -1 | 1 }) {
    this.#edit(this.edited.id, (s) => {
      const from = s.layers.findIndex((l) => l.id === id);
      const onto = 'onto' in to ? to.onto : s.layers[from + to.by]?.id;
      return onto === undefined ? s : { ...s, layers: moved(s.layers, id, onto) };
    });
  }

  /** The size of a layer's picture once its crops are applied; null before its first picture. */
  sizeOf(l: Layer): Size | null {
    const s = this.status[l.id];
    if (!s || s.width <= 0 || s.height <= 0) return null;
    const [left, top, right, bottom] = keptShare(l.effects);
    return { width: s.width * (right - left), height: s.height * (bottom - top) };
  }

  /** Where a layer is: its own place, or where one with none is put. Null before its first picture. */
  placeOf(l: Layer): Place | null {
    if (l.place) return sizedPlace(l.place, l.size, this.#sourceSize(l));
    const size = this.sizeOf(l);
    return size ? fitPlace(size, this.canvas) : null;
  }

  /** Puts a layer somewhere; null: as large as fits the canvas, in the middle. */
  place(id: number, place: Place | null) {
    this.#layer(id, (l) => ({ ...l, place, size: place ? (this.#sourceSize(l) ?? l.size) : undefined, refit: undefined }));
  }

  /**
   * Cuts a layer's edges to `crop` (shares of the picture its crop effect is given): its
   * topmost crop effect that is on is changed, or one is added, applied before its other
   * effects. What is still seen stays where it is.
   */
  cropLayer(id: number, crop: { left: number; top: number; right: number; bottom: number }) {
    const l = this.layer(id);
    if (!l) return;
    // A layer with no place of its own would be fitted to the canvas again.
    if (!l.place) {
      const place = this.placeOf(l);
      if (!place) return;
      this.place(id, place);
    }
    const has = l.effects.some((e) => e.on && e.kind === 'crop');
    const first = l.effects.findIndex((e) => e.on && e.kind === 'crop');
    const effects: VideoEffectItem[] = has
      ? l.effects.map((e, i) => (i === first ? { ...e, ...crop } : e))
      : [...l.effects, { id: Math.max(0, ...l.effects.map((e) => e.id)) + 1, on: true, kind: 'crop', ...crop }];
    this.setEffects(id, effects);
  }

  /** Sets a plugin's source layer's own values of its part's settings (none: what the plugin's window says). */
  setLayerValues(id: number, values: Record<string, number>) {
    this.#layer(id, (l) => ({ ...l, values }));
  }

  /** Changes a layer's effects. A changed crop keeps what is still seen where it was. */
  setEffects(id: number, effects: VideoEffectItem[]) {
    this.#layer(id, (l) => {
      const before = keptShare(l.effects);
      const after = keptShare(effects);
      const changed = before.some((v, i) => Math.abs(v - after[i]) > 1e-6);
      // The place as it is drawn now, should its source's size have changed since it was set.
      const now = this.#sourceSize(l);
      const at = l.place ? sizedPlace(l.place, l.size, now) : null;
      return { ...l, effects, place: at && changed ? recrop(at, before, after, this.canvas) : at, size: at ? (now ?? l.size) : undefined };
    });
  }

  // ---- Going live and recording

  async goLive() {
    if (this.busy) return;
    if (!this.streaming && (!this.config || this.saved.channel === null)) return app.say('Open the Studio first: there is nothing to send yet.');
    this.busy = true;
    try {
      if (this.streaming) await studioEndLive();
      else {
        this.outputs = await studioGoLive($state.snapshot(this.config) as StudioConfig, this.saved.channel!);
        this.output = outputSummary(this.outputs);
      }
    } catch (e) {
      app.fail(text(e));
    }
    await this.refresh();
    this.busy = false;
  }

  /** The mode is kept with the Studio's settings (the back end's database), nowhere else. */
  async setRecordMode(mode: RecordMode) {
    this.recordMode = mode;
    try {
      const config = await studioSettings();
      if (config.record.mode === mode) return;
      const kept = { ...config, record: { ...config.record, mode } };
      await saveStudioSettings(kept);
      if (this.config) this.config = kept;
    } catch (e) {
      app.fail(text(e));
    }
  }

  async record() {
    if (this.busy) return;
    if (!this.recording && this.saved.channel === null) return app.say('Open the Studio first: there is nothing to record yet.');
    this.busy = true;
    try {
      if (this.recording) {
        const done = await stopRecording();
        if (done.fileName) app.say(`Saved ${done.fileName} in Recordings.`);
      } else {
        const started = await startRecording(this.recordMode);
        if (started.unsavedRecording) app.say(`An earlier recording was never saved. Its files were kept in ${started.unsavedRecording}.`);
      }
    } catch (e) {
      app.fail(text(e));
    }
    await this.refresh();
    this.busy = false;
  }

  // ---- Audio

  /**
   * Adds an audio source: to the Studio, or, with audio sources per scene, to the scene
   * being worked on (a source another scene has already is the same source: one set of
   * tracks and settings, however many scenes it is in).
   */
  async addAudio(source: { kind: TrackKind; target: string | null; name: string }) {
    const same = this.audio.find((s) => s.kind === source.kind && (s.target ?? '').toLowerCase() === (source.target ?? '').toLowerCase());
    if (same && !this.saved.sceneAudio) throw new Error('The Studio has that audio source already.');
    if (same && this.edited.audio?.includes(same.id)) throw new Error('This scene has that audio source already.');
    const got = same ?? (await addStudioAudio(source));
    if (this.saved.sceneAudio) this.#edit(this.edited.id, (s) => ({ ...s, audio: [...(s.audio ?? []), got.id] }));
    await this.loadAudio();
  }

  /** Removes an audio source: from the scene being worked on, and from the Studio once no scene has it. */
  async removeAudio(id: number) {
    if (this.saved.sceneAudio) {
      this.#edit(this.edited.id, (s) => ({ ...s, audio: (s.audio ?? []).filter((x) => x !== id) }));
      return this.#dropUnusedAudio();
    }
    try {
      await removeStudioAudio(id);
    } catch (e) {
      app.fail(text(e));
    }
    await this.loadAudio();
  }

  /** With audio sources per scene: a source no scene has any more is let go. */
  async #dropUnusedAudio() {
    if (!this.saved.sceneAudio) return;
    const used = new Set(this.saved.scenes.flatMap((s) => s.audio ?? []));
    for (const s of this.audio.filter((x) => !used.has(x.id))) await removeStudioAudio(s.id).catch((e) => app.fail(text(e)));
    await this.loadAudio();
  }

  /**
   * Whether each scene has audio sources of its own. Turning it on gives every scene
   * every source there is, so nothing changes until one is added or removed.
   */
  async setSceneAudio(on: boolean) {
    await this.loadAudio();
    const all = this.audio.map((s) => s.id);
    this.saved = { ...this.saved, sceneAudio: on, scenes: this.saved.scenes.map((s) => ({ ...s, audio: on ? [...all] : undefined })) };
    this.#keep();
    this.#send();
  }

  /**
   * Makes a change a plugin's automation asked for (automation.rs): the page owns the
   * scenes, so the back end asks here. The things are named by the Studio's own ids.
   * Resolves to why it could not be made (something picked for it is gone), or null.
   * It works with the Studio's view open or closed; with no program running there is
   * nothing to redraw, and the change is only kept.
   */
  async act(a: StudioAct): Promise<string | null> {
    const running = this.program?.channel != null;
    const change = (id: number, edit: (s: Scene) => Scene) => {
      if (running) this.#edit(id, edit);
      else this.#setScenes(this.saved.scenes.map((s) => (s.id === id ? edit(s) : s)));
    };
    if (a.kind === 'audio') {
      if (!this.audio.length) await this.loadAudio();
      const source = this.audio.find((s) => s.id === a.source);
      if (!source) return 'The sound it mutes is no longer in the Studio.';
      const muted = a.set === 'toggle' ? !source.muted : a.set === 'mute';
      if (muted !== source.muted) await this.changeAudio(source.id, { muted });
      return null;
    }
    const scene = this.saved.scenes.find((s) => s.id === a.scene);
    if (!scene) return 'The scene it was set up for is no longer there.';
    if (a.kind === 'scene') {
      if (running) this.activate(scene.id);
      else this.#setScenes(this.saved.scenes, scene.id);
      return null;
    }
    const layer = scene.layers.find((l) => l.id === a.layer);
    if (!layer) return `The source it changes is no longer in ${scene.name}.`;
    if (a.kind === 'layer') {
      const on = a.set === 'toggle' ? !layer.on : a.set === 'show';
      if (on !== layer.on) change(scene.id, (s) => ({ ...s, layers: s.layers.map((l) => (l.id === layer.id ? { ...l, on } : l)) }));
      return null;
    }
    const effect = layer.effects.find((e) => e.id === a.effect);
    if (!effect) return `The effect it switches is no longer on that source in ${scene.name}.`;
    const on = a.set === 'toggle' ? !effect.on : a.set === 'on';
    if (on !== effect.on)
      change(scene.id, (s) => ({ ...s, layers: s.layers.map((l) => (l.id === layer.id ? { ...l, effects: l.effects.map((e) => (e.id === effect.id ? { ...e, on } : e)) } : l)) }));
    return null;
  }

  /** Changes a source here at once and in the back end; what it says is kept if it differs. */
  async changeAudio(id: number, change: StudioAudioChange) {
    this.audio = this.audio.map((s) => (s.id === id ? { ...s, ...change } : s));
    try {
      const saved = await updateStudioAudio(id, $state.snapshot(change) as StudioAudioChange);
      this.audio = this.audio.map((s) => (s.id === id ? saved : s));
    } catch (e) {
      app.fail(text(e));
      await this.loadAudio();
    }
  }

  setAudioEffects(id: number, effects: AudioEffectItem[]) {
    return this.changeAudio(id, { effects });
  }

  /** Moves an audio source to where another is in the list. */
  async moveAudio(id: number, onto: number | string) {
    const next = moved(this.audio, id, onto);
    if (next === this.audio) return;
    this.audio = next;
    await moveStudioAudio(id, next.findIndex((s) => s.id === id)).catch((e) => app.fail(text(e)));
  }
}

/** A change in the Studio a plugin's automation asks for (automation.rs, `StudioAction`). */
export type StudioAct =
  | { kind: 'layer'; scene: number; layer: number; set: 'show' | 'hide' | 'toggle' }
  | { kind: 'effect'; scene: number; layer: number; effect: number; set: 'on' | 'off' | 'toggle' }
  | { kind: 'scene'; scene: number }
  | { kind: 'audio'; source: number; set: 'mute' | 'unmute' | 'toggle' };

export const studio = new Studio();

// The back end asks for automations' Studio changes here, whichever view is shown: this
// is registered once, with the state, not with the Studio's view. Only the main window
// answers: a popped-out view has the same code and must not make the change again.
if (isTauri() && new URLSearchParams(location.search).get('view') !== 'pop') {
  void studio.restore();
  void listen<{ n: number; by: string; action: StudioAct }>('studio-act', async (e) => {
    const problem = await studio.act(e.payload.action).catch((x) => text(x));
    void invoke('studio_act_done', { by: e.payload.by, problem });
  });
}
