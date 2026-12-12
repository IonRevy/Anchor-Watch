<script lang="ts">
  /**
   * Settings › Voice and Video › Video: the audio tracks that go out with shared screens,
   * apps and cameras. Every track is sent and kept, so a clip (yours, or a friend's from
   * your stream) has all the sound; viewers hear only the tracks that play for the
   * picture they watch. Track 1 is the microphone and track 2 Anchor Watch's own sound
   * (the voice chat, and the streams and sound buttons that play here). Both are for
   * clips only and cannot be set otherwise: viewers hear you in the call already, and
   * would hear themselves again. Track 2 is always Anchor Watch. A shared screen adds a
   * Desktop track (which leaves Anchor Watch's sound out) and each shared app its own.
   */
  import { onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { addAudioTrack, autoTracks, hostProfile, listAudioApps, listInputs, liveStatus, MAX_TRACKS, removeAudioTrack, setAutoTracks, setShareCapture, setShareHevc, setTrackPlays, shareCapture, shareHevc, updateAudioTrack, type AudioApp, type CaptureChoice, type HostTrack, type InputDevice, type TrackKind, type TrackPlays } from '../../lib/backend';
  import Icon from '../Icon.svelte';
  import { plugins } from '../../lib/plugins.svelte';
  import CaptureMethod from '../CaptureMethod.svelte';
  import GpuPreference from '../GpuPreference.svelte';
  import Select from '../Select.svelte';
  import Switch from '../Switch.svelte';

  const ANCHOR_WATCH = 'Anchor Watch.exe';
  /** Offered whether it has sound open or not: Anchor Watch itself. */
  const VOICE_APPS: AudioApp[] = [{ exe: ANCHOR_WATCH, name: 'Anchor Watch', playing: false }];
  const isAnchorWatch = (t: HostTrack) => t.kind === 'app' && t.target?.toLowerCase() === ANCHOR_WATCH.toLowerCase();
  /** The microphone and Anchor Watch are heard in the call already: in clips only. */
  const clipsOnly = (t: HostTrack) => t.kind === 'input' || isAnchorWatch(t);
  const PLAYS: [TrackPlays, string][] = [
    ['muted', 'Clips only'],
    ['source', 'With its picture'],
    ['always', 'Always'],
  ];

  let tracks = $state<HostTrack[]>([]);
  let apps = $state<AudioApp[]>([]);
  let inputs = $state<InputDevice[]>([]);
  let live = $state(false);
  let auto = $state<boolean | null>(null);
  let capture = $state<CaptureChoice | null>(null);
  /** Shares go out in HEVC while everyone watching can show it. */
  let hevc = $state(false);
  /** A plugin that encodes HEVC is on and can work here: without one there is nothing to choose. */
  const hevcEncoder = $derived(plugins.forRole('video.hevc-encoder').find(({ part }) => !part.unavailable));
  let busy = $state(false);
  let addApp = $state('');

  const appChoices = $derived([...VOICE_APPS, ...apps.filter((a) => !VOICE_APPS.some((v) => v.exe.toLowerCase() === a.exe.toLowerCase()))]);
  const usual = $derived(tracks[0]?.kind === 'input' && !!tracks[1] && isAnchorWatch(tracks[1]));

  async function load() {
    const [profile, a, i, l, c, o] = await Promise.all([hostProfile(), listAudioApps().catch(() => []), listInputs().catch(() => []), liveStatus().catch(() => null), autoTracks(), shareCapture().catch(() => null)]);
    tracks = profile.tracks;
    apps = a;
    inputs = i;
    live = l?.live ?? false;
    auto = c;
    capture = o;
    hevc = await shareHevc().catch(() => false);
  }

  async function run(job: () => Promise<unknown>) {
    busy = true;
    try {
      await job();
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    }
    await load();
    busy = false;
  }

  function appName(exe: string | null): string {
    return appChoices.find((a) => a.exe.toLowerCase() === exe?.toLowerCase())?.name ?? (exe ?? 'App').replace(/\.exe$/i, '');
  }

  async function add(kind: TrackKind, target: string | null, name: string, plays?: TrackPlays) {
    const t = await addAudioTrack({ kind, target, name });
    if (plays) await setTrackPlays(t.id, plays);
  }

  /** Track 1 the microphone, track 2 Anchor Watch (both for clips only), then the rest as they were. */
  function useUsual() {
    void run(async () => {
      const rest = tracks.filter((t) => t.kind !== 'input' || tracks.filter((x) => x.kind === 'input').indexOf(t) > 0);
      for (const t of tracks) await removeAudioTrack(t.id);
      const mic = tracks.find((t) => t.kind === 'input');
      await add('input', mic?.target ?? null, 'Microphone', 'muted');
      await add('app', ANCHOR_WATCH, 'Anchor Watch', 'muted');
      for (const t of rest.filter((x) => !(x.kind === 'app' && x.target?.toLowerCase() === ANCHOR_WATCH.toLowerCase())).slice(0, MAX_TRACKS - 2)) {
        await add(t.kind, t.target, t.name, t.plays);
      }
    });
  }

  async function setAuto(on: boolean) {
    auto = on;
    await setAutoTracks(on);
  }

  async function setCapture(choice: CaptureChoice) {
    capture = choice;
    await setShareCapture(choice);
  }

  onMount(load);
</script>

{#if auto !== null}
  <div class="toggle"><Switch checked={auto} label="Add a track for each screen or app I share" onchange={setAuto} /><span>Add a track for each screen or app I share</span></div>
{/if}

<div class="tracks">
  {#each tracks as t, i (t.id)}
    <div class="track">
      <span class="num">Track {i + 1}</span>
      <input class="field name" value={t.name} maxlength="40" aria-label="Track {i + 1} name" onchange={(e) => void run(() => updateAudioTrack(t.id, { name: (e.currentTarget as HTMLInputElement).value }))} />
      {#if t.kind === 'input'}
        <Select label="Microphone" value={t.target ?? ''} options={[{ value: '', label: 'Windows default microphone' }, ...inputs.map((d) => ({ value: d.id, label: d.name }))]} onchange={(v) => void run(() => updateAudioTrack(t.id, { target: v || null }))} />
      {:else if i === 1 && isAnchorWatch(t)}
        <span class="kind">Anchor Watch (always track 2)</span>
      {:else if t.kind === 'app'}
        <Select
          label="App"
          value={t.target ?? ''}
          options={[...(t.target && !appChoices.some((a) => a.exe.toLowerCase() === t.target?.toLowerCase()) ? [{ value: t.target, label: appName(t.target) }] : []), ...appChoices.map((a) => ({ value: a.exe, label: a.name }))]}
          onchange={(v) => void run(() => updateAudioTrack(t.id, { target: v, name: appName(v) }))}
        />
      {:else}
        <span class="kind">Everything this PC plays</span>
      {/if}
      {#if clipsOnly(t)}
        <Select class="plays" label="Who hears it" disabled value="Clips only" options={[{ value: 'Clips only', label: 'Clips only' }]} />
      {:else}
        <Select class="plays" label="Who hears it" value={t.plays} options={PLAYS.map(([id, label]) => ({ value: id, label }))} onchange={(v) => void run(async () => setTrackPlays(t.id, v))} />
      {/if}
      <button class="icon" aria-label="Remove track {i + 1}" disabled={live || busy || (usual && i < 2)} onclick={() => void run(() => removeAudioTrack(t.id))}><Icon name="trash" size={18} /></button>
      {#if t.note}<span class="note">{t.note.message}</span>{/if}
    </div>
  {:else}
    <p class="muted">No tracks yet.</p>
  {/each}
</div>

<div class="rowbtns">
  {#if !usual}<button class="btn primary" disabled={live || busy} onclick={useUsual}>Use the usual tracks</button>{/if}
  <button class="btn" disabled={live || busy || tracks.length >= MAX_TRACKS} onclick={() => void run(() => add('input', null, 'Microphone', 'muted'))}>Add microphone</button>
  <button class="btn" disabled={live || busy || tracks.length >= MAX_TRACKS} onclick={() => void run(() => add('desktop', null, 'Desktop', 'source'))}>Add desktop</button>
  <Select class="app" label="App to add" bind:value={addApp} disabled={live || busy || tracks.length >= MAX_TRACKS} options={[{ value: '', label: 'Add an app…' }, ...appChoices.filter((a) => a.exe.toLowerCase() !== ANCHOR_WATCH || !usual).map((a) => ({ value: a.exe, label: a.name }))]} />
  {#if addApp}<button class="btn" disabled={live || busy} onclick={() => void run(async () => { await add('app', addApp, appName(addApp), 'source'); addApp = ''; })}>Add</button>{/if}
</div>

{#if capture}
  <div class="capture">
    <CaptureMethod value={capture} onchange={(c) => void setCapture(c)} />
    <p class="muted">For the screens, apps and games you share in a call, from the next one you share. The Studio's sources each have their own.</p>
  </div>
{/if}
{#if hevcEncoder}
  <div class="capture">
    <div class="toggle"><Switch checked={hevc} label="Share in HEVC when everyone watching can show it" onchange={(on) => ((hevc = on), void setShareHevc(on))} /><span>Share in HEVC when everyone watching can show it</span></div>
    <p class="muted">HEVC looks better at the same bitrate. It is encoded by {hevcEncoder.plugin.name}, and shown only by people who have a plugin that decodes it: they are offered yours. While anyone watching goes without, the share is H.264 for everyone.</p>
  </div>
{/if}
<div class="capture"><GpuPreference /></div>

<style>
  .capture {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin-top: calc(2 * var(--step));
  }
  .capture .muted {
    margin: 0;
  }
  .tracks {
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    margin-top: var(--btn-gap);
  }
  .track {
    display: grid;
    grid-template-columns: 62px minmax(90px, 1fr) minmax(120px, 1.4fr) 170px 32px;
    align-items: center;
    gap: var(--gap);
  }
  .num {
    color: var(--c-subtle);
  }
  .kind {
    color: var(--c-muted);
    padding: 0 var(--gap-sm);
  }
  .note {
    grid-column: 2 / -1;
    color: var(--c-gold);
    font-size: var(--fs-sm);
  }
  .icon {
    display: flex;
    align-items: center;
    justify-content: center;
    padding: var(--gap-sm);
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .icon:hover:not(:disabled) {
    color: var(--c-love);
  }
  .rowbtns {
    flex-wrap: wrap;
  }
  .rowbtns :global(.app) {
    width: auto;
    min-width: 150px;
  }
</style>
