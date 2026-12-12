<script lang="ts">
  /**
   * The Studio, in place of the chat: the preview (what streams and records) and, under
   * it, three panels that rise as the Studio opens and sink as it closes.
   *
   * - The preview is also the canvas: the scene's sources are moved, sized and turned on
   *   it (CanvasEditor). With "preview scene before transition" on, a scene clicked in
   *   Scenes comes in beside the program's picture (which makes room), with an arrow
   *   between them and Switch under them; Sources and the canvas then work on that
   *   scene. Switch sends the program's picture off to the left while the next one takes
   *   its place, and the bar in Scenes flashes until it is there. Clicking the picked
   *   scene again, or the one on the program, lets it go the way it came.
   * - Along the preview's top: its own options at the left (hidden, size, frame rate), the
   *   scene's name in the middle (with the next one's after an arrow while two show), and
   *   an arrow at the right that puts the preview away: the panel closes upward into a bar
   *   named Preview, and a panel takes its room. That panel, and the Studio's one at the
   *   window's left, are where the Studio's widgets are arranged (StudioWidgets).
   * - The bar between the preview and the panels is dragged to give either more room.
   * - Scenes: their names. The one on the program has a bar at the panel's left edge.
   *   Click one to put it on the program, double-click to rename it.
   * - Sources: the scene's video sources, layered with the first on top, then, under a
   *   divider, the Studio's audio sources. + adds either kind. The eye switches a video
   *   source off without removing it; a row's effect button opens its effects. A source
   *   is renamed by double-clicking its name. Its right-click menu shapes it on the
   *   canvas and locks it: a locked source is not moved, sized or removed, and has a
   *   lock in place of its effect and remove buttons (click it to unlock).
   * - Audio: each audio source's bar is its loudness and its volume in one, with the
   *   speaker (heard or muted) to its left. A source hidden in Settings › Studio › Audio
   *   has no bar here.
   *
   * Scenes and sources are put in order by dragging a row's grip onto another row.
   * Record and Go Live are in the Studio's panel under the live chat (StudioLauncher).
   */
  import { onDestroy, onMount } from 'svelte';
  import { cubicOut } from 'svelte/easing';
  import { slide } from 'svelte/transition';
  import { contextMenu } from '../../lib/menu.svelte';
  import type { MenuItem } from '../Menu.svelte';
  import { grip } from '../../lib/reorder';
  import type { StudioAudioSource } from '../../lib/studioAudio';
  import type { IconName } from '../../lib/icons';
  import { layerName, layerType, nextSceneSnapshot } from '../../lib/studioScene';
  import { MAX_NAME, studio, type Layer, type Scene } from '../../lib/studioState.svelte';
  import { closeView } from '../../lib/webWidgets.svelte';
  import Icon from '../Icon.svelte';
  import AddSource from './AddSource.svelte';
  import CanvasEditor from './CanvasEditor.svelte';
  import EffectsWindow from './EffectsWindow.svelte';
  import Fader from './Fader.svelte';
  import StudioWidgets from './StudioWidgets.svelte';

  /** How long the panels take to rise; the window's other parts move with them (App). */
  const RISE = { duration: 260, easing: cubicOut };

  /** How long a switch takes; the styles' `--switch-ms` is the same. */
  const SWITCH_MS = 380;
  const DECK_KEY = 'aw.studio.deck';
  const FOLDED_KEY = 'aw.studio.previewFolded';

  let canvas: HTMLCanvasElement | undefined = $state();
  /** The program's picture as it was when a switch began, shown while it leaves. */
  let frozen: HTMLCanvasElement | undefined = $state();
  let root: HTMLElement | undefined = $state();
  let adding = $state(false);
  /** The preview is put away: a bar along the top, with the widgets' panel under it. */
  let folded = $state(localStorage.getItem(FOLDED_KEY) === '1');

  function fold() {
    folded = !folded;
    studio.selected = null;
    // Put away, the preview is not made at all; brought back, it is again.
    void studio.setPreview({ hidden: folded });
    try {
      localStorage.setItem(FOLDED_KEY, folded ? '1' : '0');
    } catch {
      // Not kept between runs.
    }
  }

  // ---- The next scene beside the program

  /** A switch is under way: the scene that was on the program, whose bar flashes. */
  let leavingFrom = $state<number | null>(null);
  /** The scene on the right while a switch is under way (it is on the program already). */
  let arriving = $state<number | null>(null);
  /** The switch is over: one picture again, without the way back being animated. */
  let still = $state(false);
  let nextPicture = $state<string | null>(null);

  const leaving = $derived(leavingFrom !== null);
  const two = $derived(studio.next !== null && !leaving);
  /** The scene on the right: the next one, or the one arriving. */
  const side = $derived(studio.saved.scenes.find((s) => s.id === (studio.next ?? arriving)) ?? null);
  /** The scene whose name is on the left picture, and whose row has the bar. */
  const shownLive = $derived(studio.saved.scenes.find((s) => s.id === leavingFrom) ?? studio.active);
  const ratio = $derived(studio.canvas.width / studio.canvas.height);

  // The right picture: taken again as soon as the last one came, while a scene is there.
  $effect(() => {
    const id = side?.id;
    if (id === undefined) return;
    let over = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const look = async () => {
      try {
        const blob = await nextSceneSnapshot();
        if (over) return;
        if (nextPicture) URL.revokeObjectURL(nextPicture);
        nextPicture = URL.createObjectURL(blob);
      } catch {
        // No picture yet: tried again.
      }
      if (!over) timer = setTimeout(look, 150);
    };
    void look();
    return () => {
      over = true;
      clearTimeout(timer);
    };
  });

  function switchScene() {
    if (studio.next === null || leaving) return;
    // What the program shows now stays on the left picture while it leaves.
    if (frozen && canvas && canvas.width) {
      frozen.width = canvas.width;
      frozen.height = canvas.height;
      frozen.getContext('2d')?.drawImage(canvas, 0, 0);
    }
    arriving = studio.next;
    leavingFrom = studio.saved.active;
    studio.switchToNext();
    setTimeout(() => {
      still = true;
      leavingFrom = null;
      arriving = null;
      // A moment on, the styles have settled and changes animate again.
      setTimeout(() => (still = false), 60);
    }, SWITCH_MS);
  }

  // ---- The bar between the preview and the panels

  let deck = $state(Number(localStorage.getItem(DECK_KEY)) || 250);

  function dragDeck(e: PointerEvent) {
    if (e.button !== 0) return;
    e.preventDefault();
    const start = e.clientY;
    const from = deck;
    // The preview keeps at least this much.
    const most = Math.max(140, (root?.clientHeight ?? 600) - 150);
    const move = (ev: PointerEvent) => (deck = Math.min(most, Math.max(140, from - (ev.clientY - start))));
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      try {
        localStorage.setItem(DECK_KEY, String(Math.round(deck)));
      } catch {
        // Not kept between runs.
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }

  let effects = $state<{ kind: 'video'; layer: number } | { kind: 'audio'; source: number } | null>(null);
  let renaming = $state<number | null>(null);
  let renameText = $state('');

  const meter = (db: number | undefined) => (db === undefined ? 0 : Math.max(0, Math.min(1, (db + 60) / 60)));
  const TYPE_ICON: Record<ReturnType<typeof layerType>, IconName> = { desktop: 'monitor', window: 'window', game: 'gamepad', camera: 'camera', other: 'component' };
  /** A plugin's element keeps its own mark; everything else has its kind's. */
  const sourceIcon = (l: Layer): IconName => (l.source.kind === 'helper' ? 'sticker' : TYPE_ICON[layerType(l)]);

  /** The source being renamed: a video one (a layer) or an audio one. */
  let naming = $state<{ kind: 'layer' | 'audio'; id: number } | null>(null);
  let namingText = $state('');
  function endNaming(keep: boolean) {
    const n = naming;
    naming = null;
    if (!keep || !n) return;
    if (n.kind === 'layer') studio.renameLayer(n.id, namingText);
    else if (namingText.trim()) void studio.changeAudio(n.id, { name: namingText.trim().slice(0, MAX_NAME) });
  }
  const audioIcon = (s: StudioAudioSource) => (s.kind === 'input' ? 'mic' : s.kind === 'desktop' ? 'monitor' : 'music');

  /** What a video source's row says about its source, when it is not simply showing. */
  function trouble(l: Layer): string {
    const s = studio.status[l.id];
    if (s?.state === 'failed') return s.error ? `Could not be opened: ${s.error}. It is tried again every few seconds.` : 'Could not be opened. It is tried again every few seconds.';
    if (s?.state === 'lost') return 'It went away (a closed window, an unplugged camera). Its last picture stays until it is back.';
    return '';
  }

  function startRename(s: Scene) {
    renaming = s.id;
    renameText = s.name;
  }

  function endRename(keep: boolean) {
    if (keep && renaming !== null) studio.renameScene(renaming, renameText);
    renaming = null;
  }

  function sceneMenu(e: MouseEvent, s: Scene) {
    contextMenu.open(e, [
      { label: 'Rename', action: () => startRename(s) },
      ...(studio.saved.scenes.length > 1 ? [{ label: `Delete ${s.name}`, danger: true, action: () => studio.removeScene(s.id) }] : []),
    ]);
  }

  function layerMenu(e: MouseEvent, l: Layer) {
    // Locked, it stays as it is: the one thing to do is to unlock it.
    if (l.locked) return contextMenu.open(e, [{ label: 'Unlock', icon: 'unlock', action: () => studio.lockLayer(l.id, false) }]);
    const place = studio.placeOf(l);
    const placed: MenuItem[] = place
      ? [
          { label: 'Reset aspect ratio', action: () => studio.resetAspect(l.id) },
          { label: 'Fit to canvas', action: () => studio.place(l.id, null) },
          { label: 'Stretch to fit canvas', action: () => studio.place(l.id, { ...place, x: 0.5, y: 0.5, w: 1, h: 1, rotation: 0 }) },
          { label: 'Mirror horizontally', icon: 'flip-horizontal', checked: place.flipH, action: () => studio.place(l.id, { ...place, flipH: !place.flipH }) },
          { label: 'Mirror vertically', icon: 'flip-vertical', checked: place.flipV, action: () => studio.place(l.id, { ...place, flipV: !place.flipV }) },
        ]
      : [];
    contextMenu.open(e, [...placed, { label: 'Lock', icon: 'lock', action: () => studio.lockLayer(l.id, true) }]);
  }

  function audioMenu(e: MouseEvent, s: StudioAudioSource) {
    contextMenu.open(e, [
      { label: s.muted ? 'Unmute' : 'Mute', action: () => studio.changeAudio(s.id, { muted: !s.muted }) },
      { label: 'Effects…', action: () => (effects = { kind: 'audio', source: s.id }) },
      { label: 'Show in the Audio panel', checked: !s.hidden, action: () => studio.changeAudio(s.id, { hidden: !s.hidden }) },
      { label: `Remove ${s.name}`, danger: true, action: () => void studio.removeAudio(s.id) },
    ]);
  }

  onMount(() => {
    if (canvas) void studio.open(canvas);
  });
  onDestroy(() => {
    studio.close();
    // The web widgets' pages are the Studio's: they close with it.
    void closeView();
    if (nextPicture) URL.revokeObjectURL(nextPicture);
  });
</script>

<div class="studio" bind:this={root}>
  <div class="top">
  <!-- Behind the preview, always there and never moving: the second panel for the Studio's
       widgets. The preview closes upward off it and comes back down over it. -->
  <div class="spare" inert={!folded}>
    <section><StudioWidgets panel="middle" /></section>
  </div>
  <div class="program" class:two class:leaving class:still class:folded>
    <div class="views" inert={folded}>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="view live" onpointerdown={() => (studio.selected = null)}>
        <div class="fit" style:--ratio={ratio}>
          <div class="screen">
            <canvas bind:this={canvas} class:shown={studio.picture && !studio.preview.hidden}></canvas>
            <canvas bind:this={frozen} class="frozen" class:shown={leaving}></canvas>
            {#if studio.preview.hidden && !studio.note}<p class="note">The preview is hidden. What is streamed and recorded is not changed by that.</p>{:else if studio.note || !studio.picture}<p class="note">{studio.note || 'Waiting for the picture…'}</p>{/if}
          </div>
          {#if !two && !leaving}<CanvasEditor layers={studio.active.layers} onmenu={layerMenu} />{/if}
        </div>
      </div>
      <div class="mid"><Icon name="chevron-right" size={28} /></div>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="view next" inert={!two && !leaving} onpointerdown={() => (studio.selected = null)}>
        <div class="fit" style:--ratio={ratio}>
          <div class="screen">
            {#if nextPicture}<img src={nextPicture} alt="" draggable="false" />{/if}
          </div>
          {#if side && (two || leaving)}<CanvasEditor layers={side.layers} onmenu={layerMenu} />{/if}
        </div>
      </div>
    </div>
    <div class="head">
    <!-- The preview's own options: it is a smaller, slower picture than the program,
         made apart from it, so the Studio open and idle costs little. -->
    <div class="pv" role="group" aria-label="Preview" inert={folded}>
      <button class:on={studio.preview.hidden} aria-pressed={studio.preview.hidden} aria-label={studio.preview.hidden ? 'Show the preview' : 'Hide the preview'} onclick={() => studio.setPreview({ hidden: !studio.preview.hidden })}><Icon name={studio.preview.hidden ? 'eye-off' : 'eye'} size={14} /></button>
      <span class="gap"></span>
      {#each [[1, 'Full'], [2, '1/2'], [4, '1/4']] as const as [divide, label] (divide)}
        <button class:on={studio.preview.divide === divide} disabled={studio.preview.hidden} aria-pressed={studio.preview.divide === divide} aria-label="Preview size: {label === 'Full' ? 'the full canvas' : `${label} of the canvas`}" onclick={() => studio.setPreview({ divide })}>{label}</button>
      {/each}
      <span class="gap"></span>
      {#each [60, 30, 15] as const as fps (fps)}
        <button class:on={studio.preview.fps === fps} disabled={studio.preview.hidden} aria-pressed={studio.preview.fps === fps} aria-label="Preview at {fps} pictures a second" onclick={() => studio.setPreview({ fps })}>{fps}</button>
      {/each}
    </div>
    <!-- The names belong to the panel, not to the pictures: when the scenes switch, the
         pictures slide and the name is simply the new one. -->
    <div class="names">
      {#if folded}
        <span class="sname">Preview</span>
      {:else}
        <span class="sname">{studio.active.name}</span>
        {#if two && side}<Icon name="chevron-right" size={14} /><span class="sname">{side.name}</span>{/if}
      {/if}
    </div>
    <button class="fold" aria-expanded={!folded} aria-label={folded ? 'Show the preview panel' : 'Hide the preview panel'} onclick={fold}><Icon name={folded ? 'chevron-down' : 'chevron-up'} size={18} /></button>
    </div>
    <button class="btn primary switch" tabindex={two && !folded ? 0 : -1} onclick={switchScene}>Switch</button>
  </div>

  </div>

  <div class="deck" style:height="{deck}px" transition:slide|global={RISE}>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="split" onpointerdown={dragDeck}></div>
    <section class="scenes">
      <header><span>Scenes</span><button class="icon" aria-label="Add a scene" onclick={() => studio.addScene()}><Icon name="circle-plus" size={18} /></button></header>
      <div class="list" role="listbox" aria-label="Scenes">
        {#each studio.saved.scenes as s (s.id)}
          {@const active = s.id === shownLive.id}
          <div class="scene" class:active class:flash={active && leaving} class:picked={s.id === studio.next} data-reorder="scene" data-id={s.id}>
            <span class="grip" use:grip={{ list: 'scene', id: s.id, onmove: (onto) => studio.moveScene(s.id, onto) }}><Icon name="grip-vertical" size={16} /></span>
            {#if renaming === s.id}
              <!-- svelte-ignore a11y_autofocus -->
              <input class="field" bind:value={renameText} autofocus maxlength={MAX_NAME} aria-label="Scene name" onblur={() => endRename(true)} onkeydown={(e) => (e.key === 'Enter' ? endRename(true) : e.key === 'Escape' && (e.stopPropagation(), endRename(false)))} />
            {:else}
              <button class="name" role="option" aria-selected={active} aria-label="Double-click to rename" onclick={() => studio.pick(s.id)} ondblclick={() => startRename(s)} oncontextmenu={(e) => sceneMenu(e, s)}>{s.name}</button>
            {/if}
          </div>
        {/each}
      </div>
    </section>

    <section class="sources">
      <header><span>Sources{studio.next !== null ? ` · ${studio.edited.name}` : ''}</span><button class="icon" aria-label="Add a source" onclick={() => (adding = true)}><Icon name="circle-plus" size={18} /></button></header>
      <div class="list">
        {#each studio.edited.layers as l (l.id)}
          {@const wrong = trouble(l)}
          {@const lname = layerName(l)}
          <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
          <div class="src" class:off={!l.on} class:picked={studio.selected === l.id} class:wrong={!!wrong} data-reorder="layer" data-id={l.id} onclick={() => (studio.selected = l.id)} oncontextmenu={(e) => layerMenu(e, l)}>
            <span class="grip" use:grip={{ list: 'layer', id: l.id, onmove: (onto) => studio.moveLayer(l.id, { onto }) }}><Icon name="grip-vertical" size={16} /></span>
            <button class="icon" aria-label={l.on ? `Switch ${lname} off` : `Switch ${lname} on`} onclick={(e) => (e.stopPropagation(), studio.toggleLayer(l.id))}><Icon name={l.on ? 'eye' : 'eye-off'} size={16} /></button>
            <Icon name={sourceIcon(l)} size={16} />
            {#if naming?.kind === 'layer' && naming.id === l.id}
              <!-- svelte-ignore a11y_autofocus -->
              <input class="field rename" bind:value={namingText} autofocus maxlength={MAX_NAME} aria-label="Source name" onclick={(e) => e.stopPropagation()} onblur={() => endNaming(true)} onkeydown={(e) => (e.key === 'Enter' ? endNaming(true) : e.key === 'Escape' && (e.stopPropagation(), endNaming(false)))} />
            {:else}
              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <span class="grow" ondblclick={() => ((naming = { kind: 'layer', id: l.id }), (namingText = lname))}>{lname}</span>
            {/if}
            {#if l.locked}
              <span class="acts locked">
                <button class="icon" aria-label="{lname} is locked: unlock it" onclick={(e) => (e.stopPropagation(), studio.lockLayer(l.id, false))}><Icon name="lock" size={14} /></button>
              </span>
            {:else if !naming}
              <span class="acts">
                <button class="icon" aria-label="Effects of {lname}" onclick={(e) => (e.stopPropagation(), (effects = { kind: 'video', layer: l.id }))}><Icon name="effect" size={14} /></button>
                <button class="icon" aria-label="Remove {lname}" onclick={(e) => (e.stopPropagation(), studio.removeLayer(l.id))}><Icon name="trash" size={14} /></button>
              </span>
            {/if}
          </div>
        {:else}
          <p class="hint">No video source in this scene.</p>
        {/each}
        <hr />
        {#each studio.editedSounds as s (s.id)}
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="src" class:off={s.muted} class:wrong={!!s.note} data-reorder="audio" data-id={s.id} oncontextmenu={(e) => audioMenu(e, s)}>
            <span class="grip" use:grip={{ list: 'audio', id: s.id, onmove: (onto) => void studio.moveAudio(s.id, onto) }}><Icon name="grip-vertical" size={16} /></span>
            <Icon name={audioIcon(s)} size={16} />
            {#if naming?.kind === 'audio' && naming.id === s.id}
              <!-- svelte-ignore a11y_autofocus -->
              <input class="field rename" bind:value={namingText} autofocus maxlength={MAX_NAME} aria-label="Source name" onblur={() => endNaming(true)} onkeydown={(e) => (e.key === 'Enter' ? endNaming(true) : e.key === 'Escape' && (e.stopPropagation(), endNaming(false)))} />
            {:else}
              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <span class="grow" ondblclick={() => ((naming = { kind: 'audio', id: s.id }), (namingText = s.name))}>{s.name}</span>
            {/if}
            <span class="acts" class:away={!!naming}>
              <button class="icon" aria-label="Effects of {s.name}" onclick={() => (effects = { kind: 'audio', source: s.id })}><Icon name="effect" size={14} /></button>
              <button class="icon" aria-label="Remove {s.name}" onclick={() => studio.removeAudio(s.id)}><Icon name="trash" size={14} /></button>
            </span>
          </div>
        {:else}
          <p class="hint">No audio source.</p>
        {/each}
      </div>
    </section>

    <section class="mixer">
      <header><span>Audio</span></header>
      <div class="list">
        {#each studio.liveSounds.filter((s) => !s.hidden) as s (s.id)}
          <div class="strip" class:out={s.muted}>
            <span class="tname">{s.name}</span>
            <button class="icon" class:off={s.muted} aria-label={s.muted ? `Unmute ${s.name}` : `Mute ${s.name}`} onclick={() => studio.changeAudio(s.id, { muted: !s.muted })}><Icon name={s.muted ? 'muted' : 'volume-max'} size={18} /></button>
            <Fader level={s.muted ? 0 : meter(studio.levels[s.id])} sides={s.mono ? null : s.muted ? [0, 0] : [meter(studio.sides[s.id]?.[0]), meter(studio.sides[s.id]?.[1])]} value={Math.round(s.gain * 100)} label="{s.name} volume" onchange={(v) => studio.changeAudio(s.id, { gain: v / 100 })} />
          </div>
        {:else}
          <p class="hint">{studio.liveSounds.length ? 'Every audio source is hidden here (Settings › Studio › Audio).' : 'No audio source yet. Add one with + in Sources.'}</p>
        {/each}
      </div>
    </section>
  </div>
</div>

{#if adding}<AddSource onclose={() => (adding = false)} />{/if}
{#if effects}<EffectsWindow target={effects} onclose={() => (effects = null)} />{/if}

<style>
  .studio {
    height: 100%;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  /* The preview: a panel like the others, with the canvas black in it. With a next
     scene picked it holds two pictures: the program's, the arrow, the next scene's. */
  .program {
    --switch-ms: 380ms;
    --fold-ms: 260ms;
    --ease: cubic-bezier(0.33, 1, 0.68, 1);
    /* What is between the picture and everything round it, and between the top row and
       the panel's edges. */
    --space: 18px;
    /* The top row: the preview's options, the scene's name, the arrow. */
    --row: 26px;
    /* The panel put away: the top row with half the space over and under it. */
    --bar: calc(var(--row) + var(--space));
    position: absolute;
    inset: 0 0 auto;
    height: 100%;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
    transition: height var(--fold-ms) var(--ease);
  }
  /* Put away: it closes upward into its top row, off the widgets' panel behind it. */
  .program.folded {
    height: calc(var(--bar) + 2 * var(--border-w));
  }
  /* The preview and, behind it, the widgets' panel: that one fills what is under the
     preview's bar and stands still, seen once the preview has closed off it. */
  .top {
    position: relative;
    flex: 1;
    min-height: 120px;
  }
  .spare {
    position: absolute;
    /* The preview's bar (26px row, 18px round it, its border) and the gap under it. */
    inset: calc(26px + 18px + 2 * var(--border-w) + var(--gap)) 0 0;
  }
  .spare section {
    height: 100%;
  }
  .views {
    position: absolute;
    inset: 0;
    display: grid;
    grid-template-columns: 1fr 0px 0fr;
    padding-bottom: 0;
    transition:
      grid-template-columns var(--switch-ms) var(--ease),
      padding-bottom var(--switch-ms) var(--ease),
      opacity var(--fold-ms) ease;
  }
  .folded .views {
    opacity: 0;
  }
  /* Two pictures: the program's makes room, and the Switch button has room under them. */
  .two .views {
    grid-template-columns: 1fr 44px 1fr;
    padding-bottom: 50px;
  }
  /* Switching: the program's picture leaves to the left and the next one takes its place. */
  .leaving .views {
    grid-template-columns: 0fr 0px 1fr;
  }
  /* Back to one picture at once, when the switch is over. */
  .still .views,
  .still .view > .fit,
  .still .mid,
  .still .switch {
    transition: none;
  }
  /* No padding of its own: a column that closes to nothing must take no room at all,
     or the picture beside it is pushed off the middle. */
  .view {
    position: relative;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  /* The room the canvas has: the same space from the top row and from the panel's other
     edges (a source's handles reach into it). It is as large as fits, in the middle. */
  .fit {
    position: absolute;
    inset: calc(var(--row) + 2 * var(--space)) var(--space) var(--space);
    container-type: size;
    display: flex;
    align-items: center;
    justify-content: center;
    transition:
      transform var(--switch-ms) var(--ease),
      opacity var(--switch-ms) ease;
  }
  .next > .fit {
    transform: translateX(60%);
    opacity: 0;
  }
  .two .next > .fit,
  .leaving .next > .fit {
    transform: none;
    opacity: 1;
  }
  .leaving .live > .fit {
    transform: translateX(-60%);
    opacity: 0;
  }
  .screen {
    position: relative;
    flex: none;
    width: min(100cqw, 100cqh * var(--ratio));
    aspect-ratio: var(--ratio);
    /* Rounded as a button is. */
    border-radius: var(--r-sm);
    background: #000;
    overflow: hidden;
  }
  .screen canvas,
  .screen img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .screen canvas {
    opacity: 0;
  }
  .screen canvas.shown {
    opacity: 1;
  }
  .mid {
    display: flex;
    align-items: center;
    justify-content: center;
    min-width: 0;
    overflow: hidden;
    color: var(--c-subtle);
    opacity: 0;
    transition: opacity var(--switch-ms) ease;
  }
  .two .mid {
    opacity: 1;
  }
  /* Under the two pictures, in the middle: it comes up as the next scene comes in. */
  .switch {
    position: absolute;
    left: 50%;
    bottom: 10px;
    min-width: 110px;
    transform: translate(-50%, 250%);
    transition: transform var(--switch-ms) var(--ease);
  }
  .two .switch {
    transform: translate(-50%, 0);
  }
  .note {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    margin: 0;
    padding: calc(2 * var(--step));
    text-align: center;
    color: var(--c-subtle);
    pointer-events: none;
  }
  /* The top row: the options at the left, the name in the middle of the panel, the
     arrow at the right. Put away, it is all there is, in the middle of the bar. */
  .head {
    position: absolute;
    top: var(--space);
    left: var(--space);
    right: var(--space);
    height: var(--row);
    display: grid;
    grid-template-columns: 1fr minmax(0, auto) 1fr;
    /* A side never narrower than what is in it: in a narrow panel the name gives way, not the options. */
    align-items: center;
    gap: var(--step);
    pointer-events: none;
    transition: top var(--fold-ms) var(--ease);
  }
  .head > * {
    pointer-events: auto;
  }
  .folded .head {
    top: calc(var(--space) / 2);
  }
  .names {
    grid-column: 2;
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    min-width: 0;
    color: var(--c-subtle);
    pointer-events: none;
  }
  .sname {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--c-text);
  }
  .folded .sname {
    color: var(--c-subtle);
  }
  /* Puts the preview away, or brings it back. */
  .fold {
    grid-column: 3;
    justify-self: end;
    display: flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: var(--row);
    padding: 0;
    border: 0;
    border-radius: var(--r-sm);
    background: var(--c-overlay);
    color: var(--c-subtle);
  }
  .fold:hover {
    color: var(--c-text);
  }
  /* The preview's options, at the panel's top left. */
  .pv {
    grid-column: 1;
    justify-self: start;
    display: flex;
    align-items: center;
    gap: var(--gap-xs);
    padding: var(--gap-xs);
    border-radius: var(--r-sm);
    background: var(--c-overlay);
    font-size: var(--fs-sm);
    transition:
      opacity var(--fold-ms) ease,
      visibility 0s;
  }
  .folded .pv {
    opacity: 0;
    visibility: hidden;
    transition:
      opacity var(--fold-ms) ease,
      visibility 0s var(--fold-ms);
  }
  .pv button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 26px;
    height: 22px;
    padding: 0 var(--btn-gap);
    border: 0;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    font: inherit;
    cursor: pointer;
  }
  .pv button:hover:not(:disabled) {
    color: var(--c-text);
  }
  .pv button.on {
    background: var(--c-hl-med);
    color: var(--c-text);
  }
  .pv button:disabled {
    opacity: var(--dim);
    cursor: default;
  }
  /* A line between the eye, the sizes and the rates. */
  .pv .gap {
    align-self: stretch;
    width: var(--border-w);
    margin: var(--gap-sm) var(--btn-gap);
    background: var(--border);
  }
  @media (prefers-reduced-motion: reduce) {
    .program,
    .head,
    .pv,
    .views,
    .fit,
    .mid,
    .switch {
      transition: none;
    }
  }
  /* The gap over the panels is theirs (a margin), so it rises and sinks with them. */
  .deck {
    position: relative;
    flex: none;
    margin-top: var(--gap);
    display: grid;
    grid-template-columns: 1fr 1.3fr 1.3fr;
    gap: var(--gap);
  }
  /* The gap over the panels: dragged up or down, with nothing drawn in it. */
  .split {
    position: absolute;
    left: 0;
    right: 0;
    top: calc(-1 * var(--gap));
    height: var(--gap);
    cursor: row-resize;
    touch-action: none;
  }
  section {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--btn-gap);
    min-height: 34px;
    /* A button at its end is as far from the panel's side as from its top. */
    padding: var(--pad-1) var(--pad-1) var(--gap-sm) var(--pad-2);
    color: var(--c-subtle);
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--gap-xs);
    padding: 0 var(--pad-1) var(--pad-1);
  }
  .icon {
    display: flex;
    align-items: center;
    padding: var(--gap-xs);
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .icon:hover {
    color: var(--c-text);
  }
  .icon.off {
    color: var(--c-love);
  }
  /* What a row is dragged by, to put it somewhere else in its list. */
  .grip {
    display: flex;
    flex: none;
    padding: var(--btn-gap) 0;
    color: var(--c-muted);
    cursor: grab;
    touch-action: none;
  }
  .grip:hover {
    color: var(--c-text);
  }
  :is(.scene, .src):global([data-dragging]) {
    outline: var(--border-w) dashed var(--c-text);
    border-radius: var(--r-sm);
    opacity: var(--dim);
  }
  /* A scene: a grip and its name as a button. The one on the program has a bar outside
     them, against the panel's left edge. */
  .scene {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--gap-xs);
    flex: none;
  }
  .scene.active::before {
    content: '';
    position: absolute;
    left: calc(-1 * var(--pad-1));
    top: 6px;
    bottom: 6px;
    width: 4px;
    border-radius: 0 2px 2px 0;
    background: var(--c-love);
  }
  .name {
    flex: 1;
    min-width: 0;
    min-height: var(--ctl-h);
    padding: 0 var(--pad-1);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .active .name {
    border-color: var(--border);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  /* The scene picked to go on next. */
  .picked .name {
    border-color: var(--c-iris);
    color: var(--c-text);
  }
  /* A switch is under way: the bar flashes until the next scene is on. */
  .scene.flash::before {
    animation: flash 0.19s steps(2, jump-none) infinite;
  }
  @keyframes flash {
    to {
      opacity: 0;
    }
  }
  .src {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    min-height: 32px;
    flex: none;
    padding: 0 var(--gap-sm) 0 0;
    border-radius: var(--r-sm);
    color: var(--c-text);
  }
  .src:hover,
  .src.picked {
    background: var(--c-overlay);
  }
  .src.picked {
    box-shadow: inset 0 0 0 var(--border-w) var(--c-iris);
  }
  .src.off .grow,
  .src.off > :global(.icon) {
    opacity: var(--dim);
  }
  .src.wrong .grow {
    color: var(--c-love);
  }
  /* Effects and the bin: over the end of the row while it is pointed at, so they take
     no room from the name the rest of the time. */
  .acts {
    position: absolute;
    right: 4px;
    top: 0;
    bottom: 0;
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    padding-left: var(--step);
    background: linear-gradient(to right, transparent, var(--c-overlay) 10px);
    visibility: hidden;
  }
  .src:hover .acts,
  .acts:focus-within {
    visibility: visible;
  }
  /* A locked source's lock is always there: it is how one is told from the others. */
  .acts.locked {
    visibility: visible;
    background: none;
  }
  .acts.away {
    display: none;
  }
  /* A source's name while it is typed: the row keeps its height. */
  .rename {
    flex: 1;
    min-width: 0;
    height: 26px;
    min-height: 0;
    padding: 0 var(--btn-gap);
  }
  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Between the video sources and the audio ones: as wide as the rows. */
  .list hr {
    height: 2px;
    margin: var(--gap-sm) 0;
  }
  .hint {
    margin: var(--btn-gap) var(--gap-sm);
    color: var(--c-muted);
  }
  .strip {
    display: grid;
    grid-template-columns: 26px minmax(0, 1fr);
    grid-template-areas: '. name' 'btn bar';
    align-items: center;
    column-gap: var(--btn-gap);
    flex: none;
    padding: var(--gap-xs) var(--gap-sm) var(--gap-sm);
  }
  .tname {
    grid-area: name;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--c-subtle);
  }
  .strip .icon {
    grid-area: btn;
    justify-content: center;
  }
  .strip :global(.fader) {
    grid-area: bar;
  }
  .strip.out .tname {
    color: var(--c-muted);
  }
</style>
