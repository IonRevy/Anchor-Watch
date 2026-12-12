// The call's controls under the window's preview in the taskbar: leave, mute and deafen,
// shown while in a call. The back end hands them to Windows (`thumbbar.rs`); here they are
// drawn (the app's own icons, white on a dark taskbar and dark on a light one) and a press
// does what the same button in the call panel does.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { iconSvg, type IconName } from './icons';

/** What the buttons show. */
export type CallState = { inCall: boolean; muted: boolean; deafened: boolean };

/** The buttons' ids, as Windows tells a press. */
const LEAVE = 1;
const MUTE = 2;
const DEAFEN = 3;

/** An icon's side as it is handed over (pixels): Windows makes it the size its taskbar wants. */
const SIDE = 32;
/** The icons are lines a 24th of their side thick: too thin to read at the taskbar's size. */
const LINE = '1.75';

const drawn = new Map<string, Promise<number[]>>();

/** An icon's pixels in `color`, drawn once. */
function pixels(name: IconName, color: string): Promise<number[]> {
  const key = `${name} ${color}`;
  let made = drawn.get(key);
  if (!made) {
    made = new Promise<number[]>((resolve, reject) => {
      const svg = iconSvg(name).replaceAll('currentColor', color).replaceAll('stroke-width="1"', `stroke-width="${LINE}"`);
      const image = new Image();
      image.onload = () => {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = SIDE;
        const c = canvas.getContext('2d');
        if (!c) return reject(new Error('no canvas'));
        // The whole of the icon's space: Windows sets the button's size, and the icon's
        // inside it, so filling it is all that makes the drawing larger.
        c.drawImage(image, 0, 0, SIDE, SIDE);
        resolve(Array.from(c.getImageData(0, 0, SIDE, SIDE).data));
      };
      image.onerror = () => reject(new Error(`the ${name} icon could not be drawn`));
      image.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
    });
    drawn.set(key, made);
  }
  return made;
}

let light: Promise<boolean> | null = null;
let last: CallState | null = null;
/** One hand-over at a time, in order: the latest state is what Windows ends with. */
let going: Promise<void> = Promise.resolve();

async function give(state: CallState) {
  light ??= invoke<boolean>('taskbar_light').catch(() => false);
  const color = (await light) ? '#1b1b1b' : '#ffffff';
  const micOff = state.muted || state.deafened;
  const hidden = !state.inCall;
  const button = async (id: number, icon: IconName, tip: string, disabled = false) => ({ id, tip, rgba: await pixels(icon, color), side: SIDE, hidden, disabled });
  const buttons = await Promise.all([
    button(LEAVE, 'phone-off', 'Leave the call'),
    button(MUTE, micOff ? 'mic-off' : 'mic', state.deafened ? 'Muted while deafened' : state.muted ? 'Unmute' : 'Mute', state.deafened),
    button(DEAFEN, state.deafened ? 'headphone-off' : 'headphones', state.deafened ? 'Undeafen' : 'Deafen'),
  ]);
  await invoke('set_thumb_buttons', { buttons });
}

/** Shows the call's controls in the taskbar as they are now. */
export function showCallButtons(state: CallState) {
  if (!isTauri()) return;
  if (last && last.inCall === state.inCall && last.muted === state.muted && last.deafened === state.deafened) return;
  // Out of a call and never shown: nothing to hand over yet.
  if (!last && !state.inCall) return;
  last = { ...state };
  going = going.then(() => give(state)).catch((e) => console.warn('taskbar buttons:', e));
}

/**
 * Listens for the buttons being pressed. `act` does what a button says; the function
 * returned stops listening.
 */
export async function watchCallButtons(act: { leave: () => void; mute: () => void; deafen: () => void }): Promise<() => void> {
  if (!isTauri()) return () => {};
  const offPress = await listen<number>('thumb-button', (e) => {
    if (e.payload === LEAVE) act.leave();
    else if (e.payload === MUTE) act.mute();
    else if (e.payload === DEAFEN) act.deafen();
  });
  // The taskbar started again: its buttons are gone, and are given anew.
  const offReset = await listen('thumb-bar-reset', () => {
    const state = last;
    last = null;
    if (state?.inCall) showCallButtons(state);
  });
  return () => {
    offPress();
    offReset();
  };
}
