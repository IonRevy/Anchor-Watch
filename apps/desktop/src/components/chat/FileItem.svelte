<script lang="ts">
  /**
   * One file of a message. A video is a tile that plays it (`VideoItem`). A picture shows on its own; clicking it shows it full screen,
   * with Save at the top right. Any other file is a box with its name, its size and Save.
   * Save asks where the copy goes (Windows' Save dialog); while the file comes, the box
   * says how far it is and how fast.
   *
   * `held`: the message went past the pictures one person may send in quick succession,
   * so its pictures do not show by themselves: each is a box like a file's, with Show.
   */
  import { onDestroy, untrack } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { copyPicture, fetchFile, fileBytes, formatBytes, isPicture, isVideo, CANCELED, cancelFile, pauseFile, resumeFile, saveFileAs, SHOWN_PICTURE_MAX, type Attached } from '../../lib/social';
  import { transfers } from '../../lib/transfers.svelte';
  import Icon from '../Icon.svelte';
  import Uploads from './Uploads.svelte';
  import VideoItem from './VideoItem.svelte';

  let { file, room, held = false, small = false }: { file: Attached; room: string; held?: boolean; small?: boolean } = $props();

  let url = $state<string | null>(null);
  let busy = $state(false);
  let error = $state('');
  /** The file as it comes, while this box is fetching it. */
  const down = $derived(busy ? transfers.down[file.hash] : undefined);
  /** How much of the file has come, 0 to 1, while it is being fetched; null otherwise. */
  const progress = $derived(down ? Math.min(1, down.received / down.size) : null);
  /** How fast it comes, in bytes a second; null until that can be said. */
  const speed = $derived(down?.speed ?? null);
  const paused = $derived(down?.paused ?? false);
  /** Being fetched to be shown, before the first word of how far it is. */
  let fetching = $state(false);
  let saved = $state('');
  let full = $state(false);
  /** The picture as the full-screen view shows it: what Copy copies. */
  let large: HTMLImageElement | undefined = $state();
  /** A picture held back that the reader asked to see. */
  let asked = $state(false);

  const picture = $derived(isPicture(file) && file.size < SHOWN_PICTURE_MAX);

  onDestroy(() => {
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
    begin();
    fetching = true;
    try {
      await fetchFile(room, file.hash, file.size);
      url = URL.createObjectURL(new Blob([await fileBytes(file.hash)], { type: file.mime }));
    } catch (e) {
      error = said(e);
    } finally {
      end();
    }
  }

  function begin() {
    busy = true;
    error = '';
  }

  function end() {
    busy = false;
    fetching = false;
    transfers.forget(file.hash);
  }

  /** What a failure says; nothing for a download the user gave up. */
  const said = (e: unknown) => {
    const text = e instanceof Error ? e.message : String(e);
    return text.includes(CANCELED) ? '' : text;
  };

  /** Pauses the download, or takes it up again. */
  const pause = () => void (paused ? resumeFile(file.hash) : pauseFile(file.hash));

  /** Saves a copy where the user says. The back end asks, fetches and copies: the page never holds the file. */
  async function saveAs() {
    if (busy) return;
    begin();
    saved = '';
    try {
      const to = await saveFileAs(room, file);
      if (to) {
        saved = to;
        // The full-screen picture has no box to say it in.
        if (full) app.say(`Saved to ${to}`);
      }
    } catch (e) {
      error = said(e);
      if (full && error) app.fail(error);
    } finally {
      end();
    }
  }

  function show() {
    asked = true;
    void load();
  }
</script>

<svelte:window onkeydown={(e) => full && e.key === 'Escape' && (full = false)} />

{#if isVideo(file)}
  <VideoItem {file} {room} {held} {small} />
{:else if picture && url && (!held || asked)}
  <button class="picture" class:small aria-label={file.name} onclick={() => (full = true)}><img src={url} alt={file.name} draggable="false" /></button>
  {#if full}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="viewer" onclick={() => (full = false)}>
      <img src={url} alt={file.name} draggable="false" bind:this={large} />
      <div class="tools">
        <button class="btn" onclick={(e) => (e.stopPropagation(), large && void copyPicture(large).then(() => app.fail('Picture copied.'), (err) => app.fail(String(err))))}><Icon name="copy" size={16} /> Copy</button>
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
        <span class="muted">{formatBytes(file.size)}{busy && progress !== null ? ` · ${Math.floor(progress * 100)}%${paused ? ' · Paused' : speed !== null ? ` · ${formatBytes(Math.round(speed))}/s` : ''}` : fetching ? ' · fetching…' : picture && held ? ' · not shown: too many pictures at once' : ''}</span>
      </div>
      {#if picture && held}
        <button class="btn" onclick={show} disabled={busy}>Show</button>
      {:else if busy && progress !== null}
        <button class="btn" onclick={pause}><Icon name={paused ? 'play' : 'pause'} size={16} /> {paused ? 'Resume' : 'Pause'}</button>
        <button class="btn" onclick={() => void cancelFile(file.hash)}><Icon name="circle-x" size={16} /> Cancel</button>
      {:else}
        <button class="btn" onclick={saveAs} disabled={busy} aria-label="Save a copy"><Icon name="download" size={16} /> Save</button>
      {/if}
    </div>
    <Uploads hash={file.hash} />
    {#if error}<span class="error">{error}</span>{/if}
    {#if saved}<span class="muted">Saved to {saved}</span>{/if}
    {#if busy && progress !== null}
      <div class="progress" class:paused role="progressbar" aria-label="Downloading {file.name}" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.floor(progress * 100)}><span style:width="{progress * 100}%"></span></div>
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
    background: var(--scrim-heavy);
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
    gap: var(--step);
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
  .progress.paused span {
    background: var(--c-muted);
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
