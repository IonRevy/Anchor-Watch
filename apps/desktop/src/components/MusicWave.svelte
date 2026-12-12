<script lang="ts">
  /**
   * The app audio someone shares in the voice channel: a music glyph and the sound as it
   * is now, in bars from low notes to high, each as tall as that part of the sound is
   * loud. Read from the audio itself about thirty times a second, and only while there
   * is sound: silent, the bars lie flat and nothing runs.
   *
   * For someone else's audio (`adjust`) the bars are also its volume slider, 0 to 200%:
   * each bar is 10%, lit up to the volume set (those past 100% in gold), and pressing or
   * dragging along them sets it. The glyph mutes it here and shows so.
   *
   * Our own audio (`onend`): the glyph is a button that ends the share; with the pointer
   * on it, it is the crossed-out note.
   */
  import { voice } from '../lib/rtc';
  import Icon from './Icon.svelte';

  let {
    id,
    on = false,
    adjust = false,
    name = '',
    onend,
  }: {
    /** Whose shared audio. */
    id: string;
    /** It sounds now. */
    on?: boolean;
    /** Its volume and mute can be set here (not our own, and only in the channel). */
    adjust?: boolean;
    /** Whose it is, for labels. */
    name?: string;
    /** Ends the share: given for our own audio only. */
    onend?: () => void;
  } = $props();

  const BARS = 20;
  const MAX = 200;
  /** What one bar is worth, in %. */
  const STEP = MAX / BARS;
  /** The lowest a bar goes, as a share of its height. */
  const FLOOR = 0.15;
  const EVERY_MS = 33;
  /** A bar rises at once and falls this share of the way each time, so it does not flicker. */
  const FALL = 0.3;
  /** The gap between bars, as the styles below have it. */
  const GAP_PX = 4;

  let wave = $state<HTMLSpanElement>();
  // svelte-ignore state_referenced_locally
  let volume = $state(Math.round((voice.settings.musicVolumes[id] ?? 1) * 100));
  // svelte-ignore state_referenced_locally
  let muted = $state(!!voice.settings.musicMuted[id]);
  let pressed = $state(false);
  // Not adjustable any more (the call was left mid-drag): no drag is in progress.
  $effect(() => {
    if (!adjust) pressed = false;
  });
  /** How many bars are lit. */
  const lit = $derived(muted ? 0 : Math.round(volume / STEP));

  function setVolume(v: number) {
    volume = Math.min(MAX, Math.max(0, Math.round(v / STEP) * STEP));
    voice.setMusicVolume(id, volume / 100);
    // Setting a volume is wanting to hear it.
    if (muted && volume > 0) toggleMute();
  }

  function toggleMute() {
    muted = !muted;
    voice.setMusicMuted(id, muted);
  }

  /** The volume where the pointer is: each bar, with the gap after it, is one step. */
  function at(e: PointerEvent) {
    const box = wave!.getBoundingClientRect();
    // A step is a bar and the gap after it; the last bar has no gap, so one is added to
    // the width to make every step as wide as the others.
    const step = (box.width + GAP_PX) / BARS;
    setVolume(Math.ceil((e.clientX - box.left) / step) * STEP);
  }

  function onkeydown(e: KeyboardEvent) {
    const to = { ArrowRight: volume + STEP, ArrowUp: volume + STEP, ArrowLeft: volume - STEP, ArrowDown: volume - STEP, Home: 0, End: MAX }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    setVolume(to);
  }

  $effect(() => {
    if (!on || !wave) return;
    const bars = [...wave.children] as HTMLElement[];
    // Reduced motion: bars that stand still while there is sound.
    if (matchMedia('(prefers-reduced-motion: reduce)').matches) {
      for (const b of bars) b.style.transform = 'scaleY(0.6)';
      return () => bars.forEach((b) => (b.style.transform = ''));
    }
    const bands = new Float32Array(BARS);
    const shown = new Float32Array(BARS);
    let last = 0;
    let frame = requestAnimationFrame(function draw(t) {
      frame = requestAnimationFrame(draw);
      if (t - last < EVERY_MS) return;
      last = t;
      if (!voice.musicBands(id, bands)) bands.fill(0);
      for (let i = 0; i < BARS; i++) {
        shown[i] = bands[i] > shown[i] ? bands[i] : shown[i] + (bands[i] - shown[i]) * FALL;
        bars[i].style.transform = `scaleY(${(FLOOR + (1 - FLOOR) * shown[i]).toFixed(3)})`;
      }
    });
    return () => {
      cancelAnimationFrame(frame);
      bars.forEach((b) => (b.style.transform = ''));
    };
  });
