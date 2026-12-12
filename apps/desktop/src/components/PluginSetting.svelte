<script lang="ts">
  /**
   * One of a plugin's variables, drawn as the app draws its own: a slider, a switch, a
   * choice (buttons side by side, or a list when there are many), or a color.
   */
  import type { PluginSetting } from '../lib/plugins.svelte';
  import ColorField from './ColorField.svelte';
  import Level from './Level.svelte';
  import Segmented from './Segmented.svelte';
  import Select from './Select.svelte';
  import Switch from './Switch.svelte';

  let { setting, value, onchange }: { setting: PluginSetting; value: number; onchange: (v: number) => void } = $props();

  const min = $derived(setting.min ?? 0);
  const max = $derived(setting.max ?? 1);
  const step = $derived(setting.step ?? (max - min) / 100);
  /** As many decimals as its step has, at most two. */
  const shown = (v: number) => {
    const digits = Math.min(2, Math.max(0, -Math.floor(Math.log10(step) + 1e-9)));
    return `${v.toFixed(digits)}${setting.unit ?? ''}`;
  };
  /** A color is kept as the number 0xRRGGBB; the picker speaks `#rrggbb`. */
  const hex = (v: number) => `#${Math.max(0, Math.min(0xffffff, Math.round(v))).toString(16).padStart(6, '0')}`;
</script>

<div class="param" class:wide={setting.kind !== 'slider'}>
  <span class="lbl">{setting.name}</span>
  {#if setting.kind === 'slider'}
    <Level value={value - min} max={max - min} {step} mark={setting.default - min} label={setting.name} valuetext={shown(value)} oninput={(v) => onchange(v + min)} onchange={(v) => onchange(v + min)} />
    <span class="val">{shown(value)}</span>
  {:else if setting.kind === 'color'}
    <span class="ctl"><ColorField label={setting.name} value={hex(value)} oninput={(c) => onchange(parseInt(c.slice(1), 16))} /></span>
  {:else if setting.kind === 'switch'}
    <span class="ctl"><Switch checked={value >= 0.5} label={setting.name} onchange={(on) => onchange(on ? 1 : 0)} /></span>
  {:else if (setting.choices?.length ?? 0) <= 4}
    <span class="ctl"><Segmented label={setting.name} fill value={String(Math.round(value))} options={(setting.choices ?? []).map((c, i) => ({ id: String(i), label: c }))} onchange={(id) => onchange(Number(id))} /></span>
  {:else}
    <Select class="ctl" label={setting.name} value={String(Math.round(value))} options={(setting.choices ?? []).map((c, i) => ({ value: String(i), label: c }))} onchange={(v) => onchange(Number(v))} />
  {/if}
  {#if setting.about}<span class="muted about">{setting.about}</span>{/if}
</div>

<style>
  .param {
    display: grid;
    grid-template-columns: 140px minmax(0, 1fr) 64px;
    align-items: center;
    gap: var(--gap-sm) var(--step);
  }
  .wide :global(.ctl) {
    grid-column: 2 / 4;
  }
  .val {
    text-align: right;
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .about {
    grid-column: 2 / 4;
    font-size: var(--fs-xs);
  }
  /* The color swatch's size here (ColorField.svelte). */
  .ctl {
    --color-w: 56px;
    --color-h: 30px;
    --color-pad: var(--gap-xs);
  }
</style>
