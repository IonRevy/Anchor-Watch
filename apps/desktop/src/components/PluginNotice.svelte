<script lang="ts">
  /**
   * Says that something `from` is doing needs a plugin this PC does not have, and gets it:
   * one button asks them for it, fetches it, installs it, turns it on and runs its check,
   * and says what went wrong if any of that does.
   *
   * Nothing is sent to this PC that it did not ask for: the button is the asking.
   *
   * Fetching a plugin from another person is the temporary way (see the back end's
   * `plugin_exchange`). The way meant to stay is the plugin's own download page, which is
   * linked here already when the plugin names one; when every plugin does, the button
   * goes and the link stays.
   */
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onDestroy } from 'svelte';
  import { plugins } from '../lib/plugins.svelte';
  import { formatBytes } from '../lib/social';

  interface Offer {
    id: string;
    name: string;
    version: string;
    size: number;
    hash: string;
    page: string | null;
  }

  let {
    from,
    plugin,
    needs,
    ondone,
    ondismiss,
  }: {
    /** Who has it on. */
    from: { id: string; name: string };
    /** The plugin's id. */
    plugin: string;
    /** What it is needed for, to finish "… needs the X plugin": "This share in HEVC". */
    needs: string;
    /** It is installed and on. */
    ondone?: () => void;
    /** The user would rather go without: the notice is put away. */
    ondismiss?: () => void;
  } = $props();

  let offer = $state<Offer | null>(null);
  let step = $state<'asking' | 'offered' | 'none' | 'fetching' | 'done' | 'failed'>('asking');
  let received = $state(0);
  let error = $state('');
  let gone = false;
  let unlisten: (() => void) | undefined;

  const have = $derived(plugins.installed.some((p) => p.id === plugin && p.on));

  async function ask() {
    step = 'asking';
    try {
      offer = isTauri()
        ? await invoke<Offer>('plugin_offer', { from: from.id, id: plugin })
        : { id: plugin, name: 'NVENC', version: '0.1.0', size: 1_400_000, hash: '', page: null };
      step = 'offered';
    } catch {
      // Not on over there any more, or they went offline.
      step = 'none';
    }
  }
  // svelte-ignore state_referenced_locally
  if (!have) void ask();

  void listen<{ id: string; received: number; size: number }>('plugin-progress', (e) => {
    if (e.payload.id === plugin) received = e.payload.received;
  }).then((off) => (gone ? off() : (unlisten = off)));
  onDestroy(() => {
    gone = true;
    unlisten?.();
  });

  async function get() {
    if (!offer) return;
    step = 'fetching';
    received = 0;
    error = '';
    try {
      await invoke('get_plugin', { from: from.id, id: plugin });
      await plugins.load();
      step = 'done';
      ondone?.();
    } catch (e) {
      // It may have been installed and left off: the Plugins page shows it either way.
      await plugins.refresh();
      error = e instanceof Error ? e.message : String(e);
      step = 'failed';
    }
  }

  const openPage = () => offer?.page && void invoke('open_chat_link', { url: offer.page }).catch(() => {});
</script>

{#if !have || step === 'done'}
  <div class="notice" role="status">
    {#if step === 'done'}
      <span>{offer?.name ?? 'The plugin'} is added and turned on.</span>
    {:else if step === 'none'}
      <span>{needs} needs a plugin this PC does not have, and {from.name} is not offering it right now.</span>
      <button class="btn" onclick={ask}>Ask again</button>
    {:else if step === 'asking'}
      <span>{needs} needs a plugin this PC does not have. Asking {from.name} about it…</span>
    {:else}
      <span>
        {needs} needs the {offer?.name} plugin, which this PC does not have. {from.name} has it and can send it ({formatBytes(offer?.size ?? 0)}).
        A plugin can hold a program that runs on this PC: get it only from someone you trust.
      </span>
      {#if step === 'fetching'}
        <span class="muted">{offer && received < offer.size ? `Fetching… ${Math.floor((received / offer.size) * 100)}%` : 'Installing and turning it on…'}</span>
      {:else}
        <div class="acts">
          <button class="btn primary" onclick={get}>{step === 'failed' ? 'Try again' : `Get it from ${from.name}`}</button>
          {#if offer?.page}<button class="btn" onclick={openPage}>Open its download page</button>{/if}
          {#if ondismiss}<button class="btn" onclick={ondismiss}>Not now</button>{/if}
        </div>
      {/if}
      {#if step === 'failed'}<span class="error">{error}</span>{/if}
    {/if}
  </div>
{/if}

<style>
  .notice {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .acts {
    display: flex;
    gap: var(--btn-gap);
  }
  .error {
    color: var(--c-love);
  }
</style>
