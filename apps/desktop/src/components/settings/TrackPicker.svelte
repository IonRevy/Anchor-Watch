<script lang="ts">
  /**
   * The Studio's six audio tracks as buttons (Settings › Studio › Output and › Audio).
   * A track that is chosen has a solid border, one that is not a dashed one, and the
   * track streaming sends is in the love color wherever the six are shown.
   *
   * `one`: exactly one is chosen (the streaming track). Otherwise any number.
   */
  let {
    chosen,
    stream,
    one = false,
    small = false,
    label,
    names = [],
    onchange,
  }: {
    /** Which of the six are chosen. */
    chosen: boolean[];
    /** The track streaming sends, 0 for track 1. */
    stream: number;
    one?: boolean;
    /** Just the numbers, for a row of them beside a source. */
    small?: boolean;
    label: string;
    /** What is in each track, for its label. */
    names?: string[];
    onchange: (chosen: boolean[]) => void;
  } = $props();

  function press(i: number) {
    if (one) onchange(chosen.map((_, j) => j === i));
    else onchange(chosen.map((on, j) => (j === i ? !on : on)));
  }
</script>

<div class="tracks" class:small role="group" aria-label={label}>
  {#each chosen as on, i (i)}
    <button
      class="track"
      class:on
      class:stream={i === stream}
      aria-pressed={on}
      aria-label="Track {i + 1}{i === stream ? ', the streaming track' : ''}"
     
      onclick={() => press(i)}
    >
      {small ? i + 1 : `Track ${i + 1}`}
    </button>
  {/each}
</div>

<style>
  .tracks {
    display: flex;
    flex-wrap: wrap;
    gap: var(--btn-gap);
  }
  .track {
    min-height: 34px;
    padding: 0 var(--pad-1);
    border: var(--border-w) dashed var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    white-space: nowrap;
  }
  .small .track {
    min-width: 30px;
    min-height: 30px;
    padding: 0 var(--gap-sm);
  }
  .small {
    flex-wrap: nowrap;
    gap: var(--gap-sm);
  }
  .track:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .track.on {
    border-style: solid;
    border-color: var(--c-hl-high);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .track.stream {
    border-color: var(--c-love);
    color: var(--c-love);
  }
</style>
