<script lang="ts">
  /**
   * A video a message carries (a clip shared in the chat): a tile with the thumbnail its
   * sender's app made, how long it is and a play button. Play shows the video right
   * there, played as it comes: the player asks for the parts it needs, which are fetched
   * from whoever has the file (`clipStreamUrl`), so nothing is downloaded first and a
   * jump fetches from where it lands. Save is the same as for any file.
   *
   * A clip the player cannot show (HEVC: it plays the sound with no picture, and says
   * nothing is wrong) is converted as it is watched instead: the back end fetches the
   * parts it needs, decodes them with a plugin's decoder, and sends H.264 a second or so
   * at a time, which the player takes piece by piece (`openClipStream`). It starts with
   * the first piece, and a jump is answered from where it lands.
   *
   * `held`: the message went past the pictures one person may send in quick succession,
   * so its thumbnail does not come by itself.
   */
  import { onDestroy, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { clipStreamUrl, fetchFile, fileBytes, formatBytes, openClipStream, CANCELED, cancelFile, pauseFile, resumeFile, saveFileAs, type Attached, type ClipStream } from '../../lib/social';
  import { transfers } from '../../lib/transfers.svelte';
  import Icon from '../Icon.svelte';
  import Uploads from './Uploads.svelte';

  let { file, room, held = false, small = false }: { file: Attached; room: string; held?: boolean; small?: boolean } = $props();

  let picture = $state<string | null>(null);
  let playing = $state(false);
  let error = $state('');
  let saving = $state(false);
  let saved = $state('');
  /** The file as it comes, while it is being saved. */
  const down = $derived(saving ? transfers.down[file.hash] : undefined);
  const pause = () => void (down?.paused ? resumeFile(file.hash) : pauseFile(file.hash));
  let gone = false;
  let player: HTMLVideoElement | undefined = $state();
  /** The clip is HEVC, converted as it is watched: where the player reads its pieces from. */
  let converted = $state<string | null>(null);
  /** It is being found out what the clip is, and its conversion set up if it is HEVC. */
  let starting = $state(false);
  /** The clip is not HEVC: the player shows it by itself. */
  let plain = false;
  let stream: ClipStream | null = null;

  const length = $derived.by(() => {
    const s = Math.round((file.thumb?.durationMs ?? 0) / 1000);
    return s > 0 ? `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}` : '';
  });
  /** The tile has the video's own shape, once that is known. */
  const shape = $derived(file.thumb && file.thumb.width > 0 && file.thumb.height > 0 ? `${file.thumb.width} / ${file.thumb.height}` : '16 / 9');

  // The thumbnail is a small picture of its own, fetched like any picture.
  $effect(() => {
    const thumb = file.thumb;
    if (!thumb || held) return;
    untrack(() => {
      void (async () => {
        try {
          await fetchFile(room, thumb.hash, thumb.size);
          const bytes = await fileBytes(thumb.hash);
          if (!gone) picture = URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));
        } catch {
          // No thumbnail: the tile shows without one.
        }
      })();
    });
  });

  onDestroy(() => {
    gone = true;
    stream?.close();
    if (picture) URL.revokeObjectURL(picture);
  });

  /**
   * The player could not show it, or plays its sound with no picture (what it does with a
   * video it cannot decode). It says the same when it was given no video at all, so the
   * back end is asked whether the video can be fetched: when it cannot (no one who has it
   * is online, say), that is what is wrong, not the video.
   */
  async function failed() {
    playing = false;
    error = '';
    const unreachable = await invoke<string | null>('clip_problem', { room, hash: file.hash, size: file.size }).catch(() => null);
    if (gone || playing) return;
    error = unreachable
      ? `This video could not be fetched: ${unreachable}`
      : 'This video could not be played here: it is a kind this app does not show. Save keeps a copy for another player.';
  }

  /**
   * Play. The back end is asked first whether the clip is HEVC, which it tells from the
   * clip's index: one that is, is converted from the start (the player trying it first
   * cost a second and a half before every HEVC clip); any other is the player's own.
   */
  async function play() {
    error = '';
    if (converted || plain) {
      playing = true;
      return;
    }
    starting = true;
    try {
      stream = await openClipStream(room, file.hash, file.size, (why) => {
        playing = false;
        error = why;
      });
      if (gone) return stream.close();
      converted = stream.url;
    } catch (e) {
      const why = e instanceof Error ? e.message : String(e);
      // HEVC that cannot be converted here (no plugin for it) says why. A clip that is
      // not HEVC is the player's from now on. Anything else (a file the back end does not
      // read, or one it could not fetch) is left to the player this once: the next press
      // asks again.
      if (/not HEVC/.test(why)) plain = true;
      else if (/HEVC/.test(why)) {
        error = why;
        return;
      }
    } finally {
      starting = false;
    }
    playing = true;
  }

  // The converter follows the player: where it is, and where it jumps to.
  $effect(() => {
    const video = player;
    if (!video || !converted || !stream) return;
    const s = stream;
    s.attach(video);
    return () => s.detach();
  });

  async function saveAs() {
    if (saving) return;
    saving = true;
    saved = '';
    try {
      const to = await saveFileAs(room, file);
      if (to) saved = to;
    } catch (e) {
      const text = e instanceof Error ? e.message : String(e);
      if (!text.includes(CANCELED)) app.fail(text);
    } finally {
      saving = false;
      transfers.forget(file.hash);
    }
  }
