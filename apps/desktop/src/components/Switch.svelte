<script lang="ts">
  interface Props {
    checked: boolean;
    label: string;
    onchange: (checked: boolean) => void;
    /** It cannot be changed now (a plugin that cannot work here). */
    disabled?: boolean;
  }

  let { checked, label, onchange, disabled = false }: Props = $props();
</script>

<button
  type="button"
  role="switch"
  aria-checked={checked}
  aria-label={label}
  class="switch"
  {disabled}
  onclick={() => onchange(!checked)}
>
  <span class="thumb"></span>
</button>

<style>
  .switch {
    position: relative;
    flex: none;
    width: 34px;
    height: 20px;
    padding: 0;
    border: 0;
    border-radius: var(--r-pill);
    background: var(--c-hl-med);
    cursor: pointer;
    transition: background 0.15s;
  }

  .switch[aria-checked='true'] {
    background: var(--c-iris);
  }

  .switch:disabled {
    opacity: var(--dim);
    cursor: not-allowed;
  }

  .thumb {
    position: absolute;
    top: 3px;
    left: 3px;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: var(--c-base);
    transition: transform 0.15s;
  }

  .switch[aria-checked='true'] .thumb {
    transform: translateX(14px);
  }
</style>
