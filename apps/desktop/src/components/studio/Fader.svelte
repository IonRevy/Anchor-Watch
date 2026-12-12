<script lang="ts">
  /**
   * One bar that is both a track's loudness and its volume. The bar fills with how loud
   * the track is now, in the colors of the microphone test in Settings (green, orange
   * from 70%, red from 90%). The volume is a vertical bar behind it, taller than it, at
   * the place the volume is set to: press or drag anywhere along the bar to move it.
   * 100% is in the middle; the bar goes to 200%. A source with two channels (`sides`)
   * has the bar in two halves with a thin line between: the left channel's loudness on
   * top, the right one's under it.
   *
   * The browser's slider does the work and is not seen.
   */
  import { untrack } from 'svelte';

  let {
    level,
    sides = null,
    value,
    max = 200,
    percent = false,
    label,
    onchange,
  }: {
    /** How loud now, 0 to 1. */
    level: number;
    /** The left and the right channel's loudness, 0 to 1 each, for a source with two. */
    sides?: [number, number] | null;
    /** The volume, in %. */
    value: number;
    max?: number;
    /** The volume is written to the right of the bar. */
    percent?: boolean;
    label: string;
    onchange: (percent: number) => void;
  } = $props();

  // svelte-ignore state_referenced_locally
  let shown = $state(value);
  let pressed = $state(false);

  // Follows the value it is given, when that changes: not on letting go, which comes
  // before `onchange` and would put the bar back where it was (and report that).
  $effect(() => {
    const given = value;
    untrack(() => {
      if (!pressed) shown = given;
    });
  });

  const at = $derived(Math.min(1, Math.max(0, shown / max)));
  const quiet = (v: number) => 1 - Math.min(1, Math.max(0, v));
</script>

<div class="fader" class:pressed style:--at={at}>
 <div class="track">
  <span class="handle"></span>
  <span class="bar" class:two={!!sides}>
    <span class="zones"></span>
    {#if sides}
      <span class="cover top" style:transform="scaleX({quiet(sides[0])})"></span>
      <span class="cover bottom" style:transform="scaleX({quiet(sides[1])})"></span>
      <span class="line"></span>
    {:else}
      <span class="cover" style:transform="scaleX({quiet(level)})"></span>
    {/if}
  </span>
  <input
    type="range"
    min="0"
    {max}
    step="1"
    value={shown}
    aria-label={label}
    aria-valuetext="{Math.round(shown)}%"
    oninput={(e) => (shown = Number(e.currentTarget.value))}
    onchange={(e) => onchange(Number(e.currentTarget.value))}
    onpointerdown={() => (pressed = true)}
    onpointerup={() => (pressed = false)}
    onpointercancel={() => (pressed = false)}
  />
 </div>
  {#if percent}<span class="pct" aria-hidden="true">{Math.round(shown)}%</span>{/if}
</div>

<style>
  .fader {
    --handle: 4px;
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .track {
    position: relative;
    flex: 1;
    min-width: 0;
    height: 24px;
  }
  /* As wide as "200%" whatever it says, so the bar keeps its length as it is dragged. */
  .pct {
    flex: none;
    width: 4ch;
    text-align: right;
    font-size: var(--fs-sm);
    font-variant-numeric: tabular-nums;
    color: var(--c-subtle);
  }
  .bar {
    position: absolute;
    left: 0;
    right: 0;
    top: 6px;
    height: 12px;
    border-radius: var(--r-sm);
    background: var(--c-hl-med);
    overflow: hidden;
  }
  /* Quiet to loud: green, then orange from 70%, then red (clipping) from 90%. */
  .zones {
    position: absolute;
    inset: 0;
    background: linear-gradient(to right, var(--c-foam) 0 70%, var(--c-gold) 70% 90%, var(--c-love) 90% 100%);
  }
  /* What is louder than the track is now stays dark, with the zones faintly seen. */
  .cover {
    position: absolute;
    inset: 0;
    background: color-mix(in srgb, var(--c-base) 82%, transparent);
    /* Shrunk towards the right by how loud it is, and set, not glided: a level comes a
       few times a second, and gliding to each one had the web view draw the window at
       the screen's own rate (144 times a second) most of the time, which with the Studio
       open and idle was most of what it did (measured: 30% of a processor core, 5%
       without). */
    transform-origin: right center;
  }
  /* Two channels: a half each, and a thin line of the panel's color between them. */
  .cover.top {
    bottom: 50%;
  }
  .cover.bottom {
    top: 50%;
  }
  .line {
    position: absolute;
    left: 0;
    right: 0;
    top: calc(50% - 1px);
    height: 2px;
    background: var(--c-base);
  }
  /* The volume: behind the bar, showing above and below it. Its centre runs from half
     its width in to half its width short, so it never leaves the bar's ends. */
  .handle {
    position: absolute;
    top: 1px;
    bottom: 1px;
    left: calc(var(--at) * (100% - var(--handle)));
    width: var(--handle);
    border-radius: 2px;
    background: var(--c-subtle);
    transition: background 0.12s;
  }
  .track:hover .handle,
  .pressed .handle,
  .track:focus-within .handle {
    background: var(--c-text);
  }
  input {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    margin: 0;
    opacity: 0;
    cursor: ew-resize;
  }
  .track:has(input:focus-visible) {
    outline: var(--border-w-2) solid var(--c-foam);
    outline-offset: 2px;
    border-radius: var(--r-sm);
  }
</style>
