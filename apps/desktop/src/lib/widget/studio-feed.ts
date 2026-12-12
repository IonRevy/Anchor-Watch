// Widgets as layers of the Studio's scene: while the Studio's program runs and a scene has
// a widget layer, its share runs
// here (for the Studio, with no call needed) and the widget is painted (`paint.ts`) and
// handed to the back end (`widget_frame`), which every layer showing it draws from. It is
// painted again when its state changes, and five times a second while a timeline moves.
//
// It is painted as many pixels wide as the largest layer showing it is on the canvas, and
// again when that changes, so it is sharp at any size: a layer made larger is drawn anew,
// not stretched. How wide it is laid out, its background and border are the widget's
// settings in the Studio (`studio-settings.svelte.ts`).
import { invoke, isTauri } from '@tauri-apps/api/core';
import { shares } from '../plugin-share.svelte';
import { keptShare } from '../studioScene';
import { studio } from '../studioState.svelte';
import { bound, holds, toldAt, type Scope, type WidgetBundle } from './layout';
import { paintWidget, type Sources } from './paint';
import { studioWidgets } from './studio-settings.svelte';

/** Before a widget's first picture, it is painted twice as fine as it is laid out. */
const FIRST_SCALE = 2;
/** The largest picture the back end takes (`widget_frame`). */
const MOST = { width: 3840, height: 2160 };
const MOVING_MS = 200;

interface Fed {
  version: number;
  /** Everything else a painting depends on: settings, look, and how many pixels wide. */
  settings: string;
  /** The last picture's height over its width; 0 before the first. */
  ratio: number;
  painted: number;
  told: Map<string, { at: number; since: number }>;
  bundle: WidgetBundle | null;
}

const fed = new Map<string, Fed>();
const encoder = new TextEncoder();

/** The widget parts the Studio's scenes show now. */
function wanted(): string[] {
  const out = new Set<string>();
  for (const scene of studio.saved.scenes) {
    for (const l of scene.layers) if (l.source.kind === 'widget') out.add(l.source.part);
  }
  return [...out];
}

/**
 * How many canvas pixels wide widget `part`'s whole picture is drawn, at most, in any
 * scene: a layer's place is what its crops leave, so the whole is wider by that much. A
 * layer with no place is as large as fits the canvas. 0 while that cannot be told yet.
 */
function widthOnCanvas(part: string, ratio: number): number {
  const canvas = studio.canvas;
  let most = 0;
  for (const scene of studio.saved.scenes) {
    for (const l of scene.layers) {
      if (l.source.kind !== 'widget' || l.source.part !== part) continue;
      const [left, top, right, bottom] = keptShare(l.effects);
      if (l.place) most = Math.max(most, (l.place.w * canvas.width) / (right - left));
      else if (ratio > 0) most = Math.max(most, Math.min(canvas.width / (right - left), canvas.height / ((bottom - top) * ratio)));
    }
  }
  return most;
}

function tick() {
  // Only while the Studio's program runs (its view is open, or it streams or records with
  // the view closed). Otherwise no share runs for it and nothing is painted: a picture
  // five times a second is megabytes handed to the back end that nothing would draw.
  const parts = studio.program?.channel != null ? wanted() : [];
  shares.studio(parts);
  for (const key of [...fed.keys()]) if (!parts.includes(key)) fed.delete(key);
  for (const part of parts) {
    const s = shares.forWidget(part);
    if (!s) continue;
    let f = fed.get(part);
    if (!f) {
      f = { version: -1, settings: '', ratio: 0, painted: 0, told: new Map(), bundle: null };
      fed.set(part, f);
      const keep = f;
      void shares
        .bundle(part)
        .then((b) => (keep.bundle = b))
        .catch(() => {});
    }
    if (!f.bundle) continue;
    const own = studioWidgets.of(part);
    const scope: Scope = { state: s.state, settings: { ...shares.settingsOf(part), ...own.values }, grants: s.widgetGrants, place: 'studio', told: s.stamps };
    const wide = Math.min(MOST.width, Math.round(widthOnCanvas(part, f.ratio)));
    let scale = wide > 0 ? Math.max(0.25, wide / own.width) : FIRST_SCALE;
    // The app's colors are part of it: a pattern behind the app sets them on the app's box.
    const settings = JSON.stringify([scope.settings, own.width, own.background, own.border, scale, document.getElementById('app')?.getAttribute('style') ?? '']);
    const now = Date.now();
    // Timelines: where each was told, to move on from.
    let moving = false;
    for (const el of f.bundle.layout.element) {
      if (el.kind !== 'timeline' || !el.at) continue;
      const at = Number(bound(scope, el.at)) || 0;
      const told = f.told.get(el.id);
      // Told again, the same number or not: it moves on from then.
      const since = toldAt(scope, el.at) ?? now;
      if (!told || told.at !== at || told.since < since) f.told.set(el.id, { at, since });
      if (el.moving && holds(scope, el.moving)) moving = true;
    }
    const changed = f.version !== s.version || f.settings !== settings;
    if (!changed && !(moving && now - f.painted >= MOVING_MS)) continue;
    f.version = s.version;
    f.settings = settings;
    f.painted = now;
    const canvas = document.createElement('canvas');
    const src: Sources = {
      bundle: f.bundle,
      resources: s.resources,
      now,
      told: f.told,
      draw: (name, w, h) => s.draw(name, w, h),
      // A picture finished loading: painted again on the next tick.
      loaded: () => f && (f.version = -1),
    };
    if (!paintWidget(canvas, own.width, scale, scope, src, own)) continue;
    // Taller than the back end takes: as fine as fits.
    if (canvas.height > MOST.height) {
      scale *= MOST.height / (canvas.height + 1);
      if (!paintWidget(canvas, own.width, scale, scope, src, own)) continue;
    }
    // Its shape may be another than before (its content grew, or it is laid out wider): the layers follow.
    const first = f.ratio === 0;
    f.ratio = canvas.height / canvas.width;
    studio.reshapeWidget(part, f.ratio);
    // The first picture says how large a layer with no place is: painted again for that.
    if (first) f.settings = '';
    const pixels = canvas.getContext('2d')!.getImageData(0, 0, canvas.width, canvas.height).data;
    const name = encoder.encode(part);
    const body = new Uint8Array(2 + name.length + 8 + pixels.length);
    const dv = new DataView(body.buffer);
    dv.setUint16(0, name.length, true);
    body.set(name, 2);
    dv.setUint32(2 + name.length, canvas.width, true);
    dv.setUint32(6 + name.length, canvas.height, true);
    body.set(pixels, 10 + name.length);
    void invoke('widget_frame', body).catch((e) => console.warn('widget frame:', e));
  }
}

if (isTauri()) setInterval(tick, 100);