</script>

{#if adjust}
  <button class="glyph" class:muted aria-label="{muted ? 'Unmute' : 'Mute'} the audio {name} shares" aria-pressed={muted} onclick={toggleMute}>
    <Icon name={muted ? 'muted' : 'music'} size={20} />
  </button>
  <span
    class="wave slider"
    class:pressed
    bind:this={wave}
    role="slider"
    tabindex="0"
    aria-label="The volume of the audio {name} shares"
    aria-valuemin="0"
    aria-valuemax={MAX}
    aria-valuenow={volume}
    aria-valuetext="{muted ? 'Muted, ' : ''}{volume}%"
   
    onpointerdown={(e) => {
      // The main button only: a right or middle click sets nothing.
      if (e.button !== 0) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      pressed = true;
      at(e);
    }}
    onpointermove={(e) => pressed && at(e)}
    onpointerup={() => (pressed = false)}
    onpointercancel={() => (pressed = false)}
    {onkeydown}
  >
    {#each { length: BARS } as _, i (i)}<i class:lit={i < lit} class:over={i >= BARS / 2}></i>{/each}
  </span>
{:else}
  {#if onend}
    <button class="glyph end" aria-label="Stop sharing audio" onclick={onend}>
      <span class="as-is"><Icon name="music" size={20} /></span>
      <span class="ends"><Icon name="music-off" size={20} /></span>
    </button>
  {:else}
    <span class="glyph"><Icon name="music" size={20} /></span>
  {/if}
  <span class="wave" aria-hidden="true" bind:this={wave}>
    {#each { length: BARS } as _, i (i)}<i></i>{/each}
  </span>
{/if}

<style>
  .glyph {
    flex: none;
    display: inline-flex;
    padding: 0;
    border: 0;
    border-radius: var(--r-sm);
    background: none;
    color: inherit;
  }
  button.glyph {
    cursor: pointer;
  }
  button.glyph:hover {
    color: var(--c-text);
  }
  button.glyph.muted {
    color: var(--c-love);
  }
  /* Our own: the note, and the crossed-out note while the pointer (or the keyboard) is on it. */
  .end span {
    display: inline-flex;
  }
  .end .ends,
  .end:hover .as-is,
  .end:focus-visible .as-is {
    display: none;
  }
  .end:hover .ends,
  .end:focus-visible .ends {
    display: inline-flex;
  }
  /* The crossed-out note is love colored wherever it shows. */
  .end .ends {
    color: var(--c-love);
  }
  button.glyph:focus-visible,
  .slider:focus-visible {
    outline: var(--border-w-2) solid var(--c-foam);
    outline-offset: 2px;
  }
  /* Bars and gaps as wide as each other. */
  .wave {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--gap-sm);
    height: 20px;
  }
  .wave i {
    flex: none;
    width: 3px;
    height: 100%;
    border-radius: 1.5px;
    background: currentColor;
    transform: scaleY(0.15);
  }
  /* The volume slider: lit up to the volume set, gold past 100%. */
  .slider {
    cursor: pointer;
    touch-action: none;
    border-radius: var(--r-sm);
  }
  .slider i {
    background: var(--c-hl-med);
    transition: background-color 0.1s;
    pointer-events: none;
  }
  .slider i.lit {
    background: var(--c-text);
  }
  .slider i.lit.over {
    background: var(--c-gold);
  }
</style>
