// The patterns the app can draw behind its page, and the gradients they are drawn in
// (Settings, System, Theme). Every pattern is a five-color gradient from top to bottom
// with one print effect laid over it, the effect's marks changing size or kind along the
// gradient. All are drawn on a 2D canvas: once when still, and again only when the size or
// a setting changes. Where each came from and how close it is: PATTERNS.md.

import { at, auto, bayer, cells, dark, glyphs, grain, ground, hatch, hex, inkFill, light, lines, marks, rnd, sheet, smooth, soft } from './patternKit.js';
import type { DrawOptions } from './patternKit.js';

export { at, hex, mix } from './patternKit.js';
export type { DrawOptions, RGB } from './patternKit.js';

export interface Pattern {
  id: string;
  name: string;
  /** It has a moving form. */
  moves: boolean;
  draw: (ctx: CanvasRenderingContext2D, o: DrawOptions) => void;
}

/** The pixel pattern's own canvas, drawn one pixel a cell. */
let scratch: HTMLCanvasElement | undefined;

const TAU = Math.PI * 2;
const MONO = "Consolas, 'Cascadia Mono', monospace";
const DIGITS = '1742356980';
const ASCII = '.:-=+*#%@';
const BANDS = [0.06, 0.18, 0.34, 0.56, 0.65, 0.71, 0.78, 0.84, 0.9];

// ---- the patterns ----

