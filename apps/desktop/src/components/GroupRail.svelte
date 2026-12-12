<script lang="ts">
  /**
   * The left rail: the profile picture (opens the profile menu), then one icon per group
   * in three states (selected with a ring, not selected, and not selected with unread
   * messages: a notch on the left), then + to make or join a group. Groups can be dragged
   * into another order.
   */
  import { app } from '../lib/app.svelte';
  import { setGroupOrder } from '../lib/social';
  import Avatar from './Avatar.svelte';
  import GroupIcon from './GroupIcon.svelte';
  import Icon from './Icon.svelte';

  let dragging = $state<string | null>(null);

  const me = $derived(app.me);
  const groups = $derived(app.social?.groups ?? []);

  function drop(target: string) {
    if (!dragging || dragging === target || !app.social) return;
    const ids = app.social.groups.map((g) => g.id);
    const from = ids.indexOf(dragging);
    const to = ids.indexOf(target);
    ids.splice(to, 0, ids.splice(from, 1)[0]);
    app.social.groups = ids.map((id) => app.social!.groups.find((g) => g.id === id)!);
    void setGroupOrder(ids);
    dragging = null;
  }
</script>

<nav class="rail" aria-label="Groups">
  {#if me}
    <button class="me" onclick={() => (app.popup = app.popup?.kind === 'profile' ? null : { kind: 'profile' })} aria-label="Profile and friends">
      <Avatar person={{ id: me.id, name: me.name, state: me.status, avatar: me.avatar, voice: me.voice, live: me.live }} size={58} />
    </button>
  {/if}
  <hr />
  <div class="groups">
    {#each groups as g (g.id)}
      {@const selected = app.group === g.id && !app.chats}
      <button
        class="group"
        class:selected
        class:unread={!selected && g.unread > 0}
       
        aria-label={g.unread ? `${g.name}, ${g.unread} unread` : g.name}
        aria-current={selected ? 'true' : undefined}
        draggable="true"
        ondragstart={() => (dragging = g.id)}
        ondragover={(e) => e.preventDefault()}
        ondrop={() => drop(g.id)}
        onclick={() => app.openGroup(g.id)}
      >
        <span class="tile"><GroupIcon group={g} /></span>
      </button>
    {/each}
    <button class="group add" aria-label="Make or join a group" onclick={() => (app.popup = { kind: 'addGroup' })}>
      <span class="tile"><Icon name="circle-plus" size={30} /></span>
    </button>
  </div>
</nav>

<style>
  .rail {
    width: 64px;
    flex: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    padding: 0 0 var(--step);
    min-height: 0;
  }
  .me {
    display: flex;
    padding: 0;
    border: none;
    background: none;
    border-radius: 50%;
  }
  /* As wide as the group icons, and a step from the picture above and the first icon
     below (each icon has 4px of its own around it). The channel panel's first divider
     is level with this one. */
  hr {
    width: 56px;
    margin-bottom: calc(var(--step) - 4px);
  }
  .groups {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 1px;
    overflow-y: auto;
    min-height: 0;
    width: 100%;
  }
  .group {
    position: relative;
    width: 64px;
    height: 64px;
    padding: var(--gap-sm);
    border: none;
    background: none;
    border-radius: calc(var(--r-md) + 4px);
    flex: none;
  }
  .tile {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 100%;
    height: 100%;
    border: var(--border-w) solid var(--c-hl-high);
    border-radius: var(--r-md);
    background: var(--c-base);
    color: var(--c-subtle);
    font-size: var(--fs-lg);
    transition: background 0.12s;
    /* A picture or two colors fill the tile to its rounded corners. */
    overflow: hidden;
  }
  .group:hover .tile {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  /* Selected: a solid ring the tile's own shape, a small gap out from it. */
  .group.selected .tile {
    background: var(--c-overlay);
    color: var(--c-text);
    border-color: var(--c-iris);
    outline: var(--border-w-2) solid var(--c-hl-high);
    outline-offset: 2px;
  }
  .group.unread::before {
    content: '';
    position: absolute;
    left: 0px;
    top: 50%;
    width: 4px;
    height: 18px;
    margin-top: -9px;
    border-radius: 2px 0px 0px 2px;
    background: var(--c-text);
  }
  .group.unread .tile {
    color: var(--c-text);
  }
  .add .tile {
    border-radius: 50%;
    border-style: solid;
    background: none;
  }
</style>
