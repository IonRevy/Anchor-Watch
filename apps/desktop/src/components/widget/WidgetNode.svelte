<script lang="ts">
  // One element of a plugin's widget layout, and what it holds, drawn with the app's own
  // controls in the user's theme (`lib/widget/layout.ts`). The plugin chose the element,
  // where it sits and a few style choices; colors, fonts, sizes and spacing are the theme's.
  import WidgetNode from './WidgetNode.svelte';
  import {
    BUTTON_STEPS,
    GLYPH_PX,
    PICTURE_STEPS,
    SPACE_CSS,
    TEXT_CSS,
    bound,
    clock,
    fill,
    holds,
    read,
    timelineParts,
    toldAt,
    truthy,
    valueOf,
    type Element,
    type Scope,
    type WidgetBundle,
  } from '../../lib/widget/layout';
  import { iconSvg } from '../../lib/icons';
  import { pattern } from '../../lib/pattern.svelte';
  import { paintDrawList, paintWave, theme } from '../../lib/widget/paint';

  let {
    el,
    kids,
    scope,
    bundle,
    resources,
    now,
    version,
    draw,
    onaction,
  }: {
    el: Element;
    kids: Map<string, Element[]>;
    scope: Scope;
    bundle: WidgetBundle;
    resources: Record<string, string>;
    /** The clock, for a timeline that moves on between updates. */
    now: number;
    /** Changes with the widget's state: custom drawings are asked again. */
    version: number;
    draw: (name: string, w: number, h: number) => unknown[];
    onaction: (action: string, value: unknown) => void;
  } = $props();

  const shown = $derived((kids.get(el.id) ?? []).filter((k) => holds(scope, k.when)));
  // A button that opens a link (`open:<name>`) is sent the link itself, and names where it leads.
  const link = $derived.by(() => {
    if (!el.action?.startsWith('open:')) return undefined;
    const v = read(scope, el.action.slice(5));
    return typeof v === 'string' && v.startsWith('https://') ? v : null;
  });
  const linkHost = $derived.by(() => {
    try {
      return link ? new URL(link).host : '';
    } catch {
      return '';
    }
  });
  const color = $derived(`var(--c-${el.tone ?? 'text'})`);
  const enabled = $derived(holds(scope, el.enabled));
  const radius = $derived(el.round === 'full' ? '50%' : el.round === 'middle' ? 'var(--r-md)' : el.round === 'small' ? 'var(--r-sm)' : '0');

  // ---- Pictures
  const pictureUrl = $derived.by(() => {
    if (el.kind !== 'picture') return undefined;
    const v = el.source?.startsWith('{') ? bound(scope, el.source) : el.source;
    return typeof v === 'string' ? (resources[v] ?? bundle.pictures[v]) : undefined;
  });

  // A tall picture is as tall as the row it is in (and no smaller than its size): the
  // tallest of what is beside it, measured, since a square cannot take its width from a height the row has yet to find.
  let pictureEl: HTMLSpanElement | undefined = $state();
  let tallSide = $state(0);
  $effect(() => {
    const row = el.kind === 'picture' && el.tall ? pictureEl?.parentElement : null;
    if (!row || !pictureEl) return;
    const self = pictureEl;
    const sizes = new ResizeObserver(() => measure());
    const measure = () => {
      let h = 0;
      for (const c of row.children) if (c !== self) h = Math.max(h, (c as HTMLElement).offsetHeight);
      tallSide = h;
    };
    const watch = () => {
      sizes.disconnect();
      for (const c of row.children) if (c !== self) sizes.observe(c);
      measure();
    };
    // What is beside it comes and goes with the state.
    const kin = new MutationObserver(watch);
    kin.observe(row, { childList: true });
    watch();
    return () => {
      sizes.disconnect();
      kin.disconnect();
    };
  });

  // ---- The timeline: it moves on by itself while `moving` holds, from where it was told.
  let told = $state({ at: 0, since: 0 });
  const atValue = $derived(el.kind === 'timeline' ? Number(bound(scope, el.at)) || 0 : 0);
  // When it was told: the same position told again (0 at the start of the next song, the
  // place a song was paused at) starts the count again all the same.
  const atTold = $derived(el.kind === 'timeline' ? toldAt(scope, el.at) : undefined);
  $effect(() => {
    told = { at: atValue, since: atTold ?? Date.now() };
  });
  const length = $derived(el.kind === 'timeline' ? Number(bound(scope, el.length)) || 0 : 0);
  let dragging = $state<number | null>(null);
  const shownAt = $derived.by(() => {
    if (dragging !== null) return dragging;
    let at = told.at;
    if (truthy(bound(scope, el.moving))) at += now - told.since;
    return Math.min(Math.max(0, at), length || at);
  });
  const parts = $derived(el.kind === 'timeline' ? timelineParts(el, scope) : { track: false, elapsed: false, total: false });
  const peaks = $derived.by(() => {
    const w = el.wave ? bound(scope, el.wave) : null;
    return Array.isArray(w) ? (w as number[]) : null;
  });
  let track: HTMLDivElement | undefined = $state();
  let waveCanvas: HTMLCanvasElement | undefined = $state();
  let trackWidth = $state(0);

  function at(e: PointerEvent): number {
    const r = track!.getBoundingClientRect();
    return Math.round(Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)) * length);
  }
  function seekDown(e: PointerEvent) {
    if (!enabled || !el.action || !length) return;
    track!.setPointerCapture(e.pointerId);
    dragging = at(e);
  }
  function seekMove(e: PointerEvent) {
    if (dragging !== null) dragging = at(e);
  }
  function seekUp() {
    if (dragging === null) return;
    const to = dragging;
    dragging = null;
    // Shown where it was let go until the module says where it is.
    told = { at: to, since: Date.now() };
    onaction(el.action!, to);
  }
  function seekKey(e: KeyboardEvent) {
    if (!enabled || !el.action || !length) return;
    const by = e.key === 'ArrowLeft' ? -5000 : e.key === 'ArrowRight' ? 5000 : 0;
    if (!by) return;
    e.preventDefault();
    const to = Math.min(length, Math.max(0, shownAt + by));
    told = { at: to, since: Date.now() };
    onaction(el.action, to);
  }

  $effect(() => {
    if (!track) return;
    const seen = new ResizeObserver(() => (trackWidth = track!.clientWidth));
    seen.observe(track);
    return () => seen.disconnect();
  });
  $effect(() => {
    if (!waveCanvas || !peaks || !trackWidth) return;
    // Painted again when a pattern behind the app has set other colors.
    void pattern.report;
    const t = theme(waveCanvas);
    const dpr = window.devicePixelRatio || 1;
    const h = waveCanvas.clientHeight;
    waveCanvas.width = Math.round(trackWidth * dpr);
    waveCanvas.height = Math.round(h * dpr);
    const g = waveCanvas.getContext('2d')!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, trackWidth, h);
    paintWave(g, 0, 0, trackWidth, h, peaks, length ? shownAt / length : 0, t.color.foam, t.color['hl-high']);
  });

  // ---- Lists: rows, picked by a click, put in another order by dragging.
  const row = $derived(el.kind === 'list' ? (kids.get(el.id) ?? [])[0] : undefined);
  const items = $derived.by(() => {
    if (el.kind !== 'list') return [];
    const v = bound(scope, el.items);
    return Array.isArray(v) ? v.slice(0, 200) : [];
  });
  /** A list shows this many rows; the rest come with the arrow under them. */
  const LIST_ROWS = 20;
  let whole = $state(false);
  const rows = $derived(whole ? items : items.slice(0, LIST_ROWS));
  let dragFrom = $state<number | null>(null);
  let dragOver = $state<number | null>(null);
  function dropRow(to: number) {
    const from = dragFrom;
    dragFrom = null;
    dragOver = null;
    if (from === null || from === to || !el.reorder || !enabled) return;
    const values = items.map((item) => valueOf({ ...scope, item }, el.value));
    const [moved] = values.splice(from, 1);
    values.splice(to, 0, moved);
    onaction(el.reorder, values);
  }

  // ---- Custom drawings, by the module.
  let drawCanvas: HTMLCanvasElement | undefined = $state();
  let drawWidth = $state(0);
  $effect(() => {
    if (!drawCanvas) return;
    const seen = new ResizeObserver(() => (drawWidth = drawCanvas!.clientWidth));
    seen.observe(drawCanvas);
    return () => seen.disconnect();
  });
  $effect(() => {
    void version;
    void pattern.report;
    if (!drawCanvas || !drawWidth || el.kind !== 'draw') return;
    const dpr = window.devicePixelRatio || 1;
    const h = drawCanvas.clientHeight;
    drawCanvas.width = Math.round(drawWidth * dpr);
    drawCanvas.height = Math.round(h * dpr);
    const g = drawCanvas.getContext('2d')!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, drawWidth, h);
    paintDrawList(g, theme(drawCanvas), 0, 0, drawWidth, h, draw(el.name ?? '', drawWidth, h));
  });

  const flexAlign = (a: Element['align']) => (a === 'start' ? 'flex-start' : a === 'end' ? 'flex-end' : a === 'stretch' ? 'stretch' : 'center');
  const flexJustify = (j: Element['justify']) => (j === 'end' ? 'flex-end' : j === 'center' ? 'center' : j === 'between' ? 'space-between' : 'flex-start');
