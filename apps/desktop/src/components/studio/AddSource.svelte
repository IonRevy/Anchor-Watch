<script lang="ts">
  /**
   * Adding a source to the Studio, from + in the Sources panel. First a small window
   * asks which kind: Desktop, Window, Game, Camera, Audio, Elements, and Other last.
   *
   * Desktop, Window, Game, Camera and Other open the same window, each with its own
   * sources and nothing of the others': a preview of the source picked on top, the
   * kind's sources as a list, and Cancel and Add. Desktop, Window and Game also ask for
   * the capture method the source is to have (`CaptureMethod`). Other has the RTMP and SRT servers something else sends to
   * (started here) and plugins' widgets. A window the back end takes for a game is under
   * Game and not under Window; one it does not take for a game is added as a window.
   *
   * Audio: two panels side by side. Left, the audio inputs (microphones and the like);
   * right, what this PC plays: everything, or one application, each with a picture of
   * its window. Cancel and Add under them. An audio source is the Studio's own, the same
   * in every scene; it starts on track 1 (Settings › Studio › Audio has its tracks).
   *
   * Elements: what plugins draw for the canvas (a goal, a chat panel, confetti), as a
   * list with what each is. One can be added more than once; each is a layer of the
   * scene like a video source, drawn for the size it is given.
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { CAPTURE_DEFAULT, listInputs, listShareApps, listWindows, type CaptureChoice, type InputDevice, type MonitorInfo, type ShareApp, type TrackKind, type WindowInfo } from '../../lib/backend';
  import type { IconName } from '../../lib/icons';
  import { MAX_AUDIO_SOURCES } from '../../lib/studioAudio';
  import { MAX_LAYERS, usualCapture } from '../../lib/studioScene';
  import { addExternal, externalStateText, listCameras, listExternal, listStudioMonitors, monitorName, sourceName, sourceThumbnail, type CameraInfo, type ExternalView, type SourceRef } from '../../lib/studio';
  import { studio } from '../../lib/studioState.svelte';
  import { plugins } from '../../lib/plugins.svelte';
  import CaptureMethod from '../CaptureMethod.svelte';
  import Icon from '../Icon.svelte';
  import Popover from '../Popover.svelte';

  let { onclose }: { onclose: () => void } = $props();

  type VideoTab = 'desktop' | 'window' | 'game' | 'camera' | 'other';
  /** What the first window offers, in its order: Other is always last. */
  const KINDS: { id: VideoTab | 'audio' | 'elements'; label: string; icon: IconName }[] = [
    { id: 'desktop', label: 'Desktop', icon: 'monitor' },
    { id: 'window', label: 'Window', icon: 'window' },
    { id: 'game', label: 'Game', icon: 'gamepad' },
    { id: 'camera', label: 'Camera', icon: 'camera' },
    { id: 'audio', label: 'Audio', icon: 'volume-max' },
    { id: 'elements', label: 'Elements', icon: 'sticker' },
    { id: 'other', label: 'Other', icon: 'component' },
  ];
  interface AudioChoice {
    kind: TrackKind;
    target: string | null;
    name: string;
    /** A plugin's sound: the widget (`<plugin>/<part>`) that shows it, if it has one. */
    widget?: string | null;
  }

  let stage = $state<'kind' | 'video' | 'audio' | 'elements'>('kind');
  let destroyed = false;
  const say = (e: unknown) => app.fail(e instanceof Error ? e.message : String(e));

  // ---- Video

  /** The kind chosen in the first window: the only one this window lists. */
  let tab = $state<VideoTab>('desktop');
  let monitors = $state<MonitorInfo[]>([]);
  let windows = $state<WindowInfo[]>([]);
  const games = $derived(windows.filter((w) => w.game));
  const plain = $derived(windows.filter((w) => !w.game));
  let cameras = $state<CameraInfo[]>([]);
  let externals = $state<ExternalView[]>([]);
  let picked = $state<SourceRef | null>(null);
  /** How the screen, window or game added is to be captured. */
  let capture = $state<CaptureChoice>(CAPTURE_DEFAULT);
  /** The picked source's picture, and whether one is on its way. */
  let preview = $state<string | null>(null);
  let loading = $state(false);
  let asked = 0;
  let again: ReturnType<typeof setInterval> | null = null;

  const windowRef = (w: WindowInfo): SourceRef => ({ kind: 'window', exe: w.exe, title: w.title, app: w.app });
  const same = (a: SourceRef | null, b: SourceRef) => !!a && JSON.stringify(a) === JSON.stringify(b);
  const inScene = (s: SourceRef) => studio.edited.layers.some((l) => JSON.stringify(l.source) === JSON.stringify(s));

  async function loadVideo() {
    const [m, w, c, x] = await Promise.all([listStudioMonitors().catch(() => []), listWindows().catch(() => []), listCameras().catch(() => []), listExternal().catch(() => [])]);
    if (destroyed) return;
    monitors = m;
    windows = w.filter((x) => !x.minimized);
    cameras = c;
    externals = x;
  }

  /** One picture of the picked source; a monitor's or a window's is taken again every 2 s. */
  async function look(source: SourceRef, first: boolean) {
    const n = first ? ++asked : asked;
    if (first) loading = true;
    try {
      const blob = await sourceThumbnail(source);
      if (n !== asked || destroyed) return;
      if (preview) URL.revokeObjectURL(preview);
      preview = URL.createObjectURL(blob);
    } catch {
      if (n === asked && first) preview = null;
    }
    if (n === asked) loading = false;
  }

  function pick(source: SourceRef) {
    picked = source;
    if (again) clearInterval(again);
    again = null;
    void look(source, true);
    // A camera is opened to take its picture, which takes it a moment: once is enough.
    if (source.kind === 'display' || source.kind === 'window') again = setInterval(() => void look(source, false), 2000);
  }

  function addVideo() {
    if (!picked) return;
    if (studio.edited.layers.length >= MAX_LAYERS) return app.fail(`A scene can have up to ${MAX_LAYERS} video sources.`);
    if (!studio.addLayer(picked, null, tab === 'game', capture)) return app.say(`${sourceName(picked)} is in this scene already.`);
    // A widget that shows a program's sound brings that sound with it.
    const part = picked.kind === 'widget' ? picked.part : null;
    const pair = part ? pluginSounds.find((p) => p.widget === part) : undefined;
    if (pair && !has(pair) && !full) {
      void studio
        .addAudio({ kind: pair.kind, target: pair.target, name: pair.name })
        .then(() => app.say(`${pair.name}'s sound was added with it, in Audio.`))
        .catch(say);
    }
    onclose();
  }

  async function startServer(kind: 'rtmp' | 'srt') {
    try {
      const n = externals.filter((e) => e.kind === kind).length + 1;
      const made = await addExternal({ kind, name: `${kind.toUpperCase()} ${n}` });
      externals = await listExternal();
      pick({ kind: 'external', id: made.id, name: made.name });
    } catch (e) {
      say(e);
    }
  }

  // ---- Audio

  let inputs = $state<InputDevice[]>([]);
  let apps = $state<ShareApp[]>([]);
  let pictures = $state<Record<string, string>>({});
  let sound = $state<AudioChoice | null>(null);
  let adding = $state(false);

  const full = $derived(studio.audio.length >= MAX_AUDIO_SOURCES);
  const has = (c: AudioChoice) => studio.editedSounds.some((t) => t.kind === c.kind && (t.target ?? '').toLowerCase() === (c.target ?? '').toLowerCase());
  const sameSound = (c: AudioChoice) => sound?.kind === c.kind && sound.target === c.target;
  /** One entry per application: Windows captures an app's sound whole, whichever copy plays it. */
  const appList = $derived([...new Map(apps.map((a) => [a.exe.toLowerCase(), a])).values()]);
  /** Plugins' audio sources (`studio.audio-source`): a program's sound under the part's name,
   *  in place of that program's own entry, whether it is running yet or not. */
  const pluginSounds = $derived(
    plugins
      .forRole('studio.audio-source')
      .flatMap(({ plugin, part }): AudioChoice[] => (part.share ? [{ kind: 'app', target: part.share.program, name: part.name, widget: part.share.widget ? `${plugin.id}/${part.share.widget}` : null }] : [])),
  );
  const soundChoices = $derived<AudioChoice[]>([
    { kind: 'desktop', target: null, name: 'Desktop' },
    ...pluginSounds,
    ...appList.filter((a) => !pluginSounds.some((p) => p.target?.toLowerCase() === a.exe.toLowerCase())).map((a): AudioChoice => ({ kind: 'app', target: a.exe, name: a.name })),
  ]);
  /** Plugins' widgets as video sources (`studio.video-source`). */
  const widgetSources = $derived(
    plugins
      .forRole('studio.video-source')
      .filter(({ part }) => part.kind === 'widget')
      // Called by its plugin's name ("Ripple"), with the widget's own after it only where
      // the plugin has more than one.
      .map(({ plugin, part }, _, all) => {
        const alone = all.filter((x) => x.plugin.id === plugin.id).length === 1;
        return { source: { kind: 'widget', part: `${plugin.id}/${part.id}`, name: alone ? plugin.name : `${plugin.name} · ${part.name}` } as SourceRef, plugin: part.name };
      }),
  );
  /** Elements: plugins' own sources (the same role, a part its helper draws). */
  const elements = $derived(
    plugins
      .forRole('studio.video-source')
      .filter(({ part }) => part.kind === 'source')
      .map(({ plugin, part }) => ({ key: `${plugin.id}/${part.id}`, name: part.name, about: part.about ?? '', plugin: plugin.name, size: part.size })),
  );
  let element = $state<string | null>(null);

  function addElement() {
    const e = elements.find((x) => x.key === element);
    if (!e) return;
    if (studio.edited.layers.length >= MAX_LAYERS) return app.fail(`A scene can have up to ${MAX_LAYERS} video sources and elements.`);
    studio.addLayer({ kind: 'helper', part: e.key, name: e.name, instance: 0 }, e.size);
    onclose();
  }

  async function loadAudio() {
    const [i, a] = await Promise.all([listInputs().catch(() => []), listShareApps().catch(() => [])]);
    if (destroyed) return;
    inputs = i;
    apps = a;
    await studio.loadAudio();
    // A picture of each app's first window, one after another.
    for (const one of appList) {
      const w = one.windows[0];
      if (!w || destroyed) continue;
      try {
        const blob = await sourceThumbnail({ kind: 'window', ...w });
        if (destroyed) return;
        pictures = { ...pictures, [one.exe]: URL.createObjectURL(blob) };
      } catch {
        // No picture: the music icon stands in.
      }
    }
  }

  async function addAudio() {
    if (!sound || adding) return;
    adding = true;
    try {
      await studio.addAudio({ kind: sound.kind, target: sound.target, name: sound.name });
      // A program's sound that a widget shows brings the widget with it.
      const pair = sound.widget ? widgetSources.find((w) => w.source.kind === 'widget' && w.source.part === sound?.widget) : undefined;
      if (pair && studio.addLayer(pair.source)) app.say(`${sound.name}'s widget was added with it, in Sources.`);
      onclose();
    } catch (e) {
      say(e);
    }
    adding = false;
  }

  function choose(kind: VideoTab | 'audio' | 'elements') {
    if (kind === 'elements') {
      stage = 'elements';
      element = elements[0]?.key ?? null;
    } else if (kind === 'audio') {
      stage = 'audio';
      void loadAudio();
    } else {
      stage = 'video';
      tab = kind;
      // A screen starts on DXGI, a window or a game on WGC.
      capture = usualCapture(kind === 'desktop' ? 'display' : 'window');
      // The main monitor is picked to begin with; of the other kinds, nothing is.
      void loadVideo().then(() => kind === 'desktop' && !picked && monitors.length && pick({ kind: 'display', device: (monitors.find((m) => m.primary) ?? monitors[0]).name }));
    }
  }

  onMount(() => void studio.loadAudio());
  onDestroy(() => {
    destroyed = true;
    if (again) clearInterval(again);
    if (preview) URL.revokeObjectURL(preview);
    Object.values(pictures).forEach((u) => URL.revokeObjectURL(u));
  });
