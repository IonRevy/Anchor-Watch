<script lang="ts">
  /**
   * Chooses a sound button's icon: every emoji, or (switched over) this user's stickers.
   * Four rows show at a time; the rest scroll (no scroll bar is drawn).
   */
  import { onMount } from 'svelte';
  import { allEmoji } from '../../lib/emoji';
  import { iconSticker, stickerIcon, stickers } from '../../lib/stickers.svelte';
  import Segmented from '../Segmented.svelte';

  let { value = $bindable() }: { value: string } = $props();

  // svelte-ignore state_referenced_locally
  let kind = $state<'emoji' | 'stickers'>(iconSticker(value) === null ? 'emoji' : 'stickers');
  const emoji = allEmoji();
  const chosen = $derived(iconSticker(value));

  onMount(() => void stickers.refresh().catch(() => {}));
</script>

<div class="picker">
  <Segmented
    label="Icon"
    fill
    value={kind}
    options={[
      { id: 'emoji', label: 'Emojis', icon: 'smile' },
      { id: 'stickers', label: 'Stickers', icon: 'sticker' },
    ]}
    onchange={(id) => (kind = id as 'emoji' | 'stickers')}
  />
  {#if kind === 'emoji'}
    <div class="grid" role="listbox" aria-label="Emojis">
      {#each emoji as e (e)}
        <button type="button" role="option" aria-selected={value === e} aria-label={e} onclick={() => (value = e)}>{e}</button>
      {/each}
    </div>
  {:else if stickers.names?.length}
    <div class="grid" role="listbox" aria-label="Stickers">
      {#each stickers.names as name (name)}
        <button type="button" role="option" aria-selected={chosen === name} aria-label={name} onclick={() => (value = stickerIcon(name))}>
          <img src={stickers.url(name, true)} alt="" draggable="false" />
        </button>
      {/each}
    </div>
  {:else}
    <p class="grid none">No stickers yet. Add some under Settings, Stickers.</p>
  {/if}
</div>

<style>
  .picker {
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    min-width: 0;
  }
  /* Four rows of 36px with 4px between, and the rest scrolls. */
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(36px, 1fr));
    grid-auto-rows: 36px;
    gap: var(--gap-sm);
    height: calc(4 * 36px + 3 * 4px + 2 * var(--step));
    padding: var(--pad-1);
    overflow-y: auto;
    /* It scrolls by the wheel; no bar is drawn. */
    scrollbar-width: none;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .grid::-webkit-scrollbar {
    display: none;
  }
  .none {
    display: block;
    margin: 0;
    padding: var(--step);
    color: var(--c-subtle);
  }
  button {
    display: grid;
    place-items: center;
    padding: 0;
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    font-size: 20px;
    line-height: 1;
    cursor: pointer;
  }
  button:hover {
    background: var(--c-overlay);
  }
  button[aria-selected='true'] {
    border-color: var(--c-text);
    background: var(--c-overlay);
  }
  img {
    max-width: 30px;
    max-height: 30px;
    object-fit: contain;
  }
</style>
