<script lang="ts">
  /**
   * What to share in the call, with a thumbnail of each choice.
   *
   * `screen`: four tabs (Screens, Applications, Other devices, Share Audio). Share Audio
   * is apart from the others: one app's sound goes to everyone in the voice channel at
   * once, next to the voices, with nothing to watch; each running copy of an app is a card
   * with a picture of its window, so two copies can be told apart. Plugins' shares come
   * first, a card each while the plugin can work here (see `shareCards`). In the other tabs several sources can be
   * chosen; each goes out on its own channel, and the chosen ones sit in a row of small
   * thumbnails at the bottom with the quality and frame rate. Other devices has the
   * cameras and incoming streams: Start RTMP server (or SRT) gives an address and key to
   * send to from a streaming program, a phone or another PC.
   *
   * `camera`: only the cameras, for the camera button when there is more than one.
   *
   * A camera chosen (in either) shows live first, in the camera preview, with Go live and
   * Cancel: Go live shares it at once, with whatever else is chosen here.
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { listShareApps, listWindows, pluginSharePrograms, type MonitorInfo, type ShareApp, type ShareProgram, type Preset, type WindowInfo } from '../../lib/backend';
  import { FPS_CHOICES, qualityPresets, savedQuality, sharedSources, shareSources, stopSharing, type ShareQuality } from '../../lib/share';
  import {
    addExternal,
    addExternalKey,
    externalStateText,
    listCameras,
    listExternal,
    listStudioMonitors,
    MAX_CHANNELS,
    monitorName,
    removeExternal,
    sameSource,
    sourceName,
    sourceThumbnail,
    type CameraInfo,
    type ExternalView,
    type SourceRef,
  } from '../../lib/studio';
  import Icon from '../Icon.svelte';
  import CameraPreview from './CameraPreview.svelte';
  import { plugins } from '../../lib/plugins.svelte';

  type Tab = 'screens' | 'apps' | 'devices' | 'audio';
  let { mode = 'screen', onclose }: { mode?: 'screen' | 'camera'; onclose: () => void } = $props();

  const TABS: { id: Tab; label: string }[] = [
    { id: 'screens', label: 'Screens' },
    { id: 'apps', label: 'Applications' },
    { id: 'devices', label: 'Other devices' },
    { id: 'audio', label: 'Share Audio' },
  ];
  const AUDIO_POLL_MS = 3000;
  /** Thumbnails taken at once; each opens the screen, window or camera for a moment. */
  const AT_ONCE = 2;
  const EXTERNAL_POLL_MS = 2000;

  let tab = $state<Tab>('screens');
  let monitors = $state<MonitorInfo[]>([]);
  let windows = $state<WindowInfo[]>([]);
  let cameras = $state<CameraInfo[]>([]);
  let externals = $state<ExternalView[]>([]);
  /** Apps with sound, for Share Audio, and the one chosen there. */
  let audioApps = $state<ShareApp[]>([]);
  /** The last picture there was of each copy's window. A window is known by its title,
   *  which changes with every song or tab: until the picture under the new title is
   *  there, the card shows the one before. */
  let lastPicture = $state<Record<number, string>>({});
  $effect(() => {
    for (const a of audioApps) {
      const w = appWindow(a);
      const url = w && thumbs[keyOf(w)];
      if (url && lastPicture[a.pid] !== url) lastPicture[a.pid] = url;
    }
  });
  let audioLoaded = $state(false);
  /** How the programs of plugins' shares stand: running, sending their own sound. */
  let programs = $state<ShareProgram[]>([]);
  /** The card chosen in Share Audio, by its key. */
  let audioPick = $state<string | null>(null);
  let loaded = $state(false);
  let chosen = $state<SourceRef[]>([]);
  let shared = $state<SourceRef[]>([]);
  let presets = $state<Preset[]>([]);
  let quality = $state<ShareQuality>(savedQuality());
  let busy = $state(false);
  let starting = $state<'rtmp' | 'srt' | null>(null);
  let copied = $state('');
  /** The camera shown live before it is shared. */
  let previewing = $state<CameraInfo | null>(null);
  /** Thumbnails by source key: an object URL, or '' while it could not be taken. */
  let thumbs = $state<Record<string, string>>({});

  const live = $derived(!!app.me?.live);
  const camRef = (c: CameraInfo): SourceRef => ({ kind: 'camera', id: c.id, name: c.name });
  const extRef = (e: ExternalView): SourceRef => ({ kind: 'external', id: e.id, name: e.name });
  const monRef = (m: MonitorInfo): SourceRef => ({ kind: 'display', device: m.name });
  const winRef = (w: WindowInfo): SourceRef => ({ kind: 'window', exe: w.exe, title: w.title, app: w.app });

  function keyOf(s: SourceRef): string {
    switch (s.kind) {
      case 'display':
        return `d:${s.device}`;
      case 'window':
        return `w:${s.exe.toLowerCase()}|${s.title}`;
      case 'camera':
        return `c:${s.id}`;
      case 'external':
        return `e:${s.id}`;
      case 'widget':
        return `g:${s.part}`;
      case 'helper':
        return `h:${s.part}:${s.instance}`;
      case 'program':
        return 'p';
    }
  }

  const isChosen = (s: SourceRef) => chosen.some((c) => sameSource(c, s));
  const full = $derived(chosen.length >= MAX_CHANNELS);

  // ---- Thumbnails, a few at a time, newest asked first

  const queue: SourceRef[] = [];
  const asked = new Set<string>();
  let running = 0;
  let destroyed = false;

  function want(s: SourceRef, again = false) {
    const k = keyOf(s);
    if (asked.has(k) && !again) return;
    asked.add(k);
    queue.push(s);
    pump();
  }

  function pump() {
    while (running < AT_ONCE && queue.length && !destroyed) {
      const s = queue.shift()!;
      running++;
      sourceThumbnail(s)
        .then((blob) => {
          if (destroyed) return;
          const k = keyOf(s);
          if (thumbs[k]) URL.revokeObjectURL(thumbs[k]);
          thumbs = { ...thumbs, [k]: URL.createObjectURL(blob) };
        })
        .catch(() => !destroyed && !thumbs[keyOf(s)] && (thumbs = { ...thumbs, [keyOf(s)]: '' }))
        .finally(() => {
          running--;
          pump();
        });
    }
  }

  // Each tab's thumbnails when it shows, and those of what is chosen.
  $effect(() => {
    if (!loaded) return;
    if (mode === 'camera' || tab === 'devices') {
      // Only a camera that is shared already: its channel has a picture ready. A picture
      // of any other means opening the camera, which takes it seconds and leaves it busy
      // when it is picked a moment later; its icon stands in until it is picked.
      cameras.filter((c) => isChosen(camRef(c))).forEach((c) => want(camRef(c)));
      externals.filter((e) => e.state === 'receiving').forEach((e) => want(extRef(e)));
    } else if (tab === 'screens') monitors.forEach((m) => want(monRef(m)));
    else if (tab === 'apps') windows.forEach((w) => want(winRef(w)));
    chosen.forEach((s) => want(s));
  });

  // ---- Share Audio: the apps with sound, looked up while its tab shows

  $effect(() => {
    if (tab !== 'audio') return;
    let alive = true;
    const read = async () => {
      const [found, standing] = await Promise.all([listShareApps().catch(() => null), pluginSharePrograms().catch(() => null)]);
      if (!alive) return;
      if (found) {
        audioApps = found;
        // A picture of each copy's first window.
        for (const a of found) if (a.windows[0]) want(appWindow(a)!);
      }
      if (standing) programs = standing;
      audioLoaded = true;
    };
    void read();
    const timer = setInterval(read, AUDIO_POLL_MS);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  });

  /** The window that stands for a copy of an app: its first open one. */
  const appWindow = (a: ShareApp): SourceRef | null => (a.windows[0] ? { kind: 'window', ...a.windows[0] } : null);
  /** The copy shared now: by its process, or (one that was not chosen by copy) by its app. */
  const isShared = (a: ShareApp) => app.sharedAudio === a.exe && (app.sharedAudioPid === null || app.sharedAudioPid === a.pid);

  /** A card of Share Audio: a plugin's share, or an app with sound. */
  interface AudioCard {
    key: string;
    exe: string;
    /** The copy to share; null for whichever copy (a plugin's program that sends its own sound). */
    pid: number | null;
    title: string;
    sub: string;
    /** It can be shared now. */
    ready: boolean;
    shared: boolean;
    playing: boolean;
    /** `<plugin>/<part>`: the share whose details and controls go with the sound. */
    plugin: string | null;
    /** The copy with sound, for its window's picture. */
    copy: ShareApp | null;
  }

  const sameExe = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
  const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

  /**
   * Plugins' shares (`voice.shared-audio`) come first, one card each for as long as the
   * plugin can work here, in place of their program's own card: its sound goes with its
   * details and controls. One whose program sends its own sound (Surf, while its browser
   * extension is linked) can be shared at once, before anything plays; any other once its
   * program has sound, as an app is.
   */
  const shareCards = $derived(
    plugins.forRole('voice.shared-audio').flatMap(({ plugin, part }): AudioCard[] => {
      const program = part.share?.program;
      if (!program) return [];
      const id = `${plugin.id}/${part.id}`;
      const stands = programs.find((p) => p.part === id);
      const copy = audioApps.find((a) => sameExe(a.exe, program)) ?? null;
      const name = capital(stands?.name ?? program.replace(/\.exe$/i, ''));
      const sends = !!stands?.sends;
      let sub: string;
      if (sends) sub = `${plugin.name} · with its details and controls`;
      else if (copy) sub = `All of ${name}'s sound · ${plugin.name} isn't linked yet`;
      else if (stands?.running) sub = `${plugin.name} isn't linked in ${name} yet`;
      else sub = `${name} isn't running`;
      // One that cannot be shared now (its program is not running) is not offered.
      if (!sends && !copy) return [];
      return [{ key: `p:${id}`, exe: program, pid: sends ? null : (copy?.pid ?? null), title: part.name, sub, ready: sends || !!copy, shared: app.sharedPlugin === id, playing: !!copy?.playing, plugin: id, copy }];
    }),
  );
  /** Apps with sound that no plugin's share stands for. */
  const appCards = $derived(
    audioApps
      // Only an app with a window, minimized or not: not something in the background.
      .filter((a) => a.open && !plugins.forRole('voice.shared-audio').some(({ part }) => part.share?.program && sameExe(part.share.program, a.exe)))
      .map((a): AudioCard => ({
        key: `a:${a.pid}`,
        exe: a.exe,
        pid: a.pid,
        title: a.name,
        sub: a.windows.length ? a.windows[0].title + (a.windows.length > 1 ? ` · ${a.windows.length - 1} more` : '') : 'Minimized',
        ready: true,
        shared: !app.sharedPlugin && isShared(a),
        playing: a.playing,
        plugin: null,
        copy: a,
      })),
  );
  const audioCards = $derived([...shareCards, ...appCards]);
  /** The card chosen, while it can still be shared. */
  const picked = $derived(audioCards.find((c) => c.key === audioPick && c.ready) ?? null);

  async function audio(work: () => Promise<void>) {
    busy = true;
    try {
      await work();
      onclose();
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    } finally {
      busy = false;
    }
  }

  // ---- Loading

  let poll: ReturnType<typeof setInterval> | undefined;

  async function refreshExternals() {
    const before = new Map(externals.map((e) => [e.id, e.state]));
    externals = await listExternal().catch(() => externals);
    // A stream that just came in: its first picture.
    for (const e of externals) if (e.state === 'receiving' && before.get(e.id) !== 'receiving') want(extRef(e), true);
  }

  onMount(async () => {
    const [m, w, c, e, s, p] = await Promise.all([
      mode === 'camera' ? [] : listStudioMonitors().catch(() => []),
      mode === 'camera' ? [] : listWindows().catch(() => []),
      listCameras().catch(() => []),
      mode === 'camera' ? [] : listExternal().catch(() => []),
      sharedSources().catch(() => []),
      qualityPresets().catch(() => []),
    ]);
    monitors = m;
    windows = w.filter((x) => !x.minimized);
    cameras = c;
    externals = e;
    shared = s;
    chosen = [...s];
    presets = p;
    if (!presets.some((x) => x.id === quality.preset) && presets[0]) quality = { ...quality, preset: presets[0].id };
    loaded = true;
    // Not if the picker closed while the lists were read: nothing would stop it.
    if (mode === 'screen' && !gone) poll = setInterval(() => tab === 'devices' && void refreshExternals(), EXTERNAL_POLL_MS);
  });

  let gone = false;
  onDestroy(() => (gone = true));

  onDestroy(() => {
    destroyed = true;
    clearInterval(poll);
    Object.values(thumbs).forEach((u) => u && URL.revokeObjectURL(u));
  });

  // ---- Choosing and sharing

  function toggle(s: SourceRef) {
    if (isChosen(s)) chosen = chosen.filter((c) => !sameSource(c, s));
    else if (full) app.fail(`At most ${MAX_CHANNELS} sources at once.`);
    else chosen = [...chosen, s];
  }

  /** Does `work`, then closes the picker. False: it did not work (and why was said). */
  async function run(work: () => Promise<void>): Promise<boolean> {
    const room = app.me?.voice;
    if (!room) return false;
    busy = true;
    try {
      await work();
      await app.refresh();
      await app.updateSharing();
      onclose();
      return true;
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
      return false;
    } finally {
      busy = false;
    }
  }

  const share = () => run(() => shareSources(app.me!.voice!, chosen, quality));
  const stop = () => run(stopSharing);

  /** A card was pressed: a camera not chosen yet shows live first, the rest are ticked or unticked. */
  function pick(s: SourceRef) {
    const cam = s.kind === 'camera' && (mode === 'camera' || !isChosen(s)) ? cameras.find((c) => c.id === s.id) : undefined;
    if (!cam) return toggle(s);
    if (mode === 'screen' && full) return app.fail(`At most ${MAX_CHANNELS} sources at once.`);
    previewing = cam;
  }

  /**
   * Go live from the camera preview. The camera chooser: this camera joins what is shared
   * (another camera stays). The share picker: it is shared with everything chosen here.
   */
  function goLive(c: CameraInfo): Promise<boolean> {
    const others = (list: SourceRef[]) => list.filter((s) => !sameSource(s, camRef(c)));
    if (mode === 'camera') return run(() => shareSources(app.me!.voice!, [...others(shared), camRef(c)], live ? undefined : savedQuality()));
    return run(() => shareSources(app.me!.voice!, [...others(chosen), camRef(c)], quality));
  }

  async function startServer(kind: 'rtmp' | 'srt') {
    starting = kind;
    try {
      const n = externals.filter((e) => e.kind === kind).length + 1;
      const added = await addExternal({ kind, name: `${kind.toUpperCase()} ${n}` });
      externals = [...externals.filter((e) => e.id !== added.id), added];
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    } finally {
      starting = null;
    }
  }

  async function addKey(e: ExternalView) {
    try {
      const keyed = await addExternalKey(e.id);
      externals = externals.map((x) => (x.id === keyed.id ? keyed : x));
    } catch (err) {
      app.fail(err instanceof Error ? err.message : String(err));
    }
  }

  async function stopServer(e: ExternalView) {
    try {
      await removeExternal(e.id);
      externals = externals.filter((x) => x.id !== e.id);
      chosen = chosen.filter((c) => !sameSource(c, extRef(e)));
    } catch (err) {
      app.fail(err instanceof Error ? err.message : String(err));
    }
  }

  async function copy(text: string, what: string) {
    try {
      await navigator.clipboard.writeText(text);
      copied = what;
      setTimeout(() => copied === what && (copied = ''), 1500);
    } catch {
      app.fail('Could not copy that.');
    }
  }

  const changed = $derived(chosen.length !== shared.length || chosen.some((c) => !shared.some((s) => sameSource(s, c))));
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !previewing && onclose()} />

