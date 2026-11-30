<script lang="ts">
  /**
   * Every preference in one window: profile (picture, name), voice and video (the call's
   * devices; the tracks that go out with what is shared), the sound board, stickers, the
   * Studio (services and live chat, canvas, audio, output; only while its plugin is on),
   * LLMs, privacy, the system (theme, hot keys, network, plugins, reset), and who made the
   * app. A tab with parts lists them under it. A page has no title of its own: its tab
   * says what it is.
   */
  import { onMount } from 'svelte';
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { setDisplayName } from '../../lib/backend';
  import { contextMenu } from '../../lib/menu.svelte';
  import { plugins } from '../../lib/plugins.svelte';
  import { AVATAR, HEADER, toWebp } from '../../lib/picture';
  import { headerUrl, llmSettings, setAvatar, setHeader, setLlmKey, setLlmModel, setPresence, toBase64, unblockPerson, type LlmSettings } from '../../lib/social';
  import Avatar from '../Avatar.svelte';
  import Icon from '../Icon.svelte';
  import InviteList from '../InviteList.svelte';
  import RendezvousSetting from '../RendezvousSetting.svelte';
  import Secret from '../Secret.svelte';
  import SoundBoard from '../SoundBoard.svelte';
  import HotkeysPage from './HotkeysPage.svelte';
  import InternetSetting from './InternetSetting.svelte';
  import PluginsPage from './PluginsPage.svelte';
  import ResetOptions from './ResetOptions.svelte';
  import StickerPage from './StickerPage.svelte';
  import StudioPage from './StudioPage.svelte';
  import ThemePage from './ThemePage.svelte';
  import VideoPage from './VideoPage.svelte';
  import VoicePage from './VoicePage.svelte';

  let { tab = 'profile' }: { tab?: string } = $props();

  /** Tabs, and the parts listed under some; a tab with parts opens its first. */
  const ALL_TABS: { id: string; label: string; parts?: [string, string][] }[] = [
    { id: 'profile', label: 'Profile' },
    { id: 'voice-video', label: 'Voice and Video', parts: [['voice', 'Voice'], ['video', 'Video']] },
    { id: 'sounds', label: 'Sound Board' },
    { id: 'stickers', label: 'Stickers' },
    { id: 'studio', label: 'Studio', parts: [['studio-connections', 'Connections'], ['studio-canvas', 'Canvas'], ['studio-audio', 'Audio'], ['studio-output', 'Output']] },
    { id: 'llm', label: 'LLM' },
    { id: 'system', label: 'System', parts: [['theme', 'Theme'], ['hotkeys', 'Hot keys'], ['network', 'Network'], ['plugins', 'Plugins']] },
    { id: 'privacy', label: 'Privacy' },
    { id: 'about', label: 'About' },
  ];
  /** The Studio's tab is there while its plugin is on. */
  const TABS = $derived(ALL_TABS.filter((t) => t.id !== 'studio' || plugins.has('studio')));
  // A tab with parts opens its first.
  // svelte-ignore state_referenced_locally
  let current = $state(ALL_TABS.find((t) => t.id === tab)?.parts?.[0][0] ?? tab);
  const parent = $derived(TABS.find((t) => t.id === current || t.parts?.some(([id]) => id === current))?.id);

  // Privacy: debug mode (`debuglog.rs`). On, everything the app says is kept in
  // debug.log in its data folder; turning it on restarts the app.
  let debugOn = $state(false);
  let debugBusy = $state(false);
  /** There is a log to show: the folder beside the bug opens it in File Explorer. */
  let debugLog = $state(false);
  if (isTauri()) {
    void invoke<boolean>('debug_mode').then((on) => (debugOn = on));
    void invoke<boolean>('debug_log_kept').then((kept) => (debugLog = kept));
  }

  function showDebugLog() {
    if (!isTauri()) return;
    void invoke('show_debug_log').catch((e) => app.say(e instanceof Error ? e.message : String(e)));
  }

  async function toggleDebug() {
    if (debugBusy) return;
    const on = !debugOn;
    if (!isTauri()) {
      debugOn = on;
      return;
    }
    debugBusy = true;
    try {
      await invoke('set_debug_mode', { on });
      debugOn = on;
      // Turning it on restarts the app: the button stays as it is until then.
      if (on) app.say('Restarting in debug mode…');
      else debugBusy = false;
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
      debugBusy = false;
    }
  }

  // Profile
  let name = $state(app.me?.name ?? '');

  async function saveName() {
    if (!name.trim() || name === app.me?.name) return;
    name = await setDisplayName(name.trim());
    await app.refresh();
  }

  /** A new profile picture or header: scaled down to fit and saved as WebP. */
  async function pickPicture(e: Event, what: 'picture' | 'header') {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    // So the same file can be chosen again (after Remove picture, say).
    input.value = '';
    if (!file) return;
    try {
      const webp = await toWebp(file, what === 'picture' ? AVATAR : HEADER);
      const base64 = toBase64(await webp.arrayBuffer());
      await (what === 'picture' ? setAvatar(base64) : setHeader(base64));
      await app.refresh();
    } catch (err) {
      app.say(err instanceof Error ? err.message : String(err));
    }
  }

  let pictureInput = $state<HTMLInputElement>();
  let headerInput = $state<HTMLInputElement>();

  function pictureMenu(e: MouseEvent) {
    // Not the header's menu too: the picture sits on the header.
    e.stopPropagation();
    contextMenu.open(e, [
      { label: 'Change picture', action: () => pictureInput?.click() },
      ...(app.me?.avatar ? [{ label: 'Remove picture', danger: true, action: () => void setAvatar(null).then(() => app.refresh()) }] : []),
    ]);
  }

  function headerMenu(e: MouseEvent) {
    contextMenu.open(e, [
      { label: 'Change header', action: () => headerInput?.click() },
      ...(app.me?.header ? [{ label: 'Remove header', danger: true, action: () => void setHeader(null).then(() => app.refresh()) }] : []),
    ]);
  }

  /** Our header, as others see it behind our card. */
  let header = $state<string | null>(null);
  $effect(() => {
    const me = app.me;
    let alive = true;
    void headerUrl(me?.id ?? '', me?.header).then((u) => alive && (header = u));
    return () => {
      alive = false;
    };
  });

  // LLMs
  let llm = $state<LlmSettings | null>(null);
  let claudeKey = $state('');
  let gptKey = $state('');

  async function saveKey(provider: 'claude' | 'gpt', key: string | null) {
    try {
      await setLlmKey(provider, key);
      llm = await llmSettings();
      if (provider === 'claude') claudeKey = '';
      else gptKey = '';
      app.say(key ? 'Key saved in Windows Credential Manager.' : 'Key removed.');
    } catch (e) {
      app.say(String(e));
    }
  }

  onMount(async () => (llm = await llmSettings()));

  const close = () => (app.popup = null);

  /** In the app, links open in the default browser. */
  function openLink(e: MouseEvent) {
    if (!isTauri()) return;
    e.preventDefault();
    void invoke('open_link', { url: (e.currentTarget as HTMLAnchorElement).href }).catch((err) => app.say(String(err)));
  }
