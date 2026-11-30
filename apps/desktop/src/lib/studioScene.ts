// The Studio's scene as the back end draws it (scene.rs, aw-canvas): the
// layers' places and video effects, the sums the page does with them (where a layer with
// no place sits, how a place follows a changed crop, a place's corners on the screen),
// and the calls. As everywhere, the calls also run in a plain browser with sample data.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { CAPTURE_DEFAULT, type CaptureChoice } from './backend';
import { mockPicture, sourceName, type SourceRef } from './studio';

/** Where a layer sits on the canvas: everything is a share of the canvas. */
export interface Place {
  /** Its centre. */
  x: number;
  y: number;
  w: number;
  h: number;
  /** Degrees, clockwise. */
  rotation: number;
  flipH: boolean;
  flipV: boolean;
}

export type MaskShape = 'rectangle' | 'ellipse' | 'image';

export type VideoEffect =
  | { kind: 'color'; brightness: number; contrast: number; saturation: number; hue: number; tint: string; tintAmount: number; opacity: number }
  | { kind: 'sharpen'; amount: number }
  /** How much of each edge is cut away, as shares of the picture. */
  | { kind: 'crop'; left: number; top: number; right: number; bottom: number }
  /** `x`, `y`, `w`, `h`: the mask's middle and size, as shares of the picture. */
  | { kind: 'mask'; shape: MaskShape; image: string | null; imageName?: string; feather: number; radius: number; invert: boolean; x: number; y: number; w: number; h: number }
  | { kind: 'chromaKey'; color: string; similarity: number; smoothness: number; spill: number }
  /** Shares of the picture's shorter side, here and below, unless said otherwise. */
  | { kind: 'blur'; radius: number }
  | { kind: 'pixelate'; size: number }
  | { kind: 'grayscale'; amount: number }
  | { kind: 'vignette'; amount: number; radius: number; softness: number }
  | { kind: 'levels'; exposure: number; temperature: number; tint: number; highlights: number; shadows: number; black: number; white: number; gamma: number }
  | { kind: 'crt'; curvature: number; scanlines: number; vignette: number; noise: number }
  | { kind: 'oldFilm'; sepia: number; noise: number; scratches: number; vignette: number }
  | { kind: 'glitch'; amount: number; slices: number; split: number; speed: number }
  /** `atlas` is the characters drawn in a row (`saveCharacters`); `preset` and `chars` are the page's own. */
  | { kind: 'ascii'; size: number; atlas: string | null; count: number; color: boolean; preset?: string; chars?: string }
  | { kind: 'dot'; scale: number; angle: number; grayscale: boolean }
  /** `image` is a color table's id (`saveTable`). */
  | { kind: 'lut'; image: string | null; imageName?: string; amount: number }
  | { kind: 'dropShadow'; color: string; opacity: number; blur: number; x: number; y: number }
  | { kind: 'outline'; color: string; opacity: number; thickness: number }
  | { kind: 'glow'; color: string; strength: number; distance: number }
  /** A plugin's effect: `part` is `<plugin id>/<part id>`, `settings` its values by key. */
  | { kind: 'plugin'; part: string; settings: Record<string, number> };

/** The part of a picture an effect is kept to: its middle and size as shares of the picture. */
export interface EffectArea {
  shape: 'rectangle' | 'ellipse';
  x: number;
  y: number;
  w: number;
  h: number;
  /** Shares of the area's shorter side. */
  feather: number;
  radius: number;
  invert: boolean;
}

/** One effect in a layer's list: the first is on top, and is applied last. */
export type VideoEffectItem = VideoEffect & { id: number; on: boolean; area?: EffectArea | null };

export interface SceneLayer {
  id: number;
  source: SourceRef;
  on: boolean;
  /** null: as large as fits the canvas, in the middle. */
  place: Place | null;
  effects: VideoEffectItem[];
  /** For a plugin's source: this layer's own values of the part's settings, by key. */
  values?: Record<string, number>;
  /** For a screen or a window: how it is captured; none: its kind's usual way (`captureOf`). The Studio's own, apart from what calls use. */
  capture?: CaptureChoice;
  /** The name it was given; none: its source's. */
  name?: string;
  /** A window added as a game: listed and marked as one. */
  game?: boolean;
  /** Not moved, sized or removed until it is unlocked. */
  locked?: boolean;
  /**
   * How large its source's picture was when `place` was set. A source whose picture has
   * another size now (a window resized, or made full screen) keeps its scale and takes
   * its new shape: the back end draws it so at once, and the page then keeps the new place.
   */
  size?: [number, number];
  /** Its source was changed for another: once that one's size is known, it is fitted into the frame the old one had. */
  refit?: boolean;
}

