<script lang="ts">
  // The app's own notices, along the bottom of the window and over everything else: a
  // failure (something went wrong) as a pill in the love color with a button that puts it
  // away, anything else as a plain pill that goes by itself. One line each. What other
  // people do (a call, a message, a sound) is not shown here: those are their own notices.
  import Icon from './Icon.svelte';
  import { app } from '../lib/app.svelte';

  let box = $state<HTMLElement>();
  // In the top layer while there is something to show, so a list or a menu that is open
  // does not cover it.
  $effect(() => {
    if (!box) return;
    if (app.notices.length && !box.matches(':popover-open')) box.showPopover();
    if (!app.notices.length && box.matches(':popover-open')) box.hidePopover();
  });
</script>

<div class="notices" popover="manual" bind:this={box} data-over-settings>
  {#each app.notices as n (n.id)}
    <div class="notice" class:failure={n.failure} role={n.failure ? 'alert' : 'status'}>
      <span class="words">{n.text}</span>
      {#if n.failure}
        <button class="x" aria-label="Close this notice" onclick={() => app.dismiss(n.id)}><Icon name="circle-x" size={18} /></button>
      {/if}
    </div>
  {/each}
</div>

<style>
  .notices {
    position: fixed;
    inset: auto auto calc(3 * var(--step)) 50%;
    transform: translateX(-50%);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--gap);
    width: max-content;
    max-width: min(calc(80 * var(--step)), 90vw);
    margin: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-text);
    overflow: visible;
    pointer-events: none;
  }
  .notices:not(:popover-open) {
    display: none;
  }
  .notice {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--gap);
    max-width: 100%;
    min-height: calc(4 * var(--step));
    padding: 0 var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-pill);
    background: var(--c-overlay);
    box-shadow: var(--shadow);
    font-size: var(--fs-sm);
    pointer-events: auto;
    user-select: text;
  }
  .notice.failure {
    border-color: var(--c-love);
    background: var(--c-love);
    /* The button sits a step from the pill's end. */
    padding-right: var(--pad-1);
  }
  .words {
    padding: var(--gap-sm) 0;
    text-align: center;
    overflow-wrap: anywhere;
  }
  .x {
    flex: none;
    display: grid;
    place-items: center;
    width: calc(2 * var(--step));
    height: calc(2 * var(--step));
    padding: 0;
    border: 0;
    border-radius: var(--r-pill);
    background: none;
    color: inherit;
    cursor: pointer;
  }
  .x:hover,
  .x:focus-visible {
    background: color-mix(in srgb, var(--c-text) 20%, transparent);
  }
</style>
