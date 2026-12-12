<script lang="ts">
  /**
   * Settings › System › Theme. At the top: the saved themes to choose from (files in the
   * app's `themes` folder), then Import, Export (asks where to save the file) and Save
   * as (asks for a name and keeps the theme in the folder: one of the user's own of that
   * name is replaced, one that comes with the app cannot be). Under those: the pattern behind
   * the app's page (lib/pattern.svelte.ts), a switch that opens its settings; the last row of
   * its two lists adds a pattern file of the user's (lib/patternFiles.svelte.ts). Below: the variables the app is
   * drawn with, in lists (colors, fonts, borders, radius, spacing). A change applies at
   * once, here and in every open window, and is kept on this PC. The arrow beside a value
   * changed from the chosen theme's puts it back as that theme has it. The themes that come
   * with the app are never deleted.
   */
  import { onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { pattern } from '../../lib/pattern.svelte';
  import { files, type OwnFile } from '../../lib/patternFiles.svelte';
  import ColorField from '../ColorField.svelte';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';
  import Segmented from '../Segmented.svelte';
  import Select from '../Select.svelte';
  import Switch from '../Switch.svelte';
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

  const look = $derived(pattern.settings);
  /** The pattern chosen has a moving form. */
  const moves = $derived(pattern.patterns.find((p) => p.id === look.pattern)?.moves ?? false);
  /** The file of the user's that is asked about before it is removed, or null. */
  let removing = $state<OwnFile | null>(null);

  /** A pattern file chosen from the PC: it may hold patterns, gradients or both. */
  async function added(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    try {
      const kept = await files.add(file.name, await file.text());
      pattern.filed();
      const count = (n: number, what: string) => `${n} ${what}${n === 1 ? '' : 's'}`;
      app.say(`Added ${count(kept.patterns.length, 'pattern')} and ${count(kept.gradients.length, 'gradient')} from ${file.name}.`);
    } catch (err) {
      const line = (err as { line?: number }).line;
      app.fail(`${file.name} was not added. ${err instanceof Error ? err.message : String(err)}${line ? ` (line ${line})` : ''}`);
    }
  }

  function removeFile() {
    if (!removing) return;
    files.remove(removing.name);
    pattern.filed();
    removing = null;
  }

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
  /** The themes list: the app's own, then the saved ones under a heading. */
  const themeOptions = $derived([
    ...(unsaved ? [{ value: 'unsaved', label: 'Not saved yet' }] : []),
    ...BUILTIN.map((b) => ({ value: builtinId(b.name), label: `${b.name}${builtinId(b.name) === shown && edited ? ' (changed)' : ''}` })),
    ...(saved.length ? [{ value: '', label: 'Your themes', heading: true }] : []),
    ...saved.map((name) => ({ value: name, label: `${name}${name === chosen && edited ? ' (changed)' : ''}` })),
  ]);

  const say = (e: unknown) => app.fail(e instanceof Error ? e.message : String(e));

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
  <Select class="themes" label="Themes" value={shown} options={themeOptions} onchange={(v) => void choose(v)} />
  <label class="btn">Import <input type="file" accept=".json,application/json" class="sr-only" onchange={picked} /></label>
  <button class="btn" onclick={exportIt}>Export</button>
  <button class="btn primary" onclick={() => (naming = own ? chosen : '')}>Save as</button>
  {#if own}<button class="btn danger" aria-label="Delete the saved theme {chosen}" onclick={remove}>Delete</button>{/if}
</div>

<div class="pattern-head">
  <span class="label">Pattern</span>
  <Switch checked={look.on} label="Pattern" onchange={(on) => pattern.set({ on })} />
  {#if look.on}
    <span class="label">Solid widgets</span>
    <Switch checked={look.solidWidgets} label="Solid widgets" onchange={(solidWidgets) => pattern.set({ solidWidgets })} />
    <button class="btn icon" aria-label="Pattern settings back to the defaults" onclick={() => pattern.reset()}><Icon name="rotate-left" size={16} /></button>
    <Segmented
      label="Pattern colors"
      value={look.colors}
      onchange={(id) => pattern.set({ colors: id === 'theme' ? 'theme' : 'gradient' })}
      options={[
        { id: 'gradient', label: 'Gradient colors' },
        { id: 'theme', label: 'Theme colors' },
      ]}
    />
  {/if}
</div>
{#if look.on}
  <div class="pattern-lists">
    <div class="plist" role="listbox" aria-label="Pattern">
      {#each pattern.patterns as p (p.id)}
        <div class="pline">
          <button class="prow" class:picked={p.id === look.pattern} role="option" aria-selected={p.id === look.pattern} onclick={() => pattern.set({ pattern: p.id })}>{p.name}</button>
          {#if p.file}<button class="gone" aria-label="Remove the file {p.file}" onclick={() => (removing = files.list.find((f) => f.name === p.file) ?? null)}><Icon name="trash" size={14} /></button>{/if}
        </div>
      {/each}
      <label class="prow add"><Icon name="upload" size={14} /> Add a pattern file <input type="file" accept=".js,text/javascript" class="sr-only" onchange={added} /></label>
    </div>
    <div class="plist" role="listbox" aria-label="Gradient">
      {#each pattern.gradients as g (g.id)}
        <div class="pline">
          <button class="prow" class:picked={g.id === look.gradient} role="option" aria-selected={g.id === look.gradient} disabled={look.colors === 'theme'} onclick={() => pattern.set({ gradient: g.id })}>
            <span class="ramp">{#each g.colors as c, i (i)}<i style:background={c}></i>{/each}</span>
            {g.name}
          </button>
          {#if g.file}<button class="gone" aria-label="Remove the file {g.file}" onclick={() => (removing = files.list.find((f) => f.name === g.file) ?? null)}><Icon name="trash" size={14} /></button>{/if}
        </div>
      {/each}
      <label class="prow add"><Icon name="upload" size={14} /> Add a gradient file <input type="file" accept=".js,text/javascript" class="sr-only" onchange={added} /></label>
    </div>
  </div>
  {#if pattern.fault}<p class="err">This pattern could not be drawn. {pattern.fault}</p>{/if}
  <div class="vars">
    {#if look.colors === 'gradient'}
    <div class="var accents">
      <span class="label">Accent colors</span>
      <Segmented
        label="Accent colors"
        value={look.accents}
        onchange={(id) => pattern.set({ accents: id === 'tetradic' ? 'tetradic' : id === 'theme' ? 'theme' : 'square' })}
        options={[
          { id: 'square', label: 'Square' },
          { id: 'tetradic', label: 'Tetradic' },
          { id: 'theme', label: "The theme's" },
        ]}
      />
    </div>
    {/if}
    <div class="var">
      <span class="label">Blur</span>
      <code>{look.blur} px</code>
      <span class="control"><Level value={look.blur} max={40} step={1} mark={0} label="Blur" valuetext="{look.blur} pixels" oninput={(v) => pattern.set({ blur: v })} /></span>
    </div>
    <div class="var">
      <span class="label">Panel dimming</span>
      <code>{Math.round(look.dim * 100)}%</code>
      <span class="control"><Level value={Math.round(look.dim * 100)} max={90} step={1} mark={0} label="Panel dimming" oninput={(v) => pattern.set({ dim: v / 100 })} /></span>
    </div>
    <div class="var">
      <span class="label">Scale</span>
      <code>{look.scale.toFixed(2)}×</code>
      <span class="control"><Level value={Math.round((look.scale - 0.5) * 100)} max={250} step={5} mark={0} label="Scale" valuetext="{look.scale.toFixed(2)} times" oninput={(v) => pattern.set({ scale: 0.5 + v / 100 })} /></span>
    </div>
    {#if moves}
      <div class="var">
        <span class="label">Movement</span>
        <Switch checked={look.moving} label="Movement" onchange={(moving) => pattern.set({ moving })} />
        <span class="control" class:off={!look.moving} inert={!look.moving}><Level value={Math.round((look.speed - 0.1) * 100)} max={390} step={5} mark={0} label="Movement speed" valuetext="{look.speed.toFixed(2)} times" oninput={(v) => pattern.set({ speed: 0.1 + v / 100 })} /></span>
      </div>
    {/if}
  </div>
{/if}

{#each THEME as g (g.group)}
  <h2>{g.group}</h2>
  <div class="vars">
    {#each g.vars as v (v.name)}
      <div class="var">
        <span class="label">{v.label}</span>
        <code>{v.name}</code>
        {#if v.kind === 'color'}
          <span class="control">
          <ColorField label={v.label} value={values[v.name]} oninput={(color) => set(v, color)} />
          <input class="field hex" aria-label="{v.label} as a hex color" value={values[v.name]} maxlength="7" onchange={(e) => set(v, e.currentTarget.value, e.currentTarget)} />
          </span>
        {:else if v.kind === 'ref'}
          <span class="control">
            <span class="swatch" style:background="var({values[v.name]})"></span>
            <Select class="ref" label={v.label} value={values[v.name]} options={(v.among ?? COLORS.map((c) => c.name)).map((name) => ({ value: name, label: name }))} onchange={(name) => set(v, name)} />
          </span>
        {:else if v.kind === 'px'}
          <span class="control">
            <input class="field num" type="number" min={v.min ?? 0} max={v.max} step="1" aria-label={v.label} value={values[v.name]} onchange={(e) => set(v, e.currentTarget.value, e.currentTarget)} />
            <span class="unit">px</span>
          </span>
        {:else if v.kind === 'number'}
          <span class="control">
            <input class="field num" type="number" min={v.min ?? 0} max={v.max ?? 1} step={v.step ?? 1} aria-label={v.label} value={values[v.name]} onchange={(e) => set(v, e.currentTarget.value, e.currentTarget)} />
          </span>
        {:else}
          {@const first = firstFont(values[v.name])}
          <span class="control">
            <Select
              class="font"
              label={v.label}
              value={first}
              style="font-family: {values[v.name]}"
              options={[...(fonts.includes(first) ? [] : [{ value: first, label: first, style: `font-family: ${values[v.name]}` }]), ...fonts.map((f) => ({ value: f, label: f, style: `font-family: ${JSON.stringify(f)}` }))]}
              onchange={(f) => set(v, fontValue(v, f))}
            />
          </span>
        {/if}
        <button class="back" aria-label="{v.label}: back as the theme has it" disabled={!changed(v)} onclick={() => back(v)}>↺</button>
      </div>
    {/each}
  </div>
{/each}

{#if removing}
  {@const file = removing}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions, a11y_no_noninteractive_element_interactions -->
  <div class="veil" onclick={() => (removing = null)}>
    <form
      class="ask"
      aria-label="Remove pattern file"
      onclick={(e) => e.stopPropagation()}
      onsubmit={(e) => (e.preventDefault(), removeFile())}
      onkeydown={(e) => {
        if (e.key !== 'Escape') return;
        e.stopPropagation();
        removing = null;
      }}
    >
      <span class="title">Remove {file.name}?</span>
      <p class="muted">Everything the file holds goes with it: {[...file.patterns, ...file.gradients].map((x) => x.name).join(', ')}.</p>
      <div class="rowbtns end">
        <!-- svelte-ignore a11y_autofocus -->
        <button type="button" class="btn" autofocus onclick={() => (removing = null)}>Cancel</button>
        <button class="btn danger">Remove</button>
      </div>
    </form>
  </div>
{/if}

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
    margin-top: calc(2 * var(--step));
  }
  .rowbtns :global(.themes) {
    flex: 1;
    min-width: 0;
  }
  /* The pattern behind the page: its switch and what it is drawn in, then its settings. */
  .pattern-head {
    display: flex;
    align-items: center;
    gap: var(--step);
    min-height: var(--ctl-h);
    margin-top: var(--step);
  }
  .pattern-head .label {
    flex: none;
  }
  /* A square button with only a glyph in it. */
  .pattern-head .icon {
    width: var(--ctl-h);
    padding: 0;
  }
  .pattern-head :global(.segmented) {
    margin-left: auto;
  }
  .pattern-lists {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: var(--gap);
    margin: var(--step) 0;
  }
  .plist {
    height: 232px;
    overflow-y: auto;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .prow {
    display: flex;
    align-items: center;
    gap: var(--step);
    width: 100%;
    min-height: 28px;
    padding: 0 var(--step);
    border: none;
    border-radius: var(--r-sm);
    background: none;
    text-align: left;
    cursor: pointer;
  }
  .prow:hover:not(:disabled),
  .prow.picked {
    background: var(--c-overlay);
  }
  /* A row, and the glyph that removes the file it came from. */
  .pline {
    display: flex;
    align-items: center;
    gap: var(--gap-xs);
  }
  .pline .prow {
    flex: 1;
    min-width: 0;
  }
  .gone {
    flex: none;
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .gone:hover {
    background: var(--c-overlay);
    color: var(--c-love);
  }
  .prow.add {
    color: var(--c-subtle);
  }
  .prow.add:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .ramp {
    flex: none;
    display: flex;
    overflow: hidden;
    border-radius: var(--r-xs);
  }
  .ramp i {
    width: 10px;
    height: 16px;
  }
  .control.off {
    opacity: var(--dim);
  }
  .accents :global(.segmented) {
    grid-column: 2 / -1;
    justify-self: end;
  }
  .vars {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  /* A row is the same four columns in every list, so the variables' names line up
     whatever sets them: a color, a size or a list of fonts. */
  .var {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 110px 240px 28px;
    align-items: center;
    gap: var(--gap);
    min-height: var(--ctl-h);
  }
  .label {
    min-width: 0;
  }
  .control {
    display: flex;
    align-items: center;
    gap: var(--gap);
    min-width: 0;
  }
  .err {
    color: var(--c-love);
  }
  code {
    color: var(--c-muted);
    font-size: var(--fs-xs);
    user-select: text;
  }
  .swatch {
    flex: none;
    width: var(--ctl-h);
    height: var(--ctl-h);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
  }
  .control :global(.ref) {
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
  .control :global(.font) {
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
    font-size: var(--fs-sm);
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
    background: var(--scrim);
  }
  .ask {
    width: min(420px, 90vw);
    display: flex;
    flex-direction: column;
    gap: var(--step);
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
    margin-top: var(--gap-sm);
  }
</style>
