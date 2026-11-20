// A viewer's keyboard and mouse, or their controller, taken while a game share's stream is
// full screen and sent to the host. Nothing here waits: a press goes out the moment it happens, on a channel
// that never holds a packet back for one that was lost. So each packet carries more than
// itself (`game.rs` has the layout): the mouse's movement and the wheel as totals since
// this began, and the newest presses, numbered. The host works out what is new to it, and
// a packet that never arrives is made up for by the next.
//
// The pointer is locked to the picture (it then gives the mouse's own movement, as a
// mouse plugged into the host would), and keys go to the host only while it is. The
// keyboard is locked too where the web view can, so Escape and the like reach the game;
// full screen is then left by holding Escape, as the web view itself says.
//
// When the host asked for a controller, it is the controller that is read instead, as the
// web view lays every controller out (the "standard" layout: an Xbox pad's A and a
// PlayStation pad's cross are the same button), and every packet carries all of it as it
// is now. The mouse and keyboard stay this PC's own.
//
// In a remote desktop the pointer is not locked: where it is over the picture is where
// the host's pointer goes on that screen, and every packet says where that is now. The
// Windows keys are sent too (the host passes them on only then).

/** The presses a packet carries, at most (`MOST_EVENTS` in game.rs). */
const MOST_EVENTS = 16;
/** Moves are sent at most this often; a press is always sent at once. */
const MOVE_GAP_MS = 4;
/** With nothing happening, a packet still goes this often: it repeats the newest presses, and says we are still here. */
const BEAT_MS = 100;
/** A controller is read this often: the web view has its newest state no more often than that. */
const PAD_MS = 4;

/** What kind a controller is, as the host is told: none, Xbox, PlayStation, or another kind. */
export type PadKind = 0 | 1 | 2 | 3;

/** A controller as it is now, in the web's standard layout. */
export interface PadState {
  kind: PadKind;
  /** Bit `i`: button `i` is down (0 A or cross … 16 the guide or PS button, 17 the touchpad). */
  buttons: number;
  /** The triggers, 0 to 255. */
  lt: number;
  rt: number;
  /** The sticks, -32767 to 32767; down and right are more. */
  lx: number;
  ly: number;
  rx: number;
  ry: number;
}

const NO_PAD: PadState = { kind: 0, buttons: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 };

/** What kind of controller the web view says this is, by its name. */
export function padKind(id: string): PadKind {
  if (/054c|dualshock|dualsense|playstation|wireless controller/i.test(id)) return 2;
  if (/045e|xinput|xbox/i.test(id)) return 1;
  return 3;
}

/** A controller the web view reads, as the host is told it. Only one laid out the standard way can be passed on. */
export function padState(pad: Gamepad): PadState | null {
  if (pad.mapping !== 'standard' || !pad.connected) return null;
  let buttons = 0;
  pad.buttons.slice(0, 18).forEach((b, i) => {
    if (b.pressed) buttons |= 1 << i;
  });
  const stick = (v: number | undefined) => Math.round(Math.max(-1, Math.min(1, v ?? 0)) * 32767);
  const trigger = (b: GamepadButton | undefined) => Math.round(Math.max(0, Math.min(1, b?.value ?? 0)) * 255);
  return { kind: padKind(pad.id), buttons, lt: trigger(pad.buttons[6]), rt: trigger(pad.buttons[7]), lx: stick(pad.axes[0]), ly: stick(pad.axes[1]), rx: stick(pad.axes[2]), ry: stick(pad.axes[3]) };
}

/** The controller to pass on: of those laid out the standard way, the one touched last. */
export function newestPad(): PadState | null {
  let best: Gamepad | null = null;
  for (const pad of navigator.getGamepads?.() ?? []) {
    if (pad && pad.connected && pad.mapping === 'standard' && (!best || pad.timestamp > best.timestamp)) best = pad;
  }
  return best ? padState(best) : null;
}

