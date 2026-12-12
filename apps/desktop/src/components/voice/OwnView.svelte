<script lang="ts">
  /**
   * One of this PC's own channels, live, as it goes out: looked at while this is shown
   * (the channel's picture runs for it, watched by others or not) and drawn to fill its
   * box. Only the picture: no sound, no controls. Nothing here is sent to anyone.
   */
  import { onDestroy, onMount } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import { StreamDecoder } from '../../lib/decoder';
  import { lookChannel, paintMockPreview, stopLook, type SourceRef } from '../../lib/studio';

  let {
    channel,
    source,
    fit = 'contain',
    onsize,
    onerror,
  }: {
    channel: number;
    /** What the channel shows (the browser preview paints a stand-in of it). */
    source: SourceRef;
    /** `cover` crops the picture to fill the box; `contain` shows all of it. */
    fit?: 'contain' | 'cover';
    /** The picture's size, once it runs. */
    onsize?: (width: number, height: number) => void;
    /** It could not start, and why. */
    onerror?: (message: string) => void;
  } = $props();

  /** A camera busy with its thumbnail a moment ago is free shortly after. */
  const RETRY_MS = 1500;

  let canvas: HTMLCanvasElement | undefined = $state();
  let note = $state('Starting…');
  let picture = $state(false);
  let decoder: StreamDecoder | null = null;
  let look: number | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;
  let closed = false;

  onMount(async () => {
    if (!canvas) return;
    const d = new StreamDecoder(canvas);
    decoder = d;
    for (let attempt = 0; attempt < 2 && !closed; attempt++) {
      try {
        const info = await lookChannel(channel, (m) => d.push(m));
        if (closed) return void stopLook(info.look);
        look = info.look;
        onsize?.(info.width, info.height);
        await paintMockPreview(canvas, source);
        timer = setInterval(() => {
          picture = d.stats().decoded > 0 || !isTauri();
          if (picture) note = '';
        }, 200);
        return;
      } catch (e) {
        note = e instanceof Error ? e.message : String(e);
        if (attempt === 0) await new Promise((r) => setTimeout(r, RETRY_MS));
      }
    }
    if (!closed) onerror?.(note);
  });

  onDestroy(() => {
    closed = true;
    if (timer) clearInterval(timer);
    if (look !== null) void stopLook(look).catch(() => {});
    decoder?.close();
  });
</script>

<div class="own">
  <canvas bind:this={canvas} class:shown={picture} style:object-fit={fit}></canvas>
  {#if note}<p class="note">{note}</p>{/if}
</div>

<style>
  .own {
    position: absolute;
    inset: 0;
    background: #000;
  }
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    visibility: hidden;
  }
  canvas.shown {
    visibility: visible;
  }
  .note {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    margin: 0;
    padding: var(--gap) var(--step);
    color: var(--c-subtle);
    font-size: var(--fs-sm);
    text-align: center;
    pointer-events: none;
  }
</style>
