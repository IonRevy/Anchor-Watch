<script lang="ts" module>
  /** Each color field's panel has an id of its own, for the button to name it. */
  let made = 0;

  /** `#rgb` or `#rrggbb` (the `#` may be left out) as `#rrggbb` in lower case; null when it is neither. */
  export function parseHex(text: string): string | null {
    const m = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(text.trim());
    if (!m) return null;
    const d = m[1].toLowerCase();
    return '#' + (d.length === 3 ? d.replace(/./g, (c) => c + c) : d);
  }

  /** Hue 0 to 360, saturation and value 0 to 1, as `#rrggbb`. */
  export function hsvToHex(h: number, s: number, v: number): string {
    const f = (n: number) => {
      const k = (n + h / 60) % 6;
      return Math.round(255 * (v - v * s * Math.max(0, Math.min(k, 4 - k, 1))));
    };
    return '#' + [f(5), f(3), f(1)].map((c) => c.toString(16).padStart(2, '0')).join('');
  }

  /** `#rrggbb` as hue 0 to 360, saturation and value 0 to 1. */
  export function hexToHsv(hex: string): [number, number, number] {
    const n = parseInt(hex.slice(1), 16);
    const r = (n >> 16) / 255;
    const g = ((n >> 8) & 255) / 255;
    const b = (n & 255) / 255;
    const max = Math.max(r, g, b);
    const d = max - Math.min(r, g, b);
    let h = 0;
    if (d) {
      if (max === r) h = ((g - b) / d + 6) % 6;
      else if (max === g) h = (b - r) / d + 2;
      else h = (r - g) / d + 4;
    }
    return [h * 60, max ? d / max : 0, max];
  }
</script>