/** Each key's scan code (set 1), by where it is on the keyboard; `0xE0` in the high byte: an extended key. */
const SCAN: Record<string, number> = {
  Escape: 0x01, Digit1: 0x02, Digit2: 0x03, Digit3: 0x04, Digit4: 0x05, Digit5: 0x06, Digit6: 0x07, Digit7: 0x08, Digit8: 0x09, Digit9: 0x0a, Digit0: 0x0b,
  Minus: 0x0c, Equal: 0x0d, Backspace: 0x0e, Tab: 0x0f,
  KeyQ: 0x10, KeyW: 0x11, KeyE: 0x12, KeyR: 0x13, KeyT: 0x14, KeyY: 0x15, KeyU: 0x16, KeyI: 0x17, KeyO: 0x18, KeyP: 0x19, BracketLeft: 0x1a, BracketRight: 0x1b,
  Enter: 0x1c, ControlLeft: 0x1d,
  KeyA: 0x1e, KeyS: 0x1f, KeyD: 0x20, KeyF: 0x21, KeyG: 0x22, KeyH: 0x23, KeyJ: 0x24, KeyK: 0x25, KeyL: 0x26, Semicolon: 0x27, Quote: 0x28, Backquote: 0x29,
  ShiftLeft: 0x2a, Backslash: 0x2b,
  KeyZ: 0x2c, KeyX: 0x2d, KeyC: 0x2e, KeyV: 0x2f, KeyB: 0x30, KeyN: 0x31, KeyM: 0x32, Comma: 0x33, Period: 0x34, Slash: 0x35, ShiftRight: 0x36,
  NumpadMultiply: 0x37, AltLeft: 0x38, Space: 0x39, CapsLock: 0x3a,
  F1: 0x3b, F2: 0x3c, F3: 0x3d, F4: 0x3e, F5: 0x3f, F6: 0x40, F7: 0x41, F8: 0x42, F9: 0x43, F10: 0x44,
  Numpad7: 0x47, Numpad8: 0x48, Numpad9: 0x49, NumpadSubtract: 0x4a, Numpad4: 0x4b, Numpad5: 0x4c, Numpad6: 0x4d, NumpadAdd: 0x4e,
  Numpad1: 0x4f, Numpad2: 0x50, Numpad3: 0x51, Numpad0: 0x52, NumpadDecimal: 0x53,
  IntlBackslash: 0x56, F11: 0x57, F12: 0x58,
  NumpadEnter: 0xe01c, ControlRight: 0xe01d, NumpadDivide: 0xe035, PrintScreen: 0xe037, AltRight: 0xe038,
  Home: 0xe047, ArrowUp: 0xe048, PageUp: 0xe049, ArrowLeft: 0xe04b, ArrowRight: 0xe04d, End: 0xe04f, ArrowDown: 0xe050, PageDown: 0xe051,
  Insert: 0xe052, Delete: 0xe053, ContextMenu: 0xe05d,
  // The Windows keys: the host passes them on only in a remote desktop.
  MetaLeft: 0xe05b, MetaRight: 0xe05c,
};

const KEY_DOWN = 1;
const KEY_UP = 2;
const BUTTON_DOWN = 3;
const BUTTON_UP = 4;

/** The scan code of a key by its `code`, or undefined for one that is not passed on. */
export const scanCode = (code: string): number | undefined => SCAN[code];

/** What has happened since a viewer began, and the packets that say so. Apart from the page, so it can be tried on its own. */
export class InputState {
  private run = (Math.random() * 0x100000000) >>> 0;
  private number = 0;
  private x = 0;
  private y = 0;
  private wheel = 0;
  private side = 0;
  private newest = 0;
  private events: [number, number][] = [];
  /** What is held now: `k<code>` or `b<button>`. */
  private held = new Set<string>();
  private fx = 0;
  private fy = 0;
  private padNow: PadState = NO_PAD;
  /** Where the pointer is over a screen's picture: the channel, and how far across and down (0 to 65535). */
  private pointNow: { channel: number; x: number; y: number } | null = null;

