/**
 * The theme: the design tokens of app.css that Settings › System › Theme lets the user
 * change (colors, fonts, borders, corner radii, spacing). The border's color is one of
 * the color variables, chosen by name. What was changed is kept in this PC's
 * storage as `{ name: value }` and set on the page's root when a window opens; the rest
 * stays as app.css has it. A theme file is the same thing as JSON, with every value.
 */
import { invoke, isTauri } from '@tauri-apps/api/core';

/** `ref` is one of the color variables, by name: the value is `var(--c-…)`. `number` has no unit. */
export type ThemeKind = 'color' | 'px' | 'font' | 'ref' | 'number';

export interface ThemeVar {
  name: string;
  label: string;
  kind: ThemeKind;
  /** For sizes and numbers: the least and the most it may be. */
  min?: number;
  max?: number;
  /** For a number: how far one step of its box goes. */
  step?: number;
  /** For a `ref`: the color variables it may name, if not any of them. */
  among?: string[];
  /** For a `ref`: the color variable app.css gives it. */
  def?: string;
}

/** What a status may be colored in: the accents, and the muted color that offline has. */
const STATUS = ['--c-iris', '--c-foam', '--c-gold', '--c-rose', '--c-love', '--c-muted'];

export const THEME: { group: string; vars: ThemeVar[] }[] = [
  {
    group: 'Colors',
    vars: [
      { name: '--c-base', label: 'Base (windows, menus)', kind: 'color' },
      { name: '--c-surface', label: 'Surface (the app behind the panels)', kind: 'color' },
      { name: '--c-overlay', label: 'Overlay (rows under the pointer, chosen rows)', kind: 'color' },
      { name: '--c-text', label: 'Text', kind: 'color' },
      { name: '--c-subtle', label: 'Subtle text', kind: 'color' },
      { name: '--c-muted', label: 'Muted text', kind: 'color' },
      { name: '--c-iris', label: 'Iris (main buttons, in a voice channel)', kind: 'color' },
      { name: '--c-foam', label: 'Foam (online, speaking, links)', kind: 'color' },
      { name: '--c-gold', label: 'Gold (away, loud)', kind: 'color' },
      { name: '--c-rose', label: 'Rose', kind: 'color' },
      { name: '--c-love', label: 'Love (live, delete, errors)', kind: 'color' },
      { name: '--c-hl-low', label: 'Highlight low', kind: 'color' },
      { name: '--c-hl-med', label: 'Highlight medium (dividers, tracks)', kind: 'color' },
      { name: '--c-hl-high', label: 'Highlight high', kind: 'color' },
    ],
  },
  {
    group: 'Fonts',
    vars: [
      { name: '--font', label: 'Font', kind: 'font' },
      { name: '--fs-sm', label: 'Text size', kind: 'px', min: 10, max: 24 },
      { name: '--fs-lg', label: 'Name and title size', kind: 'px', min: 12, max: 36 },
      { name: '--fs-group', label: 'Group name size', kind: 'px', min: 12, max: 30 },
      { name: '--fs-xs', label: 'Small notes and tags size', kind: 'px', min: 8, max: 20 },
      { name: '--fw-bold', label: 'Bold weight', kind: 'number', min: 400, max: 900, step: 100 },
      { name: '--font-mono', label: 'Font for code and numbers', kind: 'font' },
    ],
  },
  {
    group: 'Borders',
    vars: [
      { name: '--border', label: 'Border color', kind: 'ref', def: '--c-hl-med' },
      { name: '--border-w', label: 'Border thickness', kind: 'px', max: 6 },
      { name: '--border-w-2', label: 'Ring thickness (speaking, chosen, focus)', kind: 'px', max: 8 },
      { name: '--rule-w', label: 'Divider thickness', kind: 'px', max: 12 },
    ],
  },
  {
    group: 'Radius',
    vars: [
      { name: '--r-lg', label: 'Panels, windows, dialogs', kind: 'px', max: 48 },
      { name: '--r-md', label: 'Sub panels, menus, sound buttons', kind: 'px', max: 36 },
      { name: '--r-sm', label: 'Buttons, fields, rows', kind: 'px', max: 24 },
      { name: '--r-xs', label: 'Tags, thumbnails, dividers', kind: 'px', max: 12 },
    ],
  },
  {
    group: 'Spacing',
    vars: [
      { name: '--step', label: 'Step (a box to what is inside it)', kind: 'px', min: 2, max: 24 },
      { name: '--gap', label: 'Between panels', kind: 'px', max: 24 },
      { name: '--btn-gap', label: 'Between buttons side by side', kind: 'px', max: 24 },
      { name: '--gap-sm', label: 'Between an icon and its text', kind: 'px', max: 16 },
      { name: '--ctl-h', label: 'Button and field height', kind: 'px', min: 24, max: 56 },
    ],
  },
  {
    group: 'Shadow and shade',
    vars: [
      { name: '--shadow-blur', label: 'Shadow size round floating windows', kind: 'px', max: 120 },
      { name: '--scrim-color', label: 'Shade and shadow color', kind: 'color' },
      { name: '--scrim-strength', label: 'Shade and shadow strength', kind: 'number', min: 0, max: 1, step: 0.05 },
      { name: '--dim', label: 'How faint disabled things are', kind: 'number', min: 0.1, max: 1, step: 0.05 },
    ],
  },
  {
    group: 'Status',
    vars: [
      { name: '--st-online', label: 'Online', kind: 'ref', def: '--c-foam', among: STATUS },
      { name: '--st-away', label: 'Away', kind: 'ref', def: '--c-gold', among: STATUS },
      { name: '--st-offline', label: 'Offline', kind: 'ref', def: '--c-muted', among: STATUS },
      { name: '--st-voice', label: 'In a voice channel', kind: 'ref', def: '--c-iris', among: STATUS },
      { name: '--st-live', label: 'Live', kind: 'ref', def: '--c-love', among: STATUS },
    ],
  },
];

