// A widget painted as a picture (Canvas 2D), for the Studio: the same layout, state and
// theme as the chat's widget, laid out by the same rules (rows, columns and stacks with
// gaps, padding, growth and alignment in the theme's steps). Nothing here can be pressed.
// The waveform and custom drawings are painted by this file in the chat's widget too.
import {
  BUTTON_STEPS,
  GLYPH_PX,
  PICTURE_STEPS,
  bound,
  children,
  clock,
  fill,
  holds,
  mode,
  timelineParts,
  truthy,
  type Element,
  type Scope,
  type Size,
  type Tone,
  type WidgetBundle,
} from './layout';

/** The theme's values a painting needs, read from the page's CSS. */
export interface Theme {
  color: Record<string, string>;
  step: number;
  gap: number;
  fsSmall: number;
  fsLarge: number;
  font: string;
  rSmall: number;
  rMiddle: number;
  borderW: number;
}

/**
 * Read where the painting is shown: `from` is the canvas in the page, which has the colors
 * of the box it is in. With none (a picture for the Studio), the app's own box, which has
 * the colors a pattern behind the app sets (Settings, System, Theme), or the theme's.
 */
export function theme(from?: HTMLElement): Theme {
  const cs = getComputedStyle(from ?? document.getElementById('app') ?? document.documentElement);
  const px = (name: string, fallback: number) => parseFloat(cs.getPropertyValue(name)) || fallback;
  const color: Record<string, string> = {};
  for (const c of ['base', 'surface', 'overlay', 'muted', 'subtle', 'text', 'love', 'gold', 'rose', 'foam', 'iris', 'hl-low', 'hl-med', 'hl-high']) {
    color[c] = cs.getPropertyValue(`--c-${c}`).trim() || '#888';
  }
  color.border = cs.getPropertyValue('--border').trim() || color['hl-med'];
  return {
    color,
    step: px('--step', 9),
    gap: px('--btn-gap', 6),
    fsSmall: px('--fs-sm', 14),
    fsLarge: px('--fs-lg', 20),
    font: cs.getPropertyValue('--font').trim() || 'sans-serif',
    rSmall: px('--r-sm', 6),
    rMiddle: px('--r-md', 15),
    borderW: px('--border-w', 1),
  };
}

const tone = (t: Theme, x: Tone | undefined) => t.color[x ?? 'text'];
const space = (t: Theme, n: number | undefined) => [0, t.gap, t.step, 2 * t.step][n ?? 0] ?? 0;
const fontSize = (t: Theme, s: Size | undefined) => (s === 'small' ? t.fsSmall - 2 : s === 'large' ? t.fsLarge : t.fsSmall);

/** A waveform along a timeline: bars, the part played in `played`, the rest in `rest`. */
export function paintWave(g: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, peaks: number[], fraction: number, played: string, rest: string) {
  if (!peaks.length || w <= 0) return;
  const bar = 2;
  const space = 1;
  const n = Math.max(1, Math.floor(w / (bar + space)));
  for (let i = 0; i < n; i++) {
    const from = Math.floor((i / n) * peaks.length);
    const to = Math.max(from + 1, Math.floor(((i + 1) / n) * peaks.length));
    let peak = 0;
    for (let j = from; j < to; j++) peak = Math.max(peak, peaks[j] ?? 0);
    const bh = Math.max(1, (peak / 255) * h);
    g.fillStyle = (i + 0.5) / n <= fraction ? played : rest;
    g.fillRect(x + i * (bar + space), y + (h - bh) / 2, bar, bh);
  }
}

/** One item of a custom element's draw list, as a plugin's module makes it. Colors are the theme's names. */
type DrawItem =
  | { rect: [number, number, number, number]; tone?: Tone; round?: number }
  | { line: [number, number, number, number]; tone?: Tone; width?: number }
  | { path: string; tone?: Tone; stroke?: boolean; width?: number }
  | { text: string; at: [number, number]; tone?: Tone; size?: Size; weight?: 'normal' | 'bold'; align?: 'left' | 'center' | 'right' };

