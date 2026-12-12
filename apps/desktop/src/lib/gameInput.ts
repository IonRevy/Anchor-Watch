// A viewer's keyboard and mouse, or their controller, taken while a game share's stream is
// full screen and sent to the host. Nothing here waits: a press goes out the moment it happens, on a channel
// that never holds a packet back for one that was lost. So each packet carries more than
// itself (`game.rs` has the layout): the mouse's movement and the wheel as totals since
// this began, and the newest presses, numbered. The host works out what is new to it, and
// a packet that never arrives is made up for by the next.
//
// The pointer is locked to the picture (it then gives the mouse's own movement, as a
// mouse plugged into the host would), and keys go to the host only while it is. The
// keyboard is locked too where the web view can, so Escape and the like reach the game.
// (The web view ends its own full screen when Escape is held; the player stays the
// screen all the same, and is left only from its overlay: `StreamView`.)
//
// When the host asked for a controller, every packet carries all of one as it is now, in
// the layout the web view gives every controller (the "standard" one: an Xbox pad's A and
// a PlayStation pad's cross are the same button). It is the controller held here, or one
// made of the keyboard and mouse; and where the keyboard and mouse were asked for, a
// controller held here is made into those (see the end of this file). An input the host
// switched off is not sent at all, and with none on nothing is taken or sent.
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

/** What kind a controller is, on this side only (the host is told just that there is one): none, Xbox, PlayStation, or another kind. */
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
    out[at] = pad.kind ? 1 : 0;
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

// ---- Making what the host asked for of what is held here
//
// The host asks for one thing: the keyboard and mouse, an XInput controller or a
// PlayStation one. Whoever holds that sends it as it is. Whoever holds something else
// sends the same thing, made here of what they hold, so the host's PC never has to know:
//
// - A controller of the other kind: the web view lays every controller out the same way,
//   so it is passed on as it stands, without what the kind asked for has no place for (an
//   XInput controller has no touchpad to press).
// - A controller where the keyboard and mouse were asked for: `PadAsKeys`.
// - The keyboard and mouse where a controller was asked for: `KeysAsPad`.
//
// The two tables below are what a key or a button stands for: the usual places in a game
// played either way (move with the left stick or WASD, look with the right stick or the
// mouse, the triggers the mouse's buttons).

/** Scan codes used by the tables, by name. */
const K = { W: 0x11, A: 0x1e, S: 0x1f, D: 0x20, Space: 0x39, Ctrl: 0x1d, C: 0x2e, R: 0x13, F: 0x21, Q: 0x10, E: 0x12, Tab: 0x0f, Esc: 0x01, Shift: 0x2a, V: 0x2f, Up: 0xe048, Down: 0xe050, Left: 0xe04b, Right: 0xe04d } as const;

/** A controller's buttons in the standard layout, by number. */
const B = { A: 0, B: 1, X: 2, Y: 3, LB: 4, RB: 5, Back: 8, Start: 9, L3: 10, R3: 11, Up: 12, Down: 13, Left: 14, Right: 15, Touchpad: 17 } as const;

/** Each controller button's key, where the keyboard and mouse were asked for. */
const BUTTON_KEY: [number, number][] = [
  [B.A, K.Space],
  [B.B, K.Ctrl],
  [B.X, K.R],
  [B.Y, K.F],
  [B.LB, K.Q],
  [B.RB, K.E],
  [B.Back, K.Tab],
  [B.Start, K.Esc],
  [B.L3, K.Shift],
  [B.R3, K.V],
  [B.Up, K.Up],
  [B.Down, K.Down],
  [B.Left, K.Left],
  [B.Right, K.Right],
];
/** Each key's controller button, where a controller was asked for: the same pairs the other way, and C beside Ctrl. */
const KEY_BUTTON = new Map<number, number>([...BUTTON_KEY.map(([button, key]) => [key, button] as [number, number]), [K.C, B.B]]);

/** How far a stick or trigger is pushed before it counts as a key held, and how far back before it is let go. */
const PUSHED = 0.5;
const LET_GO = 0.35;
/** The right stick as the mouse: this many counts a second pushed all the way, less (by the square) pushed part of the way. */
const LOOK_SPEED = 1600;
/** A stick this close to its middle is at rest. */
const DEAD = 0.14;
/** The mouse as the right stick: this many counts in one reading push it all the way. */
const FULL_LOOK = 14;