{#snippet card(s: SourceRef, title: string, sub: string, icon: 'monitor' | 'pop-out-player' | 'camera' | 'rss')}
  {@const k = keyOf(s)}
  <button class="card" class:chosen={mode === 'screen' && isChosen(s)} disabled={busy} aria-label={sub ? `${title} · ${sub}` : title} onclick={() => pick(s)}>
    <span class="thumb">
      {#if thumbs[k]}
        <img src={thumbs[k]} alt="" draggable="false" />
      {:else}
        <span class="placeholder" class:loading={thumbs[k] === undefined}><Icon name={icon} size={34} /></span>
      {/if}
      {#if mode === 'screen' && isChosen(s)}<span class="tick"><Icon name="check" size={16} /></span>{/if}
    </span>
    <span class="label">{title}</span>
    {#if sub}<span class="sub">{sub}</span>{/if}
  </button>
{/snippet}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={onclose}>
  <div class="box" class:camera={mode === 'camera'} onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label={mode === 'camera' ? 'Choose a camera' : 'Share'}>
    <header>
      <span class="title">{mode === 'camera' ? 'Choose a camera' : 'Share'}</span>
      {#if mode === 'screen'}
        <div class="tabs" role="tablist">
          {#each TABS as t (t.id)}
            <button role="tab" aria-selected={tab === t.id} class:on={tab === t.id} onclick={() => (tab = t.id)}>{t.label}</button>
          {/each}
        </div>
      {/if}
      <button class="x" aria-label="Close" onclick={onclose}><Icon name="circle-x" size={22} /></button>
    </header>

    <div class="body">
      {#if !loaded}
        <p class="muted">Looking for what you can share…</p>
      {:else if mode === 'camera'}
        <div class="grid">
          {#each cameras as c (c.id)}
            {@render card(camRef(c), c.name, '', 'camera')}
          {/each}
        </div>
      {:else if tab === 'screens'}
        <div class="grid">
          {#each monitors as m (m.name)}
            {@render card(monRef(m), monitorName(m.name), `${m.width}×${m.height}${m.primary ? ' · main' : ''}`, 'monitor')}
          {:else}
            <p class="muted">No screens found.</p>
          {/each}
        </div>
      {:else if tab === 'apps'}
        <div class="grid">
          {#each windows as w (w.id)}
            {@render card(winRef(w), w.app || w.exe, w.title, 'pop-out-player')}
          {:else}
            <p class="muted">No open windows to share. Minimised windows are left out.</p>
          {/each}
        </div>
      {:else if tab === 'audio'}
        <div class="grid" role="radiogroup" aria-label="The app whose audio is shared">
          {#each audioCards as c (c.key)}
            {@const w = c.copy ? appWindow(c.copy) : null}
            {@const k = w ? keyOf(w) : ''}
            {@const on = audioPick ? audioPick === c.key : c.shared}
            {@const state = c.shared ? 'Shared now' : c.playing ? 'Playing' : ''}
            <button class="card" role="radio" aria-checked={on} class:chosen={on} disabled={busy || !c.ready} aria-label="{c.title} · {c.sub}" onclick={() => (audioPick = c.key)}>
              <span class="thumb">
                {#if (k && thumbs[k]) || (c.copy && lastPicture[c.copy.pid])}
                  <img src={(k && thumbs[k]) || lastPicture[c.copy!.pid]} alt="" draggable="false" />
                {:else}
                  <span class="placeholder" class:loading={!!k && thumbs[k] === undefined}><Icon name="music" size={34} /></span>
                {/if}
                {#if state}<span class="state" class:now={c.shared}>{state}</span>{/if}
                {#if c.plugin}<span class="plug"><Icon name="plug" size={18} /></span>{/if}
              </span>
              <span class="label">{c.title}</span>
              <span class="sub">{c.sub}</span>
            </button>
          {:else}
            <p class="muted">{audioLoaded ? 'No app has sound open. Start the music or the video, and it shows here.' : 'Looking for apps with sound…'}</p>
          {/each}
        </div>
      {:else}
        <h3>Cameras</h3>
        <div class="grid">
          {#each cameras as c (c.id)}
            {@render card(camRef(c), c.name, 'Camera', 'camera')}
          {:else}
            <p class="muted">No cameras found.</p>
          {/each}
        </div>
        <h3>Incoming streams</h3>
        <div class="grid">
          {#each externals as e (e.id)}
            {#if e.state === 'receiving'}
              <div class="stack">
                {@render card(extRef(e), e.name, e.video ? `${e.video.width}×${e.video.height} · ${Math.round(e.video.fps)} fps` : 'Receiving', 'rss')}
                <button class="stopserver" aria-label="Stop {e.name}" onclick={() => stopServer(e)}><Icon name="trash" size={16} /></button>
              </div>
            {:else}
              <div class="server">
                <div class="srvhead">
                  <span class="label">{e.name}</span>
                  <button class="icon" aria-label="Stop {e.name}" onclick={() => stopServer(e)}><Icon name="trash" size={16} /></button>
                </div>
                <span class="sub" class:bad={e.state === 'failed'}>{e.error ?? externalStateText(e)}</span>
                <div class="copyrow">
                  <code>{e.address}</code>
                  <button class="icon" aria-label="Copy the address" onclick={() => copy(e.address, `${e.id}a`)}><Icon name={copied === `${e.id}a` ? 'check' : 'copy'} size={16} /></button>
                </div>
                {#if e.key}
                  <div class="copyrow">
                    <code>{e.key}</code>
                    <button class="icon" aria-label="Copy the key" onclick={() => copy(e.key!, `${e.id}k`)}><Icon name={copied === `${e.id}k` ? 'check' : 'copy'} size={16} /></button>
                  </div>
                {:else if e.kind === 'rtmp' || e.kind === 'srt'}
                  <button class="btn" onclick={() => addKey(e)}><Icon name="circle-plus" size={18} /> Add key</button>
                {/if}
              </div>
            {/if}
          {/each}
          <div class="starts">
            <button class="btn" disabled={!!starting} onclick={() => startServer('rtmp')}><Icon name="rss" size={18} /> {starting === 'rtmp' ? 'Starting…' : 'Start RTMP server'}</button>
            <button class="btn" disabled={!!starting} onclick={() => startServer('srt')}><Icon name="rss" size={18} /> {starting === 'srt' ? 'Starting…' : 'Start SRT server'}</button>
          </div>
        </div>
      {/if}
    </div>

    {#if mode === 'screen' && tab === 'audio'}
      {@const now = audioCards.find((c) => c.shared)}
      <div class="tray" aria-label="The audio shared now">
        {#if now}
          {@const w = now.copy ? appWindow(now.copy) : null}
          {@const url = (w && thumbs[keyOf(w)]) || (now.copy && lastPicture[now.copy.pid])}
          <div class="mini">
            <span class="minithumb">
              {#if url}<img src={url} alt="" draggable="false" />{/if}
            </span>
            <span class="mininame">{now.title}</span>
            <button class="unpick" aria-label="Stop sharing {now.title}" disabled={busy} onclick={() => audio(() => app.stopAudio())}><Icon name="circle-x" size={16} /></button>
          </div>
        {:else}
          <p class="muted hint">Choose a source.</p>
        {/if}
      </div>
      <footer>
        <span class="grow"></span>
        {#if app.sharedAudio}
          <button class="btn danger" disabled={busy} onclick={() => audio(() => app.stopAudio())}><Icon name="muted" size={18} /> Stop sharing audio</button>
        {/if}
        <button class="btn primary" disabled={busy || !picked || picked.shared} onclick={() => {
            const c = picked!;
            return audio(() => app.shareAudio(c.exe, c.pid, c.plugin));
          }}><Icon name="music" size={18} /> Share audio</button>
      </footer>
    {:else if mode === 'screen'}
      <div class="tray" aria-label="Chosen sources">
        {#each chosen as s (keyOf(s))}
          <div class="mini">
            <span class="minithumb">
              {#if thumbs[keyOf(s)]}<img src={thumbs[keyOf(s)]} alt="" draggable="false" />{/if}
            </span>
            <span class="mininame">{sourceName(s)}</span>
            <button class="unpick" aria-label="Remove {sourceName(s)}" onclick={() => toggle(s)}><Icon name="circle-x" size={16} /></button>
          </div>
        {:else}
          <p class="muted hint">Choose one or more sources.</p>
        {/each}
      </div>
      <footer>
        <div class="seg" role="radiogroup" aria-label="Quality">
          {#each presets as p (p.id)}
            <button role="radio" aria-checked={quality.preset === p.id} class:on={quality.preset === p.id} aria-label={p.description} onclick={() => (quality = { ...quality, preset: p.id })}>{p.label}</button>
          {/each}
        </div>
        <div class="seg" role="radiogroup" aria-label="Frame rate">
          {#each FPS_CHOICES as f (f)}
            <button role="radio" aria-checked={quality.fps === f} class:on={quality.fps === f} aria-label="{f} frames per second" onclick={() => (quality = { ...quality, fps: f })}>{f}</button>
          {/each}
          <span class="unit">fps</span>
        </div>
        <span class="grow"></span>
        {#if live}
          <button class="btn danger" disabled={busy} onclick={stop}><Icon name="screen-share-off" size={18} /> Stop sharing</button>
        {/if}
        <button class="btn primary" disabled={busy || !chosen.length} onclick={share}>
          <Icon name="screen-share" size={18} />
          {live ? (changed ? 'Update' : 'Apply') : 'Share'}{chosen.length > 1 ? ` ${chosen.length}` : ''}
        </button>
      </footer>
    {/if}
  </div>
</div>

{#if previewing}
  {@const cam = previewing}
  <CameraPreview camera={cam} golive={() => goLive(cam)} onclose={() => (previewing = null)} />
{/if}

<style>
  /* Share Audio: on a copy's picture, whether it plays or is the one shared. */
  .state {
    position: absolute;
    left: 6px;
    bottom: 6px;
    padding: 1px var(--gap);
    border-radius: var(--r-sm);
    background: var(--scrim);
    color: var(--c-text);
    font-size: var(--fs-sm);
  }
  .plug {
    position: absolute;
    top: 6px;
    left: 6px;
    display: flex;
    padding: var(--gap-sm);
    border-radius: var(--r-sm);
    background: var(--scrim);
    color: var(--c-text);
  }
  .state.now {
    background: var(--c-text);
    color: var(--c-base);
  }
  .veil {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--scrim);
  }
  .box {
    width: min(940px, 94vw);
    height: min(680px, 90vh);
    display: flex;
    flex-direction: column;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  .box.camera {
    width: min(720px, 94vw);
    height: auto;
    max-height: 90vh;
  }
  header {
    display: flex;
    align-items: center;
    gap: calc(2 * var(--step));
    padding: var(--pad-2) var(--pad-2) 0;
  }
  .title {
    font-size: var(--fs-lg);
  }
  .tabs {
    display: flex;
    gap: var(--btn-gap);
    flex: 1;
  }
  .tabs button {
    height: var(--ctl-h);
    padding: 0 var(--pad-2);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .tabs button:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .tabs button.on {
    border-color: var(--c-hl-med);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .camera header {
    padding-bottom: var(--gap-sm);
  }
  .camera .title {
    flex: 1;
  }
  .x {
    margin-left: auto;
    display: flex;
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .x:hover {
    color: var(--c-text);
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: calc(2 * var(--step)) var(--pad-2);
  }
  h3 {
    margin: var(--gap-sm) 0 var(--step);
    font-size: var(--fs-sm);
    font-weight: 400;
    color: var(--c-subtle);
  }
  h3 ~ h3 {
    margin-top: calc(2 * var(--step));
  }
  .body > .muted {
    margin: 0 0 var(--step);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: calc(2 * var(--step));
  }
  .grid > .muted {
    grid-column: 1 / -1;
    margin: 0;
  }
  .card {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--gap-xs);
    padding: var(--gap);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-md);
    background: none;
    text-align: left;
  }
  .card:hover {
    background: var(--c-overlay);
  }
  .card.chosen {
    border-color: var(--c-text);
  }
  .thumb {
    position: relative;
    aspect-ratio: 16 / 9;
    margin-bottom: var(--btn-gap);
    display: flex;
    border-radius: var(--r-sm);
    background: var(--c-surface);
    overflow: hidden;
  }
  .thumb img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .placeholder {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--c-muted);
  }
  .placeholder.loading {
    animation: pulse 1.2s ease-in-out infinite;
  }
  @keyframes pulse {
    50% {
      opacity: 0.4;
    }
  }
  .tick {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 24px;
    height: 24px;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: 50%;
    background: var(--c-text);
    color: var(--c-base);
  }
  .label,
  .sub {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .sub {
    color: var(--c-muted);
  }
  .sub.bad {
    color: var(--c-love);
  }
  .stack {
    position: relative;
    min-width: 0;
    display: flex;
  }
  .stack > .card {
    flex: 1;
  }
  .stopserver {
    position: absolute;
    top: 14px;
    left: 14px;
    width: 28px;
    height: 28px;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: var(--scrim);
    color: var(--c-text);
  }
  .server {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    padding: var(--pad-1) var(--pad-1) var(--pad-1) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  .srvhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .copyrow {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
  }
  code {
    flex: 1;
    min-width: 0;
    padding: var(--gap-sm) var(--gap);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .icon {
    width: 28px;
    height: 28px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .icon:hover {
    color: var(--c-text);
    background: var(--c-overlay);
  }
  .starts {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: var(--gap);
    padding: var(--gap);
  }
  .tray {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--step);
    min-height: 88px;
    padding: var(--step) var(--pad-2);
    border-top: var(--rule-w) solid var(--c-hl-med);
    overflow-x: auto;
  }
  .hint {
    margin: 0;
  }
  .mini {
    position: relative;
    width: 112px;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
  }
  .minithumb {
    width: 112px;
    height: 63px;
    display: flex;
    border-radius: var(--r-sm);
    background: var(--c-surface);
    overflow: hidden;
  }
  .minithumb img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .mininame {
    font-size: var(--fs-xs);
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .unpick {
    position: absolute;
    top: 3px;
    right: 3px;
    display: flex;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: var(--c-surface);
    color: var(--c-text);
  }
  footer {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--step);
    padding: var(--step) var(--pad-2) var(--pad-2);
  }
  .seg {
    display: flex;
    align-items: center;
    gap: var(--gap-xs);
    padding: var(--gap-xs);
    border: var(--border-w) solid var(--border);
    border-radius: calc(var(--r-sm) + 3px);
  }
  .seg button {
    height: 30px;
    padding: 0 var(--pad-1);
    border: none;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .seg button:hover {
    color: var(--c-text);
  }
  .seg button.on {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .unit {
    padding: 0 var(--gap) 0 var(--gap-sm);
    color: var(--c-muted);
  }
  .grow {
    flex: 1;
  }
</style>
