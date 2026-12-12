// The interface's colors while a pattern is behind the app's page (PatternBackdrop.svelte):
// worked out from the gradient behind its panels.
//
// One set of colors for the whole window, never one per panel, row or button: nothing
// inside a panel is touched, so every piece of the app's page looks and behaves exactly
// as the app draws it, and only the colors it is drawn in change.
//
// What is looked at is the gradient the pattern is drawn in, at the heights the panels
// cover, and not the drawn pattern: every pattern over the same gradient gives exactly
// the same colors, a moving pattern cannot make them flicker, and nothing is read back
// from the canvas. It is worked out when a setting or the layout changes, never per frame.
//
// From the mean color behind the panels and the darkest and lightest places behind them:
//   side    light words or dark: the theme's own side, unless the other stands clearly
//           further from the worst place.
//   base    the color of what is solid (menus, windows): the mean, kept in hue, pushed
//           to its own side until the words have room.
//   steps   surface, overlay, the highlights, the words and the muted words: each as far
//           from the base as the chosen theme has it from its own base, so a theme keeps
//           its feel. Words are capped (CAP), so they never go to pure white or black.
//   accents four hues in a square or a rectangle on the color wheel, starting from the
//           gradient's own hue (harmony below), or the theme's own.
//
// The panels show the blurred pattern, dimmed by a chosen share of the base laid over it.
// In them the steps are veils, a little of the words' side laid over whatever shows
// through, and how the words stand on the worst place behind a panel is reported.

import { at, mix, type RGB } from './patterns';

const WHITE: RGB = [255, 255, 255];
const BLACK: RGB = [0, 0, 0];

/** The most contrast the words are given, whatever the theme has. The figures to tune. */
export const CAP = { text: 10, subtle: 5, muted: 3.2, accent: 4.5 };
/** How much better the side that is not the theme's must be before the words change sides. */
const LEAN = 1.6;

const STEPS = ['surface', 'overlay', 'hl-low', 'hl-med', 'hl-high'];
/** The four accents a harmony sets. Love (live, delete, errors) is always the theme's own. */
export const FOUR = ['gold', 'rose', 'foam', 'iris'];

/** Where the accents come from: the theme, or four hues set around the color wheel from the gradient's. */
export type Harmony = 'theme' | 'square' | 'tetradic';
/** The hues of each harmony, in degrees from the gradient's own. */
const HUES: Record<Exclude<Harmony, 'theme'>, number[]> = { square: [0, 90, 180, 270], tetradic: [0, 60, 180, 240] };

// Oklab (Björn Ottosson's): a color space in which turning the hue keeps a color as light
// and as strong to the eye as it was, which turning it in RGB or HSL does not.
type Lab = [number, number, number];
const linear = (v: number) => { const s = v / 255; return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; };
function lab(c: RGB): Lab {
  const [r, g, b] = c.map(linear);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}
/** Linear RGB, which may lie outside what a screen shows. */
function unlab([L, a, b]: Lab): number[] {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s];
}
const hue = ([, a, b]: Lab) => (Math.atan2(b, a) * 180) / Math.PI;
const chroma = ([, a, b]: Lab) => Math.hypot(a, b);
/** How far apart two hues are, in degrees. */
const apart = (a: number, b: number) => Math.abs(((a - b + 540) % 360) - 180);

/** A color as light and as strong as `like`, in the hue `h`; less strong if the screen cannot show it. */
function turned(like: Lab, h: number): RGB {
  let c = chroma(like);
  for (let i = 0; i < 40; i++) {
    const rgb = unlab([like[0], c * Math.cos((h * Math.PI) / 180), c * Math.sin((h * Math.PI) / 180)]);
    if (rgb.every((v) => v >= -0.001 && v <= 1.001)) {
      return rgb.map((v) => { const k = Math.max(0, Math.min(1, v)); return 255 * (k <= 0.0031308 ? 12.92 * k : 1.055 * k ** (1 / 2.4) - 0.055); }) as RGB;
    }
    c *= 0.92;
  }
  return [128, 128, 128];
}

/**
 * The four accents in a harmony. The first hue is the gradient's own (the theme's main
 * button color if the gradient is gray). Each accent keeps the lightness and strength
 * the theme gives it, and the hues are handed out so that each accent turns as little as
 * can be from the theme's.
 */
