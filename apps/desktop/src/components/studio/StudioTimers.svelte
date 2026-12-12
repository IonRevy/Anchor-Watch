<script lang="ts">
  /**
   * How long the Studio has been live, recording, or filling its replay buffer: shown in
   * the middle of the window's top bar for as long as any of them runs, with the Studio
   * open or not. Live also says how fast it sends, while the Studio is open to ask.
   */
  import { studio } from '../../lib/studioState.svelte';

  let now = $state(Date.now());

  const live = $derived(studio.streaming ? (studio.program?.liveMs ?? null) : null);
  const recording = $derived(studio.recording);
  const output = $derived(studio.output);

  // The clock runs only while there is something to time.
  $effect(() => {
    if (!studio.streaming && !recording) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  const elapsed = (since: number) => {
    const s = Math.max(0, Math.floor((now - since) / 1000));
    return `${Math.floor(s / 3600)}:${String(Math.floor(s / 60) % 60).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`;
  };
</script>

{#if studio.streaming}
  <span class="timer live">LIVE{live !== null ? ` ${elapsed(live)}` : ''}{output?.state === 'sending' ? ` · ${(output.kbps / 1000).toFixed(1)} Mbit/s` : output ? ` · ${output.state}` : ''}</span>
{/if}
{#if recording}
  <span class="timer rec">{recording.mode === 'cached' ? 'REPLAY' : 'REC'} {elapsed(recording.startedMs)}</span>
{/if}

<style>
  .timer {
    padding: var(--gap-xs) var(--gap);
    border-radius: var(--r-sm);
    font-size: var(--fs-sm);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .live {
    background: var(--c-love);
    color: var(--c-base);
    font-weight: var(--fw-bold);
  }
  .rec {
    box-shadow: inset 0 0 0 var(--border-w) var(--c-love);
    color: var(--c-love);
  }
</style>
