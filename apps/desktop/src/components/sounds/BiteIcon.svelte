<script lang="ts">
  /**
   * A sound button's icon: an emoji, or the picture the button carries in its sound file
   * (the sticker chosen as its icon). `bite` is one of this user's buttons; `friend`, a
   * friend's, whose picture comes with their sound. Until a picture is read, and when
   * there is none, the speaker shows.
   */
  import { sounding } from '../../lib/sounding.svelte';
  import { iconSticker, stickers } from '../../lib/stickers.svelte';
  import type { OwnBite, SoundCard } from '../../lib/sounds';

  let { icon, bite, friend }: { icon: string; bite?: OwnBite; friend?: { node: string; card: SoundCard } } = $props();

  const sticker = $derived(iconSticker(icon));
  const url = $derived.by(() => {
    if (sticker === null) return null;
    if (friend) return sounding.friend(friend.node, friend.card);
    // A button being made has no file yet: the sticker itself.
    return (bite && sounding.own(bite)) || stickers.url(sticker, true) || null;
  });
</script>

{#if sticker === null}
  {icon || '🔊'}
{:else if url}
  <img src={url} alt="" draggable="false" />
{:else}
  🔊
{/if}

<style>
  img {
    max-width: 80%;
    max-height: 80%;
    object-fit: contain;
  }
</style>
