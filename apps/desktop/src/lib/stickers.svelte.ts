// Stickers: small pictures kept on this PC, sent in chats and used as sound buttons'
// icons. A picture added is scaled down here to fit 256 px (and again to fit 64 px, for
// icons), never stretched, and encoded as WebP from its pixels alone, so nothing else of
// the file it came from is kept. A sticker has only a name.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export const STICKER_PX = 256;
export const STICKER_ICON_PX = 64;
/** A sound button's icon that is a sticker: `s:<name>`. */
const ICON_PREFIX = 's:';

export const stickerIcon = (name: string) => `${ICON_PREFIX}${name}`;
/** The sticker an icon names, or null for an emoji. */
export const iconSticker = (icon: string) => (icon.startsWith(ICON_PREFIX) ? icon.slice(ICON_PREFIX.length) : null);

const mock = new Map<string, { full: Blob; small: Blob }>();

/** Where the order the user gave the stickers is kept (on this PC). */
const ORDER_KEY = 'aw.stickerOrder';

function savedOrder(): string[] {
  try {
    const names = JSON.parse(localStorage.getItem(ORDER_KEY) ?? '[]');
    return Array.isArray(names) ? names.filter((n) => typeof n === 'string') : [];
  } catch {
    return [];
  }
}

class Stickers {
  /** In the order the user gave them in Settings; ones not arranged yet (new ones)
   *  come first, newest first. Null until first read. */
  names = $state<string[] | null>(null);
  #order = savedOrder();
  /** Object URLs of pictures read so far, by `name` (full) and `name@64`. */
  urls = $state<Record<string, string>>({});
  #asked = new Set<string>();
  #listening = false;

  async refresh(): Promise<void> {
    if (isTauri() && !this.#listening) {
      this.#listening = true;
      void listen('stickers', () => void this.refresh());
    }
    if (!isTauri() && !seeded) await seed();
    const names = isTauri() ? await invoke<string[]>('stickers') : [...mock.keys()].reverse();
    // A sticker deleted (here or in another window) gives its pictures up.
    const gone = Object.keys(this.urls).filter((k) => !names.includes(k.replace(/@64$/, '')));
    if (gone.length) {
      const urls = { ...this.urls };
      for (const k of gone) {
        URL.revokeObjectURL(urls[k]);
        delete urls[k];
        this.#asked.delete(k);
      }
      this.urls = urls;
    }
    this.names = this.#arranged(names);
  }

  /** `names` (newest first, as the back end gives them) in the user's order. */
  #arranged(names: string[]): string[] {
    const place = new Map(this.#order.map((name, i) => [name, i]));
    const fresh = names.filter((n) => !place.has(n));
    const placed = names.filter((n) => place.has(n)).sort((a, b) => place.get(a)! - place.get(b)!);
    return [...fresh, ...placed];
  }

  /** Puts the sticker `name` where the sticker `onto` is; kept, and shown so wherever
   *  stickers are listed. */
  move(name: string, onto: string) {
    if (!this.names) return;
    const from = this.names.indexOf(name);
    const to = this.names.indexOf(onto);
    if (from < 0 || to < 0 || from === to) return;
    const next = [...this.names];
    next.splice(to, 0, next.splice(from, 1)[0]);
    this.names = next;
    this.#order = next;
    try {
      localStorage.setItem(ORDER_KEY, JSON.stringify(next));
    } catch {
      // Not kept: it holds until the app closes.
    }
  }

  /** A sticker's picture, or '' while it is being read (read this where it is drawn). */
  url(name: string, small = false): string {
    const key = small ? `${name}@64` : name;
    const have = this.urls[key];
    if (have) return have;
    if (!this.#asked.has(key)) {
      this.#asked.add(key);
      void this.#read(name, small)
        .then((blob) => (this.urls = { ...this.urls, [key]: URL.createObjectURL(blob) }))
        .catch(() => {});
    }
    return '';
  }

