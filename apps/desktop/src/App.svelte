<script lang="ts">
  /**
   * The main window: our own title bar; the groups on the left (the profile picture on
   * top); the group's channels (or the chats list); while in a voice channel, the call
   * widget under both; the chat or voice channel in the middle; the members on the right,
   * and under them the Studio's panel while that plugin is on. Launching the Studio
   * slides the groups away to the left as the channel panel (empty for now) widens into
   * their room, and puts the Studio where the chat was: the chat closes upward off the
   * Studio's preview, which is behind it by then. Closing it runs that backward.
   * The stage of the voice channel one is in stays for as long as the call does, shown or
   * not: what is watched there (pop-out players too) goes on playing while a chat or
   * another group is open. The top bar's middle says how long the Studio has been live or
   * recording. The column edges can be dragged; the members' column, dragged narrower
   * than its least width, snaps to one that shows only the pictures; in a narrow window
   * it shows only the pictures by itself, and the channel panel gives way before the chat
   * does. The window is resized by its edges. A POP window (`?view=pop&sub=<n>`) loads this same page
   * and shows only the player.
   */
  import { onDestroy, onMount, untrack } from 'svelte';
  import { transfers } from './lib/transfers.svelte';
  import { cubicOut } from 'svelte/easing';
  import { slide } from 'svelte/transition';
  import { isTauri } from '@tauri-apps/api/core';
  import { LogicalSize } from '@tauri-apps/api/dpi';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { listen } from '@tauri-apps/api/event';
  import { app } from './lib/app.svelte';
  import { pattern } from './lib/pattern.svelte';
  import PatternBackdrop from './components/PatternBackdrop.svelte';
  import Notices from './components/Notices.svelte';
  import { gameApps } from './lib/gameApps.svelte';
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
  import { onChat, onSocial } from './lib/social';
  import { alert, joinedVoice, mentions, ring } from './lib/alerts';
  import { showCallButtons, watchCallButtons } from './lib/thumbbar';
  import { keepAwake } from './lib/awake';

  /** How old a message may be and still sound as a mention. */
  const MENTION_FRESH_MS = 2 * 60_000;
  import { sameSource, type CameraInfo, type SourceRef } from './lib/studio';
  import AddGroup from './components/AddGroup.svelte';
  import CallWidget from './components/CallWidget.svelte';
  import DevicePrompt from './components/DevicePrompt.svelte';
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
  import ResizeEdges from './components/ResizeEdges.svelte';
  import SettingsWindow from './components/settings/SettingsWindow.svelte';
  import SoundDock from './components/sounds/SoundDock.svelte';
  import TitleBar from './components/TitleBar.svelte';
  import TunnelWindow from './components/TunnelWindow.svelte';
  import CameraPreview from './components/voice/CameraPreview.svelte';
  import GameAppView from './components/voice/GameAppView.svelte';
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
  import OverlayWindow from './screens/OverlayWindow.svelte';
  import GameOverlay from './components/voice/GameOverlay.svelte';
  import { gameShare } from './lib/gameShare.svelte';
  import { hostOverlay } from './lib/gameOverlayHost.svelte';
  import { setVoiceVolume } from './lib/gameView.svelte';
  import { combination, hotkeys } from './lib/hotkeys.svelte';

  const params = new URLSearchParams(window.location.search);
  const view = params.get('view');
  const popSub = Number(params.get('sub') ?? 0);

  const WIDTHS_KEY = 'aw.columns';
  let share = $state<null | 'screen' | 'camera'>(null);
  /** The game share window is open. */
  let gamePicker = $state(false);
  /** The camera button's camera, shown live before it is shared. */
  let camPreview = $state<CameraInfo | null>(null);
  let soundOpen = $state(false);
  /** The call panel, which the sound board floats over. */
  let callPanel = $state<HTMLDivElement>();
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
  const STUDIO_NARROWEST = NARROWEST + 70;
  /** How the call panel comes and goes: up from the bottom, as the Studio's panels do. */
  const RISE = { duration: 260, easing: cubicOut };
  /**
   * How what the Studio takes the place of (the chat) leaves and comes back: over its
   * whole height, in the time and at the pace everything else in the Studio's opening
   * takes (`RISE`), so all of it ends together. Leaving, its bottom edge goes up to the
   * top, off the preview behind it; coming back, it comes down over the preview, which is
   * there for as long as the Studio's panels take to sink.
   */
  const fold = (_: Element) => ({ ...RISE, css: (t: number) => `height: ${t * 100}%; overflow: hidden; z-index: 2;` });

  /** The members' column showing only their pictures: a picture, the row around it and the panel's edge. */
  const COMPACT = 56;
  /** Dragged narrower than this, the members' column snaps to that; wider, back to its least width. */
  const SNAP = (NARROWEST + COMPACT) / 2;

  /** `studio`: the left panel's width while the Studio is open (it has the groups' place too).
   *  `compact`: the members' column shows only pictures. */
  function loadWidths(): { left: number; right: number; studio: number; compact: boolean } {
    const usual = { left: 410, right: 330, studio: 494, compact: false };
    try {
      const kept = { ...usual, ...JSON.parse(localStorage.getItem(WIDTHS_KEY) ?? '{}') };
      return { ...kept, studio: Math.max(STUDIO_NARROWEST, kept.studio) };
    } catch {
      return usual;
    }
  }
  // After everything it reads is there: read before `STUDIO_NARROWEST` was, it failed and the widths kept were never used.
  let widths = $state(loadWidths());
  // ---- The window's width: what the columns get of it

  /** The groups' column (`--rail`), the space at the window's two sides and between two columns (`--gap`). */
  const RAIL = 70;
  const GAP = 8;
  /** The least the chat gets, and the least the Studio's middle does. */
  const CHAT = 320;
  const STUDIO_MIDDLE = 480;
  /** Narrower than this, the members' column shows only pictures, to leave the chat its room. */
  const AUTO_COMPACT = 1100;
  /** The narrowest the window gets: as it is, and with the Studio open. */
  const WINDOW_MIN = { width: 720, height: 560 };
  const STUDIO_MIN = { width: 1100, height: 560 };

  let winW = $state(window.innerWidth);
  /** The window is being resized: the columns follow at once, not eased. */
  let sizing = $state(false);
  let sizingTimer: ReturnType<typeof setTimeout> | undefined;
  function resized() {
    winW = window.innerWidth;
    sizing = true;
    clearTimeout(sizingTimer);
    sizingTimer = setTimeout(() => (sizing = false), 200);
  }

  /** Only the members' pictures; the Studio's live chat is never that narrow. */
  const compact = $derived((widths.compact || winW < AUTO_COMPACT) && !app.studio);
  /** The columns as they are drawn: the widths asked for, as far as the window has room for them. */
  const shown = $derived.by(() => {
    const between = showRight ? 2 * GAP : GAP;
    if (app.studio) {
      const right = Math.min(widths.right, Math.max(NARROWEST, winW - 2 * GAP - between - STUDIO_NARROWEST - STUDIO_MIDDLE));
      const studio = Math.min(widths.studio, Math.max(STUDIO_NARROWEST, winW - 2 * GAP - between - right - STUDIO_MIDDLE));
      return { left: widths.left, right, studio };
    }
    const right = !showRight ? 0 : compact ? COMPACT : widths.right;
    const left = Math.min(widths.left, Math.max(NARROWEST, winW - 2 * GAP - RAIL - between - right - CHAT));
    return { left, right, studio: widths.studio };
  });

  // The Studio needs a wider window than the chat does: the window is not let narrower
  // while it is open, and is widened if it is.
  $effect(() => {
    const least = app.studio ? STUDIO_MIN : WINDOW_MIN;
    if (!isTauri() || view) return;
    const win = getCurrentWindow();
    void win.setMinSize(new LogicalSize(least.width, least.height)).catch(() => {});
    if (untrack(() => window.innerWidth) < least.width) void win.setSize(new LogicalSize(least.width, window.innerHeight)).catch(() => {});
  });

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
      app.fail(e instanceof Error ? e.message : String(e));
      return false;
    }
  }

  /** A friend calling us (in our two-person call room, and we are not in it). */
  const calling = $derived(app.calling);

  // The ringer, for as long as someone calls (the main window only).
  $effect(() => {
    if (!view) ring(calling.map((c) => c.id));
  });

  /** The friend requests that were here at the last look (null before the first). */
  let requestsSeen: Set<string> | null = null;
  // A friend request that was not here before: the friend alert.
  $effect(() => {
    const s = app.social;
    if (view || !s) return;
    const now = new Set(s.requests.filter((r) => !r.outgoing).map((r) => r.id));
    if (requestsSeen && [...now].some((id) => !requestsSeen!.has(id))) alert('friend-alert');
    requestsSeen = now;
  });

  /** The voice chat we were in at the last look, and who else was in it. */
  let callSeen: string | null = null;
  let callers = new Set<string>();
  // Someone came into the voice chat we are in, or left it. Not our own coming and going.
  $effect(() => {
    if (view) return;
    const me = app.me;
    const room = me?.voice ?? null;
    const there = room ? app.inVoice(room).filter((p) => p.id !== me!.id) : [];
    const now = new Set(there.map((p) => p.id));
    if (room && room === callSeen) {
      // Their intro, if they have one and it is heard here; the join sound otherwise.
      for (const p of there) if (!callers.has(p.id)) joinedVoice(p.id, !!p.intro);
      if ([...callers].some((id) => !now.has(id))) alert('voice-chat-leave');
    }
    callSeen = room;
    callers = now;
  });

  // The call's controls under the window's preview in the taskbar.
  $effect(() => {
    if (view) return;
    const me = app.me;
    showCallButtons({ inCall: !!me?.voice, muted: !!me?.muted, deafened: !!me?.deafened });
  });

  // Hosting a game share with someone switched on to play: this PC's own keyboard and
  // mouse may be still for hours (a controller does not count for Windows), so the display
  // stays on, as it does for the people playing (`StreamView`).
  const hosting = Symbol('game share');
  $effect(() => {
    if (view || !gameShare.mine || !Object.keys(gameShare.mine.on).length) return;
    keepAwake(hosting, true);
    return () => keepAwake(hosting, false);
  });

  onMount(async () => {
    if (view) return;
    transfers.start();
    hostOverlay.start();
    await app.refresh();
    // The page started again while the app ran on: the others still see us in the call
    // we were in, and there is no call here. They are told we left.
    if (app.me?.voice) await app.leaveVoice().catch(() => {});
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
    offs.push(await watchCallButtons({ leave: () => void app.leaveVoice(), mute: () => void app.toggleMute(), deafen: () => void app.toggleDeafen() }));
    // A message from someone else with our name after an `@`. Not one that comes with a
    // room's history, nor one written a while ago that waited for us: sounding for those
    // would ring for something said hours ago.
    offs.push(
      await onChat((_, m, old) => {
        const me = app.me;
        if (old) return;
        if (!me || m.author === me.id || (m.body.type !== 'text' && m.body.type !== 'files')) return;
        if (Date.now() - m.ts > MENTION_FRESH_MS) return;
        if (mentions(m.body.text ?? '', me.name)) alert('mention');
      }),
    );
    if (isTauri()) offs.push(await listen('node', () => void app.refresh()));
    if (isTauri()) offs.push(await listen<string>('toast', (e) => app.say(e.payload)));
    // What the back end saw fail on this PC: it stays until it is closed.
    if (isTauri()) offs.push(await listen<string>('failure', (e) => app.fail(e.payload, { stay: true })));
    // The network went away or came back: said while in a call, which is what it cuts.
    if (isTauri())
      offs.push(
        await listen<boolean>('network', (e) => {
          if (e.payload) app.clear('network');
          else if (app.me?.voice) app.fail('The network connection was lost.', { stay: true, key: 'network' });
        }),
      );
    timer = setInterval(() => void app.refresh(), 5000);
  });

  onDestroy(() => {
    offs.forEach((o) => o());
    ring([]);
    if (timer) clearInterval(timer);
  });

  function dragEdge(e: PointerEvent, side: 'left' | 'right') {
    const start = e.clientX;
    // The left panel has a width of its own while the Studio is open.
    const key = side === 'left' && app.studio ? 'studio' : side;
    const members = side === 'right' && !app.studio;
    const from = members && compact ? COMPACT : shown[key];
    // The edge keeps the pointer for the whole drag. Without that a game's frame (or
    // any other page within this one) the pointer crosses takes the moves and the
    // release: the column stopped following and the drag never ended.
    const edge = e.currentTarget as HTMLElement;
    edge.setPointerCapture(e.pointerId);
    resizing = true;
    const move = (ev: PointerEvent) => {
      const d = ev.clientX - start;
      const to = side === 'left' ? from + d : from - d;
      // The members' column snaps between only pictures and its least width; the width it had is kept for when it is let out again.
      if (members && to < SNAP) return void (widths = { ...widths, compact: true });
      widths = { ...widths, ...(members ? { compact: false } : {}), [key]: Math.min(key === 'studio' ? 644 : 560, Math.max(key === 'studio' ? STUDIO_NARROWEST : NARROWEST, to)) };
    };
    // Ends with the release, and with anything else that takes the pointer away.
    const up = () => {
      resizing = false;
      edge.removeEventListener('pointermove', move);
      edge.removeEventListener('lostpointercapture', up);
      try {
        localStorage.setItem(WIDTHS_KEY, JSON.stringify(widths));
      } catch {
        /* not kept */
      }
    };
    edge.addEventListener('pointermove', move);
    edge.addEventListener('lostpointercapture', up);
  }
