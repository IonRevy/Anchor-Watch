<script lang="ts">
  /**
   * A group's log: every change to it (made, someone added or removed or leaving, a
   * rename, a channel, a new key), newest first. The log is what decides who is in the
   * group; each line was signed by the member it names. A line that did not count (it
   * lost to a removal, or its author was no longer in) is shown struck through.
   */
  import { app } from '../lib/app.svelte';
  import { groupLog, type GroupLogView } from '../lib/social';
  import Popover from './Popover.svelte';
  import Secret from './Secret.svelte';

  let { group }: { group: string } = $props();

  const g = $derived(app.social?.groups.find((x) => x.id === group) ?? null);
  let log = $state<GroupLogView | null>(null);
  let failed = $state('');

  // Read again whenever anything about the app's groups changes, so a line that
  // arrives while the log is open shows up.
  $effect(() => {
    void app.social;
    let alive = true;
    groupLog(group).then(
      (l) => alive && ((log = l), (failed = '')),
      (e) => alive && (failed = e instanceof Error ? e.message : String(e)),
    );
    return () => {
      alive = false;
    };
  });

  const entries = $derived([...(log?.entries ?? [])].reverse());
  const when = (ms: number) => new Date(ms).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
</script>

<Popover onclose={() => (app.popup = null)} width={520}>
  <span class="title">{g?.name ?? 'Group'} log</span>
  {#if log}
    {#if log.key}
      <div class="key">
        <span class="muted">Group key</span>
        <Secret value={log.key} what="the group key" />
        {#if !log.keyHeld}<span class="muted">Not received yet: it comes from the next member you meet.</span>{/if}
      </div>
    {/if}
    <ol class="log" aria-label="Group log">
      {#each entries as e (e.id)}
        <li class:void={!e.counted}>
          <time datetime={new Date(e.at).toISOString()}>{when(e.at)}</time>
          <span class="what">{e.text}</span>
          {#if !e.counted}<span class="tag">did not count</span>{/if}
        </li>
      {/each}
    </ol>
  {:else if failed}
    <span class="muted">{failed}</span>
  {:else}
    <span class="muted">Reading the log…</span>
  {/if}
</Popover>

<style>
  .title {
    font-size: var(--fs-lg);
  }
  /* The key's name on one line with the box it is behind. */
  .key {
    display: flex;
    align-items: center;
    gap: var(--step);
    min-width: 0;
  }
  .log {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0;
    list-style: none;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    overflow-y: auto;
    min-height: 0;
  }
  li {
    display: grid;
    grid-template-columns: 150px 1fr auto;
    align-items: baseline;
    gap: var(--gap);
    padding: var(--step) var(--pad-2);
  }
  li + li {
    border-top: var(--border-w) solid var(--border);
  }
  time {
    color: var(--c-subtle);
    font-size: var(--fs-sm);
    white-space: nowrap;
  }
  .what {
    min-width: 0;
    overflow-wrap: anywhere;
    user-select: text;
  }
  .void .what {
    color: var(--c-muted);
    text-decoration: line-through;
  }
  .tag {
    color: var(--c-muted);
    font-size: var(--fs-sm);
    white-space: nowrap;
  }
</style>