/** The kinds of source the Studio tells apart: where one is added from, and its icon. */
export type SourceType = 'desktop' | 'window' | 'game' | 'camera' | 'other';

export function layerType(l: Pick<SceneLayer, 'source' | 'game'>): SourceType {
  const kind = l.source.kind;
  return kind === 'display' ? 'desktop' : kind === 'window' ? (l.game ? 'game' : 'window') : kind === 'camera' ? 'camera' : 'other';
}

/** Whether a layer's source is captured off the screen, and so has a capture method. */
export const isCaptured = (l: Pick<SceneLayer, 'source'>) => l.source.kind === 'display' || l.source.kind === 'window';

/**
 * How a Studio source of a kind is captured unless it says otherwise: a screen by DXGI,
 * a window or a game by WGC, which hands over the window itself (DXGI has to cut it out
 * of the screen's picture, or print it while it is covered).
 */
export const usualCapture = (kind: SourceRef['kind']): CaptureChoice => (kind === 'window' ? { method: 'wgc', outline: false } : CAPTURE_DEFAULT);

/** How a layer's source is captured: its own choice, else its kind's usual way. */
export const captureOf = (l: Pick<SceneLayer, 'source' | 'capture'>): CaptureChoice => l.capture ?? usualCapture(l.source.kind);

/** A layer's name: the one it was given, else its source's. */
export const layerName = (l: Pick<SceneLayer, 'source' | 'name'>) => l.name?.trim() || sourceName(l.source);

/** Whether a layer's place follows its source's size (`SceneLayer.size`): the sources whose picture has a size of its own. */
export const followsSize = (l: Pick<SceneLayer, 'source'>) => ['display', 'window', 'camera', 'external'].includes(l.source.kind);

export interface LayerStatus {
  id: number;
  state: 'starting' | 'ready' | 'lost' | 'failed';
  error: string | null;
  /** Its source's picture size, before its effects; 0 before its first picture. */
  width: number;
  height: number;
}

export interface LayersView {
  /** The canvas; 0 by 0 while the program does not run. */
  width: number;
  height: number;
  layers: LayerStatus[];
}

export interface Size {
  width: number;
  height: number;
}

export const MAX_LAYERS = 16;
export const MAX_EFFECTS = 12;

// ---------------------------------------------------------------------------------
// Sums

/** The place of a picture given none: as large as fits the canvas, in the middle. */
export function fitPlace(content: Size, canvas: Size): Place {
  const cw = Math.max(1, content.width);
  const ch = Math.max(1, content.height);
  const scale = Math.min(canvas.width / cw, canvas.height / ch);
  return { x: 0.5, y: 0.5, w: (cw * scale) / canvas.width, h: (ch * scale) / canvas.height, rotation: 0, flipH: false, flipV: false };
}

/** `place`, set for a picture of size `made`, for one of size `now`: the same scale each way (the back end's `scene::sized`). */
export function sizedPlace(place: Place, made: [number, number] | undefined, now: [number, number] | null): Place {
  if (!made || !now || made[0] <= 0 || made[1] <= 0 || (made[0] === now[0] && made[1] === now[1])) return place;
  return { ...place, w: (place.w * now[0]) / made[0], h: (place.h * now[1]) / made[1] };
}

/** `place` with the shape of `content`, as large as fits inside it, about the same middle. */
export function reshaped(place: Place, content: Size, canvas: Size): Place {
  const [w, h] = [place.w * canvas.width, place.h * canvas.height];
  const scale = Math.min(w / Math.max(1, content.width), h / Math.max(1, content.height));
  return { ...place, w: (content.width * scale) / canvas.width, h: (content.height * scale) / canvas.height };
}

