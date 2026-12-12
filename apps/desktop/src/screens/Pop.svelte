<script lang="ts">
  /**
   * POP (pop out player): one watched channel in a small window kept on top of other
   * apps. The window is the picture and nothing else: no frame; it is dragged by the
   * picture, resized by its edges and corners, and keeps the picture's shape while it is. It takes the channel's frames
   * over from the main window (retarget_channel) and plays its picture and sound;
   * closing it (the X) gives the channel back to its tile in the main window.
   *
   * The buttons show while the pointer is on the window: X top right, clip bottom left
   * (it opens the clip studio in the main window, where the channel goes back to),
   * mute bottom right. A taller window has the volume slider over the mute button; a
   * taller one still has full screen in that corner and the volume at the right edge.
   */
  import { onDestroy, onMount } from 'svelte';
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import Icon from '../components/Icon.svelte';
  import ResizeEdges from '../components/ResizeEdges.svelte';
  import VolumeSlider from '../components/VolumeSlider.svelte';
  import { StreamAudio } from '../lib/audio';
  import { volumeIcon } from '../lib/icons';
  import { keepAwake } from '../lib/awake';
  import { StreamDecoder, unbatch, type DecoderStats } from '../lib/decoder';
  import { channelThumbnail, closePop, groupMembers, onStreamVolume, popClip, popHello, retargetChannel, sendStreamVolume, setPopFullscreen, setPopShape, watched, type WatchedView } from '../lib/group';

  let { sub }: { sub: number } = $props();

  // While the player is the screen, the display stays on.
  const awake = Symbol('pop');
  $effect(() => {
    if (!full) return;
    keepAwake(awake, true);
    return () => keepAwake(awake, false);
  });

  /** No pictures come in the browser preview: the thumbnail stands in. */
  const PREVIEW = !isTauri();

  let view = $state<WatchedView | null>(null);
  let streamerName = $state('');
  let channelName = $state('');
  let gone = $state(false);
  let error = $state('');
  /** A word about what went wrong, for a few seconds. */
  let said = $state('');
  let volume = $state(1);
  let soundOff = $state(false);
  let full = $state(false);
  let stats = $state<DecoderStats | null>(null);
  let audioState = $state<AudioContextState>('running');
  let thumb = $state<string | null>(null);
  let canvas: HTMLCanvasElement | undefined = $state();

  let decoder: StreamDecoder | null = null;
  let audio: StreamAudio | null = null;
  /** What the main window says about this channel's sound; null until it does. */
  let timers: ReturnType<typeof setInterval>[] = [];
  let stopVolume: (() => void) | null = null;
  let sayTimer: ReturnType<typeof setTimeout> | null = null;
  let closed = false;
  /** The shape the window was last given. */
  let shape = 0;

  /**
   * The stream comes in HEVC, which the page's player does not decode: the app decodes it
   * and draws it in a surface of its own laid over this window (the back end's `direct`).
   * This page says where; nothing of the page shows over the surface, so it makes way
   * for the buttons while the pointer is on the window.
   */
  let direct = $state<{ width: number; height: number } | null>(null);
  let hovered = $state(false);
  let offDirect: (() => void) | null = null;
  let placing = 0;
  let placedAs = '';
  /** Room left on the picture for the buttons, while they show. */
  const BAND = 44;

  function directView(size: { width: number; height: number } | null) {
    direct = size && size.width > 0 && size.height > 0 ? size : null;
    // Said again, whatever was said before: the surface may be new.
    placedAs = '';
    if (direct) fit(direct.width, direct.height);
  }

  function placeDirect() {
    placing = requestAnimationFrame(placeDirect);
    const shown = !!direct && !gone && !error && document.visibilityState === 'visible';
    const band = hovered ? BAND : 0;
    const [x, y, w, h] = shown ? [0, band, innerWidth, innerHeight - 2 * band] : [0, 0, 0, 0];
    const as = shown && w > 8 && h > 8 ? `${x},${y},${w},${h}` : 'hidden';
    if (as === placedAs) return;
    placedAs = as;
    void invoke('place_direct_view', { sub, x, y, width: w, height: h, shown: as !== 'hidden' }).catch(() => {});
  }

  let title = $derived(channelName ? `${streamerName} · ${channelName}` : streamerName);
  let picture = $derived((stats?.decoded ?? 0) > 0 || !!direct);
  let shown = $derived(picture || (PREVIEW && !!thumb));
  let silent = $derived(soundOff || volume === 0);

  onMount(() => {
    void start();
  });

  onDestroy(() => {
    closed = true;
    for (const t of timers) clearInterval(t);
    if (sayTimer) clearTimeout(sayTimer);
    stopVolume?.();
    offDirect?.();
    cancelAnimationFrame(placing);
    decoder?.close();
    audio?.close();
    if (thumb) URL.revokeObjectURL(thumb);
  });

  async function start() {
    try {
      const v = await watched(sub);
      if (!v) {
        gone = true;
        return;
      }
      view = v;
      streamerName = v.state.name;
      channelName = `Channel ${v.channel}`;
      document.title = `POP · ${streamerName}`;
      if (v.state.video) fit(v.state.video.width, v.state.video.height);
      void nameIt(v);
      if (!canvas || closed) return;
      const d = new StreamDecoder(canvas);
      decoder = d;
      audio = new StreamAudio(v.state.tracks.length);
      applyAudio();
      // The volume is the one set on the channel's tile in the main window, which
      // answers our hello with it; a change here goes back there.
      stopVolume = await onStreamVolume(sub, 'pop', (v) => {
        volume = v.volume;
        soundOff = v.muted;
        applyAudio();
      });
      if (!PREVIEW) {
        const off = await listen<{ sub: number; on: boolean; width: number; height: number }>('direct-view', (e) => e.payload.sub === sub && directView(e.payload.on ? e.payload : null));
        if (closed) off();
        else offDirect = off;
        // It may have been HEVC before this window opened.
        const size = await invoke<[number, number] | null>('direct_view_size', { sub }).catch(() => null);
        if (size) directView({ width: size[0], height: size[1] });
        placing = requestAnimationFrame(placeDirect);
      }
      await retargetChannel(sub, (message) => {
        for (const m of unbatch(message)) {
          d.push(m);
          audio?.push(m);
        }
      });
      // Asks the main window for the channel's volume.
      void popHello(sub);
      timers = [
        setInterval(() => {
          stats = d.stats();
          if (audio) audioState = audio.state;
          if (direct) fit(direct.width, direct.height);
          else if (canvas && (stats?.decoded ?? 0) > 0) fit(canvas.width, canvas.height);
        }, 500),
        setInterval(() => void checkStillWatched(), 2000),
      ];
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  /** Gives the window the picture's shape, whenever that is new. */
  function fit(width: number, height: number) {
    if (!width || !height) return;
    const ratio = width / height;
    if (Math.abs(ratio - shape) < 0.001) return;
    shape = ratio;
    void setPopShape(ratio).catch(() => {});
  }

  /** The names as the group knows them, and the thumbnail until the picture comes. */
  async function nameIt(v: WatchedView) {
    const members = await groupMembers().catch(() => []);
    const m = members.find((x) => x.card.id === v.streamer);
    const c = m?.status?.channels.find((x) => x.id === v.channel);
    if (m) streamerName = m.card.name;
    if (c) channelName = c.name;
    document.title = `POP · ${title}`;
    if (c && c.thumb > 0) {
      const blob = await channelThumbnail(v.streamer, v.channel, c.thumb).catch(() => null);
      if (blob && !closed) thumb = URL.createObjectURL(blob);
    }
  }

  /** Stopped in the main window: nothing left to play here. */
  async function checkStillWatched() {
    const v = await watched(sub).catch(() => view);
    if (v || closed) return;
    gone = true;
    for (const t of timers) clearInterval(t);
    setTimeout(() => void closePop(sub), 1500);
  }

  /**
   * Plays each track at the viewer's volume, leaving out the ones another window plays
   * (a streamer's shared tracks play once). Until the main window says, everything plays,
   * muted on the streamer's own PC (it would echo into their stream).
   */
  function applyAudio() {
    const a = audio;
    if (!a || !view) return;
    view.state.tracks.forEach((track, i) => {
      a.setVolume(i, volume);
      // The streamer marks some tracks for clips only (their microphone, their voice chat).
      a.setMuted(i, soundOff || !!view?.sameMachine || !!track.muted);
    });
  }

  function tellVolume() {
    void sendStreamVolume({ sub, volume, muted: soundOff, from: 'pop' }).catch(() => {});
  }

  function setVolume(v: number) {
    volume = v;
    soundOff = v === 0;
    applyAudio();
    tellVolume();
  }

  function toggleSound() {
    soundOff = !soundOff;
    if (!soundOff && volume === 0) volume = 0.5;
    applyAudio();
    tellVolume();
  }

  async function enableSound() {
    await audio?.resume();
    audioState = audio?.state ?? 'running';
  }

  function say(text: string) {
    said = text;
    if (sayTimer) clearTimeout(sayTimer);
    sayTimer = setTimeout(() => (said = ''), 5000);
  }

  /** The clip studio is in the main window: the channel goes back there and it opens. */
  async function clip() {
    if (!view) return;
    try {
      if (PREVIEW) say('The clip studio opens in the main window.');
      else await popClip(sub);
    } catch (e) {
      say(e instanceof Error ? e.message : String(e));
    }
  }

  async function toggleFull() {
    try {
      await setPopFullscreen(!full);
      full = !full;
    } catch (e) {
      say(e instanceof Error ? e.message : String(e));
    }
  }

  function onkey(e: KeyboardEvent) {
    if (e.key === 'Escape' && full) void toggleFull();
  }
</script>

<svelte:window onkeydown={onkey} />

<ResizeEdges />

<main class="pop" class:waiting={!shown} class:full onpointerenter={() => (hovered = true)} onpointerleave={() => (hovered = false)}>
  <canvas bind:this={canvas} class:shown={picture}></canvas>
  {#if thumb && !picture}
    <img class="poster" class:dim={!PREVIEW} src={thumb} alt="" draggable="false" />
  {/if}
  <!-- The window is moved by dragging the picture. -->
  <div class="grab" data-tauri-drag-region></div>

  {#if gone}
    <p class="note">{title || 'This channel'} is no longer playing here.</p>
  {:else if error}
    <p class="note error">{error}</p>
  {:else if !shown}
    <p class="note">{view ? `Waiting for ${streamerName}'s picture…` : 'Connecting…'}</p>
  {/if}
  {#if said}<p class="said" role="status">{said}</p>{/if}

  <div class="controls">
    {#if audioState === 'suspended'}
      <button class="btn sound" onclick={enableSound}>Turn on sound</button>
    {/if}
    <button class="btn tr" aria-label="Back to Anchor Watch" onclick={() => closePop(sub)}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18" /></svg>
    </button>
    <button class="btn bl" aria-label="Clip" disabled={!view} onclick={clip}><Icon name="clip" size={18} /></button>
    <button class="btn br fullbtn" aria-label={full ? 'Leave full screen' : 'Full screen'} onclick={toggleFull}><Icon name={full ? 'minimize' : 'maximize'} size={18} /></button>
    <div class="vol">
      <div class="slide"><VolumeSlider level={silent ? 0 : volume} label="Volume" onchange={setVolume} /></div>
      <button class="btn" aria-label={silent ? 'Unmute' : 'Mute'} aria-pressed={silent} onclick={toggleSound}><Icon name={volumeIcon(volume, soundOff)} size={18} /></button>
    </div>
  </div>
</main>

<style>
  .pop {
    position: fixed;
    inset: 0;
    margin: 0;
    /* The window is a panel, with a panel's corners; its buttons sit two steps in, so
       their corners share the window's corners' centres. */
    border-radius: var(--r-lg);
    background: #000;
    color: var(--c-text);
    overflow: hidden;
    user-select: none;
  }
  .pop.full {
    border-radius: 0;
  }

  canvas,
  .poster,
  .grab {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }
  canvas,
  .poster {
    object-fit: contain;
  }
  canvas {
    visibility: hidden;
  }
  canvas.shown {
    visibility: visible;
  }
  .poster.dim {
    filter: brightness(0.4) saturate(0.7);
  }
  .grab {
    cursor: grab;
  }
  .full .grab {
    cursor: default;
  }

  .note,
  .said {
    position: absolute;
    margin: 0;
    text-align: center;
    pointer-events: none;
  }
  .note {
    inset: 0;
    display: grid;
    place-items: center;
    padding: calc(2 * var(--step)) 48px;
    color: var(--c-subtle);
    font-size: var(--fs-sm);
  }
  .error {
    color: var(--c-love);
  }
  .said {
    left: 50%;
    bottom: 10px;
    max-width: calc(100% - 110px);
    transform: translateX(-50%);
    padding: var(--gap-sm) var(--step);
    border-radius: var(--r-sm);
    background: var(--scrim);
    font-size: var(--fs-xs);
  }

  /* The buttons show while the pointer is on the window. */
  .controls {
    opacity: 0;
    transition: opacity 0.15s;
  }
  .pop:hover .controls,
  .pop:has(:focus-visible) .controls,
  .pop.waiting .controls {
    opacity: 1;
  }
  @media (hover: none) {
    .controls {
      opacity: 1;
    }
  }

  .btn {
    display: grid;
    place-items: center;
    width: var(--ctl-h);
    height: var(--ctl-h);
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: var(--scrim);
    color: inherit;
    cursor: pointer;
  }
  .btn:hover:not(:disabled) {
    background: var(--c-hl-high);
  }
  .btn:disabled {
    opacity: var(--dim);
    cursor: default;
  }
  .btn svg {
    width: 18px;
    height: 18px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
  }
  .controls > .btn {
    position: absolute;
  }
  .tr {
    top: 18px;
    right: 18px;
  }
  .bl {
    bottom: 18px;
    left: 18px;
  }
  .br {
    bottom: 18px;
    right: 18px;
  }
  .sound {
    top: 18px;
    left: 18px;
    width: auto;
    padding: 0 var(--step);
    font-size: var(--fs-xs);
  }

  /* Small: the mute button alone, bottom right. */
  .vol {
    position: absolute;
    right: 18px;
    bottom: 18px;
    display: flex;
    flex-direction: column;
    border-radius: var(--r-sm);
  }
  .slide,
  .fullbtn {
    display: none;
  }
  /* Tall enough for the slider: it stands on the mute button. */
  @media (min-height: 220px) {
    .vol {
      background: var(--scrim);
    }
    .vol .btn {
      background: none;
    }
    .slide {
      display: block;
      height: 96px;
    }
  }
  /* Taller still: full screen takes the corner, the volume the middle of the right edge. */
  @media (min-height: 340px) {
    .fullbtn {
      display: grid;
    }
    .vol {
      top: 50%;
      bottom: auto;
      transform: translateY(-50%);
    }
    .slide {
      height: 140px;
    }
  }
</style>
