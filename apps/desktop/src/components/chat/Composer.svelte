<script lang="ts">
  /**
   * The text box: + on the left opens Send File, Create Poll and Record Voice Memo; on the
   * right, the stickers (press one to send it) and the send arrow. Recording turns + into a filled love square and shows the live
   * waveform, which scrolls left out of sight under the square once it reaches the end;
   * the square stops it and becomes an X (throw it away), and the whole memo is fitted to
   * the box to be scrubbed before sending.
   *
   * The border and the send arrow take the color of what will be sent: text for a
   * message, love for a voice memo, foam for a /claude or /gpt command. A command for an
   * LLM with no key set asks for the key instead of sending.
   *
   * Files wait above the text until Send: picked in Send File, dropped on the chat, or
   * pasted from the clipboard (a screenshot, a picture copied in a browser, files copied in
   * Explorer). Up to `MAX_FILES` go as one message, with what is typed as their note. Each
   * is taken in by the back end as it is added (so one that is too big is said at once, and
   * Send has nothing left to read); one taken off again is let go there. A sticker is not
   * one of these: pressing it sends it.
   *
   * An `@` that starts a word lists the room's other members over the box, narrowed by
   * what is typed after it. Up and Down move through them, Enter or Tab (or a click) puts
   * the name in, Escape puts the list away. What goes in is the member's own name, not a
   * nickname given here: it is the name their app knows them by, so the message is shown
   * to them in gold.
   */
  import { onDestroy, tick, untrack } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { MIC_RATE, openMicrophone, suppressorChoice, type Microphone } from '../../lib/microphone';
  import { loadVoiceSettings } from '../../lib/rtc';
  import { fileBytes, formatBytes, isPicture, isVideo, llmPrefix, llmSettings, makeVideoThumb, MAX_FILES, sendMessage, SHOWN_PICTURE_MAX, stageChatFile, stageChatPath, stageClip, toBase64, unstageChatFile, type Attached, type Thumb } from '../../lib/social';
  import { stickers } from '../../lib/stickers.svelte';
  import Avatar from '../Avatar.svelte';
  import Icon from '../Icon.svelte';
  import Waveform, { resample } from './Waveform.svelte';

  let { room, replyTo = $bindable(null), onfile, onpoll }: { room: string; replyTo?: { id: string; name: string; text: string } | null; onfile: () => void; onpoll: () => void } = $props();

  const MAX_MS = 10 * 60 * 1000;
  /** The peaks kept with the message: at most 96, which each viewer fits to its space. */
  const MEMO_BARS = 96;

  let text = $state('');
  let menu = $state(false);
  let stickerMenu = $state(false);
  let sending = $state(false);
  let input: HTMLTextAreaElement | undefined = $state();
  /** The command typed for an LLM with no key: the popup asking for one. */
  let needKey = $state<string | null>(null);

  /** How many members the `@` list shows at most. */
  const NAMES_MAX = 8;
  /** Where the typing is in the text. */
  let caret = $state(0);
  /** The row of the `@` list that Enter takes. */
  let nameAt = $state(0);
  /** The `@` (its place in the text) whose list was put away with Escape. */
  let namesShut = $state<number | null>(null);

  /** The room's other members: a group's, or the friend of a chat with one person. */
  const others = $derived.by(() => {
    const s = app.social;
    if (!s) return [];
    if (room.startsWith('dm/')) return s.friends.filter((f) => f.room === room);
    return (s.groups.find((g) => room.startsWith(`${g.id}/`))?.members ?? []).filter((m) => m.id !== s.me.id);
  });
  /** The `@` being typed (where it is, and what follows it up to the typing), or null. */
  const tag = $derived.by(() => {
    const found = /(?:^|[^\p{L}\p{N}_])@([^@\n]{0,40})$/u.exec(text.slice(0, caret));
    return found ? { at: caret - found[1].length - 1, query: found[1].toLowerCase() } : null;
  });
  /** The members the list shows: those whose name, or nickname here, starts with what was typed. */
  const names = $derived.by(() => {
    const t = tag;
    if (!t || t.at === namesShut) return [];
    return others.filter((p) => p.name.toLowerCase().startsWith(t.query) || !!p.nickname?.toLowerCase().startsWith(t.query)).slice(0, NAMES_MAX);
  });
  $effect(() => {
    void tag?.query;
    nameAt = 0;
  });
  const readCaret = () => (caret = input?.selectionStart ?? text.length);

  /** Puts a member's name in for the `@` being typed, with a space after it. */
  async function pickName(name: string) {
    const t = tag;
    if (!t) return;
    const start = `${text.slice(0, t.at)}@${name} `;
    text = start + text.slice(caret).replace(/^ /, '');
    caret = start.length;
    namesShut = t.at;
    await tick();
    input?.focus();
    input?.setSelectionRange(start.length, start.length);
  }

  type Rec = { phase: 'recording' | 'stopped'; peaks: number[]; start: number; ms: number; blob: Blob | null; url: string | null; position: number | null };
  let rec = $state<Rec | null>(null);
  let recorder: MediaRecorder | null = null;
  let mic: Microphone | null = null;
  let analyser: AnalyserNode | null = null;
  let ctx: AudioContext | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;
  let player: HTMLAudioElement | null = null;

  /** A file waiting to be sent: `file` once the back end has taken it in, `url` a picture to show for it, `thumb` a video's thumbnail. */
  type Pending = { key: number; name: string; picture: boolean; file: Attached | null; url: string | null; thumb: Thumb | null };
  let pending = $state<Pending[]>([]);
  let nextKey = 0;

  const prefix = $derived(llmPrefix(text));
  const tone = $derived(rec ? 'memo' : prefix ? 'llm' : text.trim() || pending.length ? 'text' : '');
  /** Nothing to send, or a file is still being taken in. */
  const nothing = $derived((!text.trim() && !pending.length) || pending.some((p) => !p.file));

  onDestroy(() => {
    discard();
    for (const p of pending) drop(p);
  });

  /** Makes room for `count` more files; says so when not all of them fit. */
  function room_for(count: number): number {
    const free = Math.max(0, MAX_FILES - pending.length);
    if (count > free) app.fail(`A message carries up to ${MAX_FILES} files.`);
    return Math.min(count, free);
  }

  /** Adds one file: shown at once, usable once `take` (the back end taking it in) is done. */
  async function add(name: string, picture: boolean, url: string | null, take: () => Promise<Attached>) {
    const key = nextKey++;
    pending = [...pending, { key, name, picture, file: null, url, thumb: null }];
    const mine = () => pending.find((p) => p.key === key);
    try {
      const file = await take();
      // A video goes with a thumbnail, made before the file counts as ready to send.
      const thumb = isVideo(file) ? await makeVideoThumb(room, file) : null;
      const p = mine();
      // Taken off again while it was being taken in.
      if (!p) {
        if (thumb) release(thumb.hash);
        return void release(file.hash);
      }
      p.thumb = thumb;
      if (thumb && !p.url && isTauri()) {
        const bytes = await fileBytes(thumb.hash).catch(() => null);
        if (bytes && mine()) mine()!.url = URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));
      }
      p.file = file;
      p.name = file.name;
      p.picture = isPicture(file);
      // A dropped picture is shown from the copy the back end now has.
      if (!p.url && p.picture && file.size < SHOWN_PICTURE_MAX && isTauri()) {
        const bytes = await fileBytes(file.hash).catch(() => null);
        if (bytes && mine()) mine()!.url = URL.createObjectURL(new Blob([bytes], { type: file.mime }));
      }
    } catch (e) {
      const p = mine();
      if (p?.url) URL.revokeObjectURL(p.url);
      pending = pending.filter((x) => x.key !== key);
      app.fail(String(e));
    }
  }

  /** Files the page holds: picked in the Send File window, or pasted. */
  export function attachFiles(files: File[]) {
    for (const f of files.slice(0, room_for(files.length))) {
      const picture = f.type.startsWith('image/');
      void add(f.name || 'file', picture, picture && f.size < SHOWN_PICTURE_MAX ? URL.createObjectURL(f) : null, async () => stageChatFile(f.name || 'file', f.type, await f.arrayBuffer()));
    }
    input?.focus();
  }

  /** Files dropped on the window, by their paths. */
  export function attachPaths(paths: string[]) {
    for (const path of paths.slice(0, room_for(paths.length))) {
      void add(path.split(/[\\/]/).pop() ?? path, false, null, () => stageChatPath(path));
    }
    input?.focus();
  }

  /** The back end lets a file go, unless another one waiting here is the same file. */
  function release(hash: string) {
    if (!pending.some((p) => p.file?.hash === hash)) void unstageChatFile(hash).catch(() => {});
  }

  /** A file is taken off the message. */
  function drop(p: Pending) {
    pending = pending.filter((x) => x.key !== p.key);
    if (p.url) URL.revokeObjectURL(p.url);
    if (p.file) release(p.file.hash);
    if (p.thumb) release(p.thumb.hash);
  }

  // A clip picked in the clip browser to share here.
  $effect(() => {
    const clip = app.clipToShare;
    if (!clip) return;
    untrack(() => {
      app.clipToShare = null;
      if (room_for(1)) void add(clip.name, false, null, () => stageClip(clip.id));
      input?.focus();
    });
  });

  /** Files on the clipboard are added to the message; text is pasted as ever. */
  function paste(e: ClipboardEvent) {
    const files = [...(e.clipboardData?.files ?? [])];
    // Text copied from a document or a spreadsheet comes with a picture of itself: the text is what is meant.
    if (!files.length || e.clipboardData?.getData('text/plain') || rec || app.popup) return;
    // Only into this text box, or with nothing to type in under the keys: a paste into
    // another field (a poll's title, a search) is that field's.
    const target = e.target instanceof HTMLElement ? e.target : null;
    if (target && target !== input && (target.isContentEditable || target.matches('input, textarea, select'))) return;
    e.preventDefault();
    attachFiles(files);
  }

  async function send() {
    if (rec?.phase === 'stopped') return sendMemo();
    const t = text.trim();
    if (nothing || sending) return;
    sending = true;
    try {
      if (prefix) {
        const keys = await llmSettings();
        if (!(prefix.prefix === '/gpt' ? keys.gpt : keys.claude)) {
          needKey = prefix.prefix;
          return;
        }
      }
      if (pending.length) {
        const files = pending.map((p) => ({ name: p.file!.name, mime: p.file!.mime, hash: p.file!.hash, ...(p.thumb ? { thumb: { hash: p.thumb.hash, width: p.thumb.width, height: p.thumb.height, durationMs: p.thumb.durationMs } } : {}) }));
        await sendMessage(room, { type: 'files', text: t, files }, replyTo?.id ?? null);
        // Sent: the files are the message's now, and stay with the back end.
        for (const p of pending) if (p.url) URL.revokeObjectURL(p.url);
        pending = [];
      } else {
        await sendMessage(room, { type: 'text', text: t }, replyTo?.id ?? null);
      }
      text = '';
      replyTo = null;
    } catch (e) {
      app.fail(String(e));
    } finally {
      sending = false;
      input?.focus();
    }
  }

  async function record() {
    menu = false;
    // The microphone and its settings are the call's (Settings > Voice and Video > Voice).
    const vs = loadVoiceSettings();
    const context = new AudioContext({ sampleRate: MIC_RATE });
    const open = (device: string | null) => openMicrophone(context, { device, noiseSuppression: vs.noiseSuppression, suppressor: suppressorChoice(vs), echoCancellation: vs.echoCancellation });
    try {
      // The one chosen, or Windows' own if that one is gone.
      mic = await open(vs.input).catch((e) => {
        if (!vs.input) throw e;
        return open(null);
      });
    } catch (e) {
      void context.close();
      app.fail(`The microphone could not start: ${e instanceof Error ? e.message : e}`);
      return;
    }
    if (mic.problem) app.fail(mic.problem);
    ctx = context;
    analyser = ctx.createAnalyser();
    analyser.fftSize = 1024;
    mic.out.connect(analyser);
    // What is recorded is the microphone after its noise is taken out.
    const heard = ctx.createMediaStreamDestination();
    mic.out.connect(heard);
    const chunks: Blob[] = [];
    recorder = new MediaRecorder(heard.stream, { mimeType: 'audio/webm;codecs=opus', audioBitsPerSecond: 32000 });
    recorder.ondataavailable = (e) => e.data.size && chunks.push(e.data);
    recorder.onstop = () => {
      if (!rec) return;
      rec.blob = new Blob(chunks, { type: 'audio/webm' });
      rec.url = URL.createObjectURL(rec.blob);
      rec.phase = 'stopped';
      rec.position = 0;
    };
    recorder.start(250);
    rec = { phase: 'recording', peaks: [], start: Date.now(), ms: 0, blob: null, url: null, position: null };
    const buf = new Uint8Array(analyser.fftSize);
    timer = setInterval(() => {
      if (!rec || !analyser) return;
      analyser.getByteTimeDomainData(buf);
      let peak = 0;
      for (const v of buf) peak = Math.max(peak, Math.abs(v - 128));
      rec.peaks = [...rec.peaks, Math.min(255, peak * 3)];
      rec.ms = Date.now() - rec.start;
      if (rec.ms >= MAX_MS) stop();
    }, 100);
  }

  function stop() {
    if (timer) clearInterval(timer);
    timer = null;
    recorder?.stop();
    mic?.close();
    mic = null;
    void ctx?.close();
    ctx = null;
  }

  function discard() {
    stop();
    player?.pause();
    player = null;
    if (rec?.url) URL.revokeObjectURL(rec.url);
    rec = null;
  }

  async function sendMemo() {
    if (!rec?.blob || sending) return;
    sending = true;
    try {
      const bytes = await rec.blob.arrayBuffer();
      const peaks = rec.peaks.length > MEMO_BARS ? resample(rec.peaks, MEMO_BARS) : rec.peaks;
      await sendMessage(room, { type: 'memo', base64: toBase64(bytes), durationMs: rec.ms, peaks }, replyTo?.id ?? null);
      replyTo = null;
      discard();
    } catch (e) {
      app.fail(String(e));
    } finally {
      sending = false;
    }
  }

  function scrub(p: number) {
    if (!rec?.url) return;
    if (!player) {
      player = new Audio(rec.url);
      player.ontimeupdate = () => rec && player && (rec.position = player.currentTime / Math.max(0.001, rec.ms / 1000));
      player.onended = () => rec && (rec.position = 0);
    }
    player.currentTime = (p * rec.ms) / 1000;
    void player.play();
  }

  function openStickers() {
    stickerMenu = !stickerMenu;
    if (stickerMenu) void stickers.refresh().catch((e) => app.fail(String(e)));
  }

  /** A sticker goes as its picture file, like any picture sent; the app finds the file by the sticker's name. */
  async function sendSticker(name: string) {
    stickerMenu = false;
    try {
      if (!isTauri()) return app.say('Stickers are sent from the app, not the browser preview.');
      await sendMessage(room, { type: 'sticker', name }, replyTo?.id ?? null);
      replyTo = null;
    } catch (e) {
      app.fail(String(e));
    }
  }

  function keydown(e: KeyboardEvent) {
    if (names.length) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        nameAt = (nameAt + (e.key === 'ArrowDown' ? 1 : names.length - 1)) % names.length;
        return;
      }
      if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Tab') {
        e.preventDefault();
        void pickName(names[nameAt].name);
        return;
      }
      if (e.key === 'Escape') {
        namesShut = tag?.at ?? null;
        return;
      }
    }
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void send();
    }
  }

  function askForKey() {
    needKey = null;
    app.popup = { kind: 'settings', tab: 'llm' };
  }
