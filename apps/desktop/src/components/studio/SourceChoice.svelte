<script lang="ts">
  /**
   * What a video source shows, in its effects window (the Source entry under its
   * effects): the other sources of its kind as pictures. Picking one has the source show
   * that instead; its name, effects and place stay, and the new picture is fitted into
   * the frame the old one had. Over them, for a screen, a window or a game, is the
   * capture method it has (`CaptureMethod`), which is this source's own.
   *
   * A desktop is offered the monitors, a camera the cameras, a server's source the other
   * servers. A window is offered the windows that are not games; a game the games first
   * and, after them, every other window, since not every game is known for one.
   */
  import { onDestroy } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { listWindows } from '../../lib/backend';
  import type { IconName } from '../../lib/icons';
  import { listCameras, listExternal, listStudioMonitors, monitorName, sameSource, sourceThumbnail, type SourceRef } from '../../lib/studio';
  import { captureOf, isCaptured, layerName, layerType } from '../../lib/studioScene';
  import { studio, type Layer } from '../../lib/studioState.svelte';
  import CaptureMethod from '../CaptureMethod.svelte';
  import Icon from '../Icon.svelte';

  let { layer }: { layer: Layer } = $props();

  interface Choice {
    source: SourceRef;
    title: string;
    game: boolean;
  }

  const type = $derived(layerType(layer));
  const ICON: Record<string, IconName> = { desktop: 'monitor', window: 'window', game: 'gamepad', camera: 'camera', other: 'component' };
  let choices = $state<Choice[]>([]);
  let loaded = $state(false);
  let pictures = $state<Record<string, string>>({});
  let gone = false;

  const key = (s: SourceRef) => JSON.stringify(s);
  const taken = (s: SourceRef) => studio.edited.layers.some((l) => l.id !== layer.id && sameSource(l.source, s));

  async function load(kind: typeof type) {
    let found: Choice[] = [];
    if (kind === 'desktop') found = (await listStudioMonitors().catch(() => [])).map((m) => ({ source: { kind: 'display', device: m.name }, title: `${monitorName(m.name)} · ${m.width}×${m.height}`, game: false }));
    else if (kind === 'camera') found = (await listCameras().catch(() => [])).map((c) => ({ source: { kind: 'camera', id: c.id, name: c.name }, title: c.name, game: false }));
    else if (kind === 'other') found = (await listExternal().catch(() => [])).map((x) => ({ source: { kind: 'external', id: x.id, name: x.name }, title: x.name, game: false }));
    else {
      const windows = (await listWindows().catch(() => [])).filter((w) => !w.minimized);
      const list = kind === 'game' ? [...windows.filter((w) => w.game), ...windows.filter((w) => !w.game)] : windows.filter((w) => !w.game);
      found = list.map((w) => ({ source: { kind: 'window', exe: w.exe, title: w.title, app: w.app }, title: w.app && w.title !== w.app ? `${w.app} · ${w.title}` : w.title || w.app, game: w.game }));
    }
    if (gone) return;
    // The one it shows now is always there, first, running or not.
    if (!found.some((c) => sameSource(c.source, layer.source))) found.unshift({ source: layer.source, title: layerName({ source: layer.source }), game: !!layer.game });
    choices = found;
    loaded = true;
    // One picture after another: a camera is opened to take its picture.
    for (const c of found) {
      if (gone) return;
      try {
        const blob = await sourceThumbnail(c.source);
        if (gone) return;
        pictures = { ...pictures, [key(c.source)]: URL.createObjectURL(blob) };
      } catch {
        // No picture: the kind's icon stands in.
      }
    }
  }

  // svelte-ignore state_referenced_locally
  void load(type);

  function pick(c: Choice) {
    if (sameSource(c.source, layer.source)) return;
    if (!studio.setLayerSource(layer.id, c.source, type === 'game')) app.say('This scene shows that already.');
  }

  onDestroy(() => {
    gone = true;
    Object.values(pictures).forEach((u) => URL.revokeObjectURL(u));
  });
</script>

<header><span>Source</span></header>
<div class="body">
  {#if isCaptured(layer)}
    <CaptureMethod value={captureOf(layer)} onchange={(c) => studio.setLayerCapture(layer.id, c)} />
  {/if}
  <p class="muted">What {layerName(layer)} shows. Its name, effects and place stay.</p>
  <div class="tiles" role="listbox" aria-label="Sources {layerName(layer)} can show">
    {#each choices as c (key(c.source))}
      {@const now = sameSource(c.source, layer.source)}
      {@const used = !now && taken(c.source)}
      <button class="tile" class:picked={now} role="option" aria-selected={now} disabled={used} aria-label={c.title} onclick={() => pick(c)}>
        <span class="thumb">
          {#if pictures[key(c.source)]}
            <img src={pictures[key(c.source)]} alt="" draggable="false" />
          {:else}
            <Icon name={c.game ? 'gamepad' : ICON[type === 'game' ? 'window' : type]} size={28} />
          {/if}
        </span>
        <span class="tname">{c.title}{used ? ' · in this scene' : ''}</span>
      </button>
    {:else}
      <p class="muted">{loaded ? 'Nothing else of this kind was found.' : 'Looking…'}</p>
    {/each}
  </div>
</div>

<style>
  header {
    display: flex;
    align-items: center;
    min-height: var(--ctl-h);
    padding: var(--pad-1) var(--pad-1) var(--btn-gap) var(--pad-2);
    color: var(--c-subtle);
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    padding: 0 var(--pad-2) var(--pad-2);
  }
  .body p {
    margin: 0;
  }
  .tiles {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    align-content: start;
    gap: var(--btn-gap);
  }
  .tile {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
    padding: var(--btn-gap);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
  }
  .tile:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .tile:disabled {
    opacity: var(--dim);
  }
  .tile.picked {
    border-color: var(--c-iris);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .thumb {
    aspect-ratio: 16 / 9;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--r-xs);
    background: var(--c-base);
    color: var(--c-muted);
    overflow: hidden;
  }
  .thumb img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .tname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
