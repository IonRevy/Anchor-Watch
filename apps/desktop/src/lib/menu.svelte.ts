/**
 * The app's right-click menus. The browser's own menu never shows: a right-click opens
 * the menu of what is under the pointer (a row's, else its panel's), a menu for text in a
 * box that is typed in, Copy for selected text, and otherwise nothing.
 *
 * A row's handler runs before its panel's and takes the event (`preventDefault`); the
 * panel's `open` then leaves it alone, and so does the window's fallback.
 */
import type { MenuItem } from '../components/Menu.svelte';
import { app } from './app.svelte';

class ContextMenu {
  current = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  /** The menu being opened is the text menu itself. */
  private forText = false;

  /** Opens `items` at the pointer, unless something nearer the pointer took the click. */
  open(e: MouseEvent, items: MenuItem[]) {
    if (e.defaultPrevented) return;
    // A box that is typed in has the text menu, whichever panel it is in.
    const box = (e.target as HTMLElement | null)?.closest?.('input, textarea') as HTMLInputElement | HTMLTextAreaElement | null;
    if (box && isText(box) && !this.forText) return;
    e.preventDefault();
    this.current = items.length ? { x: e.clientX, y: e.clientY, items } : null;
  }

  close() {
    this.current = null;
  }

  /** For the window: whatever no row or panel took. */
  fallback(e: MouseEvent) {
    if (e.defaultPrevented) return;
    const target = e.target as HTMLElement | null;
    const box = target?.closest?.('input, textarea') as HTMLInputElement | HTMLTextAreaElement | null;
    if (box && isText(box)) {
      this.forText = true;
      this.open(e, textItems(box));
      this.forText = false;
      return;
    }
    const selected = getSelection()?.toString() ?? '';
    if (selected.trim()) return this.open(e, [{ label: 'Copy', action: () => void navigator.clipboard.writeText(selected).catch(() => {}) }]);
    e.preventDefault();
  }
}

const TEXT_TYPES = ['text', 'search', 'url', 'email', 'password', 'number', 'tel'];

function isText(box: HTMLInputElement | HTMLTextAreaElement): boolean {
  return box instanceof HTMLTextAreaElement || TEXT_TYPES.includes(box.type);
}

/** Cut, copy, paste and select all for a box that is typed in. */
function textItems(box: HTMLInputElement | HTMLTextAreaElement): MenuItem[] {
  // Number and email boxes do not say where their selection is.
  const range = (): [number, number] => {
    try {
      return [box.selectionStart ?? 0, box.selectionEnd ?? box.value.length];
    } catch {
      return [0, box.value.length];
    }
  };
  const [from, to] = range();
  const selected = box.value.slice(from, to);
  const locked = box.readOnly || box.disabled;
  const secret = box instanceof HTMLInputElement && box.type === 'password';
  const put = (text: string) => {
    box.focus();
    // No more than the box takes when typed in.
    const room = box.maxLength > 0 ? Math.max(0, box.maxLength - (box.value.length - (to - from))) : Infinity;
    const fits = text.length > room ? text.slice(0, room) : text;
    try {
      box.setRangeText(fits, from, to, 'end');
    } catch {
      box.value = fits;
    }
    // Svelte's bindings and the box's own handlers follow input events; boxes that act
    // when their text is done (a setting's value) follow change.
    box.dispatchEvent(new InputEvent('input', { bubbles: true }));
    box.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const items: MenuItem[] = [];
  if (selected && !secret) {
    if (!locked) items.push({ label: 'Cut', action: () => void navigator.clipboard.writeText(selected).then(() => put('')).catch(() => {}) });
    items.push({ label: 'Copy', action: () => void navigator.clipboard.writeText(selected).catch(() => {}) });
  }
  if (!locked) {
    items.push({
      label: 'Paste',
      action: () =>
        void navigator.clipboard
          .readText()
          .then((text) => text && put(text))
          // Windows may not let the app read the clipboard: said, not swallowed.
          .catch(() => app.fail('Could not read the clipboard. Press Ctrl+V to paste.')),
    });
  }
  if (box.value) items.push({ label: 'Select all', action: () => (box.focus(), box.select()) });
  return items;
}

export const contextMenu = new ContextMenu();
