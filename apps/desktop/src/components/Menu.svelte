<script lang="ts" module>
  import type { IconName } from '../lib/icons';

  export interface MenuItem {
    label: string;
    /** Shown before its name. When any row has one, every row keeps the room for one. */
    icon?: IconName;
    action?: () => void;
    danger?: boolean;
    /** A heading row (not clickable). */
    heading?: boolean;
    /** The one chosen now: marked with a dot after its name. */
    checked?: boolean;
    /** A row with a number in a box instead of something to choose: the box is typed in,
     *  or dragged sideways (and the arrow keys step it). The menu stays open meanwhile. */
    number?: { value: number; min: number; max: number; unit: string; onchange: (value: number) => void };
    /** A row that shows a number the app sets itself, read again four times a second
     *  while the menu is open (null: nothing to show now). */
    shows?: { read: () => number | null; unit: string };
    /** A row for a level the app sets itself (`read`, in %, as `shows`) that can be set by
     *  hand instead. Clicked, it becomes the number and a slider, 0 to `max` %, starting
     *  where the app had it; the number, clicked, hands it back to the app. `set` is told
     *  each value by hand, and null when it is handed back. The menu stays open. */
    level?: { read: () => number | null; manual: number | null; max: number; set: (value: number | null) => void };
  }
</script>

