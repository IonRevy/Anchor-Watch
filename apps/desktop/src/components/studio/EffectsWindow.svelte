<script lang="ts">
  /**
   * A source's effects, from the effect button on its row in Sources. A video source and
   * an audio source have the same window:
   *
   * - On top, the source as its effects leave it: a video source's picture (grey squares
   *   where it is see-through), an audio source's loudness and volume.
   * - Left, the effects it has, empty at first but for Add, which lists the effects there
   *   are. They are layered: the one on top of the list is applied last, over the ones
   *   under it. Each has a grip to drag it to another place, an eye to switch it off
   *   without removing it, and a bin.
   * - Right, the settings of the effect picked on the left.
   * - Under the effects, what the source comes with: a camera's own settings, and Source,
   *   which shows the other sources of its kind as pictures to have it show one of those
   *   instead (`SourceChoice`).
   * - An audio source has Mono or Stereo at the bottom left, beside Done.
   *
   * Every change is seen or heard at once.
   */
  import { onDestroy } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { contextMenu } from '../../lib/menu.svelte';
  import { grip, moved } from '../../lib/reorder';
  import { listShareApps, type ShareApp } from '../../lib/backend';
  import { AUDIO_EFFECTS, shown, VIDEO_EFFECTS, type EffectKind, type Param } from '../../lib/studioEffects';
  import { CHARACTER_SETS, saveCharacters, saveTable } from '../../lib/studioLooks';
  import { followsSize, layerName, layerSnapshot, MAX_EFFECTS, saveMaskImage, type EffectArea, type MaskShape, type VideoEffectItem } from '../../lib/studioScene';
  import { studio } from '../../lib/studioState.svelte';
  import type { AudioEffectItem } from '../../lib/studioAudio';
  import { plugins } from '../../lib/plugins.svelte';
  import ColorField from '../ColorField.svelte';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';
  import PluginSetting from '../PluginSetting.svelte';
  import Popover from '../Popover.svelte';
  import Select from '../Select.svelte';
  import Segmented from '../Segmented.svelte';
  import Switch from '../Switch.svelte';
  import CameraSettings from './CameraSettings.svelte';
  import Fader from './Fader.svelte';
  import SourceChoice from './SourceChoice.svelte';
  import SourceSettings from './SourceSettings.svelte';
  import WidgetSettings from './WidgetSettings.svelte';

  let { target, onclose }: { target: { kind: 'video'; layer: number } | { kind: 'audio'; source: number }; onclose: () => void } = $props();

  /** An effect of either kind, as this window handles it: its fields by name. */
  type Item = { id: number; on: boolean; kind: string } & Record<string, unknown>;

  const video = $derived(target.kind === 'video' ? studio.layer(target.layer) : null);
  const sound = $derived(target.kind === 'audio' ? (studio.audio.find((s) => s.id === target.source) ?? null) : null);
  const kinds = $derived((target.kind === 'video' ? VIDEO_EFFECTS : AUDIO_EFFECTS) as EffectKind<{ kind: string }>[]);
  /** The ones Add lists: an effect made for one kind of source is offered for that kind only. */
  const offered = $derived(kinds.filter((k) => !k.sources || (sound && k.sources.includes(sound.kind))));
  const items = $derived(((video?.effects ?? sound?.effects ?? []) as unknown) as Item[]);
  const name = $derived(video ? layerName(video) : (sound?.name ?? ''));

  let picked = $state<number | null>(null);
  /** What `picked` is for the entry a camera comes with: its own settings (`CameraSettings`). */
  const CAMERA = -1;
  const camera = $derived(video?.source.kind === 'camera' ? video.source : null);
  /** The same for the entry a widget comes with (`WidgetSettings`). */
  const WIDGET = -2;
  const widget = $derived(video?.source.kind === 'widget' ? video.source : null);
  /** And for the entry a plugin's source comes with (`SourceSettings`). */
  const SOURCE = -3;
  const helper = $derived(video?.source.kind === 'helper' ? video.source : null);
  /** And for Source, which every source that shows a screen, a window, a camera or a server has (`SourceChoice`). */
  const CHOICE = -4;
  const swappable = $derived(video && followsSize(video) ? video : null);
  const item = $derived(items.find((e) => e.id === picked) ?? null);

  /**
   * A plugin effect, as this window handles an effect: its part's name and description,
   * and (for Reset) what a new one starts with, as set in the plugin's window. None for
   * one whose plugin is not installed.
   */
  function pluginKind(e: Item): EffectKind<{ kind: string }> | null {
    const found = plugins.part(String(e.part ?? ''));
    if (!found) return null;
    return {
      kind: 'plugin',
      name: found.part.name,
      about: found.part.about ?? found.plugin.description,
      make: () => ({ kind: 'plugin', part: e.part, settings: { ...found.part.values } }),
      params: [],
    };
  }
  const kindOf = (e: Item) => (e.kind === 'plugin' ? pluginKind(e) : (kinds.find((k) => k.kind === e.kind) ?? null));
  const kind = $derived(item ? kindOf(item) : null);
  /** The picked effect's plugin part, when it is a plugin's. */
  const pluginPart = $derived(item?.kind === 'plugin' ? plugins.part(String(item.part)) : null);
  const pluginValues = $derived((item?.settings ?? {}) as Record<string, number>);

  // The source went (removed, or another scene was put on): nothing to show.
  $effect(() => {
    if (!video && !sound) onclose();
  });

  function set(next: Item[]) {
    if (target.kind === 'video') studio.setEffects(target.layer, next as unknown as VideoEffectItem[]);
    else void studio.setAudioEffects(target.source, next as unknown as AudioEffectItem[]);
  }

  const change = (id: number, fields: Record<string, unknown>) => set(items.map((e) => (e.id === id ? { ...e, ...fields } : e)));

  function add(k: EffectKind<{ kind: string }>) {
    if (items.length >= MAX_EFFECTS) return app.fail(`A source can have up to ${MAX_EFFECTS} effects.`);
    const id = Math.max(0, ...items.map((e) => e.id)) + 1;
    set([{ ...k.make(), id, on: true }, ...items]);
    picked = id;
  }

  /** A plugin's effect, starting with what its plugin's window says a new one starts with. */
  function addPlugin(plugin: string, part: string, values: Record<string, number>) {
    if (items.length >= MAX_EFFECTS) return app.fail(`A source can have up to ${MAX_EFFECTS} effects.`);
    const id = Math.max(0, ...items.map((e) => e.id)) + 1;
    set([{ kind: 'plugin', part: `${plugin}/${part}`, settings: { ...values }, id, on: true }, ...items]);
    picked = id;
  }

  function remove(id: number) {
    set(items.filter((e) => e.id !== id));
    if (picked === id) picked = null;
  }

  const addMenu = (e: MouseEvent) => {
    // Plugins' filters after the app's own: the parts whose role is this window's, offered
    // for this kind of source.
    const extra = video ? plugins.forRole('studio.video-filter', video.source.kind) : sound ? plugins.forRole('studio.audio-filter', sound.kind) : [];
    // By name, A to Z.
    const byName = <T,>(list: T[], of: (x: T) => string) => [...list].sort((a, b) => of(a).localeCompare(of(b)));
    contextMenu.open(e, [
      ...byName(offered, (k) => k.name).map((k) => ({ label: k.name, action: () => add(k) })),
      ...(extra.length ? [{ label: 'Plugins', heading: true }] : []),
      ...byName(extra, (x) => x.part.name).map(({ plugin, part }) => ({ label: `${part.name} (${plugin.name})`, action: () => addPlugin(plugin.id, part.id, part.values) })),
    ]);
  };

  /** A slider's place: the Level slider counts from 0, a setting from its lowest value. */
  const value = (p: Param) => Number(item?.[p.key] ?? p.min);
  const neutral = (p: Param) => Number((kind?.make() as Record<string, unknown>)[p.key] ?? p.min);
  /** A mask's sliders depend on its shape: a corner radius is a rectangle's, a soft edge a shape's. */
  const applies = (p: Param) => item?.kind !== 'mask' || (p.key === 'radius' ? item.shape === 'rectangle' : p.key === 'feather' ? item.shape !== 'image' : true);

  async function maskImage(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file || !item) return;
    try {
      change(item.id, { shape: 'image', image: await saveMaskImage(file), imageName: file.name });
    } catch (err) {
      app.fail(err instanceof Error ? err.message : 'That image could not be read.');
    }
  }

  async function tableFile(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file || !item) return;
    const id = item.id;
    try {
      change(id, { image: await saveTable(file), imageName: file.name });
    } catch (err) {
      app.fail(err instanceof Error ? err.message : 'That file could not be read.');
    }
  }

  /** An ASCII effect's characters: drawn and kept, then named in the effect. */
  async function characters(id: number, preset: string, chars: string) {
    drawing.add(id);
    change(id, { preset, chars });
    try {
      change(id, await saveCharacters(chars));
    } catch (err) {
      app.fail(err instanceof Error ? err.message : 'Those characters could not be drawn.');
    } finally {
      drawing.delete(id);
    }
  }
  /** The effects whose characters are being drawn now. */
  const drawing = new Set<number>();

  // An ASCII effect starts with its characters named but not drawn yet.
  $effect(() => {
    if (item?.kind === 'ascii' && !item.atlas && !drawing.has(item.id)) void characters(item.id, String(item.preset ?? 'standard'), String(item.chars ?? CHARACTER_SETS[0].chars));
  });

  // ---- "Leave out apps": the apps with sound now, and the ones picked before

  let apps = $state<ShareApp[]>([]);
  const leavesOut = $derived(item?.kind === 'leaveOut' ? ((item.apps ?? []) as string[]) : null);
  const sameApp = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
  /** The apps that are audio sources of their own: left out by the switch, not picked here. */
  const ownSources = $derived(studio.audio.filter((s) => s.kind === 'app' && s.target).map((s) => ({ exe: s.target!, name: s.name })));
  /** What can be picked: each app with sound once, then what was picked and does not run now. */
  const pickable = $derived.by(() => {
    const out = new Map<string, { exe: string; name: string }>();
    for (const a of apps) if (!out.has(a.exe.toLowerCase())) out.set(a.exe.toLowerCase(), { exe: a.exe, name: a.name });
    for (const exe of leavesOut ?? []) if (!out.has(exe.toLowerCase())) out.set(exe.toLowerCase(), { exe, name: exe.replace(/\.exe$/i, '') });
    return [...out.values()].filter((a) => !(item?.sources && ownSources.some((s) => sameApp(s.exe, a.exe))));
  });
  function leaveOut(exe: string, on: boolean) {
    if (!item || !leavesOut) return;
    const rest = leavesOut.filter((a) => !sameApp(a, exe));
    change(item.id, { apps: on ? [...rest, exe] : rest });
  }
  // Asked again every few seconds while the effect is picked: apps start and stop.
  $effect(() => {
    if (!leavesOut) return;
    const load = () => void listShareApps().then((a) => (apps = a)).catch(() => {});
    load();
    const again = setInterval(load, 3000);
    return () => clearInterval(again);
  });

  /** The area an effect is kept to, when it is given one: the middle half of the picture. */
  const AREA: EffectArea = { shape: 'rectangle', x: 0.5, y: 0.5, w: 0.5, h: 0.5, feather: 0, radius: 0, invert: false };
  const area = $derived((item?.area as EffectArea | null | undefined) ?? null);
  const setArea = (fields: Partial<EffectArea>) => item && change(item.id, { area: { ...(area ?? AREA), ...fields } });
  const AREA_PARAMS: Param[] = [
    { key: 'x', label: 'Horizontal position', min: 0, max: 1, step: 0.005, show: 100, unit: '%' },
    { key: 'y', label: 'Vertical position', min: 0, max: 1, step: 0.005, show: 100, unit: '%' },
    { key: 'w', label: 'Width', min: 0.01, max: 1, step: 0.005, show: 100, unit: '%' },
    { key: 'h', label: 'Height', min: 0.01, max: 1, step: 0.005, show: 100, unit: '%' },
    { key: 'feather', label: 'Soft edge', min: 0, max: 0.5, step: 0.01, show: 100, unit: '%' },
    { key: 'radius', label: 'Corner radius', min: 0, max: 0.5, step: 0.01, show: 100, unit: '%' },
  ];

  // ---- The picture on top: taken again as soon as the last one came

  let picture = $state<string | null>(null);
  let closed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function look() {
    if (closed || target.kind !== 'video') return;
    try {
      const blob = await layerSnapshot(target.layer);
      if (closed) return;
      if (picture) URL.revokeObjectURL(picture);
      picture = URL.createObjectURL(blob);
    } catch {
      // No picture yet, or the program is not running: tried again.
    }
    timer = setTimeout(look, 180);
  }

  void look();
  // A plugin effect's problems (its helper stopped, its plugin turned off) show while the window is open.
  const watching = setInterval(() => items.some((e) => e.kind === 'plugin') && void plugins.refresh(), 2000);
  onDestroy(() => {
    closed = true;
    clearInterval(watching);
    clearTimeout(timer);
    if (picture) URL.revokeObjectURL(picture);
  });

  const meter = (db: number | undefined) => (db === undefined ? 0 : Math.max(0, Math.min(1, (db + 60) / 60)));
