// The toolkit patterns are drawn with: colors, chance, and the shared ways to lay marks
// (lines, grids of marks, characters, cells). The app's own patterns use it (lib/patterns.ts),
// and so does a pattern file of the user's, which is handed it as `kit`: its text is what
// the closed-off runner loads (patternBoxFrame.js). So it is plain JavaScript that runs in a
// page and in a worker alike, and it only grows: what a pattern file was written against
// stays as it was.
/** A canvas to draw on aside: the page's kind, or a worker's where there is no page. */
export function sheet() {
  return typeof document !== 'undefined' ? document.createElement('canvas') : new OffscreenCanvas(1, 1);
}
// ---- color ----
export function hex(s) {
  const v = parseInt(s.replace('#', ''), 16);
  return [(v >> 16) & 255, (v >> 8) & 255, v & 255];
}
export const WHITE = [255, 255, 255];
export const BLACK = [0, 0, 0];
export const clamp01 = (v) => (v < 0 ? 0 : v > 1 ? 1 : v);
export const smooth = (a, b, v) => {
  const k = clamp01((v - a) / (b - a));
  return k * k * (3 - 2 * k);
};
export const mix = (a, b, k) => [
  a[0] + (b[0] - a[0]) * k,
  a[1] + (b[1] - a[1]) * k,
  a[2] + (b[2] - a[2]) * k,
];
export const css = (c, a = 1) => `rgba(${c[0] | 0},${c[1] | 0},${c[2] | 0},${a.toFixed(3)})`;
export const lum = (c) => (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255;
/** The gradient's color at `t` (0 top, 1 bottom). */
export function at(stops, t) {
  const p = clamp01(t) * (stops.length - 1);
  const i = Math.min(stops.length - 2, Math.floor(p));
  return mix(stops[i], stops[i + 1], p - i);
}
export const light = (k) => (c, t) => mix(c, WHITE, typeof k === 'number' ? k : k(t));
export const dark = (k) => (c) => mix(c, BLACK, k);
/** Lighter on dark ground, darker on light ground, and nothing in between. */
export const auto = (k) => (c) => {
  const s = Math.max(-1, Math.min(1, (0.5 - lum(c)) * 6));
  return s > 0 ? mix(c, WHITE, k * s) : mix(c, BLACK, k * -s);
};
export function ground(ctx, o) {
  const g = ctx.createLinearGradient(0, 0, 0, o.h);
  o.stops.forEach((c, i) => g.addColorStop(i / (o.stops.length - 1), css(c)));
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, o.w, o.h);
  return g;
}
/** One fill for every mark: the ink's color down the height, so no mark sets a color of its own. */
export function inkFill(ctx, o, ink, height = o.h) {
  const g = ctx.createLinearGradient(0, 0, 0, height);
  const N = 32;
  for (let i = 0; i <= N; i++) {
    const t = i / N;
    g.addColorStop(t, css(ink(at(o.stops, t), t, o.stops)));
  }
  return g;
}
// ---- chance ----
export function rnd(x, y, s = 0) {
  let n = Math.imul(x | 0, 374761393) ^ Math.imul(y | 0, 668265263) ^ Math.imul(s | 0, 1442695041);
  n = Math.imul(n ^ (n >>> 13), 1274126177);
  return ((n ^ (n >>> 16)) >>> 0) / 4294967296;
}
/** Smooth noise: chance values on a grid, blended between. */
export function soft(x, y, s = 0) {
  const xi = Math.floor(x);
  const yi = Math.floor(y);
  const fx = smooth(0, 1, x - xi);
  const fy = smooth(0, 1, y - yi);
  const a = rnd(xi, yi, s) + (rnd(xi + 1, yi, s) - rnd(xi, yi, s)) * fx;
  const b = rnd(xi, yi + 1, s) + (rnd(xi + 1, yi + 1, s) - rnd(xi, yi + 1, s)) * fx;
  return a + (b - a) * fy;
}
// ---- shared drawing ----
/** Straight parallel lines whose thickness follows the height. */
export function hatch(ctx, o, period, angle, half) {
  const { w, h } = o;
  const dx = Math.cos(angle);
  const dy = Math.sin(angle);
  const nx = -dy;
  const ny = dx;
  const diag = Math.hypot(w, h);
  const step = 14;
  const n = Math.ceil(diag / 2 / period) + 1;
  const m = period * 2;
  ctx.beginPath();
  for (let k = -n; k <= n; k++) {
    const ox = w / 2 + nx * k * period;
    const oy = h / 2 + ny * k * period;
    const L = [];
    const R = [];
    for (let s = -diag / 2; s <= diag / 2 + step; s += step) {
      const x = ox + dx * s;
      const y = oy + dy * s;
      if (y < -m || y > h + m || x < -m - step || x > w + m + step)
        continue;
      const hw = half(clamp01(y / h));
      L.push(x + nx * hw, y + ny * hw);
      R.push(x - nx * hw, y - ny * hw);
    }
    if (L.length < 4)
      continue;
    ctx.moveTo(L[0], L[1]);
    for (let i = 2; i < L.length; i += 2)
      ctx.lineTo(L[i], L[i + 1]);
    for (let i = R.length - 2; i >= 0; i -= 2)
      ctx.lineTo(R[i], R[i + 1]);
    ctx.closePath();
  }
  ctx.fill();
}
/** Lines from left to right, one stroke each. */
export function lines(ctx, o, pitch, y, width) {
  ctx.lineJoin = 'round';
  const rows = Math.ceil(o.h / pitch) + 1;
  for (let i = 0; i < rows; i++) {
    const y0 = i * pitch;
    const t = clamp01(y0 / o.h);
    ctx.lineWidth = width(t);
    ctx.beginPath();
    for (let x = -8; x <= o.w + 8; x += 8) {
      const yy = y0 + y(i, x, t);
      if (x < 0)
        ctx.moveTo(x, yy);
      else
        ctx.lineTo(x, yy);
    }
    ctx.stroke();
  }
}
/** A grid of marks. `shape` adds one mark to the row's path. */
export function marks(ctx, o, dx, dy, stagger, shape, rule = 'nonzero') {
  const rows = Math.ceil(o.h / dy) + 1;
  const cols = Math.ceil(o.w / dx) + 1;
  // One fill per row: a single path of thousands of shapes is far slower to fill.
  for (let r = 0; r <= rows; r++) {
    const y = r * dy;
    const t = clamp01(y / o.h);
    const off = stagger && r % 2 ? dx / 2 : 0;
    ctx.beginPath();
    for (let c = -1; c <= cols; c++)
      shape(c * dx + off, y, t, c, r);
    ctx.fill(rule);
  }
}
let kept;
/**
* A grid of characters from `set`, one a cell, in the ink's colors. Text is the slow thing
* to draw, so each character is drawn once into an atlas and copied from there, and from
* one frame to the next only the cells whose character changed are touched.
*/
export function glyphs(ctx, o, cw, ch, font, size, set, pick, ink) {
  // In whole device pixels, so a cell can be wiped and redrawn without touching its neighbors.
  const k = ctx.getTransform().a;
  const pw = Math.max(1, Math.round(cw * k));
  const ph = Math.max(1, Math.round(ch * k));
  const W = Math.ceil(o.w * k);
  const H = Math.ceil(o.h * k);
  const cols = Math.ceil(W / pw);
  const rows = Math.ceil(H / ph);
  const key = [font(size * k), pw, ph, W, H, set].join('|');
  if (kept?.key !== key) {
    const atlas = sheet();
    atlas.width = pw * set.length;
    atlas.height = ph;
    const a = atlas.getContext('2d');
    a.font = font(size * k);
    a.textAlign = 'center';
    a.textBaseline = 'middle';
    a.fillStyle = '#fff';
    for (let i = 0; i < set.length; i++) {
      a.save();
      a.beginPath();
      a.rect(i * pw, 0, pw, ph);
      a.clip();
      a.fillText(set[i], (i + 0.5) * pw, ph / 2);
      a.restore();
    }
    const mask = sheet();
    const inked = sheet();
    mask.width = inked.width = W;
    mask.height = inked.height = H;
    kept = { key, atlas, mask, inked, shown: new Int16Array(cols * rows).fill(-1) };
  }
  const g = kept;
  const m = g.mask.getContext('2d');
  for (let r = 0; r < rows; r++) {
    const t = clamp01(((r + 0.5) * ph) / H);
    for (let c = 0; c < cols; c++) {
      const j = pick(c, r, t);
      const i = r * cols + c;
      if (g.shown[i] === j)
        continue;
      g.shown[i] = j;
      m.clearRect(c * pw, r * ph, pw, ph);
      m.drawImage(g.atlas, j * pw, 0, pw, ph, c * pw, r * ph, pw, ph);
    }
  }
  const n = g.inked.getContext('2d');
  n.globalCompositeOperation = 'copy';
  n.fillStyle = inkFill(n, o, ink, H);
  n.fillRect(0, 0, W, H);
  n.globalCompositeOperation = 'destination-in';
  n.drawImage(g.mask, 0, 0);
  ctx.drawImage(g.inked, 0, 0, W / k, H / k);
}
let scratch;
/** Square cells that are either inked or not: drawn one pixel per cell, then enlarged. */
export function cells(ctx, o, cell, on, ink) {
  const W = Math.ceil(o.w / cell);
  const H = Math.ceil(o.h / cell);
  scratch ??= sheet();
  scratch.width = W;
  scratch.height = H;
  const s = scratch.getContext('2d');
  const img = s.createImageData(W, H);
  const d = new Uint32Array(img.data.buffer);
  for (let y = 0; y < H; y++) {
    const t = (y + 0.5) / H;
    for (let x = 0; x < W; x++)
      if (on(x, y, t))
        d[y * W + x] = 0xffffffff;
  }
  s.putImageData(img, 0, 0);
  s.globalCompositeOperation = 'source-in';
  s.fillStyle = inkFill(s, o, ink, H);
  s.fillRect(0, 0, W, H);
  s.globalCompositeOperation = 'source-over';
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(scratch, 0, 0, W * cell, H * cell);
  ctx.imageSmoothingEnabled = true;
}
let grainTile;
export function grain() {
  if (grainTile)
    return grainTile;
  const size = 256;
  grainTile = sheet();
  grainTile.width = grainTile.height = size;
  const g = grainTile.getContext('2d');
  const img = g.createImageData(size, size);
  for (let i = 0; i < size * size; i++) {
    const v = rnd(i % size, (i / size) | 0, 3);
    const up = v > 0.5;
    img.data[i * 4] = img.data[i * 4 + 1] = img.data[i * 4 + 2] = up ? 255 : 0;
    img.data[i * 4 + 3] = Math.abs(v - 0.5) * 2 * 46;
  }
  g.putImageData(img, 0, 0);
  return grainTile;
}
export const bayer = (() => {
  let m = [[0]];
  for (let size = 1; size < 8; size *= 2) {
    const next = [];
    for (let y = 0; y < size * 2; y++) {
      next.push([]);
      for (let x = 0; x < size * 2; x++) {
        const add = [0, 2, 3, 1][(y >= size ? 2 : 0) + (x >= size ? 1 : 0)];
        next[y].push(4 * m[y % size][x % size] + add);
      }
    }
    m = next;
  }
  return m;
})();