const KEY = 'aw.theme';
/** The saved theme the current one came from, for the list in Settings. */
const NAME_KEY = 'aw.theme.name';
/** Saved themes in the browser preview, where there is no themes folder. */
const PREVIEW_KEY = 'aw.themes';
const VARS = new Map(THEME.flatMap((g) => g.vars).map((v) => [v.name, v]));
/** The color variables, which a `ref` may name. */
export const COLORS = THEME.flatMap((g) => g.vars).filter((v) => v.kind === 'color' && v.name.startsWith('--c-'));
const REF = /^var\((--c-[a-z-]+)\)$/;

export type Theme = Record<string, string>;

/** A value as it may be kept, or null if it is not one for that variable. */
function clean(v: ThemeVar, value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const text = value.trim();
  if (v.kind === 'color') return /^#[0-9a-f]{6}$/i.test(text) ? text.toLowerCase() : null;
  if (v.kind === 'ref') {
    const name = REF.exec(text)?.[1];
    return name && (v.among ?? COLORS.map((c) => c.name)).includes(name) ? `var(${name})` : null;
  }
  if (v.kind === 'number') {
    const n = Number(text);
    return text !== '' && Number.isFinite(n) && n >= (v.min ?? 0) && n <= (v.max ?? 1) ? String(Math.round(n * 100) / 100) : null;
  }
  if (v.kind === 'px') {
    // An empty box is not zero: text at 0px would be a window with nothing to read.
    const digits = text.replace(/px$/, '').trim();
    const n = Number(digits);
    return digits !== '' && Number.isFinite(n) && n >= (v.min ?? 0) && n <= (v.max ?? 64) ? `${Math.round(n * 10) / 10}px` : null;
  }
  // A font list: names, commas and quotes, nothing that could end the declaration.
  return text.length > 0 && text.length <= 200 && /^[\p{L}\p{N}\s,'"._&()+-]+$/u.test(text) ? text : null;
}

/** Only the known variables, each with a value it may have. */
function cleaned(given: unknown): Theme {
  const out: Theme = {};
  if (!given || typeof given !== 'object') return out;
  for (const [name, value] of Object.entries(given as Record<string, unknown>)) {
    const v = VARS.get(name);
    const ok = v && clean(v, value);
    if (ok) out[name] = ok;
  }
  return out;
}

export function loadTheme(): Theme {
  try {
    return cleaned(JSON.parse(localStorage.getItem(KEY) ?? '{}'));
  } catch {
    return {};
  }
}

/** Sets the page's root to `theme`: what it names, and app.css for the rest. */
export function applyTheme(theme: Theme) {
  const root = document.documentElement.style;
  for (const name of VARS.keys()) {
    if (theme[name]) root.setProperty(name, theme[name]);
    else root.removeProperty(name);
  }
  // The browser's own pieces (scroll bars, lists, the color picker) follow a light theme.
  const base = getComputedStyle(document.documentElement).getPropertyValue('--c-base').trim();
  root.setProperty('color-scheme', light(toHex(base)) ? 'light' : 'dark');
}

/** Whether a #rrggbb color is a light one. */
function light(hex: string): boolean {
  const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  return 0.299 * r + 0.587 * g + 0.114 * b > 150;
}

export function saveTheme(theme: Theme) {
  const kept = cleaned(theme);
  try {
    if (Object.keys(kept).length) localStorage.setItem(KEY, JSON.stringify(kept));
    else localStorage.removeItem(KEY);
  } catch {
    // Not remembered; it still applies now.
  }
  applyTheme(kept);
}

/** At a window's start, and whenever another window changes the theme. */
export function startTheme() {
  applyTheme(loadTheme());
  window.addEventListener('storage', (e) => e.key === KEY && applyTheme(loadTheme()));
}

/** What a variable is now (the theme's value, or app.css's), as the editor shows it. */
export function current(v: ThemeVar): string {
  // A reference is shown as the variable it names, not the color that works out to.
  if (v.kind === 'ref') return REF.exec(document.documentElement.style.getPropertyValue(v.name).trim())?.[1] ?? v.def ?? '';
  const value = getComputedStyle(document.documentElement).getPropertyValue(v.name).trim();
  if (v.kind === 'color') return toHex(value);
  if (v.kind === 'px' || v.kind === 'number') return String(parseFloat(value) || 0);
  return value;
}

/** Any CSS color as #rrggbb. */
function toHex(color: string): string {
  const ctx = document.createElement('canvas').getContext('2d');
  if (!ctx) return '#000000';
  ctx.fillStyle = '#000000';
  ctx.fillStyle = color;
  const hex = ctx.fillStyle;
  return /^#[0-9a-f]{6}$/i.test(hex) ? hex : '#000000';
}

/**
 * The theme as a file: the variables it changes, each with its value. What it leaves
 * alone is left out, so it stays as app.css has it (and follows app.css when that
 * changes) wherever the theme is used.
 */
export function exportTheme(): string {
  return JSON.stringify({ anchorWatchTheme: 1, vars: loadTheme() }, null, 2);
}

/** A theme file's variables, or an error that says what is wrong with it. */
export function importTheme(text: string): Theme {
  let file: unknown;
  try {
    file = JSON.parse(text);
  } catch {
    throw new Error('That file is not a theme: it is not JSON.');
  }
  const made = file as { anchorWatchTheme?: unknown; vars?: unknown } | null;
  if (made?.anchorWatchTheme !== 1 || !made.vars || typeof made.vars !== 'object') throw new Error('That file is not an Anchor Watch theme.');
  const theme = cleaned(made.vars);
  // A theme may change nothing (the default, saved under a name); one whose values are
  // all unknown or wrong is not one.
  if (Object.keys(made.vars).length && !Object.keys(theme).length) throw new Error('That file has no theme values this app knows.');
  return theme;
}

/** Whether `value`, as typed or chosen in the editor, is one `v` may have. */
export function isValid(v: ThemeVar, value: string): boolean {
  return clean(v, v.kind === 'px' ? `${value}px` : v.kind === 'ref' ? `var(${value})` : value) !== null;
}

/** What a font variable falls back on when the font chosen is not there. */
const FONT_REST = "'Segoe UI', system-ui, sans-serif";
const MONO_REST = 'ui-monospace, Consolas, monospace';

/** The first font a font variable names: the one a list of fonts shows as chosen. */
export function firstFont(value: string): string {
  return (value.split(',')[0] ?? '').trim().replace(/^['"]|['"]$/g, '');
}

/** The value of the font variable `v` for the font named `name`. */
export function fontValue(v: ThemeVar, name: string): string {
  return `"${name.replace(/["\\]/g, '')}", ${v.name === '--font-mono' ? MONO_REST : FONT_REST}`;
}

/** The fonts installed on this PC, by name. */
export async function systemFonts(): Promise<string[]> {
  if (isTauri()) return invoke<string[]>('system_fonts');
  return ['Arial', 'Consolas', 'Georgia', 'Segoe UI', 'Segoe UI Variable Text', 'Times New Roman', 'Verdana'];
}

/** Whether two themes change the same variables to the same values. */
export function sameTheme(a: Theme, b: Theme): boolean {
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((k) => a[k] === b[k]);
}

/** One variable set to `value` in `theme` (or back to app.css's with null). */
export function withVar(theme: Theme, v: ThemeVar, value: string | null): Theme {
  const next = { ...theme };
  const ok = value === null ? null : clean(v, v.kind === 'px' ? `${value}px` : v.kind === 'ref' ? `var(${value})` : value);
  // A reference back at its default is not a change.
  if (ok && !(v.kind === 'ref' && value === v.def)) next[v.name] = ok;
  else delete next[v.name];
  return next;
}

// ---- the themes that come with the app ----------------------------------------------

const palette = (colors: Record<string, string>): Theme => Object.fromEntries(Object.entries(colors).map(([k, v]) => [`--c-${k}`, v]));

/** The first is app.css as it is; the others change the colors only. */
export const BUILTIN: { name: string; vars: Theme }[] = [
  { name: 'Rosé Pine', vars: {} },
  {
    name: 'Rosé Pine Moon',
    vars: palette({ base: '#232136', surface: '#2a273f', overlay: '#393552', muted: '#6e6a86', subtle: '#908caa', text: '#e0def4', love: '#eb6f92', gold: '#f6c177', rose: '#ea9a97', foam: '#9ccfd8', iris: '#c4a7e7', 'hl-low': '#2a283e', 'hl-med': '#44415a', 'hl-high': '#56526e' }),
  },
  {
    name: 'Rosé Pine Dawn',
    vars: palette({ base: '#faf4ed', surface: '#fffaf3', overlay: '#f2e9e1', muted: '#9893a5', subtle: '#797593', text: '#575279', love: '#b4637a', gold: '#ea9d34', rose: '#d7827e', foam: '#56949f', iris: '#907aa9', 'hl-low': '#f4ede8', 'hl-med': '#dfdad9', 'hl-high': '#cecacd' }),
  },
  {
    name: 'Nord',
    vars: palette({ base: '#2e3440', surface: '#3b4252', overlay: '#434c5e', muted: '#6c7a96', subtle: '#9aa5b8', text: '#eceff4', love: '#bf616a', gold: '#ebcb8b', rose: '#d08770', foam: '#88c0d0', iris: '#b48ead', 'hl-low': '#353c4a', 'hl-med': '#4c566a', 'hl-high': '#5e6779' }),
  },
  {
    name: 'Gruvbox',
    vars: palette({ base: '#282828', surface: '#32302f', overlay: '#3c3836', muted: '#7c6f64', subtle: '#a89984', text: '#ebdbb2', love: '#fb4934', gold: '#fabd2f', rose: '#fe8019', foam: '#8ec07c', iris: '#d3869b', 'hl-low': '#32302f', 'hl-med': '#504945', 'hl-high': '#665c54' }),
  },
  {
    name: 'Midnight',
    vars: palette({ base: '#0b0d12', surface: '#11141b', overlay: '#1a1e28', muted: '#5b6477', subtle: '#8b94a7', text: '#e6e9ef', love: '#f2647b', gold: '#f2c26b', rose: '#f0a8a0', foam: '#6fd3c7', iris: '#8fa8ff', 'hl-low': '#141821', 'hl-med': '#2a3040', 'hl-high': '#3a4256' }),
  },
];

/** How a theme that comes with the app is named in the list and in storage. */
export const builtinId = (name: string) => `builtin:${name}`;

// ---- saved themes: `themes\<name>.json` in the app's data folder --------------------

function preview(): Record<string, string> {
  try {
    return JSON.parse(localStorage.getItem(PREVIEW_KEY) ?? '{}');
  } catch {
    return {};
  }
}

export async function savedThemes(): Promise<string[]> {
  if (isTauri()) return invoke<string[]>('themes');
  return Object.keys(preview()).sort((a, b) => a.localeCompare(b));
}

/** Saves the theme as it is now under `name`; gives the name it was kept under. */
/** A theme that comes with the app, by its name or its id in the list. */
function isBuiltin(name: string): boolean {
  const n = name.replace(/^builtin:/, '').trim().toLowerCase();
  return name.startsWith('builtin:') || BUILTIN.some((b) => b.name.toLowerCase() === n);
}

export async function saveNamed(name: string): Promise<string> {
  if (isBuiltin(name)) throw new Error('A theme that comes with the app keeps its name: give yours another.');
  if (isTauri()) return invoke<string>('save_theme', { name, json: exportTheme() });
  const kept = name.trim().slice(0, 40);
  if (!kept) throw new Error('Give the theme a name with letters or digits.');
  localStorage.setItem(PREVIEW_KEY, JSON.stringify({ ...preview(), [kept]: exportTheme() }));
  return kept;
}

export async function readNamed(name: string): Promise<Theme> {
  const text = isTauri() ? await invoke<string>('theme', { name }) : preview()[name];
  if (!text) throw new Error(`There is no theme named ${name}.`);
  return importTheme(text);
}

export async function deleteNamed(name: string): Promise<void> {
  // A built-in theme is the app's, not a file: only its own entry in the list is refused (a
  // theme of the user's that shares its name is theirs to delete).
  if (name.startsWith('builtin:')) throw new Error('The themes that come with the app cannot be deleted.');
  if (isTauri()) return invoke<void>('delete_theme', { name });
  const all = preview();
  delete all[name];
  localStorage.setItem(PREVIEW_KEY, JSON.stringify(all));
}

/**
 * Asks where to save the theme as a file and writes it there. Gives the file's path, or
 * null if the user cancelled.
 */
export async function exportToFile(name: string): Promise<string | null> {
  if (isTauri()) return invoke<string | null>('export_theme', { name, json: exportTheme() });
  // The browser preview: a download.
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([exportTheme()], { type: 'application/json' }));
  a.download = `${name || 'anchor-watch-theme'}.json`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
  return a.download;
}

/** The saved theme in use ('' for none, or the default). */
export function themeName(): string {
  try {
    return localStorage.getItem(NAME_KEY) ?? '';
  } catch {
    return '';
  }
}

export function setThemeName(name: string) {
  try {
    if (name) localStorage.setItem(NAME_KEY, name);
    else localStorage.removeItem(NAME_KEY);
  } catch {
    // Not remembered.
  }
}
