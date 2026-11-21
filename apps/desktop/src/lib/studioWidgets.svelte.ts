// The Studio's widgets and where each is: the Studio has two panels for them, the one at
// the window's left and the one under the preview's bar while the preview is put away.
// A widget is in one of them, in an order the user gives by dragging it (onto another
// widget, or into the other panel) or with the arrow keys; both are remembered.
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
}

const KEY = 'aw.studio.widgets';
/** A widget's key for being made smaller (`shares.isSmall`), apart from the call's widgets. */
export const smallKey = (id: StudioWidgetId) => `studio/${id}`;
/** The web page a widget id names, or null for one of the app's. */
export const webIdOf = (id: StudioWidgetId) => (id.startsWith('web:') ? id.slice(4) : null);

function read(): Placed[] {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return Array.isArray(v) ? v.filter((p) => p && typeof p.id === 'string' && PANELS.includes(p.panel)) : [];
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
    return [...kept, ...there.filter((id) => !kept.some((p) => p.id === id)).map((id) => ({ id, panel: 'left' as PanelId }))];
  }

  /** A panel's widgets, in their order. */
  in(panel: PanelId): StudioWidgetId[] {
    return this.placed.filter((p) => p.panel === panel).map((p) => p.id);
  }

  /** Puts `id` in `panel`: before or after the widget `beside`, or at the end. */
  move(id: StudioWidgetId, panel: PanelId, beside: StudioWidgetId | null = null, after = false) {
    if (beside === id) return;
    const now = this.placed;
    const rest = now.filter((p) => p.id !== id);
    const at = beside ? rest.findIndex((p) => p.id === beside) : -1;
    const next = [...rest];
    next.splice(at < 0 ? rest.length : at + (after ? 1 : 0), 0, { id, panel });
    if (JSON.stringify(next) === JSON.stringify(now)) return;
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
   * it, going before or after the widget it is over, or to the end of the panel it is
   * over. Followed on the window, since the box itself is made anew when it changes panel.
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
      this.move(id, panel, beside, !!r && ev.clientY >= r.top + r.height / 2);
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