</script>

{#if el.kind === 'row' || el.kind === 'column' || el.kind === 'stack'}
  <div
    class="box {el.kind}"
    class:bordered={el.border}
    style:gap={SPACE_CSS[el.gap ?? 0]}
    style:padding={SPACE_CSS[el.pad ?? 0]}
    style:align-items={el.kind === 'column' ? (el.align ? flexAlign(el.align) : 'stretch') : flexAlign(el.align)}
    style:justify-content={flexJustify(el.justify)}
    style:flex-grow={el.grow ?? 0}
  >
    {#each shown as k (k.id)}
      <WidgetNode el={k} {kids} {scope} {bundle} {resources} {now} {version} {draw} {onaction} />
    {/each}
  </div>
{:else if el.kind === 'text'}
  <span
    class="text"
    style:color
    style:font-size={TEXT_CSS[el.size ?? 'normal']}
    style:font-weight={el.weight === 'bold' ? 600 : 400}
    style:-webkit-line-clamp={el.lines ?? 1}
    style:flex-grow={el.grow ?? 0}>{fill(scope, el.text)}</span
  >
{:else if el.kind === 'picture'}
  <span
    class="picture"
    class:bordered={el.border}
    class:wide={el.shape === 'wide'}
    role={el.label ? 'img' : undefined}
    aria-label={el.label ? fill(scope, el.label) : undefined}
    bind:this={pictureEl}
    style:--side={el.tall ? `max(${tallSide}px, calc(${PICTURE_STEPS[el.size ?? 'normal']} * var(--step)))` : `calc(${PICTURE_STEPS[el.size ?? 'normal']} * var(--step))`}
    style:border-radius={radius}
  >
    {#if pictureUrl}<img src={pictureUrl} alt="" draggable="false" />{/if}
  </span>
{:else if el.kind === 'glyph'}
  <span class="glyph" style:color style:--px="{GLYPH_PX[el.size ?? 'normal']}px" aria-hidden="true">
    {#if el.glyph && bundle.glyphs[el.glyph]}{@html bundle.glyphs[el.glyph]}{/if}
  </span>
{:else if el.kind === 'button'}
  <button
    type="button"
    class={el.look === 'glyph' ? 'glyph-button' : 'btn'}
    class:borderless={!el.border}
    class:bordered={el.border}
    disabled={!enabled || link === null}
    aria-label={linkHost ? `${el.label ? fill(scope, el.label) + ' · ' : ''}Opens ${linkHost}` : el.label ? fill(scope, el.label) : undefined}
    style:color
    style:--px="{GLYPH_PX[el.size ?? 'normal']}px"
    style:min-height={el.look === 'glyph' ? undefined : `calc(${BUTTON_STEPS[el.size ?? 'normal']} * var(--step))`}
    style:font-size={TEXT_CSS[el.size ?? 'normal']}
    style:flex-grow={el.grow ?? 0}
    onclick={() => el.action && onaction(el.action, link !== undefined ? link : valueOf(scope, el.value))}
  >
    {#if el.glyph && bundle.glyphs[el.glyph]}<span class="glyph">{@html bundle.glyphs[el.glyph]}</span>{/if}
    {#if el.text}<span>{fill(scope, el.text)}</span>{/if}
  </button>
{:else if el.kind === 'timeline' && (parts.track || parts.elapsed || parts.total)}
  <div class="timeline" style:flex-grow={el.grow ?? 1}>
    {#if !parts.track}
      <!-- No track: the times, side by side. -->
      <span class="time">{[parts.elapsed ? clock(shownAt) : '', parts.total ? clock(length) : ''].filter(Boolean).join(' / ')}</span>
    {:else}
    {#if parts.elapsed}<span class="time">{clock(shownAt)}</span>{/if}
    <div
      class="track"
      class:can={enabled && !!el.action}
      bind:this={track}
      role="slider"
      tabindex={enabled && el.action ? 0 : -1}
      aria-label={el.label ? fill(scope, el.label) : 'Position'}
      aria-valuemin={0}
      aria-valuemax={Math.round(length / 1000)}
      aria-valuenow={Math.round(shownAt / 1000)}
      aria-valuetext={`${clock(shownAt)} of ${clock(length)}`}
      aria-disabled={!enabled}
      onpointerdown={seekDown}
      onpointermove={seekMove}
      onpointerup={seekUp}
      onpointercancel={() => (dragging = null)}
      onkeydown={seekKey}
    >
      {#if peaks}
        <canvas class="wave" bind:this={waveCanvas}></canvas>
      {:else}
        <span class="rail"><span class="fill" style:width="{length ? (shownAt / length) * 100 : 0}%"></span></span>
      {/if}
    </div>
    {#if parts.total}<span class="time end">{clock(length)}</span>{/if}
    {/if}
  </div>
{:else if el.kind === 'list' && row}
  <div class="list" role="listbox" aria-label={el.label ? fill(scope, el.label) : undefined} style:gap={SPACE_CSS[el.gap ?? 0]} style:flex-grow={el.grow ?? 0}>
    {#each rows as item, i (i)}
      {@const rowScope = { ...scope, item }}
      <div
        class="row-item"
        class:over={dragOver === i}
        class:pickable={!!el.pick && enabled}
        role="option"
        aria-selected={false}
        draggable={!!el.reorder && enabled}
        ondragstart={() => (dragFrom = i)}
        ondragover={(e) => {
          if (dragFrom === null) return;
          e.preventDefault();
          dragOver = i;
        }}
        ondragleave={() => dragOver === i && (dragOver = null)}
        ondrop={(e) => {
          e.preventDefault();
          dropRow(i);
        }}
        ondragend={() => ((dragFrom = null), (dragOver = null))}
        onclick={() => el.pick && enabled && onaction(el.pick, valueOf(rowScope, el.value))}
        onkeydown={(e) => e.key === 'Enter' && el.pick && enabled && onaction(el.pick, valueOf(rowScope, el.value))}
        tabindex={el.pick && enabled ? 0 : -1}
      >
        <WidgetNode el={row} {kids} scope={rowScope} {bundle} {resources} {now} {version} {draw} {onaction} />
      </div>
    {/each}
    {#if items.length > LIST_ROWS}
      <!-- The rest of a long list: an arrow in the next row's place, in the middle. -->
      <button type="button" class="more" aria-expanded={whole} aria-label={whole ? `Show the first ${LIST_ROWS}` : `Show all ${items.length}`} onclick={() => (whole = !whole)}>
        {@html iconSvg(whole ? 'chevron-up' : 'chevron-down')}
      </button>
    {/if}
  </div>
{:else if el.kind === 'draw'}
  <canvas class="draw" bind:this={drawCanvas} style:height="calc({el.height ?? 1} * var(--step))" style:flex-grow={el.grow ?? 1}></canvas>
{:else if el.kind === 'spacer'}
  <span class="spacer" style:flex-grow={el.grow ?? 1}></span>
{:else if el.kind === 'dot'}
  <!-- The app's own: a bubble that is lit, and blinks, while its binding holds. -->
  <span class="dot" class:lit={enabled} style:color role="img" aria-label={enabled && el.label ? fill(scope, el.label) : undefined} aria-hidden={!enabled}></span>
{/if}

<style>
  .box {
    display: flex;
    min-width: 0;
  }
  .row {
    flex-direction: row;
  }
  /* A column may be squeezed by its widget's height, so a list in it can scroll; nothing
     else in it gives way (text would be cut through). */
  .column > :global(:not(.column, .list)) {
    flex-shrink: 0;
  }
  .column {
    min-height: 0;
    flex-direction: column;
  }
  .stack {
    display: grid;
  }
  .stack > :global(*) {
    grid-area: 1 / 1;
  }
  .bordered {
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
  }
  .text {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    overflow: hidden;
    min-width: 0;
    line-height: 1.35;
    overflow-wrap: anywhere;
  }
  .picture {
    flex: none;
    width: var(--side);
    height: var(--side);
    overflow: hidden;
    background: var(--c-overlay);
  }
  .picture.wide {
    width: calc(var(--side) * 16 / 9);
  }
  .picture img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  .glyph {
    display: inline-flex;
    flex: none;
    width: var(--px);
    height: var(--px);
  }
  /* As the bubble beside someone who is live in a voice channel; unlit, a faint one. */
  .dot {
    flex: none;
    width: 9px;
    height: 9px;
    border-radius: 50%;
    background: var(--c-hl-med);
  }
  .dot.lit {
    background: currentColor;
    animation: dot-lit 1.4s ease-in-out infinite;
  }
  @keyframes dot-lit {
    50% {
      opacity: 0.15;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .dot.lit {
      animation: none;
    }
  }
  .glyph :global(svg) {
    width: 100%;
    height: 100%;
  }
  .btn {
    flex: none;
  }
  .btn.borderless {
    border-color: transparent;
  }
  .glyph-button {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--gap);
    padding: var(--gap-sm);
    border: none;
    border-radius: var(--r-sm);
    background: none;
  }
  .glyph-button.bordered {
    border: var(--border-w) solid var(--border);
  }
  .glyph-button:hover:not(:disabled) {
    background: var(--c-overlay);
  }
  .timeline {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    min-width: 0;
    height: calc(3 * var(--step));
  }
  .time {
    flex: none;
    min-width: 4ch;
    color: var(--c-subtle);
    font-size: calc(var(--fs-sm) - 2px);
    font-variant-numeric: tabular-nums;
  }
  .time.end {
    text-align: right;
  }
  .track {
    flex: 1;
    min-width: 0;
    height: 100%;
    display: flex;
    align-items: center;
    border-radius: var(--r-sm);
    touch-action: none;
  }
  .track.can {
    cursor: pointer;
  }
  .wave {
    width: 100%;
    height: calc(100% - 4px);
    display: block;
  }
  .rail {
    position: relative;
    width: 100%;
    height: 4px;
    border-radius: 2px;
    background: var(--c-hl-med);
    overflow: hidden;
  }
  .fill {
    position: absolute;
    inset: 0 auto 0 0;
    background: var(--c-foam);
  }
  /* A list gives way when its widget has no more room, and scrolls, with no bar. */
  .list {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    scrollbar-width: none;
  }
  .list::-webkit-scrollbar {
    display: none;
  }
  .row-item {
    flex: none;
  }
  .more {
    flex: none;
    display: flex;
    justify-content: center;
    width: 100%;
    padding: var(--gap-xs) 0;
    border: none;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .more:hover {
    color: var(--c-text);
    background: var(--c-overlay);
  }
  .more :global(svg) {
    width: 18px;
    height: 18px;
  }
  .row-item {
    border-radius: var(--r-sm);
    padding: var(--gap-xs) var(--gap-sm);
  }
  .row-item.pickable {
    cursor: pointer;
  }
  .row-item.pickable:hover,
  .row-item.over {
    background: var(--c-overlay);
  }
  .row-item[draggable='true'] {
    cursor: grab;
  }
  .draw {
    display: block;
    width: 100%;
    min-width: 0;
  }
  .spacer {
    min-width: 0;
  }
</style>
