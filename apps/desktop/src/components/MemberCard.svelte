<script lang="ts">
  /**
   * A member's card on its own, beside the member list, level with the member clicked.
   * Opened from a group, its More Options side has Kick from Group.
   */
  import { app } from '../lib/app.svelte';
  import FriendCard from './FriendCard.svelte';

  let { id, group, top }: { id: string; group: string | null; top: number } = $props();

  const CARD_HEIGHT = 470;
  const GAP = 16;

  const close = () => (app.popup = null);

  /** Just left of the member list. */
  const right = $derived.by(() => {
    const list = document.querySelector('.members')?.getBoundingClientRect();
    return list ? window.innerWidth - list.left + GAP : 360;
  });
  const y = $derived(Math.max(40, Math.min(top - 20, window.innerHeight - CARD_HEIGHT - GAP)));
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && close()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={close}></div>
<div class="spot" style:top="{y}px" style:right="{right}px">
  {#key id}
    <FriendCard {id} {group} />
  {/key}
</div>

<style>
  .veil {
    position: fixed;
    inset: 0;
    z-index: 40;
  }
  .spot {
    position: fixed;
    z-index: 41;
  }
</style>
