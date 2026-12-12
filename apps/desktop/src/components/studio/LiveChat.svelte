<script lang="ts">
  /**
   * The streamer's Twitch, YouTube and Kick chat merged in one panel, with subs, money
   * and follows as lines among the messages, and a box to answer as the signed-in
   * account. The back end reads and sends (services.rs); this only shows.
   *
   * The services signed in to are named at the top. All are on at first; clicking one
   * filters it out: its lines are hidden and the box no longer sends to it, until it is
   * clicked again. The box sends to every service that is on.
   *
   * Messages fill from the bottom, just above the box. The panel follows new ones
   * unless the user has scrolled up to read; then a "New messages" button takes them
   * back down.
   */
  import { onDestroy, onMount, tick } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { SERVICE_NAME, amount, services, type ServiceId, type ServiceStatus, type StreamEvent } from '../../lib/streamServices.svelte';
  import Icon from '../Icon.svelte';

  const KEEP = 300;
  const MARK: Record<ServiceId, { letter: string; bg: string; fg: string }> = {
    twitch: { letter: 'T', bg: '#9146ff', fg: '#fff' },
    youtube: { letter: 'Y', bg: '#ff0033', fg: '#fff' },
    kick: { letter: 'K', bg: '#53fc18', fg: '#0b0e0f' },
  };

  type Line = StreamEvent & { key: string };

  let lines = $state.raw<Line[]>([]);
  let list = $state<HTMLElement | null>(null);
  let following = $state(true);
  let unseen = $state(false);
  let draft = $state('');
  /** The services filtered out: not shown, not sent to. */
  let off = $state<ServiceId[]>([]);
  let sending = $state(false);
  let n = 0;

  const signedIn = $derived(services.signedIn);
  /** Where the box sends: every service signed in that is not filtered out. */
  const targets = $derived(signedIn.filter((id) => !off.includes(id)));
  const shown = $derived(off.length ? lines.filter((l) => !off.includes(l.service)) : lines);
  /** "Twitch", "Twitch and YouTube", "Twitch, YouTube and Kick". */
  const targetNames = $derived.by(() => {
    const names = targets.map((id) => SERVICE_NAME[id]);
    return names.length > 1 ? `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}` : (names[0] ?? '');
  });

  function toggle(id: ServiceId) {
    off = off.includes(id) ? off.filter((x) => x !== id) : [...off, id];
    if (following) void tick().then(toBottom);
  }

  let stop: (() => void) | undefined;
  onMount(() => {
    stop = services.onEvent(add);
    void services.start();
  });
  onDestroy(() => {
    stop?.();
    void services.stop();
  });

  function add(e: StreamEvent) {
    const key = e.event.kind === 'chat' ? `${e.service}:${e.event.id}` : `n${n++}`;
    if (lines.some((x) => x.key === key)) return;
    const line = { ...e, key };
    lines = lines.length >= KEEP ? [...lines.slice(lines.length - KEEP + 1), line] : [...lines, line];
    if (following) void tick().then(toBottom);
    else if (!off.includes(e.service)) unseen = true;
  }

  function toBottom() {
    if (list) list.scrollTop = list.scrollHeight;
    following = true;
    unseen = false;
  }

  function scrolled() {
    if (!list) return;
    following = list.scrollHeight - list.scrollTop - list.clientHeight < 24;
    if (following) unseen = false;
  }

  function title(s: ServiceStatus): string {
    const name = SERVICE_NAME[s.service];
    if (s.state === 'connected') return `${name}: connected`;
    if (s.state === 'waiting') return `${name}: ${s.note || 'waiting'}`;
    if (s.state === 'failed') return `${name}: ${s.note || 'not connected.'}`;
    return s.state === 'connecting' ? `${name}: connecting…` : `${name}: off`;
  }

  /** What an event that is not a chat message says. */
  function notice(e: StreamEvent['event']): string {
    switch (e.kind) {
      case 'sub':
        return e.months > 1 ? `${e.author.name} subscribed, ${e.months} months` : `${e.author.name} subscribed`;
      case 'gift-subs':
        return `${e.author.name} gave ${e.count} ${e.count === 1 ? 'subscription' : 'subscriptions'}`;
      case 'money':
        return `${e.author.name} sent ${amount(e.unit, e.micros)}`;
      case 'follow':
        return `${e.author.name} followed`;
      case 'raid':
        return `${e.from} raided with ${e.viewers.toLocaleString()} ${e.viewers === 1 ? 'viewer' : 'viewers'}`;
      default:
        return '';
    }
  }

  async function send() {
    const text = draft.trim();
    if (!text || !targets.length || sending) return;
    sending = true;
    // Each service on its own: one that fails does not hold back the others.
    let sent = 0;
    for (const id of targets) {
      try {
        await services.send(id, text);
        sent++;
      } catch (e) {
        app.fail(`${SERVICE_NAME[id]}: ${e instanceof Error ? e.message : String(e)}`);
      }
    }
    if (sent) {
      draft = '';
      toBottom();
    }
    sending = false;
  }

  function keydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void send();
    }
  }
