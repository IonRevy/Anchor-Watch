<script lang="ts">
  /**
   * The profile menu (from the picture at the top left): you, with mute, deafen and
   * settings; friends or chats; your friends. Clicking a friend opens their card beside
   * it. Adding a friend: copy your invite link and send it, or paste theirs; the invite
   * links you made that still work are listed there too, each with a button to take it
   * back. The menu opens over the picture at the top left, its own picture exactly on
   * top of that one, so the picture seems to stay put while the menu grows out of it.
   */
  import { app } from '../lib/app.svelte';
  import { acceptFriend, declineFriend, displayName, inviteCode, inviteLink, redeemInvite, setPresence } from '../lib/social';
  import Avatar from './Avatar.svelte';
  import FriendCard from './FriendCard.svelte';
  import Icon from './Icon.svelte';

  let link = $state('');
  let busy = $state(false);
  let note = $state('');
  /** The friend code just made, as shown. */
  let code = $state('');
  let making = $state(false);

  const me = $derived(app.me!);
  /** The rail's picture: the menu's own is as big and sits exactly over it. */
  const anchor = document.querySelector('.rail .me .avatar')?.getBoundingClientRect();
  const PICTURE = anchor?.width ?? 58;
  /**
   * Where the menu goes. Its border and padding come to one --step before its picture,
   * so it starts a step up and left of the rail's; whatever is still left between the
   * two pictures once the menu is laid out (a theme's sizes, a tall name) is measured
   * and taken off, so they match to the pixel.
   */
  let wrap = $state<HTMLDivElement>();
  let nudge = $state({ x: 0, y: 0 });
  const at = $derived({ top: (anchor?.top ?? 41) + nudge.y, left: (anchor?.left ?? 25) + nudge.x });
  $effect(() => {
    const mine = wrap?.querySelector('.menu > .me .avatar')?.getBoundingClientRect();
    if (!mine || !anchor) return;
    const off = { x: anchor.left - mine.left, y: anchor.top - mine.top };
    if (Math.abs(off.x) > 0.01 || Math.abs(off.y) > 0.01) nudge = { x: nudge.x + off.x, y: nudge.y + off.y };
  });
  const friends = $derived(
    [...(app.social?.friends ?? [])].sort((a, b) => {
      const rank = { online: 0, away: 1, offline: 2 };
      return rank[a.state] - rank[b.state] || displayName(a).localeCompare(displayName(b));
    }),
  );
  const requests = $derived(app.social?.requests ?? []);

  async function toggleStatus() {
    await setPresence({ status: me.status === 'away' ? 'online' : 'away' });
    await app.refresh();
  }

  // The same mute and deafen as the call panel and the hot keys use.
  const toggleMute = () => app.toggleMute();
  const toggleDeafen = () => app.toggleDeafen();
  const micOff = $derived(me.muted || me.deafened);

  async function copyInvite() {
    try {
      const l = await inviteLink(null);
      await navigator.clipboard.writeText(l);
      note = 'Your invite link is copied. Send it to a friend; it works for 7 days. Settings, Profile lists your invites.';
    } catch (e) {
      note = String(e);
    }
  }

  /** A friend code: it takes a few seconds (the invite goes on the network first). */
  async function getCode() {
    if (making) return;
    making = true;
    note = 'Making a code…';
    try {
      code = (await inviteCode(null)).code;
      note = 'Your friend types this code in the box below, on their side. It works once, for a day.';
    } catch (e) {
      // A code made earlier still works: it stays.
      note = e instanceof Error ? e.message : String(e);
    } finally {
      making = false;
    }
  }

  async function copyCode() {
    try {
      await navigator.clipboard.writeText(code);
      note = 'Code copied.';
    } catch (e) {
      note = String(e);
    }
  }

  async function redeem() {
    if (!link.trim()) return;
    busy = true;
    note = link.trim().length < 20 ? 'Looking the code up…' : 'Reaching them…';
    try {
      note = await redeemInvite(link.trim());
      link = '';
      await app.refresh();
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && ((app.popup = null), (app.card = null))} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={() => ((app.popup = null), (app.card = null))}></div>
<div class="wrap" bind:this={wrap} style:top="calc({at.top}px - var(--step))" style:left="calc({at.left}px - var(--step))">
  <section class="menu" aria-label="Profile">
    <header class="me">
      <Avatar person={{ id: me.id, name: me.name, state: me.status, avatar: me.avatar, voice: me.voice, live: me.live }} size={PICTURE} />
      <div class="who">
        <span class="name">{me.name}</span>
        <button class="status" onclick={toggleStatus} aria-label="Click to switch between online and away">{me.status === 'away' ? 'Away' : 'Online'}</button>
      </div>
      <div class="buttons">
        <button class="sq" class:off={micOff} disabled={me.deafened} onclick={toggleMute} aria-label={me.deafened ? 'Muted while deafened' : me.muted ? 'Unmute' : 'Mute'}><Icon name={micOff ? 'mic-off' : 'mic'} size={24} /></button>
        <button class="sq" class:off={me.deafened} onclick={toggleDeafen} aria-label={me.deafened ? 'Undeafen' : 'Deafen'}><Icon name={me.deafened ? 'headphone-off' : 'headphones'} size={24} /></button>
        <button class="sq" onclick={() => (app.popup = { kind: 'settings' })} aria-label="Settings"><Icon name="settings" size={24} /></button>
      </div>
    </header>
    <div class="switch">
      <button class:on={!app.chats} aria-label="Friends" onclick={() => app.closeChats()}><Icon name="users" size={26} /></button>
      <button class:on={app.chats} aria-label="Chats" onclick={() => ((app.popup = null), app.openChats())}><Icon name="messages-square" size={26} /></button>
    </div>
    <div class="friends">
      <div class="add">
        <div class="pair">
          <button class="btn primary" onclick={getCode} disabled={making}><Icon name="users" size={16} /> Get a friend code</button>
          <button class="btn" onclick={copyInvite}><Icon name="link" size={16} /> Copy an invite link</button>
        </div>
        {#if code}
          <div class="code">
            <span class="digits">{code}</span>
            <button class="btn" aria-label="Copy the friend code" onclick={copyCode}>Copy</button>
          </div>
        {/if}
        <form onsubmit={(e) => (e.preventDefault(), void redeem())}>
          <input class="field" aria-label="Add a friend: their code or invite link" placeholder="Add a friend: code or link" bind:value={link} disabled={busy} />
          <button class="btn" disabled={busy || !link.trim()}>Add</button>
        </form>
        <p class="note" role="status" aria-live="polite">{note}</p>
      </div>
      {#each requests as r (r.id)}
        <div class="request">
          <span class="rname">{r.name}</span>
          {#if r.outgoing}
            <span class="muted">asked</span>
          {:else}
            <button class="btn primary" onclick={() => void acceptFriend(r.id).then(() => app.refresh())}>Accept</button>
            <button class="btn" onclick={() => void declineFriend(r.id).then(() => app.refresh())}>Decline</button>
          {/if}
        </div>
      {/each}
      {#each friends as f (f.id)}
        <button class="friend" class:active={app.card === f.id} onclick={() => (app.card = app.card === f.id ? null : f.id)}>
          <Avatar person={f} size={56} />
          <span class="fname" class:offline={f.state === 'offline'}>{displayName(f)}</span>
        </button>
      {/each}
    </div>
  </section>
  {#if app.card}
    {#key app.card}
      <FriendCard id={app.card} />
    {/key}
  {/if}
</div>

<style>
  .veil {
    position: fixed;
    inset: 0;
    z-index: 40;
  }
  .wrap {
    position: fixed;
    bottom: 16px;
    z-index: 41;
    display: flex;
    gap: calc(2 * var(--step));
    align-items: flex-start;
    pointer-events: none;
  }
  .wrap > :global(*) {
    pointer-events: auto;
  }
  .menu {
    width: 380px;
    max-height: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--step);
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  /* The picture is a step from the menu's edge, the buttons two. */
  .me {
    display: flex;
    align-items: center;
    gap: calc(2 * var(--step));
    padding-right: var(--step);
  }
  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name {
    font-size: var(--fs-lg);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .status {
    align-self: flex-start;
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .status:hover {
    color: var(--c-text);
  }
  .buttons {
    display: flex;
    gap: var(--btn-gap);
  }
  .sq {
    width: 42px;
    height: 42px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .sq:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .sq:disabled {
    cursor: default;
  }
  .sq.off {
    color: var(--c-love);
  }
  .switch {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: var(--btn-gap);
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  .switch button {
    height: 46px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .switch button:hover,
  .switch button.on {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .friends {
    display: flex;
    flex-direction: column;
    gap: 1px;
    overflow-y: auto;
    min-height: 0;
    padding: var(--gap-sm);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  /* As in the member list: the pictures are a step from the box's edge and from each
     other, and the row behind one reaches 4px past it. */
  .friend {
    flex: none;
    display: flex;
    align-items: center;
    gap: calc(2 * var(--step));
    padding: var(--gap-sm);
    border: none;
    border-radius: var(--r-pill);
    background: none;
    text-align: left;
  }
  .friend:hover,
  .friend.active {
    background: var(--c-overlay);
  }
  .fname {
    font-size: var(--fs-lg);
  }
  .fname.offline {
    color: var(--c-muted);
  }
  .add {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin: var(--gap-sm) var(--gap-sm) 0;
    padding-bottom: var(--step);
  }
  .add form {
    display: flex;
    gap: var(--btn-gap);
  }
  .add form .field {
    flex: 1;
    min-width: 0;
  }
  .pair {
    display: flex;
    gap: var(--btn-gap);
  }
  .pair .btn {
    flex: 1;
    min-width: 0;
    justify-content: center;
    white-space: nowrap;
  }
  .code {
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .digits {
    flex: 1;
    font-family: var(--font-mono);
    font-size: var(--fs-lg);
    letter-spacing: 0.06em;
    text-align: center;
    user-select: text;
  }
  .note {
    margin: 0;
    color: var(--c-subtle);
    user-select: text;
  }
  .request {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    padding: var(--gap-sm);
  }
  .rname {
    flex: 1;
  }
</style>
