// The Web Widgets plugin (built in): web pages the user names and gives an address,
// each shown as a widget in the Studio's panels. The list is made in the plugin's window
// (Settings › System › Plugins) and kept in this page's storage.
//
// A widget's page is a browser view of its own that the back end lays over the widget's
// box (`webwidgets.rs`): the page here only says where that is and when it shows. Such a
// view is drawn over everything in the window, so it is taken out of sight whenever
// something of the app's has to be on top (a window, a menu, a widget being dragged).
import { invoke, isTauri } from '@tauri-apps/api/core';

export interface WebWidget {
  /** Lower-case letters, digits and dashes: names its browser view too. */
  id: string;
  name: string;
  /** `https://…` */
  address: string;
  /** How tall the page is shown, in pixels. */
  height: number;
}

const KEY = 'aw.webWidgets';
export const MAX_WEB_WIDGETS = 12;
export const MAX_NAME = 40;
export const HEIGHTS = [200, 1200] as const;
export const HEIGHT_DEFAULT = 360;

/** The address as it is opened, or why it cannot be: only `https://` pages are. */
export function checkAddress(text: string): { address: string } | { error: string } {
  const t = text.trim();
  if (!t) return { error: 'Give it an address.' };
  // An address typed without its start is taken as https.
  const full = /^[a-z][a-z0-9+.-]*:/i.test(t) ? t : `https://${t}`;
  try {
    const url = new URL(full);
    if (url.protocol !== 'https:' || !url.hostname) return { error: 'The address has to start with https://' };
    return { address: url.href };
  } catch {
    return { error: 'That is not a web address.' };
  }
}

/** The site an address is on, for a widget's top line. */
export function hostOf(address: string): string {
  try {
    return new URL(address).hostname;
  } catch {
    return '';
  }
}

function read(): WebWidget[] {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    if (!Array.isArray(v)) return [];
    return v
      .filter((w) => w && typeof w.id === 'string' && /^[a-z0-9-]{1,40}$/.test(w.id) && typeof w.name === 'string' && typeof w.address === 'string' && 'address' in checkAddress(w.address))
      .slice(0, MAX_WEB_WIDGETS)
      .map((w) => ({ id: w.id, name: w.name.slice(0, MAX_NAME), address: w.address, height: clampHeight(Number(w.height)) }));
  } catch {
    return [];
  }
}

const clampHeight = (h: number) => (Number.isFinite(h) ? Math.min(HEIGHTS[1], Math.max(HEIGHTS[0], Math.round(h))) : HEIGHT_DEFAULT);

class WebWidgets {
  list = $state<WebWidget[]>(read());

  #keep() {
    try {
      localStorage.setItem(KEY, JSON.stringify(this.list));
    } catch {
      // Not kept between runs.
    }
  }

  /** Adds a widget; gives why not when it cannot (the address, or there are as many as there may be). */
  add(name: string, address: string, height = HEIGHT_DEFAULT): string | null {
    if (this.list.length >= MAX_WEB_WIDGETS) return `There can be ${MAX_WEB_WIDGETS} web widgets at most.`;
    const checked = checkAddress(address);
    if ('error' in checked) return checked.error;
    let n = 1;
    while (this.list.some((w) => w.id === `w${n}`)) n++;
    this.list = [...this.list, { id: `w${n}`, name: name.trim().slice(0, MAX_NAME) || hostOf(checked.address), address: checked.address, height: clampHeight(height) }];
    this.#keep();
    return null;
  }

  /** Changes a widget; gives why not when the new address cannot be opened. */
  change(id: string, change: Partial<Omit<WebWidget, 'id'>>): string | null {
    const next = { ...change };
    if (next.address !== undefined) {
      const checked = checkAddress(next.address);
      if ('error' in checked) return checked.error;
      next.address = checked.address;
    }
    if (next.height !== undefined) next.height = clampHeight(next.height);
    if (next.name !== undefined) next.name = next.name.trim().slice(0, MAX_NAME) || this.list.find((w) => w.id === id)?.name || 'Web page';
    this.list = this.list.map((w) => (w.id === id ? { ...w, ...next } : w));
    this.#keep();
    return null;
  }

  remove(id: string) {
    this.list = this.list.filter((w) => w.id !== id);
    this.#keep();
    void closeView(id);
  }
}

export const webWidgets = new WebWidgets();

// ---- The browser views

export interface ViewPlace {
  x: number;
  y: number;
  width: number;
  height: number;
  /** How round the view's bottom corners are (the widget box's own). */
  round: number;
}

/** Shows a widget's page at `place` in the window (opening it the first time). */
export async function showView(w: WebWidget, place: ViewPlace): Promise<void> {
  if (isTauri()) await invoke('web_widget_show', { id: w.id, url: w.address, place });
}

/** Takes a widget's page out of sight; it keeps running. */
export async function hideView(id: string): Promise<void> {
  if (isTauri()) await invoke('web_widget_hide', { id });
}

export async function reloadView(id: string): Promise<void> {
  if (isTauri()) await invoke('web_widget_reload', { id });
}

/** Closes one widget's page, or (no id) every widget's: the Studio closed, or the plugin was turned off. */
export async function closeView(id?: string): Promise<void> {
  if (isTauri()) await invoke('web_widget_close', { id: id ?? null }).catch(() => {});
}
