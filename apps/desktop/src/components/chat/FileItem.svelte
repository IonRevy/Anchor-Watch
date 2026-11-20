<script lang="ts">
  /**
   * One file of a message. A picture shows on its own; clicking it shows it full screen,
   * with Save at the top right. Any other file is a box with its name, its size and Save.
   *
   * `held`: the message went past the pictures one person may send in quick succession,
   * so its pictures do not show by themselves: each is a box like a file's, with Show.
   */
  import { onDestroy, untrack } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { copyPicture, fetchFile, fileBytes, formatBytes, isPicture, onFileProgress, saveFileCopy, SHOWN_PICTURE_MAX, type Attached } from '../../lib/social';
  import Icon from '../Icon.svelte';

  let { file, room, held = false, small = false }: { file: Attached; room: string; held?: boolean; small?: boolean } = $props();

  let url = $state<string | null>(null);
  let busy = $state(false);
  let error = $state('');
  /** How much of the file has come, 0 to 1, while it is being fetched; null otherwise. */
  let progress = $state<number | null>(null);
  /** A file larger than this is not handed to the page: a copy is saved straight into Downloads. */
  const IN_PAGE_MAX = 64 << 20;
  let saved = $state('');
  let full = $state(false);
  /** The picture as the full-screen view shows it: what Copy copies. */
  let large: HTMLImageElement | undefined = $state();
  /** A picture held back that the reader asked to see. */
  let asked = $state(false);

  const picture = $derived(isPicture(file) && file.size < SHOWN_PICTURE_MAX);

  // The back end says how far a file being fetched is, by its hash.
  let unlisten: (() => void) | undefined;
  let gone = false;
  void onFileProgress((hash, received, size) => {
    if (busy && file.hash === hash) progress = size > 0 ? Math.min(1, received / size) : null;
  }).then((off) => (gone ? off() : (unlisten = off)));

  onDestroy(() => {
    gone = true;
    unlisten?.();
    if (url) URL.revokeObjectURL(url);
  });

  // A picture shows as soon as it is fetched, unless it is held back. Asked for once: what
  // `load` reads and sets on the way (busy, the URL) does not ask again, so one that cannot
  // be fetched is not tried over and over.
  $effect(() => {
    if (picture && !held) untrack(() => void load());
  });

  /** Fetches the file (if it is not here yet) and makes a URL the page can show. */
  async function load() {
    if (url || busy) return;
    busy = true;
    error = '';
    try {
      await fetchFile(room, file.hash, file.size);
      url = URL.createObjectURL(new Blob([await fileBytes(file.hash)], { type: file.mime }));
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
      progress = null;
    }
  }

  /** A large file: fetched, then copied into Downloads by the back end, never held by the page. */
  async function saveLarge() {
    if (busy) return;
    busy = true;
    error = '';
    saved = '';
    try {
      await fetchFile(room, file.hash, file.size);
      saved = await saveFileCopy(file.hash, file.name);
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
      progress = null;
    }
  }

  /** Saves a copy the way the browser downloads a file (Windows asks where, or uses Downloads). */
  async function saveAs() {
    if (file.size > IN_PAGE_MAX) return saveLarge();
    await load();
    if (!url) return;
    const a = document.createElement('a');
    a.href = url;
    a.download = file.name;
    a.click();
  }

  function show() {
    asked = true;
    void load();
  }
</script>

<svelte:window onkeydown={(e) => full && e.key === 'Escape' && (full = false)} />

{#if picture && url && (!held || asked)}
  <button class="picture" class:small aria-label={file.name} onclick={() => (full = true)}><img src={url} alt={file.name} draggable="false" /></button>
  {#if full}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="viewer" onclick={() => (full = false)}>
      <img src={url} alt={file.name} draggable="false" bind:this={large} />
      <div class="tools">
        <button class="btn" onclick={(e) => (e.stopPropagation(), large && void copyPicture(large).then(() => app.say('Picture copied.'), (err) => app.say(String(err))))}><Icon name="copy" size={16} /> Copy</button>
        <button class="btn" onclick={(e) => (e.stopPropagation(), void saveAs())}><Icon name="download" size={16} /> Save</button>
      </div>
    </div>
  {/if}
{:else}
  <div class="file">
    <div class="row">
      <Icon name="file" size={26} />
      <div class="meta">
        <span class="fname">{file.name}</span>
        <span class="muted">{formatBytes(file.size)}{busy ? (progress !== null ? ` · ${Math.floor(progress * 100)}%` : ' · fetching…') : picture && held ? ' · not shown: too many pictures at once' : ''}</span>
      </div>
      {#if picture && held}
        <button class="btn" onclick={show} disabled={busy}>Show</button>
      {:else}
        <button class="btn" onclick={saveAs} disabled={busy} aria-label="Save a copy"><Icon name="download" size={16} /> Save</button>
      {/if}
    </div>
    {#if error}<span class="error">{error}</span>{/if}
    {#if saved}<span class="muted">Saved to {saved}</span>{/if}
    {#if busy && progress !== null}
      <div class="progress" role="progressbar" aria-label="Downloading {file.name}" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.floor(progress * 100)}><span style:width="{progress * 100}%"></span></div>
    {/if}
  </div>
{/if}

<style>
  .file {
    position: relative;
    width: 100%;
    max-width: 440px;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    overflow: hidden;
  }
  .picture {
    display: block;
    max-width: 440px;
    padding: 0;
    border: none;
    background: none;
    cursor: zoom-in;
  }
  .picture img {
    display: block;
    max-width: 100%;
    max-height: 320px;
    border-radius: var(--r-md);
  }
  /* One of several in a message: smaller, so they sit side by side. */
  .picture.small {
    max-width: 216px;
  }
  .picture.small img {
    max-height: 216px;
  }
  .viewer {
    position: fixed;
    inset: 0;
    z-index: 90;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 48px;
    background: #000d;
    cursor: zoom-out;
  }
  .viewer img {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
  }
  .viewer .tools {
    position: absolute;
    top: 16px;
    right: 16px;
    display: flex;
    gap: var(--btn-gap);
    cursor: default;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  /* How far a download is: along the bottom of the file's box, inside its border. */
  .progress {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 4px;
    background: var(--c-hl-med);
  }
  .progress span {
    display: block;
    height: 100%;
    background: var(--c-foam);
    transition: width 120ms linear;
  }
  .meta {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .fname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .error {
    color: var(--c-love);
  }
</style>
