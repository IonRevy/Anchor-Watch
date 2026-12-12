<script lang="ts">
  /**
   * The group's window: its icon (click to change it) and, under it, its name (click to
   * change it), then invite, add channels, see the log, leave.
   */
  import { tick } from 'svelte';
  import { app } from '../lib/app.svelte';
  import { editGroup, leaveGroup } from '../lib/social';
  import GroupIcon from './GroupIcon.svelte';
  import Icon from './Icon.svelte';
  import Popover from './Popover.svelte';

  // The group the card was opened for, whatever group is opened behind it meanwhile:
  // its name and its "leave" must never come to mean another group.
  const id = app.group;
  const g = $derived(app.social?.groups.find((x) => x.id === id) ?? null);
  let confirmLeave = $state(false);
  const close = () => (app.popup = null);

  /** The name while it is being typed; null: it is not. */
  let name = $state<string | null>(null);
  let box = $state<HTMLInputElement>();

  async function edit() {
    if (!g) return;
    name = g.name;
    await tick();
    box?.focus();
    box?.select();
  }

  /** Enter, or leaving the box: the name is the group's, if it is one and another. */
  async function rename() {
    const typed = name?.trim();
    name = null;
    if (!g || !typed || typed === g.name) return;
    await editGroup(g.id, { kind: 'rename', name: typed });
    await app.refresh();
  }

  function key(e: KeyboardEvent) {
    if (e.key !== 'Escape') return;
    // Only the typing is given up: the window stays.
    e.stopPropagation();
    name = null;
  }

  async function add(voice: boolean) {
    if (!g) return;
    await editGroup(g.id, { kind: 'addChannel', name: voice ? 'Voice' : 'Chat', voice });
    await app.refresh();
  }

  async function leave() {
    if (!g) return;
    if (!confirmLeave) return void (confirmLeave = true);
    if (app.me?.voice?.startsWith(`${g.id}/`)) await app.leaveVoice();
    await leaveGroup(g.id);
    close();
    await app.refresh();
  }
</script>

{#if g}
  <Popover onclose={close} at="panel" width={320}>
    <button class="icon" aria-label="Change the group's icon" onclick={() => (app.popup = { kind: 'groupIcon', group: g.id })}>
      <GroupIcon group={g} />
      <span class="edit"><Icon name="edit" size={26} /></span>
    </button>
    {#if name === null}
      <button class="title" aria-label="Group name: {g.name}. Click to change it" onclick={edit}>{g.name}</button>
    {:else}
      <form onsubmit={(e) => (e.preventDefault(), void rename())}>
        <input class="title typing" bind:this={box} bind:value={name} maxlength="40" aria-label="Group name" onblur={rename} onkeydown={key} />
      </form>
    {/if}
    <button class="btn" onclick={() => (app.popup = { kind: 'invite', group: g.id })}><Icon name="user-plus" size={18} /> Invite people</button>
    <button class="btn" onclick={() => add(false)}><Icon name="message-square-plus" size={18} /> Add a text channel</button>
    <button class="btn" onclick={() => add(true)}><Icon name="circle-plus" size={18} /> Add a voice channel</button>
    <button class="btn" onclick={() => (app.popup = { kind: 'groupLog', group: g.id })}><Icon name="logs" size={18} /> View log</button>
    <button class="btn danger" onclick={leave}><Icon name="user-x" size={18} /> {confirmLeave ? 'Click again to leave' : 'Leave group'}</button>
  </Popover>
{/if}

<style>
  .icon {
    position: relative;
    align-self: center;
    width: 84px;
    height: 84px;
    padding: 0;
    border: var(--border-w) solid var(--c-hl-high);
    border-radius: var(--r-md);
    background: var(--c-base);
    color: var(--c-subtle);
    font-size: 26px;
    overflow: hidden;
    cursor: pointer;
  }
  /* The shade and the edit icon over the icon while the pointer is on it, as over the
     profile picture. */
  .edit {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    color: var(--c-text);
    opacity: 0;
    transition: opacity 0.12s;
  }
  .icon:hover .edit,
  .icon:focus-visible .edit {
    opacity: 1;
  }
  .title {
    align-self: center;
    max-width: 100%;
    padding: var(--gap-xs) var(--pad-1);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: inherit;
    font: inherit;
    font-size: var(--fs-lg);
    text-align: center;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: text;
  }
  button.title:hover {
    border-color: var(--border);
  }
  form {
    display: flex;
    justify-content: center;
  }
  .typing {
    width: 100%;
    border-color: var(--c-foam);
    outline: none;
  }
  .btn {
    justify-content: flex-start;
  }
</style>