/** Paints a custom element's draw list in a `w` × `h` box at x, y. Anything else in the list is skipped. */
export function paintDrawList(g: CanvasRenderingContext2D, t: Theme, x: number, y: number, w: number, h: number, list: unknown[]) {
  g.save();
  g.beginPath();
  g.rect(x, y, w, h);
  g.clip();
  g.translate(x, y);
  for (const raw of list.slice(0, 2000)) {
    if (!raw || typeof raw !== 'object') continue;
    const d = raw as DrawItem;
    const c = tone(t, (d as { tone?: Tone }).tone);
    if ('rect' in d && Array.isArray(d.rect)) {
      g.fillStyle = c;
      g.beginPath();
      g.roundRect(d.rect[0], d.rect[1], d.rect[2], d.rect[3], d.round ?? 0);
      g.fill();
    } else if ('line' in d && Array.isArray(d.line)) {
      g.strokeStyle = c;
      g.lineWidth = d.width ?? 1;
      g.beginPath();
      g.moveTo(d.line[0], d.line[1]);
      g.lineTo(d.line[2], d.line[3]);
      g.stroke();
    } else if ('path' in d && typeof d.path === 'string') {
      try {
        const p = new Path2D(d.path);
        if (d.stroke) {
          g.strokeStyle = c;
          g.lineWidth = d.width ?? 1;
          g.stroke(p);
        } else {
          g.fillStyle = c;
          g.fill(p);
        }
      } catch {
        // Not a path.
      }
    } else if ('text' in d && typeof d.text === 'string' && Array.isArray(d.at)) {
      g.fillStyle = c;
      g.font = `${d.weight === 'bold' ? 600 : 400} ${fontSize(t, d.size)}px ${t.font}`;
      g.textAlign = d.align ?? 'left';
      g.textBaseline = 'middle';
      g.fillText(d.text.slice(0, 200), d.at[0], d.at[1]);
    }
  }
  g.restore();
}

/** Pictures and glyphs, loaded once; a load that finishes asks for another painting. */
const images = new Map<string, HTMLImageElement>();
function image(src: string, loaded: () => void): HTMLImageElement | null {
  let img = images.get(src);
  if (!img) {
    img = new Image();
    img.onload = loaded;
    img.src = src;
    images.set(src, img);
  }
  return img.complete && img.naturalWidth ? img : null;
}

function glyphImage(svg: string, color: string, loaded: () => void): HTMLImageElement | null {
  return image(`data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg.replaceAll('currentColor', color))}`, loaded);
}

/** What painting needs besides the layout: where pictures come from, and custom drawings. */
export interface Sources {
  bundle: WidgetBundle;
  resources: Record<string, string>;
  /** A timeline's position as shown now (it moves on between updates). */
  now: number;
  /** When each timeline's `at` was last told, by element id. */
  told: Map<string, { at: number; since: number }>;
  draw: (name: string, w: number, h: number) => unknown[];
  loaded: () => void;
}

type Size2 = { w: number; h: number };

class Painter {
  private kids: Map<string, Element[]>;
  private byId: Map<string, Element>;
  constructor(
    private g: CanvasRenderingContext2D,
    private t: Theme,
    private src: Sources,
    bundle: WidgetBundle,
  ) {
    this.kids = children(bundle.layout);
    this.byId = new Map(bundle.layout.element.map((e) => [e.id, e]));
  }

  private shown(el: Element, scope: Scope): Element[] {
    return (this.kids.get(el.id) ?? []).filter((k) => holds(scope, k.when));
  }

  private font(size: Size | undefined, bold = false) {
    return `${bold ? 600 : 400} ${fontSize(this.t, size)}px ${this.t.font}`;
  }

