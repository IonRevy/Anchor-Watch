<script lang="ts">
  /**
   * A plugin's window, from the settings glyph beside its switch in Settings › System ›
   * Plugins; every plugin has one. A built-in part of the app says where its settings
   * are, and cannot be deleted. For an installed plugin, on top, what it needs that is missing on this PC, each with the
   * button the plugin chose (a direct download, or the download page); both open in the
   * default browser. Then where it is used: the places its parts' roles put them, and the
   * places that use them now. Under that, its settings, in two kinds: the plugin's own (one value
   * each for the whole plugin), then for each filter what a new one starts with (each
   * source changes its own in the Effects window). Every change is kept at once. At the
   * bottom, its credits (names linked to the code bases its licenses ask it to credit),
   * and under them Delete, which asks for a second click.
   */
  import { app } from '../../lib/app.svelte';
  import { gameApps } from '../../lib/gameApps.svelte';
  import { gameShare } from '../../lib/gameShare.svelte';
  import WebWidgetsSettings from './WebWidgetsSettings.svelte';
  import { BUILT_IN, plugins, type InstalledPlugin, type MissingDependency, type PluginPart, type PluginRole, type PluginSetting } from '../../lib/plugins.svelte';
  import { loadVoiceSettings } from '../../lib/rtc';
  import { shares } from '../../lib/plugin-share.svelte';
  import { sourceName } from '../../lib/studio';
  import { studio } from '../../lib/studioState.svelte';
  import Icon from '../Icon.svelte';
  import PluginSetting_ from '../PluginSetting.svelte';
  import PluginRows from './PluginRows.svelte';

  let { id, builtIn = false, onclose }: { id: string; builtIn?: boolean; onclose: () => void } = $props();

  const plugin = $derived(builtIn ? null : (plugins.installed.find((p) => p.id === id) ?? null));
  const appPart = $derived(builtIn ? (BUILT_IN.find((p) => p.id === id) ?? null) : null);

  // Deleted while open: nothing to show.
  $effect(() => {
    if (!plugin && !appPart) onclose();
  });

  /** Whether it has settings of either kind. */
  const hasSettings = (p: InstalledPlugin) => p.settings.length > 0 || p.lists.length > 0 || p.parts.some((x) => x.settings.length > 0 || x.texts.length > 0);

  function setText(p: InstalledPlugin, part: PluginPart, key: string, value: string) {
    void plugins.setPartTexts(p.id, part.id, { ...part.textValues, [key]: value }).catch(fail);
  }

  /** Whether others can press its widgets' controls: a share that takes listeners' packets. */
  const takesPresses = (p: InstalledPlugin) => p.parts.some((x) => x.share?.packets.some((k) => k.from === 'listener'));
  /** The one chosen to restrict next. */
  let adding = $state('');
  /** Everyone this PC knows (friends, and members of its groups), but this PC's own user. */
  function people(): { id: string; name: string }[] {
    const s = app.social;
    if (!s) return [];
    const seen = new Map<string, string>();
    for (const f of s.friends) seen.set(f.id, f.nickname || f.name);
    for (const g of s.groups) for (const m of g.members) if (!seen.has(m.id)) seen.set(m.id, m.nickname || m.name);
    seen.delete(s.me.id);
    return [...seen].map(([id, name]) => ({ id, name })).sort((a, b) => a.name.localeCompare(b.name));
  }
  const personName = (id: string) => {
    const p = app.person(id);
    return p ? p.nickname || p.name : 'Someone no longer in your groups';
  };

  const fail = (e: unknown) => app.say(e instanceof Error ? e.message : String(e));

  function setOwn(p: InstalledPlugin, key: string, value: number) {
    void plugins.setSettings(p.id, { ...p.values, [key]: value }).catch(fail);
  }

  function setPart(p: InstalledPlugin, part: string, key: string, value: number) {
    const now = p.parts.find((x) => x.id === part)?.values ?? {};
    void plugins.setPartDefaults(p.id, part, { ...now, [key]: value }).catch(fail);
  }

  /** Each kind of part, as its section is headed, and where each use's own values are set. */
  const KINDS: { kind: PluginPart['kind']; title: string; uses: string }[] = [
    { kind: 'effect', title: 'Filters', uses: 'What a new filter of each starts with. Each source changes its own in the Studio’s Effects window.' },
    { kind: 'suppressor', title: 'Noise suppressors', uses: 'What each starts with on a microphone or an audio source, which can change its own.' },
    { kind: 'widget', title: 'Widgets', uses: 'What each widget starts with. The widget’s own buttons change it after that.' },
    { kind: 'share', title: 'Shares', uses: 'What each share starts with.' },
    { kind: 'controller', title: 'Controllers', uses: 'What each starts with.' },
    { kind: 'encoder', title: 'Encoders', uses: 'What each starts with.' },
    { kind: 'decoder', title: 'Decoders', uses: 'What each starts with.' },
    { kind: 'automation', title: 'Automations', uses: 'What each starts with.' },
    { kind: 'game', title: 'Games', uses: 'What each starts with.' },
    { kind: 'source', title: 'Sources', uses: 'What a new one of each starts with, and its texts. Each layer changes its own values in the Studio’s Effects window; a text is the same on every layer.' },
  ];

  /** The kinds of source a role names, in words. */
  const SOURCES: Record<string, string> = {
    camera: 'cameras',
    display: 'screens',
    window: 'windows',
    external: 'external sources',
    input: 'microphones and other inputs',
    app: 'app audio',
    desktop: 'desktop audio',
  };
  const list = (words: string[]) => (words.length < 2 ? words.join('') : `${words.slice(0, -1).join(', ')} and ${words[words.length - 1]}`);

  /** Where a role puts a part, in words. */
  function place(r: PluginRole): string {
    const on = r.sources?.length ? list(r.sources.map((s) => SOURCES[s] ?? s)) : null;
    switch (r.name) {
      case 'studio.video-filter':
        return `A filter in the Studio’s Effects window, for ${on ?? 'every video source'}`;
      case 'studio.audio-filter':
        return `A filter in the Studio’s Effects window, for ${on ?? 'every audio source'}`;
      case 'voice.noise-suppressor':
        return 'A noise suppressor for the microphone in voice calls and voice memos, chosen in Settings › Voice';
      case 'chat.widget':
        return 'A widget over the chat and the call’s stage while its share is on in your call';
      case 'studio.video-source':
        return 'A source in the Studio: the widget as a layer of a scene';
      case 'voice.shared-audio':
        return 'An app whose sound you can share in a voice call, with its details and controls';
      case 'studio.audio-source':
        return 'An audio source in the Studio';
      case 'game.controller':
        return 'The controllers people play with in your game share, when you ask for Xbox or PlayStation controllers';
      case 'game.app':
        return 'A game in the game share window’s Games tab, for the people in your call';
      case 'video.hevc-decoder':
        return 'Shows HEVC (H.265) that comes in: a share in a call, a clip in a chat';
      case 'video.hevc-encoder':
        return 'HEVC (H.265) for the Studio’s recordings, chosen in Settings › Studio › Output';
      case 'video.h264-encoder':
        return 'The video encoder for screen shares, game shares and the Studio, in place of Windows’ own, on the graphics cards it takes';
      case 'studio.automation':
        return 'Beside the Studio while it is open or a stream is sent: it is told what happens on your stream and acts on it';
    }
  }

  /** The places that use a part now: the voice microphone, and Studio sources with it among their effects. */
  function uses(p: InstalledPlugin, part: PluginPart): string[] {
    const name = `${p.id}/${part.id}`;
    const found: string[] = [];
    const has = (effects: { kind: string; part?: unknown; on?: boolean }[]) => effects.some((e) => e.kind === 'plugin' && e.part === name && e.on !== false);
    if (part.roles.some((r) => r.name === 'voice.noise-suppressor')) {
      const vs = loadVoiceSettings();
      if (vs.noiseSuppression && vs.suppressor === name) found.push('The microphone in voice calls and voice memos');
    }
    if (part.roles.some((r) => r.name === 'studio.video-filter')) {
      for (const scene of studio.saved.scenes)
        for (const l of scene.layers) if (has(l.effects as unknown as { kind: string; part?: unknown; on?: boolean }[])) found.push(`${sourceName(l.source)} in ${scene.name}`);
    }
    if (part.roles.some((r) => r.name === 'studio.audio-filter')) {
      for (const s of studio.audio) if (has(s.effects as unknown as { kind: string; part?: unknown; on?: boolean }[])) found.push(`${s.name} in the Studio’s audio`);
    }
    if (part.kind === 'share') {
      if (app.sharedPlugin === name) found.push('Shared in your voice call now');
      for (const s of shares.sessions) if (s.part === name && !s.host) found.push(`${app.person(s.sharer!)?.name ?? 'Someone'}’s share in your call`);
      const program = part.share?.program.toLowerCase();
      for (const s of studio.audio) if (s.kind === 'app' && program && s.target?.toLowerCase() === program) found.push(`${s.name} in the Studio’s audio`);
    }
    if (part.roles.some((r) => r.name === 'studio.video-source')) {
      for (const scene of studio.saved.scenes) if (scene.layers.some((l) => (l.source.kind === 'widget' || l.source.kind === 'helper') && l.source.part === name)) found.push(`A layer in ${scene.name}`);
    }
    if (part.roles.some((r) => r.name === 'chat.widget') && shares.chat.some((s) => s.widget === name)) found.push('Over the chat in your call');
    if (part.kind === 'automation' && p.on) found.push(studio.streaming || app.studio ? 'Listening to your stream now' : 'It listens once the Studio is open or a stream is sent');
    if (part.kind === 'game') {
      for (const g of Object.values(gameApps.games)) if (g.part === name) found.push(g.host === app.me?.id ? 'Your game in the call now' : `${app.person(g.host)?.name ?? 'Someone'}’s game in your call`);
    }
    if (part.kind === 'encoder' && p.on) found.push('Every stream this PC starts on a graphics card it takes');
    if (part.roles.some((r) => r.name === 'game.controller') && gameShare.mine && gameShare.mine.controller !== 'keyboard') found.push('Your game share now');
    return found;
  }
  const inUse = (p: InstalledPlugin) => p.parts.flatMap((part) => uses(p, part).map((u) => (p.parts.length > 1 ? `${u} (${part.name})` : u)));

  const defaults = (list: PluginSetting[]) => Object.fromEntries(list.map((s) => [s.key, s.default]));

  /** What a missing dependency's button says. */
  function button(m: MissingDependency): string {
    if (m.link === 'download') return 'Download';
    return m.kind === 'software' ? 'Download page' : 'Learn more';
  }

  /** Delete waits for a second click, a few seconds at most. */
  let confirming = $state(false);
  let unconfirm: ReturnType<typeof setTimeout> | undefined;

  async function remove(p: InstalledPlugin) {
    if (!confirming) {
      confirming = true;
      clearTimeout(unconfirm);
      unconfirm = setTimeout(() => (confirming = false), 4000);
      return;
    }
    clearTimeout(unconfirm);
    try {
      await plugins.remove(p.id);
      shares.forget(p.id);
      app.say(p.dev ? `${p.name} was taken out of developer mode.` : `${p.name} was deleted.`);
    } catch (e) {
      fail(e);
    }
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && (e.stopPropagation(), onclose())} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" data-over-settings onclick={onclose}>
  <div class="card" role="dialog" tabindex="-1" aria-label="{plugin?.name ?? appPart?.name ?? 'Plugin'} settings" onclick={(e) => e.stopPropagation()}>
    {#if appPart}
      <header>
        <span class="title">{appPart.name}</span>
        <span class="tag">Built in</span>
      </header>
      <p class="muted">{appPart.what}</p>
      {#if appPart.settingsAt}<p>{appPart.settingsAt}</p>{/if}
      {#if appPart.id === 'web-widgets'}<WebWidgetsSettings />{/if}
      <p class="muted small">It is part of Anchor Watch, so it cannot be deleted; turn it off instead.</p>
      <div class="buttons">
        <span class="grow"></span>
        <button class="btn primary" onclick={onclose}>Done</button>
      </div>
    {:else if plugin}
      <header>
        <span class="title">{plugin.name}</span>
        <span class="muted">{plugin.version} · {plugin.author}</span>
      </header>

      {#if plugin.missing.length}
        <div class="missing">
          <p class="headline">Anchor Watch has detected missing dependencies for this plugin.</p>
          {#if plugin.reason}<p class="muted">{plugin.reason}</p>{/if}
          <ul>
            {#each plugin.missing as m (m.id)}
              <li>
                <div class="text">
                  <span>{m.name}</span>
                  {#if m.note}<span class="muted small">{m.note}</span>{/if}
                  {#if m.host}<span class="muted small">Opens {m.host}{m.download ? ` · ${m.download}` : ''}</span>{/if}
                </div>
                {#if m.link}
                  <button class="btn" onclick={() => void plugins.openLink(plugin.id, m.id, m.link === 'download' ? m.download : null).catch(fail)}>
                    {#if m.link === 'download'}<Icon name="download" size={16} />{/if}
                    {button(m)}
                  </button>
                {/if}
              </li>
            {/each}
          </ul>
        </div>
      {:else if plugin.check === 'failed'}
        <div class="missing">
          <p class="headline">Anchor Watch could not check this plugin's dependencies.</p>
          {#if plugin.reason}<p class="muted">{plugin.reason}</p>{/if}
        </div>
      {/if}

      {#if plugin.parts.some((x) => x.roles.length)}
        {@const now = inUse(plugin)}
        <section>
          <h3>Where it’s used</h3>
          <ul class="places">
            {#each plugin.parts as part (part.id)}
              {#each part.roles as r (r.name)}
                <li>{plugin.parts.length > 1 ? `${part.name}: ` : ''}{place(r)}.</li>
              {/each}
            {/each}
          </ul>
          {#each plugin.parts.filter((x) => x.kind === 'automation' && x.problem) as part (part.id)}
            <p class="problem small">{part.problem}</p>
          {/each}
          {#if !plugin.on}
            <p class="muted small">It is off, so nothing uses it now.</p>
          {:else if now.length}
            <p class="muted small">In use now:</p>
            <ul class="places">
              {#each now as u (u)}<li>{u}</li>{/each}
            </ul>
          {:else}
            <p class="muted small">Nothing uses it now.</p>
          {/if}
        </section>
      {/if}

      {#if plugin.permissions.length}
        <section>
          <h3>What it is allowed</h3>
          <ul class="places">
            {#each plugin.permissions as allowed (allowed)}<li>{allowed}.</li>{/each}
          </ul>
        </section>
      {/if}

      {#if !hasSettings(plugin) && !takesPresses(plugin) && !plugin.missing.length && plugin.check !== 'failed'}
        <p class="muted">This plugin has no settings.</p>
      {/if}

      {#if plugin.settings.length}
        <section>
          <div class="head"><h3>Plugin settings</h3><button class="btn" onclick={() => void plugins.setSettings(plugin.id, defaults(plugin.settings)).catch(fail)}>Reset</button></div>
          <p class="muted small">{plugin.parts.some((x) => x.kind === 'effect' || x.kind === 'suppressor') ? 'For the whole plugin, whichever source its filters are on.' : 'For the whole plugin.'}</p>
          {#each plugin.settings as s (s.key)}
            <PluginSetting_ setting={s} value={plugin.values[s.key] ?? s.default} onchange={(v) => setOwn(plugin, s.key, v)} />
          {/each}
        </section>
      {/if}

      {#each plugin.lists as l (l.key)}
        <section><PluginRows list={l} rows={plugin.rows[l.key] ?? []} onchange={(rows) => void plugins.setList(plugin.id, l.key, rows).catch(fail)} /></section>
      {/each}

      {#each KINDS as k (k.kind)}
      {#if plugin.parts.some((x) => x.kind === k.kind && (x.settings.length || x.texts.length))}
        <h3 class="kind">{k.title}</h3>
        <p class="muted">{k.uses}</p>
        {#each plugin.parts.filter((x) => x.kind === k.kind && (x.settings.length || x.texts.length)) as part (part.id)}
          <section>
            <div class="head">
              <h3>{part.name}</h3>
              <button class="btn" onclick={() => void plugins.setPartDefaults(plugin.id, part.id, defaults(part.settings)).catch(fail)}>Reset</button>
            </div>
            {#if part.unavailable}
              <p class="muted small">Not on this PC: {part.unavailable}</p>
            {:else if !part.runs}
              <p class="muted small">This version of Anchor Watch cannot run this part yet.</p>
            {/if}
            {#if part.problem}<p class="problem small">{part.problem}</p>{/if}
            {#each part.texts as t (t.key)}
              <div class="textrow">
                <label class="lbl" for="{part.id}-{t.key}">{t.name}</label>
                <input id="{part.id}-{t.key}" class="field" maxlength={t.most ?? 60} value={part.textValues[t.key] ?? t.default} onchange={(e) => setText(plugin, part, t.key, e.currentTarget.value)} />
              </div>
            {/each}
            {#each part.settings as s (s.key)}
              <PluginSetting_ setting={s} value={part.values[s.key] ?? s.default} onchange={(v) => setPart(plugin, part.id, s.key, v)} />
            {/each}
          </section>
        {/each}
      {/if}
      {/each}

      {#if takesPresses(plugin)}
        {@const kept = shares.restrictedFrom(plugin.id)}
        {@const others = people().filter((x) => !kept.includes(x.id))}
        <!-- The restriction list, last of its settings: people whose presses on its widgets are never taken. -->
        <section>
          <h3>Restricted people</h3>
          <p class="muted small">When you share with {plugin.name}, the people here cannot use its widget’s controls. Their app greys out the buttons, and yours ignores anything they send. Anyone else who keeps pressing too fast is paused for a minute.</p>
          {#if kept.length}
            <ul class="restricted">
              {#each kept as id (id)}
                <li>
                  <span class="grow">{personName(id)}</span>
                  <button class="btn" onclick={() => shares.setRestricted(plugin.id, id, false)}>Remove</button>
                </li>
              {/each}
            </ul>
          {:else}
            <p class="muted small">Nobody is restricted.</p>
          {/if}
          {#if others.length}
            <div class="add">
              <select bind:value={adding} aria-label="Someone to restrict">
                <option value="">Choose someone…</option>
                {#each others as x (x.id)}<option value={x.id}>{x.name}</option>{/each}
              </select>
              <button class="btn" disabled={!adding} onclick={() => (shares.setRestricted(plugin.id, adding, true), (adding = ''))}>Restrict</button>
            </div>
          {/if}
        </section>
      {/if}

      {#if plugin.credits.length}
        <!-- Credits, as the plugin's licenses ask: names linked to their repositories or sites. -->
        <p class="credits">
          {#each plugin.credits as c, i (c.name)}{#if i > 0}<span class="dot" aria-hidden="true">·</span>{/if}<a class="credit" href={c.url} title={c.host ?? ''} onclick={(e) => (e.preventDefault(), void plugins.openCredit(plugin.id, i).catch(fail))}>{c.name}</a>{/each}
        </p>
      {/if}

      <div class="buttons">
        {#if plugin.dev && plugin.removable}
          <!-- In developer mode: taken out of the app, its folder left as it is. -->
          <button class="btn danger" onclick={() => void remove(plugin)}>{confirming ? 'Click again to remove' : 'Remove from developer mode'}</button>
          <span class="muted small grow">{plugin.folder}</span>
        {:else if plugin.dev}
          <span class="muted small grow">Loaded from a folder the app was started with (AW_PLUGIN_DEV), so it is not removed here.</span>
        {:else}
          <button class="btn danger" onclick={() => void remove(plugin)}>{confirming ? 'Click again to delete' : 'Delete plugin'}</button>
          <span class="grow"></span>
        {/if}
        <button class="btn primary" onclick={onclose}>Done</button>
      </div>
    {/if}
  </div>
</div>

<style>
  /* A part's text: the same columns the app's own settings are laid out in. */
  .textrow {
    display: grid;
    grid-template-columns: 140px minmax(0, 1fr);
    align-items: center;
    gap: 4px 10px;
  }
  .veil {
    position: fixed;
    inset: 0;
    z-index: 80;
    display: flex;
    align-items: center;
    justify-content: center;
    background: #0007;
  }
  .card {
    width: 560px;
    max-width: 92vw;
    max-height: 86vh;
    /* It still scrolls (wheel, keys, touch), with no bar drawn. */
    overflow-y: auto;
    scrollbar-width: none;
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: 0 20px 50px #000a;
  }
  .card::-webkit-scrollbar {
    display: none;
  }
  header {
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  .title {
    font-size: 18px;
  }
  .missing {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--c-love);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .missing p {
    margin: 0;
  }
  .headline {
    color: var(--c-love);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .small {
    font-size: 12px;
  }
  .problem {
    color: var(--c-love);
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: var(--pad-1) var(--pad-2) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  section p {
    margin: 0;
  }
  .card > p {
    margin: 0;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  h3 {
    margin: 0;
    font-size: 15px;
    font-weight: normal;
  }
  .buttons {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  .tag {
    padding: 0 6px;
    border-radius: 4px;
    background: var(--c-overlay);
    color: var(--c-subtle);
    font-size: 12px;
  }
  .credits {
    margin: 0;
    font-size: 12px;
    color: var(--c-muted);
  }
  .dot {
    margin: 0 6px;
  }
  /* A link: the name alone, underlined while pointed at. */
  .credit {
    color: var(--c-subtle);
    text-decoration: none;
  }
  .credit:hover {
    color: var(--c-text);
    text-decoration: underline;
  }
  .kind {
    margin-top: 4px;
  }
  .places {
    gap: 2px;
    padding-left: 18px;
    list-style: disc;
  }
  .places li {
    display: list-item;
  }
  .restricted {
    gap: var(--btn-gap);
  }
  .add {
    display: flex;
    gap: var(--btn-gap);
  }
  .add select {
    flex: 1;
    min-width: 0;
    min-height: 36px;
    padding: 6px 10px;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-base);
  }
</style>