/**
 * A controller as the keyboard and mouse: the left stick is W, A, S and D, the right
 * stick moves the mouse, the triggers are its buttons (right: the left button), and each
 * button is a key. Tells `state` what that makes happen; true when anything did.
 */
export class PadAsKeys {
  private keys = new Set<number>();
  private buttons = new Set<number>();

  private hold<T>(held: Set<T>, what: T, down: boolean, tell: (what: T, down: boolean) => void): boolean {
    if (down === held.has(what)) return false;
    if (down) held.add(what);
    else held.delete(what);
    tell(what, down);
    return true;
  }

  /** `pad`: as it stands now (null: none, everything is let go). `ms`: how long since it was last read. `keys`, `mouse`: which of the two is switched on. */
  read(pad: PadState | null, ms: number, state: InputState, on: { keys: boolean; mouse: boolean }): boolean {
    let changed = false;
    const key = (code: number, down: boolean) => (changed = this.hold(this.keys, code, down && on.keys, (c, d) => state.key(c, d)) || changed);
    const button = (n: number, down: boolean) => (changed = this.hold(this.buttons, n, down && on.mouse, (b, d) => state.button(b, d)) || changed);
    // Pushed past one mark it is held; back under a lower one it is let go, so it does not flutter between.
    const past = (held: boolean, v: number) => v > (held ? LET_GO : PUSHED);
    const p = pad ?? NO_PAD;
    const [lx, ly] = [p.lx / 32767, p.ly / 32767];
    key(K.W, past(this.keys.has(K.W), -ly));
    key(K.S, past(this.keys.has(K.S), ly));
    key(K.A, past(this.keys.has(K.A), -lx));
    key(K.D, past(this.keys.has(K.D), lx));
    for (const [b, code] of BUTTON_KEY) key(code, (p.buttons & (1 << b)) !== 0);
    button(0, past(this.buttons.has(0), p.rt / 255));
    button(2, past(this.buttons.has(2), p.lt / 255));
    if (pad && on.mouse) {
      const curve = (v: number) => (Math.abs(v) < DEAD ? 0 : Math.sign(v) * ((Math.abs(v) - DEAD) / (1 - DEAD)) ** 2);
      const [dx, dy] = [curve(p.rx / 32767), curve(p.ry / 32767)];
      if (dx || dy) {
        state.move((dx * LOOK_SPEED * ms) / 1000, (dy * LOOK_SPEED * ms) / 1000);
        changed = true;
      }
    }
    return changed;
  }
}

/**
 * The keyboard and mouse as a controller: W, A, S and D are the left stick, the mouse
 * moves the right stick (as far as the mouse is fast, back to rest when it stops), its
 * buttons are the triggers, and each key is a button.
 */
export class KeysAsPad {
  private keys = new Set<number>();
  private buttons = new Set<number>();
  private dx = 0;
  private dy = 0;
  private rx = 0;
  private ry = 0;

  key(code: number, down: boolean) {
    if (down) this.keys.add(code);
    else this.keys.delete(code);
  }

  button(n: number, down: boolean) {
    if (down) this.buttons.add(n);
    else this.buttons.delete(n);
  }

  move(dx: number, dy: number) {
    this.dx += dx;
    this.dy += dy;
  }

  /** Everything is let go. */
  rest() {
    this.keys.clear();
    this.buttons.clear();
    this.dx = this.dy = this.rx = this.ry = 0;
  }

  /** The controller this makes now, of `kind`. Called once for each reading: the mouse's movement since the last is used up. */
  state(kind: PadKind): PadState {
    let buttons = 0;
    for (const code of this.keys) {
      const b = KEY_BUTTON.get(code);
      if (b !== undefined) buttons |= 1 << b;
    }
    const axis = (less: number, more: number) => (this.keys.has(more) ? 1 : 0) - (this.keys.has(less) ? 1 : 0);
    let [lx, ly] = [axis(K.A, K.D), axis(K.W, K.S)];
    // Two keys at once push the stick to its rim, not past it.
    if (lx && ly) [lx, ly] = [lx * Math.SQRT1_2, ly * Math.SQRT1_2];
    // The stick follows the mouse's speed, eased so a slow hand is not a twitching stick.
    const toward = (now: number, moved: number) => now * 0.55 + Math.max(-1, Math.min(1, moved / FULL_LOOK)) * 0.45;
    this.rx = toward(this.rx, this.dx);
    this.ry = toward(this.ry, this.dy);
    this.dx = this.dy = 0;
    const stick = (v: number) => (Math.abs(v) < 0.02 ? 0 : Math.round(Math.max(-1, Math.min(1, v)) * 32767));
    return { kind, buttons, lt: this.buttons.has(2) ? 255 : 0, rt: this.buttons.has(0) ? 255 : 0, lx: stick(lx), ly: stick(ly), rx: stick(this.rx), ry: stick(this.ry) };
  }
}