  /** Text cut into at most `lines` lines that fit `w`. */
  private wrap(text: string, w: number, lines: number): string[] {
    const g = this.g;
    const out: string[] = [];
    let line = '';
    for (const word of text.split(/\s+/).filter(Boolean)) {
      const next = line ? `${line} ${word}` : word;
      if (g.measureText(next).width <= w || !line) line = next;
      else {
        out.push(line);
        line = word;
      }
    }
    if (line) out.push(line);
    if (out.length > lines) {
      out.length = lines;
      out[lines - 1] += '…';
    }
    return out.map((l) => {
      if (g.measureText(l).width <= w) return l;
      let cut = l;
      while (cut.length > 1 && g.measureText(`${cut}…`).width > w) cut = cut.slice(0, -1);
      return `${cut}…`;
    });
  }

  private isTall(el: Element) {
    return el.kind === 'picture' && !!el.tall;
  }

  private tallSide(el: Element, rest: number) {
    return Math.max(rest, this.pictureSide(el));
  }

  private tallWidth(el: Element, side: number) {
    return el.shape === 'wide' ? Math.round((side * 16) / 9) : side;
  }

  private pictureSide(el: Element) {
    return PICTURE_STEPS[el.size ?? 'normal'] * this.t.step;
  }

  size(el: Element, scope: Scope, maxW: number): Size2 {
    const t = this.t;
    const pad = space(t, el.pad) * 2;
    switch (el.kind) {
      case 'row': {
        const ks = this.shown(el, scope);
        const gaps = space(t, el.gap) * Math.max(0, ks.length - 1);
        let w = 0;
        let h = 0;
        for (const k of ks) {
          if (this.isTall(k)) continue;
          const s = this.size(k, scope, Math.max(0, maxW - pad - gaps));
          w += k.grow ? 0 : s.w;
          h = Math.max(h, s.h);
        }
        // A tall picture is a square as tall as the rest of its row (and no smaller than its size).
        const rest = h;
        for (const k of ks.filter((k) => this.isTall(k))) {
          const side = this.tallSide(k, rest);
          w += this.tallWidth(k, side);
          h = Math.max(h, side);
        }
        const grows = ks.some((k) => k.grow);
        return { w: grows ? maxW : Math.min(maxW, w + gaps + pad), h: h + pad };
      }
      case 'column':
      case 'list': {
        const ks = el.kind === 'list' ? this.rows(el, scope) : this.shown(el, scope).map((k) => ({ el: k, scope }));
        const gaps = space(t, el.gap) * Math.max(0, ks.length - 1);
        let h = 0;
        let w = 0;
        for (const k of ks) {
          const s = this.size(k.el, k.scope, maxW - pad);
          h += s.h;
          w = Math.max(w, s.w);
        }
        return { w: el.align && el.align !== 'stretch' ? Math.min(maxW, w + pad) : maxW, h: h + gaps + pad };
      }
      case 'stack': {
        let w = 0;
        let h = 0;
        for (const k of this.shown(el, scope)) {
          const s = this.size(k, scope, maxW - pad);
          w = Math.max(w, s.w);
          h = Math.max(h, s.h);
        }
        return { w: Math.min(maxW, w + pad), h: h + pad };
      }
      case 'text': {
        const fs = fontSize(t, el.size);
        this.g.font = this.font(el.size, el.weight === 'bold');
        const text = fill(scope, el.text);
        const lines = this.wrap(text, maxW, el.lines ?? 1);
        const w = Math.max(0, ...lines.map((l) => this.g.measureText(l).width));
        return { w: Math.min(maxW, Math.ceil(w)), h: Math.ceil(lines.length * fs * 1.35) };
      }
      case 'picture': {
        const side = this.pictureSide(el);
        return { w: el.shape === 'wide' ? Math.round((side * 16) / 9) : side, h: side };
      }
      case 'glyph': {
        const px = GLYPH_PX[el.size ?? 'normal'];
        return { w: px, h: px };
      }
      case 'button': {
        const px = GLYPH_PX[el.size ?? 'normal'];
        if (el.look === 'glyph' && el.glyph && !el.text) return { w: px + 8, h: px + 8 };
        const h = BUTTON_STEPS[el.size ?? 'normal'] * t.step;
        this.g.font = this.font(el.size);
        const tw = el.text ? this.g.measureText(fill(scope, el.text)).width : 0;
        return { w: Math.ceil((el.glyph ? px : 0) + (el.glyph && el.text ? 8 : 0) + tw + 28), h };
      }
      case 'timeline': {
        // One showing nothing takes no room.
        const p = timelineParts(el, scope);
        return p.track || p.elapsed || p.total ? { w: maxW, h: 3 * t.step } : { w: 0, h: 0 };
      }
      case 'draw':
        return { w: maxW, h: (el.height ?? 1) * t.step };
      default:
        return { w: 0, h: 0 };
    }
  }