  /** The pointer is here on channel `channel`'s picture: `x` and `y` from 0 (left, top) to 1. */
  point(channel: number, x: number, y: number) {
    const part = (v: number) => Math.round(Math.max(0, Math.min(1, v)) * 65535);
    this.pointNow = { channel, x: part(x), y: part(y) };
  }

  /** The controller as it is now (null: there is none). True if that is another state than before. */
  pad(state: PadState | null): boolean {
    const next = state ?? NO_PAD;
    const now = this.padNow;
    const same = next.kind === now.kind && next.buttons === now.buttons && next.lt === now.lt && next.rt === now.rt && next.lx === now.lx && next.ly === now.ly && next.rx === now.rx && next.ry === now.ry;
    this.padNow = next;
    return !same;
  }

  /** The mouse moved by this much (it may be a part of a count: the rest is kept for the next). */
  move(dx: number, dy: number) {
    this.fx += dx;
    this.fy += dy;
    const [ix, iy] = [Math.trunc(this.fx), Math.trunc(this.fy)];
    this.fx -= ix;
    this.fy -= iy;
    this.x = (this.x + ix) | 0;
    this.y = (this.y + iy) | 0;
  }

  /** The wheel turned: up and right are more, 120 for one notch. */
  turn(up: number, right: number) {
    this.wheel = (this.wheel + Math.round(up)) | 0;
    this.side = (this.side + Math.round(right)) | 0;
  }

  private press(kind: number, code: number) {
    this.newest = (this.newest + 1) >>> 0;
    this.events.push([kind, code]);
    if (this.events.length > MOST_EVENTS) this.events.shift();
  }

  key(code: number, down: boolean) {
    if (down) this.held.add(`k${code}`);
    else if (!this.held.delete(`k${code}`)) return;
    this.press(down ? KEY_DOWN : KEY_UP, code);
  }

  button(n: number, down: boolean) {
    if (n < 0 || n > 4) return;
    if (down) this.held.add(`b${n}`);
    else if (!this.held.delete(`b${n}`)) return;
    this.press(down ? BUTTON_DOWN : BUTTON_UP, n);
  }

  /** Everything held is let go. True if anything was. */
  release(): boolean {
    const held = [...this.held];
    for (const h of held) {
      const n = Number(h.slice(1));
      if (h[0] === 'k') this.key(n, false);
      else this.button(n, false);
    }
    return held.length > 0;
  }

  /** The next packet: everything as it stands now. */
  packet(): Uint8Array {
    this.number = (this.number + 1) >>> 0;
    const out = new Uint8Array(30 + this.events.length * 3 + 16 + 10);
    const dv = new DataView(out.buffer);
    out[0] = 3;
    dv.setUint32(1, this.run, true);
    dv.setUint32(5, this.number, true);
    dv.setInt32(9, this.x, true);
    dv.setInt32(13, this.y, true);
    dv.setInt32(17, this.wheel, true);
    dv.setInt32(21, this.side, true);
    dv.setUint32(25, this.newest, true);
    out[29] = this.events.length;
    this.events.forEach(([kind, code], i) => {
      out[30 + i * 3] = kind;
      dv.setUint16(31 + i * 3, code, true);
    });
    const at = 30 + this.events.length * 3;
    const pad = this.padNow;
    out[at] = pad.kind;
    dv.setUint32(at + 2, pad.buttons >>> 0, true);
    out[at + 6] = pad.lt;
    out[at + 7] = pad.rt;
    dv.setInt16(at + 8, pad.lx, true);
    dv.setInt16(at + 10, pad.ly, true);
    dv.setInt16(at + 12, pad.rx, true);
    dv.setInt16(at + 14, pad.ry, true);
    const point = this.pointNow;
    if (point) {
      out[at + 16] = 1;
      dv.setUint16(at + 18, point.x, true);
      dv.setUint16(at + 20, point.y, true);
      dv.setUint32(at + 22, point.channel >>> 0, true);
    }
    return out;
  }
}

type KeyboardLock = { lock?: (keys?: string[]) => Promise<void>; unlock?: () => void };

