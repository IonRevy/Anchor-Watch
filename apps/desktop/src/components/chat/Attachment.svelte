<script lang="ts">
  /**
   * A voice memo or a poll in a message (a message's files are `FileItem`'s). A voice
   * memo's waveform fits the space it has. A poll fills the circle of the option you chose.
   */
  import { onDestroy } from 'svelte';
  import { fetchFile, fileBytes, pollTally, sendMessage, type Body, type Tally } from '../../lib/social';
  import Icon from '../Icon.svelte';
  import Waveform from './Waveform.svelte';

  let { body, room, id, tick }: { body: Body; room: string; id: string; tick: number } = $props();

  let url = $state<string | null>(null);
  let busy = $state(false);
  let error = $state('');
  let audio: HTMLAudioElement | null = null;
  let playing = $state(false);
  let position = $state(0);
  let tally = $state<Tally | null>(null);

  onDestroy(() => {
    audio?.pause();
    if (url) URL.revokeObjectURL(url);
  });

  // Voice memos come in at once.
  $effect(() => {
    if (body.type === 'memo') void load();
  });

  // Polls: the tally again whenever a message comes in (tick).
  $effect(() => {
    void tick;
    if (body.type === 'poll') void pollTally(room, id).then((t) => (tally = t));
  });

  /** Fetches the memo (if it is not here yet) and makes a URL the page can play. */
  async function load() {
    if (body.type !== 'memo' || url) return;
    busy = true;
    error = '';
    try {
      await fetchFile(room, body.hash, body.size);
      url = URL.createObjectURL(new Blob([await fileBytes(body.hash)], { type: 'audio/webm' }));
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  function toggle() {
    if (!url) return void load().then(() => url && toggle());
    if (!audio) {
      audio = new Audio(url);
      audio.ontimeupdate = () => (position = audio!.duration ? audio!.currentTime / audio!.duration : 0);
      audio.onended = () => ((playing = false), (position = 0));
    }
    if (playing) audio.pause();
    else void audio.play();
    playing = !playing;
  }

  function seek(p: number) {
    if (!audio) toggle();
    if (audio?.duration) audio.currentTime = p * audio.duration;
    position = p;
  }

  /** The option just chosen by a click: its circle splashes once. */
  let splash = $state<number | null>(null);

  async function vote(i: number) {
    const choosing = tally?.mine !== i;
    splash = choosing ? i : null;
    await sendMessage(room, { type: 'vote', poll: id, choice: choosing ? i : null });
  }

  const time = (ms: number) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}`;
</script>

{#if body.type === 'memo'}
  <div class="memo">
    <button class="play" onclick={toggle} aria-label={playing ? 'Pause' : 'Play'} disabled={busy && !url}><Icon name={playing ? 'pause' : 'play'} size={18} /></button>
    <Waveform peaks={body.peaks} progress={playing || position > 0 ? position : null} onseek={seek} />
    <span class="muted dur">{time(body.durationMs)}</span>
  </div>
  {#if error}<span class="error">{error}</span>{/if}
{:else if body.type === 'poll'}
  {@const total = tally ? tally.counts.reduce((a, b) => a + b, 0) : 0}
  <div class="poll">
    <div class="ptitle">{body.title}</div>
    <div class="options">
      {#each body.options as o, i (i)}
        {@const n = tally?.counts[i] ?? 0}
        <button class="option" class:mine={tally?.mine === i} class:splash={splash === i} onclick={() => vote(i)}>
          <span class="radio" onanimationend={() => splash === i && (splash = null)}></span>
          <span class="oname">{o}</span>
          <span class="count">{n}</span>
          <span class="meter"><span style:width="{total ? (n / total) * 100 : 0}%"></span></span>
        </button>
      {/each}
    </div>
  </div>
{/if}

<style>
  .poll {
    max-width: 440px;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .memo {
    max-width: 440px;
    display: flex;
    align-items: center;
    gap: var(--step);
    padding: var(--pad-1) var(--pad-2) var(--pad-1) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .play {
    width: 34px;
    height: 34px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-overlay);
  }
  .dur {
    font-variant-numeric: tabular-nums;
  }
  .ptitle {
    margin: var(--gap-xs) var(--gap-sm) var(--gap);
  }
  .options {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin-bottom: var(--btn-gap);
  }
  .option {
    display: grid;
    grid-template-columns: 22px 1fr auto;
    grid-template-rows: auto 4px;
    align-items: center;
    gap: var(--gap-sm) var(--gap);
    padding: var(--btn-gap) var(--gap);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    text-align: left;
  }
  .option:hover {
    background: var(--c-overlay);
  }
  .option.mine {
    border-color: var(--c-text);
  }
  .radio {
    width: 18px;
    height: 18px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--c-hl-high);
    border-radius: 50%;
  }
  .option.mine .radio {
    border-color: var(--c-text);
    background: var(--c-text);
  }
  /*
   * Choosing an option: the circle fills and throws six drops outward, which fade.
   * Only on the click, not each time a poll already voted in is shown.
   */
  .option.splash .radio {
    position: relative;
    z-index: 1;
    border-color: var(--c-text);
    animation: splash 0.6s ease;
  }
  @keyframes splash {
    40% {
      background: var(--c-text);
      box-shadow:
        0 -14px 0 -6px var(--c-text),
        12px -6px 0 -6px var(--c-text),
        12px 6px 0 -6px var(--c-text),
        0 14px 0 -6px var(--c-text),
        -12px 6px 0 -6px var(--c-text),
        -12px -6px 0 -6px var(--c-text);
    }
    100% {
      background: var(--c-text);
      box-shadow:
        0 -27px 0 -8px transparent,
        24px -12px 0 -8px transparent,
        24px 12px 0 -8px transparent,
        0 27px 0 -8px transparent,
        -24px 12px 0 -8px transparent,
        -24px -12px 0 -8px transparent;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .option.splash .radio {
      animation: none;
    }
  }
  .count {
    color: var(--c-subtle);
  }
  .meter {
    grid-column: 1 / -1;
    height: 4px;
    border-radius: 2px;
    background: var(--c-hl-med);
    overflow: hidden;
  }
  .meter span {
    display: block;
    height: 100%;
    background: var(--c-iris);
  }
  .error {
    color: var(--c-love);
  }
</style>