  private rows(list: Element, scope: Scope): { el: Element; scope: Scope }[] {
    const row = (this.kids.get(list.id) ?? [])[0];
    const items = bound(scope, list.items);
    if (!row || !Array.isArray(items)) return [];
    return items.slice(0, 50).map((item) => ({ el: row, scope: { ...scope, item } }));
  }

  paint(el: Element, scope: Scope, x: number, y: number, w: number, h: number) {
    const g = this.g;
    const t = this.t;
    const pad = space(t, el.pad);
    const radius = el.round === 'full' ? Math.min(w, h) / 2 : el.round === 'middle' ? t.rMiddle : el.round === 'small' ? t.rSmall : 0;
    if (el.border && el.kind !== 'button') {
      g.strokeStyle = t.color.border;
      g.lineWidth = t.borderW;
      g.beginPath();
      g.roundRect(x + 0.5, y + 0.5, w - 1, h - 1, el.kind === 'picture' ? radius : t.rSmall);
      g.stroke();
    }
    switch (el.kind) {
      case 'row': {
        const ks = this.shown(el, scope);
        const gap = space(t, el.gap);
        const inner = w - 2 * pad;
        const innerH = h - 2 * pad;
        // A tall picture: a square as tall as the rest of the row.
        const rest = Math.max(0, ...ks.filter((k) => !this.isTall(k)).map((k) => this.size(k, scope, inner).h));
        const sizes = ks.map((k) => (this.isTall(k) ? { w: this.tallWidth(k, this.tallSide(k, rest)), h: this.tallSide(k, rest) } : this.size(k, scope, inner)));
        const fixed = ks.reduce((n, k, i) => n + (k.grow ? 0 : sizes[i].w), 0) + gap * Math.max(0, ks.length - 1);
        const weight = ks.reduce((n, k) => n + (k.grow ?? 0), 0);
        const left = Math.max(0, inner - fixed);
        const widths = ks.map((k, i) => (k.grow ? (left * k.grow) / weight : sizes[i].w));
        const used = widths.reduce((a, b) => a + b, 0) + gap * Math.max(0, ks.length - 1);
        let cx = x + pad + (weight ? 0 : el.justify === 'end' ? inner - used : el.justify === 'center' ? (inner - used) / 2 : 0);
        const between = !weight && el.justify === 'between' && ks.length > 1 ? (inner - used) / (ks.length - 1) : 0;
        ks.forEach((k, i) => {
          const kh = el.align === 'stretch' ? innerH : this.isTall(k) ? sizes[i].h : this.size(k, scope, widths[i]).h;
          const cy = y + pad + (el.align === 'end' ? innerH - kh : el.align === 'center' || !el.align ? (innerH - kh) / 2 : 0);
          this.paint(k, scope, cx, cy, widths[i], kh);
          cx += widths[i] + gap + between;
        });
        break;
      }
      case 'column':
      case 'list': {
        const ks = el.kind === 'list' ? this.rows(el, scope) : this.shown(el, scope).map((k) => ({ el: k, scope }));
        const gap = space(t, el.gap);
        const inner = w - 2 * pad;
        let cy = y + pad;
        for (const k of ks) {
          const s = this.size(k.el, k.scope, inner);
          const kw = !el.align || el.align === 'stretch' ? inner : s.w;
          const cx = x + pad + (el.align === 'end' ? inner - kw : el.align === 'center' ? (inner - kw) / 2 : 0);
          this.paint(k.el, k.scope, cx, cy, kw, s.h);
          cy += s.h + gap;
        }
        break;
      }
      case 'stack':
        for (const k of this.shown(el, scope)) this.paint(k, scope, x + pad, y + pad, w - 2 * pad, h - 2 * pad);
        break;
      case 'text': {
        const fs = fontSize(t, el.size);
        g.font = this.font(el.size, el.weight === 'bold');
        g.fillStyle = tone(t, el.tone);
        g.textAlign = 'left';
        g.textBaseline = 'middle';
        this.wrap(fill(scope, el.text), w, el.lines ?? 1).forEach((l, i) => g.fillText(l, x, y + fs * 1.35 * (i + 0.5)));
        break;
      }
      case 'picture': {
        const v = el.source?.startsWith('{') ? bound(scope, el.source) : el.source;
        const url = typeof v === 'string' ? (this.src.resources[v] ?? this.src.bundle.pictures[v]) : undefined;
        g.save();
        g.beginPath();
        g.roundRect(x, y, w, h, radius);
        g.clip();
        const img = url ? image(url, this.src.loaded) : null;
        if (img) {
          // Covers its box, cut to fit.
          const s = Math.max(w / img.naturalWidth, h / img.naturalHeight);
          const iw = img.naturalWidth * s;
          const ih = img.naturalHeight * s;
          g.drawImage(img, x + (w - iw) / 2, y + (h - ih) / 2, iw, ih);
        } else {
          g.fillStyle = t.color.overlay;
          g.fillRect(x, y, w, h);
        }
        g.restore();
        break;
      }
      case 'glyph': {
        const svg = el.glyph ? this.src.bundle.glyphs[el.glyph] : undefined;
        const img = svg ? glyphImage(svg, tone(t, el.tone), this.src.loaded) : null;
        if (img) g.drawImage(img, x, y, w, h);
        break;
      }
      case 'button': {
        const enabled = holds(scope, el.enabled);
        g.globalAlpha = enabled ? 1 : 0.5;
        const asGlyph = el.look === 'glyph';
        if (!asGlyph) {
          g.fillStyle = t.color.overlay;
          g.beginPath();
          g.roundRect(x, y, w, h, t.rSmall);
          g.fill();
        }
        if (el.border) {
          g.strokeStyle = t.color.border;
          g.lineWidth = t.borderW;
          g.beginPath();
          g.roundRect(x + 0.5, y + 0.5, w - 1, h - 1, t.rSmall);
          g.stroke();
        }
        const px = GLYPH_PX[el.size ?? 'normal'];
        const color = tone(t, el.tone);
        g.font = this.font(el.size);
        const text = el.text ? fill(scope, el.text) : '';
        const tw = text ? g.measureText(text).width : 0;
        let cx = x + (w - ((el.glyph ? px : 0) + (el.glyph && text ? 8 : 0) + tw)) / 2;
        const svg = el.glyph ? this.src.bundle.glyphs[el.glyph] : undefined;
        if (svg) {
          const img = glyphImage(svg, color, this.src.loaded);
          if (img) g.drawImage(img, cx, y + (h - px) / 2, px, px);
          cx += px + (text ? 8 : 0);
        }
        if (text) {
          g.fillStyle = color;
          g.textAlign = 'left';
          g.textBaseline = 'middle';
          g.fillText(text, cx, y + h / 2);
        }
        g.globalAlpha = 1;
        break;
      }
      case 'timeline': {
        const length = Number(bound(scope, el.length)) || 0;
        let at = Number(bound(scope, el.at)) || 0;
        const told = this.src.told.get(el.id);
        if (told && truthy(bound(scope, el.moving))) at = told.at + (this.src.now - told.since);
        at = Math.min(Math.max(0, at), length || at);
        const fraction = length ? at / length : 0;
        const p = timelineParts(el, scope);
        g.font = this.font('small');
        g.fillStyle = t.color.subtle;
        g.textBaseline = 'middle';
        const lw = g.measureText('00:00').width;
        if (!p.track) {
          // No track: the times, side by side.
          g.textAlign = 'left';
          g.fillText([p.elapsed ? clock(at) : '', p.total ? clock(length) : ''].filter(Boolean).join(' / '), x, y + h / 2);
          break;
        }
        g.textAlign = 'left';
        if (p.elapsed) g.fillText(clock(at), x, y + h / 2);
        g.textAlign = 'right';
        if (p.total) g.fillText(clock(length), x + w, y + h / 2);
        const tx = x + (p.elapsed ? lw + t.gap : 0);
        const tw = Math.max(0, w - (p.elapsed ? lw + t.gap : 0) - (p.total ? lw + t.gap : 0));
        const wave = bound(scope, el.wave);
        if (Array.isArray(wave) && wave.length) {
          paintWave(g, tx, y + 2, tw, h - 4, wave as number[], fraction, t.color.foam, t.color['hl-high']);
        } else {
          g.fillStyle = t.color['hl-med'];
          g.beginPath();
          g.roundRect(tx, y + h / 2 - 2, tw, 4, 2);
          g.fill();
          g.fillStyle = t.color.foam;
          g.beginPath();
          g.roundRect(tx, y + h / 2 - 2, tw * fraction, 4, 2);
          g.fill();
        }
        break;
      }
      case 'draw':
        paintDrawList(g, t, x, y, w, h, this.src.draw(el.name ?? '', w, h));
        break;
    }
  }

