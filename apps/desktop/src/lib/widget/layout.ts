// A plugin's widget layout, as aw-plugin reads and checks it (`crates/aw-plugin/src/layout.rs`):
// a flat list of elements, each in a row, column, stack or list, with style choices from
// fixed sets. The app draws it with its own controls in the user's theme; the plugin never
// draws. What changes comes from the plugin's module as state, read through bindings.

export type Kind = 'row' | 'column' | 'stack' | 'text' | 'picture' | 'glyph' | 'button' | 'timeline' | 'list' | 'draw' | 'spacer' | 'dot';
export type Tone = 'text' | 'subtle' | 'muted' | 'love' | 'gold' | 'rose' | 'foam' | 'iris';
export type Size = 'small' | 'normal' | 'large';

export interface Element {
  id: string;
  kind: Kind;
  in?: string;
  when?: string;
  grow?: number;
  label?: string;
  gap?: number;
  pad?: number;
  align?: 'start' | 'center' | 'end' | 'stretch';
  justify?: 'start' | 'center' | 'end' | 'between';
  border?: boolean;
  text?: string;
  size?: Size;
  tone?: Tone;
  weight?: 'normal' | 'bold';
  lines?: number;
  source?: string;
  shape?: 'square' | 'wide';
  round?: 'none' | 'small' | 'middle' | 'full';
  /** A picture as tall as the row it is in. */
  tall?: boolean;
  glyph?: string;
  look?: 'button' | 'glyph';
  action?: string;
  value?: string;
  enabled?: string;
  at?: string;
  length?: string;
  moving?: string;
  wave?: string;
  track?: string;
  elapsed?: string;
  total?: string;
  items?: string;
  pick?: string;
  reorder?: string;
  name?: string;
  height?: number;
}

/** What the app's widget shows on its top line, and alone when made smaller (`WidgetFrame`). */
export interface Head {
  /** A picture: a binding (`{cover}`) or one the plugin carries. Or a glyph, not both. */
  picture?: string;
  glyph?: string;
  tone?: Tone;
  title: string;
  note?: string;
  /** Shown in the title's place while the title reads as nothing. */
  empty?: string;
  /** A row of the layout's elements drawn in the tab, after the text. */
  tab?: string;
  /** An element drawn under the title and note, beside the picture, which is then as tall as both. */
  beside?: string;
  /** A row of the layout's controls drawn on the top line of the whole widget, before the button that makes it smaller. The app's own widgets only. */
  tools?: string;
  /** A binding: a bubble in the icon's place, left of the title, lit and blinking while it holds and unlit while not ("live"). The app's own widgets only. */
  live?: string;
}

export interface Layout {
  head?: Head;
  mode: { id: string; root: string; when?: string }[];
  element: Element[];
}

/** A widget part as the back end hands it over: the layout, its glyphs made safe, its pictures. */
export interface WidgetBundle {
  layout: Layout;
  /** SVG text, colored with `currentColor`. */
  glyphs: Record<string, string>;
  /** `data:` URLs. */
  pictures: Record<string, string>;
}

/** Where a widget is drawn: over the chat (or the call's stage) as controls, or on a Studio layer. */
export type Place = 'chat' | 'studio';

/** What bindings read: the module's state, the widget's settings, the grants, where it is drawn, a list's row. */
export interface Scope {
  state: Record<string, unknown>;
  settings: Record<string, number>;
  grants: Record<string, boolean>;
  place: Place;
  item?: unknown;
  /** When each of the state's fields was last told (ms since 1970), by its name: a timeline
   *  moves on from when its position was told, the same number as before or not. */
  told?: Record<string, number>;
}

/** When the field a binding reads was last told; undefined when the scope does not say. */
export function toldAt(scope: Scope, binding: string | undefined): number | undefined {
  if (!binding) return undefined;
  const name = binding.slice(1, -1).replace(/^!/, '').split('.')[0];
  return scope.told?.[name];
}

/** The value a name reads (`title`, `next.title`, `setting.queue`, `grant.seek`, `place.studio`, `item.title`). */
export function read(scope: Scope, name: string): unknown {
  const parts = name.split('.');
  let v: unknown;
  if (parts[0] === 'setting') return scope.settings[parts[1]];
  if (parts[0] === 'grant') return !!scope.grants[parts[1]];
  if (parts[0] === 'place') return scope.place === parts[1];
  if (parts[0] === 'item') {
    v = scope.item;
    parts.shift();
  } else v = scope.state;
  for (const p of parts) {
    if (v === null || typeof v !== 'object') return undefined;
    v = (v as Record<string, unknown>)[p];
  }
  return v;
}

