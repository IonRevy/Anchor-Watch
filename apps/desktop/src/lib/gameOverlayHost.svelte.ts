// The game share's overlay on the host's PC. The host plays in another app's window, so
// the overlay is a window of its own over the game (`overlay.rs`, `OverlayWindow.svelte`)
// and its key is asked of Windows while the share runs. That window is another page: this
// one sends it what to show whenever that changes, and does what is pressed in it.
//
// While it is open nobody's input is taken (`gameShare.hold`).
//
// In a plain browser there is no other window: the main window shows it itself (`App`).
import { isTauri, invoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import { app } from './app.svelte';
import { gameShare, type Device } from './gameShare.svelte';
import { gameView, setVoiceVolume, watchPings, type GameView } from './gameView.svelte';
import { hotkeys } from './hotkeys.svelte';

/** How long the overlay takes to slide away before its window goes. */
const AWAY_MS = 260;

/** What the overlay's window is sent: what to show, and whether it is open (false: slide away). */
export interface OverlayState {
  open: boolean;
  view: GameView | null;
  keys: string;
}

/** What is pressed in the overlay's window, sent back. */
export type OverlayAct = { t: 'ready' } | { t: 'close' } | { t: 'stop' } | { t: 'set'; peer: string; device: Device; on: boolean } | { t: 'move'; peer: string; onto: string } | { t: 'volume'; peer: string; volume: number };

class HostOverlay {
  open = $state(false);
  pings = $state<Record<string, number | null>>({});
  private started = false;

  /** What it shows now. */
  get view(): GameView | null {
    const mine = gameShare.mine;
    return mine && app.me ? gameView(app.me.id, mine, this.pings) : null;
  }

  /** Once, from the main window: follows the game share and the overlay's window. */
  start() {
    if (this.started) return;
    this.started = true;
    gameShare.onhost = (on) => {
      if (!on) this.show(false);
      if (isTauri()) void invoke('game_overlay_arm', { keys: on ? hotkeys.keys('gameOverlay') || 'Ctrl+Shift+G' : null }).catch((e) => app.fail(String(e)));
    };
    if (isTauri()) {
      void listen('game-overlay-key', () => this.toggle());
      void listen<OverlayAct>('game-overlay-act', (e) => this.act(e.payload));
    }
    $effect.root(() => {
      // How far away the players are, while it is open.
      $effect(() => {
        if (!this.open) return;
        return watchPings(() => (gameShare.mine && app.me ? gameShare.players(app.me.id, gameShare.mine) : []), (got) => (this.pings = got));
      });
      // The window is told whatever it shows, whenever that changes.
      $effect(() => {
        if (this.open) this.send();
      });
      // The keys were changed while a share runs: Windows is asked for the new ones.
      $effect(() => {
        const keys = hotkeys.keys('gameOverlay') || 'Ctrl+Shift+G';
        if (isTauri() && gameShare.mine) void invoke('game_overlay_arm', { keys }).catch((e) => app.fail(String(e)));
      });
    });
  }

  private send() {
    if (isTauri()) void emit('game-overlay-state', { open: this.open, view: this.view, keys: hotkeys.keys('gameOverlay') || 'Ctrl+Shift+G' } satisfies OverlayState);
  }

  toggle() {
    this.show(!this.open);
  }

  show(on: boolean) {
    if (on === this.open || (on && !gameShare.mine)) return;
    this.open = on;
    gameShare.hold(on);
    if (!isTauri()) return;
    if (on) {
      void invoke('game_overlay_show', { on: true }).catch((e) => app.fail(String(e)));
    } else {
      // It slides away first; then its window goes and the game has the keyboard again.
      this.send();
      setTimeout(() => !this.open && void invoke('game_overlay_show', { on: false }).catch(() => {}), AWAY_MS);
    }
  }

  act(a: OverlayAct) {
    if (a.t === 'ready') this.send();
    else if (a.t === 'close') this.show(false);
    else if (a.t === 'stop') {
      this.show(false);
      void gameShare.stop();
    } else if (a.t === 'set') void gameShare.set(a.peer, a.device, a.on);
    else if (a.t === 'move') gameShare.move(a.peer, a.onto);
    else if (a.t === 'volume') setVoiceVolume(a.peer, a.volume);
  }
}

export const hostOverlay = new HostOverlay();
