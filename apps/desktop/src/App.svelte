<script lang="ts">
  /**
   * The main window: our own title bar; the groups on the left (the profile picture on
   * top); the group's channels (or the chats list); while in a voice channel, the call
   * widget under both; the chat or voice channel in the middle; the members on the right,
   * and under them the Studio's panel while that plugin is on. Launching the Studio
   * slides the groups away to the left as the channel panel (empty for now) widens into
   * their room, and puts the Studio where the chat was; closing it runs that backward.
   * The stage of the voice channel one is in stays for as long as the call does, shown or
   * not: what is watched there (pop-out players too) goes on playing while a chat or
   * another group is open. The top bar's middle says how long the Studio has been live or
   * recording. The column edges can be dragged. A POP window (`?view=pop&sub=<n>`) loads this same page
   * and shows only the player.
   */
  import { onDestroy, onMount, untrack } from 'svelte';
  import { cubicOut } from 'svelte/easing';
  import { slide } from 'svelte/transition';
  import { isTauri } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { app } from './lib/app.svelte';
  import { hotkey } from './lib/hotkeys.svelte';
  import { contextMenu } from './lib/menu.svelte';
  import Menu from './components/Menu.svelte';
  import { sounding } from './lib/sounding.svelte';
  import { uiReady } from './lib/backend';
  import { startRtc, voice } from './lib/rtc';
  import { savedQuality, shareSources } from './lib/share';
  import { plugins } from './lib/plugins.svelte';
  import { shares } from './lib/plugin-share.svelte';
  // Widgets as Studio layers: painted for the back end while a scene shows one.
  import './lib/widget/studio-feed';
  import { onSocial } from './lib/social';
  import { sameSource, type CameraInfo, type SourceRef } from './lib/studio';
  import AddGroup from './components/AddGroup.svelte';
  import CallWidget from './components/CallWidget.svelte';
  import ChannelPanel from './components/ChannelPanel.svelte';
  import ChatView from './components/chat/ChatView.svelte';
  import WidgetLayer from './components/widget/WidgetLayer.svelte';
  import ClipBrowser from './components/ClipBrowser.svelte';
  import GroupLog from './components/GroupLog.svelte';
  import GroupIconWindow from './components/GroupIconWindow.svelte';
  import GroupOptions from './components/GroupOptions.svelte';
  import GroupRail from './components/GroupRail.svelte';
  import Icon from './components/Icon.svelte';
  import InviteDialog from './components/InviteDialog.svelte';
  import MemberCard from './components/MemberCard.svelte';
  import MemberList from './components/MemberList.svelte';
  import ProfileMenu from './components/ProfileMenu.svelte';
  import SettingsWindow from './components/settings/SettingsWindow.svelte';
  import SoundDock from './components/sounds/SoundDock.svelte';
  import TitleBar from './components/TitleBar.svelte';
  import TunnelWindow from './components/TunnelWindow.svelte';
  import CameraPreview from './components/voice/CameraPreview.svelte';
  import GameSharePicker from './components/voice/GameSharePicker.svelte';
  import SourcePicker from './components/voice/SourcePicker.svelte';
  import LiveChat from './components/studio/LiveChat.svelte';
  import StudioClip from './components/studio/StudioClip.svelte';
  import StudioLauncher from './components/studio/StudioLauncher.svelte';
  import StudioTimers from './components/studio/StudioTimers.svelte';
  import StudioWidgets from './components/studio/StudioWidgets.svelte';
  import StudioView from './components/studio/StudioView.svelte';
  import VoiceStage from './components/voice/VoiceStage.svelte';
  import Pop from './screens/Pop.svelte';

  const params = new URLSearchParams(window.location.search);
  const view = params.get('view');
  const popSub = Number(params.get('sub') ?? 0);

  const WIDTHS_KEY = 'aw.columns';
  let widths = $state(loadWidths());
  let share = $state<null | 'screen' | 'camera'>(null);
  /** The game share window is open. */
  let gamePicker = $state(false);
  /** The camera button's camera, shown live before it is shared. */
  let camPreview = $state<CameraInfo | null>(null);
  let soundOpen = $state(false);
  /** The call panel, which the sound board floats over. */
  let callPanel = $state<HTMLDivElement>();
  let ignoredCalls = $state<string[]>([]);
  /** A column edge is being dragged: the columns follow the pointer, not eased. */
  let resizing = $state(false);
  // A plugin turned off (or a part that can no longer work here): its shares stop.
  $effect(() => {
    void plugins.installed;
    shares.check();
  });
  /** The right column: the members (or, in the Studio, the live chat) and the Studio panel. */
  const showRight = $derived(!!app.currentGroup || app.studio);
  const offs: (() => void)[] = [];
  let timer: ReturnType<typeof setInterval> | null = null;

  /** The narrowest the channel panel gets. */
  const NARROWEST = 240;
  /** In the Studio the left panel has the groups' column too, and is never narrower than
   *  the two were together: the call panel under them keeps the room its buttons need. */
  const STUDIO_NARROWEST = NARROWEST + 84;
  /** How the call panel comes and goes: up from the bottom, as the Studio's panels do. */
  const RISE = { duration: 260, easing: cubicOut };

  /** `studio`: the left panel's width while the Studio is open (it has the groups' place too). */
  function loadWidths(): { left: number; right: number; studio: number } {
    const usual = { left: 410, right: 330, studio: 494 };
    try {
      const kept = { ...usual, ...JSON.parse(localStorage.getItem(WIDTHS_KEY) ?? '{}') };
      return { ...kept, studio: Math.max(STUDIO_NARROWEST, kept.studio) };
    } catch {
      return usual;
    }
  }

  // The sound board button in the call widget opens the pop-up.
  $effect(() => {
    if (app.popup?.kind === 'soundboard') {
      soundOpen = !untrack(() => soundOpen);
      app.popup = null;
    }
  });

  const isVoiceRoom = $derived.by(() => {
    const r = app.room;
    if (!r) return false;
    if (r.startsWith('dm/')) return app.me?.voice === r;
    return app.currentGroup?.channels.find((c) => c.room === r)?.kind === 'voice';
  });

  /** Whether `r` is shown as a stage: a group's voice channel, or the call we are in with a friend. */
  function isStage(r: string | null | undefined): r is string {
    if (!r) return false;
    if (r.startsWith('dm/')) return app.me?.voice === r;
    return !!app.social?.groups.some((g) => g.channels.some((c) => c.room === r && c.kind === 'voice'));
  }
  /** The voice channel we are in: its stage stays while the call does. */
  const stageRoom = $derived(isStage(app.me?.voice) ? app.me!.voice! : null);
  const stageShown = $derived(!!stageRoom && !app.studio && app.room === stageRoom);

  // A camera's preview belongs to the call it would be shared in.
  $effect(() => {
    if (!app.me?.voice) camPreview = null;
  });

  /** Go live from the camera button's preview: the camera joins what is shared. */
  async function shareCamera(c: CameraInfo): Promise<boolean> {
    const room = app.me?.voice;
    if (!room) return false;
    const cam: SourceRef = { kind: 'camera', id: c.id, name: c.name };
    try {
      await app.updateSharing();
      const now = app.sharing.filter((s) => !sameSource(s, cam));
      await shareSources(room, [...now, cam], now.length ? undefined : savedQuality());
      await app.refresh();
      await app.updateSharing();
      return true;
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
      return false;
    }
  }

  /** A friend calling us (in our two-person call room, and we are not in it). */
  const calling = $derived(
    (app.social?.friends ?? []).filter((f) => f.room && f.voice === f.room && f.state !== 'offline' && app.me?.voice !== f.room && !ignoredCalls.includes(f.id)),
  );

  onMount(async () => {
    if (view) return;
    await app.refresh();
    if (isTauri()) await uiReady();
    await app.syncMute();
    if (app.me) offs.push(await startRtc(app.me.id, (peer, room) => app.mayConnect(peer, room)));
    voice.onlinks = () => app.linksChanged();
    voice.onspeaking = (ids) => (app.speaking = [...ids]);
    voice.onmusic = (m) => {
      app.music = Object.fromEntries(m);
      // The app closed, or its capture stopped by itself.
      if (!voice.sharedApp) {
        if (app.sharedPlugin) shares.release(app.sharedPlugin, 'call');
        app.sharedAudio = app.sharedAudioPid = app.sharedPlugin = null;
      }
    };
    shares.nameOf = (id) => app.person(id)?.name ?? 'Someone';
    sounding.me = app.me?.id ?? '';
    offs.push(await onSocial(() => void app.refresh()));
    if (isTauri()) offs.push(await listen('node', () => void app.refresh()));
    if (isTauri()) offs.push(await listen<string>('toast', (e) => app.say(e.payload)));
    timer = setInterval(() => void app.refresh(), 5000);
  });

  onDestroy(() => {
    offs.forEach((o) => o());
    if (timer) clearInterval(timer);
  });

  function dragEdge(e: PointerEvent, side: 'left' | 'right') {
    const start = e.clientX;
    // The left panel has a width of its own while the Studio is open.
    const key = side === 'left' && app.studio ? 'studio' : side;
    const from = widths[key];
    resizing = true;
    const move = (ev: PointerEvent) => {
      const d = ev.clientX - start;
      widths = { ...widths, [key]: Math.min(key === 'studio' ? 644 : 560, Math.max(key === 'studio' ? STUDIO_NARROWEST : NARROWEST, side === 'left' ? from + d : from - d)) };
    };
    const up = () => {
      resizing = false;
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      try {
        localStorage.setItem(WIDTHS_KEY, JSON.stringify(widths));
      } catch {
        /* not kept */
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }
</script>

<svelte:window oncontextmenu={(e) => contextMenu.fallback(e)} onkeydown={(e) => view !== 'pop' && hotkey(e, { share: () => (share = 'screen'), busy: !!share || !!camPreview })} />

{#if contextMenu.current}
  <Menu {...contextMenu.current} onclose={() => contextMenu.close()} />
{/if}

{#if view === 'pop'}
  <Pop sub={popSub} />
{:else}
  <div class="window">
    <TitleBar>
      {#snippet middle()}<StudioTimers />{/snippet}
    </TitleBar>
    <main style:--left="{widths.left}px" style:--right="{widths.right}px" style:--studio-left="{widths.studio}px" class:no-members={!showRight} class:studio={app.studio} class:resizing>
      <GroupRail />
      <div class="left">
        {#if app.studio}
          <!-- The Studio's own panel: one of the two its widgets are arranged in (the other
               is under the preview once that is put away). -->
          <section class="blank"><StudioWidgets panel="left" /></section>
        {:else}
          <ChannelPanel />
        {/if}
      </div>
      <!-- In a call. In the Studio without one only while the mute is the Studio's
           microphone's too (Settings, Studio, Audio): otherwise there is nothing for it to do. -->
      {#if app.me?.voice || (app.studio && app.linkMute)}
        <div class="call" bind:this={callPanel} transition:slide={RISE}>
          <CallWidget onshare={() => (share = 'screen')} ongame={() => (gamePicker = true)} oncamera={(only) => (only ? (camPreview = only) : (share = 'camera'))} />
        </div>
      {/if}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="edge left-edge" onpointerdown={(e) => dragEdge(e, 'left')}></div>
      <div class="center">
        {#if stageRoom}
          <div class="stage-kept" class:away={!stageShown}>
            {#key stageRoom}<VoiceStage room={stageRoom} shown={stageShown} />{/key}
          </div>
        {/if}
        {#if app.studio}
          <StudioView />
        {:else if stageShown}
          <!-- The stage above. -->
        {:else if app.room && isVoiceRoom}
          {#key app.room}<VoiceStage room={app.room} />{/key}
        {:else if app.room}
          <ChatView room={app.room} dropsTaken={soundOpen || !!share} />
        {:else}
          <div class="empty">
            <Icon name="anchor-watch-logo" size={80} />
            <p>{app.social?.groups.length ? 'Pick a channel.' : 'Make a group with + on the left, or add a friend from your profile picture.'}</p>
          </div>
        {/if}
        <!-- The call's widgets, over the chat or the stage, whichever shows. -->
        {#if !app.studio && (stageShown || app.room)}<WidgetLayer />{/if}
      </div>
      {#if showRight}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="edge right-edge" onpointerdown={(e) => dragEdge(e, 'right')}></div>
        <div class="right">
          {#if app.studio}<LiveChat />{:else}<MemberList />{/if}
          {#if plugins.has('studio')}<StudioLauncher />{/if}
        </div>
      {/if}
    </main>
  </div>

  {#each calling as f (f.id)}
    <div class="call-banner" role="alert">
      <span><b>{f.nickname || f.name}</b> is calling you</span>
      <button class="btn primary" onclick={() => f.room && app.joinVoice(f.room)}>Join</button>
      <button class="btn" onclick={() => (ignoredCalls = [...ignoredCalls, f.id])}>Ignore</button>
    </div>
  {/each}

  {#if app.popup?.kind === 'profile'}<ProfileMenu />{/if}
  {#if app.popup?.kind === 'settings'}<SettingsWindow tab={app.popup.tab} />{/if}
  {#if app.popup?.kind === 'groupOptions'}<GroupOptions />{/if}
  {#if app.popup?.kind === 'groupIcon'}<GroupIconWindow group={app.popup.group} />{/if}
  {#if app.popup?.kind === 'groupLog'}<GroupLog group={app.popup.group} />{/if}
  {#if app.popup?.kind === 'tunnel'}<TunnelWindow />{/if}
  {#if app.popup?.kind === 'addGroup'}<AddGroup />{/if}
  {#if app.popup?.kind === 'invite' && app.popup.group}<InviteDialog group={app.popup.group} />{/if}
  {#if app.popup?.kind === 'member'}<MemberCard id={app.popup.id} group={app.popup.group} top={app.popup.top} />{/if}
  {#if app.popup?.kind === 'clips'}<ClipBrowser group={app.popup.group} />{/if}
  {#if app.popup?.kind === 'studioClip'}<StudioClip />{/if}
  {#if share}<SourcePicker mode={share} onclose={() => (share = null)} />{/if}
  {#if gamePicker && app.me?.voice}<GameSharePicker onclose={() => (gamePicker = false)} />{/if}
  {#if camPreview}
    {@const cam = camPreview}
    <CameraPreview camera={cam} golive={() => shareCamera(cam)} onclose={() => (camPreview = null)} />
  {/if}
  <SoundDock bind:open={soundOpen} anchor={callPanel} />

  {#if app.toast}
    <div class="toast" role="status">{app.toast}</div>
  {/if}
{/if}

<style>
  .window {
    display: flex;
    flex-direction: column;
    height: 100vh;
    background: var(--c-surface);
  }
  main {
    /* The groups' column, and how long the Studio takes to open or close: the groups,
       the channel panel and the Studio's own panels all move in this time. */
    --rail: 84px;
    --studio-ms: 260ms;
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: var(--rail) var(--left) var(--gap) minmax(320px, 1fr) var(--gap) var(--right);
    grid-template-rows: minmax(0, 1fr) auto;
    padding: 9px 16px 16px 4px;
    transition: grid-template-columns var(--studio-ms) cubic-bezier(0.33, 1, 0.68, 1);
  }
  main.no-members {
    grid-template-columns: var(--rail) var(--left) var(--gap) minmax(320px, 1fr);
  }
  /* In the Studio the groups' column closes and the channel panel's takes its width, so
     everything to their right stays where it is. */
  main.studio {
    grid-template-columns: 0px var(--studio-left) var(--gap) minmax(320px, 1fr) var(--gap) var(--right);
  }
  main > :global(.rail) {
    grid-area: 1 / 1;
    margin: 0px 0px 0px 18px;
    transition:
      transform var(--studio-ms) cubic-bezier(0.33, 1, 0.68, 1),
      opacity var(--studio-ms) ease,
      visibility 0s;
  }
  /* The groups leave to the left, at the pace the channel panel widens. Not seen and not
     reachable while away. */
  main.studio > :global(.rail) {
    transform: translateX(calc(-1 * var(--rail) - 4px));
    opacity: 0;
    visibility: hidden;
    transition:
      transform var(--studio-ms) cubic-bezier(0.33, 1, 0.68, 1),
      opacity var(--studio-ms) ease,
      visibility 0s var(--studio-ms);
  }
  .left {
    grid-area: 1 / 2;
    display: flex;
    flex-direction: column;
    min-height: 0;
    /* The rail ends 2px before this column starts. */
    margin-left: calc(var(--gap) - 2px);
    transition: margin-left var(--studio-ms) cubic-bezier(0.33, 1, 0.68, 1);
  }
  /* Its left edge where the call panel's is. */
  main.studio .left {
    margin-left: 9px;
  }
  .left > :global(:first-child) {
    flex: 1;
  }
  .blank {
    display: flex;
    min-height: 0;
    overflow: hidden;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  /* Under the group icons and the channels, as wide as both. */
  .call {
    grid-area: 2 / 1 / 3 / 3;
    margin: var(--gap) 0 0 9px;
  }
  .left-edge {
    grid-area: 1 / 3 / 3 / 4;
  }
  /* One cell that everything in the middle shares: while the Studio closes, it is still
     there (its panels sinking) over the chat that takes its place. */
  .center {
    grid-area: 1 / 4 / 3 / 5;
    position: relative;
    min-width: 0;
    min-height: 0;
    display: grid;
    grid-template: minmax(0, 1fr) / minmax(0, 1fr);
  }
  .center > :global(*) {
    grid-area: 1 / 1;
    min-width: 0;
    min-height: 0;
  }
  .center > :global(.studio) {
    z-index: 1;
  }
  /* The joined voice channel's stage: there for the whole call, seen only when open. */
  .stage-kept {
    height: 100%;
  }
  .stage-kept.away {
    display: none;
  }
  .right-edge {
    grid-area: 1 / 5 / 3 / 6;
  }
  .right {
    grid-area: 1 / 6 / 3 / 7;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    min-height: 0;
  }
  .right > :global(:first-child) {
    flex: 1;
    min-height: 0;
  }
  main.resizing {
    transition: none;
  }
  @media (prefers-reduced-motion: reduce) {
    main,
    main > :global(.rail),
    .left {
      transition: none;
    }
  }
  /* The gaps between the columns: dragged to resize, with nothing drawn in them. */
  .edge {
    cursor: col-resize;
  }
  .empty {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 12px;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    color: var(--c-muted);
  }
  .toast {
    position: fixed;
    left: 50%;
    bottom: 26px;
    transform: translateX(-50%);
    z-index: 100;
    max-width: min(640px, 90vw);
    padding: 10px 16px;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-overlay);
    box-shadow: 0 10px 30px #0009;
    user-select: text;
  }
  .call-banner {
    position: fixed;
    top: 44px;
    left: 50%;
    transform: translateX(-50%);
    z-index: 80;
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    padding: var(--pad-1) var(--pad-1) var(--pad-1) 14px;
    border: var(--border-w) solid var(--c-iris);
    border-radius: var(--r-md);
    background: var(--c-base);
    box-shadow: 0 10px 30px #0009;
  }
</style>
