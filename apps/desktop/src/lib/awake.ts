// Keeps the screen on while a stream fills it: Windows is asked not to turn the display
// off (or sleep) for as long as any player in this window is full screen. Watching, no
// key is pressed and the mouse is still; without this the screen would go dark.
// The same holds for a game share: the people playing fill their screen with it, and the
// host's own keyboard and mouse are still while others play.

import { invoke, isTauri } from '@tauri-apps/api/core';

const holding = new Set<symbol>();

/** `who` (a player) fills the screen now, or no longer does. */
export function keepAwake(who: symbol, on: boolean) {
  const before = holding.size > 0;
  if (on) holding.add(who);
  else holding.delete(who);
  const now = holding.size > 0;
  if (now !== before && isTauri()) void invoke('keep_display_awake', { on: now }).catch(() => {});
}