export const patterns: Pattern[] = [
  {
    id: 'hatching',
    name: 'Hatching',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const p = 11 * o.scale;
      ctx.fillStyle = inkFill(ctx, o, auto(0.3));
      hatch(ctx, o, p, -Math.PI / 4, (t) => p * (0.1 + 0.22 * Math.sin(Math.PI * t)));
    },
  },
  {
    id: 'flow-lines',
    name: 'Flow lines',
    moves: true,
    draw(ctx, o) {
      ground(ctx, o);
      const s = o.scale;
      const T = o.time * 0.35;
      ctx.strokeStyle = inkFill(ctx, o, light((t) => 0.2 + 0.55 * t));
      lines(
        ctx,
        o,
        12 * s,
        (i, x) =>
          3 * s * (Math.sin(x * 0.011 / s + i * 0.5 + T) + 0.6 * Math.sin(x * 0.023 / s - i * 0.31 + 1.3 * T) + 0.3 * Math.sin(x * 0.047 / s + i * 1.7)),
        (t) => s * (0.7 + 2.4 * t),
      );
    },
  },
  {
    id: 'film-grain',
    name: 'Film grain',
    moves: true,
    draw(ctx, o) {
      ground(ctx, o);
      const tile = grain();
      const s = Math.max(0.5, o.scale);
      const f = Math.floor(o.time * 12);
      ctx.save();
      ctx.scale(s, s);
      ctx.translate(-rnd(f, 1) * 256, -rnd(f, 2) * 256);
      ctx.fillStyle = ctx.createPattern(tile, 'repeat')!;
      ctx.fillRect(0, 0, o.w / s + 256, o.h / s + 256);
      ctx.restore();
    },
  },
  {
    id: 'digits',
    name: 'Digits',
    moves: true,
    draw(ctx, o) {
      ground(ctx, o);
      const cell = 16 * o.scale;
      glyphs(ctx, o, cell, cell, (px) => `${px}px ${MONO}`, cell * 0.82, DIGITS, (c, r, t) => {
        const turn = Math.floor(o.time * 0.8 + rnd(c, r, 7));
        return Math.max(0, Math.min(9, Math.round(t * 9 + (rnd(c, r, turn) - 0.5) * 3.2)));
      }, light(0.3));
    },
  },
  {
    id: 'ring-halftone',
    name: 'Ring halftone',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const cell = 13 * o.scale;
      const R = cell * 0.4;
      ctx.fillStyle = inkFill(ctx, o, light(0.34));
      marks(
        ctx,
        o,
        cell,
        cell,
        false,
        (x, y, t) => {
          ctx.moveTo(x + R, y);
          ctx.arc(x, y, R, 0, TAU);
          const r = R * (0.75 - 0.6 * t);
          ctx.moveTo(x + r, y);
          ctx.arc(x, y, r, 0, TAU);
        },
        'evenodd',
      );
    },
  },
  {
    id: 'engraving',
    name: 'Engraving',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const p = 9 * o.scale;
      ctx.fillStyle = inkFill(ctx, o, (_c, t, stops) => at(stops, Math.min(1, t + 0.45)));
      hatch(ctx, o, p, -0.36, (t) => p * (0.06 + 0.34 * smooth(0, 0.8, t)));
      hatch(ctx, o, p, 0.36, (t) => p * 0.4 * smooth(0.3, 0.7, t));
      hatch(ctx, o, p, Math.PI / 2, (t) => p * 0.36 * smooth(0.6, 0.95, t));
    },
  },
  {
    id: 'triangle-dots',
    name: 'Triangle dots',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const c = 18 * o.scale;
      ctx.fillStyle = inkFill(ctx, o, auto(0.24));
      marks(ctx, o, c, c * 0.866, true, (x, y, t) => {
        const a = c * (0.62 - 0.45 * t);
        const hh = a * 0.866;
        ctx.moveTo(x, y - hh * 0.62);
        ctx.lineTo(x + a / 2, y + hh * 0.38);
        ctx.lineTo(x - a / 2, y + hh * 0.38);
        ctx.closePath();
      });
    },
  },
  {
    id: 'led-matrix',
    name: 'LED matrix',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const cell = 13 * o.scale;
      const r = cell * 0.36;
      ctx.fillStyle = inkFill(ctx, o, light(0.3));
      marks(ctx, o, cell, cell, false, (x, y) => {
        ctx.moveTo(x + r, y);
        ctx.arc(x, y, r, 0, TAU);
      });
    },
  },
  {
    id: 'hex-dots',
    name: 'Hex dots',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const p = 13 * o.scale;
      ctx.fillStyle = inkFill(ctx, o, light(0.28));
      marks(ctx, o, p, p * 0.866, true, (x, y, t) => {
        const r = p * (0.14 + 0.34 * smooth(0, 0.55, t));
        ctx.moveTo(x + r, y);
        ctx.arc(x, y, r, 0, TAU);
      });
    },
  },
  {
    id: 'fluted-glass',
    name: 'Fluted glass',
    moves: true,
    draw(ctx, o) {
      const g = ground(ctx, o);
      const rib = 14 * o.scale;
      const shade = ctx.createLinearGradient(0, 0, rib, 0);
      shade.addColorStop(0, 'rgba(0,0,0,0.30)');
      shade.addColorStop(0.2, 'rgba(0,0,0,0.10)');
      shade.addColorStop(0.6, 'rgba(255,255,255,0)');
      shade.addColorStop(0.9, 'rgba(255,255,255,0.10)');
      shade.addColorStop(1, 'rgba(255,255,255,0.26)');
      const T = o.time;
      for (let i = 0; i * rib < o.w; i++) {
        const off = o.h * (0.05 * Math.sin(i * 1.7 + T * 1.1) + 0.03 * Math.sin(i * 0.37 - T * 0.7));
        ctx.save();
        ctx.beginPath();
        ctx.rect(i * rib, 0, rib + 0.5, o.h);
        ctx.clip();
        ctx.translate(i * rib, off);
        ctx.fillStyle = g;
        ctx.fillRect(0, -off, rib + 0.5, o.h);
        ctx.translate(0, -off);
        ctx.fillStyle = shade;
        ctx.fillRect(0, 0, rib + 0.5, o.h);
        ctx.restore();
      }
    },
  },
  {
    id: 'wave-lines',
    name: 'Wave lines',
    moves: true,
    draw(ctx, o) {
      ground(ctx, o);
      const s = o.scale;
      const T = o.time * 0.6;
      const k = TAU / (150 * s);
      ctx.strokeStyle = inkFill(ctx, o, light((t) => 0.55 - 0.3 * t));
      lines(
        ctx,
        o,
        14 * s,
        (i, x, t) =>
          s * (5 - 3.6 * t) * (Math.sin(x * k + i * 0.9 + Math.sin(i * 0.7) * 1.5 + T) + 0.35 * Math.sin(x * k * 2.2 + i * 2.1 - T * 0.7)),
        () => 1.6 * s,
      );
    },
  },
  {
    id: 'contour-bands',
    name: 'Contour bands',
    moves: true,
    draw(ctx, o) {
      ground(ctx, o);
      const A = o.h * 0.014 * o.scale;
      const T = o.time;
      const curve = (i: number, x: number) =>
        BANDS[i] * o.h +
        A * (Math.sin((x / o.w) * TAU * (0.9 + (i % 3) * 0.35) + i * 2.4 + T * 0.2) + 0.5 * Math.sin((x / o.w) * TAU * 2.3 + i * 1.3 - T * 0.13));
      const trace = (i: number, back: boolean) => {
        for (let k = 0; k <= 64; k++) {
          const x = ((back ? 64 - k : k) / 64) * o.w;
          const y = i < BANDS.length ? curve(i, x) : o.h;
          if (k === 0 && !back) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
      };
      for (let i = 0; i < BANDS.length; i++) {
        const top = BANDS[i] * o.h;
        const bottom = (BANDS[i + 1] ?? 1) * o.h;
        const g = ctx.createLinearGradient(0, top - A, 0, bottom + A);
        g.addColorStop(0, 'rgba(0,0,0,0.10)');
        g.addColorStop(1, 'rgba(0,0,0,0)');
        ctx.beginPath();
        trace(i, false);
        trace(i + 1, true);
        ctx.closePath();
        ctx.fillStyle = g;
        ctx.fill();
        ctx.beginPath();
        trace(i, false);
        ctx.strokeStyle = 'rgba(255,255,255,0.5)';
        ctx.lineWidth = 1.2;
        ctx.stroke();
      }
    },
  },
  {
    id: 'ascii',
    name: 'ASCII',
    moves: true,
    draw(ctx, o) {
      ground(ctx, o);
      const s = o.scale;
      glyphs(ctx, o, 10 * s, 13 * s, (px) => `bold ${px}px ${MONO}`, 12 * s, ASCII, (c, r, t) => {
        const turn = Math.floor(o.time * 0.8 + rnd(c, r, 7));
        return Math.max(0, Math.min(8, Math.round((1 - t) * 8 + (rnd(c, r, turn) - 0.5) * 2.4)));
      }, light((t) => 0.75 - 0.45 * t));
    },
  },
  {
    id: 'braille',
    name: 'Braille',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const p = 7 * o.scale;
      const r = p * 0.22;
      ctx.fillStyle = inkFill(ctx, o, light(0.45));
      marks(ctx, o, p * 2.9, p * 4.7, false, (x, y, t, col, row) => {
        const chance = 0.1 + 0.8 * smooth(0, 0.8, t);
        for (let k = 0; k < 8; k++) {
          if (rnd(col * 8 + k, row, 5) > chance) continue;
          const cx = x + (k % 2) * p;
          const cy = y + (k >> 1) * p;
          ctx.moveTo(cx + r, cy);
          ctx.arc(cx, cy, r, 0, TAU);
        }
      });
    },
  },
  {
    id: 'mezzotint',
    name: 'Mezzotint',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      cells(
        ctx,
        o,
        4 * o.scale,
        (x, y, t) => 0.6 * soft(x / 2.2, y / 2.2, 1) + 0.4 * rnd(x, y, 2) > 0.74 - 0.3 * t,
        light(0.4),
      );
    },
  },
  {
    id: 'diamond-dots',
    name: 'Diamond dots',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const cell = 13 * o.scale;
      ctx.fillStyle = inkFill(ctx, o, light(0.3));
      marks(ctx, o, cell, cell, false, (x, y, t) => {
        const d = cell * (0.1 + 0.42 * t);
        ctx.moveTo(x, y - d);
        ctx.lineTo(x + d, y);
        ctx.lineTo(x, y + d);
        ctx.lineTo(x - d, y);
        ctx.closePath();
      });
    },
  },
  {
    id: 'bayer-dither',
    name: 'Bayer dither',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      cells(ctx, o, 5 * o.scale, (x, y, t) => (bayer[y & 7][x & 7] + 0.5) / 64 < 0.5 * Math.abs(Math.cos(Math.PI * 1.25 * t)), light(0.3));
    },
  },
  {
    id: 'pixel-dither',
    name: 'Pixel dither',
    moves: false,
    draw(ctx, o) {
      const cell = 10 * o.scale;
      const W = Math.ceil(o.w / cell);
      const H = Math.ceil(o.h / cell);
      scratch ??= sheet();
      scratch.width = W;
      scratch.height = H;
      const s = scratch.getContext('2d')!;
      const img = s.createImageData(W, H);
      for (let y = 0; y < H; y++) {
        const t = (y + 0.5) / H;
        for (let x = 0; x < W; x++) {
          const c = at(o.stops, t + (rnd(x, y, 1) - 0.5) * 0.1);
          const i = (y * W + x) * 4;
          for (let ch = 0; ch < 3; ch++) img.data[i + ch] = c[ch] + (rnd(x, y, 10 + ch) - 0.5) * 70;
          img.data[i + 3] = 255;
        }
      }
      s.putImageData(img, 0, 0);
      ctx.imageSmoothingEnabled = false;
      ctx.drawImage(scratch, 0, 0, W * cell, H * cell);
      ctx.imageSmoothingEnabled = true;
      ctx.fillStyle = 'rgba(0,0,0,0.3)';
      const lw = Math.max(1, o.scale);
      for (let x = 0; x < W; x++) ctx.fillRect(x * cell, 0, lw, o.h);
      for (let y = 0; y < H; y++) ctx.fillRect(0, y * cell, o.w, lw);
    },
  },
  {
    id: 'halftone',
    name: 'Halftone',
    moves: false,
    draw(ctx, o) {
      ground(ctx, o);
      const a = (14 * o.scale) / Math.SQRT2;
      ctx.fillStyle = inkFill(ctx, o, dark(0.5));
      marks(ctx, o, a * 2, a, true, (x, y, t) => {
        const r = a * (0.72 - 0.6 * t);
        ctx.moveTo(x + r, y);
        ctx.arc(x, y, r, 0, TAU);
      });
    },
  },
];

