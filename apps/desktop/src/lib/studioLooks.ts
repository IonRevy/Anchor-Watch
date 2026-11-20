// What two video effects need made for them on the page: a color table (a LUT) read from
// the file the user picks, and the characters an ASCII effect draws with. Both are kept by
// the back end and named by an id in the effect.
import { invoke, isTauri } from '@tauri-apps/api/core';

// ---------------------------------------------------------------------------------
// Color tables

/** The most steps a side the back end keeps. */
const TABLE_MAX = 64;

/** A table as the back end takes it: `n` squares of `n` by `n` side by side, one for each
 *  step of blue, red across and green down; red, green, blue, alpha for each pixel. */
interface Table {
  steps: number;
  pixels: Uint8ClampedArray;
}

/** A `.cube` file: a size, then that many cubed lines of red, green and blue from 0 to 1,
 *  red changing fastest and blue slowest. */
function readCube(text: string): Table {
  let size = 0;
  let low = [0, 0, 0];
  let high = [1, 1, 1];
  const values: number[] = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#') || line.startsWith('TITLE')) continue;
    const words = line.split(/\s+/);
    if (words[0] === 'LUT_3D_SIZE') size = Number(words[1]);
    else if (words[0] === 'LUT_1D_SIZE') throw new Error('That is a one-dimensional table; a 3D one is needed.');
    else if (words[0] === 'DOMAIN_MIN') low = words.slice(1, 4).map(Number);
    else if (words[0] === 'DOMAIN_MAX') high = words.slice(1, 4).map(Number);
    else if (words.length >= 3 && !Number.isNaN(Number(words[0]))) values.push(Number(words[0]), Number(words[1]), Number(words[2]));
  }
  if (!Number.isInteger(size) || size < 2 || size > 256 || values.length !== size ** 3 * 3) throw new Error('That .cube file is not whole.');
  // A table with more steps than are kept is read at the steps that are.
  const steps = Math.min(size, TABLE_MAX);
  const pixels = new Uint8ClampedArray(steps ** 3 * 4);
  const pick = (i: number) => Math.round((i * (size - 1)) / (steps - 1));
  for (let b = 0; b < steps; b++)
    for (let g = 0; g < steps; g++)
      for (let r = 0; r < steps; r++) {
        const from = (pick(r) + pick(g) * size + pick(b) * size * size) * 3;
        const to = (b * steps + r + g * steps * steps) * 4;
        for (let c = 0; c < 3; c++) pixels[to + c] = (255 * (values[from + c] - low[c])) / (high[c] - low[c] || 1);
        pixels[to + 3] = 255;
      }
  return { steps, pixels };
}

/** A picture of a table: squares side by side in one row, or in a square grid (512 by 512
 *  with 8 rows of 8 squares of 64 is the usual one), each square red across, green down. */
async function readPicture(file: Blob): Promise<Table> {
  const bitmap = await createImageBitmap(file, { colorSpaceConversion: 'none', premultiplyAlpha: 'none' });
  const { width, height } = bitmap;
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const g = canvas.getContext('2d', { willReadFrequently: true });
  if (!g) throw new Error('The image could not be read.');
  g.drawImage(bitmap, 0, 0);
  bitmap.close();
  const steps = Math.round(Math.cbrt(width * height));
  const across = width / steps;
  if (steps < 2 || steps > TABLE_MAX || steps ** 3 !== width * height || !Number.isInteger(across) || height % steps !== 0 || across * (height / steps) !== steps) {
    throw new Error('That picture is not a color table: one is squares side by side (64 squares of 64 by 64 in a 512 by 512 picture, say), or a .cube file.');
  }
  const rgba = g.getImageData(0, 0, width, height).data;
  const pixels = new Uint8ClampedArray(steps ** 3 * 4);
  for (let b = 0; b < steps; b++) {
    const [left, top] = [(b % across) * steps, Math.floor(b / across) * steps];
    for (let y = 0; y < steps; y++)
      for (let x = 0; x < steps; x++) {
        const from = (left + x + (top + y) * width) * 4;
        const to = (b * steps + x + y * steps * steps) * 4;
        pixels[to] = rgba[from];
        pixels[to + 1] = rgba[from + 1];
        pixels[to + 2] = rgba[from + 2];
        pixels[to + 3] = 255;
      }
  }
  return { steps, pixels };
}

