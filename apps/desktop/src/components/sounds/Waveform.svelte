<script lang="ts">
  /**
   * A sound's waveform with the part kept marked by two handles. Drag a handle, drag the
   * kept part to move it, or press outside it to move the nearer handle there. The kept
   * part is at most `maxSeconds` long: dragging one handle past that brings the other.
   */
  import { MIN_SECONDS, peaks } from '../../lib/sounds';

  interface Props {
    buffer: AudioBuffer;
    /** The part kept, in seconds. */
    start: number;
    end: number;
    maxSeconds: number;
    /** Where the preview is, in seconds, while it plays. */
    playhead?: number | null;
    height?: number;
  }

  let { buffer, start = $bindable(), end = $bindable(), maxSeconds, playhead = null, height = 72 }: Props = $props();

  let width = $state(0);
  let wrap: HTMLDivElement | undefined = $state();
  let canvas: HTMLCanvasElement | undefined = $state();
  let dark = $state(matchMedia('(prefers-color-scheme: dark)').matches);

  const duration = $derived(Math.max(buffer.duration, MIN_SECONDS));
  // A bar every 3 px.
  const bars = $derived(peaks(buffer, Math.max(1, Math.floor(width / 3))));
  const pct = (t: number) => `${(t / duration) * 100}%`;
  const HANDLES = ['start', 'end'] as const;

  $effect(() => {
    const media = matchMedia('(prefers-color-scheme: dark)');
    const change = () => (dark = media.matches);
    media.addEventListener('change', change);
    return () => media.removeEventListener('change', change);
  });

  $effect(() => {
    if (!canvas || width === 0) return;
    void dark;
    const ratio = window.devicePixelRatio || 1;
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
    const g = canvas.getContext('2d');
    if (!g) return;
    g.setTransform(ratio, 0, 0, ratio, 0, 0);
    g.clearRect(0, 0, width, height);
    const style = getComputedStyle(canvas);
    const accent = style.getPropertyValue('--c-iris').trim() || '#c4a7e7';
    const muted = style.getPropertyValue('--c-subtle').trim() || '#908caa';
    const text = style.getPropertyValue('--c-text').trim() || '#e0def4';
    const x0 = (start / duration) * width;
    const x1 = (end / duration) * width;

    g.fillStyle = accent;
    g.globalAlpha = 0.12;
    g.fillRect(x0, 0, x1 - x0, height);
    const step = width / bars.length;
    bars.forEach((peak, i) => {
      const x = i * step;
      const inside = x + step / 2 >= x0 && x + step / 2 <= x1;
      g.fillStyle = inside ? accent : muted;
      g.globalAlpha = inside ? 1 : 0.4;
      const h = Math.max(1, peak * (height - 8));
      g.fillRect(x, (height - h) / 2, Math.max(1, step - 1), h);
    });
    g.globalAlpha = 1;
    if (playhead !== null) {
      g.fillStyle = text;
      g.fillRect((playhead / duration) * width - 0.75, 0, 1.5, height);
    }
  });

  function setStart(t: number) {
    const s = Math.min(Math.max(0, t), end - MIN_SECONDS);
    start = s;
    if (end - s > maxSeconds) end = s + maxSeconds;
  }

  function setEnd(t: number) {
    const e = Math.max(Math.min(duration, t), start + MIN_SECONDS);
    end = e;
    if (e - start > maxSeconds) start = e - maxSeconds;
  }

  function moveTo(t: number) {
    const length = end - start;
    const s = Math.min(Math.max(0, t), duration - length);
    start = s;
    end = s + length;
  }

  // Pointer handling is on the whole waveform; the handles are what the keyboard uses.
  $effect(() => {
    const el = wrap;
    if (!el) return;
    let drag: { what: 'start' | 'end' | 'move'; offset: number } | null = null;
    const timeAt = (x: number) => {
      const rect = el.getBoundingClientRect();
      return (Math.min(Math.max(0, x - rect.left), rect.width) / Math.max(1, rect.width)) * duration;
    };
    const down = (e: PointerEvent) => {
      if (e.button !== 0) return;
      const rect = el.getBoundingClientRect();
      const t = timeAt(e.clientX);
      const px = (time: number) => rect.left + (time / duration) * rect.width;
      const toStart = Math.abs(e.clientX - px(start));
      const toEnd = Math.abs(e.clientX - px(end));
      if (Math.min(toStart, toEnd) <= 10) drag = { what: toStart <= toEnd ? 'start' : 'end', offset: 0 };
      else if (t > start && t < end) drag = { what: 'move', offset: t - start };
      else {
        drag = { what: t < start ? 'start' : 'end', offset: 0 };
        if (t < start) setStart(t);
        else setEnd(t);
      }
      el.setPointerCapture(e.pointerId);
      e.preventDefault();
    };
    const move = (e: PointerEvent) => {
      if (!drag) return;
      const t = timeAt(e.clientX);
      if (drag.what === 'start') setStart(t);
      else if (drag.what === 'end') setEnd(t);
      else moveTo(t - drag.offset);
    };
    const up = () => (drag = null);
    el.addEventListener('pointerdown', down);
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', up);
    el.addEventListener('pointercancel', up);
    return () => {
      el.removeEventListener('pointerdown', down);
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', up);
      el.removeEventListener('pointercancel', up);
    };
  });

  function onkey(which: 'start' | 'end', e: KeyboardEvent) {
    const by = e.shiftKey ? 1 : 0.1;
    const delta = e.key === 'ArrowLeft' || e.key === 'ArrowDown' ? -by : e.key === 'ArrowRight' || e.key === 'ArrowUp' ? by : 0;
    const jump = e.key === 'Home' ? -Infinity : e.key === 'End' ? Infinity : 0;
    if (!delta && !jump) return;
    e.preventDefault();
    const at = (which === 'start' ? start : end) + (jump || delta);
    if (which === 'start') setStart(at);
    else setEnd(at);
  }
</script>

<div class="wave" bind:this={wrap} bind:clientWidth={width} style:height="{height}px">
  <canvas bind:this={canvas} style:width="{width}px" style:height="{height}px"></canvas>
  {#each HANDLES as which (which)}
    {@const at = which === 'start' ? start : end}
    <div
      class="handle {which}"
      style:left={pct(at)}
      role="slider"
      tabindex="0"
      aria-label={which === 'start' ? 'Start of the part kept' : 'End of the part kept'}
      aria-valuemin={0}
      aria-valuemax={Math.round(duration * 10) / 10}
      aria-valuenow={Math.round(at * 10) / 10}
      aria-valuetext="{at.toFixed(1)} seconds"
      onkeydown={(e) => onkey(which, e)}
    ></div>
  {/each}
</div>

<style>
  .wave {
    position: relative;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    touch-action: none;
    cursor: pointer;
    user-select: none;
  }

  canvas {
    display: block;
  }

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
</style>
