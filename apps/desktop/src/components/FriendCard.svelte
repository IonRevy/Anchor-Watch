<script lang="ts">
  /**
   * Someone's card, beside the profile menu or the member list: their name and the words
   * both of you see (compare them once to be sure it is really them), Send Message, Call,
   * Change Nickname, and More Options, which flips the card over to Delete, Block and (when
   * opened from a group's member list) Kick from Group. Each asks for a second click.
   */
  import { app } from '../lib/app.svelte';
  import { askFriend, blockPerson, displayName, headerUrl, kickFromGroup, removeFriend, setNickname } from '../lib/social';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';

  let { id, group = null }: { id: string; group?: string | null } = $props();

  type Act = 'delete' | 'block' | 'kick';
  /** The way to them, in words. */
  const PATHS = {
    lan: 'On your network.',
    direct: 'Straight to their address on the internet.',
    udp: 'Over the media port, through both routers.',
    rendezvous: 'Through the rendezvous server.',
    via: 'Through a friend you both have.',
  } as const;
  let flipped = $state(false);
  let naming = $state(false);
  let nick = $state('');
  let confirm = $state<Act | null>(null);
  const groupName = $derived(app.social?.groups.find((g) => g.id === group)?.name ?? 'the group');

  const p = $derived(app.social?.friends.find((f) => f.id === id) ?? app.person(id));
  const friend = $derived(!!app.social?.friends.some((f) => f.id === id));

  /** Their header: the picture they chose to have behind their card. */
  let header = $state<string | null>(null);
  $effect(() => {
    const hash = p?.header;
    let alive = true;
    void headerUrl(id, hash).then((u) => alive && (header = u));
    return () => {
      alive = false;
    };
  });

  // The room is read before the card closes: closing it clears `id`, and `p` with it.
  function message() {
    const room = p?.room;
    if (!room) return;
    app.popup = null;
    app.card = null;
    app.openDm(room);
  }

  async function call() {
    const room = p?.room;
    if (!room) return;
    app.popup = null;
    app.card = null;
    await app.joinVoice(room);
  }

  async function saveNick() {
    await setNickname(id, nick.trim() || null);
    naming = false;
    await app.refresh();
  }

  const DONE: Record<Act, string> = {
    delete: 'Friend removed.',
    block: 'Blocked. They can no longer reach you.',
    kick: 'Taken out of the group.',
  };

  async function act(kind: Act) {
    if (confirm !== kind) {
      confirm = kind;
      return;
    }
    try {
      if (kind === 'delete') await removeFriend(id);
      else if (kind === 'block') await blockPerson(id);
      else if (group) await kickFromGroup(group, id);
    } catch (e) {
      return app.fail(String(e));
    }
    app.card = null;
    if (app.popup?.kind === 'member') app.popup = null;
    await app.refresh();
    app.say(DONE[kind]);
  }
</script>

{#if p}
  <div class="card" class:flipped>
    <div class="face front">
      {#if header}
        <div class="backdrop"><img src={header} alt="" draggable="false" /></div>
      {/if}
      <Avatar person={p} size={110} />
      <span class="name">{displayName(p)}</span>
      {#if p.nickname}<span class="muted">{p.name}</span>{/if}
      <span class="key">{p.safety ?? id}</span>
      {#if p.state !== 'offline' && p.path}
        <span class="muted hint">{p.path === 'via' && p.via ? `Through ${p.via}.` : PATHS[p.path]}{p.session ? ' Session key in use.' : ''}</span>
      {/if}
      {#if p.reach === 'theirs'}
        <span class="muted hint">They reach you, but you cannot reach them yet: your messages wait and go with the answer to their next hello{p.waiting ? ` (${p.waiting} waiting)` : ''}.</span>
      {:else if p.reach === 'ours'}
        <span class="muted hint">You reach them, but nothing from them has arrived lately.</span>
      {:else if p.state === 'offline' && p.waiting}
        <span class="muted hint">{p.waiting} message{p.waiting === 1 ? '' : 's'} waiting for them.</span>
      {/if}
      {#if naming}
        <form onsubmit={(e) => (e.preventDefault(), void saveNick())}>
          <!-- svelte-ignore a11y_autofocus -->
          <input class="field" bind:value={nick} placeholder={p.name} maxlength="40" autofocus onkeydown={(e) => e.key === 'Escape' && (naming = false)} />
        </form>
      {/if}
      {#if friend}
        <button class="btn wide" onclick={message}>Send Message</button>
        <button class="btn wide" onclick={call}>Call</button>
        <button class="btn wide" onclick={() => ((naming = !naming), (nick = p.nickname ?? ''))}>Change Nickname</button>
      {:else}
        <button class="btn wide" onclick={() => void askFriend(id).then((m) => app.fail(m)).catch((e) => app.fail(String(e)))}>Add Friend</button>
      {/if}
      <button class="btn wide" onclick={() => ((flipped = true), (confirm = null))}>More Options</button>
    </div>
    <div class="face back">
      <button class="back-btn" aria-label="Back" onclick={() => (flipped = false)}><Icon name="chevron-left" size={34} /></button>
      {#if friend}
        <button class="btn wide danger" onclick={() => act('delete')}>{confirm === 'delete' ? 'Click again to delete' : 'Delete'}</button>
      {/if}
      <button class="btn wide danger" onclick={() => act('block')}>{confirm === 'block' ? 'Click again to block' : 'Block'}</button>
      {#if group}
        <button class="btn wide danger" aria-label="Take {displayName(p)} out of {groupName}" onclick={() => act('kick')}><Icon name="user-x" size={18} /> {confirm === 'kick' ? 'Click again to kick' : 'Kick from Group'}</button>
      {/if}
    </div>
  </div>
{/if}

<style>
  .card {
    position: relative;
    width: 300px;
    height: 470px;
    perspective: 1200px;
  }
  .hint {
    font-size: var(--fs-sm);
    text-align: center;
    line-height: 1.3;
  }
  .face {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--btn-gap);
    padding: 26px var(--pad-2) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
    backface-visibility: hidden;
    transition: transform 0.45s;
  }
  /* The person's header behind the card's front: clear behind their picture, then
     under a shade of the card's own color so the words and buttons stay readable. */
  .front {
    isolation: isolate;
    overflow: hidden;
  }
  .backdrop {
    position: absolute;
    inset: 0;
    z-index: -1;
  }
  .backdrop img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .backdrop::after {
    content: '';
    position: absolute;
    inset: 0;
    background: linear-gradient(
      to bottom,
      transparent 0,
      transparent 50px,
      color-mix(in srgb, var(--c-base) 70%, transparent) 170px,
      color-mix(in srgb, var(--c-base) 86%, transparent) 100%
    );
  }
  .back {
    transform: rotateY(180deg);
    justify-content: center;
  }
  .flipped .front {
    transform: rotateY(-180deg);
  }
  .flipped .back {
    transform: rotateY(0deg);
  }
  .name {
    margin-top: var(--step);
    font-size: var(--fs-lg);
  }
  .key {
    color: var(--c-subtle);
    text-align: center;
    margin-bottom: var(--gap);
    user-select: text;
  }
  .wide {
    width: 100%;
  }
  form {
    width: 100%;
  }
  .back-btn {
    position: absolute;
    top: 18px;
    left: 18px;
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .back-btn:hover {
    color: var(--c-text);
  }
</style>
