<script lang="ts">
  /** A card-like panel over the app (group options, tunnel, invites), closed with Escape or a click outside. */
  import type { Snippet } from 'svelte';

  let { onclose, width = 380, at = 'center', children }: { onclose: () => void; width?: number; at?: 'center' | 'panel'; children: Snippet } = $props();
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" class:panel={at === 'panel'} onclick={onclose}>
  <div class="card" style:width="{width}px" onclick={(e) => e.stopPropagation()}>
    {@render children()}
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
    background: #0007;
  }
  .veil.panel {
    align-items: flex-start;
    justify-content: flex-start;
    padding: 150px 0 0 120px;
    background: #0004;
  }
  .card {
    max-width: 92vw;
    max-height: 86vh;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: 0 20px 50px #000a;
  }
</style>
