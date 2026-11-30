/**
 * The app's key binds: the list Settings › System › Hot keys shows and changes, and the
 * handler that does what a pressed key is bound to. They work while the main window has
 * the keyboard, not from other apps; the game share's overlay is the one that does from
 * anywhere, while this PC hosts a game share (`overlay.rs`). What the user changed is kept in this web view's
 * storage; everything else is the default.
 */
import { app } from './app.svelte';

export interface Bind {
  id: string;
  /** Where it applies: the heading it is listed under. */
  mode: string;
  what: string;
  /** 'keys': one combination. 'modifier': the keys held with one of 1 to 9. */
  kind: 'keys' | 'modifier';
  default: string;
}

export const BINDS: Bind[] = [
  { id: 'settings', mode: 'Anywhere', what: 'Open or close Settings', kind: 'keys', default: 'Ctrl+,' },
  { id: 'group', mode: 'Anywhere', what: 'Open the group in that place on the left', kind: 'modifier', default: 'Ctrl' },
  { id: 'channelUp', mode: 'Anywhere', what: 'The text channel above', kind: 'keys', default: 'Alt+Up' },
  { id: 'channelDown', mode: 'Anywhere', what: 'The text channel below', kind: 'keys', default: 'Alt+Down' },
  { id: 'mute', mode: 'Voice chat', what: 'Mute or unmute your microphone', kind: 'keys', default: 'Ctrl+Shift+M' },
  { id: 'deafen', mode: 'Voice chat', what: 'Deafen or undeafen', kind: 'keys', default: 'Ctrl+Shift+D' },
  { id: 'share', mode: 'Voice chat', what: 'Share your screen', kind: 'keys', default: 'Ctrl+Shift+S' },
  { id: 'leave', mode: 'Voice chat', what: 'Leave the call', kind: 'keys', default: 'Ctrl+Shift+H' },
  { id: 'soundboard', mode: 'Voice chat', what: 'Open the sound board', kind: 'keys', default: 'Ctrl+Shift+B' },
  { id: 'gameOverlay', mode: 'Game share', what: 'Open or close the overlay while playing or hosting', kind: 'keys', default: 'Ctrl+Shift+G' },
];

const KEY = 'aw.hotkeys';

/** What the user changed, by bind: a combination, or '' for a bind with no keys. */
function load(): Record<string, string> {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? '{}') as Record<string, unknown>;
    return Object.fromEntries(Object.entries(saved).filter(([id, v]) => typeof v === 'string' && BINDS.some((b) => b.id === id))) as Record<string, string>;
  } catch {
    return {};
  }
}

class Hotkeys {
  changed = $state<Record<string, string>>(load());

  /** The keys a bind has now; '' for none. */
  keys(id: string): string {
    return this.changed[id] ?? BINDS.find((b) => b.id === id)?.default ?? '';
  }

  isDefault(id: string): boolean {
    return !(id in this.changed);
  }

  /** Gives a bind its keys ('' for none). Another bind of the same kind that had them loses them. */
  set(id: string, keys: string) {
    const bind = BINDS.find((b) => b.id === id);
    if (!bind) return;
    const next = { ...this.changed };
    if (keys) for (const other of BINDS) if (other.id !== id && other.kind === bind.kind && this.keys(other.id) === keys) next[other.id] = '';
    if (keys === bind.default) delete next[id];
    else next[id] = keys;
    this.save(next);
  }

  /** Back to the keys it came with. */
  reset(id: string) {
    const bind = BINDS.find((b) => b.id === id);
    if (bind) this.set(id, bind.default);
  }

  private save(next: Record<string, string>) {
    this.changed = next;
    try {
      localStorage.setItem(KEY, JSON.stringify(next));
    } catch {
      // Storage refused: the binds hold until the app closes.
    }
  }
}

export const hotkeys = new Hotkeys();

const MODIFIER_KEYS = ['Control', 'Shift', 'Alt', 'Meta'];

/** The modifiers held, as they are written in a bind: "Ctrl+Shift". */
export function modifiers(e: KeyboardEvent): string {
  return [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Win'].filter(Boolean).join('+');
}

/** A key's name by where it is on the keyboard, so a bind is the same on any layout. */
function keyName(e: KeyboardEvent): string {
  const code = e.code;
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit\d$/.test(code)) return code.slice(5);
  if (/^Numpad\d$/.test(code)) return `Num ${code.slice(6)}`;
  if (/^Arrow/.test(code)) return code.slice(5);
  const named: Record<string, string> = { Comma: ',', Period: '.', Slash: '/', Backslash: '\\', Semicolon: ';', Quote: "'", BracketLeft: '[', BracketRight: ']', Minus: '-', Equal: '=', Backquote: '`', Space: 'Space' };
  return named[code] ?? code;
}

/** The combination a key press is, as a bind is written: "Ctrl+Shift+M". None for a modifier alone. */
export function combination(e: KeyboardEvent): string | null {
  if (MODIFIER_KEYS.includes(e.key)) return null;
  return [modifiers(e), keyName(e)].filter(Boolean).join('+');
}

/** Whether what has the keyboard is somewhere text is typed. */
function typing(): boolean {
  const el = document.activeElement as HTMLElement | null;
  return !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable);
}

/**
 * Does what the key pressed is bound to, if it is one of the main window's. `busy`: a
 * window of the app's own is open over it (the share picker, the camera preview).
 */
export function hotkey(e: KeyboardEvent, does: { share: () => void; busy: boolean }) {
  // A key held down counts once, or mute would flip with every repeat.
  if (e.repeat) return;
  const pressed = combination(e);
  if (!pressed) return;
  // A bind with no Ctrl, Alt or Win in it is a letter where text is typed.
  if (!e.ctrlKey && !e.altKey && !e.metaKey && typing()) return;
  const is = (id: string) => hotkeys.keys(id) === pressed;
  // The digit keys by where they are: on some keyboards (AZERTY) they type something
  // else without Shift.
  const digit = /^Digit[1-9]$/.test(e.code) ? Number(e.code.slice(5)) : 0;
  const held = modifiers(e);
  let done = true;
  if (is('settings')) {
    // Opens Settings, or closes it; never in place of another window that is open.
    if (app.popup?.kind === 'settings') app.popup = null;
    else if (!app.popup && !does.busy) app.popup = { kind: 'settings' };
    else done = false;
  } else if (app.popup || does.busy) {
    // A window is open: the keys are its own. The rest act on what is behind it (the
    // group, the channel, the call), where what they did would not be seen.
    done = false;
  } else if (digit && held && hotkeys.keys('group') === held && !app.studio) {
    const g = app.social?.groups[digit - 1];
    if (g) app.openGroup(g.id);
    else done = false;
  } else if ((is('channelUp') || is('channelDown')) && !app.studio) {
    const up = is('channelUp');
    const rooms = (app.currentGroup?.channels ?? []).filter((c) => c.kind === 'text').map((c) => c.room);
    const at = rooms.indexOf(app.room ?? '');
    const to = rooms[at + (up ? -1 : 1)];
    if (!app.chats && to && (at >= 0 || !up)) app.room = to;
    else done = false;
  } else if (app.me?.voice) {
    if (is('mute')) void app.toggleMute();
    else if (is('deafen')) void app.toggleDeafen();
    else if (is('leave')) void app.leaveVoice();
    else if (is('share')) does.share();
    else if (is('soundboard')) app.popup = { kind: 'soundboard' };
    else done = false;
  } else done = false;
  if (done) e.preventDefault();
}