  root(scope: Scope): Element | undefined {
    return this.byId.get(mode(this.src.bundle.layout, scope));
  }
}

/** How a widget's own frame is painted: how much of its background shows (0 to 1), and its border. */
export interface Look {
  background: number;
  border: boolean;
}

/**
 * Paints the widget into `canvas` at `width` CSS pixels wide (times `scale`), as tall as
 * its content, on the theme's surface with its middle radius. The canvas is sized to fit.
 */
export function paintWidget(canvas: HTMLCanvasElement | OffscreenCanvas, width: number, scale: number, scope: Scope, src: Sources, look: Look = { background: 1, border: true }): boolean {
  const t = theme();
  const g = canvas.getContext('2d') as CanvasRenderingContext2D | null;
  if (!g) return false;
  const p = new Painter(g, t, src, src.bundle);
  const root = p.root(scope);
  if (!root) return false;
  const inset = t.step - t.borderW;
  const content = p.size(root, scope, width - 2 * inset);
  const height = Math.ceil(content.h + 2 * inset);
  canvas.width = Math.round(width * scale);
  canvas.height = Math.round(height * scale);
  g.setTransform(scale, 0, 0, scale, 0, 0);
  g.clearRect(0, 0, width, height);
  if (look.background > 0) {
    g.globalAlpha = Math.min(1, look.background);
    g.fillStyle = t.color.surface;
    g.beginPath();
    g.roundRect(0, 0, width, height, t.rMiddle);
    g.fill();
    g.globalAlpha = 1;
  }
  if (look.border) {
    g.strokeStyle = t.color.border;
    g.lineWidth = t.borderW;
    g.beginPath();
    g.roundRect(0.5, 0.5, width - 1, height - 1, t.rMiddle);
    g.stroke();
  }
  p.paint(root, scope, inset, inset, width - 2 * inset, content.h);
  return true;
}
