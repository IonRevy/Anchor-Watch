<script lang="ts">
  /**
   * A camera, live, before it is shared: its picture as it will go out, with Go live and
   * Cancel. While this is open the camera has a channel that is offered to no one; Go
   * live shares it (the caller's `golive`), Cancel takes the channel away again and the
   * camera's light goes out a few seconds later.
   */
  import { onDestroy, onMount } from 'svelte';
  import { addChannel, removeChannel, sameSource, studioChannels, type CameraInfo, type SourceRef } from '../../lib/studio';
  import Icon from '../Icon.svelte';
  import OwnView from './OwnView.svelte';

  let {
    camera,
    golive,
    onclose,
  }: {
    camera: CameraInfo;
    /** Shares the camera with the call. False: it did not work (and the caller said why). */
    golive: () => Promise<boolean>;
    onclose: () => void;
  } = $props();

  const source = $derived<SourceRef>({ kind: 'camera', id: camera.id, name: camera.name });

  let channel = $state<number | null>(null);
  let error = $state('');
  let busy = $state(false);
  /** The picture's width over its height. */
  let ratio = $state(16 / 9);
  /** The channel made here for looking, to take away again unless the camera went live. */
  let made: number | null = null;
  let kept = false;
  let closed = false;

  onMount(async () => {
    try {
      let view = await studioChannels();
      let found = view.channels.find((c) => sameSource(c.source, source));
      if (!found) {
        view = await addChannel(source, false, false);
        found = view.channels.find((c) => sameSource(c.source, source));
        made = found?.id ?? null;
      }
      if (closed) return discard();
      if (!found) throw new Error('The camera could not be opened.');
      channel = found.id;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  });

  onDestroy(() => {
    closed = true;
    discard();
  });

  function discard() {
    if (made !== null && !kept) void removeChannel(made).catch(() => {});
    made = null;
  }

  async function go() {
    if (busy) return;
    busy = true;
    // Sharing may close whatever opened this before it returns: the channel stays.
    kept = true;
    const ok = await golive().catch(() => false);
    if (ok) return onclose();
    kept = false;
    busy = false;
  }

  function cancel() {
    if (!busy) onclose();
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && cancel()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={cancel}>
  <div class="box" role="dialog" tabindex="-1" aria-label="Camera preview" onclick={(e) => e.stopPropagation()}>
    <header>
      <span class="title">Camera preview</span>
      <span class="name muted">{camera.name}</span>
    </header>
    <div class="picture" style:--ar={ratio}>
      {#if channel !== null && !error}
        <OwnView {channel} {source} onsize={(w, h) => w && h && (ratio = w / h)} onerror={(message) => (error = message)} />
      {:else}
        <p class="note" class:bad={!!error}>{error || 'Starting the camera…'}</p>
      {/if}
    </div>
    <p class="muted hint">Only you see this. Go live to share it with the call.</p>
    <footer>
      <button class="btn" disabled={busy} onclick={cancel}>Cancel</button>
      <button class="btn primary" disabled={busy || channel === null || !!error} onclick={go}><Icon name="camera" size={18} /> {busy ? 'Going live…' : 'Go live'}</button>
    </footer>
  </div>
</div>

<style>
  .veil {
    position: fixed;
    inset: 0;
    z-index: 70;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--scrim);
  }
  /* A panel: the picture and the buttons sit two steps in. */
  .box {
    width: min(640px, 94vw);
    max-height: 92vh;
    display: flex;
    flex-direction: column;
    gap: var(--step);
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  header {
    display: flex;
    align-items: baseline;
    gap: var(--step);
    padding: 0 var(--gap-sm);
  }
  .title {
    flex: none;
    font-size: var(--fs-lg);
  }
  .name {
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  /* The picture's own shape, as wide as the box, never taller than the window leaves. */
  .picture {
    position: relative;
    width: 100%;
    aspect-ratio: var(--ar);
    max-height: 60vh;
    border-radius: var(--r-sm);
    background: #000;
    overflow: hidden;
  }
  .note {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    margin: 0;
    padding: calc(2 * var(--step)) 32px;
    color: var(--c-subtle);
    text-align: center;
  }
  .note.bad {
    color: var(--c-love);
  }
  .hint {
    margin: 0;
    padding: 0 var(--gap-sm);
    font-size: var(--fs-sm);
  }
  footer {
    display: flex;
    justify-content: flex-end;
    gap: var(--btn-gap);
  }
  footer .btn {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
  }
</style>