<script lang="ts">
  /**
   * A color field of the app's own: a swatch that shows the color, and a panel under it
   * (above it when there is no room below) to choose another. In the panel: a square of
   * every saturation and brightness of one hue, a slider for the hue, the color as hex
   * text, and a pipette that picks a color from anywhere on the screen (the back end's
   * `pick_screen_color`: the screen is shown as a still picture to click on).
   *
   * The panel is drawn over everything, as a dropdown's list is (Select.svelte), and is
   * closed by a press anywhere else, by Escape, and by anything scrolling or changing
   * size around it. `oninput` follows every change, a drag included; `onchange` is called
   * when a change is finished (the pointer let go, a key, the hex text, the pipette).
   */
  import { untrack } from 'svelte';
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import Icon from './Icon.svelte';

  let {
    value = $bindable(),
    oninput,
    onchange,
    id,
    label,
    disabled = false,
    class: extra = '',
  }: {
    /** The color, as `#rrggbb`. */
    value: string;
    oninput?: (color: string) => void;
    onchange?: (color: string) => void;
    id?: string;
    /** Said for the field where no label on the page names it. */
    label?: string;
    disabled?: boolean;
    /** More classes for the swatch. */
    class?: string;
  } = $props();

  const panelId = `color-panel-${++made}`;
  /** The screen can only be picked from in the app itself, not in a browser's preview. */
  const pipette = isTauri();

  let button: HTMLButtonElement | undefined = $state();
  let panel: HTMLDivElement | undefined = $state();
  let open = $state(false);
  /** The screen is being picked from: the app's window loses the keyboard, and the panel stays. */
  let picking = $state(false);

  /** The color shown: what is given, or black when that is not a color. */
  const color = $derived(parseHex(value ?? '') ?? '#000000');

  // The color as the panel holds it. The hue is kept apart from the color, so that it is
  // not lost at grey, black and white, which have none.
  let hue = $state(0);
  let sat = $state(0);
  let val = $state(0);
  $effect.pre(() => {
    const given = color;
    untrack(() => {
      if (hsvToHex(hue, sat, val) === given) return;
      const [h, s, v] = hexToHsv(given);
      if (s && v) hue = h;
      sat = s;
      val = v;
    });
  });

  /** The hex text as typed; it follows the color while it is not being typed in. */
  // svelte-ignore state_referenced_locally
  let text = $state(color);
  let typing = $state(false);
  $effect.pre(() => {
    const given = color;
    untrack(() => {
      if (!typing) text = given;
    });
  });

  /** The last color `onchange` was told of: a finished change is told once. */
  // svelte-ignore state_referenced_locally
  let told = color;

  function put(next: string) {
    if (next === color) return;
    value = next;
    oninput?.(next);
  }
  function finish() {
    const now = parseHex(value ?? '') ?? '#000000';
    if (now === told) return;
    told = now;
    onchange?.(now);
  }
  function setHsv(h: number, s: number, v: number) {
    hue = Math.max(0, Math.min(360, h));
    sat = Math.max(0, Math.min(1, s));
    val = Math.max(0, Math.min(1, v));
    put(hsvToHex(hue, sat, val));
  }

  function show() {
    if (disabled || open) return;
    told = color;
    open = true;
  }
  function close() {
    if (!open) return;
    open = false;
    typing = false;
    finish();
  }

  // ---- The square and the hue slider: a press takes the pointer until it is let go.

  let dragging = $state<'square' | 'hue' | null>(null);

  function at(e: PointerEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const x = r.width ? Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) : 0;
    const y = r.height ? Math.max(0, Math.min(1, (e.clientY - r.top) / r.height)) : 0;
    return { x, y };
  }
  function move(e: PointerEvent, part: 'square' | 'hue') {
    const { x, y } = at(e);
    if (part === 'square') setHsv(hue, x, 1 - y);
    else setHsv(x * 360, sat, val);
  }
  function press(e: PointerEvent, part: 'square' | 'hue') {
    if (e.button !== 0) return;
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    el.focus();
    e.preventDefault();
    dragging = part;
    move(e, part);
  }
  function letGo() {
    if (!dragging) return;
    dragging = null;
    finish();
  }

  function squareKeys(e: KeyboardEvent) {
    const by = e.shiftKey ? 0.1 : 0.01;
    if (e.key === 'ArrowLeft') setHsv(hue, sat - by, val);
    else if (e.key === 'ArrowRight') setHsv(hue, sat + by, val);
    else if (e.key === 'ArrowUp') setHsv(hue, sat, val + by);
    else if (e.key === 'ArrowDown') setHsv(hue, sat, val - by);
    else return;
    e.preventDefault();
    e.stopPropagation();
    finish();
  }
  function hueKeys(e: KeyboardEvent) {
    const by = e.shiftKey ? 10 : 1;
    if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') setHsv(hue - by, sat, val);
    else if (e.key === 'ArrowRight' || e.key === 'ArrowUp') setHsv(hue + by, sat, val);
    else if (e.key === 'Home') setHsv(0, sat, val);
    else if (e.key === 'End') setHsv(360, sat, val);
    else return;
    e.preventDefault();
    e.stopPropagation();
    finish();
  }

  // ---- The hex text: a whole color typed is taken at once; Enter finishes it.

  function typed(e: Event) {
    typing = true;
    text = (e.currentTarget as HTMLInputElement).value;
    const next = parseHex(text);
    if (next) put(next);
  }
  function typedKeys(e: KeyboardEvent) {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    e.stopPropagation();
    const next = parseHex(text);
    if (next) put(next);
    typing = false;
    text = parseHex(value ?? '') ?? '#000000';
    finish();
  }
  function typedDone() {
    typing = false;
    finish();
  }

  // ---- The pipette: the back end shows the screen as a still picture and gives the color clicked.

  async function pickScreen() {
    if (picking) return;
    picking = true;
    try {
      const picked = await invoke<string | null>('pick_screen_color');
      const next = picked ? parseHex(picked) : null;
      if (next) {
        put(next);
        finish();
      }
    } catch {
      // Nothing was picked: the color stays.
    } finally {
      picking = false;
    }
  }

  function keys(e: KeyboardEvent) {
    if (!open || e.key !== 'Escape') return;
    // Only the panel closes: not the window the field is in.
    e.preventDefault();
    e.stopPropagation();
    close();
    button?.focus();
  }

  /** Puts the panel under the swatch, or above it when there is more room there and it does not fit below. */
  function place() {
    if (!button || !panel) return;
    const r = button.getBoundingClientRect();
    const gap = parseFloat(getComputedStyle(panel).marginTop) || 0;
    const h = panel.offsetHeight;
    const below = window.innerHeight - r.bottom - 2 * gap;
    const above = r.top - 2 * gap;
    const up = h > below && above > below;
    panel.style.top = up ? 'auto' : `${r.bottom}px`;
    panel.style.bottom = up ? `${window.innerHeight - r.top}px` : 'auto';
    panel.style.left = `${Math.max(gap, Math.min(r.left, window.innerWidth - panel.offsetWidth - gap))}px`;
  }

  // While it is open: over everything, in its place, and closed by a press anywhere else
  // and by anything scrolling or changing size around it.
  $effect(() => {
    if (!open || !panel) return;
    const el = panel;
    // The top layer: over every window, cut by nothing.
    if (!el.matches(':popover-open')) el.showPopover?.();
    place();
    const pressed = (e: PointerEvent) => {
      const t = e.target as Node | null;
      if (t && (el.contains(t) || button?.contains(t))) return;
      close();
    };
    const scrolled = (e: Event) => {
      if (e.target instanceof Node && el.contains(e.target)) return;
      close();
    };
    // Picking from the screen takes the keyboard from the window: that is not leaving it.
    const left = () => {
      if (!picking) close();
    };
    document.addEventListener('pointerdown', pressed, true);
    window.addEventListener('scroll', scrolled, true);
    window.addEventListener('resize', close);
    window.addEventListener('blur', left);
    return () => {
      document.removeEventListener('pointerdown', pressed, true);
      window.removeEventListener('scroll', scrolled, true);
      window.removeEventListener('resize', close);
      window.removeEventListener('blur', left);
    };
  });

  // Switched off while open: closed.
  $effect(() => {
    if (disabled && open) close();
  });