</script>

<!-- Escape closes what is open here: the key question, else the + menu and the sticker picker. -->
<svelte:window onkeydown={(e) => e.key === 'Escape' && (needKey ? (needKey = null) : ((menu = false), (stickerMenu = false)))} onpaste={paste} />

{#if replyTo}
  <div class="reply">
    <span>Replying to <b>{replyTo.name}</b>: {replyTo.text}</span>
    <button aria-label="Cancel reply" onclick={() => (replyTo = null)}><Icon name="circle-x" size={16} /></button>
  </div>
{/if}
<div class="composer {tone}">
  {#if pending.length}
    <ul class="tray" aria-label="Files to send">
      {#each pending as p (p.key)}
        <li class="item" class:taking={!p.file} class:pictured={!!p.url}>
          {#if p.url}
            <img src={p.url} alt={p.name} draggable="false" />
          {:else}
            <Icon name="file" size={22} />
            <span class="about">
              <span class="pname">{p.name}</span>
              <span class="muted">{p.file ? formatBytes(p.file.size) : 'Adding…'}</span>
            </span>
          {/if}
          <button class="off" aria-label="Take {p.name} off the message" onclick={() => drop(p)}><Icon name="circle-x" size={16} /></button>
        </li>
      {/each}
    </ul>
  {/if}
  <div class="bar">
  {#if rec?.phase === 'recording'}
    <button class="side stop filled" aria-label="Stop recording" onclick={stop}><Icon name="square" size={20} /></button>
    <div class="under"><Waveform peaks={rec.peaks} mode="live" color="var(--c-love)" height={30} /></div>
    <span class="time">{Math.floor(rec.ms / 60000)}:{String(Math.floor(rec.ms / 1000) % 60).padStart(2, '0')}</span>
  {:else if rec?.phase === 'stopped'}
    <button class="side stop" aria-label="Throw away the recording" onclick={discard}><Icon name="circle-x" size={22} /></button>
    <Waveform peaks={rec.peaks} color="var(--c-love)" played="var(--c-rose)" progress={rec.position} height={30} onseek={scrub} />
  {:else}
    <div class="attach">
      <button class="side" aria-label="Attach" onclick={() => (menu = !menu)}><Icon name="circle-plus" size={24} /></button>
      {#if menu}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="veil" onclick={() => (menu = false)}></div>
        <div class="menu">
          <button onclick={() => ((menu = false), onfile())}><Icon name="upload" size={20} /> Send File</button>
          <button onclick={() => ((menu = false), onpoll())}><Icon name="poll" size={20} /> Create Poll</button>
          <button onclick={record}><Icon name="mic" size={20} /> Record Voice Memo</button>
        </div>
      {/if}
    </div>
    <div class="textwrap">
      {#if prefix}
        <div class="mirror" aria-hidden="true"><span class="llm-cmd">{prefix.prefix}</span>{prefix.rest}</div>
      {/if}
      <textarea bind:this={input} rows="1" placeholder="Message" bind:value={text} onkeydown={keydown} oninput={readCaret} onkeyup={readCaret} onclick={readCaret} onblur={() => (namesShut = tag?.at ?? null)} onfocus={() => (namesShut = null)} maxlength="4000" class:clear={!!prefix}></textarea>
      {#if names.length}
        <div class="menu names" role="listbox" aria-label="Members to name">
          {#each names as p, i (p.id)}
            <!-- Pressed, not clicked: the text box keeps the typing. -->
            <button role="option" aria-selected={i === nameAt} class:at={i === nameAt} onmousedown={(e) => (e.preventDefault(), void pickName(p.name))} onmouseenter={() => (nameAt = i)}>
              <Avatar person={p} size={24} bubble={false} />
              <span class="pname">{p.nickname || p.name}</span>
              {#if p.nickname && p.nickname !== p.name}<span class="muted">{p.name}</span>{/if}
            </button>
          {/each}
        </div>
      {/if}
    </div>
  {/if}
  {#if !rec}
    <div class="attach">
      <button class="side" aria-label="Stickers" aria-expanded={stickerMenu} onclick={openStickers}><Icon name="sticker" size={24} /></button>
      {#if stickerMenu}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="veil" onclick={() => (stickerMenu = false)}></div>
        <div class="menu stickers">
          {#if stickers.names?.length}
            <div class="sgrid">
              {#each stickers.names as name (name)}
                <button class="sticker" aria-label="Send the sticker {name}" onclick={() => sendSticker(name)}><img src={stickers.url(name)} alt="" draggable="false" /></button>
              {/each}
            </div>
          {:else if stickers.names}
            <p>No stickers yet.</p>
            <button onclick={() => ((stickerMenu = false), (app.popup = { kind: 'settings', tab: 'stickers' }))}><Icon name="upload" size={20} /> Add stickers in Settings</button>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
  <button class="side send" aria-label="Send" disabled={sending || (!rec && nothing) || rec?.phase === 'recording'} onclick={send}><Icon name="send" size={24} /></button>
  </div>
</div>

{#if needKey}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="veil dim" onclick={() => (needKey = null)}>
    <div class="ask" role="alertdialog" aria-label="An API key is needed" tabindex="-1" onclick={(e) => e.stopPropagation()}>
      <p>To use <span class="llm-cmd">{needKey}</span> please provide your <button class="key" onclick={askForKey}>API key</button></p>
    </div>
  </div>
{/if}

<style>
  .composer {
    --tone: var(--c-hl-med);
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: var(--btn-gap);
    min-height: 54px;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--tone);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  /* The files waiting to be sent, above the text. */
  .tray {
    display: flex;
    flex-wrap: wrap;
    gap: var(--btn-gap);
    margin: 0;
    padding: 0;
    list-style: none;
    max-height: 160px;
    overflow-y: auto;
  }
  .item {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    height: 64px;
    max-width: 220px;
    padding: 0 28px 0 var(--step);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-base);
    color: var(--c-subtle);
  }
  .item.pictured {
    padding: 0;
    overflow: hidden;
  }
  .item img {
    display: block;
    height: 100%;
    min-width: 64px;
    max-width: 220px;
    object-fit: cover;
  }
  /* Still being taken in: it cannot go yet. */
  .item.taking {
    opacity: var(--dim);
  }
  .about {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .pname {
    color: var(--c-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .off {
    position: absolute;
    top: 2px;
    right: 2px;
    display: flex;
    padding: var(--gap-xs);
    border: none;
    border-radius: 50%;
    background: var(--c-base);
    color: var(--c-subtle);
  }
  .off:hover {
    color: var(--c-love);
  }
  .composer.text {
    --tone: var(--c-text);
  }
  .composer.memo {
    --tone: var(--c-love);
  }
  .composer.llm {
    --tone: var(--c-foam);
  }
  .composer.text .send,
  .composer.memo .send,
  .composer.llm .send {
    color: var(--tone);
  }
  .side {
    width: var(--ctl-h);
    height: var(--ctl-h);
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .side:hover:not(:disabled) {
    color: var(--c-text);
    background: var(--c-overlay);
  }
  .stop {
    color: var(--c-love);
  }
  .stop:hover {
    color: var(--c-love) !important;
  }
  .filled :global(svg *) {
    fill: currentColor;
  }
  /* The live waveform runs right up to the stop square and goes out of sight under it. */
  .under {
    flex: 1;
    min-width: 0;
    display: flex;
    margin-left: -10px;
  }
  .send:disabled {
    opacity: var(--dim);
  }
  .time {
    color: var(--c-love);
    font-variant-numeric: tabular-nums;
  }
  .attach {
    position: relative;
  }
  .veil {
    position: fixed;
    inset: 0;
    z-index: 20;
  }
  .menu {
    position: absolute;
    /* A step above the text box, its edge over the text box's edge. */
    bottom: calc(var(--ctl-h) + 2 * var(--step));
    left: calc(-1 * var(--step));
    z-index: 21;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    width: 250px;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  .menu button {
    display: flex;
    align-items: center;
    gap: var(--step);
    min-height: 38px;
    padding: 0 var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    text-align: left;
  }
  .menu button:hover {
    background: var(--c-overlay);
  }
  /* The members an `@` can name: over the text, from its left edge. */
  .menu.names {
    bottom: calc(100% + var(--pad-1) + var(--step));
    left: 0;
  }
  .menu.names button.at {
    background: var(--c-overlay);
  }
  .menu.names .muted {
    font-size: var(--fs-xs);
  }
  /* The stickers open over the right end of the bar. */
  .menu.stickers {
    left: auto;
    right: calc(-1 * var(--step) - 46px);
    width: 340px;
  }
  .menu.stickers p {
    margin: 0;
    color: var(--c-subtle);
  }
  .sgrid {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: var(--btn-gap);
    max-height: 320px;
    overflow-y: auto;
  }
  .menu .sticker {
    position: relative;
    display: block;
    aspect-ratio: 1;
    min-height: 0;
    padding: 0;
    border-color: transparent;
  }
  .sticker img {
    position: absolute;
    inset: 4px;
    width: calc(100% - 8px);
    height: calc(100% - 8px);
    object-fit: contain;
  }
  .textwrap {
    position: relative;
    flex: 1;
    min-width: 0;
    display: grid;
  }
  textarea,
  .mirror {
    grid-area: 1 / 1;
    margin: 0;
    padding: var(--btn-gap) var(--gap-xs);
    font: inherit;
    line-height: 1.45;
    white-space: pre-wrap;
    word-wrap: break-word;
  }
  textarea {
    resize: none;
    max-height: 160px;
    border: none;
    background: none;
    outline: none;
    field-sizing: content;
  }
  textarea.clear {
    color: transparent;
    caret-color: var(--c-text);
  }
  .mirror {
    pointer-events: none;
    color: var(--c-text);
    overflow: hidden;
  }
  .dim {
    z-index: 60;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--scrim);
  }
  .ask {
    max-width: min(460px, 90vw);
    padding: var(--pad-2) calc(3 * var(--step) - var(--border-w));
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  .ask p {
    margin: 0;
    font-size: var(--fs-lg);
  }
  .key {
    padding: 0;
    border: none;
    background: none;
    color: var(--c-foam);
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  .reply {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--gap);
    margin-bottom: var(--btn-gap);
    padding: var(--gap-sm) var(--step);
    color: var(--c-subtle);
  }
  .reply span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .reply button {
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
</style>