function harmony(kind: Exclude<Harmony, 'theme'>, stops: RGB[], theme: Record<string, RGB>): Record<string, RGB> {
  const N = 24;
  const sum = [0, 0];
  for (let i = 0; i <= N; i++) {
    const c = lab(at(stops, i / N));
    sum[0] += c[1] / (N + 1);
    sum[1] += c[2] / (N + 1);
  }
  const key = Math.hypot(sum[0], sum[1]) < 0.015 ? hue(lab(theme.iris)) : (Math.atan2(sum[1], sum[0]) * 180) / Math.PI;
  const hues = HUES[kind].map((d) => key + d);
  const own = FOUR.map((name) => lab(theme[name]));
  let best: number[] = [];
  let least = Infinity;
  const order = (left: number[], taken: number[], cost: number) => {
    if (!left.length) {
      if (cost < least) { least = cost; best = taken; }
      return;
    }
    for (const h of left) order(left.filter((x) => x !== h), [...taken, h], cost + apart(h, hue(own[taken.length])));
  };
  order(hues, [], 0);
  return Object.fromEntries(FOUR.map((name, i) => [name, turned(own[i], best[i])]));
}

/** Relative luminance, as the contrast rule of WCAG 2 defines it. */
function luminance(c: RGB): number {
  const [r, g, b] = c.map((v) => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** 1 is none, 21 is black on white. */
function contrast(a: RGB, b: RGB): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** `color` moved until its contrast against `base` is `want`: towards `base` if it has too much, towards `pole` if too little. */
function moved(color: RGB, base: RGB, want: number, pole: RGB): RGB {
  const has = contrast(color, base);
  if (Math.abs(has - want) < 0.01) return color;
  const to = has > want ? base : pole;
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 24; i++) {
    const k = (lo + hi) / 2;
    const over = contrast(mix(color, to, k), base) > want;
    // Towards the base contrast falls as k grows; towards the pole it rises.
    if (over === (to === base)) lo = k;
    else hi = k;
  }
  return mix(color, to, (lo + hi) / 2);
}

/** What lies behind a box: its mean color and its darkest and lightest places. */
interface Ground {
  mean: RGB;
  lo: RGB;
  hi: RGB;
  /** Its size, for weighing panels against each other. */
  area: number;
}

export interface Settings {
  /** The gradient the pattern is drawn in, top to bottom of the window. */
  stops: RGB[];
  /** The chosen theme's colors by name (`base`, `text`, `iris`, ...). */
  theme: Record<string, RGB>;
  /** The app's variables that are made from other variables (`--st-online: var(--c-foam)`), as written. */
  made: Record<string, string>;
  /** How much of the base is laid over the pattern in a panel, 0 to 1. */
  dim: number;
  harmony: Harmony;
}

export interface Report {
  /** Light words on a dark set, or the other way. */
  light: boolean;
  /** How the words stand on the worst place behind any panel (4.5 to 1 is the usual least for text). */
  lowest: number;
  /** The accents as set, by name. */
  accents: Record<string, string>;
  ms: number;
}

/** The gradient behind a box that covers it from `from` to `to` (0 is the gradient's top, 1 its bottom). */
function under(stops: RGB[], from: number, to: number, area: number): Ground | null {
  const t0 = Math.max(0, Math.min(1, from));
  const t1 = Math.max(0, Math.min(1, to));
  if (t1 <= t0 || area <= 0) return null;
  const N = 24;
  const seen = Array.from({ length: N + 1 }, (_, i) => at(stops, t0 + ((t1 - t0) * i) / N)).sort((a, b) => luminance(a) - luminance(b));
  const mean = [0, 1, 2].map((i) => seen.reduce((sum, c) => sum + c[i], 0) / seen.length) as RGB;
  return { mean, lo: seen[0], hi: seen[N], area };
}

/** Several grounds as one: what is behind all the panels together. */
function together(all: Ground[]): Ground {
  const area = all.reduce((s, g) => s + g.area, 0);
  const mean = [0, 1, 2].map((i) => all.reduce((s, g) => s + g.mean[i] * g.area, 0) / area) as RGB;
  const by = (pick: (g: Ground) => RGB) => all.map(pick).sort((a, b) => luminance(a) - luminance(b));
  return { mean, lo: by((g) => g.lo)[0], hi: by((g) => g.hi)[all.length - 1], area };
}

const css = (c: RGB) => `rgb(${c.map(Math.round).join(' ')})`;

/** The colors for one ground: solid, and the steps again as veils. */
function colors(g: Ground, { stops, theme, dim, harmony: kind }: Settings) {
  const themeLight = luminance(theme.text) > luminance(theme.base);
  const forLight = contrast(WHITE, g.hi) * (themeLight ? LEAN : 1);
  const forDark = contrast(BLACK, g.lo) * (themeLight ? 1 : LEAN);
  const light = forLight >= forDark;
  const pole = light ? WHITE : BLACK;
  const other = light ? BLACK : WHITE;
  const worst = light ? g.hi : g.lo;
  /** How far the theme has a color from its own base. */
  const ratio = (name: string) => contrast(theme[name], theme.base);

  const want = Math.min(ratio('text'), CAP.text);
  // Room for the words, and a little over so they can keep some of the ground's hue.
  const room = want * 1.2;
  const base = contrast(pole, g.mean) >= room ? g.mean : moved(g.mean, pole, room, other);
  const text = moved(mix(pole, base, 0.15), base, want, pole);

  const solid: Record<string, string> = { '--c-base': css(base), '--c-text': css(text), color: css(text) };
  solid['--c-subtle'] = css(moved(text, base, Math.min(ratio('subtle'), CAP.subtle), pole));
  solid['--c-muted'] = css(moved(text, base, Math.min(ratio('muted'), CAP.muted), pole));
  const veils: Record<string, string> = {};
  for (const name of STEPS) {
    const step = Math.max(1.02, ratio(name));
    solid[`--c-${name}`] = css(moved(base, base, step, pole));
    // The same step as a veil: how much of the words' side over the base gives that contrast.
    let lo = 0;
    let hi = 1;
    for (let i = 0; i < 16; i++) {
      const k = (lo + hi) / 2;
      if (contrast(mix(base, pole, k), base) >= step) hi = k;
      else lo = k;
    }
    veils[`--c-${name}`] = `rgb(${pole.join(' ')} / ${hi.toFixed(3)})`;
  }
  solid['--border'] = solid['--c-hl-med'];
  veils['--border'] = veils['--c-hl-med'];
  // The shade behind a dialog is black in every theme, which is right behind solid windows.
  // With dark words the window over it is see-through and light, and a black shade showing
  // through it would leave dark words on a dark window: there the shade is the base's color.
  if (!light) {
    const shade = base.map(Math.round).join(' ');
    solid['--scrim'] = `rgb(${shade} / var(--scrim-strength))`;
    solid['--scrim-light'] = `rgb(${shade} / 0.27)`;
  }
  solid['--panel-dim'] = `rgb(${base.map(Math.round).join(' ')} / ${dim.toFixed(3)})`;
  const from = kind === 'theme' ? theme : harmony(kind, stops, theme);
  const picked: Record<string, RGB> = { love: theme.love, ...Object.fromEntries(FOUR.map((name) => [name, from[name]])) };
  const accents: Record<string, string> = {};
  for (const [name, color] of Object.entries(picked)) {
    const need = Math.min(ratio(name), CAP.accent);
    // Love under a harmony is left exactly as the theme has it.
    const kept = (name === 'love' && kind !== 'theme') || contrast(color, base) >= need;
    accents[name] = solid[`--c-${name}`] = css(kept ? color : moved(color, base, need, pole));
  }
  return { solid, veils, light, accents, lowest: contrast(text, mix(worst, base, dim)) };
}

const mine = new WeakMap<HTMLElement, string[]>();

/** Takes back what `adapt` set on one element. */
export function clear(el: HTMLElement) {
  for (const name of mine.get(el) ?? []) el.style.removeProperty(name);
  mine.delete(el);
}

function put(el: HTMLElement, set: Record<string, string>) {
  clear(el);
  for (const [name, value] of Object.entries(set)) el.style.setProperty(name, value);
  mine.set(el, Object.keys(set));
}

/**
 * One set of colors for the whole page, from the gradient behind its panels. `host`
 * holds everything (panels, menus, windows) and gets the set in solid colors, and the
 * steps again as veils under `--v-…` names, which the page's styles hand to the see-through
 * pieces (so a piece that has just appeared has them at once, with nothing set on it).
 * There the steps are veils, so a chosen row or every other message is a little lighter
 * or darker than whatever shows through at that spot, and never a solid block on it.
 */
export function adapt(host: HTMLElement, panels: HTMLElement[], settings: Settings): Report | null {
  const began = performance.now();
  const height = window.innerHeight;
  const grounds = panels
    .map((el) => {
      const r = el.getBoundingClientRect();
      return under(settings.stops, r.top / height, r.bottom / height, r.width * r.height);
    })
    .filter((g): g is Ground => !!g);
  if (!grounds.length) return null;
  const set = colors(together(grounds), settings);
  // Said again where the set is, or they would stay made from the theme's colors at the page's root.
  const veils = Object.fromEntries(Object.entries(set.veils).map(([name, value]) => [name.replace(/^--(c-)?/, '--v-'), value]));
  const made = { ...settings.made };
  // A shadow stays dark whatever the shade is: it keeps the theme's own.
  if (set.solid['--scrim'] && made['--scrim'] && made['--shadow']) made['--shadow'] = made['--shadow'].replace('var(--scrim)', made['--scrim']);
  put(host, { ...made, ...set.solid, ...veils });
  return { light: set.light, lowest: set.lowest, accents: set.accents, ms: performance.now() - began };
}