</script>

<Popover {onclose} width={780}>
  {#if video}
    <div class="preview">
      {#if picture}
        <img src={picture} alt="" draggable="false" />
      {:else}<span class="muted">Waiting for {name}'s picture…</span>{/if}
    </div>
  {:else if sound}
    <div class="sound">
      <span class="sname">{sound.name}</span>
      <Fader level={sound.muted ? 0 : meter(studio.levels[sound.id])} sides={sound.mono ? null : sound.muted ? [0, 0] : [meter(studio.sides[sound.id]?.[0]), meter(studio.sides[sound.id]?.[1])]} value={Math.round(sound.gain * 100)} label="{sound.name} volume" onchange={(v) => studio.changeAudio(sound.id, { gain: v / 100 })} />
    </div>
  {/if}

  <div class="panels">
    <section aria-label="Effects">
      <header>
        <span>Effects</span>
        <button class="btn" disabled={items.length >= MAX_EFFECTS} onclick={addMenu}><Icon name="circle-plus" size={18} /> Add</button>
      </header>
      <div class="list" role="listbox" aria-label="Effects of {name}">
        {#each items as e (e.id)}
          {@const k = kindOf(e)}
          <div class="effect" class:off={!e.on} data-reorder="effect" data-id={e.id}>
            <span class="grip" use:grip={{ list: 'effect', id: e.id, onmove: (onto) => set(moved(items, e.id, onto)) }}><Icon name="grip-vertical" size={16} /></span>
            <button class="ename" class:picked={picked === e.id} role="option" aria-selected={picked === e.id} onclick={() => (picked = e.id)}>{k?.name ?? (e.kind === 'plugin' ? String(e.part) : e.kind)}</button>
            <button class="icon" aria-label={e.on ? `Switch ${k?.name} off` : `Switch ${k?.name} on`} onclick={() => change(e.id, { on: !e.on })}><Icon name={e.on ? 'eye' : 'eye-off'} size={16} /></button>
            <button class="icon x" aria-label="Remove {k?.name}" onclick={() => remove(e.id)}><Icon name="trash" size={14} /></button>
          </div>
        {:else}
          <p class="muted hint">No effects yet. Add lists the ones there are.</p>
        {/each}
        {#if camera || widget || helper || swappable}
        <div class="owns">
        {#if camera}
          <!-- The camera's own settings: applied in the camera, so under every effect, and always there. -->
          <div class="effect own"><button class="ename" class:picked={picked === CAMERA} role="option" aria-selected={picked === CAMERA} aria-label="The camera's own settings: always first, and cannot be removed" onclick={() => (picked = CAMERA)}>Camera</button></div>
        {/if}
        {#if widget}
          <!-- The widget's own settings: how it is drawn, so under every effect, and always there. -->
          <div class="effect own"><button class="ename" class:picked={picked === WIDGET} role="option" aria-selected={picked === WIDGET} aria-label="The widget's own settings: always first, and cannot be removed" onclick={() => (picked = WIDGET)}>Widget</button></div>
        {/if}
        {#if helper}
          <!-- The source's own settings: what its plugin draws, so under every effect, and always there. -->
          <div class="effect own"><button class="ename" class:picked={picked === SOURCE} role="option" aria-selected={picked === SOURCE} aria-label="{helper.name}'s own settings: always first, and cannot be removed" onclick={() => (picked = SOURCE)}>{helper.name}</button></div>
        {/if}
        {#if swappable}
          <!-- What it shows: last of all, and always there. -->
          <div class="effect own"><button class="ename" class:picked={picked === CHOICE} role="option" aria-selected={picked === CHOICE} aria-label="Source: what {name} shows" onclick={() => (picked = CHOICE)}>Source</button></div>
        {/if}
        </div>
        {/if}
      </div>
    </section>

    <section aria-label="Settings">
      {#if camera && picked === CAMERA}
        <CameraSettings id={camera.id} name={camera.name} />
      {:else if widget && picked === WIDGET}
        <WidgetSettings part={widget.part} name={widget.name} />
      {:else if helper && video && picked === SOURCE}
        <SourceSettings layer={video.id} part={helper.part} name={helper.name} />
      {:else if swappable && picked === CHOICE}
        {#key swappable.id}<SourceChoice layer={swappable} />{/key}
      {:else if item && kind}
        <header><span>{kind.name}</span><button class="btn" onclick={() => change(item.id, { ...kind.make() })}>Reset</button></header>
        <div class="settings">
          <p class="muted">{kind.about}</p>
          {#if pluginPart}
            {#if !pluginPart.plugin.on}
              <p class="muted">{pluginPart.plugin.name} is off (Settings › System › Plugins), so this effect does nothing.</p>
            {:else if pluginPart.part.unavailable}
              <p class="muted">This effect cannot work on this PC: {pluginPart.part.unavailable}</p>
            {/if}
            {#if pluginPart.plugin.on && pluginPart.part.problem}
              <p class="problem">{pluginPart.part.problem} Turn {pluginPart.plugin.name} off and on in Settings › System › Plugins to try again.</p>
            {/if}
            {#each pluginPart.part.settings as s (s.key)}
              <PluginSetting setting={s} value={pluginValues[s.key] ?? pluginPart.part.values[s.key] ?? s.default} onchange={(v) => change(item.id, { settings: { ...pluginValues, [s.key]: v } })} />
            {/each}
          {/if}
          {#if item.kind === 'mask'}
            <span class="lbl">Shape</span>
            <Segmented
              label="Shape"
              fill
              value={String(item.shape)}
              onchange={(id) => change(item.id, { shape: id as MaskShape })}
              options={[
                { id: 'rectangle', label: 'Rectangle' },
                { id: 'ellipse', label: 'Ellipse' },
                { id: 'image', label: 'Image' },
              ]}
            />
            {#if item.shape === 'image'}
              <div class="row">
                <label class="btn" aria-label="Any picture: its white stays, its black and see-through parts go"><Icon name="upload" size={18} /> Choose an image <input type="file" accept="image/*" class="sr-only" onchange={maskImage} /></label>
                <span class="muted grow">{item.image ? (item.imageName ?? 'An image is chosen') : 'No image yet: nothing is masked.'}</span>
              </div>
            {/if}
          {/if}
          {#if item.kind === 'chromaKey'}
            <div class="row">
              <label class="lbl" for="key">Key color</label>
              <ColorField id="key" value={String(item.color)} oninput={(c) => change(item.id, { color: c })} />
              <button class="btn" onclick={() => change(item.id, { color: '#00ff00' })}>Green</button>
              <button class="btn" onclick={() => change(item.id, { color: '#0000ff' })}>Blue</button>
            </div>
          {/if}
          {#if item.kind === 'lut'}
            <div class="row">
              <label class="btn" aria-label="A .cube file, or a picture of the table (squares side by side)"><Icon name="upload" size={18} /> Choose a table <input type="file" accept=".cube,image/png,image/*" class="sr-only" onchange={tableFile} /></label>
              <span class="muted grow">{item.image ? (item.imageName ?? 'A table is chosen') : 'No table yet: the colors stay as they are.'}</span>
            </div>
          {/if}
          {#if item.kind === 'ascii'}
            <label class="lbl" for="chars">Characters</label>
            <Select
              id="chars"
              value={String(item.preset ?? 'custom')}
              options={[...CHARACTER_SETS.map((s) => ({ value: String(s.id), label: s.name })), { value: 'custom', label: 'Your own' }]}
              onchange={(v) => {
                const set = CHARACTER_SETS.find((s) => s.id === v);
                void characters(item.id, set?.id ?? 'custom', set?.chars ?? String(item.chars ?? ''));
              }}
            />
            <input class="field" aria-label="The characters" maxlength="96" spellcheck="false" value={String(item.chars ?? '')} onchange={(e) => void characters(item.id, 'custom', e.currentTarget.value)} />
          {/if}
          {#each kind.colors ?? [] as c (c.key)}
            <div class="row">
              <label class="lbl" for="color-{c.key}">{c.label}</label>
              <ColorField id="color-{c.key}" value={String(item[c.key])} oninput={(color) => change(item.id, { [c.key]: color })} />
            </div>
          {/each}
          {#each kind.params.filter(applies) as p (p.key)}
            <div class="param">
              <span class="lbl">{p.label}</span>
              {#if p.key === 'tintAmount'}<ColorField label="Tint color" value={String(item.tint)} oninput={(c) => change(item.id, { tint: c })} />{/if}
              <Level
                value={value(p) - p.min}
                max={p.max - p.min}
                step={p.step}
                mark={neutral(p) - p.min}
                label={p.label}
                valuetext={shown(p, value(p))}
                oninput={(v) => change(item.id, { [p.key]: v + p.min })}
                onchange={(v) => change(item.id, { [p.key]: v + p.min })}
              />
              <span class="val">{shown(p, value(p))}</span>
            </div>
          {/each}
          {#if item.kind === 'mask'}
            <div class="row"><Switch checked={!!item.invert} label="Invert the mask" onchange={(on) => change(item.id, { invert: on })} /><span>Invert: hide what the mask would keep</span></div>
          {/if}
          {#each kind.toggles ?? [] as t (t.key)}
            <div class="row"><Switch checked={!!item[t.key]} label={t.label} onchange={(on) => change(item.id, { [t.key]: on })} /><span>{t.label}</span></div>
          {/each}
          {#if leavesOut}
            {#if item.sources && ownSources.length}
              <p class="muted">Left out as audio sources: {ownSources.map((s) => s.name).join(', ')}.</p>
            {/if}
            <span class="lbl">Apps to leave out</span>
            {#each pickable as a (a.exe.toLowerCase())}
              {@const on = leavesOut.some((x) => sameApp(x, a.exe))}
              <div class="row"><Switch checked={on} label="Leave out {a.name}" onchange={(next) => leaveOut(a.exe, next)} /><span class="grow">{a.name}</span></div>
            {:else}
              <p class="muted">No other app has sound open now. Apps show here while they do.</p>
            {/each}
          {/if}
          {#if target.kind === 'video' && !kind.whole}
            <hr />
            <div class="row"><Switch checked={!!area} label="Crop effect" onchange={(on) => change(item.id, { area: on ? AREA : null })} /><span>Crop effect</span></div>
            {#if area}
              <Segmented
                label="The area's shape"
                fill
                value={area.shape}
                onchange={(id) => setArea({ shape: id as EffectArea['shape'] })}
                options={[
                  { id: 'rectangle', label: 'Rectangle' },
                  { id: 'ellipse', label: 'Ellipse' },
                ]}
              />
              {#each AREA_PARAMS.filter((p) => p.key !== 'radius' || area.shape === 'rectangle') as p (p.key)}
                {@const v = Number(area[p.key as keyof EffectArea])}
                <div class="param">
                  <span class="lbl">{p.label}</span>
                  <Level value={v - p.min} max={p.max - p.min} step={p.step} mark={Number(AREA[p.key as keyof EffectArea]) - p.min} label="Area: {p.label}" valuetext={shown(p, v)} oninput={(x) => setArea({ [p.key]: x + p.min })} onchange={(x) => setArea({ [p.key]: x + p.min })} />
                  <span class="val">{shown(p, v)}</span>
                </div>
              {/each}
              <div class="row"><Switch checked={area.invert} label="Invert crop" onchange={(on) => setArea({ invert: on })} /><span>Invert crop</span></div>
            {/if}
          {/if}
        </div>
      {:else if item?.kind === 'plugin'}
        <p class="muted hint">The plugin this effect is from ({String(item.part).split('/')[0]}) is not installed, so it does nothing.</p>
      {:else}
        <p class="muted hint">{items.length ? 'Pick an effect on the left to set it.' : 'An effect’s settings show here.'}</p>
      {/if}
    </section>
  </div>

  <div class="buttons">
    {#if sound}
      <Segmented
        label="Channels of {sound.name}"
        value={sound.mono ? 'mono' : 'stereo'}
        onchange={(id) => void studio.changeAudio(sound.id, { mono: id === 'mono' })}
        options={[
          { id: 'mono', label: 'Mono' },
          { id: 'stereo', label: 'Stereo' },
        ]}
      />
    {/if}
    <button class="btn primary done" onclick={onclose}>Done</button>
  </div>
</Popover>

<style>
  .preview {
    aspect-ratio: 16 / 9;
    max-height: 300px;
    flex: none;
    align-self: center;
    width: min(100%, 534px);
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
  .sound {
    display: flex;
    align-items: center;
    gap: var(--step);
    padding: var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
  }
  .sname {
    max-width: 40%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .panels {
    display: grid;
    grid-template-columns: 260px minmax(0, 1fr);
    gap: var(--gap);
    height: 300px;
    flex: none;
  }
  section {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    overflow: hidden;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--gap);
    padding: var(--pad-1) var(--pad-1) var(--btn-gap) var(--pad-2);
    color: var(--c-subtle);
  }
  .list,
  .settings {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
  }
  .list {
    gap: var(--gap-xs);
    padding: 0 var(--pad-1) var(--pad-1) var(--gap-xs);
  }
  .settings {
    gap: var(--gap);
    padding: 0 var(--pad-2) var(--pad-2);
  }
  .settings > p {
    margin: 0;
  }
  .hint {
    margin: var(--gap) var(--pad-2);
  }
  .effect {
    display: flex;
    align-items: center;
    gap: var(--gap-xs);
    flex: none;
    border-radius: var(--r-sm);
  }
  /* What the source comes with, under its effects at the foot of the list. */
  .owns {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: var(--gap-xs);
    padding-top: var(--gap-sm);
    border-top: var(--border-w) solid var(--border);
  }
  .effect:global([data-dragging]) {
    outline: var(--border-w) dashed var(--c-text);
    opacity: var(--dim);
  }
  .grip {
    display: flex;
    padding: var(--btn-gap) 0;
    color: var(--c-muted);
    cursor: grab;
    touch-action: none;
  }
  .grip:hover {
    color: var(--c-text);
  }
  .ename {
    flex: 1;
    min-width: 0;
    min-height: 34px;
    padding: 0 var(--pad-1);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ename:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .ename.picked {
    border-color: var(--c-iris);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .off .ename {
    opacity: var(--dim);
  }
  .icon {
    display: flex;
    align-items: center;
    padding: var(--gap-sm);
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .icon:hover {
    color: var(--c-text);
  }
  .x {
    visibility: hidden;
  }
  .effect:hover .x,
  .x:focus-visible {
    visibility: visible;
  }
  .param {
    display: grid;
    grid-template-columns: 120px auto minmax(0, 1fr) 64px;
    align-items: center;
    gap: var(--step);
  }
  .param :global(.level) {
    grid-column: 3;
  }
  .val {
    grid-column: 4;
    text-align: right;
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* The color swatches' size here (ColorField.svelte). */
  .settings {
    --color-w: 34px;
    --color-h: 26px;
    --color-pad: var(--gap-xs);
  }
  .buttons {
    display: flex;
    align-items: center;
  }
  .done {
    margin-left: auto;
  }
  .problem {
    margin: 0;
    color: var(--c-love);
  }
</style>