</script>

<section class="chat" aria-label="Live chat">
  <header>
    <h2>Live chat</h2>
    <div class="chips">
      {#each signedIn as id (id)}
        {@const s = services.of(id)}
        {#if s}
          {@const out = off.includes(id)}
          <button class="chip" class:off={out} aria-pressed={!out} aria-label={out ? `${SERVICE_NAME[id]}: filtered out. Show it again` : `${title(s)}. Filter it out`} onclick={() => toggle(id)}>
            <span class="dot {s.state}"></span>{SERVICE_NAME[id]}
          </button>
        {/if}
      {/each}
    </div>
  </header>

  {#if !signedIn.length && !lines.length}
    <div class="empty">
      <p>Sign in to Twitch, YouTube or Kick to see your chat here.</p>
      <button class="btn" onclick={() => (app.popup = { kind: 'settings', tab: 'studio-connections' })}>Open settings</button>
    </div>
  {:else}
    <div class="list" bind:this={list} onscroll={scrolled} role="log" aria-live="polite">
      <div class="fill"></div>
      {#if !shown.length}
        <p class="waiting muted">{lines.length ? 'Every message here is filtered out.' : 'Waiting for chat messages…'}</p>
      {/if}
      {#each shown as m (m.key)}
        {@const e = m.event}
        <p class="msg" class:notice={e.kind !== 'chat'} class:own={m.own}>
          <span class="mark" style:background={MARK[m.service].bg} style:color={MARK[m.service].fg} aria-label={SERVICE_NAME[m.service]}>{MARK[m.service].letter}</span>
          {#if e.kind === 'chat'}
            {#each e.author.badges as badge (badge.url)}
              {#await services.image(badge.url) then src}<img class="badge" {src} alt="" />{/await}
            {/each}
            <span class="author" style:color={e.author.color ?? 'var(--c-iris)'}>{e.author.name}</span>
            <span class="text"
              >{#each e.fragments as f, i (i)}{#if f.kind === 'emote'}{#await services.image(f.image.url)}{f.name}{:then src}<img class="emote" {src} alt={f.name} />{:catch}{f.name}{/await}{:else}{f.text}{/if}{/each}</span
            >
          {:else}
            <span class="text">{notice(e)}</span>
            {#if 'text' in e && e.text}<span class="said">{e.text}</span>{/if}
          {/if}
        </p>
      {/each}
    </div>
    {#if unseen}
      <button class="btn more" onclick={toBottom}>New messages</button>
    {/if}
    {#if signedIn.length}
      <div class="bar">
        <input class="field grow" maxlength="500" disabled={!targets.length} placeholder={targets.length ? `Message ${targetNames} chat` : 'Every service is filtered out'} aria-label="Chat message" bind:value={draft} onkeydown={keydown} />
        <button class="btn send" aria-label={targets.length ? `Send to ${targetNames}` : 'Send'} disabled={!draft.trim() || !targets.length || sending} onclick={send}><Icon name="send" size={18} /></button>
      </div>
    {/if}
  {/if}
</section>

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
  header {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--gap) var(--step);
    padding: calc(2 * var(--step)) calc(2 * var(--step)) var(--step);
    border-bottom: var(--border-w) solid var(--border);
  }
  h2 {
    flex: 1;
    margin: 0;
    font-size: var(--fs-lg);
    font-weight: var(--fw-bold);
    white-space: nowrap;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--btn-gap);
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: var(--btn-gap);
    padding: var(--gap-xs) var(--step);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-pill);
    background: var(--c-overlay);
    color: var(--c-subtle);
    font-size: var(--fs-xs);
    line-height: 18px;
  }
  .chip:hover {
    background: var(--c-hl-med);
  }
  /* Filtered out: no color left in it, the dot's included. */
  .chip.off {
    background: none;
    color: var(--c-muted);
  }
  .chip.off .dot {
    background: var(--c-muted);
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--c-muted);
  }
  .dot.connected {
    background: var(--c-foam);
  }
  .dot.connecting,
  .dot.waiting {
    background: var(--c-gold);
  }
  .dot.failed {
    background: var(--c-love);
  }
  .list {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
    overflow-y: auto;
    padding: var(--step) calc(2 * var(--step)) var(--step);
  }
  /* Takes the room the messages leave, so the first ones sit at the bottom. */
  .fill {
    flex: 1;
  }
  .msg {
    margin: 0;
    padding: var(--gap-sm) var(--btn-gap);
    border-radius: var(--r-sm);
    overflow-wrap: anywhere;
  }
  .msg:hover {
    background: var(--c-overlay);
  }
  .msg.notice {
    background: var(--c-overlay);
    color: var(--c-subtle);
    margin: var(--gap-xs) 0;
  }
  .msg.own .author {
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  .mark {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    margin-right: var(--btn-gap);
    border-radius: var(--r-xs);
    font-size: var(--fs-xs);
    font-weight: var(--fw-bold);
    line-height: 1;
    vertical-align: -2px;
  }
  .badge {
    width: 16px;
    height: 16px;
    margin-right: var(--gap-sm);
    vertical-align: -3px;
  }
  .emote {
    height: 24px;
    margin: -4px 1px;
    vertical-align: middle;
  }
  .author {
    margin-right: var(--btn-gap);
    font-weight: var(--fw-bold);
  }
  .text {
    color: var(--c-text);
  }
  .said {
    display: block;
    margin-left: 22px;
    color: var(--c-text);
  }
  .waiting {
    margin: var(--gap) var(--btn-gap);
  }
  .empty {
    display: flex;
    flex: 1;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: calc(2 * var(--step));
    padding: calc(3 * var(--step));
    text-align: center;
    color: var(--c-subtle);
  }
  .empty p {
    margin: 0;
  }
  .bar {
    display: flex;
    gap: var(--btn-gap);
    padding: var(--step) var(--step) var(--step);
    border-top: var(--border-w) solid var(--border);
  }
  .bar .grow {
    flex: 1;
    min-width: 0;
  }
  /* A square, as tall as the field beside it. */
  .bar .send {
    flex: none;
    width: var(--ctl-h);
    padding: 0;
  }
  .more {
    position: absolute;
    left: 50%;
    bottom: 70px;
    min-height: 30px;
    transform: translateX(-50%);
    border-color: var(--c-iris);
    background: var(--c-iris);
    color: var(--c-base);
    font-size: var(--fs-sm);
    box-shadow: var(--shadow);
  }
  .btn.more:hover:not(:disabled) {
    background: var(--c-rose);
    border-color: var(--c-rose);
  }
</style>
