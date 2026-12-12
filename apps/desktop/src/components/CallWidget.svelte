<script lang="ts">
  /**
   * Bottom left, while in a voice channel: leave, share camera, share screen, remote game
   * controls, the sound board; then where you are connected, and mute, deafen and
   * settings. The camera button shows the webcam live first (asking which, with pictures,
   * when there are several), to go live or cancel, and stops it when pressed again; the
   * screen button opens the share picker.
   *
   * It is there in the Studio too while the mute is the Studio's as well (Settings,
   * Studio, Audio): without a call it is the bottom row alone, and its settings button
   * opens the Studio's settings. Deafened, the microphone shows muted and stays so.
   */
  import { onMount } from 'svelte';
  import { cubicOut } from 'svelte/easing';
  import { slide } from 'svelte/transition';
  import { shareSources } from '../lib/share';
  import { listCameras, type CameraInfo } from '../lib/studio';
  import { app } from '../lib/app.svelte';
  import Icon from './Icon.svelte';
  import { gameApps } from '../lib/gameApps.svelte';
  import { gameShare } from '../lib/gameShare.svelte';

  let {
    onshare,
    ongame,
    oncamera,
  }: {
    onshare: () => void;
    /** The game share window is asked for. */
    ongame: () => void;
    /** A camera is to be shared: this one (the only one), or one still to be chosen (null). */
    oncamera: (only: CameraInfo | null) => void;
  } = $props();

  const me = $derived(app.me!);
  const inCall = $derived(!!me.voice);
  const micOff = $derived(me.muted || me.deafened);
  const where = $derived.by(() => {
    const room = me.voice ?? '';
    const g = app.social?.groups.find((x) => room.startsWith(`${x.id}/`));
    const c = g?.channels.find((x) => x.room === room);
    return { group: g?.name ?? '', channel: c?.name ?? 'Voice' };
  });

  const cameraOn = $derived(app.sharing.some((s) => s.kind === 'camera'));
  const screenOn = $derived(app.sharing.some((s) => s.kind !== 'camera'));
  let cameraBusy = $state(false);

  onMount(() => void app.updateSharing());

  async function camera() {
    const room = me.voice;
    if (!room || cameraBusy) return;
    cameraBusy = true;
    try {
      // The cameras are looked up while what is shared is read: both are needed to
      // know what the button does, and neither waits for the other.
      const looking = listCameras();
      looking.catch(() => {});
      await app.updateSharing();
      const now = app.sharing;
      if (now.some((s) => s.kind === 'camera')) {
        await shareSources(room, now.filter((s) => s.kind !== 'camera'));
        await app.refresh();
        await app.updateSharing();
      } else {
        const cams = await looking;
        if (!cams.length) return app.fail('No camera found. Plug one in and try again.');
        oncamera(cams.length === 1 ? cams[0] : null);
      }
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    } finally {
      cameraBusy = false;
    }
  }

  // The same mute and deafen as the hot keys and the menus use.
  const toggleMute = () => app.toggleMute();
  const toggleDeafen = () => app.toggleDeafen();
</script>

<section class="call">
  {#if inCall}
  <div class="top" transition:slide={{ duration: 260, easing: cubicOut }}>
  <div class="actions">
    <button class="act leave" aria-label="Leave the call" onclick={() => app.leaveVoice()}><Icon name="phone-off" size={26} /></button>
    <button class="act" class:on={cameraOn} disabled={cameraBusy} aria-label={cameraOn ? 'Stop your camera' : 'Share your camera'} onclick={camera}><Icon name={cameraOn ? 'camera-off' : 'camera'} size={26} /></button>
    <button class="act" class:on={screenOn} aria-label="Share your screen" onclick={onshare}><Icon name="screen-share" size={26} /></button>
    <button class="act" class:on={!!gameShare.mine || !!gameApps.mine} aria-label={gameShare.mine || gameApps.mine ? 'Game share: on' : 'Game share'} onclick={ongame}><Icon name="gamepad" size={26} /></button>
    <button class="act" data-sound-toggle aria-label="Sound board" onclick={() => (app.popup = { kind: 'soundboard' })}><Icon name="megaphone" size={26} /></button>
  </div>
  <hr />
  </div>
  {/if}
  <div class="status">
    <span class="signal" class:idle={!inCall}><Icon name="rss" size={26} /></span>
    <div class="where">
      {#if inCall}
        <span>Voice Connected</span>
        <span class="muted">{where.channel}</span>
      {:else}
        <span>Not in a call</span>
        <span class="muted">Stream Studio</span>
      {/if}
    </div>
    <button class="small" class:off={micOff} disabled={me.deafened} aria-label={me.deafened ? 'Muted while deafened' : me.muted ? 'Unmute' : 'Mute'} onclick={toggleMute}><Icon name={micOff ? 'mic-off' : 'mic'} size={20} /></button>
    <button class="small" class:off={me.deafened} aria-label={me.deafened ? 'Undeafen' : 'Deafen'} onclick={toggleDeafen}><Icon name={me.deafened ? 'headphone-off' : 'headphones'} size={20} /></button>
    <button class="small" aria-label={app.studio ? 'Studio settings' : 'Settings'} onclick={() => (app.popup = { kind: 'settings', tab: app.studio ? 'studio' : 'voice' })}><Icon name="settings" size={20} /></button>
  </div>
</section>

<style>
  .call {
    flex: none;
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  .actions {
    display: grid;
    grid-template-columns: repeat(5, 1fr);
    gap: var(--btn-gap);
  }
  .act {
    height: 40px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .act:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .act.on {
    color: var(--c-love);
    border-color: var(--c-love);
  }
  .leave,
  .leave:hover {
    border-color: var(--c-love);
    background: var(--c-love);
    color: var(--c-base);
  }
  .leave:hover {
    filter: brightness(1.1);
  }
  .status {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
  }
  .signal {
    width: 34px;
    height: 34px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    color: var(--c-foam);
  }
  .signal.idle {
    color: var(--c-muted);
  }
  .where {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: 0 var(--gap-sm);
    /* Two lines as tall as the buttons beside them. */
    line-height: 17px;
  }
  .where span {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .small {
    width: 34px;
    height: 34px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .small:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .small.off {
    color: var(--c-love);
  }
  .small:disabled {
    cursor: default;
  }
</style>
