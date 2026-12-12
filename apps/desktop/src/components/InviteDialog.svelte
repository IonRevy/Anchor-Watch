<script lang="ts">
  /**
   * Inviting people to a group: add friends straight away (they get the group the next
   * time they are online), give out a code anyone can type (good for a day), or copy an
   * invite link (good for 7 days). The group's invites that still work are listed, each
   * with a button to take it back.
   */
  import { app } from '../lib/app.svelte';
  import { addToGroup, displayName, inviteLink } from '../lib/social';
  import Avatar from './Avatar.svelte';
  import FriendCode from './FriendCode.svelte';
  import Icon from './Icon.svelte';
  import InviteList from './InviteList.svelte';
  import Popover from './Popover.svelte';

  let { group }: { group: string } = $props();

  let note = $state('');
  /** Bumped when a link is made, so the list of links loads again. */
  let made = $state(0);
  const g = $derived(app.social?.groups.find((x) => x.id === group));
  const candidates = $derived((app.social?.friends ?? []).filter((f) => !g?.members.some((m) => m.id === f.id)));

  async function copy() {
    try {
      await navigator.clipboard.writeText(await inviteLink(group));
      note = 'Invite link copied. Anyone with it can join for 7 days.';
      made += 1;
    } catch (e) {
      note = String(e);
    }
  }

  async function add(id: string) {
    try {
      await addToGroup(group, id);
      await app.refresh();
    } catch (e) {
      note = String(e);
    }
  }
</script>

<Popover onclose={() => (app.popup = null)} width={400}>
  <span class="title">Invite to {g?.name ?? 'the group'}</span>
  <FriendCode {group} onmade={() => (made += 1)} />
  <button class="btn" onclick={copy}><Icon name="link" size={18} /> Copy an invite link instead</button>
  {#if note}<p class="muted">{note}</p>{/if}
  <InviteList {group} version={made} />
  <span class="muted">Friends</span>
  <div class="list">
    {#each candidates as f (f.id)}
      <div class="row">
        <Avatar person={f} size={36} />
        <span class="name">{displayName(f)}</span>
        <button class="btn" onclick={() => add(f.id)}>Add</button>
      </div>
    {:else}
      <p class="muted">All your friends are in this group already.</p>
    {/each}
  </div>
</Popover>

<style>
  .title {
    font-size: var(--fs-lg);
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .name {
    flex: 1;
  }
  p {
    margin: 0;
  }
</style>
