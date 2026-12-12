<script lang="ts">
  /**
   * The people who play in a game share, one row each, in the host's order: the number is
   * the controller the person is, then (for the host) a handle the row is dragged by to
   * give it another place, the name, how far away they are, and their inputs: a keyboard
   * and a mouse when those are played with, a gamepad when controllers are.
   *
   * An input that is off is its crossed-out glyph in rose. The host switches each on and
   * off with a click; with the pointer on one that is on, it shows the crossed-out glyph
   * it would become. Everyone else sees the same and can press nothing.
   *
   * It is the same list in the game share's widget and in the overlay, on the host's PC
   * and on a player's: what it shows is handed to it, and what the host does in it is
   * handed back (`onset`, `onmove`).
   */
  import type { IconName } from '../../lib/icons';
  import { grip } from '../../lib/reorder';
  import { DEVICE_NAME, devicesOf, type Controller, type Device } from '../../lib/gameShare.svelte';
  import type { PlayerRow } from '../../lib/gameView.svelte';
  import Icon from '../Icon.svelte';

  let {
    players,
    controller,
    single = false,
    host = false,
    large = false,
    onset,
    onmove,
  }: {
    players: PlayerRow[];
    controller: Controller;
    /** Everyone plays as one controller: every row is controller 1. */
    single?: boolean;
    /** This PC hosts: the rows can be dragged and the inputs switched. */
    host?: boolean;
    /** In the overlay: larger rows. */
    large?: boolean;
    onset?: (peer: string, device: Device, on: boolean) => void;
    onmove?: (peer: string, onto: string) => void;
  } = $props();

  const devices = $derived(devicesOf(controller));
  const GLYPH: Record<Device, [IconName, IconName]> = { keys: ['keyboard', 'keyboard-off'], mouse: ['mouse', 'mouse-off'], pad: ['gamepad', 'gamepad-off'] };
  const size = $derived(large ? 22 : 18);
</script>

<div class="players" class:large role="list" aria-label="Players">
  {#each players as p, i (p.id)}
    <div class="player" role="listitem" data-reorder="player" data-id={p.id}>
      <span class="index" aria-label="Controller {single ? 1 : i + 1}">{single ? 1 : i + 1}</span>
      {#if host}
        <span class="grip" aria-hidden="true" use:grip={{ list: 'player', id: p.id, onmove: (onto) => onmove?.(p.id, onto) }}><Icon name="grip-vertical" size={16} /></span>
      {/if}
      <span class="name">{p.name}</span>
      {#if p.ping}<span class="ping">{p.ping}</span>{/if}
      {#each devices as d (d)}
        {@const on = p.on.includes(d)}
        {#if host}
          <button class="input" class:on aria-pressed={on} aria-label="{p.name}'s {DEVICE_NAME[d]} is {on ? 'on' : 'off'}" onclick={() => onset?.(p.id, d, !on)}>
            <span class="as-is"><Icon name={GLYPH[d][on ? 0 : 1]} {size} /></span>
            <!-- With the pointer on one that is on: what it becomes. -->
            {#if on}<span class="turns"><Icon name={GLYPH[d][1]} {size} /></span>{/if}
          </button>
        {:else}
          <span class="input" class:on role="img" aria-label="{p.name}'s {DEVICE_NAME[d]} is {on ? 'on' : 'off'}"><Icon name={GLYPH[d][on ? 0 : 1]} {size} /></span>
        {/if}
      {/each}
    </div>
  {:else}
    <p class="nobody">Nobody else is in the call yet.</p>
  {/each}
</div>

<style>
  .players {
    display: flex;
    flex-direction: column;
    gap: var(--gap-xs);
    min-width: 0;
  }
  .player {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    min-height: 28px;
    border-radius: var(--r-sm);
  }
  .large .player {
    min-height: 40px;
    font-size: var(--fs-lg);
  }
  .player:global([data-dragging]) {
    outline: var(--border-w) dashed var(--c-text);
    opacity: var(--dim);
  }
  /* The controller's number: the same width whatever it is, so the rows line up. */
  .index {
    flex: none;
    min-width: 1.4em;
    text-align: center;
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .grip {
    display: flex;
    flex: none;
    padding: var(--gap-sm) 0;
    color: var(--c-muted);
    cursor: grab;
    touch-action: none;
  }
  .grip:hover {
    color: var(--c-text);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ping {
    flex: none;
    color: var(--c-subtle);
    font-size: var(--fs-sm);
    font-variant-numeric: tabular-nums;
  }
  /* An input: on, in the text's color; off, crossed out in rose. */
  .input {
    flex: none;
    display: inline-flex;
    padding: var(--gap-xs);
    border: 0;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-rose);
  }
  .input.on {
    color: var(--c-text);
  }
  .input span {
    display: inline-flex;
  }
  button.input {
    cursor: pointer;
  }
  /* The host's pointer on one that is on: the crossed-out glyph, in rose, that a click makes it. */
  .input .turns,
  button.input.on:hover .as-is,
  button.input.on:focus-visible .as-is {
    display: none;
  }
  button.input.on:hover .turns,
  button.input.on:focus-visible .turns {
    display: inline-flex;
    color: var(--c-rose);
  }
  button.input:focus-visible {
    outline: var(--border-w-2) solid var(--c-foam);
    outline-offset: 1px;
  }
  .nobody {
    margin: 0;
    color: var(--c-muted);
    font-size: var(--fs-sm);
  }
</style>
