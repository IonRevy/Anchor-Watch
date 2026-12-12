<script lang="ts">
  /**
   * A value kept behind a box until it is clicked, and hidden again by a second click:
   * the UID in Settings, a group's key in its log.
   */
  let { value, what }: { value: string; /** What it is, for its label: "your UID". */ what: string } = $props();

  let shown = $state(false);
</script>

{#if shown}
  <button class="box shown" aria-label="Hide {what}" onclick={() => (shown = false)}><span class="value">{value}</span></button>
{:else}
  <button class="box" aria-label="Show {what}" onclick={() => (shown = true)}>Click to show</button>
{/if}

<style>
  .box {
    min-height: var(--ctl-h);
    min-width: 0;
    padding: var(--btn-gap) var(--pad-2);
    border: var(--border-w) dashed var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    color: var(--c-subtle);
    cursor: pointer;
  }
  .box.shown {
    border-style: solid;
    color: var(--c-text);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
    text-align: left;
  }
  .value {
    user-select: text;
  }
</style>
