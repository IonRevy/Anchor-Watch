<script lang="ts">
  /**
   * Settings › Studio: the streaming services you sign in to and servers of your own
   * (any number of them switched on: Go Live sends to every one that is) (Connections),
   * the canvas the Studio draws on (Canvas), its audio sources and the tracks each is in
   * (Audio), and which track streaming sends, which tracks a recording keeps and how
   * each is encoded (Output). Changes save as they are made.
   *
   * The Studio's sound is its own: nothing here touches the tracks of a share in a call
   * (Voice and Video › Video).
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { listEncoders, type EncoderOption } from '../../lib/encoders';
  import { SERVICE_NAME, amount, services, type ServiceId } from '../../lib/streamServices.svelte';
  import { studio } from '../../lib/studioState.svelte';
  import { CANVAS_FPS, CANVAS_SIZES, MAX_CUSTOM, MAX_LIVE, SERVER_HINT, TRANSITION_MS, newCustomTarget, pickTransitionCover, saveStudioSettings, serviceKeys, serviceOf, setServiceKey, studioSettings, transitionCover, type CoverFile, type Encode, type StudioConfig, type Target, type Transition } from '../../lib/studioSettings';
  import ColorField from '../ColorField.svelte';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';
  import Fader from '../studio/Fader.svelte';
  import Segmented from '../Segmented.svelte';
  import Select from '../Select.svelte';
  import Switch from '../Switch.svelte';
  import EncodeFields from './EncodeFields.svelte';
  import GpuPreference from '../GpuPreference.svelte';
  import TrackPicker from './TrackPicker.svelte';

  let { section }: { section: 'connections' | 'canvas' | 'audio' | 'output' } = $props();

  let config = $state<StudioConfig | null>(null);
  let keys = $state<Record<string, boolean>>({});
  let key = $state('');
  let encoders = $state<EncoderOption[]>([]);
  let outTab = $state<'stream' | 'record'>('stream');
  let timer: ReturnType<typeof setTimeout> | undefined;

  /** The service whose settings are shown; which ones Go Live sends to is each one's own switch. */
  let picked = $state('');
  const target = $derived<Target | null>(config?.targets.find((t) => t.id === picked) ?? config?.targets[0] ?? null);
  const customs = $derived(config?.targets.filter((t) => t.kind === 'custom').length ?? 0);
  /** A server of your own can hold a key in its address: it is shown only while it is typed in. */
  let typing = $state(false);
  /** The service the shown place is, with how its account is doing; null for a server of your own. */
  const service = $derived<ServiceId | null>(target ? serviceOf(target) : null);
  const account = $derived(service ? services.of(service) : undefined);
  const signIn = $derived(service ? services.signing[service] : undefined);
  let kickRoom = $state('');
  /** What is in each of the six tracks: the names of the sources assigned to it. */
  const inTrack = $derived(Array.from({ length: 6 }, (_, i) => studio.audio.filter((s) => s.tracks[i]).map((s) => s.name).join(', ')));

  onMount(async () => {
    const [c, k, e, room] = await Promise.all([studioSettings(), serviceKeys(), listEncoders().catch(() => []), services.kickRoom(), services.load(), studio.loadAudio()]);
    config = c;
    keys = k;
    encoders = e;
    kickRoom = room ? String(room) : '';
  });

  /** Saves a moment after the last change, so typing in a field saves once. */
  /** The file chosen to cover a scene switch, as it is now; null: none, or not looked at yet. */
  let cover = $state<CoverFile | null>(null);
  let coverProblem = $state('');

  const setTransition = (part: Partial<Transition>) => change((c) => ({ ...c, transition: { ...c.transition, ...part } }));

  async function chooseCover() {
    try {
      const picked = await pickTransitionCover();
      if (!picked) return;
      cover = picked;
      coverProblem = '';
      setTransition({ cover: picked.path });
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    }
  }

  /** Looks at the saved cover file once the settings are there: it may have been moved. */
  async function lookAtCover(path: string) {
    if (!path) return;
    try {
      cover = await transitionCover(path);
      coverProblem = '';
    } catch (e) {
      coverProblem = e instanceof Error ? e.message : String(e);
    }
  }

  $effect(() => {
    const path = config?.transition.kind === 'cover' ? config.transition.cover : '';
    if (path && cover?.path !== path && !coverProblem) void lookAtCover(path);
  });

  function change(update: (c: StudioConfig) => StudioConfig) {
    if (!config) return;
    config = update(config);
    clearTimeout(timer);
    timer = setTimeout(save, 400);
  }

  function save() {
    if (!config) return;
    const saved = $state.snapshot(config) as StudioConfig;
    // The Studio, if it is open, goes by the same settings.
    if (studio.config) studio.config = saved;
    void saveStudioSettings(saved).catch((e) => app.fail(String(e)));
  }

  onDestroy(() => {
    if (timer) {
      clearTimeout(timer);
      save();
    }
  });

  async function saveKey(value: string | null) {
    if (!target) return;
    await setServiceKey(target.id, value);
    keys = await serviceKeys();
    key = '';
    app.say(value ? `Stream key for ${target.name} saved.` : 'Stream key removed.');
  }

  const setTarget = (id: string, part: Partial<Target>) => change((c) => ({ ...c, targets: c.targets.map((t) => (t.id === id ? { ...t, ...part } : t)) }));

  function switchTarget(t: Target, on: boolean) {
    if (on && config && config.targets.filter((x) => x.on).length >= MAX_LIVE) return app.fail(`The Studio sends to ${MAX_LIVE} places at once at most.`);
    setTarget(t.id, { on });
  }

  /** Another server of your own. It is saved at once, so that its key has somewhere to go. */
  function addCustom() {
    if (!config) return;
    const added = newCustomTarget(config.targets);
    change((c) => ({ ...c, targets: [...c.targets, added] }));
    clearTimeout(timer);
    save();
    picked = added.id;
    key = '';
  }

  function removeCustom(t: Target) {
    change((c) => ({ ...c, targets: c.targets.filter((x) => x.id !== t.id) }));
    picked = '';
    key = '';
  }

  /** How sending to a service goes, while the Studio is live. */
  function sending(id: string): string {
    const o = studio.outputs.find((x) => x.id === id);
    if (!o) return '';
    if (o.state === 'sending') return `Live · ${(o.kbps / 1000).toFixed(1)} Mbit/s`;
    if (o.state === 'retrying') return `Trying again (${o.attempt}): ${o.reason}`;
    if (o.state === 'failed') return `Stopped: ${o.reason}`;
    return o.state === 'listening' ? `Waiting for a receiver on port ${o.port}` : 'Connecting…';
  }

  async function signOut(s: ServiceId) {
    await services.signOut(s).catch((e) => app.fail(String(e)));
    app.say(`Signed out of ${SERVICE_NAME[s]}.`);
  }

  /** Kick's chat room number, typed in when Kick will not give it; empty looks it up again. */
  function saveKickRoom(value: string) {
    const digits = value.replace(/\D/g, '').slice(0, 12);
    kickRoom = digits;
    void services.setKickRoom(digits ? Number(digits) : null);
  }

  /** How reading a service's chat and events goes, in a few words. */
  function reading(): string {
    if (!account?.who) return '';
    if (account.state === 'connected') return 'Reading chat and events.';
    if (account.state === 'connecting') return 'Connecting to chat…';
    return account.note;
  }

  const setEncode = (which: 'stream' | 'record', v: Encode) => change((c) => (which === 'stream' ? { ...c, stream: v } : { ...c, record: { ...c.record, encode: v } }));
  const text = (e: Event) => (e.currentTarget as HTMLInputElement).value;
  /** A loudness in dB as a share of the bar: -60 dB and less is none of it. */
  const meter = (db: number | undefined) => (db === undefined ? 0 : Math.max(0, Math.min(1, (db + 60) / 60)));