</script>

<!-- Escape closes Settings, unless a menu or a window is open over it: then it closes that. -->
<svelte:window onkeydown={(e) => e.key === 'Escape' && !document.querySelector('[role="menu"], [data-over-settings]') && close()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={close}>
  <div class="window" role="dialog" tabindex="-1" aria-label="Settings" onclick={(e) => e.stopPropagation()}>
    <nav>
      <span class="title">Settings</span>
      {#each TABS as t (t.id)}
        <button class:on={parent === t.id && !t.parts} class:open={parent === t.id && !!t.parts} onclick={() => (current = t.parts ? t.parts[0][0] : t.id)}>{t.label}</button>
        {#if t.parts}
          <div class="parts">
            {#each t.parts as [id, label] (id)}
              <button class="part" class:on={current === id} onclick={() => (current = id)}>{label}</button>
            {/each}
          </div>
        {/if}
      {/each}
    </nav>
    <section class="body">

      {#if current === 'profile' && app.me}
        <label class="banner" aria-label="Change header" oncontextmenu={headerMenu}>
          {#if header}<img src={header} alt="" draggable="false" />{/if}
          <span class="edit"><Icon name="edit" size={30} /></span>
          <input type="file" accept="image/*" class="sr-only" aria-label="Change header" bind:this={headerInput} onchange={(e) => pickPicture(e, 'header')} />
        </label>
        <div class="profile">
          <label class="picture" aria-label="Change picture" oncontextmenu={pictureMenu}>
            <Avatar person={{ id: app.me.id, name: app.me.name, state: app.me.status, avatar: app.me.avatar }} size={110} />
            <span class="edit"><Icon name="edit" size={30} /></span>
            <input type="file" accept="image/*" class="sr-only" aria-label="Change picture" bind:this={pictureInput} onchange={(e) => pickPicture(e, 'picture')} />
          </label>
          <span class="pname">{app.me.name}</span>
        </div>
        <label class="lbl" for="name">Name</label>
        <input id="name" class="field" bind:value={name} maxlength="40" onblur={saveName} onkeydown={(e) => e.key === 'Enter' && saveName()} />
        <label class="lbl" for="status">Status</label>
        <select id="status" class="field" value={app.me.status} onchange={(e) => void setPresence({ status: (e.currentTarget as HTMLSelectElement).value as 'online' | 'away' }).then(() => app.refresh())}>
          <option value="online">Online</option>
          <option value="away">Away</option>
        </select>
        <div class="uid">
          <span class="lbl">UID</span>
          <Secret value={app.me.id} what="your UID" />
        </div>
        <hr />
        <h3>Invites</h3>
        <p class="muted">Friend codes work once and expire after 24 hours. Links expire after 7 days.</p>
        <InviteList empty="No active codes or links." />
      {:else if current === 'voice'}
        <VoicePage />
      {:else if current === 'video'}
        <VideoPage />
      {:else if current === 'llm'}
        {#if llm}
          <div class="llmrow">
            <span class="svcname">Claude</span>
            {#if llm.claude}
              <span class="ok grow">Connected</span>
              <button class="btn" onclick={() => saveKey('claude', null)}>Remove key</button>
            {:else}
              <input class="field grow" type="password" placeholder="Anthropic API key" bind:value={claudeKey} />
              <button class="btn primary" disabled={!claudeKey.trim()} onclick={() => saveKey('claude', claudeKey)}>Save</button>
            {/if}
          </div>
          <input class="field" value={llm.claudeModel} aria-label="Claude model" onchange={(e) => void setLlmModel('claude', (e.currentTarget as HTMLInputElement).value)} />
          <div class="llmrow">
            <span class="svcname">GPT</span>
            {#if llm.gpt}
              <span class="ok grow">Connected</span>
              <button class="btn" onclick={() => saveKey('gpt', null)}>Remove key</button>
            {:else}
              <input class="field grow" type="password" placeholder="OpenAI API key" bind:value={gptKey} />
              <button class="btn primary" disabled={!gptKey.trim()} onclick={() => saveKey('gpt', gptKey)}>Save</button>
            {/if}
          </div>
          <input class="field" value={llm.gptModel} aria-label="GPT model" onchange={(e) => void setLlmModel('gpt', (e.currentTarget as HTMLInputElement).value)} />
        {/if}
        <p class="muted bottom">Use <span class="llm-cmd">/claude</span> or <span class="llm-cmd">/gpt</span> in chat to talk to your bot of choice.</p>
      {:else if current.startsWith('studio-')}
        {#key current}<StudioPage section={current.slice(7) as 'connections' | 'canvas' | 'audio' | 'output'} />{/key}
      {:else if current === 'sounds'}
        <SoundBoard adding />
      {:else if current === 'stickers'}
        <StickerPage />
      {:else if current === 'network'}
        <InternetSetting />
        <RendezvousSetting intro="Optional: a server that lets viewers outside your network join your stream by its code." />
      {:else if current === 'privacy' && app.me}
        <p class="about top">Completely decentralized, your data is safely stored on your device</p>
        {#if app.social?.blocked.length}
          <h3>Blocked</h3>
          {#each app.social.blocked as b (b.id)}
            <div class="llmrow"><span class="grow sel">{b.id}</span><button class="btn" onclick={() => void unblockPerson(b.id).then(() => app.refresh())}>Unblock</button></div>
          {/each}
        {/if}
        <div class="resets"><ResetOptions /></div>
        <div class="debugrow">
          <button class="debug" class:on={debugOn} disabled={debugBusy} aria-label={debugOn ? 'Turn debug mode off' : 'Turn debug mode on (restarts the app)'} aria-pressed={debugOn} onclick={toggleDebug}>
            <Icon name={debugOn ? 'debug-off' : 'debug'} size={28} />
          </button>
          {#if debugLog}
            <button class="debug" aria-label="Show the debug log in its folder" onclick={showDebugLog}><Icon name="folder" size={28} /></button>
          {/if}
        </div>
      {:else if current === 'theme'}
        <ThemePage />
      {:else if current === 'hotkeys'}
        <HotkeysPage />
      {:else if current === 'plugins'}
        <PluginsPage />
      {:else if current === 'about'}
        <div class="aboutbox">
          <p class="about">Designed by Christopher Ionescu</p>
          <p class="about">Icons by <a href="https://lucide.dev/" target="_blank" rel="noreferrer" onclick={openLink}>Lucide</a></p>
        </div>
      {/if}
    </section>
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
    background: #000a;
  }
  .window {
    width: min(920px, 94vw);
    height: min(680px, 90vh);
    display: flex;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  nav {
    width: 210px;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow-y: auto;
    padding: var(--pad-2);
    background: var(--c-surface);
  }
  .title {
    font-size: var(--fs-lg);
    margin: 4px 8px 12px;
  }
  nav button {
    padding: 8px 12px;
    border: none;
    border-radius: var(--r-sm);
    background: none;
    text-align: left;
    color: var(--c-subtle);
  }
  nav button:hover,
  nav button.on {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  nav button.open {
    color: var(--c-text);
  }
  /* A tab's parts: a line down their left, from under the tab to the last of them. */
  .parts {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 2px;
    /* Up a little, so the first part is as near its tab as the parts are to each other. */
    margin: -2px 0 0 13px;
    padding-left: 7px;
  }
  /* The line: as long as the list, rounded like the dividers, and 5px higher than it. */
  .parts::before {
    content: '';
    position: absolute;
    left: 0;
    top: -5px;
    bottom: 5px;
    width: 2px;
    border-radius: 1px;
    background: var(--c-hl-med);
  }
  nav button.part {
    padding: 6px 12px 6px 8px;
    font-size: var(--fs-sm);
  }
  .body {
    position: relative;
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: 22px 30px 30px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .body :global(h2) {
    margin: 10px 0 2px;
    font-size: var(--fs-lg);
    font-weight: 400;
  }
  .body :global(.lbl) {
    color: var(--c-subtle);
    margin-top: 4px;
  }
  .body :global(h3) {
    margin: 4px 0 0;
    font-size: var(--fs-sm);
    font-weight: 600;
  }
  /* The profile's header: a band across the top of the page, behind the picture. It
     shows the header others see behind this person's card, and is clicked to change it. */
  .banner {
    position: relative;
    flex: none;
    display: block;
    height: 120px;
    margin: -22px -30px 0;
    overflow: hidden;
    background: linear-gradient(120deg, var(--c-iris), var(--c-foam));
    cursor: pointer;
  }
  .banner img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .profile {
    position: relative;
    display: flex;
    align-items: flex-end;
    gap: 16px;
    /* The picture sits half on the header. The row itself lets clicks through to the
       header under it; the picture takes its own. */
    margin-top: -65px;
    pointer-events: none;
  }
  .picture {
    position: relative;
    flex: none;
    /* As big as the picture and no more: the shade over it is cut to the same circle. */
    display: flex;
    border-radius: 50%;
    /* A ring of the page's color, so the picture stands off the header. */
    box-shadow: 0 0 0 6px var(--c-base);
    background: var(--c-base);
    cursor: pointer;
    pointer-events: auto;
  }
  /* The shade and the edit icon over a picture or the header while the pointer is on it. */
  .edit {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    background: #000a;
    color: var(--c-text);
    opacity: 0;
    transition: opacity 0.12s;
  }
  .picture .edit {
    border-radius: 50%;
  }
  .picture:hover .edit,
  .picture:focus-within .edit,
  .banner:hover .edit,
  .banner:focus-within .edit {
    opacity: 1;
  }
  .pname {
    min-width: 0;
    padding-bottom: 8px;
    font-size: var(--fs-lg);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* The UID, on one line with its label, behind a box until it is clicked. */
  .uid {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-top: 4px;
  }
  .uid .lbl {
    margin: 0;
  }
  .bottom {
    margin-top: auto !important;
  }
  .sel {
    user-select: text;
  }
  .body :global(.toggle) {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .body :global(.switches) {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 6px;
  }
  .body :global(.rowbtns),
  .llmrow {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .body :global(.grow) {
    flex: 1;
    min-width: 0;
  }
  .svcname {
    width: 60px;
  }
  /* In the middle of the page. */
  .aboutbox {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
  }
  .about {
    margin: 0 0 6px;
  }
  /* Privacy: what it says on top, the two ways to start over in the middle of the room
     under it. */
  .about.top {
    text-align: center;
    margin: 4px 0 12px;
  }
  .resets {
    flex: 1;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: var(--gap);
    width: min(100%, 620px);
    align-self: center;
  }
  /* Debug mode: only its glyph, in the middle under everything else on the page. */
  .debugrow {
    align-self: center;
    flex: none;
    display: flex;
    gap: 10px;
    margin-top: 12px;
  }
  .debug {
    display: grid;
    place-items: center;
    padding: 6px;
    border: none;
    background: none;
    color: var(--c-subtle);
    cursor: pointer;
  }
  .debug:hover {
    color: var(--c-text);
  }
  .debug.on {
    color: var(--c-love);
  }
  .about a {
    color: var(--c-foam);
  }
  .body :global(.ok) {
    color: var(--c-foam);
  }
  .body :global(.err) {
    color: var(--c-love);
  }
  .body :global(p) {
    margin: 0;
  }
</style>
