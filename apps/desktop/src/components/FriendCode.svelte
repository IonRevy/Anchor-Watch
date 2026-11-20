<script lang="ts">
  /**
   * A friend code: twelve characters to read out or type, in place of an invite link. The
   * button asks for one (it takes a few seconds: the invite goes on the BitTorrent
   * network, where whoever types the code finds it), then the code is shown large, with
   * a button to copy it. A code works once, for a day: it is for one person. `group`
   * makes it a code into that group.
   */
  import { inviteCode } from '../lib/social';
  import Icon from './Icon.svelte';

  let { group = null, onmade }: { group?: string | null; onmade?: () => void } = $props();

  let code = $state('');
  let busy = $state(false);
  let note = $state('');

  async function make() {
    if (busy) return;
    busy = true;
    note = 'Making a code…';
    try {
      code = (await inviteCode(group)).code;
      note = group
        ? 'Whoever you give this code types it under Join a group. It works once, for a day; for several people, make a code each or copy a link.'
        : 'Your friend types this code where it says Add a friend. It works once, for a day.';
      onmade?.();
    } catch (e) {
      code = '';
      note = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(code);
      note = 'Code copied.';
    } catch (e) {
      note = String(e);
    }
  }
</script>

<button class="btn primary" onclick={make} disabled={busy}><Icon name="users" size={16} /> {group ? 'Get a code for this group' : 'Get a friend code'}</button>
{#if code}
  <div class="code">
    <span class="digits" aria-label="Friend code">{code}</span>
    <button class="btn" onclick={copy}>Copy</button>
  </div>
{/if}
{#if note}<p class="muted">{note}</p>{/if}

<style>
  .code {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .digits {
    flex: 1;
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    font-size: var(--fs-xl, 22px);
    letter-spacing: 0.08em;
    text-align: center;
    user-select: text;
  }
  p {
    margin: 0;
    user-select: text;
  }
</style>
