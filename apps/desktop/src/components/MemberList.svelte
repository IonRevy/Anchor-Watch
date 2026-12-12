<script lang="ts">
  /**
   * The group's members on the right: online, away (set by hand), then offline. Their
   * pictures are the size of the ones in the chat. Clicking someone opens their card
   * beside the list; clicking yourself opens your profile menu. `compact`: only the
   * pictures, in a column as wide as one.
   */
  import { app } from '../lib/app.svelte';
  import { askFriend, CHAT_AVATAR, displayName, type Person } from '../lib/social';
  import Avatar from './Avatar.svelte';
  import Menu, { type MenuItem } from './Menu.svelte';

  let { compact = false }: { compact?: boolean } = $props();

  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);

  const members = $derived(app.currentGroup?.members ?? []);
  const sections = $derived([
    members.filter((m) => m.state === 'online'),
    members.filter((m) => m.state === 'away'),
    members.filter((m) => m.state === 'offline'),
  ]);

  function open(p: Person, row?: HTMLElement) {
    const g = app.currentGroup;
    if (p.me || !g) {
      app.popup = { kind: 'profile' };
      return;
    }
    app.popup = { kind: 'member', id: p.id, group: g.id, top: row?.getBoundingClientRect().top ?? 120 };
  }

  function context(e: MouseEvent, p: Person) {
    e.preventDefault();
    if (p.me) {
      menu = { x: e.clientX, y: e.clientY, items: [{ label: 'Profile and friends', action: () => (app.popup = { kind: 'profile' }) }, { label: 'Settings', action: () => (app.popup = { kind: 'settings' }) }] };
      return;
    }
    const row = e.currentTarget as HTMLElement;
    const items: MenuItem[] = [{ label: 'Open card', action: () => open(p, row) }];
    if (!p.friend)
      items.push({
        label: 'Add friend',
        action: () =>
          void askFriend(p.id)
            .then((m) => app.say(m))
            .catch((err) => app.fail(String(err))),
      });
    menu = { x: e.clientX, y: e.clientY, items };
  }
</script>

<aside class="members" class:compact aria-label="Members">
  {#each sections as list, i (i)}
    {#if list.length}
      {#if i > 0 && sections.slice(0, i).some((s) => s.length)}<hr />{/if}
      {#each list as p (p.id)}
        <button class="member" class:off={p.state === 'offline'} onclick={(e) => open(p, e.currentTarget)} oncontextmenu={(e) => context(e, p)} aria-label={displayName(p)}>
          <Avatar person={p} size={CHAT_AVATAR} speaking={app.speaking.includes(p.id)} />
          {#if !compact}<span class="name">{displayName(p)}</span>{/if}
        </button>
      {/each}
    {/if}
  {/each}
</aside>

{#if menu}
  <Menu {...menu} onclose={() => (menu = null)} />
{/if}

<style>
  .members {
    height: 100%;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: var(--gap-sm);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  /* The pictures are a step from the panel's edge and from each other, and a divider
     is a step from the pictures above and below it and from the panel's edge. The row
     behind a picture reaches 4px past it on every side, hence the fours. */
  hr {
    width: auto;
    margin: var(--gap-sm);
  }
  .member {
    flex: none;
    display: flex;
    align-items: center;
    gap: calc(2 * var(--step));
    width: 100%;
    padding: var(--gap-sm);
    border: none;
    border-radius: var(--r-pill);
    background: none;
    text-align: left;
  }
  /* Only pictures: no room for a scroll bar beside them (the wheel still scrolls). */
  .compact {
    scrollbar-width: none;
  }
  .member:hover {
    background: var(--c-overlay);
  }
  .member.off .name {
    color: var(--c-muted);
  }
  .name {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-lg);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