/** One binding: `{name}` or `{!name}`. */
export function bound(scope: Scope, binding: string | undefined): unknown {
  if (!binding) return undefined;
  const inner = binding.slice(1, -1);
  if (inner.startsWith('!')) return !truthy(read(scope, inner.slice(1)));
  return read(scope, inner);
}

export function truthy(v: unknown): boolean {
  if (Array.isArray(v)) return v.length > 0;
  return v !== undefined && v !== null && v !== false && v !== 0 && v !== '';
}

/** Whether a binding holds; a missing one does. */
export function holds(scope: Scope, binding: string | undefined): boolean {
  return binding === undefined || truthy(bound(scope, binding));
}

/** Text with bindings in it, filled in. `{{` and `}}` are braces. */
export function fill(scope: Scope, template: string | undefined): string {
  if (!template) return '';
  return template.replace(/\{\{|\}\}|\{([^{}]+)\}/g, (m, name: string | undefined) => {
    if (m === '{{') return '{';
    if (m === '}}') return '}';
    const v = read(scope, name!);
    return v === undefined || v === null ? '' : typeof v === 'object' ? '' : String(v);
  });
}

/** The value an action is sent with: a binding's value as it is, or text. */
export function valueOf(scope: Scope, value: string | undefined): unknown {
  if (value === undefined) return undefined;
  if (/^\{!?[a-z0-9_.]+\}$/.test(value)) return bound(scope, value);
  return fill(scope, value);
}

/** The element the mode to draw now draws: that of the first mode whose `when` holds, else the last's. */
export function mode(layout: Layout, scope: Scope): string {
  return (layout.mode.find((m) => m.when && holds(scope, m.when)) ?? layout.mode[layout.mode.length - 1]).root;
}

/** Each element's children, in the layout's order. */
export function children(layout: Layout): Map<string, Element[]> {
  const out = new Map<string, Element[]>();
  for (const e of layout.element) {
    if (!e.in) continue;
    const list = out.get(e.in) ?? [];
    list.push(e);
    out.set(e.in, list);
  }
  return out;
}

/** A JSON merge patch (RFC 7386) applied: null takes a field away. */
export function merge(target: Record<string, unknown>, patch: unknown): Record<string, unknown> {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return target;
  const out: Record<string, unknown> = { ...target };
  for (const [k, v] of Object.entries(patch as Record<string, unknown>)) {
    if (v === null) delete out[k];
    else if (typeof v === 'object' && !Array.isArray(v) && out[k] && typeof out[k] === 'object' && !Array.isArray(out[k])) {
      out[k] = merge(out[k] as Record<string, unknown>, v);
    } else out[k] = v;
  }
  return out;
}

/** What a timeline shows now: its track (or waveform), the time where it is, its length. */
export function timelineParts(el: Element, scope: Scope): { track: boolean; elapsed: boolean; total: boolean } {
  return { track: holds(scope, el.track), elapsed: holds(scope, el.elapsed), total: holds(scope, el.total) };
}

/** Minutes and seconds (and hours when there are some) of a time in milliseconds. */
export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
}

// ---- The theme's sizes, as widgets use them. Spacing comes in steps 0 to 3.

/** The CSS for spacing step `n`. */
export const SPACE_CSS = ['0px', 'var(--btn-gap)', 'var(--step)', 'calc(2 * var(--step))'];
/** Text sizes. */
export const TEXT_CSS: Record<Size, string> = { small: 'calc(var(--fs-sm) - 2px)', normal: 'var(--fs-sm)', large: 'var(--fs-lg)' };
/** A picture's side, in steps of the theme. */
export const PICTURE_STEPS: Record<Size, number> = { small: 3, normal: 5, large: 7 };
/** A glyph's side, in pixels. */
export const GLYPH_PX: Record<Size, number> = { small: 14, normal: 18, large: 24 };
/** A button's height, in steps of the theme. */
export const BUTTON_STEPS: Record<Size, number> = { small: 3, normal: 4, large: 5 };
