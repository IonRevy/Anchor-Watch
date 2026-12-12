<script lang="ts">
  /**
   * Under the member list: the Studio's panel. Closed, it is one row: whether the Studio
   * is live (the live icon, in red while it is), Clip while it records, and Launch
   * Studio. Launching it grows the panel upward to show Record and Go Live over a
   * divider, and closing it folds them away again. A stream or a recording carries on
   * with the Studio closed, and is ended by launching it again.
   *
   * Record is two buttons in one: the wide part starts (or stops) it, and the narrow part
   * past the divide, with the arrow, opens a list to make it the Clip Buffer button
   * instead, or Record again. What it was last is remembered.
   *
   * `compact` (the members' column shows only pictures): Launch Studio is a round
   * button the size of a member's picture, with the live icon, in red while the Studio is
   * live. The panel keeps the same room round it on every side.
   */
  import { onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { contextMenu } from '../../lib/menu.svelte';
  import { studio } from '../../lib/studioState.svelte';
  import Icon from '../Icon.svelte';

  let { compact = false }: { compact?: boolean } = $props();

  const live = $derived(studio.streaming);
  const recording = $derived(studio.recording);
  const buffer = $derived((recording?.mode ?? studio.recordMode) === 'cached');
  let arrow = $state<HTMLButtonElement>();

  /** The list under the arrow: the other thing the button can be. */
  function choose() {
    const r = arrow?.getBoundingClientRect();
    if (!r) return;
    const other = buffer ? { label: 'Record', mode: 'continuous' as const } : { label: 'Clip Buffer', mode: 'cached' as const };
    contextMenu.current = { x: r.left, y: r.bottom + 4, items: [{ label: other.label, action: () => studio.setRecordMode(other.mode) }] };
  }
  const failing = $derived(live && (studio.output?.state === 'failed' || studio.output?.state === 'retrying') ? studio.output.reason : '');

  onMount(() => studio.watch());
</script>

<div class="launcher" class:open={app.studio} class:compact>
  <!-- Folded away while the Studio is closed: not reachable by keyboard either. -->
  <div class="more" inert={!app.studio}>
    <div class="fold">
      <div class="actions">
        <div class="split" class:on={!!recording}>
          <button class="btn main" disabled={studio.busy} onclick={() => studio.record()}>
            {recording ? (buffer ? 'Stop buffer' : 'Stop') : buffer ? 'Clip Buffer' : 'Record'}
          </button>
          <!-- What it is cannot change while it runs. -->
          <button class="btn more-arrow" bind:this={arrow} aria-label={buffer ? 'Clip Buffer: choose Record instead' : 'Record: choose Clip Buffer instead'} aria-haspopup="menu" disabled={studio.busy || !!recording} onclick={choose}><Icon name="chevron-down" size={16} /></button>
        </div>
        <button class="btn" class:on={live} disabled={studio.busy} aria-label={live ? 'End the stream' : `Go live on ${studio.serviceName}`} onclick={() => studio.goLive()}>
          {live ? 'End stream' : 'Go Live'}
        </button>
      </div>
      {#if failing}<p class="err" role="alert">{failing}</p>{/if}
      <hr />
    </div>
  </div>
  <div class="row">
    {#if !compact}<span class="state" class:live><Icon name={live ? 'live' : 'live-off'} size={24} label={live ? 'Live' : 'Not live'} /></span>{/if}
    {#if recording}
      <button class="clip" class:round={compact} aria-label="Clip what was just recorded" onclick={() => (app.popup = { kind: 'studioClip' })}><Icon name="clip" size={20} /></button>
    {/if}
    {#if compact}
      <button class="btn launch small" class:primary={!live} class:live aria-label={live ? 'Launch Studio (live now)' : 'Launch Studio'} onclick={() => (app.studio = true)}><Icon name="live" size={22} /></button>
    {:else}
      <button class="btn launch" class:primary={!app.studio} onclick={() => (app.studio = !app.studio)}>{app.studio ? 'Close Studio' : 'Launch Studio'}</button>
    {/if}
  </div>
</div>

<style>
  .launcher {
    --fold-ms: 260ms;
    display: flex;
    flex-direction: column;
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  /* The rows over the divider: no height while closed, their own while open. The panel
     is at the bottom of its column, so growing taller is growing upward. */
  .more {
    display: grid;
    grid-template-rows: 0fr;
    transition: grid-template-rows var(--fold-ms) ease;
  }
  .open .more {
    grid-template-rows: 1fr;
  }
  .fold {
    min-height: 0;
    overflow: hidden;
    opacity: 0;
    transition: opacity var(--fold-ms) ease;
  }
  .open .fold {
    opacity: 1;
  }
  .actions {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: var(--btn-gap);
  }
  /* One button in two parts: the wide one does it, the narrow one past the divide lists
     what else it can be. */
  .split {
    display: flex;
    min-width: 0;
  }
  .split .main {
    flex: 1;
    border-top-right-radius: 0;
    border-bottom-right-radius: 0;
  }
  .split .more-arrow {
    flex: none;
    width: 30px;
    padding: 0;
    /* The divide is the one line between the two. */
    margin-left: calc(-1 * var(--border-w));
    border-top-left-radius: 0;
    border-bottom-left-radius: 0;
  }
  .split .more-arrow:disabled {
    color: var(--c-muted);
  }
  .split.on .more-arrow:disabled {
    color: color-mix(in srgb, var(--c-base) 55%, transparent);
  }
  .actions .btn {
    min-width: 0;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  /* Recording, or live: the button that ends it is red. */
  .actions .btn.on,
  .actions .split.on .btn {
    border-color: var(--c-love);
    background: var(--c-love);
    color: var(--c-base);
  }
  /* Between two red parts the divide is the panel's own color. */
  .actions .split.on .more-arrow {
    border-left-color: var(--c-base);
  }
  .actions .btn.on:hover:not(:disabled),
  .actions .split.on .main:hover:not(:disabled) {
    background: var(--c-rose);
    border-color: var(--c-rose);
  }
  .err {
    margin: var(--btn-gap) 0 0;
    color: var(--c-love);
    font-size: var(--fs-sm);
  }
  /* Kept to the right edge, and cut at the row's own: while the column widens from only
     pictures (the Studio launched from there) the row is narrower than what is in it.
     The button stays where it will be and the panel opens over it; it does not start
     past the window's edge and slide in. The cut leaves room for a focus ring. */
  .row {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: var(--btn-gap);
    overflow: clip;
    overflow-clip-margin: 4px;
  }
  .state {
    flex: none;
    display: flex;
    width: var(--ctl-h);
    height: var(--ctl-h);
    align-items: center;
    justify-content: center;
    color: var(--c-muted);
  }
  .state.live {
    color: var(--c-love);
  }
  .clip {
    display: flex;
    width: var(--ctl-h);
    height: var(--ctl-h);
    align-items: center;
    justify-content: center;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .clip:hover {
    background: var(--c-hl-med);
  }
  .launch {
    margin-left: auto;
    white-space: nowrap;
  }
  /* Only pictures in the column: a round button where a member's picture would be (as
     large), with as much of the panel over and under it as beside it. */
  .compact {
    padding: var(--pad-1) 0;
    align-items: center;
  }
  .compact .row {
    flex-direction: column;
    overflow: visible;
  }
  .clip.round,
  .launch.small {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 38px;
    height: 38px;
    min-height: 0;
    margin: 0;
    padding: 0;
    border-radius: 50%;
  }
  .launch.small.live {
    border-color: var(--c-love);
    background: var(--c-love);
    color: var(--c-base);
  }
  @media (prefers-reduced-motion: reduce) {
    .more,
    .fold {
      transition: none;
    }
  }
</style>
