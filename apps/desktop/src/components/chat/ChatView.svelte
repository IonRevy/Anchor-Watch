<script lang="ts">
  /**
   * A room's messages and the text box. The newest come first from this PC and the members
   * online; scrolling to the top asks them for older ones. `/claude` and `/gpt` show in a
   * foam box and their answers come back as replies, marked with the LLM star in foam. A
   * reply right after the message it answers is joined to it by a line between the two
   * pictures; a reply further down quotes it instead.
   *
   * Files are not sent the moment they are chosen: picked, dropped on the chat or pasted
   * from the clipboard, they wait above the text box (`Composer`) until Send, so several go
   * as one message with a note. A message's pictures past what one person may send in
   * quick succession are held back: each is a box with Show instead of the picture.
   */
  import { onDestroy, onMount, tick } from 'svelte';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { mentions } from '../../lib/alerts';
  import { CHAT_AVATAR, copyPicture, displayName, llmPrefix, olderMessages, onChat, onChatHistory, onChatWaiting, onLlm, openRoom, PICTURE_BURST, PICTURE_BURST_MS, isPicture, readRoom, sendMessage, waitingMessages, type Message } from '../../lib/social';
  import Avatar from '../Avatar.svelte';
  import Icon from '../Icon.svelte';
  import Menu, { type MenuItem } from '../Menu.svelte';
  import Attachment from './Attachment.svelte';
  import Composer from './Composer.svelte';
  import FileItem from './FileItem.svelte';
  import LinkedText from './LinkedText.svelte';
  import { shares } from '../../lib/plugin-share.svelte';

  /** The widgets floating over the chat (App.svelte draws them): the list makes room above
   *  its oldest message. */
  const widgetHeight = $derived(shares.layerHeight);

  /** `dropsTaken`: something over the chat (the sound board, the share picker) takes dropped files. */
  let { room, dropsTaken = false }: { room: string; dropsTaken?: boolean } = $props();

  let messages = $state<Message[]>([]);
  /** Messages of ours that no one has yet (no one in the room can be reached), and
   *  whom a chat with one friend waits for. */
  let waiting = $state(new Set<string>());
  let waitingWho = $state<string | null>(null);
  let complete = $state(false);
  let loadingOlder = $state(false);
  let list: HTMLDivElement | undefined = $state();
  let fill: HTMLDivElement | undefined = $state();
  /** The list is at its newest message. Pictures, polls and files take their size after
   *  the list has scrolled down; while this holds, the list follows them down. */
  let pinned = true;

  function scrolled() {
    if (!list) return;
    pinned = list.scrollHeight - list.scrollTop - list.clientHeight < 80;
    if (list.scrollTop < 60) void older();
  }

  $effect(() => {
    if (!fill) return;
    const seen = new ResizeObserver(() => pinned && scrollDown());
    seen.observe(fill);
    // The list itself gets shorter when files wait above the text box: the newest message stays in sight.
    if (list) seen.observe(list);
    return () => seen.disconnect();
  });
  let replyTo = $state<{ id: string; name: string; text: string } | null>(null);
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let dialog = $state<'file' | 'poll' | null>(null);
  let thinking = $state<Record<string, string>>({});
  let pollTitle = $state('');
  let pollOptions = $state(['', '']);
  let dropHover = $state(false);
  let tickCount = $state(0);
  /** The text box: files chosen here are handed to it, to wait for Send. */
  let composer: Composer | undefined = $state();
  const offs: (() => void)[] = [];

  const title = $derived.by(() => {
    if (room.startsWith('dm/')) {
      const d = app.social?.dms.find((x) => x.room === room);
      const f = app.social?.friends.find((x) => x.room === room);
      return d?.name ?? (f ? displayName(f) : 'Chat');
    }
    return app.currentGroup?.channels.find((c) => c.room === room)?.name ?? '';
  });

  const byId = $derived(new Map(messages.map((m) => [m.id, m])));
  // A delete counts only for the author's own message: someone else's stays.
  const deleted = $derived(
    new Set(
      messages
        .filter((m) => m.body.type === 'delete' && byId.get((m.body as { target: string }).target)?.author === m.author)
        .map((m) => (m.body as { target: string }).target),
    ),
  );
  const shown = $derived(messages.filter((m) => m.body.type !== 'vote' && m.body.type !== 'delete' && !deleted.has(m.id)));

  /** The messages whose pictures are held back: with them, their author would have sent
   *  more than `PICTURE_BURST` pictures within `PICTURE_BURST_MS`. An app as it is sent
   *  refuses to send such a message; this is for one that does not. A message held back
   *  does not count against the next. */
  const held = $derived.by(() => {
    const out = new Set<string>();
    const sent = new Map<string, number[]>();
    for (const m of messages) {
      if (m.body.type !== 'files') continue;
      const pictures = m.body.files.filter(isPicture).length;
      if (!pictures) continue;
      const recent = (sent.get(m.author) ?? []).filter((ts) => ts > m.ts - PICTURE_BURST_MS);
      if (recent.length + pictures > PICTURE_BURST) out.add(m.id);
      else for (let i = 0; i < pictures; i++) recent.push(m.ts);
      sent.set(m.author, recent);
    }
    return out;
  });

  /** Gone from the page: a listener that is only set up after that is let go at once
   *  (setting one up takes a moment, and the chat may be left meanwhile). */
  let gone = false;
  const keep = async (listener: Promise<() => void>) => {
    const off = await listener;
    if (gone) off();
    else offs.push(off);
  };

  onMount(async () => {
    await Promise.all([
      keep(onChat((r, m) => {
        if (r !== room) return;
        if (!messages.some((x) => x.id === m.id)) {
          const atBottom = !list || list.scrollHeight - list.scrollTop - list.clientHeight < 80;
          messages = [...messages, m].sort((a, b) => a.ts - b.ts || a.id.localeCompare(b.id));
          tickCount++;
          void readRoom(room);
          if (atBottom) void tick().then(scrollDown);
        }
      })),
      keep(onChatHistory((r) => r === room && void load())),
      keep(onChatWaiting(() => void loadWaiting())),
      keep(onLlm((e) => {
        if (e.room !== room) return;
        if (e.thinking) thinking = { ...thinking, [e.message]: e.thinking };
        else {
          const { [e.message]: _, ...rest } = thinking;
          thinking = rest;
          if (e.error) app.fail(e.error);
        }
      })),
    ]);
    if (isTauri()) {
      await keep(
        getCurrentWebview().onDragDropEvent((e) => {
          // Only a drag that carries files: dragging inside the window (scrubbing a voice
          // memo, selecting text) is reported too, with no paths.
          // A popup over the chat (Settings, the sound board, the share picker) takes its own drops.
          if (e.payload.type === 'enter') dropHover = e.payload.paths.length > 0 && !app.popup && !dropsTaken;
          else if (e.payload.type === 'leave') dropHover = false;
          else if (e.payload.type === 'drop') {
            const was = dropHover;
            dropHover = false;
            // Checked again: the board or picker may have opened since the drag came in.
            if (!was || !e.payload.paths.length || app.popup || dropsTaken) return;
            dialog = null;
            composer?.attachPaths(e.payload.paths);
          }
        }),
      );
    }
  });

  onDestroy(() => {
    gone = true;
    offs.forEach((o) => o());
  });

  $effect(() => {
    void room;
    messages = [];
    waiting = new Set();
    complete = false;
    replyTo = null;
    void load();
  });

  /** Asks which of our messages here still wait to be sent. */
  async function loadWaiting() {
    const r = room;
    const got = await waitingMessages(r).catch(() => null);
    if (!got || r !== room) return;
    waiting = new Set(got.ids);
    waitingWho = got.who;
  }

  /** The last message that waits: the one the footnote goes under in full. */
  const lastWaiting = $derived([...shown].reverse().find((m) => waiting.has(m.id))?.id);
  /** What the footnote says: whom the chat waits for, and that the message goes by itself. */
  const waitingNote = $derived(
    room.startsWith('dm/')
      ? `${waitingWho ?? 'Your friend'} is offline or cannot be reached right now. This message will send once they are reachable again.`
      : 'No one in this group can be reached right now. This message will send once someone is reachable again.',
  );

  async function load() {
    const r = room;
    const got = await openRoom(r).catch((e) => (app.fail(String(e)), []));
    if (r !== room) return;
    const merged = new Map(messages.map((m) => [m.id, m]));
    for (const m of got) merged.set(m.id, m);
    messages = [...merged.values()].sort((a, b) => a.ts - b.ts || a.id.localeCompare(b.id));
    tickCount++;
    void loadWaiting();
    await tick();
    scrollDown();
    void app.refresh();
  }

  function scrollDown() {
    if (!list) return;
    list.scrollTop = list.scrollHeight;
    pinned = true;
  }

  async function older() {
    if (loadingOlder || complete || !messages.length || !list) return;
    loadingOlder = true;
    const before = list.scrollHeight;
    try {
      const page = await olderMessages(room, messages[0].id);
      complete = page.complete;
      const ids = new Set(messages.map((m) => m.id));
      messages = [...page.messages.filter((m) => !ids.has(m.id)), ...messages].sort((a, b) => a.ts - b.ts || a.id.localeCompare(b.id));
      await tick();
      list.scrollTop = list.scrollHeight - before;
    } finally {
      loadingOlder = false;
    }
  }

  function textOf(m: Message): string {
    switch (m.body.type) {
      case 'text':
      case 'llm':
        return m.body.text;
      case 'poll':
        return `Poll: ${m.body.title}`;
      case 'files':
        return m.body.text || m.body.files.map((f) => f.name).join(', ');
      case 'memo':
        return 'Voice memo';
      case 'call':
        return callText(m);
      default:
        return '';
    }
  }

  /** What a call's line says: who started it. */
  const callText = (m: Message) => (m.author === app.me?.id ? 'You started a call.' : `${nameOf(m.author)} started a call.`);
  /** The line of the call that is on and not answered or ignored: the last one from someone calling us now. It has Join and Ignore. */
  const openCall = $derived.by(() => {
    const callers = app.calling.filter((f) => f.room === room).map((f) => f.id);
    if (!callers.length) return null;
    return [...shown].reverse().find((m) => m.body.type === 'call' && callers.includes(m.author))?.id ?? null;
  });
  /** A line from the app, not from a person: an LLM's answer, a call. */
  const fromApp = (m: Message) => m.body.type === 'llm' || m.body.type === 'call';

  function nameOf(id: string) {
    const p = app.person(id);
    return p ? displayName(p) : 'Someone';
  }

  function context(e: MouseEvent, m: Message) {
    e.preventDefault();
    const items: MenuItem[] = [{ label: 'Reply', action: () => (replyTo = { id: m.id, name: nameOf(m.author), text: textOf(m).slice(0, 80) }) }];
    // A picture is copied as a picture: the one under the pointer, or the message's only one.
    const shown = (e.currentTarget as HTMLElement).querySelectorAll<HTMLImageElement>('.files .picture img');
    const under = e.target instanceof Element ? e.target.closest('.picture')?.querySelector('img') : null;
    const picture = under ?? (shown.length === 1 ? shown[0] : null);
    if (picture) items.push({ label: 'Copy picture', action: () => void copyPicture(picture).catch((err) => app.fail(String(err))) });
    // What was written is copied as text; of files sent with no note, their names.
    const text = m.body.type === 'files' ? (m.body.text ?? '') : textOf(m);
    if (text) items.push({ label: 'Copy text', action: () => void navigator.clipboard.writeText(text) });
    else if (!picture) items.push({ label: m.body.type === 'files' && m.body.files.length > 1 ? 'Copy file names' : 'Copy file name', action: () => void navigator.clipboard.writeText(textOf(m)) });
    if (m.author === app.me?.id) items.push({ label: 'Delete message', danger: true, action: () => void sendMessage(room, { type: 'delete', target: m.id }) });
    menu = { x: e.clientX, y: e.clientY, items };
  }

  /** Starts a new block when the author changes or five minutes pass. */
  function firstOfRun(i: number) {
    if (i === 0) return true;
    const a = shown[i - 1];
    const b = shown[i];
    return a.author !== b.author || b.ts - a.ts > 5 * 60_000 || fromApp(a) || fromApp(b) || !!b.replyTo;
  }

  /** Whether someone else's message names us with an `@`: it is shown in gold here. */
  function namesMe(m: Message) {
    const me = app.me;
    if (!me || m.author === me.id || (m.body.type !== 'text' && m.body.type !== 'files')) return false;
    return mentions(m.body.text ?? '', me.name);
  }

  /** Whether message `i` answers the one just before it. */
  function answersPrevious(i: number) {
    return i > 0 && !!shown[i].replyTo && shown[i].replyTo === shown[i - 1].id;
  }

  const timeText = (ts: number) => {
    const d = new Date(ts);
    const today = new Date().toDateString() === d.toDateString();
    return today ? d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }) : d.toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
  };

  function pickFile(e: Event) {
    const files = (e.currentTarget as HTMLInputElement).files;
    dialog = null;
    composer?.attachFiles([...(files ?? [])]);
  }

  async function sendPoll() {
    const options = pollOptions.map((o) => o.trim()).filter(Boolean);
    if (!pollTitle.trim() || options.length < 2) return app.fail('A poll needs a title and at least two options.');
    try {
      await sendMessage(room, { type: 'poll', title: pollTitle.trim(), options });
      dialog = null;
      pollTitle = '';
      pollOptions = ['', ''];
    } catch (e) {
      app.fail(String(e));
    }
  }
