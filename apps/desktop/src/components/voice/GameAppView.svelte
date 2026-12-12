<script lang="ts">
  /**
   * A plugin's game (`gameApps.svelte.ts`), over the middle of the window while this PC is
   * in one: a line of the app's on top (what is played, how it stands, who is in it, and the
   * buttons that put it away and leave it), and under it the game's page in a frame.
   *
   * The frame is shut in: it has an origin of its own (`sandbox` without `allow-same-origin`:
   * no storage, nothing of this page), may only run scripts and hold the pointer where it is
   * while something is dragged (`allow-pointer-lock`), and can be on no address but
   * the plugin's game pages (this page's `frame-src`; the pages' own policy lets them load
   * nothing else, `gamepages.rs`). What it has is `postMessage` to this page. Files dropped
   * on it are handed to its page (`gameApps.dropped`).
   *
   * A page that asked for it (`ready` with `panel`) is shown as a panel of the app's: under
   * a pattern (PatternBackdrop.svelte) the box is see-through like the others and so is the
   * frame, whose page is handed the panels' colors and leaves its own background out.
   *
   * Put away, the frame stays as it is, hidden: the page keeps running, and the game's
   * widget in the call brings it back.
   */
  import { onDestroy, onMount } from 'svelte';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { gameApps } from '../../lib/gameApps.svelte';
  import Icon from '../Icon.svelte';

  const game = $derived(gameApps.current);
  const found = $derived(game ? gameApps.partOf(game) : null);
  const mine = $derived(!!game && game.host === app.me?.id);
  const names = $derived(game ? game.players.map((id) => (id === app.me?.id ? 'You' : (app.person(id)?.name ?? 'Someone'))) : []);

  let frame = $state<HTMLIFrameElement | null>(null);
  // The page is talked to through the frame's window, which is there once the frame is.
  $effect(() => {
    gameApps.attach(frame?.contentWindow ?? null);
    return () => gameApps.attach(null);
  });

  // The keys are the game's as soon as it is shown (opened, or brought back), with no click
  // on it first: a page in a frame cannot take them itself. Not while something is being
  // typed elsewhere in the app.
  function keys() {
    if (!frame || !gameApps.shown || app.studio) return;
    const at = document.activeElement;
    if (at instanceof HTMLElement && (at.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(at.tagName))) return;
    frame.focus({ preventScroll: true });
  }
  $effect(() => {
    if (frame && gameApps.shown && !app.studio) keys();
  });

  // Files dropped on the frame are the game's: the app is told of every drop on the window
  // (the frame's page hears of none), so the ones that land on the frame are handed on.
  let offDrop: (() => void) | null = null;
  let gone = false;
  onMount(async () => {
    if (!isTauri()) return;
    const off = await getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type !== 'drop' || !e.payload.paths.length || !frame || !gameApps.shown || app.studio || app.popup) return;
      const r = frame.getBoundingClientRect();
      // (The drop's place comes in the screen's own pixels.)
      const x = e.payload.position.x / devicePixelRatio - r.left;
      const y = e.payload.position.y / devicePixelRatio - r.top;
      if (x >= 0 && y >= 0 && x <= r.width && y <= r.height) void gameApps.dropped(e.payload.paths, x, y);
    });
    if (gone) off();
    else offDrop = off;
  });
  onDestroy(() => {
    gone = true;
    offDrop?.();
  });
</script>

{#if game}
  <section class="game" class:away={!gameApps.shown || app.studio} class:as-panel={gameApps.panel} data-panel={gameApps.panel ? '' : undefined} aria-label={game.name}>
    <header>
      <span class="glyph" aria-hidden="true">
        {#if found?.part.game?.glyph}{@html found.part.game.glyph}{:else}<Icon name="gamepad" size={20} />{/if}
      </span>
      <span class="name">{game.name}</span>
      {#if gameApps.status}<span class="status">{gameApps.status}</span>{/if}
      <span class="people" aria-label={names.join(', ')}><Icon name="users" size={16} />{game.players.length}</span>
      <button class="btn" onclick={() => (gameApps.shown = false)}>Put away</button>
      <button class="btn stop" onclick={() => gameApps.leave()}>{mine ? 'End game' : 'Leave'}</button>
    </header>
    {#if gameApps.address}
      {#key gameApps.address}
        <iframe bind:this={frame} title={game.name} src={gameApps.address} sandbox="allow-scripts allow-pointer-lock" referrerpolicy="no-referrer" onload={keys} class:clear={gameApps.backdrop} style:color-scheme={gameApps.backdrop ? (gameApps.dark ? 'dark' : 'light') : null}></iframe>
      {/key}
    {:else}
      <p class="muted">Games run in the Anchor Watch app.</p>
    {/if}
  </section>
{/if}

<style>
  .game {
    position: absolute;
    inset: 0;
    z-index: 3;
    display: flex;
    flex-direction: column;
    /* A panel like the call's stage: the same border and corners, which cut the page's too. */
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  /* Put away: there, running, and out of sight and reach. */
  .game.away {
    visibility: hidden;
    pointer-events: none;
  }
  header {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--step);
    padding: var(--pad-1) var(--pad-2);
    border-bottom: var(--border-w) solid var(--border);
  }
  .glyph {
    width: 20px;
    height: 20px;
    display: flex;
    color: var(--c-iris);
  }
  .glyph :global(svg) {
    width: 100%;
    height: 100%;
  }
  .name {
    font-weight: var(--fw-bold);
    white-space: nowrap;
  }
  .status {
    flex: 1;
    min-width: 0;
    color: var(--c-subtle);
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .people {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: var(--gap-sm);
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .status + .people {
    margin-left: 0;
  }
  .stop {
    border-color: var(--c-love);
    color: var(--c-love);
  }
  iframe {
    flex: 1;
    min-height: 0;
    width: 100%;
    border: none;
    background: var(--c-base);
  }
  /* A pattern shows through the page: the frame is only see-through while it has the page's own side (dark or light). */
  iframe.clear {
    background: transparent;
  }
  .muted {
    margin: var(--pad-2);
    color: var(--c-muted);
  }
</style>
