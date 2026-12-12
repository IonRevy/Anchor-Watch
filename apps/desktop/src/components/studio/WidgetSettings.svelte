<script lang="ts">
  /**
   * The "Widget" entry of a widget source's effects: the settings every widget comes with
   * in the Studio (how wide it is laid out, its background and border), then the widget's
   * own, if its plugin gave it any. They change how the widget is drawn, before any effect,
   * so this entry is always first and cannot be removed.
   */
  import { shares } from '../../lib/plugin-share.svelte';
  import { plugins } from '../../lib/plugins.svelte';
  import { studioWidgets, WIDGET_DEFAULT, WIDGET_WIDTH } from '../../lib/widget/studio-settings.svelte';
  import Level from '../Level.svelte';
  import PluginSetting from '../PluginSetting.svelte';
  import Switch from '../Switch.svelte';

  let { part, name }: { part: string; name: string } = $props();

  const now = $derived(studioWidgets.of(part));
  // The widget's own settings, but for the ones about the chat.
  const own = $derived((plugins.part(part)?.part.settings ?? []).filter((s) => s.place !== 'chat'));
  const values = $derived({ ...shares.settingsOf(part), ...now.values });
  const percent = (v: number) => `${Math.round(v * 100)}%`;
</script>

<header><span>Widget</span><button class="btn" onclick={() => studioWidgets.reset(part)}>Reset</button></header>
<div class="settings">
  <p class="muted">{name}'s own settings, the same wherever it is shown in the Studio. It is drawn at the size it has on the canvas, so it stays sharp at any size.</p>
  <div class="param">
    <span class="lbl">Width</span>
    <Level
      value={now.width - WIDGET_WIDTH.min}
      max={WIDGET_WIDTH.max - WIDGET_WIDTH.min}
      step={WIDGET_WIDTH.step}
      mark={WIDGET_DEFAULT.width - WIDGET_WIDTH.min}
      label="Width"
      valuetext="{now.width} px"
      oninput={(v) => studioWidgets.set(part, { width: v + WIDGET_WIDTH.min })}
      onchange={(v) => studioWidgets.set(part, { width: v + WIDGET_WIDTH.min })}
    />
    <span class="val">{now.width} px</span>
  </div>
  <div class="param">
    <span class="lbl">Background</span>
    <Level value={now.background} max={1} step={0.01} mark={WIDGET_DEFAULT.background} label="Background" valuetext={percent(now.background)} oninput={(v) => studioWidgets.set(part, { background: v })} onchange={(v) => studioWidgets.set(part, { background: v })} />
    <span class="val">{percent(now.background)}</span>
  </div>
  <div class="row"><Switch checked={now.border} label="Border" onchange={(on) => studioWidgets.set(part, { border: on })} /><span>Border</span></div>
  {#if own.length}
    <hr />
    {#each own as s (s.key)}
      <PluginSetting setting={s} value={values[s.key] ?? s.default} onchange={(v) => studioWidgets.set(part, { values: { ...now.values, [s.key]: v } })} />
    {/each}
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
  .settings > p {
    margin: 0;
  }
  .param {
    display: grid;
    grid-template-columns: 120px minmax(0, 1fr) 64px;
    align-items: center;
    gap: var(--step);
  }
  .val {
    text-align: right;
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
</style>
