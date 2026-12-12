<script lang="ts">
  /**
   * The entry a plugin's source comes with in its effects: this layer's own values of
   * the part's settings (a goal, a color, how many pieces). The plugin declared them; the
   * app draws them, as it does every setting. They change what the source's helper
   * draws, before any effect, so this entry is always first and cannot be removed.
   *
   * A part's texts (a goal's title) are the same on every layer of it, and are set in
   * the plugin's window.
   */
  import { plugins } from '../../lib/plugins.svelte';
  import { studio } from '../../lib/studioState.svelte';
  import PluginSetting from '../PluginSetting.svelte';

  let { layer, part, name }: { layer: number; part: string; name: string } = $props();

  const found = $derived(plugins.part(part));
  const settings = $derived(found?.part.settings ?? []);
  const values = $derived(studio.layer(layer)?.values ?? {});
  /** What a setting is on this layer: its own value, else what the plugin's window says a new one starts with. */
  const value = (key: string, otherwise: number) => values[key] ?? found?.part.values[key] ?? otherwise;
</script>

<header><span>{name}</span><button class="btn" disabled={!Object.keys(values).length} onclick={() => studio.setLayerValues(layer, {})}>Reset</button></header>
<div class="settings">
  {#if !found}
    <p class="muted">Its plugin is off, or cannot work on this PC, so it draws nothing. Turn it on in Settings › System › Plugins.</p>
  {:else}
    {#if found.part.about}<p class="muted">{found.part.about}</p>{/if}
    {#if found.part.problem}<p class="problem">{found.part.problem}</p>{/if}
    {#each settings as s (s.key)}
      <PluginSetting setting={s} value={value(s.key, s.default)} onchange={(v) => studio.setLayerValues(layer, { ...values, [s.key]: v })} />
    {/each}
    {#if found.part.texts.length}
      <p class="muted">{found.part.texts.map((t) => t.name).join(', ')}: set in {found.plugin.name}'s window, in Settings › System › Plugins, and the same on every layer of it.</p>
    {/if}
  {/if}
</div>

<style>
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--gap);
    padding: var(--pad-1) var(--pad-1) var(--btn-gap) var(--pad-2);
    color: var(--c-subtle);
  }
  .settings {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    padding: 0 var(--pad-2) var(--pad-2);
  }
  .muted {
    margin: 0;
  }
  .problem {
    margin: 0;
    color: var(--c-love);
  }
</style>
