<script lang="ts">
  /** A card-like panel over the app (group options, tunnel, invites), closed with Escape or a click outside. */
  import type { Snippet } from 'svelte';

  let { onclose, width = 380, at = 'center', children }: { onclose: () => void; width?: number; at?: 'center' | 'panel'; children: Snippet } = $props();
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" class:panel={at === 'panel'} onclick={onclose}>
  <div class="card" style:width="{width}px" onclick={(e) => e.stopPropagation()}>
    <!-- What scrolls is inside the card, so the card's rounded corners cut the scroll bar as they cut everything else. -->
    <div class="inside">{@render children()}</div>
  </div>
</div>

<style>
  .veil {
    position: fixed;
    inset: 0;
    z-index: 50;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--scrim);
  }
  .veil.panel {
    align-items: flex-start;
    justify-content: flex-start;
    padding: 150px 0 0 120px;
    background: var(--scrim-light);
  }
  .card {
    max-width: 92vw;
    max-height: 86vh;
    display: flex;
    overflow: hidden;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  .inside {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--step);
    padding: var(--pad-2);
  }
  /* The bar keeps clear of the corners. */
  .inside::-webkit-scrollbar-track {
    margin: var(--r-md) 0;
  }
</style>