</script>

<button
  bind:this={button}
  type="button"
  class="color-field {extra}"
  class:open
  {id}
  {disabled}
  aria-label={label}
  aria-haspopup="dialog"
  aria-expanded={open}
  aria-controls={open ? panelId : undefined}
  onclick={() => (open ? close() : show())}
  onkeydown={keys}
>
  <span class="swatch" style:background={color}></span>
</button>

{#if open}
  <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
  <div
    bind:this={panel}
    id={panelId}
    class="panel"
    popover="manual"
    data-over-settings
    role="dialog"
    aria-label={label ?? 'Color'}
    tabindex="-1"
    style:--hue={hue}
    style:--s={sat}
    style:--v={val}
    onkeydown={keys}
    onclick={(e) => {
      // A press in the panel is not a press on a label the field is in.
      e.preventDefault();
      e.stopPropagation();
    }}
  >
    <div
      class="square"
      class:dragging={dragging === 'square'}
      role="slider"
      tabindex="0"
      aria-label="Saturation and brightness"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(sat * 100)}
      aria-valuetext="Saturation {Math.round(sat * 100)}%, brightness {Math.round(val * 100)}%"
      onpointerdown={(e) => press(e, 'square')}
      onpointermove={(e) => dragging === 'square' && move(e, 'square')}
      onpointerup={letGo}
      onpointercancel={letGo}
      onkeydown={squareKeys}
    >
      <span class="knob" style:background={color}></span>
    </div>
    <div
      class="hue"
      class:dragging={dragging === 'hue'}
      role="slider"
      tabindex="0"
      aria-label="Hue"
      aria-valuemin={0}
      aria-valuemax={360}
      aria-valuenow={Math.round(hue)}
      onpointerdown={(e) => press(e, 'hue')}
      onpointermove={(e) => dragging === 'hue' && move(e, 'hue')}
      onpointerup={letGo}
      onpointercancel={letGo}
      onkeydown={hueKeys}
    >
      <span class="knob"></span>
    </div>
    <div class="foot">
      <input
        class="field hex"
        aria-label="Hex color"
        maxlength="7"
        spellcheck="false"
        autocomplete="off"
        value={text}
        oninput={typed}
        onkeydown={typedKeys}
        onblur={typedDone}
      />
      {#if pipette}
        <button type="button" class="btn pipette" aria-label="Pick from the screen" disabled={picking} onclick={pickScreen}><Icon name="crosshair" size={18} /></button>
      {/if}
    </div>
  </div>
{/if}

<style>
  /* The swatch: a square button's size, unless the place it is in gives it another
     (`--color-w`, `--color-h` and `--color-pad`, set on anything around it). */
  .color-field {
    flex: none;
    display: block;
    width: var(--color-w, var(--ctl-h));
    height: var(--color-h, var(--ctl-h));
    padding: var(--color-pad, var(--gap-sm));
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    cursor: pointer;
  }
  .color-field.open {
    border-color: var(--c-foam);
  }
  .color-field:disabled {
    cursor: default;
  }
  .swatch {
    display: block;
    width: 100%;
    height: 100%;
    border-radius: calc(var(--r-sm) - var(--color-pad, var(--gap-sm)));
  }

  /* The panel: a menu's box. */
  .panel {
    --knob: 14px;
    position: fixed;
    inset: auto;
    z-index: 1000;
    display: flex;
    flex-direction: column;
    gap: var(--step);
    width: calc(26 * var(--step) + 2 * var(--border-w));
    max-width: calc(100vw - 2 * var(--gap-sm));
    margin: var(--gap-sm) 0;
    padding: var(--pad-1);
    overflow: visible;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-base);
    color: var(--c-text);
    font-size: var(--fs-sm);
    box-shadow: var(--shadow);
  }

  /* Every saturation (left to right) and brightness (bottom to top) of the hue. */
  .square {
    position: relative;
    height: calc(16 * var(--step));
    border-radius: var(--r-sm);
    background:
      linear-gradient(to top, #000, transparent),
      linear-gradient(to right, #fff, transparent),
      hsl(var(--hue) 100% 50%);
    cursor: crosshair;
    touch-action: none;
  }
  .square .knob {
    left: calc(var(--s) * 100%);
    top: calc((1 - var(--v)) * 100%);
  }

  .hue {
    position: relative;
    height: var(--knob);
    border-radius: var(--r-pill);
    background: linear-gradient(to right, #f00, #ff0, #0f0, #0ff, #00f, #f0f, #f00);
    cursor: pointer;
    touch-action: none;
  }
  .hue .knob {
    left: calc(var(--hue) / 360 * 100%);
    top: 50%;
    background: hsl(var(--hue) 100% 50%);
  }

  .knob {
    position: absolute;
    width: var(--knob);
    height: var(--knob);
    margin: calc(var(--knob) / -2) 0 0 calc(var(--knob) / -2);
    border: var(--border-w-2) solid var(--on-picture);
    border-radius: 50%;
    box-shadow: 0 0 0 var(--border-w) var(--scrim);
    transition: transform 0.12s;
    pointer-events: none;
  }
  /* Larger while it is dragged. */
  .dragging .knob {
    transform: scale(1.3);
  }
  .square:focus-visible,
  .hue:focus-visible {
    outline-offset: var(--gap-xs);
  }

  .foot {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
  }
  .hex {
    flex: 1;
    min-width: 0;
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .pipette {
    flex: none;
    width: var(--ctl-h);
    padding: 0;
  }
</style>
