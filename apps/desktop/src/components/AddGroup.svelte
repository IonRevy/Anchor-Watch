<script lang="ts">
  /** Make a group, or join one from an invite link. */
  import { app } from '../lib/app.svelte';
  import { createGroup, redeemInvite } from '../lib/social';
  import Popover from './Popover.svelte';

  let name = $state('');
  let link = $state('');
  let note = $state('');
  let busy = $state(false);

  async function make() {
    if (!name.trim()) return;
    const id = await createGroup(name.trim());
    await app.refresh();
    app.openGroup(id);
    app.popup = null;
  }

  async function join() {
    if (!link.trim()) return;
    busy = true;
    note = 'Reaching them…';
    try {
      note = await redeemInvite(link.trim());
      await app.refresh();
      setTimeout(() => (app.popup = null), 1200);
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<Popover onclose={() => (app.popup = null)} width={420}>
  <span class="title">Make a group</span>
  <form onsubmit={(e) => (e.preventDefault(), void make())}>
    <input class="field" placeholder="Group name" bind:value={name} maxlength="40" />
    <button class="btn primary" disabled={!name.trim()}>Make</button>
  </form>
  <span class="title">Join a group</span>
  <form onsubmit={(e) => (e.preventDefault(), void join())}>
    <input class="field" placeholder="Type a code, or paste an invite link" bind:value={link} disabled={busy} />
    <button class="btn" disabled={busy || !link.trim()}>Join</button>
  </form>
  {#if note}<p class="muted">{note}</p>{/if}
</Popover>

<style>
  .title {
    font-size: var(--fs-lg);
  }
  form {
    display: flex;
    gap: var(--gap);
  }
  p {
    margin: 0;
  }
</style>
