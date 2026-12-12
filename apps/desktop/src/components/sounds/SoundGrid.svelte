<script lang="ts">
  /**
   * The sound board as a grid of this user's small buttons: press one to play it here and
   * for every friend in the group. Right-click a button for Edit (its sound, name and
   * icon) and Delete. The last tile makes a new button from an audio file. The buttons
   * are in the order they were given in Settings. It closes on Escape or a press outside.
   *
   * Over the grid, the board's volume: how loud every button heard in the voice channel
   * is on this PC, this user's own and friends'.
   */
  import { onDestroy, onMount } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';
  import Menu, { type MenuItem } from '../Menu.svelte';
  import BiteIcon from './BiteIcon.svelte';
  import type { EditorSource } from './SoundEditor.svelte';
  import { boardVolume, deleteSound, MAX_IMPORT_BYTES, setBoardVolume, onSoundsChanged, playOwn, seconds, soundBoard, type BoardView, type DroppedFile, type OwnBite } from '../../lib/sounds';
  import { soundNames } from '../../lib/soundNames.svelte';
  import { soundOrder } from '../../lib/soundOrder.svelte';
  import { stickers } from '../../lib/stickers.svelte';

  let { onedit }: { onedit: (source: EditorSource) => void } = $props();

  let board = $state<BoardView | null>(null);
  const bites = $derived(soundOrder.sort(board?.bites ?? []));
  let note = $state('');
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const playing = new SvelteSet<string>();
  let volume = $state(Math.round(boardVolume() * 100));
  let destroyed = false;
  let off: (() => void) | null = null;
  let noteTimer: ReturnType<typeof setTimeout> | undefined;

  const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

  function say(text: string) {
    note = text;
    clearTimeout(noteTimer);
    noteTimer = setTimeout(() => (note = ''), 4000);
  }

  async function refresh() {
    try {
      board = await soundBoard();
    } catch (e) {
      say(`Could not load the sound board: ${errorText(e)}`);
    }
  }

  onMount(() => {
    void refresh();
    void stickers.refresh().catch(() => {});
    void onSoundsChanged(refresh).then((o) => (destroyed ? o() : (off = o)));
  });

  onDestroy(() => {
    destroyed = true;
    off?.();
    clearTimeout(noteTimer);
  });

  async function play(bite: OwnBite) {
    try {
      const source = await playOwn(bite, () => playing.delete(bite.id));
      if (!source) return say('Four sounds are playing already.');
      playing.add(bite.id);
    } catch (e) {
      say(`Could not play ${bite.name}: ${errorText(e)}`);
    }
  }

  function tileMenu(e: MouseEvent, bite: OwnBite) {
    e.preventDefault();
    menu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: 'Edit', action: () => onedit({ kind: 'bite', bite }) },
        {
          label: `Delete ${bite.name}`,
          danger: true,
          action: () =>
            void deleteSound(bite.id)
              .then(() => say(`Deleted ${bite.name}.`))
              .catch((err) => say(`Could not delete ${bite.name}: ${errorText(err)}`)),
        },
      ],
    };
  }

  function picked(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const f = input.files?.[0];
    input.value = '';
    if (!f) return;
    const file: DroppedFile = {
      name: f.name,
      read: async () => {
        if (f.size > MAX_IMPORT_BYTES) throw new Error(`${f.name} is bigger than 50 MB. A sound button keeps 15 seconds at most, so cut it shorter first.`);
        return f.arrayBuffer();
      },
    };
    onedit({ kind: 'file', file });
  }
</script>

<section class="board" aria-label="Sound board">
  <div class="volume">
    <Icon name={volume === 0 ? 'muted' : volume < 70 ? 'volume-min' : volume < 140 ? 'volume-mid' : 'volume-max'} size={18} />
    <Level value={volume} label="Sound board volume: every button you hear in the voice chat" oninput={(v) => ((volume = v), setBoardVolume(v / 100))} />
  </div>
  {#if board?.error}
    <p class="error" role="alert">{board.error}</p>
  {:else if board}
    <ul class="grid" class:bare={!soundNames.shown}>
      {#each bites as bite (bite.id)}
        <li class:playing={playing.has(bite.id)} oncontextmenu={(e) => tileMenu(e, bite)}>
          <button type="button" class="tile" aria-label="Play {bite.name}" onclick={() => play(bite)}>
            <span class="pic"><BiteIcon icon={bite.icon} {bite} /></span>
            {#if soundNames.shown}<span class="name">{bite.name}</span>{/if}
          </button>
        </li>
      {/each}
      <li>
        <label class="tile add" aria-label="Make a button from an audio file (or drop one on the app)">
          <span class="pic"><Icon name="circle-plus" size={20} /></span>
          {#if soundNames.shown}<span class="name">Add</span>{/if}
          <input type="file" accept="audio/*,.mp3,.wav,.m4a,.ogg,.oga,.opus,.flac" class="sr-only" onchange={picked} />
        </label>
      </li>
    </ul>
  {/if}

  {#if note}
    <p class="note" role="status">{note}</p>
  {/if}
</section>

{#if menu}
  <Menu {...menu} onclose={() => (menu = null)} />
{/if}

<style>
  .board {
    display: flex;
    flex-direction: column;
    gap: var(--step);
  }
  /* The board's volume: an icon and the slider, as wide as the grid. */
  .volume {
    display: flex;
    align-items: center;
    gap: var(--gap);
    color: var(--c-subtle);
  }
  .volume :global(.level) {
    flex: 1;
    min-width: 0;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(58px, 1fr));
    gap: var(--step);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  /* Every button is a square, with or without its name. */
  li {
    position: relative;
    min-width: 0;
    aspect-ratio: 1;
  }
  .tile {
    width: 100%;
    height: 100%;
    /* The icon is sized from the button's own size (the cqmin below). */
    container-type: size;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--gap-xs);
    padding: var(--gap-sm) var(--gap-sm);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    color: var(--c-text);
    cursor: pointer;
  }
  .tile:hover {
    border-color: var(--c-hl-high);
    background: var(--c-overlay);
  }
  button.tile:active {
    transform: scale(0.96);
  }
  .playing .tile {
    border-color: var(--c-text);
  }
  /* The icon takes what the name leaves: all of the button when names are off. */
  .pic {
    flex: 1;
    min-height: 0;
    width: 100%;
    display: grid;
    place-items: center;
    font-size: 44cqmin;
    line-height: 1;
  }
  .bare .pic {
    font-size: 62cqmin;
  }
  .pic :global(img) {
    max-width: 100%;
    max-height: 100%;
    min-height: 0;
  }
  .name {
    max-width: 100%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    font-size: var(--fs-xs);
    line-height: 1.3;
  }
  .add {
    border-style: dashed;
    color: var(--c-subtle);
  }
  .note,
  .error {
    margin: 0;
  }
  .error {
    color: var(--c-love);
  }
</style>
