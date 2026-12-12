<script lang="ts">
  /**
   * The clip studio: a preview of the clip over a recording (a watched channel's, or what
   * the Stream Studio records) on a timeline, with a handle for where the clip starts and
   * one for where it ends. Whose recording it is, is the caller's business: it gives
   * `look`, `control` and `save`.
   *
   * The timeline opens on the last two minutes. The arrows under its ends move it a
   * quarter of what it shows (30 seconds of two minutes) towards older or newer footage,
   * the part chosen with it; the two buttons beside it show twice as much, or half, from
   * two minutes up to the whole recording.
   *
   * The preview is the stream's own picture, brought here while the studio is open (the
   * stream behind shows nothing meanwhile). Moving a handle shows that moment, paused;
   * the play button beside the timeline plays the part chosen. Each handle has its time
   * over it (beside it when the two are close), and the clip's length is under the
   * timeline, midway between the handles. Each audio track has its level in the clip, up to 200%; the tracks are
   * mixed into one when the clip is saved. The name starts as a suggestion, which goes
   * when the box is clicked and comes back if it is left empty. Closing the studio puts
   * the stream back to live.
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import type { TrackState } from '../../lib/backend';
  import type { PlaybackControl, PlaybackView } from '../../lib/group';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';

  let {
    name,
    tracks,
    view,
    look,
    control,
    save,
    target,
    canvas,
    poster = null,
    ratio = 16 / 9,
    onclose,
  }: {
    /** "Eric · Monitor 1". */
    name: string;
    tracks: TrackState[];
    /** The recording as it was when the studio opened. */
    view: PlaybackView;
    /** Where the recording's playback is now; null when there is none any more. */
    look: () => Promise<PlaybackView | null>;
    /** Moves the playback (a stream view's own, so its bar follows). */
    control: (c: PlaybackControl) => Promise<void>;
    /** Saves the part chosen, the tracks mixed at `volumes` (0 to 2 each); resolves to the file's name. */
    save: (clip: { inMs: number; outMs: number; volumes: number[]; name: string }) => Promise<string | null>;
    /** Where the panel is put: the page, or the stream while it is full screen. */
    target: HTMLElement;
    /** The stream's picture, shown here while the studio is open. */
    canvas?: HTMLCanvasElement;
    /** Stands in for the picture where there is none (the browser preview). */
    poster?: string | null;
    /** The picture's width over its height. */
    ratio?: number;
    onclose: () => void;
  } = $props();

  const WINDOW_MS = 120_000;
  const FIRST_MS = 30_000;
  const SHORTEST_MS = 1000;
  /** Handles nearer than this have their times beside them, not over them. */
  const CLOSE_PX = 64;
  /** A press this near a handle takes it. */
  const GRAB_PX = 10;

  // The recording as it stood when the studio opened: from `oldest` to `end`.
  // svelte-ignore state_referenced_locally
  const end = view.endMs ?? Date.now();
  // svelte-ignore state_referenced_locally
  const oldest = Math.min(view.startMs ?? end, end);
  const total = Math.max(1, end - oldest);
  /** The least the timeline shows: two minutes, or all of a shorter recording. */
  const NEAREST = Math.min(WINDOW_MS, total);
  /** What the timeline shows: `span` milliseconds from `start`. */
  let span = $state(NEAREST);
  let start = $state(end - NEAREST);
  // svelte-ignore state_referenced_locally
  const suggested = `${name.replace(' · ', ' ')} ${new Date().toLocaleString('sv').replace(/:/g, '.')}`;

  let inMs = $state(Math.max(end - NEAREST, end - FIRST_MS));
  let outMs = $state(end);
  // svelte-ignore state_referenced_locally
  let volumes = $state(tracks.map(() => 100));
  let title = $state(suggested);
  /** The name in the box is the user's own, not the suggestion. */
  let named = $state(false);
  let saving = $state(false);
  let previewing = $state(false);
  /** Where the preview is, for the line on the timeline. */
  let position = $state<number | null>(null);
  let bar: HTMLDivElement | undefined = $state();
  let barWidth = $state(0);
  let stage: HTMLDivElement | undefined = $state();
  let poll: ReturnType<typeof setInterval> | null = null;

  const pct = (ms: number) => `${((ms - start) / span) * 100}%`;
  const mmss = (ms: number) => {
    const s = Math.round(ms / 1000);
    return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
  };
  /** How far back from the newest moment, as "-0:30". */
  const back = (ms: number) => (end - ms < 500 ? '0:00' : `-${mmss(end - ms)}`);
  /** A mark every quarter of what is shown (30 seconds of two minutes), counted back from the newest moment. */
  const marks = $derived.by(() => {
    const every = Math.max(1000, span / 4);
    const first = Math.ceil((end - (start + span)) / every);
    return Array.from({ length: 6 }, (_, i) => end - (first + i) * every).filter((m) => m > start + 1 && m < start + span - 1);
  });
  const close = $derived(((outMs - inMs) / span) * barWidth < CLOSE_PX);

  // The stream's picture comes here, and goes back where it was when the studio closes.
  let placeholder: Comment | null = null;
  onMount(() => {
    if (!canvas || !stage || !canvas.parentNode) return;
    placeholder = document.createComment('in the clip studio');
    canvas.replaceWith(placeholder);
    stage.appendChild(canvas);
  });

  function stopPreview() {
    if (poll) clearInterval(poll);
    poll = null;
    previewing = false;
  }

  // Moving a handle shows that moment on the picture. Seeks are sent one at a time, the
  // newest wanted place last, so a fast drag does not queue up dozens.
  let seeking = false;
  let wanted: number | null = null;

  async function peek(ms: number) {
    stopPreview();
    position = null;
    wanted = ms;
    if (seeking) return;
    seeking = true;
    try {
      await control({ action: 'pause' }).catch(() => {});
      while (wanted !== null) {
        const to = wanted;
        wanted = null;
        await control({ action: 'seek', positionMs: to }).catch(() => {});
      }
    } finally {
      seeking = false;
    }
  }

  // It opens on the clip's first picture.
  onMount(() => void peek(inMs));

  function set(which: 'in' | 'out', ms: number) {
    if (which === 'in') inMs = Math.max(start, Math.min(ms, outMs - SHORTEST_MS));
    else outMs = Math.min(start + span, Math.max(ms, inMs + SHORTEST_MS));
    void peek(which === 'in' ? inMs : outMs);
  }

  function move(to: number) {
    const length = outMs - inMs;
    inMs = Math.min(Math.max(start, to), start + span - length);
    outMs = inMs + length;
    void peek(inMs);
  }

  const older = $derived(start > oldest + 1);
  const newer = $derived(start + span < end - 1);

  /** Moves the timeline a quarter of what it shows, towards older (-1) or newer (1) footage; the part chosen goes with it. */
  function shift(way: -1 | 1) {
    const to = Math.min(Math.max(oldest, start + (way * span) / 4), end - span);
    const by = to - start;
    if (!by) return;
    start = to;
    inMs += by;
    outMs += by;
    void peek(inMs);
  }

  /** Shows twice as much (up to the whole recording) or half (down to two minutes), round the part chosen. */
  function zoom(out: boolean) {
    let next = NEAREST;
    if (out) next = Math.min(span * 2, total);
    else while (next * 2 < span) next *= 2;
    if (next === span) return;
    const middle = (inMs + outMs) / 2;
    span = next;
    start = Math.min(Math.max(oldest, middle - next / 2), end - next);
    // Closer in, the part chosen may be longer than what is shown: it is cut to fit.
    const length = Math.min(outMs - inMs, span);
    const from = Math.min(Math.max(inMs, start), start + span - length);
    if (from !== inMs || from + length !== outMs) {
      inMs = from;
      outMs = from + length;
      void peek(inMs);
    }
  }

  /** How much the timeline shows, in words. */
  const showing = $derived(span >= total && total > NEAREST ? 'the whole recording' : `${mmss(span)} of the recording`);

  // As on a sound's waveform: a press near a handle takes it, a press between them moves
  // the part chosen, and a press outside brings the nearer handle there.
  let drag: { what: 'in' | 'out' | 'move'; offset: number } | null = null;

  function timeAt(e: PointerEvent): number {
    const r = bar!.getBoundingClientRect();
    return start + (Math.min(Math.max(0, e.clientX - r.left), r.width) / Math.max(1, r.width)) * span;
  }

  function down(e: PointerEvent) {
    if (e.button !== 0 || !bar) return;
    const r = bar.getBoundingClientRect();
    const px = (ms: number) => r.left + ((ms - start) / span) * r.width;
    const t = timeAt(e);
    const toIn = Math.abs(e.clientX - px(inMs));
    const toOut = Math.abs(e.clientX - px(outMs));
    if (Math.min(toIn, toOut) <= GRAB_PX) drag = { what: toIn <= toOut ? 'in' : 'out', offset: 0 };
    else if (t > inMs && t < outMs) drag = { what: 'move', offset: t - inMs };
    else {
      drag = { what: t < inMs ? 'in' : 'out', offset: 0 };
      set(drag.what as 'in' | 'out', t);
    }
    bar.setPointerCapture(e.pointerId);
    e.preventDefault();
  }

  function moved(e: PointerEvent) {
    if (!drag) return;
    const t = timeAt(e);
    if (drag.what === 'move') move(t - drag.offset);
    else set(drag.what, t);
  }

  function key(e: KeyboardEvent, which: 'in' | 'out') {
    const by = { ArrowLeft: -1000, ArrowRight: 1000, PageDown: -10_000, PageUp: 10_000 }[e.key];
    if (!by) return;
    e.preventDefault();
    set(which, (which === 'in' ? inMs : outMs) + by * (e.shiftKey ? 5 : 1));
  }

  /** Plays the part chosen, from its start to its end. */
  async function preview() {
    if (previewing) {
      stopPreview();
      await control({ action: 'pause' }).catch(() => {});
      return;
    }
    await control({ action: 'seek', positionMs: inMs }).catch(() => {});
    await control({ action: 'play' }).catch(() => {});
    previewing = true;
    position = inMs;
    poll = setInterval(async () => {
      const v = await look().catch(() => null);
      if (!previewing) return;
      const at = v?.positionMs ?? null;
      const live = !v || v.mode === 'live' || v.mode === 'joiningLive';
      if (at !== null && !live) position = at;
      if (live || (at !== null && at >= outMs)) {
        stopPreview();
        position = null;
        await control({ action: 'pause' }).catch(() => {});
      }
    }, 200);
  }

  async function keep() {
    if (saving) return;
    saving = true;
    stopPreview();
    try {
      // The oldest of the recording may have been dropped since the studio opened.
      const now = await look().catch(() => null);
      const from = Math.max(inMs, now?.startMs ?? inMs);
      if (outMs - from < SHORTEST_MS) throw new Error('That part is no longer kept. Choose a later one.');
      const fileName = await save({ inMs: from, outMs, volumes: volumes.map((v) => v / 100), name: title.trim() || suggested });
      app.say(`Saved ${mmss(outMs - from)}${fileName ? ` as ${fileName}` : ''}.`);
      onclose();
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    } finally {
      saving = false;
    }
  }

  onDestroy(() => {
    stopPreview();
    if (placeholder && canvas) placeholder.replaceWith(canvas);
    void control({ action: 'live' }).catch(() => {});
  });

  /** Puts the panel in `target`, and moves it when the target changes. */
  function portal(node: HTMLElement, to: HTMLElement) {
    to.appendChild(node);
    return {
      update: (next: HTMLElement) => void next.appendChild(node),
      destroy: () => node.remove(),
    };
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key !== 'Escape' || saving) return;
    e.stopPropagation();
    onclose();
  }
