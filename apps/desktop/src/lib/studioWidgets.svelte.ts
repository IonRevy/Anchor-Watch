// The Studio's widgets and where each is: the Studio has two panels for them, the one at
// the window's left and the one under the preview's bar while the preview is put away.
// A widget is in one of them, in rows: one under another, or several side by side in a
// row, each as wide as the others there. The user arranges them by dragging one onto
// another (its top or bottom: a row of its own above or below; its left or right end:
// beside it) or into the other panel, or with the arrow keys; all of it is remembered.
//
// The widgets are the app's own (`components/studio/widgets`): the stream's analytics,
// and, while the Web Widgets plugin is on, each web page the user gave it (`web:<id>`).
// Each is drawn in the app's widget box (`WidgetFrame`), as every widget is.
import { plugins } from './plugins.svelte';
import { webWidgets } from './webWidgets.svelte';

export type PanelId = 'left' | 'middle';
export const PANELS: PanelId[] = ['left', 'middle'];
export const PANEL_NAME: Record<PanelId, string> = { left: 'the left panel', middle: 'the panel under the preview' };

/** A widget's id: one of the app's by name, or a web page's. */
export type StudioWidgetId = 'stream-stats' | `web:${string}`;

interface Placed {
  id: StudioWidgetId;
  panel: PanelId;
  /** It sits beside the widget before it in its panel, in the same row. */
  join?: boolean;
}

/** Where a widget goes by another: a row of its own above or below that one's row, or beside it. */
export type Side = 'above' | 'below' | 'left' | 'right';

const KEY = 'aw.studio.widgets';
/** A widget's key for being made smaller (`shares.isSmall`), apart from the call's widgets. */
export const smallKey = (id: StudioWidgetId) => `studio/${id}`;
/** The web page a widget id names, or null for one of the app's. */
export const webIdOf = (id: StudioWidgetId) => (id.startsWith('web:') ? id.slice(4) : null);

function read(): Placed[] {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return Array.isArray(v) ? v.filter((p) => p && typeof p.id === 'string' && PANELS.includes(p.panel)).map((p) => (p.join === true ? { id: p.id, panel: p.panel, join: true } : { id: p.id, panel: p.panel })) : [];
  } catch {
    return [];
  }
}

class StudioWidgets {
  /** Where widgets were put, as kept: also those not there now (a web page's while its plugin is off). */
  #kept = $state<Placed[]>(read());
  /** The widget being dragged. */
  dragging = $state<StudioWidgetId | null>(null);

  /** The widgets there are now, with what each is called. */
  get names(): Record<StudioWidgetId, string> {
    const web = plugins.has('web-widgets') ? webWidgets.list.map((w) => [`web:${w.id}`, w.name] as const) : [];
    return { 'stream-stats': 'Stream analytics', ...Object.fromEntries(web) };
  }

  /** Every widget there is and its panel, in order: those placed, then new ones, in the left panel. */
  get placed(): Placed[] {
    const there = Object.keys(this.names) as StudioWidgetId[];
    const kept = this.#kept.filter((p, i, all) => there.includes(p.id) && all.findIndex((x) => x.id === p.id) === i);
    const all: Placed[] = [...kept, ...there.filter((id) => !kept.some((p) => p.id === id)).map((id) => ({ id, panel: 'left' as PanelId }))];
    // Beside the widget before it only while there is one before it in its panel.
    const seen = new Set<PanelId>();
    return all.map((p) => {
      const first = !seen.has(p.panel);
      seen.add(p.panel);
      return first && p.join ? { id: p.id, panel: p.panel } : p;
    });
  }

  /** A panel's widgets, in their order. */
  in(panel: PanelId): StudioWidgetId[] {
    return this.placed.filter((p) => p.panel === panel).map((p) => p.id);
  }

  /** A panel's rows, each the widgets side by side in it. */
  rows(panel: PanelId): StudioWidgetId[][] {
    const rows: StudioWidgetId[][] = [];
    for (const p of this.placed.filter((x) => x.panel === panel)) {
      if (p.join && rows.length) rows[rows.length - 1].push(p.id);
      else rows.push([p.id]);
    }
    return rows;
  }

  /** Puts `id` in `panel`: on `side` of the widget `beside`, or in a row of its own at the end. */
  move(id: StudioWidgetId, panel: PanelId, beside: StudioWidgetId | null = null, side: Side = 'below') {
    if (beside === id) return;
    const now = this.placed;
    // Each panel's rows without the widget; a row it leaves empty goes.
    const rows = Object.fromEntries(PANELS.map((p) => [p, this.rows(p).map((r) => r.filter((x) => x !== id)).filter((r) => r.length)])) as Record<PanelId, StudioWidgetId[][]>;
    const there = rows[panel];
    const row = beside ? there.findIndex((r) => r.includes(beside)) : -1;
    if (row < 0) there.push([id]);
    else if (side === 'above') there.splice(row, 0, [id]);
    else if (side === 'below') there.splice(row + 1, 0, [id]);
    else there[row].splice(there[row].indexOf(beside!) + (side === 'right' ? 1 : 0), 0, id);
    const next: Placed[] = PANELS.flatMap((p) => rows[p].flatMap((r) => r.map((x, i) => (i ? { id: x, panel: p, join: true } : { id: x, panel: p }))));
    if (JSON.stringify(next) === JSON.stringify(now.map((x) => (x.join ? { id: x.id, panel: x.panel, join: true } : { id: x.id, panel: x.panel })))) return;
    // What is not there now keeps its place for when it is back.
    this.#kept = [...next, ...this.#kept.filter((p) => !next.some((x) => x.id === p.id))];
    try {
      localStorage.setItem(KEY, JSON.stringify(this.#kept));
    } catch {
      // Not kept between runs.
    }
  }

  /**
   * A widget's box was pressed: once the pointer has moved a little, the widget follows
   * it. Over another widget's left or right quarter it goes beside that one; over the
   * rest of it, into a row of its own above or below; over a panel's empty part, to its
   * end. Followed on the window, since the box itself is made anew when it changes panel.
   */
  grab(e: PointerEvent, id: StudioWidgetId) {
    const from = { x: e.clientX, y: e.clientY };
    const move = (ev: PointerEvent) => {
      if (!this.dragging) {
        if (Math.hypot(ev.clientX - from.x, ev.clientY - from.y) < 4) return;
        this.dragging = id;
      }
      const under = document.elementsFromPoint(ev.clientX, ev.clientY);
      const panel = under.map((el) => (el as HTMLElement).dataset?.studioPanel).find(Boolean) as PanelId | undefined;
      if (!panel) return;
      const box = under.find((el) => (el as HTMLElement).dataset?.studioWidget) as HTMLElement | undefined;
      const beside = (box?.dataset.studioWidget ?? null) as StudioWidgetId | null;
      if (beside === id) return;
      const r = box?.getBoundingClientRect();
      if (!r) return this.move(id, panel);
      const across = (ev.clientX - r.left) / r.width;
      this.move(id, panel, beside, across < 0.25 ? 'left' : across > 0.75 ? 'right' : ev.clientY < r.top + r.height / 2 ? 'above' : 'below');
    };
    const up = () => {
      this.dragging = null;
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  }
}

export const studioWidgets = new StudioWidgets();
