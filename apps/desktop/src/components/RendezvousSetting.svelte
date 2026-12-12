<script lang="ts">
  import { onMount } from 'svelte';
  import { rendezvousServer, setRendezvousServer } from '../lib/backend';

  interface Props {
    /** Said before the offer to set one, while none is set. */
    intro: string;
  }

  let { intro }: Props = $props();
  const uid = $props.id();

  let current = $state<string | null>(null);
  let editing = $state(false);
  let draft = $state('');
  let busy = $state(false);
  let message = $state('');
  let problem = $state(false);

  onMount(async () => {
    current = await rendezvousServer().catch(() => null);
  });

  const display = (url: string) => url.replace(/^https?:\/\//, '').replace(/\/+$/, '');

  function edit() {
    draft = current ?? '';
    message = '';
    editing = true;
  }

  async function save(url: string | null) {
    busy = true;
    message = '';
    problem = false;
    try {
      const check = await setRendezvousServer(url);
      current = url ? url.trim().replace(/\/+$/, '') : null;
      editing = false;
      if (check) {
        message = check.reachable ? `${check.server} answers.` : check.message;
        problem = !check.reachable;
      }
    } catch (e) {
      message = e instanceof Error ? e.message : String(e);
      problem = true;
    } finally {
      busy = false;
    }
  }
</script>

<div class="rendezvous">
  {#if editing}
    <label for="{uid}-url">Rendezvous server</label>
    <div class="row">
      <input
        id="{uid}-url"
        type="url"
        bind:value={draft}
        placeholder="https://rdv.example.com"
        spellcheck="false"
        autocomplete="off"
        onkeydown={(e) => e.key === 'Enter' && draft.trim() && save(draft)}
      />
      <button class="plain" onclick={() => save(draft)} disabled={busy || !draft.trim()}>{busy ? 'Checking…' : 'Save'}</button>
    </div>
    <p class="muted small">
      Hosts and their viewers use the same one.
      <button class="link" onclick={() => (editing = false)}>Cancel</button>{#if current}
        · <button class="link" onclick={() => save(null)}>Remove it</button>{/if}
    </p>
  {:else if current}
    <p class="small">
      Rendezvous server: <strong>{display(current)}</strong>
      <button class="link" onclick={edit}>Change</button>
    </p>
  {:else}
    <p class="muted small">{intro} <button class="link" onclick={edit}>Set a rendezvous server</button></p>
  {/if}
  {#if message}
    <p class="small" class:problem role={problem ? 'alert' : 'status'}>{message}</p>
  {/if}
</div>

<style>
  .rendezvous {
    margin-top: var(--gap);
  }

  label {
    display: block;
    margin-bottom: var(--gap-sm);
    font-size: var(--fs-xs);
  }

  .row {
    display: flex;
    gap: var(--gap);
  }

  .row input {
    flex: 1;
    min-width: 0;
  }

  p {
    margin: var(--btn-gap) 0 0;
  }

  .small {
    font-size: var(--fs-xs);
  }

  .muted {
    color: var(--c-subtle);
  }

  .problem {
    color: var(--c-love);
  }

  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-iris);
    text-decoration: underline;
    font-size: inherit;
    cursor: pointer;
  }
</style>