/** What a layer's crops leave of its source's picture, as shares of it: left, top, right, bottom edges. */
export function keptShare(effects: VideoEffectItem[]): [number, number, number, number] {
  let [l, t, r, b] = [0, 0, 1, 1];
  // The last in the list is applied first.
  for (const e of [...effects].reverse()) {
    if (!e.on || e.kind !== 'crop') continue;
    const [w, h] = [r - l, b - t];
    const clamp = (v: number) => Math.min(1, Math.max(0, v));
    const nl = l + clamp(e.left) * w;
    const nr = r - clamp(e.right) * w;
    const nt = t + clamp(e.top) * h;
    const nb = b - clamp(e.bottom) * h;
    [l, r] = nr - nl > 0.002 ? [nl, nr] : [nl, nl + 0.002];
    [t, b] = nb - nt > 0.002 ? [nt, nb] : [nt, nt + 0.002];
  }
  return [l, t, r, b];
}

/**
 * A place after its layer's crops changed from `before` to `after` (`keptShare`): what is
 * still seen stays where it was, at the size it was, and the frame closes in on it.
 */
export function recrop(place: Place, before: [number, number, number, number], after: [number, number, number, number], canvas: Size): Place {
  // In canvas pixels, in the layer's own unturned frame, from its centre.
  const w = place.w * canvas.width;
  const h = place.h * canvas.height;
  const fullW = w / (before[2] - before[0]);
  const fullH = h / (before[3] - before[1]);
  const at = (u: number, from: number, size: number, full: number) => -size / 2 + (u - from) * full;
  const [x0, x1] = [at(after[0], before[0], w, fullW), at(after[2], before[0], w, fullW)];
  const [y0, y1] = [at(after[1], before[1], h, fullH), at(after[3], before[1], h, fullH)];
  let dx = (x0 + x1) / 2;
  let dy = (y0 + y1) / 2;
  if (place.flipH) dx = -dx;
  if (place.flipV) dy = -dy;
  const a = (place.rotation * Math.PI) / 180;
  const [sin, cos] = [Math.sin(a), Math.cos(a)];
  return {
    ...place,
    x: place.x + (dx * cos - dy * sin) / canvas.width,
    y: place.y + (dx * sin + dy * cos) / canvas.height,
    w: (x1 - x0) / canvas.width,
    h: (y1 - y0) / canvas.height,
  };
}

/** A whole number of degrees from -180 to 180. */
export function tidyAngle(degrees: number): number {
  const a = ((((degrees + 180) % 360) + 360) % 360) - 180;
  return Math.round(a * 10) / 10;
}

// ---------------------------------------------------------------------------------
// Calls

/**
 * Hands the program the scene to draw from now on. `switched`: it is another scene than
 * the one before, so it comes in with the transition set in Settings › Studio › Canvas.
 */
export async function setProgramScene(layers: SceneLayer[], switched = false): Promise<void> {
  if (!isTauri()) {
    mock.layers = structuredClone(layers);
    return;
  }
  // A picture's file name and an ASCII effect's characters are the page's own business (`sent` leaves them out).
  await invoke('set_program_scene', { scene: sent(layers), switched });
}

// So are a layer's name, whether it is a game or locked, and a fit still to be made.
const sent = (layers: SceneLayer[]) => ({ layers: layers.map((l) => ({ ...l, capture: isCaptured(l) ? captureOf(l) : undefined, name: undefined, game: undefined, locked: undefined, refit: undefined, effects: l.effects.map((e) => ({ ...e, imageName: undefined, preset: undefined, chars: undefined })) })) });

/**
 * The scene picked to go on the program next (null: none is). The back end opens its
 * sources and draws it small on request; the program is not changed.
 */
export async function setNextScene(layers: SceneLayer[] | null): Promise<void> {
  if (!isTauri()) {
    mock.next = layers ? structuredClone(layers) : [];
    return;
  }
  await invoke('set_next_scene', { scene: layers ? sent(layers) : null });
}

/** The next scene as the canvas would show it, as a small JPEG; rejects while there is none. */
export async function nextSceneSnapshot(): Promise<Blob> {
  if (!isTauri()) {
    const canvas = document.createElement('canvas');
    await paintMockScene(canvas, mock.next);
    return new Promise((resolve, reject) => canvas.toBlob((b) => (b ? resolve(b) : reject(new Error('no picture yet'))), 'image/jpeg', 0.85));
  }
  const bytes = await invoke<ArrayBuffer | number[]>('next_scene_snapshot');
  return new Blob([bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes)], { type: 'image/jpeg' });
}

/** The canvas, and how each layer of the scene on the program and of the next one is doing. */
export async function programLayers(): Promise<LayersView> {
  if (!isTauri()) {
    return {
      width: mock.canvas.width,
      height: mock.canvas.height,
      layers: [...mock.layers, ...mock.next].map((l) => ({ id: l.id, state: 'ready', error: null, ...mockSourceSize(l.source) })),
    };
  }
  return invoke<LayersView>('program_layers');
}

