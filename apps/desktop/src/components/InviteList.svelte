<script lang="ts">
  /**
   * This profile's invite links that still work, each with how many days it has left,
   * how often it was used, and a button to take it back (it stops working at once).
   * `group` keeps the list to one group's links (null: the friend links); left out, every
   * link is shown. The list loads again whenever `version` changes, for after a new link
   * is made.
   */
  import { INVITE_DAYS, listInvites, revokeInvite, type InviteView } from '../lib/social';

  let { group, version = 0, empty = 'None right now.' }: { group?: string | null; version?: number; /** What it says with no invites (the whole list only). */ empty?: string } = $props();

  let invites: InviteView[] = $state([]);
  let note = $state('');

  async function load() {
    try {
      const all = await listInvites();
      invites = group === undefined ? all : all.filter((i) => i.group === group);
    } catch (e) {
      note = String(e);
    }
  }

  $effect(() => {
    void version;
    void load();
  });

  // The whole list (in Settings) stays open a while: looked at again now and then, so
  // a code that was used or ran out goes.
  $effect(() => {
    if (group !== undefined) return;
    const again = setInterval(() => void load(), 5000);
    return () => clearInterval(again);
  });

  async function revoke(token: string) {
    try {
      await revokeInvite(token);
      await load();
    } catch (e) {
      note = String(e);
    }
  }

  const DAY = 86_400_000;
  const HOUR = 3_600_000;
  /** How long the invite has left: whole days for a link, hours for a code's last day;
   *  at least one while it still works. */
  function days(i: InviteView) {
    const left = (i.expiresMs ?? i.createdMs + INVITE_DAYS * DAY) - Date.now();
    if (left <= 0) return 'run out';
    if (left < DAY) {
      const hours = Math.max(1, Math.ceil(left / HOUR));
      return `${hours} ${hours === 1 ? 'hour' : 'hours'} left`;
    }
    const whole = Math.ceil(left / DAY);
    return `${whole} ${whole === 1 ? 'day' : 'days'} left`;
  }
  const uses = (i: InviteView) => (i.maxUses ? `used ${i.uses} of ${i.maxUses}` : i.uses === 1 ? 'used once' : `used ${i.uses} times`);
</script>

{#if invites.length}
  <div class="invites">
    {#each invites as i (i.token)}
      <div class="row">
        <span class="what">{i.group ? (i.groupName ?? 'A group') : 'Friend'}{i.code ? ` · code ${i.code}` : ' · link'}{i.code && i.codeLive === false ? ' (not on the network right now)' : ''}</span>
        <span class="muted">{days(i)} · {uses(i)}</span>
        <button class="btn" aria-label="Revoke the {i.code ? `code ${i.code}` : 'invite link'}" onclick={() => revoke(i.token)}>Revoke</button>
      </div>
    {/each}
  </div>
{:else if group === undefined}
  <p class="muted">{empty}</p>
{/if}
{#if note}<p class="muted">{note}</p>{/if}

<style>
  .invites {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--step);
    padding: var(--pad-1) var(--pad-1) var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  .what {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  p {
    margin: 0;
  }
</style>
