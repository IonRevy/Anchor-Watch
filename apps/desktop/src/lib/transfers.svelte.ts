/**
 * Files on their way: the downloads this PC is fetching, and the downloads others are
 * taking from this PC. One listener for each, started with the app; the file boxes in
 * the chat read from here.
 */
import { onFileProgress, onFileSending } from './social';

/** A download this PC is fetching. */
export interface Down {
  received: number;
  size: number;
  paused: boolean;
  /** Bytes a second over the last seconds; null until that can be said. */
  speed: number | null;
}

/** Someone's download of a file from this PC. */
export interface Up {
  peer: string;
  have: number;
  size: number;
  state: 'going' | 'paused' | 'done';
  speed: number | null;
  /** When it was last heard of. */
  at: number;
}

/** A row goes when its download has not been heard of for this long. */
const SILENT_MS = 30_000;
const PAUSED_MS = 10 * 60_000;
const DONE_MS = 3000;
/** The speed is taken over this long. */
const SPEED_MS = 4000;

class Transfers {
  down = $state<Record<string, Down>>({});
  up = $state<Record<string, Up[]>>({});
  #marks = new Map<string, { at: number; n: number }[]>();
  #timer: ReturnType<typeof setInterval> | undefined;
  #started = false;

  start() {
    if (this.#started) return;
    this.#started = true;
    void onFileProgress((hash, received, size, paused) => {
      if (size <= 0) {
        delete this.down[hash];
        this.#marks.delete(hash);
        return;
      }
      if (paused) this.#marks.delete(hash);
      this.down[hash] = { received, size, paused, speed: paused ? null : this.#speed(hash, received) };
    });
    void onFileSending((s) => {
      const key = `${s.hash} ${s.peer}`;
      const rows = (this.up[s.hash] ??= []);
      const at = rows.findIndex((r) => r.peer === s.peer);
      if (s.state === 'stopped') {
        if (at >= 0) rows.splice(at, 1);
        this.#marks.delete(key);
        this.#tidy();
        return;
      }
      if (s.state !== 'going') this.#marks.delete(key);
      const row: Up = { peer: s.peer, have: s.have, size: s.size, state: s.state, speed: s.state === 'going' ? this.#speed(key, s.have) : null, at: Date.now() };
      if (at >= 0) rows[at] = row;
      else rows.push(row);
      this.#timer ??= setInterval(() => this.#tidy(), 1000);
    });
  }

  /** Whatever a download ended with, its entry goes: the box that started it is done with it. */
  forget(hash: string) {
    delete this.down[hash];
    this.#marks.delete(hash);
  }

  #speed(key: string, n: number): number | null {
    const at = performance.now();
    const marks = this.#marks.get(key) ?? [];
    this.#marks.set(key, marks);
    marks.push({ at, n });
    while (marks.length > 2 && at - marks[0].at > SPEED_MS) marks.shift();
    const from = marks[0];
    return at - from.at >= 300 && n >= from.n ? ((n - from.n) * 1000) / (at - from.at) : null;
  }

  /** Rows whose download ended or went quiet go; with none left, nothing ticks. */
  #tidy() {
    const now = Date.now();
    let left = 0;
    for (const hash of Object.keys(this.up)) {
      const rows = this.up[hash].filter((r) => now - r.at < (r.state === 'done' ? DONE_MS : r.state === 'paused' ? PAUSED_MS : SILENT_MS));
      for (const r of rows) if (r.state === 'going' && now - r.at > SPEED_MS + 2000) r.speed = null;
      if (rows.length) this.up[hash] = rows;
      else delete this.up[hash];
      left += rows.length;
    }
    if (!left && this.#timer) {
      clearInterval(this.#timer);
      this.#timer = undefined;
    }
  }
}

export const transfers = new Transfers();

/** About how long is left, in words. */
export function timeLeft(seconds: number): string {
  if (!isFinite(seconds) || seconds < 0) return '';
  if (seconds < 60) return `about ${Math.max(1, Math.round(seconds))} s left`;
  if (seconds < 3600) return `about ${Math.round(seconds / 60)} min left`;
  return `about ${Math.floor(seconds / 3600)} h ${Math.round((seconds % 3600) / 60)} min left`;
}