/** Reads a color table from a `.cube` file or a picture of one, has it kept, and gives its id. */
export async function saveTable(file: File): Promise<string> {
  const table = /\.cube$/i.test(file.name) ? readCube(await file.text()) : await readPicture(file);
  if (!isTauri()) return `mock-table-${table.steps}`;
  return invoke<string>('save_table', { steps: table.steps, pixels: Array.from(table.pixels) });
}

// ---------------------------------------------------------------------------------
// Characters

export interface CharacterSet {
  id: string;
  name: string;
  chars: string;
}

/** The groups of characters to choose from; the last is whatever is typed. */
export const CHARACTER_SETS: CharacterSet[] = [
  { id: 'standard', name: 'Standard', chars: ' .:-=+*#%@' },
  { id: 'detailed', name: 'Detailed', chars: ' .\'`,:;-~+=<>!il?/|()1{}[]rcvxzjftLCJYXZO0Qahkbdpqwm*WMB8&%$#@' },
  { id: 'blocks', name: 'Blocks', chars: ' ░▒▓█' },
  { id: 'letters', name: 'Letters', chars: ' ABCDEFGHIJKLMNOPQRSTUVWXYZ' },
  { id: 'digits', name: 'Digits', chars: ' 0123456789' },
  { id: 'binary', name: 'Binary', chars: ' 01' },
  { id: 'katakana', name: 'Katakana', chars: ' ｦｱｳｴｵｶｷｹｺｻｼｽｾｿﾀﾂﾃﾅﾆﾇﾈﾊﾋﾎﾏﾐﾑﾒﾓﾔﾕﾗﾘﾜ' },
  { id: 'symbols', name: 'Symbols', chars: ' ·•○●◇◆□■△▲☆★♪♥' },
];

/** The most characters one effect draws with: a row of them is one mask picture. */
export const MAX_CHARS = 48;
/** One character's cell in the row: 0.6 as wide as it is tall, as the back end draws it. */
const CELL = { width: 18, height: 30 };

/**
 * Draws `chars` (each once, a space among them if there is none) in a row, the thinnest
 * first, so that the darkest part of a picture gets the emptiest character; has the row
 * kept as a mask picture and gives its id and how many characters it holds.
 */
export async function saveCharacters(chars: string): Promise<{ atlas: string; count: number }> {
  let unique = [...new Set([...chars].filter((c) => c !== '\n' && c !== '\r' && c !== '\t'))];
  if (!unique.includes(' ')) unique.unshift(' ');
  if (unique.length < 2) throw new Error('Type at least one character.');
  const one = document.createElement('canvas');
  one.width = CELL.width;
  one.height = CELL.height;
  const g = one.getContext('2d', { willReadFrequently: true });
  if (!g) throw new Error('The characters could not be drawn.');
  g.font = `${Math.round(CELL.height * 0.8)}px Consolas, "Cascadia Mono", "Courier New", monospace`;
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  const cells = unique.map((c) => {
    g.fillStyle = '#000';
    g.fillRect(0, 0, CELL.width, CELL.height);
    g.fillStyle = '#fff';
    // A character wider than its cell (a wide one) is fitted to it.
    g.fillText(c, CELL.width / 2, CELL.height / 2 + 1, CELL.width);
    const rgba = g.getImageData(0, 0, CELL.width, CELL.height).data;
    const ink = new Uint8Array(CELL.width * CELL.height);
    let sum = 0;
    for (let i = 0; i < ink.length; i++) sum += ink[i] = rgba[i * 4];
    return { ink, sum };
  });
  cells.sort((a, b) => a.sum - b.sum);
  // More than fit: an even choice of them, from the emptiest to the fullest.
  let kept = cells;
  if (cells.length > MAX_CHARS) kept = Array.from({ length: MAX_CHARS }, (_, i) => cells[Math.round((i * (cells.length - 1)) / (MAX_CHARS - 1))]);
  const width = CELL.width * kept.length;
  const pixels = new Array<number>(width * CELL.height);
  kept.forEach((cell, n) => {
    for (let y = 0; y < CELL.height; y++) for (let x = 0; x < CELL.width; x++) pixels[y * width + n * CELL.width + x] = cell.ink[y * CELL.width + x];
  });
  if (!isTauri()) return { atlas: `mock-chars-${kept.length}`, count: kept.length };
  return { atlas: await invoke<string>('save_mask', { width, height: CELL.height, pixels }), count: kept.length };
}