</script>

<section class="chat">
  <div class="list" bind:this={list} onscroll={scrolled} style:padding-top={widgetHeight ? `calc(${widgetHeight}px + 2 * var(--step))` : undefined}>
    <!-- The messages sit at the bottom, just above the text bar, and fill upward. -->
    <div class="fill" bind:this={fill}>
    {#if complete || !messages.length}
      <p class="start muted">{messages.length ? 'The beginning of what members online have.' : 'No messages yet. Messages are kept while a member who has them is online, or longer when someone saves the chat.'}</p>
    {:else if loadingOlder}
      <p class="start muted">Asking members for older messages…</p>
    {/if}
    {#each shown as m, i (m.id)}
      {@const first = firstOfRun(i)}
      {@const author = app.person(m.author)}
      {@const joinedUp = answersPrevious(i)}
      {@const joinedDown = i + 1 < shown.length && answersPrevious(i + 1)}
      {@const quoted = m.replyTo && !joinedUp ? byId.get(m.replyTo) : null}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="msg" class:first class:alt={i % 2 === 1} class:mention={namesMe(m)} oncontextmenu={(e) => context(e, m)}>
        {#if m.replyTo && !joinedUp}
          <div class="quote" style:--avatar="{CHAT_AVATAR}px"><span class="curve"></span>{quoted ? `${nameOf(quoted.author)}: ${textOf(quoted).slice(0, 100)}` : 'a message not here'}</div>
        {/if}
        <div class="line">
          <div class="gutter" class:up={joinedUp} class:down={joinedDown} class:pictured={first} style:--avatar="{CHAT_AVATAR}px">
            {#if first}
              {#if m.body.type === 'call'}
                <span class="bot-icon"><Icon name="volume-max" size={CHAT_AVATAR} /></span>
              {:else if m.body.type === 'llm'}
                <span class="bot-icon"><Icon name="llm" size={CHAT_AVATAR} /></span>
              {:else if author}
                <Avatar person={author} size={CHAT_AVATAR} bubble={false} />
              {:else}
                <Avatar person={{ id: m.author, name: '?', state: 'offline' }} size={CHAT_AVATAR} bubble={false} />
              {/if}
            {/if}
          </div>
          <div class="content">
            {#if first}
              <div class="head">
                <span class="who" class:bot={fromApp(m)}>{m.body.type === 'call' ? 'System' : m.body.type === 'llm' ? `${m.body.provider} · for ${nameOf(m.author)}` : nameOf(m.author)}</span>
                <span class="when">{timeText(m.ts)}</span>
              </div>
            {/if}
            {#if m.body.type === 'text'}
              {@const p = llmPrefix(m.body.text)}
              <div class="text">{#if p}<span class="llm-cmd">{p.prefix}</span><LinkedText text={p.rest} />{:else}<LinkedText text={m.body.text} />{/if}</div>
              {#if thinking[m.id]}<div class="muted thinking">Asking {thinking[m.id]}…</div>{/if}
            {:else if m.body.type === 'llm'}
              <div class="text"><LinkedText text={m.body.text} /></div>
            {:else if m.body.type === 'files'}
              {#if m.body.text}
                {@const p = llmPrefix(m.body.text)}
                <div class="text">{#if p}<span class="llm-cmd">{p.prefix}</span><LinkedText text={p.rest} />{:else}<LinkedText text={m.body.text} />{/if}</div>
                {#if thinking[m.id]}<div class="muted thinking">Asking {thinking[m.id]}…</div>{/if}
              {/if}
              <div class="files">
                {#each m.body.files as file, n (n)}
                  <FileItem {file} {room} held={held.has(m.id)} small={m.body.files.length > 1} />
                {/each}
              </div>
            {:else if m.body.type === 'call'}
              <div class="text">{callText(m)}</div>
              {#if m.id === openCall}
                <div class="callrow">
                  <button class="btn primary" onclick={() => void app.joinVoice(room)}>Join</button>
                  <button class="btn" onclick={() => app.ignoreCall(m.author)}>Ignore</button>
                </div>
              {/if}
            {:else}
              <Attachment body={m.body} {room} id={m.id} tick={tickCount} />
            {/if}
            {#if waiting.has(m.id)}
              <div class="waiting" role="note">{m.id === lastWaiting ? waitingNote : 'Waiting to send.'}</div>
            {/if}
          </div>
        </div>
      </div>
    {/each}
    </div>
  </div>
  <div class="bottom">
    <Composer bind:this={composer} {room} bind:replyTo onfile={() => (dialog = 'file')} onpoll={() => (dialog = 'poll')} />
  </div>
  {#if dropHover}
    <div class="drop">Drop to add to your message to {title}</div>
  {/if}
</section>

<!-- Escape closes the Send File or Create Poll window. -->
<svelte:window onkeydown={(e) => e.key === 'Escape' && dialog && (dialog = null)} />

{#if dialog === 'file'}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="veil" onclick={() => (dialog = null)}>
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <label class="filebox" onclick={(e) => e.stopPropagation()}>
      <span class="up"><Icon name="upload" size={96} /></span>
      <span class="big">Add files to your message.</span>
      <span class="muted">Drag and drop or click to open explorer.</span>
      <input type="file" multiple class="sr-only" onchange={pickFile} />
    </label>
  </div>
{:else if dialog === 'poll'}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="veil" onclick={() => (dialog = null)}>
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <form class="pollbox" onclick={(e) => e.stopPropagation()} onsubmit={(e) => (e.preventDefault(), void sendPoll())}>
      <span class="big">Create Poll</span>
      <div class="inner">
        <input class="field center" placeholder="Title" bind:value={pollTitle} maxlength="300" />
        <div class="opts">
          {#each pollOptions as _, i (i)}
            <div class="opt">
              <span class="radio"></span>
              <input class="plain" placeholder="Option {i + 1}" bind:value={pollOptions[i]} maxlength="100" />
              {#if pollOptions.length > 2}<button type="button" class="x" aria-label="Remove option" onclick={() => (pollOptions = pollOptions.filter((_, j) => j !== i))}><Icon name="circle-x" size={16} /></button>{/if}
            </div>
          {/each}
          {#if pollOptions.length < 10}
            <button type="button" class="opt addopt" onclick={() => (pollOptions = [...pollOptions, ''])}><Icon name="circle-plus" size={18} /> Add option</button>
          {/if}
        </div>
      </div>
      <div class="actions">
        <button type="button" class="btn" onclick={() => (dialog = null)}>Cancel</button>
        <button class="btn send-poll"><Icon name="send" size={18} /> Send poll</button>
      </div>
    </form>
  </div>
{/if}

{#if menu}
  <Menu {...menu} onclose={() => (menu = null)} />
{/if}

<style>
  .chat {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: var(--gap) calc(2 * var(--step)) var(--step);
    user-select: text;
    display: flex;
    flex-direction: column;
  }
  /* Pushes the messages to the bottom while they are fewer than the panel holds. Once
     they overflow the margin is nothing and the list scrolls as before (flex-end
     would cut off the oldest instead). */
  .fill {
    margin-top: auto;
  }
  .start {
    text-align: center;
    margin: calc(2 * var(--step)) 0;
  }
  .msg {
    padding: 1px var(--gap-sm);
    border-radius: var(--r-sm);
  }
  /* Every other message is shaded, so each is easy to follow across. */
  .msg.alt {
    background: var(--c-surface);
  }
  .msg:hover {
    background: var(--c-overlay);
  }
  /* A message that names us (`@name`): gold, shaded or not, pointed at or not. */
  .msg.mention {
    background: color-mix(in srgb, var(--c-gold) 20%, transparent);
  }
  .msg.mention:hover {
    background: color-mix(in srgb, var(--c-gold) 30%, transparent);
  }
  .msg.first {
    margin-top: calc(2 * var(--step));
  }
  .line {
    display: flex;
    gap: var(--step);
  }
  .gutter {
    position: relative;
    width: var(--avatar);
    flex: none;
    display: flex;
    justify-content: center;
    align-items: flex-start;
  }
  /* The line joining a reply to the message just before it: down from the first one's
     picture (or its first line) to the bottom of its row, and on through the gap above
     the reply to just short of the reply's picture. */
  .gutter.down::after,
  .gutter.up::before {
    content: '';
    position: absolute;
    left: calc(50% - 1px);
    width: 2px;
    border-radius: 1px;
    background: var(--c-hl-high);
  }
  .gutter.down::after {
    top: 10px;
    bottom: 0;
  }
  .gutter.down.pictured::after {
    top: calc(var(--avatar) + 4px);
  }
  .gutter.up::before {
    top: -16px;
    height: 12px;
  }
  .content {
    min-width: 0;
    flex: 1;
  }
  .head {
    display: flex;
    align-items: baseline;
    gap: var(--gap);
  }
  .who {
    color: var(--c-text);
  }
  .who.bot {
    color: var(--c-foam);
  }
  .when {
    color: var(--c-muted);
  }
  .text {
    white-space: pre-wrap;
    word-wrap: break-word;
    color: var(--c-text);
  }
  /* Join and Ignore under a call's line. */
  .callrow {
    display: flex;
    gap: var(--btn-gap);
    margin: var(--gap-sm) 0;
  }
  /* A message's files: side by side while there is room, each as wide as it is. */
  .files {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: var(--btn-gap);
    margin: var(--gap-xs) 0;
  }
  .waiting {
    margin-top: var(--gap-xs);
    color: var(--c-subtle);
    font-size: var(--fs-sm);
    font-style: italic;
  }
  .thinking {
    font-style: italic;
  }
  .bot-icon {
    display: flex;
    color: var(--c-foam);
  }
  .quote {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    /* The line comes up from the middle of the picture under it, whatever its size. */
    margin: 8px 0 2px calc(var(--avatar) / 2 - 1px);
    color: var(--c-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .curve {
    /* From the picture's middle to where the text beside it starts. */
    width: calc(var(--avatar) / 2 + 7px);
    height: 10px;
    margin-top: var(--gap);
    border-left: var(--border-w-2) solid var(--c-hl-high);
    border-top: var(--border-w-2) solid var(--c-hl-high);
    border-top-left-radius: var(--r-sm);
    flex: none;
  }
  /* The text box is a sub panel: a step inside the chat panel. */
  .bottom {
    padding: 0 var(--pad-1) var(--pad-1);
  }
  .drop {
    position: absolute;
    inset: var(--pad-1);
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w-2) dashed var(--c-iris);
    border-radius: var(--r-md);
    background: color-mix(in srgb, var(--c-base) 80%, transparent);
    font-size: var(--fs-lg);
    pointer-events: none;
  }
  .veil {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--scrim);
  }
  .filebox {
    width: min(620px, 90vw);
    height: 400px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--gap);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    cursor: pointer;
  }
  .filebox:hover {
    border-color: var(--c-iris);
  }
  .up {
    color: var(--c-subtle);
    margin-bottom: calc(2 * var(--step));
  }
  .big {
    font-size: var(--fs-lg);
  }
  .pollbox {
    width: min(620px, 90vw);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--step);
    padding: 22px var(--pad-1) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  .inner {
    width: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin-top: var(--btn-gap);
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  .center {
    text-align: center;
  }
  .opts {
    display: flex;
    flex-direction: column;
    padding: var(--gap-sm) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
  }
  .opt {
    display: flex;
    align-items: center;
    gap: var(--step);
    min-height: 40px;
    border-bottom: var(--border-w) solid var(--border);
  }
  .opt:last-child {
    border-bottom: none;
  }
  .radio {
    width: 18px;
    height: 18px;
    border: var(--border-w) solid var(--c-hl-high);
    border-radius: 50%;
    flex: none;
  }
  .plain {
    flex: 1;
    border: none;
    background: none;
    outline: none;
    min-height: 32px;
  }
  .x {
    padding: 0;
    border: none;
    background: none;
    color: var(--c-muted);
  }
  .addopt {
    border: none;
    background: none;
    color: var(--c-subtle);
    padding: 0;
  }
  .actions {
    align-self: flex-end;
    display: flex;
    gap: var(--btn-gap);
    margin: 0 var(--step) var(--step);
  }
  /* Polls send in the text color, as messages do. */
  .send-poll {
    border-color: var(--c-text);
  }
</style>
