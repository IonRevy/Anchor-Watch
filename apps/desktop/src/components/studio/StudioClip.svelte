<script lang="ts">
  /**
   * The clip studio on what the Stream Studio records (Clip, beside the live icon in the
   * Studio's panel): the recording, the last two minutes of it to begin with, played back
   * here while the recording goes on. The clip is saved in Videos › Anchor Clips › Studio.
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { StreamDecoder, unbatch } from '../../lib/decoder';
  import type { PlaybackView } from '../../lib/group';
  import { studio } from '../../lib/studioState.svelte';
  import { studioClipClose, studioClipControl, studioClipOpen, studioClipSave, studioClipState, studioSettings } from '../../lib/studioSettings';
  import ClipStudio from '../voice/ClipStudio.svelte';

  let canvas = $state<HTMLCanvasElement>();
  let view = $state<PlaybackView | null>(null);
  let tracks = $state<{ name: string; sending: boolean; available: boolean }[]>([]);
  let ratio = $state(16 / 9);
  let decoder: StreamDecoder | null = null;
  let closed = false;

  const close = () => (app.popup = null);

  onMount(async () => {
    try {
      // The recording's tracks are the Studio's tracks chosen for recordings.
      const config = studio.config ?? (await studioSettings());
      tracks = config.recordTracks.flatMap((on, i) => (on ? [{ name: `Track ${i + 1}`, sending: true, available: true }] : []));
      const canvasSize = config.canvas;
      if (canvasSize.width > 0 && canvasSize.height > 0) ratio = canvasSize.width / canvasSize.height;
      if (closed || !canvas) return;
      const d = (decoder = new StreamDecoder(canvas));
      // What the player cannot show (an HEVC recording) is said once: the clip can still
      // be cut by its times and its sound.
      let told = false;
      let taken = 0;
      const v = await studioClipOpen((message) => {
        for (const m of unbatch(message)) d.push(m);
        if (told || taken++ % 30) return;
        const problem = d.stats().error;
        if (problem) {
          told = true;
          app.fail(problem);
        }
      });
      if (closed) return void studioClipClose();
      if (v.startMs === null || v.endMs === null) throw new Error('Nothing is recorded yet. Try again in a moment.');
      view = v;
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
      close();
    }
  });

  onDestroy(() => {
    closed = true;
    decoder?.close();
    void studioClipClose();
  });
</script>

<!-- The picture's canvas waits here, unseen, until the clip studio takes it. -->
<div class="holder"><canvas bind:this={canvas}></canvas></div>

{#if view && canvas}
  <ClipStudio
    name="Studio"
    {tracks}
    {view}
    look={studioClipState}
    control={studioClipControl}
    save={async (clip) => (await studioClipSave(clip)).fileName}
    target={document.body}
    {canvas}
    {ratio}
    onclose={close}
  />
{/if}

<style>
  .holder {
    display: none;
  }
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
</style>
