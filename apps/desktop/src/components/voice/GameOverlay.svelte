<script lang="ts">
  /**
   * The game share's overlay: a panel against the left side of the screen, over the game,
   * which slides in from the left while what is behind it dims. It lists the players as
   * the game share's widget does (the controller each is, how far away, their inputs) and
   * says how input stands. The host switches inputs and orders the players in it, and
   * ends the share; a player leaves full screen or stops watching from it (the player
   * itself has no buttons).
   *
   * Under the players are the volumes: on a player's PC the game's sound, and for
   * everyone each other person's voice.
   *
   * It is as tall as what it lists, and never shorter than a set height; with more people
   * than the screen has room for, the lists scroll.
   *
   * It is opened and closed with the key bound to it (Ctrl+Shift+G unless changed), and
   * closed with a click on the dimmed game. On a player's PC it is in the full-screen
   * player, which is left only from here; on the host's it is a window of its own over
   * the game (`OverlayWindow`). While the host's is open nobody's input is taken.
   */
  import { cubicOut } from 'svelte/easing';
  import { fade, fly } from 'svelte/transition';
  import type { Controller, Device } from '../../lib/gameShare.svelte';
  import type { PlayerRow, VoiceRow } from '../../lib/gameView.svelte';
  import Level from '../Level.svelte';
  import GamePlayers from './GamePlayers.svelte';
  import Icon from '../Icon.svelte';

  let {
    title,
    status,
    players,
    controller,
    single = false,
    host = false,
    voices = [],
    stream,
    keys,
    onvolume,
    onstream,
    onset,
    onmove,
    onclose,
    onleave,
    onquit,
    onstop,
  }: {
    title: string;
    /** How input stands now, in a sentence. */
    status: string;
    players: PlayerRow[];
    controller: Controller;
    single?: boolean;
    host?: boolean;
    /** Everyone else in the call, and how loud each one's voice is here. */
    voices?: VoiceRow[];
    /** A player's: how loud the game's sound is here, 0 to 1. */
    stream?: number;
    onvolume?: (peer: string, volume: number) => void;
    onstream?: (volume: number) => void;
    /** The keys that open and close it, as they are written ("Ctrl+Shift+G"). */
    keys: string;
    onset?: (peer: string, device: Device, on: boolean) => void;
    onmove?: (peer: string, onto: string) => void;
    onclose: () => void;
    /** A player's: leaves full screen. */
    onleave?: () => void;
    /** A player's: stops watching the game. */
    onquit?: () => void;
    /** The host's: ends the game share. */
    onstop?: () => void;
  } = $props();

  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const MS = still ? 0 : 240;
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="dim" transition:fade={{ duration: MS }} onclick={onclose}></div>
<div class="side">
  <aside class="overlay" aria-label="Game overlay" transition:fly={{ x: -420, duration: MS, easing: cubicOut, opacity: 1 }}>
    <header>
      <Icon name="gamepad" size={24} />
      <span class="title">{title}</span>
    </header>
    <p class="status">{status}</p>
    <div class="list">
      <GamePlayers {players} {controller} {single} {host} large {onset} {onmove} />
    </div>
    {#if voices.length || onstream}
      <section class="list sound" aria-label="Volume">
        <span class="cap">Volume</span>
        {#if onstream}
          <div class="vol">
            <span class="who">Game</span>
            <Level value={Math.round((stream ?? 1) * 100)} max={100} mark={0} label="The game's volume" oninput={(v) => onstream(v / 100)} />
          </div>
        {/if}
        {#each voices as v (v.id)}
          <div class="vol">
            <span class="who">{v.name}</span>
            <Level value={Math.round(v.volume * 100)} label="{v.name}'s voice" oninput={(x) => onvolume?.(v.id, x / 100)} />
          </div>
        {/each}
      </section>
    {/if}
    <footer>
      <span class="keys">{keys} closes this</span>
      {#if onleave}<button class="btn" onclick={onleave}>Leave full screen</button>{/if}
      {#if onquit}<button class="btn stop" onclick={onquit}>Stop watching</button>{/if}
      {#if onstop}<button class="btn stop" onclick={onstop}>Stop game share</button>{/if}
    </footer>
  </aside>
</div>

<style>
  /* The game behind it, dimmer. */
  .dim {
    position: absolute;
    inset: 0;
    z-index: 20;
    background: var(--scrim);
  }
  /* Against the left side, in the middle of its height; only the panel itself takes the pointer. */
  .side {
    position: absolute;
    inset: 0 auto 0 0;
    z-index: 21;
    display: flex;
    align-items: center;
    padding: 24px 0;
    pointer-events: none;
  }
  .overlay {
    width: min(400px, 86vw);
    min-height: min(380px, 100%);
    max-height: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--step);
    padding: calc(2 * var(--step));
    border: var(--border-w) solid var(--border);
    border-left: 0;
    border-radius: 0 var(--r-lg) var(--r-lg) 0;
    pointer-events: auto;
    background: var(--c-base);
    color: var(--c-text);
    box-shadow: var(--shadow);
    cursor: default;
    user-select: none;
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--step);
    color: var(--c-iris);
  }
  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--c-text);
    font-size: var(--fs-lg);
    font-weight: var(--fw-bold);
  }
  .status {
    margin: 0;
    color: var(--c-subtle);
  }
  /* As tall as its rows; with more than there is room for, it scrolls. */
  .list {
    flex: 0 1 auto;
    min-height: 44px;
    overflow-y: auto;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  .sound {
    display: flex;
    flex-direction: column;
    gap: var(--gap-xs);
  }
  .cap {
    padding: var(--gap-xs) var(--gap-sm);
    color: var(--c-muted);
    font-size: var(--fs-sm);
  }
  .vol {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--step);
    min-height: 32px;
    padding: 0 var(--gap) 0 var(--gap-sm);
  }
  .who {
    flex: none;
    width: 38%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* At the foot of the panel while it is taller than what it lists. */
  footer {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    margin-top: auto;
  }
  .keys {
    flex: 1;
    color: var(--c-muted);
    font-size: var(--fs-sm);
  }
  .stop {
    border-color: var(--c-love);
    color: var(--c-love);
  }
</style>
