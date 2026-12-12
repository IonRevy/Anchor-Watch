<script lang="ts">
  import Icon from './Icon.svelte';
  import type { IconName } from '../lib/icons';

  interface Option {
    id: string;
    label: string;
    description?: string;
    /** Shown in place of the label, which is then the button's name. */
    icon?: IconName;
  }

  interface Props {
    options: Option[];
    value: string;
    label: string;
    onchange: (id: string) => void;
    disabled?: boolean;
    /** As wide as its place, the options sharing it evenly. */
    fill?: boolean;
  }

  let { options, value, label, onchange, disabled = false, fill = false }: Props = $props();

  // Arrow keys move between options, as in a native radio group.
  function onkeydown(event: KeyboardEvent) {
    const step = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : event.key === 'ArrowLeft' || event.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const i = options.findIndex((o) => o.id === value);
    const next = options[(i + step + options.length) % options.length];
    onchange(next.id);
    (event.currentTarget as HTMLElement).querySelector<HTMLElement>(`[data-id="${next.id}"]`)?.focus();
  }
</script>

<div class="segmented" class:fill role="radiogroup" aria-label={label} tabindex="-1" {onkeydown}>
  {#each options as option (option.id)}
    <button
      type="button"
      role="radio"
      aria-checked={option.id === value}
      tabindex={option.id === value ? 0 : -1}
      data-id={option.id}
     
      aria-label={option.icon ? option.label : undefined}
      {disabled}
      onclick={() => onchange(option.id)}
    >
      {#if option.icon}<Icon name={option.icon} size={20} />{:else}{option.label}{/if}
    </button>
  {/each}
</div>

<style>
  .segmented {
    display: inline-flex;
    padding: var(--gap-xs);
    border: var(--border-w) solid var(--border);
    border-radius: calc(var(--r-sm) + 3px);
    background: var(--c-surface);
  }

  .segmented.fill {
    display: flex;
  }

  .fill button {
    flex: 1;
  }

  button {
    display: grid;
    place-items: center;
    padding: var(--btn-gap) var(--pad-1);
    border: 0;
    border-radius: var(--r-sm);
    background: transparent;
    color: var(--c-subtle);
    cursor: pointer;
    white-space: nowrap;
  }

  button[aria-checked='true'] {
    background: var(--c-base);
    color: var(--c-text);
    box-shadow: 0 0 0 1px var(--c-hl-med);
  }

  button:disabled {
    cursor: default;
    opacity: var(--dim);
  }
</style>
