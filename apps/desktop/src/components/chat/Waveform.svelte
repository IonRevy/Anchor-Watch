<script lang="ts" module>
  /** Each bar is 3 px wide with 2 px between bars. */
  const BAR = 3;
  const GAP = 2;

  /** How many bars fit across `width` px. */
  export function barsFor(width: number): number {
    return Math.max(1, Math.floor((width + GAP) / (BAR + GAP)));
  }

  /**
   * `peaks` stretched or squeezed to exactly `n` bars: the loudest of each stretch when
   * there are more peaks than bars, a smooth line between neighbours when there are fewer.
   */
  export function resample(peaks: number[], n: number): number[] {
    if (!peaks.length || n < 1) return [];
    if (peaks.length === n) return peaks;
    const out: number[] = [];
    if (peaks.length > n) {
      for (let i = 0; i < n; i++) {
        const a = Math.floor((i * peaks.length) / n);
        const b = Math.max(a + 1, Math.floor(((i + 1) * peaks.length) / n));
        let top = 0;
        for (let j = a; j < b; j++) top = Math.max(top, peaks[j]);
        out.push(top);
      }
    } else {
      for (let i = 0; i < n; i++) {
        const at = n === 1 ? 0 : (i * (peaks.length - 1)) / (n - 1);
        const j = Math.floor(at);
        const next = peaks[Math.min(peaks.length - 1, j + 1)];
        out.push(peaks[j] + (next - peaks[j]) * (at - j));
      }
    }
    return out;
  }
</script>

<script lang="ts">
  /**
   * A voice memo's waveform as rounded bars. `fit` stretches the whole memo across the
   * space it has; `live` (while recording) adds bars from the left and, once they reach
   * the right end, scrolls them left, the oldest going out of sight at the left edge.
   * Clicking or dragging across it scrubs (`onseek`, 0 to 1); `progress` colors the part
   * played, and null leaves it all one color.
   */
  let {
    peaks,
    mode = 'fit',
    progress = null,
    color = 'var(--c-subtle)',
    played = 'var(--c-text)',
    height = 36,
    onseek,
  }: { peaks: number[]; mode?: 'fit' | 'live'; progress?: number | null; color?: string; played?: string; height?: number; onseek?: (p: number) => void } = $props();

  let width = $state(0);
  let dragging = false;

  const shown = $derived.by(() => {
    if (!width) return [];
    const n = barsFor(width);
    return mode === 'live' ? peaks.slice(-n) : resample(peaks, n);
  });

  function seekAt(e: PointerEvent) {
    if (!onseek) return;
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    onseek(Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)));
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="wave {mode}"
  bind:clientWidth={width}
  style:height="{height}px"
  style:--bar="{BAR}px"
  style:--gap="{GAP}px"
  class:seekable={!!onseek}
  onpointerdown={(e) => {
    if (!onseek) return;
    // No text selection or drag starts from here, so scrubbing stays a scrub.
    e.preventDefault();
    dragging = true;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    seekAt(e);
  }}
  onpointermove={(e) => dragging && seekAt(e)}
  onpointerup={() => (dragging = false)}
  onpointercancel={() => (dragging = false)}
  ondragstart={(e) => e.preventDefault()}
>
  {#each shown as p, i (i)}
    <span class="bar" style:height="{Math.max(18, (p / 255) * 100)}%" style:background={progress !== null && (i + 0.5) / shown.length <= progress ? played : color}></span>
  {/each}
</div>

<style>
  .wave {
    display: flex;
    align-items: center;
    gap: var(--gap);
    flex: 1;
    min-width: 0;
    overflow: hidden;
  }
  .seekable {
    cursor: pointer;
  }
  .bar {
    flex: 0 0 var(--bar);
    border-radius: var(--r-pill);
  }
  /* Fitted bars share out any spare width, so they reach both ends exactly. */
  .fit .bar {
    flex: 1 1 0;
    min-width: 0;
  }
</style>