</script>

<div class="video" class:small>
  {#if playing}
    <!-- svelte-ignore a11y_media_has_caption -->
    <video
      class="frame"
      style:aspect-ratio={shape}
      bind:this={player}
      src={converted ?? clipStreamUrl(room, file.hash, file.size)}
      poster={picture ?? undefined}
      controls
      autoplay
      onerror={() => void failed()}
      onloadedmetadata={(e) => !converted && !e.currentTarget.videoWidth && void failed()}
    ></video>
  {:else}
    <button class="frame tile" style:aspect-ratio={shape} aria-label="Play {file.name}" disabled={starting} onclick={() => void play()}>
      {#if picture}<img src={picture} alt="" draggable="false" />{/if}
      {#if starting}
        <span class="busy">Getting this clip ready…</span>
      {:else}
        <span class="play"><Icon name="play" size={26} /></span>
      {/if}
      {#if length}<span class="len">{length}</span>{/if}
    </button>
  {/if}
  <div class="row">
    <span class="fname">{file.name}</span>
    <span class="muted">{formatBytes(file.size)}{down ? ` · ${Math.floor((down.received * 100) / down.size)}%${down.paused ? ' · Paused' : down.speed !== null ? ` · ${formatBytes(Math.round(down.speed))}/s` : ''}` : ''}</span>
    {#if down}
      <button class="btn" onclick={pause}><Icon name={down.paused ? 'play' : 'pause'} size={16} /> {down.paused ? 'Resume' : 'Pause'}</button>
      <button class="btn" onclick={() => void cancelFile(file.hash)}><Icon name="circle-x" size={16} /> Cancel</button>
    {:else}
      <button class="btn" onclick={saveAs} disabled={saving} aria-label="Save a copy"><Icon name="download" size={16} /> {saving ? 'Saving…' : 'Save'}</button>
    {/if}
  </div>
  <Uploads hash={file.hash} />
  {#if error}<span class="error">{error}</span>{/if}
  {#if saved}<span class="muted">Saved to {saved}</span>{/if}
</div>

<style>
  .video {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    width: min(100%, 420px);
  }
  .video.small {
    width: min(100%, 260px);
  }
  .frame {
    width: 100%;
    max-height: 60vh;
    border-radius: var(--r-md);
    background: #000;
  }
  .tile {
    position: relative;
    display: block;
    padding: 0;
    border: var(--border-w) solid var(--border);
    overflow: hidden;
  }
  .tile img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .play {
    position: absolute;
    inset: 0;
    margin: auto;
    width: 52px;
    height: 52px;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: 50%;
    background: var(--scrim);
    color: var(--on-picture);
  }
  .busy {
    position: absolute;
    left: 0;
    right: 0;
    top: 50%;
    transform: translateY(-50%);
    padding: var(--btn-gap) var(--step);
    background: var(--scrim);
    color: var(--on-picture);
    text-align: center;
  }
  .tile:hover .play {
    background: var(--c-iris);
  }
  .len {
    position: absolute;
    right: 8px;
    bottom: 8px;
    padding: 1px var(--btn-gap);
    border-radius: var(--r-xs);
    background: var(--scrim);
    color: var(--on-picture);
    font-size: var(--fs-sm);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .fname {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .error {
    color: var(--c-love);
  }
</style>