</script>

<svelte:window
  oncontextmenu={(e) => contextMenu.fallback(e)}
  onresize={resized}
  onkeydown={(e) => {
    if (view) return;
    // In the app the host's overlay key comes from Windows itself; a plain browser has only this.
    if (!isTauri() && gameShare.mine && !e.repeat && combination(e) === (hotkeys.keys('gameOverlay') || 'Ctrl+Shift+G')) return e.preventDefault(), hostOverlay.toggle();
    hotkey(e, { share: () => (share = 'screen'), busy: !!share || !!camPreview });
  }}
/>

{#if contextMenu.current}
  <Menu {...contextMenu.current} onclose={() => contextMenu.close()} />
{/if}

{#if view === 'pop'}
  <Pop sub={popSub} />
{:else if view === 'overlay'}
  <OverlayWindow />
{:else}
  <ResizeEdges />
  {#if pattern.settings.on}<PatternBackdrop />{/if}
  <div class="window">
    <TitleBar>
      {#snippet middle()}<StudioTimers />{/snippet}
    </TitleBar>
    <main style:--left="{shown.left}px" style:--right="{shown.right}px" style:--studio-left="{shown.studio}px" class:no-members={!showRight} class:studio={app.studio} class:resizing={resizing || sizing}>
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
      <!-- A new microphone or new speakers, asked about over the foot of the left column. -->
      <div class="device-asks"><DevicePrompt /></div>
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
        {#if app.studio}<StudioView />{/if}
        <!-- What the Studio takes the place of. As the Studio opens it closes upward off
             the preview behind it, in one motion; as the Studio closes it comes back down
             over it (`fold`). So neither is swapped for the other at once. -->
        {#if !app.studio}
          <div class="cover" transition:fold>
            {#if stageShown}
              <!-- The stage above. -->
            {:else if app.room && isVoiceRoom}
              {#key app.room}<VoiceStage room={app.room} />{/key}
            {:else if app.room}
              <ChatView room={app.room} dropsTaken={soundOpen || !!share || (!!gameApps.current && gameApps.shown)} />
            {:else}
              <div class="empty">
                <Icon name="anchor-watch-logo" size={80} />
                <p>{app.social?.groups.length ? 'Pick a channel.' : 'Make a group with + on the left, or add a friend from your profile picture.'}</p>
              </div>
            {/if}
          </div>
        {/if}
        <!-- The call's widgets, over the chat or the stage, whichever shows. -->
        {#if !app.studio && (stageShown || app.room)}<WidgetLayer />{/if}
        <!-- A plugin's game this PC is in, over all of that until it is put away. -->
        <GameAppView />
      </div>
      {#if showRight}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="edge right-edge" onpointerdown={(e) => dragEdge(e, 'right')}></div>
        <div class="right">
          {#if app.studio}<LiveChat />{:else}<MemberList {compact} />{/if}
          {#if plugins.has('studio')}<StudioLauncher {compact} />{/if}
        </div>
      {/if}
    </main>
  </div>

  {#each calling as f (f.id)}
    <div class="call-banner" role="alert">
      <span><b>{f.nickname || f.name}</b> is calling you</span>
      <button class="btn primary" onclick={() => f.room && app.joinVoice(f.room)}>Join</button>
      <button class="btn" onclick={() => app.ignoreCall(f.id)}>Ignore</button>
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

  <!-- A plain browser has no window to put over a game: the host's overlay shows here. -->
  {#if !isTauri() && hostOverlay.open && hostOverlay.view}
    {@const shown = hostOverlay.view}
    <div class="host-overlay">
      <GameOverlay
        title={shown.title}
        status={shown.status}
        players={shown.players}
        controller={shown.controller}
        single={shown.single}
        host
        voices={shown.voices}
        keys={hotkeys.keys('gameOverlay') || 'Ctrl+Shift+G'}
        onvolume={setVoiceVolume}
        onset={(peer, device, on) => void gameShare.set(peer, device, on)}
        onmove={(peer, onto) => gameShare.move(peer, onto)}
        onclose={() => hostOverlay.show(false)}
        onstop={() => hostOverlay.act({ t: 'stop' })}
      />
    </div>
  {/if}

  <Notices />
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
    --rail: 70px;
    --studio-ms: 260ms;
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: var(--rail) var(--left) var(--gap) minmax(320px, 1fr) var(--gap) var(--right);
    grid-template-rows: minmax(0, 1fr) auto;
    /* The same space at the window's sides and bottom as between two panels. */
    padding: var(--step) var(--gap) var(--gap);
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
    /* The profile menu opens over the groups with its picture on the one here, and its
       own edge a gap from the window's: so the picture is a step further in than that
       (and each icon has 4px of its own around it). */
    margin: 0 0 0 calc(var(--step) - 3px);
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
    /* The icons end 4px before this column starts. */
    margin-left: calc(var(--gap) - 4px);
    transition: margin-left var(--studio-ms) cubic-bezier(0.33, 1, 0.68, 1);
  }
  /* Its left edge where the call panel's is. */
  main.studio .left {
    margin-left: 0;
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
    margin: var(--gap) 0 0;
  }
  /* Over the foot of the left column, just above the call's panel. */
  .device-asks {
    grid-area: 1 / 1 / 2 / 3;
    align-self: end;
    z-index: 3;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    margin: var(--gap);
    pointer-events: none;
  }
  .device-asks > :global(*) {
    pointer-events: auto;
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
  /* What the Studio takes the place of, held from the top so it closes upward. It takes
     no pointer itself (the stage may show through it): what is in it does. */
  .cover {
    align-self: start;
    height: 100%;
    display: grid;
    grid-template: minmax(0, 1fr) / minmax(0, 1fr);
    pointer-events: none;
  }
  .cover > :global(*) {
    min-width: 0;
    min-height: 0;
    pointer-events: auto;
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
  /* While a column's edge is dragged (or the window sized), a page within this one, such
     as a game's frame, takes no pointer: the drag stopped where the pointer came on it. */
  main.resizing :global(iframe) {
    pointer-events: none;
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
    gap: var(--step);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    color: var(--c-muted);
  }
  .host-overlay {
    position: fixed;
    inset: 0;
    z-index: 95;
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
    padding: var(--pad-1) var(--pad-1) var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--c-iris);
    border-radius: var(--r-md);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
</style>
