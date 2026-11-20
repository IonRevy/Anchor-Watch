<script lang="ts">
  /**
   * One of a plugin's lists (`[[plugin.list]]`), in its window: rows the user adds and
   * removes, each with the fields the plugin declared. The app draws every field as it
   * draws its own settings; a plugin never draws anything here. A row shows as one
   * line until it is opened, and a field shows only while the choice it depends on
   * (`when`) has one of its values.
   *
   * A `studio` field picks something in the Studio from what is there now. What was
   * picked is kept by the Studio's own ids, with its name as it was, so a row still
   * reads right with the Studio closed, and says so when the thing is gone.
   */
  import { untrack } from 'svelte';
  import type { PluginList, PluginListField, PluginSetting, Row, StudioPick } from '../../lib/plugins.svelte';
  import { sourceName } from '../../lib/studio';
  import { VIDEO_EFFECTS } from '../../lib/studioEffects';
  import { studio } from '../../lib/studioState.svelte';
  import Icon from '../Icon.svelte';
  import PluginSetting_ from '../PluginSetting.svelte';

  let { list, rows, onchange }: { list: PluginList; rows: Row[]; onchange: (rows: Row[]) => void } = $props();

  /** The row whose fields are shown. */
  let open = $state<number | null>(null);

  // A sound is picked from the Studio's audio sources, which it may not have read yet.
  $effect(() => {
    if (list.field.some((f) => f.pick === 'audio-source')) untrack(() => void studio.loadAudio());
  });

  const fresh = (): Row => Object.fromEntries(list.field.map((f) => [f.key, f.kind === 'text' ? (f.default_text ?? '') : f.kind === 'studio' ? null : (f.default ?? (f.kind === 'slider' ? (f.min ?? 0) : 0))]));

  function add() {
    onchange([...rows, fresh()]);
    open = rows.length;
  }

  function remove(i: number) {
    onchange(rows.filter((_, n) => n !== i));
    open = null;
  }

  const set = (i: number, key: string, value: Row[string]) => onchange(rows.map((r, n) => (n === i ? { ...r, [key]: value } : r)));

  const number = (row: Row, f: PluginListField) => (typeof row[f.key] === 'number' ? (row[f.key] as number) : (f.default ?? 0));
  /** Whether a field is shown in this row. */
  const shown = (row: Row, f: PluginListField) => !f.when || f.when.is.includes(Math.round(Number(row[f.when.field] ?? 0)));
  /** A field as one of the app's own settings is described, for the control that draws those. */
  const asSetting = (f: PluginListField): PluginSetting => ({ key: f.key, name: f.name, kind: f.kind as PluginSetting['kind'], min: f.min, max: f.max, step: f.step, unit: f.unit, choices: f.choices, about: f.about, default: f.default ?? (f.kind === 'slider' ? (f.min ?? 0) : 0) });

  const effectName = (kind: string) => VIDEO_EFFECTS.find((e) => e.kind === kind)?.name ?? (kind === 'plugin' ? 'Plugin filter' : kind);

  /** Everything in the Studio a field can pick, each with the name it is listed by. */
  function options(f: PluginListField): StudioPick[] {
    const scenes = studio.saved.scenes;
    switch (f.pick) {
      case 'scene':
        return scenes.map((s) => ({ scene: s.id, name: s.name }));
      case 'layer':
        return scenes.flatMap((s) => s.layers.map((l) => ({ scene: s.id, layer: l.id, name: `${sourceName(l.source)} in ${s.name}` })));
      case 'effect':
        return scenes.flatMap((s) => s.layers.flatMap((l) => l.effects.map((e) => ({ scene: s.id, layer: l.id, effect: e.id, name: `${effectName(e.kind)} on ${sourceName(l.source)} in ${s.name}` }))));
      case 'audio-source':
        return studio.audio.map((a) => ({ source: a.id, name: a.name }));
      default:
        return [];
    }
  }
  const same = (a: StudioPick, b: StudioPick | null) => !!b && a.scene === b.scene && a.layer === b.layer && a.effect === b.effect && a.source === b.source;
  const picked = (row: Row, f: PluginListField) => (row[f.key] && typeof row[f.key] === 'object' ? (row[f.key] as StudioPick) : null);
  const NOTHING: Record<string, string> = { scene: 'There are no scenes yet.', layer: 'No scene has a source yet.', effect: 'No source has an effect yet: add one in the Studio’s Effects window.', 'audio-source': 'The Studio has no audio sources yet.' };

  /** A closed row in a few words: its first text, then what its choices say. */
  function summary(row: Row): string {
    const texts = list.field.filter((f) => f.kind === 'text' && shown(row, f) && String(row[f.key] ?? '').trim()).map((f) => String(row[f.key]).trim());
    const choice = list.field.filter((f) => f.kind === 'choice' && shown(row, f) && f.choices).at(-1);
    const does = choice ? choice.choices![Math.round(number(row, choice))] : '';
    return [texts[0] ?? `New ${list.row}`, does].filter(Boolean).join(' · ');
  }
  /** A row's own on/off switch, when the list has a switch called `on`. */
  const onSwitch = $derived(list.field.find((f) => f.key === 'on' && f.kind === 'switch'));