</script>

{#snippet row(source: SourceRef, icon: IconName, title: string, sub: string)}
  <button class="row" class:picked={same(picked, source)} role="option" aria-selected={same(picked, source)} onclick={() => pick(source)} ondblclick={addVideo}>
    <Icon name={icon} size={18} />
    <span class="grow">{title}</span>
    <span class="sub">{inScene(source) ? 'In this scene' : sub}</span>
  </button>
{/snippet}

{#if stage === 'kind'}
  <Popover {onclose} width={520}>
    <div class="kinds">
      {#each KINDS as k (k.id)}
        <button class="kind" onclick={() => choose(k.id)}><Icon name={k.icon} size={30} /><span>{k.label}</span></button>
      {/each}
    </div>
  </Popover>
{:else if stage === 'elements'}
  <Popover {onclose} width={520}>
    <div class="sources elements" role="listbox" aria-label="Elements">
      {#each elements as e (e.key)}
        <button class="row tall" class:picked={element === e.key} role="option" aria-selected={element === e.key} onclick={() => (element = e.key)} ondblclick={addElement}>
          <Icon name="sticker" size={18} />
          <span class="grow two"><span class="ename">{e.name}</span><span class="eabout">{e.about}</span></span>
          <span class="sub">{e.plugin}</span>
        </button>
      {:else}
        <p class="muted">Elements are things a plugin draws for your canvas: a goal, a chat panel, confetti. No plugin that is turned on has any (Settings › System › Plugins).</p>
      {/each}
    </div>
    <div class="buttons">
      <button class="btn" onclick={onclose}>Cancel</button>
      <button class="btn primary" disabled={!element} onclick={addElement}>Add</button>
    </div>
  </Popover>
{:else if stage === 'video'}
  <Popover {onclose} width={640}>
    <div class="preview" class:loading>
      {#if preview}
        <img src={preview} alt="" draggable="false" />
      {:else}
        <span class="muted">{picked ? (loading ? 'Getting the picture…' : 'No picture of this source yet.') : 'Pick a source below.'}</span>
      {/if}
    </div>
    <div class="sources" role="listbox" aria-label="Sources">
      {#if tab === 'desktop'}
        {#each monitors as m (m.name)}
          {@render row({ kind: 'display', device: m.name }, 'monitor', monitorName(m.name), `${m.width}×${m.height}${m.primary ? ' · main' : ''}`)}
        {:else}
          <p class="muted">No monitor was found.</p>
        {/each}
      {:else if tab === 'window'}
        {#each plain as w (w.id)}
          {@render row(windowRef(w), 'window', w.app || w.title, w.app && w.title !== w.app ? w.title : `${w.width}×${w.height}`)}
        {:else}
          <p class="muted">No open window to show. A minimized window cannot be captured, and a game's window is under Game.</p>
        {/each}
      {:else if tab === 'game'}
        {#each games as w (w.id)}
          {@render row(windowRef(w), 'gamepad', w.app || w.title, w.app && w.title !== w.app ? w.title : `${w.width}×${w.height}`)}
        {:else}
          <p class="muted">No running game was found. A game that is not listed here can be added from Window.</p>
        {/each}
      {:else if tab === 'camera'}
        {#each cameras as c (c.id)}
          {@render row({ kind: 'camera', id: c.id, name: c.name }, 'camera', c.name, '')}
        {:else}
          <p class="muted">No camera was found.</p>
        {/each}
      {:else}
        <div class="servers">
          <button class="btn" onclick={() => startServer('rtmp')}>Start an RTMP server</button>
          <button class="btn" onclick={() => startServer('srt')}>Start an SRT server</button>
        </div>
        {#each externals as x (x.id)}
          {@render row({ kind: 'external', id: x.id, name: x.name }, 'component', x.name, externalStateText(x))}
          {#if x.state === 'waiting' && same(picked, { kind: 'external', id: x.id, name: x.name })}
            <p class="address">Send to <span class="sel">{x.address}</span>{#if x.key}, {x.kind === 'srt' ? 'stream ID' : 'stream key'} <span class="sel">{x.key}</span>{/if}</p>
          {/if}
        {:else}
          <p class="muted">A server takes what a streaming program, a GoPro or another PC sends to this one, as a source.</p>
        {/each}
        {#each widgetSources as w (w.source.kind === 'widget' ? w.source.part : '')}
          {@render row(w.source, 'component', sourceName(w.source), `Widget · ${w.plugin}`)}
        {/each}
      {/if}
    </div>
    {#if tab === 'desktop' || tab === 'window' || tab === 'game'}
      <CaptureMethod value={capture} onchange={(c) => (capture = c)} />
    {/if}
    <div class="buttons">
      <button class="btn" onclick={onclose}>Cancel</button>
      <button class="btn primary" disabled={!picked || inScene(picked)} onclick={addVideo}>Add</button>
    </div>
  </Popover>
{:else}
  <Popover {onclose} width={720}>
    <div class="audio">
      <section aria-label="Audio inputs">
        <h3>Inputs</h3>
        <div class="sources" role="listbox" aria-label="Audio inputs">
          {#each [{ kind: 'input', target: null, name: 'Default microphone' } as AudioChoice, ...inputs.map((d): AudioChoice => ({ kind: 'input', target: d.id, name: d.name }))] as c (c.target ?? '')}
            <button class="row" class:picked={sameSound(c)} role="option" aria-selected={sameSound(c)} disabled={has(c)} onclick={() => (sound = c)} ondblclick={addAudio}>
              <Icon name="mic" size={18} />
              <span class="grow">{c.name}</span>
              {#if has(c)}<span class="sub">Added</span>{/if}
            </button>
          {/each}
        </div>
      </section>
      <section aria-label="What this PC plays">
        <h3>Applications</h3>
        <div class="tiles" role="listbox" aria-label="What this PC plays">
          {#each soundChoices as c (c.target ?? '')}
            <button class="tile" class:picked={sameSound(c)} role="option" aria-selected={sameSound(c)} disabled={has(c)} aria-label={c.kind === 'desktop' ? 'Everything this PC plays, except Anchor Watch' : c.name} onclick={() => (sound = c)} ondblclick={addAudio}>
              <span class="thumb">
                {#if c.target && pictures[c.target]}
                  <img src={pictures[c.target]} alt="" draggable="false" />
                {:else}
                  <Icon name={c.kind === 'desktop' ? 'monitor' : 'music'} size={30} />
                {/if}
              </span>
              <span class="tname">{c.name}{has(c) ? ' · added' : ''}</span>
            </button>
          {/each}
        </div>
      </section>
    </div>
    {#if full}<p class="muted">There are {MAX_AUDIO_SOURCES} audio sources already, which is the most. Remove one to add another.</p>{/if}
    <div class="buttons">
      <button class="btn" onclick={onclose}>Cancel</button>
      <button class="btn primary" disabled={!sound || full || adding} onclick={addAudio}>Add</button>
    </div>
  </Popover>
{/if}

<style>
  /* Buttons straight in the window: two steps from its edge (the window's own padding),
     the app's gap between two, and what is in each a step or more from its edge. */
  .kinds {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: var(--btn-gap);
  }
  .kind {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--step);
    padding: calc(2 * var(--step)) var(--step);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
  }
  .kind:hover {
    border-color: var(--c-hl-high);
    background: var(--c-overlay);
  }
  .preview {
    aspect-ratio: 16 / 9;
    /* In a low window the picture gives way, so the list and the buttons stay in sight. */
    max-height: 38vh;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--r-md);
    background: #000;
    overflow: hidden;
  }
  .preview img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .preview.loading img {
    opacity: var(--dim);
  }
  .sources {
    display: flex;
    flex-direction: column;
    gap: var(--gap-xs);
    height: 170px;
    flex: none;
    overflow-y: auto;
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--gap);
    min-height: var(--ctl-h);
    flex: none;
    padding: 0 var(--pad-1) 0 var(--pad-1);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
  }
  .row:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .row.picked {
    border-color: var(--c-iris);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .sources.elements {
    height: 320px;
  }
  .row.tall {
    min-height: 52px;
  }
  .two {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .ename,
  .eabout {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .eabout {
    font-size: var(--fs-sm);
    color: var(--c-muted);
  }
  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    max-width: 50%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--c-muted);
  }
  .servers {
    display: flex;
    gap: var(--btn-gap);
    margin-bottom: var(--gap-sm);
  }
  .address {
    margin: 0 0 var(--gap-sm) 34px;
    color: var(--c-subtle);
  }
  .sel {
    user-select: text;
    color: var(--c-text);
  }
  .sources > .muted {
    margin: var(--gap);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: var(--btn-gap);
  }
  .audio {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: var(--gap);
  }
  .audio section {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    min-width: 0;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .audio .sources,
  .tiles {
    height: 300px;
  }
  h3 {
    margin: 0 var(--gap-sm);
    font-size: var(--fs-sm);
    font-weight: 400;
    color: var(--c-subtle);
  }
  .tiles {
    display: grid;
    grid-template-columns: 1fr 1fr;
    align-content: start;
    gap: var(--btn-gap);
    overflow-y: auto;
  }
  .tile {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
    padding: var(--btn-gap);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
  }
  .tile:hover:not(:disabled) {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .tile.picked {
    border-color: var(--c-iris);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .thumb {
    aspect-ratio: 16 / 9;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--r-xs);
    background: var(--c-base);
    color: var(--c-muted);
    overflow: hidden;
  }
  .thumb img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .tname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