/** How input is taken: the pointer locked to the picture (a game), a controller read, or the pointer followed over the picture (a remote desktop). */
export type CaptureMode = 'lock' | 'pad' | 'point';

/**
 * Takes the keyboard and mouse over `target` (or reads the controller) and sends what
 * they do with `send`, from `start` to `stop`.
 */
export class InputCapture {
  private state = new InputState();
  private sentAt = 0;
  private due: ReturnType<typeof setTimeout> | null = null;
  private beat: ReturnType<typeof setInterval> | null = null;
  private reading: ReturnType<typeof setInterval> | null = null;
  private running = false;
  /** Input is going to the host: the pointer is locked to the picture, or a controller is being read. */
  locked = false;
  /** The keyboard is locked too: Escape goes to the game, and holding it leaves full screen. */
  keysLocked = false;

  constructor(
    private target: HTMLElement,
    private send: (bytes: Uint8Array) => void,
    private onchange: () => void,
    private mode: CaptureMode = 'lock',
    /** For `point`: which of the host's channels the picture is, and the element that shows it. */
    private channel = 0,
    private picture: () => Element | null = () => null,
  ) {}

  /** The host asked for a controller: it is read, and the keyboard and mouse are left alone. */
  private get pad() {
    return this.mode === 'pad';
  }
  /** A click that only took control is not the host's: it is swallowed, down and up. */
  private swallow = false;

  start() {
    if (this.running) return;
    this.running = true;
    if (this.pad) {
      this.reading = setInterval(() => this.readPad(), PAD_MS);
      this.beat = setInterval(() => this.locked && this.flush(true), BEAT_MS);
      window.addEventListener('blur', this.onBlur);
      return;
    }
    const o = { capture: true } as const;
    document.addEventListener('pointerlockchange', this.onLock);
    document.addEventListener('keydown', this.onKey, o);
    document.addEventListener('keyup', this.onKey, o);
    document.addEventListener('mousedown', this.onButton, o);
    document.addEventListener('mouseup', this.onButton, o);
    document.addEventListener('wheel', this.onWheel, { capture: true, passive: false });
    // The mouse's every report where the web view gives them, else one for each picture drawn.
    document.addEventListener('onpointerrawupdate' in document ? 'pointerrawupdate' : 'mousemove', this.onMove as EventListener, o);
    window.addEventListener('blur', this.onBlur);
    if (this.mode === 'point') document.addEventListener('mousemove', this.onPoint, o);
    this.beat = setInterval(() => this.locked && this.flush(true), BEAT_MS);
    const keyboard = (navigator as Navigator & { keyboard?: KeyboardLock }).keyboard;
    keyboard
      ?.lock?.()
      .then(() => {
        this.keysLocked = this.running;
        this.onchange();
      })
      .catch(() => {});
    // A game's pointer is asked for at once; a remote desktop's is taken with a click on the picture.
    if (this.mode === 'lock') this.lock();
  }

  /** The controller as it is now: sent when it changed, and whether there is one is told. */
  private readPad() {
    const state = document.hasFocus() ? newestPad() : null;
    const changed = this.state.pad(state);
    if (!!state !== this.locked) {
      this.locked = !!state;
      this.onchange();
    }
    if (changed) this.flush(true);
  }

  /** Asks for the pointer: at the start, and again on a click after it was let go. */
  lock() {
    if (this.pad || !this.running) return;
    if (this.mode === 'point') {
      // Nothing to lock: from this click on, the pointer over the picture is the host's.
      if (this.locked) return;
      this.locked = true;
      this.swallow = true;
      this.flush(true);
      this.onchange();
      return;
    }
    if (document.pointerLockElement === this.target) return;
    // The mouse's own counts, without this PC's pointer speed on top of the host's.
    const ask = this.target.requestPointerLock as (o?: { unadjustedMovement: boolean }) => Promise<void> | void;
    try {
      const asked = ask.call(this.target, { unadjustedMovement: true });
      if (asked instanceof Promise) asked.catch(() => void Promise.resolve(ask.call(this.target)).catch(() => {}));
    } catch {
      // Asked for again on the next click.
    }
  }