</script>

<div>
  <div class="head">
    <h3>{list.name}</h3>
    <span class="muted small">{rows.length} of {list.max}</span>
  </div>
  {#if list.about}<p class="muted small">{list.about}</p>{/if}
  {#each rows as row, i (i)}
    <div class="row" class:open={open === i} class:off={onSwitch && number(row, onSwitch) < 0.5}>
      <div class="line">
        <button class="summary" aria-expanded={open === i} onclick={() => (open = open === i ? null : i)}>
          <Icon name={open === i ? 'chevron-down' : 'chevron-right'} size={16} />
          <span>{summary(row)}</span>
        </button>
        <button class="btn icon" aria-label="Remove this {list.row}" onclick={() => remove(i)}><Icon name="trash" size={16} /></button>
      </div>
      {#if open === i}
        <div class="fields">
          {#each list.field as f (f.key)}
            {#if shown(row, f)}
              {#if f.kind === 'text'}
                <div class="param">
                  <label class="lbl" for="{list.key}-{i}-{f.key}">{f.name}</label>
                  <input id="{list.key}-{i}-{f.key}" class="field ctl" maxlength={f.most ?? 120} placeholder={f.hint ?? ''} value={String(row[f.key] ?? '')} onchange={(e) => set(i, f.key, e.currentTarget.value)} />
                  {#if f.about}<span class="muted about">{f.about}</span>{/if}
                </div>
              {:else if f.kind === 'studio'}
                {@const all = options(f)}
                {@const now = picked(row, f)}
                {@const at = all.findIndex((o) => same(o, now))}
                <div class="param">
                  <label class="lbl" for="{list.key}-{i}-{f.key}">{f.name}</label>
                  <select id="{list.key}-{i}-{f.key}" class="field ctl" value={at >= 0 ? String(at) : now ? 'gone' : ''} onchange={(e) => set(i, f.key, all[Number(e.currentTarget.value)] ?? null)}>
                    <option value="">Choose…</option>
                    {#if now && at < 0}<option value="gone">{now.name ?? 'Something'} (no longer there)</option>{/if}
                    {#each all as o, n (n)}<option value={String(n)}>{o.name}</option>{/each}
                  </select>
                  {#if !all.length}<span class="muted about">{NOTHING[f.pick ?? ''] ?? ''}</span>{:else if f.about}<span class="muted about">{f.about}</span>{/if}
                </div>
              {:else}
                <PluginSetting_ setting={asSetting(f)} value={number(row, f)} onchange={(v) => set(i, f.key, v)} />
              {/if}
            {/if}
          {/each}
        </div>
      {/if}
    </div>
  {/each}
  <div class="more">
    <button class="btn" disabled={rows.length >= list.max} onclick={add}><Icon name="circle-plus" size={16} /> Add a {list.row}</button>
  </div>
</div>

<style>
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  h3 {
    margin: 0;
  }
  .row {
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
  }
  .row + .row {
    margin-top: 6px;
  }
  .row.off .summary span {
    color: var(--c-muted);
  }
  .line {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px 4px 4px;
  }
  .summary {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 6px;
    min-width: 0;
    min-height: 32px;
    padding: 4px 6px;
    border-radius: var(--r-sm);
    color: var(--c-text);
    text-align: left;
  }
  .summary:hover {
    background: var(--c-overlay);
  }
  .summary span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fields {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 8px 12px 14px;
    border-top: var(--border-w) solid var(--border);
  }
  /* The same three columns the app's own settings are laid out in (PluginSetting). */
  .param {
    display: grid;
    grid-template-columns: 140px minmax(0, 1fr) 64px;
    align-items: center;
    gap: 4px 10px;
  }
  .param .ctl,
  .param .about {
    grid-column: 2 / 4;
  }
  .about {
    font-size: 12px;
  }
  .more {
    margin-top: 8px;
  }
  .more .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
</style>