/** One layer's picture with its effects applied, as a JPEG; rejects while there is none. */
export async function layerSnapshot(layer: number): Promise<Blob> {
  if (!isTauri()) {
    const l = mock.layers.find((x) => x.id === layer);
    if (!l) throw new Error('That source is not in the scene.');
    return mockPicture(l.source, 640, 360);
  }
  const bytes = await invoke<ArrayBuffer | number[]>('layer_snapshot', { layer });
  return new Blob([bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes)], { type: 'image/jpeg' });
}

/** A mask picture's longer side, at most: masks are soft shapes, not fine detail. */
const MASK_SIDE = 512;

/**
 * Makes a mask of an image file (white keeps, black and see-through hide) and keeps it
 * with the app; resolves to the id a mask effect names.
 */
export async function saveMaskImage(file: Blob): Promise<string> {
  const bitmap = await createImageBitmap(file);
  const scale = Math.min(1, MASK_SIDE / Math.max(bitmap.width, bitmap.height));
  const width = Math.max(1, Math.round(bitmap.width * scale));
  const height = Math.max(1, Math.round(bitmap.height * scale));
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const g = canvas.getContext('2d', { willReadFrequently: true });
  if (!g) throw new Error('The image could not be read.');
  g.drawImage(bitmap, 0, 0, width, height);
  bitmap.close();
  const rgba = g.getImageData(0, 0, width, height).data;
  const pixels = new Array<number>(width * height);
  for (let i = 0; i < pixels.length; i++) {
    const luma = 0.2126 * rgba[i * 4] + 0.7152 * rgba[i * 4 + 1] + 0.0722 * rgba[i * 4 + 2];
    pixels[i] = Math.round((luma * rgba[i * 4 + 3]) / 255);
  }
  if (!isTauri()) return `mock${width}x${height}`;
  return invoke<string>('save_mask', { width, height, pixels });
}

// ---------------------------------------------------------------------------------
// Browser preview stand-ins

const mock: { layers: SceneLayer[]; next: SceneLayer[]; canvas: Size } = { layers: [], next: [], canvas: { width: 1920, height: 1080 } };

export function mockSourceSize(source: SourceRef): Size {
  if (source.kind === 'display') return source.device.endsWith('2') ? { width: 1920, height: 1080 } : { width: 2560, height: 1440 };
  if (source.kind === 'window') return { width: 1600, height: 900 };
  if (source.kind === 'camera') return { width: 1280, height: 720 };
  return { width: 1920, height: 1080 };
}

const pictures = new Map<string, ImageBitmap>();

/** In the browser only: draws the scene where the decoder would, roughly as the back end does. */
export async function paintMockScene(canvas: HTMLCanvasElement, layers: SceneLayer[]): Promise<void> {
  if (isTauri()) return;
  const size = mock.canvas;
  canvas.width = size.width / 2;
  canvas.height = size.height / 2;
  const g = canvas.getContext('2d');
  if (!g) return;
  g.fillStyle = '#000';
  g.fillRect(0, 0, canvas.width, canvas.height);
  for (const l of [...layers].reverse()) {
    if (!l.on) continue;
    const key = JSON.stringify(l.source);
    let picture = pictures.get(key);
    if (!picture) {
      const full = mockSourceSize(l.source);
      picture = await createImageBitmap(await mockPicture(l.source, full.width / 2, full.height / 2));
      pictures.set(key, picture);
    }
    const [a, b, c, d] = keptShare(l.effects);
    const kept = { width: picture.width * (c - a), height: picture.height * (d - b) };
    const place = l.place ?? fitPlace(kept, size);
    const opacity = l.effects.reduce((o, e) => (e.on && e.kind === 'color' ? o * e.opacity : o), 1);
    g.save();
    g.globalAlpha = opacity;
    g.translate(place.x * canvas.width, place.y * canvas.height);
    g.rotate((place.rotation * Math.PI) / 180);
    g.scale(place.flipH ? -1 : 1, place.flipV ? -1 : 1);
    const [w, h] = [place.w * canvas.width, place.h * canvas.height];
    g.drawImage(picture, picture.width * a, picture.height * b, kept.width, kept.height, -w / 2, -h / 2, w, h);
    g.restore();
  }
}
