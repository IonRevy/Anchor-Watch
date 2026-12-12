<script lang="ts">
  /**
   * The clip browser (the clip button in the channel panel). It opens on the group's own
   * clips; the tabs on the left show each other group's, the ones from calls with friends
   * (Direct messages), the clips cut in the Studio and the Studio's recordings. A clip
   * plays here when clicked; each can also be shown in Explorer, or moved to the Recycle
   * Bin.
   */
  import { onMount } from 'svelte';
  import { app } from '../lib/app.svelte';
  import { clipUrl, deleteClip, listClips, openClipsFolder, showClip, type ClipInfo } from '../lib/backend';
  import { clipFolders, formatBytes, type ClipFolder } from '../lib/social';
  import Icon from './Icon.svelte';

  let { group }: { group: string | null } = $props();

  /** Clips whose folder matches no tab (a group renamed or left since). */
  const OTHER = '\u0000other';

  let folders = $state<ClipFolder[]>([]);
  let clips = $state<ClipInfo[]>([]);
  // svelte-ignore state_referenced_locally
  let tab = $state<string>(group ?? '');
  let playing = $state<ClipInfo | null>(null);
  let confirming = $state<number | null>(null);

  const close = () => (app.popup = null);

  /** Adds the clip to the message being written in the chat that is open, and gets out of its way. */
  function share(c: ClipInfo) {
    app.clipToShare = { id: c.id, name: c.path.split(/[\\/]/).pop() ?? 'clip.mp4' };
    app.say('The clip is added to your message in the chat. Send it from there.');
    close();
  }
  const norm = (p: string) => p.replace(/[\\/]+/g, '/').replace(/\/$/, '').toLowerCase();
  const parent = (p: string) => norm(p).replace(/\/[^/]*$/, '');
  const keyOf = (f: ClipFolder) => f.key;

  const byTab = $derived.by(() => {
    const map = new Map<string, ClipInfo[]>();
    const owner = new Map(folders.map((f) => [norm(f.folder), keyOf(f)]));
    for (const c of clips) {
      const k = owner.get(parent(c.path)) ?? OTHER;
      map.set(k, [...(map.get(k) ?? []), c]);
    }
    return map;
  });
  const tabs = $derived([...folders.map((f) => ({ key: keyOf(f), name: f.name })), ...(byTab.has(OTHER) ? [{ key: OTHER, name: 'Other' }] : [])]);
  const shown = $derived(byTab.get(tab) ?? []);

  onMount(() => void load());

  async function load() {
    try {
      [folders, clips] = await Promise.all([clipFolders(), listClips()]);
      if (!tabs.some((t) => t.key === tab)) tab = tabs[0]?.key ?? '';
    } catch (e) {
      app.fail(String(e));
    }
  }

  function pick(key: string) {
    tab = key;
    playing = null;
    confirming = null;
  }

  async function remove(c: ClipInfo) {
    if (confirming !== c.id) return void (confirming = c.id);
    confirming = null;
    if (playing?.id === c.id) playing = null;
    try {
      await deleteClip(c.id);
      await load();
    } catch (e) {
      app.fail(String(e));
    }
  }

  function openFolder() {
    if (tab === OTHER) return;
    void openClipsFolder(tab).catch((e) => app.fail(String(e)));
  }

  const when = (ms: number) => new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
  const length = (ms: number) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}`;
  const title = (c: ClipInfo) => c.fileName.replace(/\.mp4$/i, '');
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && close()} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={close}>
  <div class="window" role="dialog" tabindex="-1" aria-label="Clips" onclick={(e) => e.stopPropagation()}>
    <nav>
      <span class="heading">Clips</span>
      {#each tabs as t (t.key)}
        <button class:on={tab === t.key} onclick={() => pick(t.key)}>
          <span class="tname">{t.name}</span>
          <span class="count">{byTab.get(t.key)?.length ?? 0}</span>
        </button>
      {/each}
    </nav>
    <section class="body">
      <header>
        <span class="heading">{tabs.find((t) => t.key === tab)?.name ?? ''}</span>
        {#if tab !== OTHER}
          <button class="btn" onclick={openFolder}><Icon name="clip" size={18} /> Open folder</button>
        {/if}
        <button class="x" aria-label="Close clips" onclick={close}><Icon name="circle-x" size={24} /></button>
      </header>
      {#if playing}
        {@const src = clipUrl(playing.path)}
        <div class="player">
          {#if src}
            <!-- svelte-ignore a11y_media_has_caption -->
            <video {src} controls autoplay></video>
          {:else}
            <div class="nosrc muted">Clips play here in the app.</div>
          {/if}
          <div class="playing-bar">
            <span class="pname">{title(playing)}</span>
            <button class="btn" onclick={() => (playing = null)}>Back to clips</button>
          </div>
        </div>
      {:else if shown.length}
        <div class="grid">
          {#each shown as c (c.id)}
            {@const src = c.exists ? clipUrl(c.path) : null}
            <div class="clip" class:gone={!c.exists}>
              <button class="thumb" disabled={!c.exists} aria-label={c.exists ? 'Play' : 'The file was moved or deleted'} onclick={() => (playing = c)}>
                {#if src}
                  <video src="{src}#t=0.5" preload="metadata" muted></video>
                {:else}
                  <Icon name={c.exists ? 'play' : 'circle-x'} size={34} />
                {/if}
                <span class="len">{length(c.durationMs)}</span>
              </button>
              <span class="cname">{title(c)}</span>
              <span class="muted small">{when(c.createdAt)} · {formatBytes(c.bytes)}</span>
              <div class="acts">
                <button class="sq" aria-label="Share in the chat" disabled={!c.exists} onclick={() => share(c)}><Icon name="send" size={18} /></button>
                <button class="sq" aria-label="Show in Explorer" disabled={!c.exists} onclick={() => void showClip(c.id).catch((e) => app.fail(String(e)))}><Icon name="folder" size={18} /></button>
                <button class="sq danger" class:confirm={confirming === c.id} aria-label="Delete" onclick={() => remove(c)}><Icon name="trash" size={18} /></button>
              </div>
            </div>
          {/each}
        </div>
      {:else}
        <p class="empty muted">No clips here yet. Clips from a stream watched in this {tab === '' ? 'kind of call' : 'group'} are saved to its folder.</p>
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
    background: var(--scrim);
  }
  .window {
    width: min(1040px, 94vw);
    height: min(700px, 90vh);
    display: flex;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  nav {
    width: 220px;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    padding: var(--pad-2);
    background: var(--c-surface);
    overflow-y: auto;
  }
  .heading {
    font-size: var(--fs-lg);
  }
  nav .heading {
    margin: var(--gap-sm) var(--gap) var(--step);
  }
  nav button {
    display: flex;
    align-items: center;
    gap: var(--gap);
    min-height: var(--ctl-h);
    padding: 0 var(--pad-1);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
  }
  nav button:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  nav button.on {
    border-color: var(--c-hl-high);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .tname {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .count {
    color: var(--c-muted);
    font-variant-numeric: tabular-nums;
  }
  .body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: calc(2 * var(--step)) calc(3 * var(--step));
  }
  header {
    display: flex;
    align-items: center;
    gap: var(--step);
    margin-bottom: calc(2 * var(--step));
  }
  header .heading {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .x {
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .x:hover {
    color: var(--c-text);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: calc(2 * var(--step));
    overflow-y: auto;
    min-height: 0;
    padding-right: var(--gap-sm);
  }
  .clip {
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
    min-width: 0;
  }
  .thumb {
    position: relative;
    aspect-ratio: 16 / 9;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    overflow: hidden;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: #000;
    color: var(--c-subtle);
  }
  .thumb:hover:not(:disabled) {
    border-color: var(--c-hl-high);
  }
  .thumb video {
    width: 100%;
    height: 100%;
    object-fit: cover;
    pointer-events: none;
  }
  .len {
    position: absolute;
    right: 6px;
    bottom: 6px;
    padding: 0 var(--btn-gap);
    border-radius: var(--r-sm);
    background: var(--scrim);
    color: var(--c-text);
    font-variant-numeric: tabular-nums;
  }
  .cname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .small {
    font-variant-numeric: tabular-nums;
  }
  .gone .cname {
    color: var(--c-muted);
  }
  .acts {
    display: flex;
    gap: var(--btn-gap);
  }
  .sq {
    width: 32px;
    height: 32px;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .sq:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .sq.danger:hover,
  .sq.confirm {
    color: var(--c-love);
    border-color: var(--c-love);
  }
  .player {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: var(--step);
  }
  .player video,
  .nosrc {
    flex: 1;
    min-height: 0;
    width: 100%;
    border-radius: var(--r-md);
    background: #000;
  }
  .nosrc {
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .playing-bar {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .pname {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .empty {
    margin: 40px auto;
    max-width: 420px;
    text-align: center;
  }
</style>