/** A controller as the kind asked for: itself, said to be that kind, without what that kind has no place for. */
export function padAs(pad: PadState, kind: 1 | 2): PadState {
  return { ...pad, kind, buttons: kind === 1 ? pad.buttons & ~(1 << B.Touchpad) : pad.buttons };
}

type KeyboardLock = { lock?: (keys?: string[]) => Promise<void>; unlock?: () => void };

/** What a capture is told: what the host asked for, and which of this PC's inputs it switched on. */
export interface CaptureOptions {
  /** What the host asked for. */
  want: 'keyboard' | 'xbox' | 'playstation';
  /** A remote desktop: the pointer is followed over the picture, not locked to it. */
  desktop: boolean;
  /** The inputs switched on. One that is off sends nothing at all. */
  keys: boolean;
  mouse: boolean;
  pad: boolean;
  /** For a remote desktop: which of the host's channels the picture is, and the element that shows it. */
  channel: number;
  picture: () => Element | null;
  /** A key press that is the app's own while playing (the overlay's): it is not sent, and is left for the page. */
  own: (e: KeyboardEvent) => boolean;
}

/**
 * Takes what is held here over `target` and sends what the host asked for with `send`,
 * from `start` to `stop`.
 */
export class InputCapture {
  private state = new InputState();
  private sentAt = 0;
  private due: ReturnType<typeof setTimeout> | null = null;
  private beat: ReturnType<typeof setInterval> | null = null;
  private reading: ReturnType<typeof setInterval> | null = null;
  private readAt = 0;
  private running = false;
  private asKeys = new PadAsKeys();
  private asPad = new KeysAsPad();
  /** The pointer is this capture's: locked to the picture, or (a remote desktop) taken with a click. */
  private pointer = false;
  /** A controller is held here and being read. */
  private padHeld = false;
  /** Input is going to the host: the pointer is the game's, or a controller is being read. */
  locked = false;
  /** A controller is what is held here (it is read); else the keyboard and mouse are. */
  holdsPad = false;

  constructor(
    private target: HTMLElement,
    private send: (bytes: Uint8Array) => void,
    private onchange: () => void,
    private options: CaptureOptions,
  ) {}

  /** A controller was asked for. */
  private get wantsPad() {
    return this.options.want !== 'keyboard';
  }
  private get kind(): 1 | 2 {
    return this.options.want === 'playstation' ? 2 : 1;
  }
  /** The pointer is followed over the picture (a remote desktop played with the keyboard and mouse). */
  private get points() {
    return this.options.desktop && !this.wantsPad;
  }
  /** A click that only took control is not the host's: it is swallowed, down and up. */
  private swallow = false;

  start() {
    if (this.running) return;
    this.running = true;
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
    if (this.points) document.addEventListener('mousemove', this.onPoint, o);
    this.beat = setInterval(() => this.locked && this.flush(true), BEAT_MS);
    // A controller held here is read whatever was asked for: passed on, or made keys of.
    this.readAt = performance.now();
    this.reading = setInterval(() => this.readPad(), PAD_MS);
    const keyboard = (navigator as Navigator & { keyboard?: KeyboardLock }).keyboard;
    // Escape and the like go to the game, not to the web view.
    keyboard?.lock?.().catch(() => {});
    // A game's pointer is asked for at once; a remote desktop's is taken with a click on the picture.
    if (!this.points) this.lock();
  }

  private settle() {
    const locked = this.pointer || this.padHeld;
    if (locked === this.locked && this.padHeld === this.holdsPad) return;
    this.locked = locked;
    this.holdsPad = this.padHeld;
    this.onchange();
  }

