/**
 * The app's side of the pattern box (patternBoxFrame.js): the closed frame a pattern file
 * of the user's runs in. A file is someone else's script, so it never runs in the app's
 * own page: the frame has its own origin, no storage and no network, and the file runs in
 * a worker inside it that is stopped if it hangs. The app sends the file's text and asks
 * for a picture; what comes back is checked here before it is used.
 */
import { isTauri } from '@tauri-apps/api/core';
import frameSource from './patternBoxFrame.js?raw';
import * as kit from './patternKit.js';
import kitSource from './patternKit.js?raw';
import type { RGB } from './patterns';

/** What a file says it holds, as checked. */
export interface Listed {
  patterns: { name: string; moves: boolean }[];
  gradients: { name: string; colors: string[] }[];
}

export interface Shot {
  /** Size in CSS pixels, and the screen's pixels to one of them. */
  w: number;
  h: number;
  dpr: number;
  stops: RGB[];
  scale: number;
  time: number;
}

/** The most one file may hold. */
const MOST = 64;
const NAME = 40;
const COLOR = /^#[0-9a-f]{6}$/i;

/** A mistake in a file, with the line it is on where the box could tell. */
export class FileError extends Error {
  constructor(
    message: string,
    readonly line?: number,
  ) {
    super(message);
  }
}

let frame: HTMLIFrameElement | undefined;
let ready = false;
const queued: object[] = [];
/** The files the box has, by name: the text it was given and what it answered. */
const loaded = new Map<string, { source: string; listed: Promise<Listed> }>();
const loading = new Map<string, { done: (l: Listed) => void; fail: (e: Error) => void }>();
const drawing = new Map<number, { done: (b: ImageBitmap) => void; fail: (e: Error) => void }>();
let seq = 0;

function send(message: object) {
  if (ready) frame!.contentWindow!.postMessage(message, '*');
  else queued.push(message);
}

/** Only what a file may say of itself; anything else is a mistake in the file. */
function checked(m: { patterns?: unknown; gradients?: unknown }): Listed {
  const patterns = Array.isArray(m.patterns) ? m.patterns : [];
  const gradients = Array.isArray(m.gradients) ? m.gradients : [];
  if (patterns.length + gradients.length === 0) throw new FileError('The file holds no pattern and no gradient: it never calls pattern(...) or gradient(...).');
  if (patterns.length > MOST || gradients.length > MOST) throw new FileError(`A file holds at most ${MOST} patterns and ${MOST} gradients.`);
  const named = (v: unknown, what: string) => {
    const name = typeof v === 'string' ? v.trim() : '';
    if (!name) throw new FileError(`A ${what} in the file has no name.`);
    return name.slice(0, NAME);
  };
  return {
    patterns: patterns.map((p) => ({ name: named(p?.name, 'pattern'), moves: p?.moves === true })),
    gradients: gradients.map((g) => {
      const name = named(g?.name, 'gradient');
      const colors: unknown[] = Array.isArray(g?.colors) ? g.colors : [];
      if (colors.length < 2 || colors.length > 8 || !colors.every((c) => typeof c === 'string' && COLOR.test(c)))
        throw new FileError(`The gradient ${name} needs two to eight colors, each written like #23284F.`);
      return { name, colors: colors as string[] };
    }),
  };
}

function heard(e: MessageEvent) {
  if (!frame || e.source !== frame.contentWindow || !e.data) return;
  const m = e.data;
  if (m.type === 'ready' && !ready) {
    ready = true;
    frame.contentWindow!.postMessage({ type: 'kit', source: kitSource, names: Object.keys(kit) }, '*');
    for (const message of queued.splice(0)) frame.contentWindow!.postMessage(message, '*');
  } else if (m.type === 'loaded') {
    const wait = loading.get(m.id);
    loading.delete(m.id);
    if (!wait) return;
    if (typeof m.error === 'string') return wait.fail(new FileError(m.error.slice(0, 300), typeof m.line === 'number' ? m.line : undefined));
    try {
      wait.done(checked(m));
    } catch (err) {
      wait.fail(err as Error);
    }
  } else if (m.type === 'drawn') {
    const wait = drawing.get(m.seq);
    drawing.delete(m.seq);
    if (!wait) return m.bitmap instanceof ImageBitmap ? m.bitmap.close() : undefined;
    if (m.bitmap instanceof ImageBitmap) wait.done(m.bitmap);
    else wait.fail(new FileError(String(m.error ?? 'The pattern drew nothing.').slice(0, 300)));
  }
}

function open() {
  if (frame) return;
  window.addEventListener('message', heard);
  frame = document.createElement('iframe');
  // Scripts and nothing else: no origin of the app's, no storage, no windows, no forms.
  frame.setAttribute('sandbox', 'allow-scripts');
  frame.setAttribute('aria-hidden', 'true');
  frame.tabIndex = -1;
  frame.style.cssText = 'position:fixed;width:0;height:0;border:0;visibility:hidden';
  // In the app the back end serves the box, with its policy (gamepages.rs). Anywhere else
  // (the dev server, the pattern tool's site) the page is written here, with the same policy
  // in it; the closed frame gives it an origin of its own either way.
  if (isTauri()) frame.src = 'http://awgame.localhost/-pattern/box.html';
  else frame.srcdoc = `<!doctype html><meta charset="UTF-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; worker-src blob:; connect-src 'none'"><script>${frameSource}</` + 'script>';
  document.body.append(frame);
}

/** Loads a file under a name (again, if its text changed) and says what it holds. */
export function load(id: string, source: string): Promise<Listed> {
  const have = loaded.get(id);
  if (have?.source === source) return have.listed;
  open();
  loading.get(id)?.fail(new FileError('The file was loaded again.'));
  const listed = new Promise<Listed>((done, fail) => {
    loading.set(id, { done, fail });
    send({ type: 'load', id, source });
  });
  listed.catch(() => {});
  loaded.set(id, { source, listed });
  return listed;
}

/** One picture of a file's pattern. The file is loaded first if the box does not have it as given. */
export async function draw(id: string, source: string, index: number, shot: Shot): Promise<ImageBitmap> {
  await load(id, source);
  return new Promise<ImageBitmap>((done, fail) => {
    const n = ++seq;
    drawing.set(n, { done, fail });
    send({ type: 'draw', id, seq: n, index, ...shot });
  });
}

/** The box forgets a file. */
export function drop(id: string) {
  if (!loaded.delete(id)) return;
  send({ type: 'drop', id });
}
