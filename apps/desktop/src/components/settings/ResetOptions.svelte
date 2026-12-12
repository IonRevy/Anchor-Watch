<script lang="ts">
  /**
   * Settings › Privacy: Reset App (preferences and themes) and Delete All Data. Each
   * asks for the user's name to be typed before its button works. Either one restarts
   * the app: the deleting is done by the new run, before it opens anything (`reset.rs`).
   */
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { leaveGroup, removeFriend } from '../../lib/social';

  type Mode = 'preferences' | 'all';

  let asking = $state<Mode | null>(null);
  let typed = $state('');
  let busy = $state(false);

  const name = $derived(app.me?.name ?? '');
  const matches = $derived(typed.trim().toLowerCase() === name.trim().toLowerCase() && name.trim() !== '');

  function ask(mode: Mode) {
    asking = asking === mode ? null : mode;
    typed = '';
  }

  /** How long friends and groups get to hear we are leaving before the app restarts. */
  const GOODBYE_MS = 4000;

  async function run(mode: Mode) {
    if (!matches || busy) return;
    busy = true;
    try {
      if (!isTauri()) {
        app.say('In the app this would now restart and start fresh.');
        busy = false;
        return;
      }
      // Before anyone is told we are leaving: can it be done at all?
      await invoke('reset_ready');
      // Everything goes, the ID with it: tell friends and groups first, as far as they
      // can be reached now. To them we leave, rather than go quiet. Not waited on for
      // long, and not needed to go on.
      const s = app.social;
      if (s && mode === 'all') {
        const goodbyes = [...s.groups.map((g) => leaveGroup(g.id)), ...s.friends.map((f) => removeFriend(f.id))].map((p) => p.catch(() => {}));
        await Promise.race([Promise.all(goodbyes), new Promise((r) => setTimeout(r, GOODBYE_MS))]);
      }
      await invoke('reset_app', { mode });
      // The page's own preferences, in case the web view's storage outlives the restart.
      try {
        localStorage.clear();
      } catch {
        // The new run deletes the storage itself.
      }
      app.say('Restarting…');
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
      busy = false;
    }
  }
</script>

{#snippet confirm(mode: Mode, action: string)}
  <div class="confirm">
    <label class="lbl" for="reset-name">Type <b>{name}</b> to confirm</label>
    <div class="rowbtns">
      <!-- svelte-ignore a11y_autofocus -->
      <input id="reset-name" class="field grow" bind:value={typed} autofocus autocomplete="off" spellcheck="false" onkeydown={(e) => e.key === 'Enter' && run(mode)} />
      <button class="btn danger" disabled={!matches || busy} onclick={() => run(mode)}>{busy ? 'Working…' : action}</button>
      <button class="btn" disabled={busy} onclick={() => (asking = null)}>Cancel</button>
    </div>
  </div>
{/snippet}

<div class="card">
  <div class="head">
    <div class="text">
      <span class="title">Reset App</span>
      <p class="muted">Resets all user preferences and themes. Backup any themes you would like to keep before resetting Anchor Watch.</p>
      <p class="safe">Your UID, friends, and groups are preserved. Recordings, clips, stickers, and sound board buttons stay intact.</p>
    </div>
    <button class="btn danger" disabled={busy} onclick={() => ask('preferences')}>Reset App</button>
  </div>
  {#if asking === 'preferences'}{@render confirm('preferences', 'Reset')}{/if}
</div>

<div class="card">
  <div class="head">
    <div class="text">
      <span class="title">Delete All Data</span>
      <p class="muted">Deletes everything Anchor Watch keeps on this pc: UID, friends, groups, user preferences including themes, stickers, and sound board buttons are lost.</p>
      <p class="safe">Recordings and clips are spared.</p>
    </div>
    <button class="btn danger" disabled={busy} onclick={() => ask('all')}>Delete All Data</button>
  </div>
  {#if asking === 'all'}{@render confirm('all', 'Delete')}{/if}
</div>

<style>
  .card {
    display: flex;
    flex-direction: column;
    gap: var(--step);
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .head {
    display: flex;
    align-items: center;
    gap: calc(2 * var(--step));
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  .title {
    font-size: var(--fs-lg);
  }
  .safe {
    color: var(--c-foam);
  }
  .head .btn {
    flex: none;
    min-width: 150px;
    border-color: var(--c-love);
  }
  .confirm {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  .confirm b {
    color: var(--c-text);
    font-weight: var(--fw-bold);
    user-select: text;
  }
</style>
