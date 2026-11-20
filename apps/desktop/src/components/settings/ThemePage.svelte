<script lang="ts">
  /**
   * Settings › System › Theme. At the top: the saved themes to choose from (files in the
   * app's `themes` folder), then Import, Export (asks where to save the file) and Save
   * as (asks for a name and keeps the theme in the folder: one of the user's own of that
   * name is replaced, one that comes with the app cannot be). Below: the variables the app is
   * drawn with, in lists (colors, fonts, borders, radius, spacing). A change applies at
   * once, here and in every open window, and is kept on this PC. The arrow beside a value
   * changed from the chosen theme's puts it back as that theme has it. The themes that come
   * with the app are never deleted.
   */
  import { onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import {
    BUILTIN,
    COLORS,
    THEME,
    builtinId,
    current,
    deleteNamed,
    exportToFile,
    firstFont,
    fontValue,
    importTheme,
    isValid,
    loadTheme,
    readNamed,
    saveNamed,
    savedThemes,
    saveTheme,
    sameTheme,
    setThemeName,
    systemFonts,
    themeName,
    withVar,
    type Theme,
    type ThemeVar,
  } from '../../lib/theme';

  let theme = $state<Theme>(loadTheme());
  /** What each variable is now, as its box shows it. */
  let values = $state<Record<string, string>>(read());
  let saved = $state<string[]>([]);
  /** The saved theme in use ('' for the default, or one that was never saved). */
  let chosen = $state(themeName());
  /** The chosen theme as it was chosen or saved: what the one on screen is compared with. */
  let baseline = $state<Theme>({});
  /** Changed since it was chosen or saved. Worked out, not remembered: the page is made
   *  again each time its tab is opened. */
  const edited = $derived(!sameTheme(theme, baseline));
  /** The window that asks for a name: what is typed in it, or null while it is closed. */
  let naming = $state<string | null>(null);
  let busy = $state(false);
  /** The fonts installed on this PC. */
  let fonts = $state<string[]>([]);
  /** The name typed is one of the themes that come with the app: those are not replaced. */
  const taken = $derived(naming !== null && BUILTIN.some((b) => b.name.toLowerCase() === naming?.trim().toLowerCase()));

  /** A theme of the user's own is chosen (not one that comes with the app). */
  const own = $derived(chosen !== '' && !chosen.startsWith('builtin:'));
  /** Changes that belong to no theme in the list: an imported file, edits to the default,
   *  or what is left on screen after its saved theme was deleted. */
  const unsaved = $derived(chosen === '' && Object.keys(theme).length > 0);
  /** What the list shows as chosen. */
  const shown = $derived(unsaved ? 'unsaved' : chosen || builtinId(BUILTIN[0].name));

  const say = (e: unknown) => app.say(e instanceof Error ? e.message : String(e));

  function read() {
    return Object.fromEntries(THEME.flatMap((g) => g.vars).map((v) => [v.name, current(v)]));
  }

  function use(next: Theme, name: string) {
    theme = next;
    saveTheme(theme);
    values = read();
    chosen = name;
    setThemeName(name);
    baseline = { ...next };
  }

  /** Sets one variable from its box; what the box cannot be is not taken, and the box
   *  shows again what the variable is. */
  function set(v: ThemeVar, value: string | null, box?: HTMLInputElement) {
    if (value !== null && !isValid(v, value)) {
      if (box) box.value = values[v.name];
      return;
    }
    theme = withVar(theme, v, value);
    saveTheme(theme);
    values = read();
  }

  /** A variable is not what the chosen theme has (the default's own value, for the
   *  default): its arrow is there to put it back. */
  const changed = (v: ThemeVar) => theme[v.name] !== baseline[v.name];

  /** Puts a variable back as the chosen theme has it. */
  function back(v: ThemeVar) {
    const next = { ...theme };
    if (baseline[v.name] === undefined) delete next[v.name];
    else next[v.name] = baseline[v.name];
    theme = next;
    saveTheme(theme);
    values = read();
  }

  async function refresh() {
    saved = await savedThemes().catch(() => []);
    if (chosen && !chosen.startsWith('builtin:') && !saved.includes(chosen)) {
      chosen = '';
      setThemeName('');
    }
  }

  onMount(async () => {
    void systemFonts().then((all) => (fonts = all), () => {});
    await refresh();
    // What the chosen theme is, to tell whether the one on screen was changed since.
    const builtin = BUILTIN.find((b) => builtinId(b.name) === chosen);
    if (builtin) baseline = { ...builtin.vars };
    else if (chosen) baseline = await readNamed(chosen).catch(() => ({}));
  });

  async function choose(name: string) {
    const builtin = BUILTIN.find((b) => builtinId(b.name) === name);
    if (builtin) return use({ ...builtin.vars }, builtin === BUILTIN[0] ? '' : name);
    try {
      use(await readNamed(name), name);
    } catch (e) {
      say(e);
      await refresh();
    }
  }

  async function picked(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    try {
      use(importTheme(await file.text()), '');
      baseline = {};
      app.say(`Theme loaded from ${file.name}. Save keeps it in your themes.`);
    } catch (err) {
      say(err);
    }
  }

  async function exportIt() {
    try {
      // The file's suggested name: the theme's, without the mark of a built-in one.
      const path = await exportToFile(chosen.replace(/^builtin:/, ''));
      if (path) app.say(`Theme exported to ${path}.`);
    } catch (e) {
      say(e);
    }
  }

  async function save() {
    const name = naming?.trim();
    if (!name || busy || taken) return;
    busy = true;
    try {
      const kept = await saveNamed(name);
      naming = null;
      await refresh();
      chosen = kept;
      setThemeName(kept);
      baseline = { ...theme };
      app.say(`Saved as ${kept}.`);
    } catch (e) {
      say(e);
    } finally {
      busy = false;
    }
  }

  async function remove() {
    // Only a theme of the user's own: the ones that come with the app stay.
    if (!own) return;
    const name = chosen;
    try {
      await deleteNamed(name);
      // What is on screen stays; it is just no longer a saved theme.
      chosen = '';
      setThemeName('');
      baseline = {};
      await refresh();
      app.say(`Deleted the theme ${name}.`);
    } catch (e) {
      say(e);
    }
  }
</script>

<div class="rowbtns">
  <select class="field themes" aria-label="Themes" value={shown} onchange={(e) => void choose(e.currentTarget.value)}>
    {#if unsaved}<option value="unsaved">Not saved yet</option>{/if}
    {#each BUILTIN as b (b.name)}
      <option value={builtinId(b.name)}>{b.name}{builtinId(b.name) === shown && edited ? ' (changed)' : ''}</option>
    {/each}
    {#if saved.length}
      <optgroup label="Your themes">
        {#each saved as name (name)}
          <option value={name}>{name}{name === chosen && edited ? ' (changed)' : ''}</option>
        {/each}
      </optgroup>
    {/if}
  </select>
  <label class="btn">Import <input type="file" accept=".json,application/json" class="sr-only" onchange={picked} /></label>
  <button class="btn" onclick={exportIt}>Export</button>
  <button class="btn primary" onclick={() => (naming = own ? chosen : '')}>Save as</button>
  {#if own}<button class="btn danger" aria-label="Delete the saved theme {chosen}" onclick={remove}>Delete</button>{/if}
</div>

{#each THEME as g (g.group)}
  <h2>{g.group}</h2>
  <div class="vars">
    {#each g.vars as v (v.name)}
      <div class="var">
        <span class="label">{v.label}</span>
        <code>{v.name}</code>
        {#if v.kind === 'color'}
          <span class="control">
          <input type="color" aria-label={v.label} value={values[v.name]} oninput={(e) => set(v, e.currentTarget.value)} />
          <input class="field hex" aria-label="{v.label} as a hex color" value={values[v.name]} maxlength="7" onchange={(e) => set(v, e.currentTarget.value, e.currentTarget)} />
          </span>
        {:else if v.kind === 'ref'}
          <span class="control">
            <span class="swatch" style:background="var({values[v.name]})"></span>
            <select class="field ref" aria-label={v.label} value={values[v.name]} onchange={(e) => set(v, e.currentTarget.value)}>
              {#each COLORS as c (c.name)}<option value={c.name}>{c.name}</option>{/each}
            </select>
          </span>
        {:else if v.kind === 'px'}
          <span class="control">
            <input class="field num" type="number" min={v.min ?? 0} max={v.max} step="1" aria-label={v.label} value={values[v.name]} onchange={(e) => set(v, e.currentTarget.value, e.currentTarget)} />
            <span class="unit">px</span>
          </span>
        {:else}
          {@const first = firstFont(values[v.name])}
          <span class="control">
            <select class="field font" aria-label={v.label} value={first} style:font-family={values[v.name]} onchange={(e) => set(v, fontValue(e.currentTarget.value))}>
              {#if !fonts.includes(first)}<option value={first}>{first}</option>{/if}
              {#each fonts as f (f)}<option value={f}>{f}</option>{/each}
            </select>
          </span>
        {/if}
        <button class="back" aria-label="{v.label}: back as the theme has it" title="Back as the theme has it" disabled={!changed(v)} onclick={() => back(v)}>↺</button>
      </div>
    {/each}
  </div>
{/each}

{#if naming !== null}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions, a11y_no_noninteractive_element_interactions -->
  <div class="veil" onclick={() => (naming = null)}>
    <!-- Escape closes this window only, not Settings behind it, wherever in it the keys are. -->
    <form
      class="ask"
      aria-label="Save theme"
      onclick={(e) => e.stopPropagation()}
      onsubmit={(e) => (e.preventDefault(), void save())}
      onkeydown={(e) => {
        if (e.key !== 'Escape') return;
        e.stopPropagation();
        naming = null;
      }}
    >
      <span class="title">Save theme as</span>
      <label class="lbl" for="theme-name">Name your theme</label>
      <!-- svelte-ignore a11y_autofocus -->
      <input id="theme-name" class="field" bind:value={naming} maxlength="40" autofocus autocomplete="off" spellcheck="false" />
      {#if taken}
        <p class="err">A theme that comes with Anchor Watch has that name and cannot be replaced. Choose another name.</p>
      {:else if saved.some((n) => n.toLowerCase() === naming?.trim().toLowerCase())}
        <p class="muted">This replaces your saved theme with that name.</p>
      {/if}
      <div class="rowbtns end">
        <button type="button" class="btn" onclick={() => (naming = null)}>Cancel</button>
        <button class="btn primary" disabled={!naming.trim() || busy || taken}>Save</button>
      </div>
    </form>
  </div>
{/if}

<style>
  h2 {
    margin-top: 18px;
  }
  .themes {
    flex: 1;
    min-width: 0;
  }
  .vars {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  /* A row is the same four columns in every list, so the variables' names line up
     whatever sets them: a color, a size or a list of fonts. */
  .var {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 110px 240px 28px;
    align-items: center;
    gap: 8px;
    min-height: 36px;
  }
  .label {
    min-width: 0;
  }
  .control {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .err {
    color: var(--c-love);
  }
  code {
    color: var(--c-muted);
    font-size: 12px;
    user-select: text;
  }
  input[type='color'] {
    flex: none;
    width: 36px;
    height: 36px;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    cursor: pointer;
  }
  input[type='color']::-webkit-color-swatch-wrapper {
    padding: 3px;
  }
  input[type='color']::-webkit-color-swatch {
    border: none;
    border-radius: 3px;
  }
  .swatch {
    flex: none;
    width: 36px;
    height: 36px;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
  }
  .ref {
    flex: 1;
    min-width: 0;
  }
  .hex {
    width: 96px;
    font-variant-numeric: tabular-nums;
  }
  .num {
    width: 74px;
  }
  .unit {
    width: 14px;
    color: var(--c-muted);
  }
  .font {
    flex: 1;
    min-width: 0;
  }
  .back {
    flex: none;
    width: 28px;
    height: 28px;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    font-size: 16px;
    cursor: pointer;
  }
  .back:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .back:disabled {
    opacity: 0.25;
    cursor: default;
  }
  /* The window that asks for the theme's name, over Settings. */
  .veil {
    position: fixed;
    inset: 0;
    z-index: 80;
    display: grid;
    place-items: center;
    background: #000a;
  }
  .ask {
    width: min(420px, 90vw);
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  .title {
    font-size: var(--fs-lg);
  }
  .end {
    justify-content: flex-end;
    margin-top: 4px;
  }
</style>
