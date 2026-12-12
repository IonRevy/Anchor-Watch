<script lang="ts" module>
  import type { DroppedFile, OwnBite } from '../../lib/sounds';

  /** What the editor opens on: a dropped file, or one of this user's buttons. */
  export type EditorSource = { kind: 'file'; file: DroppedFile } | { kind: 'bite'; bite: OwnBite };
</script>

<script lang="ts">
  /**
   * Makes a sound button from a dropped file, or changes one: its name (in a bar like
   * the chat's), its icon (an emoji or a sticker), the part kept (15 s at most, with the
   * play button beside the waveform to hear it) and its volume (up to 200%). Delete (for
   * a button that exists), Cancel and Save sit on the volume's row.
   *
   * The part kept is not for good: a button cut from a longer sound keeps that sound on
   * this PC (never sent to anyone), and opening the button again shows all of it with the
   * part kept marked, to move or make longer or shorter.
   */
  import { onDestroy, onMount } from 'svelte';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';
  import { volumeIcon } from '../../lib/icons';
  import IconPicker from './IconPicker.svelte';
  import Waveform from './Waveform.svelte';
  import {
    MAX_NAME_CHARS,
    MAX_SECONDS,
    addSound,
    checkDetails,
    deleteSound,
    editSound,
    nameFromFile,
    ownBiteBytes,
    ownSourceBytes,
    player,
    renderBite,
  } from '../../lib/sounds';

  interface Props {
    source: EditorSource;
    /** Closed: with the button saved, or null when cancelled. */
    onclose: (saved: OwnBite | null) => void;
  }

  let { source, onclose }: Props = $props();

  /** The waveform's height, which the play button beside it shares. */
  const WAVE_PX = 72;
  const editing = $derived(source.kind === 'bite' ? source.bite : null);

  let phase: 'loading' | 'ready' | 'failed' = $state('loading');
  let buffer = $state.raw<AudioBuffer | null>(null);
  let name = $state('');
  let icon = $state('🔊');
  let gainPct = $state(100);
  let start = $state(0);
  let end = $state(0);
  let error = $state('');
  let saving = $state(false);
  let previewing = $state(false);
  let playhead = $state<number | null>(null);
  let preview: AudioBufferSourceNode | null = null;
  let frame = 0;
  /** The sound shown, as its file was: what the button keeps to be cut from again. */
  let raw: ArrayBuffer | null = null;
  /** The app keeps `raw` as this button's source already. */
  let stored = false;
  /** The part kept when the editor opened. */
  let start0 = 0;
  let end0 = 0;

  const length = $derived(end - start);
  const near = (a: number, b: number) => Math.abs(a - b) < 0.001;
  const whole = $derived(buffer !== null && start < 0.001 && end > buffer.duration - 0.001);
  const moved = $derived(!near(start, start0) || !near(end, end0));

  onMount(async () => {
    const from = source;
    try {
      let bytes: ArrayBuffer;
      if (from.kind === 'file') {
        name = nameFromFile(from.file.name);
        bytes = await from.file.read();
      } else {
        name = from.bite.name;
        icon = from.bite.icon;
        gainPct = Math.round(from.bite.gain * 100);
        bytes = await ownBiteBytes(from.bite.id);
      }
      // Decoding takes the bytes away: it gets a copy, and these stay to be kept.
      let decoded: AudioBuffer | null = null;
      let part = from.kind === 'bite' ? from.bite.source : null;
      if (from.kind === 'bite' && part) {
        // The sound it was cut from, with the part kept marked. Should it not open, the
        // button itself is shown, as one that keeps no source.
        try {
          const source = await ownSourceBytes(from.bite.id);
          decoded = await player.decode(source.slice(0));
          bytes = source;
          stored = true;
        } catch {
          part = null;
        }
      }
      try {
        decoded ??= await player.decode(bytes.slice(0));
      } catch {
        throw new Error(`The sound in ${from.kind === 'file' ? from.file.name : from.bite.name} could not be read. Try an MP3, WAV, M4A, Ogg or FLAC file.`);
      }
      if (decoded.duration < 0.05) throw new Error('That sound is too short to make a button from.');
      raw = bytes;
      buffer = decoded;
      start = stored && part ? Math.min(part.startMs / 1000, decoded.duration) : 0;
      end = stored && part ? Math.min(part.endMs / 1000, decoded.duration, start + MAX_SECONDS) : Math.min(decoded.duration, MAX_SECONDS);
      if (end - start < 0.05) [start, end] = [0, Math.min(decoded.duration, MAX_SECONDS)];
      start0 = start;
      end0 = end;
      phase = 'ready';
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      phase = 'failed';
    }
  });

  function stopPreview() {
    if (preview) player.stop(preview);
  }

  onDestroy(() => {
    stopPreview();
    cancelAnimationFrame(frame);
  });

  function togglePreview() {
    if (preview) {
      stopPreview();
      return;
    }
    if (!buffer) return;
    const from = start;
    const seconds = length;
    const began = player.now;
    const played = player.play(buffer, gainPct / 100, {
      from,
      seconds,
      onended: () => {
        preview = null;
        previewing = false;
        playhead = null;
        cancelAnimationFrame(frame);
      },
    });
    if (!played) {
      error = 'Four sounds are playing already. Try again in a moment.';
      return;
    }
    error = '';
    preview = played;
    previewing = true;
    const tick = () => {
      playhead = Math.min(from + (player.now - began), from + seconds);
      frame = requestAnimationFrame(tick);
    };
    tick();
  }

  /** Deletes the button being edited, for every friend too. */
  async function remove() {
    if (!editing || saving) return;
    stopPreview();
    saving = true;
    error = '';
    try {
      await deleteSound(editing.id);
      onclose(null);
    } catch (e) {
      error = `Could not delete it: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      saving = false;
    }
  }

  async function save() {
    if (!buffer || saving) return;
    const details = { name: name.trim(), icon: icon.trim(), gain: gainPct / 100 };
    const problem = checkDetails(details);
    if (problem) {
      error = problem;
      return;
    }
    stopPreview();
    saving = true;
    error = '';
    try {
      let saved: OwnBite;
      if (editing && !moved) saved = await editSound(editing.id, details);
      else {
        // Cut from a longer sound: that sound is kept (sent once), with the part taken.
        const keep = stored || !whole;
        const kept = keep ? { crop: { startMs: Math.round(start * 1000), endMs: Math.round(end * 1000) }, source: stored ? null : raw } : null;
        saved = await addSound(details, await renderBite(buffer, start, end), editing?.id ?? null, kept);
      }
      onclose(saved);
    } catch (e) {
      error = `Could not save it: ${e instanceof Error ? e.message : String(e)}`;
    } finally {
      saving = false;
    }
  }
</script>

<section class="editor" aria-label={editing ? 'Edit sound button' : 'New sound button'}>
  {#if phase === 'loading'}
    <p class="muted">Reading the sound…</p>
  {:else if phase === 'failed'}
    <p class="error" role="alert">{error}</p>
    <div class="actions">
      <button type="button" class="btn" onclick={() => onclose(null)}>Close</button>
    </div>
  {:else if buffer}
    <div class="namebar" class:named={!!name.trim()}>
      <input type="text" placeholder="Name" aria-label="Name" maxlength={MAX_NAME_CHARS} bind:value={name} />
    </div>

    <IconPicker bind:value={icon} />

    <div class="crop">
      <div class="label-row">
        <span>Part kept</span>
        <span class="muted">
          {start.toFixed(1)}–{end.toFixed(1)} s · {length.toFixed(1)} s{#if !whole}&nbsp;of {buffer.duration.toFixed(1)} s{/if}
        </span>
      </div>
      <div class="wave-row">
        <button type="button" class="preview" style:height="{WAVE_PX}px" aria-label={previewing ? 'Stop' : 'Play the part kept'} onclick={togglePreview}>
          <Icon name={previewing ? 'pause' : 'play'} size={22} />
        </button>
        <div class="wave"><Waveform {buffer} bind:start bind:end maxSeconds={MAX_SECONDS} {playhead} height={WAVE_PX} /></div>
      </div>
      {#if buffer.duration > MAX_SECONDS}
        <p class="hint">A button keeps 15 seconds at most. Drag the handles to choose which.</p>
      {/if}
    </div>

    {#if error}
      <p class="error" role="alert">{error}</p>
    {/if}
    <div class="foot">
      <span class="volicon" aria-hidden="true"><Icon name={volumeIcon(gainPct / 200)} size={22} /></span>
      <div class="slider"><Level value={gainPct} label="Volume" oninput={(v) => (gainPct = v)} onchange={(v) => (gainPct = v)} /></div>
      <span class="grow"></span>
      {#if editing}<button type="button" class="btn danger" onclick={remove} disabled={saving}>Delete</button>{/if}
      <button type="button" class="btn" onclick={() => onclose(null)} disabled={saving}>Cancel</button>
      <button type="button" class="btn primary" onclick={save} disabled={saving}>{saving ? 'Saving…' : 'Save'}</button>
    </div>
  {/if}
</section>

<style>
  .editor {
    display: flex;
    flex-direction: column;
    gap: var(--step);
  }

  .muted {
    color: var(--c-subtle);
  }

  /* The chat's text bar, without its buttons. */
  .namebar {
    display: flex;
    align-items: center;
    min-height: 52px;
    padding: var(--btn-gap) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
  }
  .namebar.named {
    border-color: var(--c-text);
  }
  .namebar input {
    flex: 1;
    min-width: 0;
    padding: var(--btn-gap) var(--gap-xs);
    border: none;
    background: none;
    outline: none;
    font: inherit;
    line-height: 1.45;
  }

  .label-row {
    display: flex;
    justify-content: space-between;
    gap: var(--gap);
    margin-bottom: var(--btn-gap);
    font-size: var(--fs-xs);
  }

  /* Play, as tall as the waveform it stands beside. */
  .wave-row {
    display: flex;
    align-items: flex-start;
    gap: var(--gap);
  }
  .wave {
    flex: 1;
    min-width: 0;
  }
  .preview {
    flex: none;
    box-sizing: border-box;
    display: grid;
    place-items: center;
    width: 40px;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    color: var(--c-text);
    cursor: pointer;
  }
  .preview:hover {
    background: var(--c-overlay);
  }

  .hint {
    margin: var(--btn-gap) 0 0;
    font-size: var(--fs-xs);
    color: var(--c-subtle);
  }

  /* The volume, then Cancel and Save at the other end of the same row. */
  .foot {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .volicon {
    flex: none;
    display: grid;
    place-items: center;
    color: var(--c-subtle);
  }
  .slider {
    flex: 0 1 180px;
    min-width: 60px;
    display: flex;
  }
  .grow {
    flex: 1;
  }

  .error {
    margin: 0;
    color: var(--c-love);
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--gap);
  }
</style>