// ---- the gradients ----

export interface Gradient {
  id: string;
  name: string;
  /** Five colors, top to bottom. */
  colors: string[];
}

/** Any of them can go with any pattern. */
export const gradients: Gradient[] = [
  { id: 'indigo-hour', name: 'Indigo hour', colors: ['#23284F', '#403D6E', '#826897', '#DBA29E', '#F4C99E'] },
  { id: 'cedar-smoke', name: 'Cedar smoke', colors: ['#1E1A17', '#3A312A', '#685B50', '#A09487', '#CFC6BA'] },
  { id: 'moon-haze', name: 'Moon haze', colors: ['#3A404E', '#A19D98', '#E2D8C7', '#747883', '#232836'] },
  { id: 'kyoto-dusk', name: 'Kyoto dusk', colors: ['#0A1633', '#1E3D6E', '#8294A8', '#EBAE7E', '#E66C27'] },
  { id: 'harbor-dawn', name: 'Harbor dawn', colors: ['#0F1A30', '#263953', '#62687C', '#B28887', '#D9AB9E'] },
  { id: 'moss-light', name: 'Moss light', colors: ['#DFE3D3', '#A6B79C', '#5D765D', '#223225', '#090D0A'] },
  { id: 'yuzu-grove', name: 'Yuzu grove', colors: ['#F3EFD2', '#E9DEA1', '#CFC770', '#99A454', '#5B6E3B'] },
  { id: 'aurora-field', name: 'Aurora field', colors: ['#8AAEDB', '#9BC79F', '#487F48', '#0F271A', '#050807'] },
  { id: 'sage-horizon', name: 'Sage horizon', colors: ['#0E1A31', '#2B4872', '#7C9FC4', '#9DBB87', '#6F9658'] },
  { id: 'kelp-forest', name: 'Kelp forest', colors: ['#08130F', '#15332F', '#51664D', '#A5A36E', '#E3D7A4'] },
  { id: 'low-tide', name: 'Low tide', colors: ['#C8D5C7', '#86B1AC', '#3E767E', '#173C4A', '#0A1A24'] },
  { id: 'fuji-morning', name: 'Fuji morning', colors: ['#F4EAE2', '#ECC8B8', '#C0B7BE', '#7989A7', '#3E5079'] },
  { id: 'snow-country', name: 'Snow country', colors: ['#D6DADF', '#C7CDD4', '#9BA2AC', '#59606B', '#252A32'] },
  { id: 'lantern-dusk', name: 'Lantern dusk', colors: ['#28344F', '#65637A', '#C1AC9A', '#BDA6A3', '#8E939E'] },
  { id: 'tottori-dunes', name: 'Tottori dunes', colors: ['#1A2B4A', '#476285', '#B2B4AF', '#CCA371', '#A9733F'] },
  { id: 'autumn-ridge', name: 'Autumn ridge', colors: ['#24160F', '#5D2E1C', '#A45631', '#D38D5C', '#EAC08C'] },
  { id: 'persimmon-haze', name: 'Persimmon haze', colors: ['#C4CCD3', '#D3BEB8', '#E0A68F', '#E28058', '#D45530'] },
  { id: 'plum-ember', name: 'Plum ember', colors: ['#2A0E16', '#8F302B', '#BB866C', '#8CBBC4', '#D8D3DC'] },
  { id: 'shrine-gate', name: 'Shrine gate', colors: ['#10121E', '#2D1827', '#7C2D32', '#C57B71', '#E2D3CE'] },
  { id: 'red-horizon', name: 'Red horizon', colors: ['#0C0B0C', '#7A2621', '#D7585E', '#EEB0BD', '#C2C6CD'] },
];