<script lang="ts">
  /**
   * A right-click menu at a point; closes on a click anywhere or Escape. It takes the
   * keyboard while it is open: the arrows, Home and End move through it, Enter or Space
   * chooses, Tab closes it, and what had the keyboard before gets it back.
   */
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import Level from './Level.svelte';

  let { x, y, items, onclose }: { x: number; y: number; items: MenuItem[]; onclose: () => void } = $props();

  let el: HTMLDivElement | undefined = $state();
  let pos = $state({ x: 0, y: 0 });
  const icons = $derived(items.some((i) => i.icon));

  /** The rows that can be chosen, top to bottom. */
  const rows = (menu: HTMLElement | undefined) => [...(menu?.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]') ?? [])];

  onMount(() => {
    const before = document.activeElement as HTMLElement | null;
    rows(el)[0]?.focus();
    return () => before?.focus?.();
  });

  function keys(e: KeyboardEvent) {
    const list = rows(el);
    const at = list.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: list.length - 1 }[e.key];
    if (to === undefined) {
      if (e.key === 'Tab') {
        e.preventDefault();
        onclose();
      }
      return;
    }
    e.preventDefault();
    list[(to + list.length) % list.length]?.focus();
  }

  // ---- Numbers the app sets itself: read again while the menu is open.
  let clock = $state(0);
  $effect(() => {
    if (!items.some((i) => i.shows || i.level)) return;
    const timer = setInterval(() => (clock += 1), 250);
    return () => clearInterval(timer);
  });
  const read = (item: MenuItem) => (void clock, (item.shows ?? item.level)!.read());

  // ---- A level set by hand: as it is now, by the row's place in the menu (undefined:
  // as the row was given).
  let byHand = $state<Record<number, number | null>>({});
  const handOf = (i: number, item: MenuItem) => (i in byHand ? byHand[i] : item.level!.manual);
  function setLevel(i: number, item: MenuItem, value: number | null) {
    byHand[i] = value;
    item.level!.set(value);
  }

  // ---- A number box: its row's number as it is now, by the row's place in the menu.
  let numbers = $state<Record<number, number>>({});
  /** The pointer went down on a box: where, and the number then. A drag once it has moved. */
  let grip: { i: number; x: number; from: number; dragged: boolean } | null = null;

  function setNumber(i: number, item: MenuItem, value: number) {
    const n = item.number!;
    const v = Math.round(Math.min(n.max, Math.max(n.min, Number.isFinite(value) ? value : n.value)));
    numbers[i] = v;
    n.onchange(v);
    return v;
  }
  const shown = (i: number, item: MenuItem) => numbers[i] ?? item.number!.value;

  function boxDown(e: PointerEvent, i: number, item: MenuItem) {
    if (e.button !== 0) return;
    grip = { i, x: e.clientX, from: shown(i, item), dragged: false };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function boxMove(e: PointerEvent, item: MenuItem) {
    if (!grip) return;
    const by = e.clientX - grip.x;
    // A few pixels first: a click is for typing.
    if (!grip.dragged && Math.abs(by) < 3) return;
    grip.dragged = true;
    const box = e.currentTarget as HTMLInputElement;
    box.value = String(setNumber(grip.i, item, grip.from + by));
  }
  function boxUp(e: PointerEvent) {
    const box = e.currentTarget as HTMLInputElement;
    // Dragged: the box is not left for typing. Clicked: it is, with its number selected.
    if (grip?.dragged) box.blur();
    else box.select();
    grip = null;
  }
  function boxKey(e: KeyboardEvent, i: number, item: MenuItem) {
    const box = e.currentTarget as HTMLInputElement;
    const step = e.key === 'ArrowUp' ? 5 : e.key === 'ArrowDown' ? -5 : 0;
    if (step) {
      e.preventDefault();
      box.value = String(setNumber(i, item, (Number(box.value) || 0) + step));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      box.value = String(setNumber(i, item, Number(box.value)));
      onclose();
    }
    // The menu's own arrows and Tab are for its rows, not for a box being typed in.
    if (e.key !== 'Escape') e.stopPropagation();
  }

  $effect(() => {
    const w = el?.offsetWidth ?? 200;
    const h = el?.offsetHeight ?? 200;
    pos = { x: Math.min(x, window.innerWidth - w - 8), y: Math.min(y, window.innerHeight - h - 8) };
  });
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={onclose} oncontextmenu={(e) => (e.preventDefault(), onclose())}></div>
<div class="menu" role="menu" tabindex="-1" bind:this={el} style:left="{pos.x}px" style:top="{pos.y}px" onkeydown={keys}>
  {#each items as item, i (i)}
    {#if item.heading}
      <div class="heading">{item.label}</div>
    {:else if item.shows}
      {@const now = read(item)}
      <div class="number" role="status">
        <span class="label">{item.label}</span>
        <span class="box shown">{now === null ? '…' : `${Math.round(now)}${item.shows.unit}`}</span>
      </div>
    {:else if item.level}
      {@const hand = handOf(i, item)}
      {#if hand === null}
        {@const now = read(item)}
        <button role="menuitem" class="level" aria-label="{item.label} {now === null ? '' : `${Math.round(now)}%`}: set it by hand" onclick={() => setLevel(i, item, Math.min(item.level!.max, Math.max(0, Math.round((now ?? 100) / 5) * 5)))}>
          <span class="label">{item.label}</span>
          <span class="pct">{now === null ? '…' : `${Math.round(now)}%`}</span>
        </button>
      {:else}
        <div class="number byhand">
          <button role="menuitem" class="pct" aria-label="{Math.round(hand)}%, set by hand: back to automatic" onclick={() => setLevel(i, item, null)}>{Math.round(hand)}%</button>
          <Level value={hand} max={item.level.max} label={item.label} oninput={(v) => setLevel(i, item, v)} />
        </div>
      {/if}
    {:else if item.number}
      <label class="number">
        <span class="label">{item.label}</span>
        <span class="box">
          <input
            inputmode="numeric"
            maxlength="4"
            value={shown(i, item)}
            aria-label="{item.label}, {item.number.min} to {item.number.max}{item.number.unit}"
            onpointerdown={(e) => boxDown(e, i, item)}
            onpointermove={(e) => boxMove(e, item)}
            onpointerup={boxUp}
            onpointercancel={() => (grip = null)}
            onkeydown={(e) => boxKey(e, i, item)}
            onchange={(e) => (e.currentTarget.value = String(setNumber(i, item, Number(e.currentTarget.value))))}
          />{item.number.unit}
        </span>
      </label>
    {:else}
      <button
        role="menuitem"
        class:danger={item.danger}
        onclick={() => {
          onclose();
          item.action?.();
        }}
      >
        {#if icons}<span class="glyph">{#if item.icon}<Icon name={item.icon} size={18} />{/if}</span>{/if}
        <span class="label">{item.label}</span>{#if item.checked}<span class="check" aria-hidden="true">•</span>{/if}
      </button>
    {/if}
  {/each}
</div>

<style>
  .veil {
    position: fixed;
    inset: 0;
    z-index: 90;
  }
  .menu {
    position: fixed;
    z-index: 91;
    min-width: 200px;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  button {
    display: flex;
    width: 100%;
    align-items: center;
    gap: var(--btn-gap);
    padding: var(--btn-gap) var(--step);
    border: none;
    border-radius: var(--r-sm);
    background: none;
    text-align: left;
  }
  button:hover,
  button:focus-visible {
    background: var(--c-overlay);
    outline: none;
  }
  .label {
    flex: 1;
    min-width: 0;
  }
  .glyph {
    flex: none;
    display: flex;
    width: 18px;
    height: 18px;
    color: var(--c-subtle);
  }
  /* A row with a number box: the row's name, then the box, which is dragged sideways. */
  .number {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    padding: var(--btn-gap) var(--step);
  }
  .box {
    display: flex;
    align-items: center;
    padding: 0 var(--btn-gap);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    color: var(--c-subtle);
    cursor: ew-resize;
  }
  /* A number only shown: no frame to type in or drag. */
  .box.shown {
    border-color: transparent;
    background: none;
    color: var(--c-text);
    font-variant-numeric: tabular-nums;
    cursor: default;
  }
  .box:focus-within {
    border-color: var(--c-text);
  }
  .box input {
    width: 4ch;
    padding: var(--gap-xs) 0;
    border: none;
    background: none;
    outline: none;
    color: var(--c-text);
    font: inherit;
    font-variant-numeric: tabular-nums;
    text-align: right;
    cursor: inherit;
  }
  /* A level: its number has a frame of one width whatever it reads (0% to 500%), so the
     slider beside it keeps its length while it is moved. */
  .pct {
    flex: none;
    width: 5ch;
    padding: 0;
    text-align: right;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  button.pct {
    display: block;
    width: 5ch;
    padding: var(--gap-xs) 0;
    text-align: right;
  }
  .byhand {
    gap: var(--step);
    /* The row is as tall as a row with words in it. */
    padding-top: calc(var(--btn-gap) - 2px);
    padding-bottom: calc(var(--btn-gap) - 2px);
  }
  .check {
    color: var(--c-foam);
  }
  .danger {
    color: var(--c-love);
  }
  .heading {
    padding: var(--btn-gap) var(--step) 0;
    color: var(--c-muted);
  }
</style>
