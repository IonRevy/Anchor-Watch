<script lang="ts">
  /**
   * Settings › System › Plugins: the extra parts of the app, each with a switch, all off
   * until turned on. The Stream Studio is built in; others are `.awp` files added here.
   *
   * Opening the page runs the dependency checks that are due: a plugin that has not
   * passed as it is now. One that passed is not checked again until it changes. Every
   * plugin, built in or not, has a settings glyph to the left of its switch, which opens
   * its window (its settings, credits and Delete); a red bubble on the glyph means
   * something it needs is missing. A plugin that cannot work here cannot be turned on.
   */
  import { onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { closeView } from '../../lib/webWidgets.svelte';
  import { BUILT_IN, needsAttention, plugins, type BuiltIn, type InstalledPlugin } from '../../lib/plugins.svelte';
  import { programState } from '../../lib/studioSettings';
  import Icon from '../Icon.svelte';
  import Switch from '../Switch.svelte';
  import PluginWindow from './PluginWindow.svelte';

  /** The plugin whose window is open, and whether it is a built-in one. */
  let open = $state<{ id: string; builtIn: boolean } | null>(null);

  const fail = (e: unknown) => app.say(e instanceof Error ? e.message : String(e));

  onMount(() => {
    void plugins
      .load()
      .then(() => plugins.check())
      .catch(fail);
  });

  async function setBuiltIn(plugin: BuiltIn, on: boolean) {
    if (plugin.id === 'studio' && !on) {
      // What the Studio sends or records has its controls in the Studio.
      const program = await programState().catch(() => null);
      if (program?.uses.length) return app.say('The Studio is live or recording. End that first, then turn it off.');
      app.studio = false;
    }
    // Its pages' browser views go with it.
    if (plugin.id === 'web-widgets' && !on) void closeView();
    plugins.set(plugin.id, on);
  }

  /** A plugin whose check has not run: turning it on is what runs it. */
  const unchecked = (p: InstalledPlugin) => p.check === 'unchecked';
  /** The plugin being turned on for the first time, while its check runs. */
  let turning = $state<string | null>(null);

  async function turn(p: InstalledPlugin, on: boolean) {
    if (on && p.blocked && !unchecked(p)) return app.say(p.blocked);
    try {
      if (on && unchecked(p)) turning = p.id;
      await plugins.turn(p.id, on);
      if (turning === p.id) {
        await plugins.check();
        const now = plugins.installed.find((x) => x.id === p.id);
        if (now?.blocked) app.say(`${now.name} cannot be turned on: ${now.blocked}`);
      }
    } catch (e) {
      fail(e);
    } finally {
      if (turning === p.id) turning = null;
    }
  }

  async function add(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    try {
      // Nothing of it runs yet: its check waits until it is turned on.
      await plugins.install(file);
    } catch (err) {
      fail(err);
    }
  }

  /** A plugin that could not be loaded (made for another version, damaged): Delete takes a
   *  second click, a few seconds at most, and removes its file. */
  let confirming = $state<string | null>(null);
  let unconfirm: ReturnType<typeof setTimeout> | undefined;

  async function removeRefused(file: string, name: string) {
    if (confirming !== file) {
      confirming = file;
      clearTimeout(unconfirm);
      unconfirm = setTimeout(() => (confirming = null), 4000);
      return;
    }
    clearTimeout(unconfirm);
    confirming = null;
    try {
      await plugins.removeRefused(file);
      app.say(`${name} was deleted.`);
    } catch (e) {
      fail(e);
    }
  }

  /** What the row says under the description, while there is something to say. */
  function noteOf(p: InstalledPlugin): string | null {
    if (unchecked(p) && turning === p.id) return 'Checking what it needs…';
    if (unchecked(p)) return 'Runs a program of its own to check what it needs when you turn it on.';
    if (p.blocked) return `Cannot be turned on: ${p.blocked}`;
    if (p.on && p.parts.some((x) => x.unavailable)) return 'Some of its parts cannot work on this PC.';
    return null;
  }
</script>

<div class="top">
  <label class="btn" aria-label="Add a plugin: an .awp file"><Icon name="upload" size={18} /> Add a plugin <input type="file" accept=".awp" class="sr-only" onchange={add} /></label>
  {#if plugins.checking}<span class="muted">Checking dependencies…</span>{/if}
</div>

<ul class="plugins" aria-label="Plugins">
  {#each BUILT_IN as p (p.id)}
    <li>
      <div class="text">
        <span class="name">{p.name}<span class="tag">Built in</span></span>
        <span class="muted">{p.what}</span>
      </div>
      <button class="glyph" aria-label="{p.name} settings" onclick={() => (open = { id: p.id, builtIn: true })}><Icon name="settings" size={20} /></button>
      <Switch checked={plugins.has(p.id)} label="Turn {p.name} {plugins.has(p.id) ? 'off' : 'on'}" onchange={(on) => void setBuiltIn(p, on)} />
    </li>
  {/each}
  {#each plugins.installed as p (p.id)}
    {@const note = noteOf(p)}
    <li>
      <div class="text">
        <span class="name">{p.name}{#if p.dev}<span class="tag">From its folder</span>{/if}</span>
        <span class="muted">{p.description}</span>
        {#if note}<span class="note">{note}</span>{/if}
      </div>
      <button class="glyph" aria-label="{p.name} settings{needsAttention(p) ? ': something it needs is missing' : ''}" onclick={() => (open = { id: p.id, builtIn: false })}>
        <Icon name="settings" size={20} />
        {#if needsAttention(p)}<span class="bubble"></span>{/if}
      </button>
      <Switch checked={p.on} disabled={!p.on && !!p.blocked && !unchecked(p)} label="Turn {p.name} {p.on ? 'off' : 'on'}" onchange={(on) => turn(p, on)} />
    </li>
  {/each}
  {#each plugins.refused as r (r.file)}
    <li>
      <div class="text">
        <span class="name">{r.name ?? r.file}{#if !r.deletable}<span class="tag">From its folder</span>{/if}</span>
        <span class="note">Could not be loaded: {r.reason}</span>
      </div>
      {#if r.deletable}
        <button class="btn danger" onclick={() => void removeRefused(r.file, r.name ?? r.file)}>{confirming === r.file ? 'Click again to delete' : 'Delete'}</button>
      {/if}
    </li>
  {/each}
</ul>

{#if open}<PluginWindow id={open.id} builtIn={open.builtIn} onclose={() => (open = null)} />{/if}

<style>
  .top {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: var(--btn-gap);
  }
  .plugins {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    align-items: center;
    gap: 16px;
    padding: var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .tag {
    padding: 0 6px;
    border-radius: 4px;
    background: var(--c-overlay);
    color: var(--c-subtle);
    font-size: 12px;
  }
  .note {
    color: var(--c-love);
    font-size: 13px;
  }
  /* Just the glyph: no box round it. */
  .glyph {
    position: relative;
    display: flex;
    flex: none;
    padding: 2px;
    border: none;
    background: none;
    color: var(--c-subtle);
    cursor: pointer;
  }
  .glyph:hover {
    color: var(--c-text);
  }
  .bubble {
    position: absolute;
    top: -1px;
    right: -1px;
    width: 9px;
    height: 9px;
    border-radius: 50%;
    background: var(--c-love);
    box-shadow: 0 0 0 2px var(--c-surface);
  }
</style>