  /**
   * The controller as it is now. Where one was asked for it is passed on (as the kind
   * asked for), or, with none held, made of the keyboard and mouse; where the keyboard
   * and mouse were asked for it is made into those.
   */
  private readPad() {
    const now = performance.now();
    const ms = Math.min(50, now - this.readAt);
    this.readAt = now;
    const held = document.hasFocus() ? newestPad() : null;
    const was = this.padHeld;
    this.padHeld = !!held;
    if (was !== this.padHeld) this.settle();
    if (this.wantsPad) {
      if (!this.options.pad) return;
      // The keyboard and mouse stand in only while the pointer is the game's.
      const stands = held ? padAs(held, this.kind) : this.pointer ? this.asPad.state(this.kind) : null;
      if (this.state.pad(stands)) this.flush(true);
    } else if (!this.points && this.asKeys.read(held, ms, this.state, this.options)) {
      this.flush(true);
    }
  }

  /** Asks for the pointer: at the start, and again on a click after it was let go. */
  lock() {
    if (!this.running) return;
    if (this.points) {
      // Nothing to lock: from this click on, the pointer over the picture is the host's.
      if (this.pointer) return;
      this.pointer = true;
      this.swallow = true;
      this.flush(true);
      this.settle();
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
    this.asKeys.read(null, 0, this.state, this.options);
    this.asPad.rest();
    this.letGo();
    if (this.reading) clearInterval(this.reading);
    this.reading = null;
    // The controller at rest, said once more: the host lets go of it.
    if (this.wantsPad && this.state.pad(null)) this.send(this.state.packet());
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
    if (document.pointerLockElement === this.target) document.exitPointerLock();
    document.removeEventListener('mousemove', this.onPoint, true);
    this.pointer = this.padHeld = this.locked = this.holdsPad = false;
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
    if (this.points) return;
    const locked = document.pointerLockElement === this.target;
    if (locked === this.pointer) return;
    this.pointer = locked;
    if (locked) this.flush(true);
    else {
      this.asPad.rest();
      this.letGo();
    }
    this.settle();
  };

  private onBlur = () => {
    this.asKeys.read(null, 0, this.state, this.options);
    this.asPad.rest();
    this.letGo();
    if (this.wantsPad && this.state.pad(null)) this.flush(true);
  };

  private onKey = (e: KeyboardEvent) => {
    // The app's own key while playing: not the game's, and what is held is let go for it.
    if (this.options.own(e)) {
      this.asPad.rest();
      this.letGo();
      return;
    }
    if (!this.pointer) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const code = scanCode(e.code);
    if (code === undefined) return;
    if (this.wantsPad) return this.asPad.key(code, e.type === 'keydown');
    if (!this.options.keys) return;
    this.state.key(code, e.type === 'keydown');
    this.flush(true);
  };

  private onButton = (e: MouseEvent) => {
    if (!this.pointer) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (this.swallow) {
      if (e.type === 'mouseup') this.swallow = false;
      return;
    }
    if (this.wantsPad) return this.asPad.button(e.button, e.type === 'mousedown');
    if (!this.options.mouse) return;
    if (this.points) this.aim(e);
    this.state.button(e.button, e.type === 'mousedown');
    this.flush(true);
  };

  private onWheel = (e: WheelEvent) => {
    if (!this.pointer) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (this.wantsPad || !this.options.mouse) return;
    const legacy = e as WheelEvent & { wheelDeltaX?: number; wheelDeltaY?: number };
    this.state.turn(legacy.wheelDeltaY ?? -e.deltaY * 1.2, -(legacy.wheelDeltaX ?? -e.deltaX * 1.2));
    this.flush(true);
  };

  /** Where the pointer is over the picture, as the host is told it. */
  private aim(e: MouseEvent) {
    const r = this.options.picture()?.getBoundingClientRect();
    if (!r || r.width < 1 || r.height < 1) return;
    this.state.point(this.options.channel, (e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height);
  }

  private onPoint = (e: MouseEvent) => {
    if (!this.pointer || !this.options.mouse) return;
    this.aim(e);
    this.flush(false);
  };

  private onMove = (e: MouseEvent) => {
    if (!this.pointer || this.points) return;
    const ratio = window.devicePixelRatio || 1;
    if (this.wantsPad) return this.asPad.move(e.movementX * ratio, e.movementY * ratio);
    if (!this.options.mouse) return;
    this.state.move(e.movementX * ratio, e.movementY * ratio);
    this.flush(false);
  };
}
