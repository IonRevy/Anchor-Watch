<script lang="ts">
  /**
   * One member's shared screen or camera, watched while this is shown.
   *
   * The picture keeps its own shape, as large as its place allows: no black bars.
   * As a tile: a button in each corner (pop out, stop watching, clip, volume); clicking
   * the picture asks for focus. The volume button mutes, and under the pointer it grows
   * a slider. In focus (and full screen) the name is at the top. In full screen the
   * picture is the whole screen: the row and bar lie over its foot on a dark gradient, and
   * clicking the picture does nothing. In focus the picture fills the panel with the volume slider at its right
   * edge, and under it come one row (clip on the left; rewind, play and fast forward in
   * the middle; full screen on the right) and the bar to scrub along. Watching live, the
   * bar says so in its middle and has no knob; rewound, it has its knob and Back to live
   * at its end. The knob grows while it is dragged and splashes when let go. In focus
   * the row and bar show while the pointer is on the panel, and the buttons on the
   * picture only while it is on the picture; in full screen all of it goes after two
   * seconds without the pointer moving. Back to live, while rewound, is beside full
   * screen. Clip always opens the clip studio (every watched channel is recorded), which
   * takes the picture for its preview: the stream shows nothing while it is open.
   * As a face cam (`cam`): only the picture, cropped to fill its box, without sound
   * (the voice chat carries the voice).
   */
  import { onDestroy, onMount } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { InputCapture } from '../../lib/gameInput';
  import { gameShare } from '../../lib/gameShare.svelte';
  import { voice } from '../../lib/rtc';
  import { StreamAudio } from '../../lib/audio';
  import type { TrackState } from '../../lib/backend';
  import { StreamDecoder, unbatch } from '../../lib/decoder';
  import { closePop, focusChannel, onPopClip, onPopClosed, onPopHello, onStreamVolume, openPop, playbackControl, playbackState, retargetChannel, saveClip, sendStreamVolume, stopWatching, watchChannel, type PlaybackControl, type PlaybackView } from '../../lib/group';
  import { volumeIcon } from '../../lib/icons';
  import Icon from '../Icon.svelte';
  import ClipStudio from './ClipStudio.svelte';

  let {
    streamer,
    channel,
    name,
    poster = null,
    group = null,
    focused = false,
    cam = false,
    onfocus,
    onstop,
  }: {
    streamer: string;
    channel: number;
    /** "Eric · Monitor 1". */
    name: string;
    /** The channel's thumbnail, shown until the picture comes. */
    poster?: string | null;
    /** The group whose clip folder clips go to (null: calls with friends). */
    group?: string | null;
    focused?: boolean;
    cam?: boolean;
    /** The picture was clicked: into focus, or out of it. None: it stays as it is. */
    onfocus?: () => void;
    onstop?: () => void;
  } = $props();

  /** No pictures come in the browser preview: the thumbnail stands in. */
  const PREVIEW = !isTauri();
  const SKIP_MS = 10_000;
  /** In full screen, everything on the picture goes after this long without the pointer moving. */
  const IDLE_MS = 2000;

  let root: HTMLDivElement | undefined = $state();
  let canvas: HTMLCanvasElement | undefined = $state();
  let note = $state('Connecting…');
  let picture = $state(false);
  let sub = $state<number | null>(null);
  let popped = $state(false);
  let full = $state(false);
  /** The recording as it was when the clip studio opened; null while it is closed. */
  let studio = $state<PlaybackView | null>(null);
  /** In full screen: the pointer has been still for a while. */
  let idle = $state(false);
  let idleTimer: ReturnType<typeof setTimeout> | undefined;
  /** The bar's knob was just let go: it splashes once. */
  let released = $state(false);
  /** The picture's width over its height. */
  let ratio = $state(16 / 9);
  /** This stream's sound here, 0 to 1 in steps of 5%. */
  let volume = $state(1);
  let muted = $state(false);
  /** The volume knob is held, and was just let go (it splashes once). */
  let volHeld = $state(false);
  let volLetGo = $state(false);
  let play = $state<PlaybackView | null>(null);
  /** While dragging along the bar: where, 0 to 1. */
  let drag = $state<number | null>(null);

  let decoder: StreamDecoder | null = null;
  let audio: StreamAudio | null = null;
  let tracks = $state.raw<TrackState[]>([]);
  let timer: ReturnType<typeof setInterval> | null = null;
  let offPop: (() => void) | null = null;
  let offVolume: (() => void)[] = [];
  let closed = false;
  let sameMachine = false;
  /** Rewound or paused: leaving focus goes back to live. */
  let behind = false;

  const shown = $derived(picture || (PREVIEW && !!poster));
  const live = $derived(!play || play.mode === 'live' || play.mode === 'joiningLive');

  // ---- A game share's stream: in full screen, what is pressed here goes to its host

  /** The game share this stream belongs to, and whether the host switched this PC's input on. */
  const game = $derived(cam ? null : gameShare.of(streamer, channel));
  const mayPlay = $derived(!cam && gameShare.mayPlay(streamer, channel) && live && !game?.paused);
  /** The host asked for a controller: it is read, and the keyboard and mouse stay this PC's. */
  const withPad = $derived(!!game && game.controller !== 'keyboard');
  /** Input is going to the host: the pointer is locked to the picture, or a controller is read. */
  let playing = $state(false);
  let keysLocked = $state(false);
  let capture: InputCapture | null = null;
  $effect(() => {
    if (!full || !mayPlay || !root) return;
    const c = new InputCapture(
      root,
      (bytes) => voice.sendInput(streamer, bytes),
      () => {
        playing = c.locked;
        keysLocked = c.keysLocked;
      },
      withPad ? 'pad' : game?.kind === 'desktop' ? 'point' : 'lock',
      channel,
      () => canvas ?? null,
    );
    capture = c;
    c.start();
    return () => {
      c.stop();
      capture = null;
      playing = false;
    };
  });
  const span = $derived(play && play.startMs !== null && play.endMs !== null ? Math.max(1, play.endMs - play.startMs) : 0);
  /** Where playback is along the bar, 0 to 1. */
  const at = $derived.by(() => {
    if (drag !== null) return drag;
    if (!play || !span || live || play.positionMs === null) return 1;
    return Math.min(1, Math.max(0, (play.positionMs - play.startMs!) / span));
  });
  const clock = $derived.by(() => {
    if (!play?.canRewind) return '';
    if (drag === null && live) return 'Live';
    const s = Math.round(((1 - at) * span) / 1000);
    return `-${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
  });

  /** Mutes the tracks the streamer keeps for clips, and all of them on their own PC (it would echo). */
  function applyMutes(state: TrackState[]) {
    tracks = state;
    state.forEach((t, i) => {
      audio?.setMuted(i, muted || sameMachine || !!t.muted);
      audio?.setVolume(i, volume);
    });
  }

  /** Until the picture comes, the thumbnail's shape stands in for it. */
  function posterLoaded(e: Event) {
    const img = e.currentTarget as HTMLImageElement;
    if (!picture && img.naturalWidth && img.naturalHeight) ratio = img.naturalWidth / img.naturalHeight;
  }

  /** The volume as it is, to the channel's POP window (which shows the same slider). */
  function tellVolume() {
    if (sub !== null) void sendStreamVolume({ sub, volume, muted, from: 'tile' }).catch(() => {});
  }

  function setVolume(v: number) {
    volume = Math.round(v * 20) / 20;
    muted = volume === 0;
    applyMutes(tracks);
    tellVolume();
  }

  /** The volume slider is drawn here (a native one cannot be made to look right upright). */
  function volAt(e: PointerEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const pad = 12;
    setVolume(Math.min(1, Math.max(0, (r.bottom - pad - e.clientY) / (r.height - 2 * pad))));
  }

  function volDown(e: PointerEvent) {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    volHeld = true;
    volLetGo = false;
    volAt(e);
  }

  function volUp() {
    if (volHeld) volLetGo = true;
    volHeld = false;
  }

  function volKey(e: KeyboardEvent) {
    const now = muted ? 0 : volume;
    const to = { ArrowUp: now + 0.05, ArrowRight: now + 0.05, ArrowDown: now - 0.05, ArrowLeft: now - 0.05, PageUp: now + 0.2, PageDown: now - 0.2, Home: 0, End: 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    setVolume(Math.min(1, Math.max(0, to)));
  }

  function toggleMute() {
    muted = !muted;
    if (!muted && volume === 0) volume = 0.5;
    applyMutes(tracks);
    tellVolume();
  }

  function onMedia(message: ArrayBuffer | number[]) {
    for (const m of unbatch(message)) {
      decoder?.push(m);
      audio?.push(m);
    }
  }

  onMount(async () => {
    if (!canvas) return;
    const d = new StreamDecoder(canvas);
    decoder = d;
    document.addEventListener('fullscreenchange', onFullChange);
    try {
      // A game share comes straight from its host: every hop is time between a press and what it does.
      const info = await watchChannel({ streamer, channel, record: !cam, dedicated: !cam && !!gameShare.of(streamer, channel) }, onMedia, (e) => {
        if (e.type === 'connected') note = '';
        if (e.type === 'reconnecting') note = 'Reconnecting…';
        if (e.type === 'ended') note = e.message ?? 'The stream ended.';
        if (e.type === 'state') applyMutes(e.state.tracks);
      });
      if (closed) return void stopWatching(info.sub);
      sameMachine = info.sameMachine;
      if (!cam) audio = new StreamAudio(info.state.tracks.length);
      applyMutes(info.state.tracks);
      timer = setInterval(() => {
        picture = (d.stats()?.decoded ?? 0) > 0;
        if (picture && canvas && canvas.width && canvas.height) ratio = canvas.width / canvas.height;
      }, 500);
      // A POP window took the frames; when it closes they come back here.
      const pop = await onPopClosed((s) => {
        if (s !== info.sub || closed) return;
        popped = false;
        void retargetChannel(info.sub, onMedia).catch(() => {});
      });
      // Closed while that was set up: the cleanup has run already, without knowing of
      // the channel or this listener, so both are let go here.
      if (closed) {
        pop();
        return void stopWatching(info.sub);
      }
      offPop = pop;
      sub = info.sub;
      // The POP window and this tile show one volume: it starts there as it is here,
      // and a change there is taken here, for when the channel comes back.
      offVolume = [
        await onPopHello((s) => s === info.sub && tellVolume()),
        await onStreamVolume(info.sub, 'tile', (v) => {
          volume = v.volume;
          muted = v.muted;
          applyMutes(tracks);
        }),
        // Clip pressed in the POP window: it closed itself, and the studio opens here.
        await onPopClip((s) => s === info.sub && void clip()),
      ];
      if (closed) for (const off of offVolume) off();
    } catch (e) {
      note = e instanceof Error ? e.message : String(e);
    }
  });

  onDestroy(() => {
    closed = true;
    document.removeEventListener('fullscreenchange', onFullChange);
    clearTimeout(idleTimer);
    if (timer) clearInterval(timer);
    offPop?.();
    for (const off of offVolume) off();
    if (sub !== null) {
      if (popped) void closePop(sub).catch(() => {});
      void stopWatching(sub);
    }
    decoder?.close();
    audio?.close();
  });

  // In focus the channel can be rewound: its place is read twice a second for the bar.
  $effect(() => {
    if (!focused || sub === null) return;
    const s = sub;
    const read = async () => {
      const v = await playbackState(s).catch(() => null);
      if (v) apply(v);
    };
    void focusChannel(s)
      .catch(() => {})
      .then(read);
    const t = setInterval(read, 500);
    return () => {
      clearInterval(t);
      play = null;
      if (behind && !closed) void playbackControl(s, { action: 'live' }).catch(() => {});
      behind = false;
      audio?.setPlaying(true);
    };
  });

  function apply(v: PlaybackView) {
    play = v;
    behind = v.mode !== 'live' && v.mode !== 'joiningLive';
    audio?.setPlaying(v.playing);
  }

  async function control(c: PlaybackControl) {
    if (sub === null) return;
    try {
      apply(await playbackControl(sub, c));
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
    }
  }

  function where(e: PointerEvent): number {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
  }

  function scrubStart(e: PointerEvent) {
    if (!play?.canRewind || !span) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag = where(e);
  }

  async function scrubEnd() {
    if (drag === null || !play || play.startMs === null) return;
    await control({ action: 'seek', positionMs: play.startMs + drag * span });
    drag = null;
    released = true;
  }

  function scrubKey(e: KeyboardEvent) {
    const by = { ArrowLeft: -5000, ArrowRight: 5000, PageDown: -30_000, PageUp: 30_000 }[e.key];
    if (by) {
      e.preventDefault();
      void control({ action: 'skip', byMs: by });
    } else if (e.key === 'End') {
      e.preventDefault();
      void control({ action: 'live' });
    }
  }

  /**
   * Opens the clip studio on what is recorded of this channel. One playing in its own
   * window comes back first: the studio shows the picture itself.
   */
  async function clip() {
    if (sub === null || studio) return;
    try {
      if (popped) await closePop(sub);
      const v = await playbackState(sub);
      if (!v?.canRewind) {
        app.say('Clips are not available: the rewind cache could not be used.');
        return;
      }
      if (v.startMs === null || v.endMs === null || v.endMs - v.startMs < 1000) {
        app.say('Nothing is recorded yet. Try again in a few seconds.');
        return;
      }
      studio = v;
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
    }
  }

  /** Playback moved by the clip studio: what goes wrong there is its own to say. */
  async function studioControl(c: PlaybackControl) {
    if (sub !== null) apply(await playbackControl(sub, c));
  }

  async function pop() {
    if (sub === null) return;
    try {
      if (popped) await closePop(sub);
      else {
        await openPop(sub, name);
        popped = true;
      }
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
    }
  }

  function onFullChange() {
    full = document.fullscreenElement === root;
    stir();
  }

  /** The pointer moved (or a key was pressed): in full screen, show everything for a while. */
  function stir() {
    idle = false;
    clearTimeout(idleTimer);
    if (full) idleTimer = setTimeout(() => (idle = true), IDLE_MS);
  }

  function toggleFull() {
    if (document.fullscreenElement) void document.exitFullscreen();
    else void root?.requestFullscreen().catch(() => app.say('Full screen is not available here.'));
  }
</script>

{#snippet sound()}
  {@const silent = muted || volume === 0}
  {@const level = silent ? 0 : volume}
  <div class="vol" class:side={focused}>
    <div
      class="level"
      class:held={volHeld}
      role="slider"
      tabindex="0"
      aria-orientation="vertical"
      aria-label="Volume of {name}"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(level * 100)}
      aria-valuetext="{Math.round(level * 100)}%"
      onpointerdown={volDown}
      onpointermove={(e) => e.buttons === 1 && (e.currentTarget as HTMLElement).hasPointerCapture(e.pointerId) && volAt(e)}
      onpointerup={volUp}
      onpointercancel={volUp}
      onkeydown={volKey}
    >
      <span class="vtrack"><span class="vdone" style:height="{level * 100}%"></span></span>
      <span class="vknob" class:splash={volLetGo && !volHeld} onanimationend={() => (volLetGo = false)} style:bottom="calc(12px + {level} * (100% - 24px))"></span>
    </div>
    <button class="corner" aria-label={silent ? `Unmute ${name}` : `Mute ${name}`} aria-pressed={silent} onclick={toggleMute}><Icon name={volumeIcon(volume, muted)} size={18} /></button>
  </div>
{/snippet}

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="view" class:focused class:cam class:full class:idle={full && (idle || (playing && !withPad)) && !studio} bind:this={root} onpointermove={stir} onpointerdown={(e) => (stir(), e.button === 0 && capture?.lock())} onkeydown={stir}>
  <div class="fit" style:--ar={ratio}>
  <div class="stream">
    {#if poster && !picture}
      <img class="poster" class:dim={!PREVIEW} src={poster} alt="" draggable="false" onload={posterLoaded} />
    {/if}
    <canvas bind:this={canvas} class:shown={picture && !popped}></canvas>
    {#if cam}
      {#if !shown && sub === null && note && note !== 'Connecting…'}<p class="note small">{note}</p>{/if}
    {:else}
      {#if popped}
        <p class="note veil">Playing in its own window.</p>
      {:else if studio}
        <p class="note veil">In the clip studio.</p>
      {:else if note || !shown}
        <p class="note" class:veil={!!note && shown}>{note || 'Waiting for the picture…'}</p>
      {/if}
      {#if game && full && !playing}
        <p class="play">
          {#if !gameShare.mayPlay(streamer, channel)}
            Your input is off. The host switches it on in the game share widget.
          {:else if game.paused}
            The game is not in front on the host's PC: input waits until it is.
          {:else if !live}
            Go back to live to play.
          {:else if withPad}
            Press a button on your controller to play.
          {:else if game.kind === 'desktop'}
            Click the picture to control this screen. {keysLocked ? 'Hold Esc to leave full screen.' : 'Esc leaves full screen.'}
          {:else}
            Click the picture to play. {keysLocked ? 'Hold Esc to leave full screen.' : 'Esc gives your keyboard and mouse back.'}
          {/if}
        </p>
      {/if}
      {@const fixed = full || !onfocus}
      <button class="hit" class:fixed tabindex={fixed ? -1 : 0} aria-label={fixed ? name : focused ? `Leave focus on ${name}` : `Focus on ${name}`} onclick={() => !full && onfocus?.()}></button>
      <span class="label">{name}</span>
      <button class="corner tl" aria-label={popped ? 'Bring back from its own window' : 'Pop out'} aria-pressed={popped} disabled={sub === null} onclick={pop}><Icon name="pop-out-player" size={18} /></button>
      <button class="corner tr" aria-label="Stop watching {name}" onclick={() => onstop?.()}><Icon name="eye-off" size={18} /></button>
      {#if !focused}
        <button class="corner bl" aria-label="Clip" disabled={sub === null} onclick={clip}><Icon name="clip" size={18} /></button>
      {/if}
      {@render sound()}
    {/if}
  </div>
  </div>
  {#if focused && !cam}
    <div class="transport">
      <div class="keys">
        <span class="lead">
          <button aria-label="Clip" disabled={sub === null} onclick={clip}><Icon name="clip" size={22} /></button>
          {#if clock && clock !== 'Live'}<span class="clock">{clock}</span>{/if}
        </span>
        <div class="mid">
          <button aria-label="Back 10 seconds" disabled={!play?.canRewind} onclick={() => control({ action: 'skip', byMs: -SKIP_MS })}><Icon name="rewind" size={22} /></button>
          <button aria-label={play && !play.playing ? 'Play' : 'Pause'} disabled={!play?.canRewind} onclick={() => control({ action: play && !play.playing ? 'play' : 'pause' })}><Icon name={play && !play.playing ? 'play' : 'pause'} size={22} /></button>
          <button aria-label="Forward 10 seconds" disabled={!play?.canRewind || live} onclick={() => control({ action: 'skip', byMs: SKIP_MS })}><Icon name="fast-forward" size={22} /></button>
        </div>
        <span class="end">
          {#if play?.canRewind && !live}<button class="golive" onclick={() => control({ action: 'live' })}>Back to live</button>{/if}
          <button aria-label={full ? 'Leave full screen' : 'Full screen'} onclick={toggleFull}><Icon name={full ? 'minimize' : 'maximize'} size={22} /></button>
        </span>
      </div>
      <div class="line">
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <div
          class="bar"
          class:off={!play?.canRewind || !span}
          class:scrubbing={drag !== null}
          role="slider"
          tabindex={play?.canRewind ? 0 : -1}
          aria-label="Where playback is"
          aria-valuemin={0}
          aria-valuemax={Math.round(span / 1000)}
          aria-valuenow={Math.round((at * span) / 1000)}
          aria-valuetext={live && drag === null ? 'Live' : `${clock.slice(1)} behind live`}
          aria-disabled={!play?.canRewind}
          onpointerdown={scrubStart}
          onpointermove={(e) => drag !== null && (drag = where(e))}
          onpointerup={scrubEnd}
          onpointercancel={() => (drag = null)}
          onkeydown={scrubKey}
        >
          <span class="track"><span class="done" style:width="{at * 100}%"></span></span>
          {#if live && drag === null}
            <span class="livetag">Live</span>
          {:else}
            <span class="knob" class:splash={released && drag === null} style:left="{at * 100}%" onanimationend={() => (released = false)}></span>
          {/if}
        </div>
      </div>
      {#if play?.error}
        <p class="hint">{play.error}</p>
      {:else if play && !play.canRewind}
        <p class="hint">This stream cannot be rewound: the rewind cache could not be used.</p>
      {/if}
    </div>
  {/if}
  {#if studio && sub !== null && root}
    {@const watched = sub}
    <ClipStudio
      {name}
      {tracks}
      view={studio}
      look={() => playbackState(watched)}
      control={studioControl}
      save={async (clip) => (await saveClip({ sub: watched, ...clip, mix: true, group })).fileName}
      target={full ? root : document.body}
      {canvas}
      poster={PREVIEW ? poster : null}
      {ratio}
      onclose={() => (studio = null)}
    />
  {/if}
</div>

<style>
  .view {
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }
  /* Full screen: the picture is the screen, and the row and bar lie over its foot. */
  .view:fullscreen {
    position: relative;
    gap: 0;
    padding: 0;
    background: #000;
  }
  .view:fullscreen .transport {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    padding: 56px 18px 12px;
    background: linear-gradient(to top, #000e, #000a 45%, transparent);
  }
  /* The picture's place. The picture is the largest box of its own shape that fits. */
  .fit {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: grid;
    place-items: center;
    container-type: size;
  }
  .stream {
    position: relative;
    width: min(100cqw, calc(100cqh * var(--ar)));
    aspect-ratio: var(--ar);
    border-radius: var(--r-md);
    background: #000;
    overflow: hidden;
  }
  .view:fullscreen .stream,
  .cam .stream {
    border-radius: 0;
  }
  .cam .stream {
    width: 100%;
    height: 100%;
    aspect-ratio: auto;
  }
  /*
   * In focus: the bar is there while the pointer is on the panel, the buttons on the
   * picture only while it is on the picture.
   */
  .focused :is(.corner, .label, .vol, .transport) {
    transition: opacity 0.15s;
  }
  .focused:not(:hover):not(:has(:focus-visible)) .transport {
    opacity: 0;
  }
  .focused .stream:not(:hover):not(:has(:focus-visible)) :is(.corner, .label, .vol) {
    opacity: 0;
  }
  /* Full screen, the pointer still for two seconds: nothing but the picture. */
  .view.idle {
    cursor: none;
  }
  .view.idle :is(.corner, .label, .vol, .transport) {
    opacity: 0;
    pointer-events: none;
  }
  .view.idle .hit {
    cursor: none;
  }
  canvas,
  .poster {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .cam canvas,
  .cam .poster {
    object-fit: cover;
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
  .note {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    margin: 0;
    padding: 16px 48px;
    color: var(--c-subtle);
    text-align: center;
    pointer-events: none;
  }
  /* What a game share's stream says in full screen, until the pointer is the host's. */
  .play {
    position: absolute;
    top: 16px;
    left: 50%;
    transform: translateX(-50%);
    z-index: 3;
    margin: 0;
    padding: 6px 14px;
    border-radius: var(--r-md);
    background: #000b;
    color: var(--c-text);
    pointer-events: none;
  }
  .note.veil {
    background: #000a;
    color: var(--c-text);
  }
  .note.small {
    padding: 8px;
    font-size: 12px;
  }
  .hit {
    position: absolute;
    inset: 0;
    padding: 0;
    border: none;
    border-radius: inherit;
    background: none;
    cursor: zoom-in;
  }
  .focused .hit {
    cursor: zoom-out;
  }
  .hit.fixed {
    cursor: default;
  }
  .hit:focus-visible {
    outline-offset: -3px;
  }
  .label {
    position: absolute;
    left: 50%;
    bottom: 10px;
    max-width: calc(100% - 120px);
    transform: translateX(-50%);
    padding: 3px 10px;
    border-radius: var(--r-sm);
    background: #000a;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    pointer-events: none;
  }
  /* In focus and full screen the name is at the top. */
  .focused .label {
    top: 10px;
    bottom: auto;
  }
  .corner {
    position: absolute;
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: #000a;
    color: var(--c-text);
    cursor: pointer;
  }
  .corner:hover:not(:disabled) {
    background: var(--c-hl-high);
  }
  .corner:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .corner[aria-pressed='true'] {
    color: var(--c-iris);
  }
  .tl {
    top: var(--step);
    left: var(--step);
  }
  .tr {
    top: var(--step);
    right: var(--step);
  }
  .bl {
    bottom: var(--step);
    left: var(--step);
  }

  /* Volume: the button mutes; its slider shows with the pointer on it. */
  .vol {
    position: absolute;
    right: var(--step);
    bottom: var(--step);
    display: flex;
    flex-direction: column;
    align-items: center;
    max-height: calc(100% - 62px);
    border-radius: var(--r-sm);
  }
  .vol .corner {
    position: static;
    flex: none;
  }
  /* 12px clear at each end, so the knob stops exactly at the ends of the track. */
  .level {
    position: relative;
    flex: 0 1 112px;
    min-height: 48px;
    width: 36px;
    cursor: pointer;
    touch-action: none;
  }
  .level:focus-visible {
    outline-offset: -2px;
  }
  .vtrack {
    position: absolute;
    left: 16px;
    top: 12px;
    bottom: 12px;
    width: 4px;
    border-radius: 2px;
    background: var(--c-hl-high);
    overflow: hidden;
  }
  .vdone {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    background: var(--c-iris);
  }
  .vknob {
    position: absolute;
    left: 12px;
    width: 12px;
    height: 12px;
    margin-bottom: -6px;
    border-radius: 50%;
    background: var(--c-text);
    transition: transform 0.12s;
  }
  .held .vknob {
    transform: scale(1.3);
  }
  .vknob.splash {
    animation: vsplash 0.6s ease;
  }
  @keyframes vsplash {
    40% {
      box-shadow:
        0 -10px 0 -5px var(--c-text),
        9px -5px 0 -5px var(--c-text),
        9px 5px 0 -5px var(--c-text),
        0 10px 0 -5px var(--c-text),
        -9px 5px 0 -5px var(--c-text),
        -9px -5px 0 -5px var(--c-text);
    }
    100% {
      box-shadow:
        0 -15px 0 -6px transparent,
        13px -7px 0 -6px transparent,
        13px 7px 0 -6px transparent,
        0 15px 0 -6px transparent,
        -13px 7px 0 -6px transparent,
        -13px -7px 0 -6px transparent;
    }
  }
  .vol:not(.side) .level {
    display: none;
  }
  .vol:not(.side):hover,
  .vol:not(.side):focus-within {
    background: #000a;
  }
  .vol:not(.side):hover .corner,
  .vol:not(.side):focus-within .corner {
    background: none;
  }
  .vol:not(.side):hover .level,
  .vol:not(.side):focus-within .level {
    display: block;
  }
  /* In focus: standing at the middle of the right edge, as in the POP player. */
  .vol.side {
    top: 50%;
    bottom: auto;
    transform: translateY(-50%);
    background: #000a;
  }
  .vol.side .corner {
    background: none;
  }
  .vol.side .level {
    flex-basis: 160px;
  }

  .transport {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 0 6px;
  }
  .keys {
    display: grid;
    grid-template-columns: 1fr auto 1fr;
    align-items: center;
    gap: 12px;
  }
  .lead {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .clock {
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .mid {
    display: flex;
    gap: 6px;
  }
  .keys button {
    display: grid;
    place-items: center;
    width: 40px;
    height: 36px;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-text);
    cursor: pointer;
  }
  .keys button:hover:not(:disabled) {
    background: var(--c-overlay);
  }
  .keys button:disabled {
    color: var(--c-muted);
    cursor: default;
  }
  .end {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }
  .line {
    display: flex;
    align-items: center;
  }
  /* Back to live, beside full screen while rewound. */
  .keys .golive {
    width: auto;
    height: 28px;
    padding: 0 12px;
    border: var(--border-w) solid var(--c-love);
    color: var(--c-love);
    white-space: nowrap;
  }
  .bar {
    position: relative;
    flex: 1;
    min-width: 0;
    height: 22px;
    cursor: pointer;
    touch-action: none;
  }
  .bar.off {
    cursor: default;
  }
  .bar.off .track {
    opacity: 0.5;
  }
  .track {
    position: absolute;
    left: 0;
    right: 0;
    top: 9px;
    height: 4px;
    border-radius: 2px;
    background: var(--c-hl-med);
    overflow: hidden;
  }
  .done {
    display: block;
    height: 100%;
    background: var(--c-iris);
  }
  /* Watching live: said in the middle of the bar, which has no knob. */
  .livetag {
    position: absolute;
    left: 50%;
    top: 50%;
    transform: translate(-50%, -50%);
    padding: 0 10px;
    border-radius: var(--r-sm);
    background: var(--c-base);
    color: var(--c-love);
    font-size: var(--fs-sm);
    font-weight: 600;
    line-height: 20px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    pointer-events: none;
  }
  .view:fullscreen .livetag {
    background: #000c;
  }
  .knob {
    position: absolute;
    top: 5px;
    width: 12px;
    height: 12px;
    margin-left: -6px;
    border-radius: 50%;
    background: var(--c-text);
    transition: transform 0.12s;
    pointer-events: none;
  }
  /* Larger while it is dragged; let go, it is its own size again and splashes, as a poll's choice does. */
  .scrubbing .knob {
    transform: scale(1.7);
  }
  .knob.splash {
    animation: splash 0.6s ease;
  }
  @keyframes splash {
    40% {
      box-shadow:
        0 -13px 0 -4px var(--c-text),
        11px -6px 0 -4px var(--c-text),
        11px 6px 0 -4px var(--c-text),
        0 13px 0 -4px var(--c-text),
        -11px 6px 0 -4px var(--c-text),
        -11px -6px 0 -4px var(--c-text);
    }
    100% {
      box-shadow:
        0 -24px 0 -6px transparent,
        21px -12px 0 -6px transparent,
        21px 12px 0 -6px transparent,
        0 24px 0 -6px transparent,
        -21px 12px 0 -6px transparent,
        -21px -12px 0 -6px transparent;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .knob.splash,
    .vknob.splash {
      animation: none;
    }
  }
  .hint {
    margin: 0;
    color: var(--c-subtle);
    font-size: 12px;
    text-align: center;
  }
</style>