</script>

{#if config}
  {#if section === 'connections'}
    <h2>Streaming services</h2>
    {#if target}
      <div class="services" role="tablist" aria-label="Streaming services">
        {#each config.targets as t (t.id)}
          <button class="svc" class:picked={t.id === target.id} class:on={t.on} role="tab" aria-selected={t.id === target.id} aria-label="{t.name}{t.on ? ' (on)' : ''}" onclick={() => ((picked = t.id), (key = ''))}>{t.name}</button>
        {/each}
        {#if customs < MAX_CUSTOM}<button class="svc add" aria-label="Add a custom server" onclick={addCustom}><Icon name="circle-plus" size={18} /></button>{/if}
      </div>
      <div class="toggle"><Switch checked={target.on} label="Stream to {target.name}" onchange={(on) => switchTarget(target, on)} /><span>Stream to {target.name}</span>{#if sending(target.id)}<span class="state" class:bad={studio.outputs.find((o) => o.id === target.id)?.state === 'failed'}>{sending(target.id)}</span>{/if}</div>
      {#if service}
        {@const name = SERVICE_NAME[service]}
        <span class="lbl">Account</span>
        {#if signIn}
          <!-- A sign-in is under way in the browser. -->
          {#if signIn.code}
            <p class="acct">Type this code on {name}'s page: <strong class="code">{signIn.code}</strong></p>
          {:else}
            <p class="acct">Finish signing in to {name} in your browser.</p>
          {/if}
          <div class="rowbtns">
            <button class="btn" onclick={() => services.openPage(service).catch((e) => app.fail(String(e)))}>Open the page again</button>
            <button class="btn" onclick={() => services.cancel(service)}>Cancel</button>
          </div>
        {:else if account?.who}
          <div class="rowbtns">
            <p class="acct grow">Signed in as <strong>{account.who.name}</strong></p>
            <button class="btn" onclick={() => signOut(service)}>Sign out</button>
          </div>
          {#if reading()}<p class="acct small" class:bad={account.state === 'failed'}>{reading()}</p>{/if}
          {#if account.sendsLeft !== null}<p class="acct small">Chat messages Anchor Watch can still send today: {account.sendsLeft}</p>{/if}
          {#if service === 'kick'}
            <label class="lbl" for="room">Chat room ID</label>
            <input id="room" class="field" inputmode="numeric" value={kickRoom} placeholder="Only if Kick's chat cannot be read" onchange={(e) => saveKickRoom(text(e))} />
          {/if}
        {:else if account && !account.registered}
          <p class="acct">This build of Anchor Watch cannot sign in to {name} yet.</p>
        {:else}
          <div class="rowbtns">
            <button class="btn primary" onclick={() => services.signIn(service)}>Sign in to {name}</button>
          </div>
          {#if services.problems[service]}<p class="acct small bad">{services.problems[service]}</p>{/if}
        {/if}
      {:else}
        <label class="lbl" for="tname">Name</label>
        <div class="rowbtns">
          <input id="tname" class="field grow" maxlength="24" value={target.name} oninput={(e) => setTarget(target.id, { name: text(e).slice(0, 24) || 'Custom' })} />
          {#if customs > 1}<button class="btn" onclick={() => removeCustom(target)}>Remove this server</button>{/if}
        </div>
        <label class="lbl" for="srv">Server</label>
        <!-- An address can hold a key: it is shown only while it is typed in. -->
        <input
          id="srv"
          class="field"
          type={typing ? 'text' : 'password'}
          autocomplete="off"
          spellcheck="false"
          value={target.url}
          placeholder={SERVER_HINT}
          onfocus={() => (typing = true)}
          onblur={() => (typing = false)}
          oninput={(e) => setTarget(target.id, { url: text(e).trim() })}
        />
        <label class="lbl" for="key">Stream key</label>
        <div class="rowbtns">
          <input id="key" class="field grow" type="password" autocomplete="off" bind:value={key} placeholder={keys[target.id] ? 'Saved (type to replace)' : 'From your server'} />
          <button class="btn primary" disabled={!key.trim()} onclick={() => saveKey(key)}>Save</button>
          {#if keys[target.id]}<button class="btn" onclick={() => saveKey(null)}>Remove</button>{/if}
        </div>
      {/if}
    {/if}
    <h2>Counts for goals</h2>
    <p class="acct small">What plugins' goals show. Subscribers are what each service says you have, with new ones added as they come. The rest is counted since the last reset, each kind of money on its own.</p>
    <ul class="counts">
      <li><span>Subscribers and members</span><strong>{Object.values(services.totals.subscribers).reduce((a, b) => a + b, 0).toLocaleString()}</strong></li>
      <li><span>New since the last reset</span><strong>{services.totals.new_subscribers.toLocaleString()}</strong></li>
      <li><span>Follows since the last reset</span><strong>{services.totals.follows.toLocaleString()}</strong></li>
      {#each Object.entries(services.totals.money) as [unit, micros] (unit)}
        <li><span>{unit === 'BITS' ? 'Bits' : unit === 'KICKS' ? 'Kicks' : `Super Chats in ${unit}`}</span><strong>{amount(unit, micros)}</strong></li>
      {/each}
    </ul>
    <div class="rowbtns"><button class="btn" onclick={() => services.resetTotals().then(() => app.say('The counts start over.'))}>Reset the counts</button></div>
  {:else if section === 'canvas'}
    <label class="lbl" for="res">Resolution</label>
    <Select
      id="res"
      value={`${config.canvas.width}x${config.canvas.height}`}
      options={CANVAS_SIZES.map(([w, h]) => ({ value: `${w}x${h}`, label: `${w} × ${h}${h === 1080 ? ' (1080p)' : h === 720 ? ' (720p)' : h === 1440 ? ' (1440p)' : h === 2160 ? ' (4K)' : ''}` }))}
      onchange={(v) => {
        const [width, height] = v.split('x').map(Number);
        change((c) => ({ ...c, canvas: { ...c.canvas, width, height } }));
      }}
    />
    <label class="lbl" for="scale">Downscale filtering</label>
    <Select
      id="scale"
      value={config.canvas.scale}
      options={[
        { value: 'fastest', label: 'Bilinear (fastest)' },
        { value: 'balanced', label: 'Trilinear (balanced)' },
        { value: 'sharpest', label: 'Anisotropic (sharpest)' },
      ]}
      onchange={(v) => change((c) => ({ ...c, canvas: { ...c.canvas, scale: v as StudioConfig['canvas']['scale'] } }))}
    />
    <span class="lbl">Frame rate</span>
    <Segmented label="Frame rate" options={CANVAS_FPS.map((f) => ({ id: String(f), label: `${f}` }))} value={String(config.canvas.fps)} onchange={(id) => change((c) => ({ ...c, canvas: { ...c.canvas, fps: Number(id) } }))} />
    <div class="toggle"><Switch checked={config.previewScenes} label="Preview scene before transition" onchange={(on) => change((c) => ({ ...c, previewScenes: on }))} /><span>Preview scene before transition</span></div>
    <label class="lbl" for="transition">Scene transition</label>
    <Select
      id="transition"
      value={config.transition.kind}
      options={[
        { value: 'instant', label: 'Instant: the new scene is there at once' },
        { value: 'fade', label: 'Fade: the old scene fades into the new one' },
        { value: 'color', label: 'Color fade: out to a color, then in from it' },
        { value: 'cover', label: 'Cover: an image or a video hides the change' },
      ]}
      onchange={(v) => setTransition({ kind: v as Transition['kind'] })}
    />
    {#if config.transition.kind === 'cover'}
      <div class="cover">
        <button class="btn" onclick={chooseCover}>{config.transition.cover ? 'Choose another file' : 'Choose an image or a video'}</button>
        <span class="file">{config.transition.cover ? config.transition.cover.split(/[\\/]/).pop() : 'No file chosen: scenes switch at once.'}{cover?.kind === 'video' && cover.ms ? ` (${(cover.ms / 1000).toFixed(1)} s)` : ''}</span>
      </div>
      {#if coverProblem}<p class="muted">{coverProblem} Scenes switch at once until another file is chosen.</p>{/if}
      <span class="lbl">The scene changes under it {Math.round(config.transition.cut * 100)}% of the way through</span>
      <div class="cut"><Level value={Math.round(config.transition.cut * 100)} max={100} step={1} mark={50} label="How far into the cover's time the scene changes" oninput={(v) => setTransition({ cut: v / 100 })} /></div>
    {/if}
    {#if config.transition.kind === 'color'}
      <label class="lbl" for="tcolor">Color</label>
      <ColorField id="tcolor" value={config.transition.color} oninput={(color) => setTransition({ color })} />
    {/if}
    {#if config.transition.kind === 'fade' || config.transition.kind === 'color' || (config.transition.kind === 'cover' && cover?.kind !== 'video')}
      <label class="lbl" for="tms">Transition length</label>
      <!-- The unit is part of the box, after the number, and is not text that can be deleted. -->
      <div class="field unit">
        <input id="tms" type="number" min={TRANSITION_MS[0]} max={TRANSITION_MS[1]} step="50" value={config.transition.ms} onchange={(e) => setTransition({ ms: Math.min(TRANSITION_MS[1], Math.max(TRANSITION_MS[0], Math.round(Number(e.currentTarget.value)) || 300)) })} />
        <span>ms</span>
      </div>
    {/if}
    <div class="toggle"><Switch checked={config.snap} label="Canvas snapping" onchange={(on) => change((c) => ({ ...c, snap: on }))} /><span>Canvas snapping</span></div>
  {:else if section === 'audio'}
    <!-- Off: muting in the voice chat leaves the Studio's microphone as it is. -->
    <div class="toggle"><Switch checked={app.linkMute} label="Link voice chat mute to the Studio microphone" onchange={(on) => app.setLinkMute(on)} /><span>Link voice chat mute to the Studio microphone</span></div>
    <div class="toggle"><Switch checked={studio.saved.sceneAudio} label="Use unique per scene audio sources" onchange={(on) => void studio.setSceneAudio(on)} /><span>Use unique per scene audio sources</span></div>
    <div class="sources">
      {#each studio.audio as s (s.id)}
        <div class="source">
          <button class="eye" aria-pressed={!s.hidden} aria-label={s.hidden ? `Show ${s.name} in the Studio's Audio panel` : `Hide ${s.name} from the Studio's Audio panel`} onclick={() => studio.changeAudio(s.id, { hidden: !s.hidden })}><Icon name={s.hidden ? 'eye-off' : 'eye'} size={18} /></button>
          <span class="sname" class:hidden={s.hidden}>{s.name}</span>
          <Fader percent level={s.muted ? 0 : meter(studio.levels[s.id])} value={Math.round(s.gain * 100)} label="{s.name} volume" onchange={(v) => studio.changeAudio(s.id, { gain: v / 100 })} />
          <TrackPicker small chosen={s.tracks} stream={config.streamTrack} label="Tracks {s.name} is in" onchange={(tracks) => studio.changeAudio(s.id, { tracks })} />
        </div>
      {:else}
        <span class="none">The Studio has no audio source yet.</span>
      {/each}
    </div>
    <p class="muted">Assign audio sources to selected tracks</p>
  {:else if section === 'output'}
    <Segmented label="Output" options={[{ id: 'stream', label: 'Streaming' }, { id: 'record', label: 'Recording' }]} value={outTab} onchange={(id) => (outTab = id as 'stream' | 'record')} />
    {#if outTab === 'stream'}
      <h3>Audio</h3>
      <TrackPicker one chosen={config.recordTracks.map((_, i) => i === config!.streamTrack)} stream={config.streamTrack} names={inTrack} label="The track streaming sends" onchange={(c) => change((x) => ({ ...x, streamTrack: Math.max(0, c.indexOf(true)) }))} />
      <p class="muted">Select an audio track for your stream</p>
      <EncodeFields value={config.stream} onchange={(v) => setEncode('stream', v)} {encoders} />
    {:else}
      <h3>Audio</h3>
      <TrackPicker chosen={config.recordTracks} stream={config.streamTrack} names={inTrack} label="The tracks a recording keeps" onchange={(c) => change((x) => ({ ...x, recordTracks: c }))} />
      <p class="muted">Select audio tracks that will be recorded</p>
      <label class="lbl" for="keep">Cached recording length</label>
      <Select id="keep" value={config.record.cacheMinutes} options={[1, 2, 5, 10, 15, 30].map((m) => ({ value: m, label: `${m} minute${m > 1 ? 's' : ''}` }))} onchange={(v) => change((c) => ({ ...c, record: { ...c.record, cacheMinutes: v } }))} />
      <p class="muted">Determines how large the clip buffer should be</p>
      <EncodeFields recording value={config.record.encode} onchange={(v) => setEncode('record', v)} {encoders} />
      <p class="muted">Studio output is encoded once: Recordings use the specified recording settings but will default to follow the active stream output.</p>
    {/if}
    <GpuPreference />
  {/if}
{/if}

<style>
  /* The services side by side. The one whose settings are shown is filled; one Go Live
     sends to has a bar under it. */
  .services {
    display: flex;
    flex-wrap: wrap;
    gap: var(--btn-gap);
  }
  .svc {
    position: relative;
    display: flex;
    align-items: center;
    min-height: var(--ctl-h);
    padding: var(--btn-gap) var(--pad-2) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
    color: var(--c-subtle);
  }
  .svc:hover,
  .svc.picked {
    color: var(--c-text);
  }
  .svc.picked {
    background: var(--c-overlay);
  }
  .svc.on::after {
    content: '';
    position: absolute;
    left: 8px;
    right: 8px;
    bottom: 3px;
    height: 3px;
    border-radius: 2px;
    background: var(--c-foam);
  }
  .svc.add {
    padding: var(--btn-gap) var(--step);
  }
  .counts {
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
    margin: var(--gap) 0;
    padding: 0;
    list-style: none;
  }
  .counts li {
    display: flex;
    justify-content: space-between;
    gap: var(--step);
    color: var(--c-subtle);
  }
  .counts strong {
    color: var(--c-text);
    font-variant-numeric: tabular-nums;
  }
  .acct {
    margin: 0;
    color: var(--c-text);
  }
  .acct.grow {
    flex: 1;
    align-self: center;
  }
  .acct.small {
    margin-top: var(--btn-gap);
    color: var(--c-subtle);
    font-size: var(--fs-sm);
  }
  .acct.bad {
    color: var(--c-love);
  }
  /* The code to type on the service's page: spaced out, easy to read across a room. */
  .code {
    margin-left: var(--btn-gap);
    padding: var(--gap-xs) var(--gap);
    border-radius: var(--r-sm);
    background: var(--c-overlay);
    font-family: var(--font-mono);
    font-size: var(--fs-lg);
    letter-spacing: 0.12em;
    user-select: all;
  }
  .state {
    margin-left: auto;
    color: var(--c-foam);
    font-size: var(--fs-sm);
  }
  .state.bad {
    color: var(--c-love);
  }
  /* A number with its unit after it, in one box. */
  .unit {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    max-width: 160px;
  }
  .unit:focus-within {
    border-color: var(--c-foam);
  }
  .unit input {
    flex: 1;
    min-width: 0;
    padding: 0;
    border: none;
    outline: none;
    background: none;
    color: inherit;
    font: inherit;
  }
  .unit span {
    color: var(--c-subtle);
    user-select: none;
  }
  .none {
    color: var(--c-subtle);
  }
  .cover {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .cover .file {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--c-subtle);
  }
  .cut {
    display: flex;
    max-width: 360px;
  }
  h3 {
    margin: var(--step) 0 0;
    font-size: var(--fs-sm);
    font-weight: var(--fw-bold);
    color: var(--c-text);
  }
  .sources {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  /* Hide, name, volume, the six tracks. */
  .source {
    display: grid;
    grid-template-columns: auto minmax(80px, 1fr) minmax(140px, 1.4fr) auto;
    align-items: center;
    gap: var(--step);
    padding: var(--btn-gap) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-surface);
  }
  .eye {
    display: flex;
    padding: var(--gap-sm);
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .eye:hover {
    color: var(--c-text);
  }
  .sname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sname.hidden {
    color: var(--c-muted);
  }
</style>