  async #read(name: string, small: boolean): Promise<Blob> {
    if (!isTauri()) {
      const m = mock.get(name);
      if (!m) throw new Error('no such sticker');
      return small ? m.small : m.full;
    }
    const bytes = await invoke<ArrayBuffer | number[]>('sticker', { name, small });
    return new Blob([bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes)], { type: 'image/webp' });
  }

  /** Makes a sticker of a picture file. Returns the name it got. */
  async add(file: File): Promise<string> {
    let picture: ImageBitmap;
    try {
      picture = await createImageBitmap(file);
    } catch {
      throw new Error(`${file.name} is not a picture this app can read. Use a PNG, JPEG, WebP or GIF file.`);
    }
    try {
      const full = await webp(picture, STICKER_PX);
      const small = await webp(picture, STICKER_ICON_PX);
      const asked = file.name.replace(/\.[^.]+$/, '');
      let name: string;
      if (isTauri()) {
        const body = new Uint8Array(4 + full.size + small.size);
        new DataView(body.buffer).setUint32(0, full.size, true);
        body.set(new Uint8Array(await full.arrayBuffer()), 4);
        body.set(new Uint8Array(await small.arrayBuffer()), 4 + full.size);
        name = await invoke<string>('add_sticker', body, { headers: { name: encodeURIComponent(asked) } });
      } else {
        name = asked.replace(/[^\p{L}\p{N} _-]/gu, '').trim().slice(0, 28) || 'sticker';
        for (let n = 2, base = name; mock.has(name); n++) name = `${base} ${n}`;
        mock.set(name, { full, small });
      }
      await this.refresh();
      return name;
    } finally {
      picture.close();
    }
  }

  async remove(name: string): Promise<void> {
    if (isTauri()) await invoke('delete_sticker', { name });
    else mock.delete(name);
    await this.refresh();
  }
}

export const stickers = new Stickers();

let seeded = false;

/** The browser preview has a few stickers to show. */
async function seed() {
  seeded = true;
  const make = async (size: number, hue: number, text: string, wide: boolean) => {
    const canvas = new OffscreenCanvas(wide ? size : Math.round(size * 0.7), wide ? Math.round(size * 0.6) : size);
    const ctx = canvas.getContext('2d')!;
    ctx.fillStyle = `hsl(${hue} 55% 45%)`;
    ctx.beginPath();
    ctx.roundRect(0, 0, canvas.width, canvas.height, size / 6);
    ctx.fill();
    ctx.font = `${Math.round(canvas.height * 0.6)}px sans-serif`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(text, canvas.width / 2, canvas.height / 2);
    return canvas.convertToBlob({ type: 'image/webp' });
  };
  const all: [string, number, string, boolean][] = [['cat jam', 20, '🐱', true], ['gg', 140, '🎉', false], ['nope', 260, '🙅', true], ['pog', 320, '😮', true], ['ship it', 200, '🚢', false]];
  for (const [name, hue, text, wide] of all) mock.set(name, { full: await make(STICKER_PX, hue, text, wide), small: await make(STICKER_ICON_PX, hue, text, wide) });
}

/**
 * The picture as WebP, fitted inside `max` × `max` px without changing its shape; one
 * smaller than that is kept at its size. Scaling down goes by halves (each pixel the
 * average of four) and then one smooth step, which keeps fine lines that a single big
 * step would drop.
 */
async function webp(picture: ImageBitmap, max: number): Promise<Blob> {
  const scale = Math.min(1, max / Math.max(picture.width, picture.height));
  const width = Math.max(1, Math.round(picture.width * scale));
  const height = Math.max(1, Math.round(picture.height * scale));
  let from: ImageBitmap | OffscreenCanvas = picture;
  let [w, h] = [picture.width, picture.height];
  const draw = (toW: number, toH: number) => {
    const canvas = new OffscreenCanvas(toW, toH);
    const ctx = canvas.getContext('2d')!;
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(from, 0, 0, w, h, 0, 0, toW, toH);
    [from, w, h] = [canvas, toW, toH];
    return canvas;
  };
  while (w / 2 >= width && h / 2 >= height && (w / 2 > width || h / 2 > height)) draw(Math.ceil(w / 2), Math.ceil(h / 2));
  return draw(width, height).convertToBlob({ type: 'image/webp', quality: 0.9 });
}