  stop() {
    if (!this.running) return;
    this.running = false;
    this.letGo();
    if (this.reading) clearInterval(this.reading);
    this.reading = null;
    // The controller at rest, said once more: the host lets go of it.
    if (this.pad && this.state.pad(null)) this.send(this.state.packet());
    document.removeEventListener('pointerlockchange', this.onLock);
    document.removeEventListener('keydown', this.onKey, true);
    document.removeEventListener('keyup', this.onKey, true);
    document.removeEventListener('mousedown', this.onButton, true);
    document.removeEventListener('mouseup', this.onButton, true);
    document.removeEventListener('wheel', this.onWheel, true);
    document.removeEventListener('pointerrawupdate', this.onMove as EventListener, true);
    document.removeEventListener('mousemove', this.onMove as EventListener, true);
    window.removeEventListener('blur', this.onBlur);
    if (this.beat) clearInterval(this.beat);
    if (this.due) clearTimeout(this.due);
    this.beat = this.due = null;
    (navigator as Navigator & { keyboard?: KeyboardLock }).keyboard?.unlock?.();
    this.keysLocked = false;
    if (document.pointerLockElement === this.target) document.exitPointerLock();
    document.removeEventListener('mousemove', this.onPoint, true);
    this.locked = false;
  }

  /** Whatever is held is let go at the host too, now. */
  private letGo() {
    if (this.state.release()) this.flush(true);
  }

  /** Sends a packet: at once, or for a move no sooner than a moment after the last. */
  private flush(now: boolean) {
    const since = performance.now() - this.sentAt;
    if (!now && since < MOVE_GAP_MS) {
      this.due ??= setTimeout(() => this.flush(true), MOVE_GAP_MS - since);
      return;
    }
    if (this.due) clearTimeout(this.due);
    this.due = null;
    this.sentAt = performance.now();
    this.send(this.state.packet());
  }

  private onLock = () => {
    if (this.mode !== 'lock') return;
    const locked = document.pointerLockElement === this.target;
    if (locked === this.locked) return;
    this.locked = locked;
    if (locked) this.flush(true);
    else this.letGo();
    this.onchange();
  };

  private onBlur = () => {
    this.letGo();
    if (this.pad && this.state.pad(null)) this.flush(true);
  };

  private onKey = (e: KeyboardEvent) => {
    if (!this.locked) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const code = scanCode(e.code);
    if (code === undefined) return;
    this.state.key(code, e.type === 'keydown');
    this.flush(true);
  };

  private onButton = (e: MouseEvent) => {
    if (!this.locked) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (this.swallow) {
      if (e.type === 'mouseup') this.swallow = false;
      return;
    }
    if (this.mode === 'point') this.aim(e);
    this.state.button(e.button, e.type === 'mousedown');
    this.flush(true);
  };

  private onWheel = (e: WheelEvent) => {
    if (!this.locked) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const legacy = e as WheelEvent & { wheelDeltaX?: number; wheelDeltaY?: number };
    this.state.turn(legacy.wheelDeltaY ?? -e.deltaY * 1.2, -(legacy.wheelDeltaX ?? -e.deltaX * 1.2));
    this.flush(true);
  };

  /** Where the pointer is over the picture, as the host is told it. */
  private aim(e: MouseEvent) {
    const r = this.picture()?.getBoundingClientRect();
    if (!r || r.width < 1 || r.height < 1) return;
    this.state.point(this.channel, (e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height);
  }

  private onPoint = (e: MouseEvent) => {
    if (!this.locked) return;
    this.aim(e);
    this.flush(false);
  };

  private onMove = (e: MouseEvent) => {
    if (!this.locked || this.mode !== 'lock') return;
    const ratio = window.devicePixelRatio || 1;
    this.state.move(e.movementX * ratio, e.movementY * ratio);
    this.flush(false);
  };
}
