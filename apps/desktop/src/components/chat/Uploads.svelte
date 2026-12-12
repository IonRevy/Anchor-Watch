<script lang="ts">
  /**
   * Who is downloading a file from this PC, under the file in the chat: for each person
   * their picture, small, and beside it a bar of how far their download is with its
   * figures under it (how far, how fast, how much, about how long is left). No names.
   */
  import { app } from '../../lib/app.svelte';
  import { formatBytes, stopSending } from '../../lib/social';
  import Icon from '../Icon.svelte';
  import { timeLeft, transfers, type Up } from '../../lib/transfers.svelte';
  import Avatar from '../Avatar.svelte';

  let { hash }: { hash: string } = $props();

  const rows = $derived(transfers.up[hash] ?? []);

  function figures(r: Up): string {
    const far = `${Math.floor((r.have * 100) / r.size)}% · ${formatBytes(r.have)} of ${formatBytes(r.size)}`;
    if (r.state === 'done') return `Done · ${formatBytes(r.size)}`;
    if (r.state === 'paused') return `Paused · ${far}`;
    if (r.speed === null) return far;
    const left = r.speed > 0 ? timeLeft((r.size - r.have) / r.speed) : '';
    return `${far} · ${formatBytes(Math.round(r.speed))}/s${left ? ` · ${left}` : ''}`;
  }
</script>

{#if rows.length}
  <div class="uploads">
    {#each rows as r (r.peer)}
      {@const who = app.person(r.peer)}
      <div class="up">
        <Avatar person={who ?? { id: r.peer, name: '?', state: 'offline' }} size={24} bubble={false} />
        <div class="col">
          <div class="bar" class:paused={r.state === 'paused'} role="progressbar" aria-label="Their download" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.floor((r.have * 100) / r.size)}>
            <span style:width="{(r.have * 100) / r.size}%"></span>
          </div>
          <span class="figures muted">{figures(r)}</span>
        </div>
        {#if r.state !== 'done'}
          <button class="x" aria-label="Stop this download" onclick={() => void stopSending(r.peer, hash)}><Icon name="circle-x" size={18} /></button>
        {/if}
      </div>
    {/each}
  </div>
{/if}

<style>
  .uploads {
    display: flex;
    flex-direction: column;
    gap: var(--step);
    margin-top: var(--step);
  }
  .up {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .col {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .bar {
    height: 4px;
    border-radius: var(--r-pill);
    background: var(--c-hl-med);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--c-foam);
    transition: width 120ms linear;
  }
  .bar.paused span {
    background: var(--c-muted);
  }
  /* Stops their download: at the end of the row, across from their picture. */
  .x {
    flex: none;
    display: grid;
    place-items: center;
    width: calc(2 * var(--step));
    height: calc(2 * var(--step));
    padding: 0;
    border: 0;
    border-radius: var(--r-pill);
    background: none;
    color: var(--c-muted);
    cursor: pointer;
  }
  .x:hover,
  .x:focus-visible {
    color: var(--c-love);
    background: var(--c-hl-med);
  }
  .figures {
    font-size: var(--fs-xs);
    line-height: 1.2;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