</script>

<svelte:window onkeydowncapture={onkeydown} />

<div class="studio" role="dialog" aria-label="Clip studio" use:portal={target}>
  <header>
    <h2>Clip Studio</h2>
    <p class="of">{name}</p>
  </header>

  <div class="stage" bind:this={stage} style:--ar={ratio}>
    {#if poster}<img class="poster" src={poster} alt="" draggable="false" />{/if}
  </div>

  <div class="row">
    <button type="button" class="play" aria-label={previewing ? 'Pause' : 'Play the clip'} onclick={preview}><Icon name={previewing ? 'pause' : 'play'} size={22} /></button>
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div class="timeline" class:close bind:this={bar} bind:clientWidth={barWidth} onpointerdown={down} onpointermove={moved} onpointerup={() => (drag = null)} onpointercancel={() => (drag = null)} role="group" aria-label="The part that becomes the clip, on {showing}">
      {#each marks as m (m)}
        <span class="mark" style:left={pct(m)}></span>
      {/each}
      <span class="range" style:left={pct(inMs)} style:width="{((outMs - inMs) / span) * 100}%"></span>
      {#if position !== null}
        <span class="head" style:left={pct(Math.min(outMs, Math.max(start, position)))}></span>
      {/if}
      {#each ['in', 'out'] as const as which (which)}
        {@const ms = which === 'in' ? inMs : outMs}
        <span class="stamp {which}" style:left={pct(ms)}>{back(ms)}</span>
        <div
          class="handle {which}"
          role="slider"
          tabindex="0"
          aria-label={which === 'in' ? 'Where the clip starts' : 'Where the clip ends'}
          aria-valuemin={0}
          aria-valuemax={Math.round(span / 1000)}
          aria-valuenow={Math.round((ms - start) / 1000)}
          aria-valuetext="{mmss(end - ms)} back"
          style:left={pct(ms)}
          onkeydown={(e) => key(e, which)}
        ></div>
      {/each}
      <span class="len" style:left={pct((inMs + outMs) / 2)}>{mmss(outMs - inMs)}</span>
      <button type="button" class="glyph older" aria-label="Older footage" disabled={!older} onpointerdown={(e) => e.stopPropagation()} onclick={() => shift(-1)}><Icon name="chevron-left" size={20} /></button>
      <button type="button" class="glyph newer" aria-label="Newer footage" disabled={!newer} onpointerdown={(e) => e.stopPropagation()} onclick={() => shift(1)}><Icon name="chevron-right" size={20} /></button>
    </div>
    <div class="zoom">
      <button type="button" class="glyph" aria-label="Zoom in: show half as much" disabled={span <= NEAREST} onclick={() => zoom(false)}><Icon name="zoom-in" size={22} /></button>
      <button type="button" class="glyph" aria-label="Zoom out: show twice as much" disabled={span >= total} onclick={() => zoom(true)}><Icon name="zoom-out" size={22} /></button>
    </div>
  </div>

  {#if tracks.length}
    <div class="tracks">
      {#each tracks as t, i (i)}
        <span class="tname">{t.name || `Track ${i + 1}`}</span>
        <div class="slider"><Level value={volumes[i]} label="{t.name || `Track ${i + 1}`} in the clip" oninput={(v) => (volumes[i] = v)} onchange={(v) => (volumes[i] = v)} /></div>
      {/each}
    </div>
  {/if}

  <div class="actions">
    <input
      class="field"
      class:suggested={!named}
      type="text"
      aria-label="The clip's name"
      maxlength="120"
      bind:value={title}
      onfocus={() => {
        if (!named) title = '';
      }}
      oninput={() => (named = true)}
      onblur={() => {
        if (title.trim()) return;
        title = suggested;
        named = false;
      }}
    />
    <button type="button" class="btn" onclick={onclose} disabled={saving}>Cancel</button>
    <button type="button" class="btn primary" onclick={keep} disabled={saving}>{saving ? 'Saving…' : 'Save clip'}</button>
  </div>
</div>

<style>
  .studio {
    position: fixed;
    left: 50%;
    top: 50%;
    z-index: 900;
    transform: translate(-50%, -50%);
    width: min(760px, calc(100vw - 48px));
    max-height: calc(100vh - 48px);
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--step);
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
    color: var(--c-text);
    cursor: default;
  }
  header {
    text-align: center;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-lg);
    font-weight: 400;
  }
  .of {
    margin: var(--gap-xs) 0 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--c-subtle);
  }
  /* The clip's picture: the stream's own, in its shape, no taller than 42% of the window. */
  .stage {
    position: relative;
    flex: none;
    align-self: center;
    width: min(100%, calc(min(42vh, 400px) * var(--ar)));
    aspect-ratio: var(--ar);
    border-radius: var(--r-md);
    background: #000;
    overflow: hidden;
  }
  .poster {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .row {
    display: flex;
    align-items: flex-end;
    gap: var(--gap);
  }
  .play {
    flex: none;
    box-sizing: border-box;
    display: grid;
    place-items: center;
    width: 42px;
    height: 58px;
    margin-bottom: calc(3 * var(--step));
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    color: var(--c-text);
    cursor: pointer;
  }
  .play:hover {
    background: var(--c-overlay);
  }
  /* Room over it for the handles' times, and under it for the clip's length. */
  .timeline {
    position: relative;
    flex: 1;
    min-width: 0;
    box-sizing: border-box;
    height: 58px;
    margin: calc(2 * var(--step)) 0 calc(3 * var(--step));
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    touch-action: none;
    cursor: pointer;
    user-select: none;
  }
  /* A button that is only its glyph: the arrows under the timeline's ends, and the two
     that show more or less of the recording. */
  .glyph {
    display: grid;
    place-items: center;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-subtle);
    cursor: pointer;
  }
  .glyph:hover:not(:disabled) {
    color: var(--c-text);
  }
  .glyph:disabled {
    opacity: 0.3;
    cursor: default;
  }
  .glyph.older,
  .glyph.newer {
    position: absolute;
    top: calc(100% + 2px);
    width: 22px;
    height: 22px;
  }
  .glyph.older {
    left: -2px;
  }
  .glyph.newer {
    right: -2px;
  }
  /* One over the other, as tall together as the timeline. */
  .zoom {
    flex: none;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    height: 58px;
    margin-bottom: calc(3 * var(--step));
  }
  .zoom .glyph {
    width: 28px;
    height: 28px;
  }
  .mark {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--c-hl-med);
  }
  .range {
    position: absolute;
    top: 0;
    bottom: 0;
    background: color-mix(in srgb, var(--c-iris) 22%, transparent);
  }
  .head {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    margin-left: -1px;
    background: var(--c-text);
  }
  /* The sound editor's handles: a line the height of the timeline with a grip on it. */
  .handle {
    position: absolute;
    top: -3px;
    bottom: -3px;
    width: 14px;
    margin-left: -7px;
    cursor: ew-resize;
  }
  .handle::before {
    content: '';
    position: absolute;
    top: 0;
    bottom: 0;
    left: 6px;
    width: 2px;
    background: var(--c-iris);
  }
  .handle::after {
    content: '';
    position: absolute;
    top: 50%;
    left: 2px;
    width: 10px;
    height: 18px;
    margin-top: -9px;
    border-radius: var(--r-xs);
    background: var(--c-iris);
  }
  .handle:focus-visible {
    outline: var(--border-w-2) solid var(--c-foam);
    outline-offset: 0;
    border-radius: var(--r-xs);
  }
  /* Each handle's time, over it; beside it, away from the other, when the two are close. */
  .stamp {
    position: absolute;
    bottom: calc(100% + 5px);
    transform: translateX(-50%);
    color: var(--c-subtle);
    font-size: var(--fs-sm);
    font-variant-numeric: tabular-nums;
    line-height: 1;
    white-space: nowrap;
    pointer-events: none;
  }
  .close .stamp.in {
    transform: translateX(calc(-100% - 2px));
  }
  .close .stamp.out {
    transform: translateX(2px);
  }
  /* The clip's length, under the timeline, midway between the two handles. */
  .len {
    position: absolute;
    top: calc(100% + 6px);
    transform: translateX(-50%);
    font-variant-numeric: tabular-nums;
    line-height: 1;
    white-space: nowrap;
    pointer-events: none;
  }
  .tracks {
    display: grid;
    grid-template-columns: minmax(80px, max-content) 180px;
    align-items: center;
    gap: var(--btn-gap) calc(2 * var(--step));
  }
  .tname {
    max-width: 320px;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .slider {
    display: flex;
    min-width: 0;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .actions .field {
    flex: 1;
    min-width: 0;
  }
  .actions .field.suggested {
    color: var(--c-subtle);
  }
  .actions .btn {
    white-space: nowrap;
  }
</style>
