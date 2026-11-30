<script lang="ts">
  /**
   * The game share's overlay as a window of its own, on the host's PC: the app's page with
   * nothing behind it, on top of the game. It shows what the main window sends it
   * (`gameOverlayHost`) and sends back what is pressed in it; it keeps nothing itself.
   */
  import { onDestroy, onMount } from 'svelte';
  import { emit, listen } from '@tauri-apps/api/event';
  import GameOverlay from '../components/voice/GameOverlay.svelte';
  import type { OverlayAct, OverlayState } from '../lib/gameOverlayHost.svelte';

  let state = $state<OverlayState>({ open: false, view: null, keys: '' });
  let off: (() => void) | undefined;

  const act = (a: OverlayAct) => void emit('game-overlay-act', a);

  onMount(async () => {
    off = await listen<OverlayState>('game-overlay-state', (e) => (state = e.payload));
    // Here now: the main window says what to show.
    act({ t: 'ready' });
  });
  onDestroy(() => off?.());
</script>

{#if state.open && state.view}
  {@const view = state.view}
  <GameOverlay
    title={view.title}
    status={view.status}
    players={view.players}
    controller={view.controller}
    single={view.single}
    host
    keys={state.keys}
    onset={(peer, device, on) => act({ t: 'set', peer, device, on })}
    voices={view.voices}
    onvolume={(peer, volume) => act({ t: 'volume', peer, volume })}
    onmove={(peer, onto) => act({ t: 'move', peer, onto })}
    onclose={() => act({ t: 'close' })}
    onstop={() => act({ t: 'stop' })}
  />
{/if}
