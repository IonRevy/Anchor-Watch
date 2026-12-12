<script lang="ts">
  /**
   * The stickers on this PC, in three columns like a waterfall: the browser lays them
   * down the columns so that the three end about level, however tall the stickers are
   * and however many there are. Add makes stickers of picture files; the X on a
   * sticker, shown while the pointer is on it, deletes it. A sticker dragged onto
   * another takes its place: the order is the one the chat's sticker list has too.
   */
  import { onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { grip } from '../../lib/reorder';
  import { stickers } from '../../lib/stickers.svelte';
  import Icon from '../Icon.svelte';

  let adding = $state(false);

  onMount(() => void stickers.refresh().catch((e) => app.fail(String(e))));

  async function picked(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const files = [...(input.files ?? [])];
    input.value = '';
    adding = true;
    try {
      for (const file of files) {
        try {
          await stickers.add(file);
        } catch (err) {
          app.fail(err instanceof Error ? err.message : String(err));
        }
      }
    } finally {
      adding = false;
    }
  }

  async function remove(name: string) {
    try {
      await stickers.remove(name);
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    }
  }
</script>

<header>
  <label class="btn" class:busy={adding} aria-label="Choose pictures to make stickers of"><Icon name="upload" size={18} /> {adding ? 'Adding…' : 'Add'} <input type="file" accept="image/*" multiple class="sr-only" disabled={adding} onchange={picked} /></label>
</header>

{#if stickers.names === null}
  <p class="muted">Reading the stickers…</p>
{:else if stickers.names.length === 0}
  <p class="muted">No stickers yet. Press Add and choose pictures: each is made to fit 256 pixels and kept as a sticker, to send in chats and to use as a sound button's icon.</p>
{:else}
  <ul class="waterfall">
    {#each stickers.names as name (name)}
      <li data-reorder="sticker" data-id={name} use:grip={{ list: 'sticker', id: name, onmove: (onto) => stickers.move(name, onto) }}>
        <img src={stickers.url(name)} alt={name} draggable="false" />
        <button type="button" aria-label="Delete the sticker {name}" onclick={() => remove(name)}><Icon name="circle-x" size={22} /></button>
      </li>
    {/each}
  </ul>
{/if}

<style>
  header {
    display: flex;
    align-items: center;
  }
  .busy {
    opacity: var(--dim);
  }
  .muted {
    color: var(--c-subtle);
  }
  /* Three columns of one list, balanced by the browser so they end about level. One
     list, so a sticker is never made again when another loads, is added or goes. */
  .waterfall {
    column-count: 3;
    column-gap: var(--step);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    position: relative;
    display: block;
    margin-bottom: var(--step);
    border-radius: var(--r-md);
    overflow: hidden;
    /* A sticker stays whole in its column. */
    break-inside: avoid;
  }
  li {
    cursor: grab;
  }
  li:hover {
    background: var(--c-surface);
  }
  /* The one being dragged to another place. */
  li:global([data-dragging]) {
    opacity: var(--dim);
    outline: var(--border-w-2) solid var(--c-foam);
    cursor: grabbing;
  }
  img {
    display: block;
    width: 100%;
    height: auto;
  }
  li button {
    position: absolute;
    top: 4px;
    right: 4px;
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: var(--c-base);
    color: var(--c-text);
    opacity: 0;
    cursor: pointer;
  }
  li:hover button,
  li button:focus-visible {
    opacity: 1;
  }
  li button:hover {
    color: var(--c-love);
  }
</style>
