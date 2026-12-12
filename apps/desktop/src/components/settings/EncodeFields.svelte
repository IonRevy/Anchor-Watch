<script lang="ts">
  /**
   * How one output is encoded (Settings › Studio › Output): the AAC bitrate, the video
   * encoder, and that encoder's rate control, bitrate, keyframe interval, quality preset
   * (P1 to P7), profile and two-pass mode. Used for streaming and for recordings. A
   * recording can also be made in HEVC, while a plugin that encodes it is on. Which audio tracks an output
   * carries is chosen over it (TrackPicker).
   */
  import { choiceKey, optionLabel, type EncoderOption } from '../../lib/encoders';
  import { plugins } from '../../lib/plugins.svelte';
  import { AUDIO_KBPS, PRESETS, type Encode, type Profile, type RateMode, type VideoCodec } from '../../lib/studioSettings';
  import Level from '../Level.svelte';
  import Segmented from '../Segmented.svelte';
  import Select from '../Select.svelte';
  import Switch from '../Switch.svelte';

  /** `recording`: these are a recording's settings, which can ask for HEVC. */
  let { value, onchange, encoders, recording = false }: { value: Encode; onchange: (v: Encode) => void; encoders: EncoderOption[]; recording?: boolean } = $props();

  /** The plugin part that encodes HEVC, if one is on and can work on this PC. */
  const hevc = $derived(plugins.forRole('video.hevc-encoder').find(({ part }) => !part.unavailable));
  const isHevc = $derived(recording && value.codec === 'hevc');

  const RATES: { id: RateMode; label: string; description: string }[] = [
    { id: 'cbr', label: 'CBR', description: 'The same bitrate all the time: what Twitch, YouTube and Kick ask for.' },
    { id: 'vbr', label: 'VBR', description: 'More bits where the picture needs them, up to a peak.' },
    { id: 'quality', label: 'Constant quality', description: 'A steady look rather than a steady bitrate. Best for recordings.' },
  ];

  const PROFILES: [Profile, string][] = [
    ['high', 'High'],
    ['main', 'Main'],
    ['baseline', 'Baseline'],
  ];

  const set = (change: Partial<Encode>) => onchange({ ...value, ...change });
  const num = (e: Event) => Number((e.currentTarget as HTMLInputElement).value);
  const chosen = $derived(encoders.find((o) => choiceKey(o.choice) === choiceKey(value.encoder)));
  const kind = $derived(chosen ? (chosen.hardware ? `${chosen.vendor === 'nvidia' ? 'NVIDIA NVENC' : chosen.vendor === 'amd' ? 'AMD AMF' : chosen.vendor === 'intel' ? 'Intel Quick Sync' : 'Hardware'} encoder` : 'Software encoder, on the processor') : null);
</script>

<div class="pair">
  <div>
    <label class="lbl" for="aenc">Audio encoder</label>
    <Select id="aenc" value="AAC" options={[{ value: 'AAC', label: 'AAC' }]} />
  </div>
  <div>
    <label class="lbl" for="akbps">Audio bitrate</label>
    <Select id="akbps" value={value.audioKbps} options={AUDIO_KBPS.map((k) => ({ value: k, label: `${k} kbit/s` }))} onchange={(v) => set({ audioKbps: v })} />
  </div>
</div>

<h3>Video</h3>
<label class="lbl" for="venc">Video encoder</label>
<Select
  id="venc"
  value={choiceKey(value.encoder)}
  options={encoders.map((o) => ({ value: choiceKey(o.choice), label: optionLabel(o) }))}
  onchange={(key) => set({ encoder: encoders.find((o) => choiceKey(o.choice) === key)?.choice ?? { kind: 'automatic' } })}
/>
{#if kind}<p class="muted">{isHevc && hevc ? `${hevc.part.name} · HEVC` : `${kind} · H.264`}</p>{/if}
{#if recording}
  <label class="lbl" for="vcodec">Video codec</label>
  <Select
    id="vcodec"
    value={value.codec}
    options={[
      { value: 'h264', label: 'H.264' },
      { value: 'hevc', label: `HEVC (H.265)${hevc ? '' : ' · needs an encoder plugin'}`, disabled: !hevc && value.codec !== 'hevc' },
    ]}
    onchange={(v) => set({ codec: v as VideoCodec })}
  />
  {#if value.codec === 'hevc'}
    <p class="muted">
      {hevc
        ? 'Smaller files for the same look. While you are live, a recording is the stream’s own H.264 instead, and Go Live waits until an HEVC recording is stopped. The clip editor cannot show HEVC pictures; clips are still cut and saved.'
        : 'No plugin that encodes HEVC is on (Settings › System › Plugins), so recordings are made in H.264.'}
    </p>
  {/if}
{/if}

<div class="encoder">
  <span class="lbl">Rate control</span>
  <Segmented label="Rate control" options={RATES} value={value.rateControl} onchange={(id) => set({ rateControl: id as RateMode })} />
  <div class="pair">
    {#if value.rateControl !== 'quality'}
      <div>
        <label class="lbl" for="kbps">Bitrate (kbit/s)</label>
        <input id="kbps" class="field" type="number" min="500" max="100000" step="100" value={value.bitrateKbps} onchange={(e) => set({ bitrateKbps: num(e) })} />
      </div>
    {/if}
    {#if value.rateControl === 'vbr'}
      <div>
        <label class="lbl" for="peak">Peak bitrate (kbit/s)</label>
        <input id="peak" class="field" type="number" min="500" max="150000" step="100" value={value.peakKbps} onchange={(e) => set({ peakKbps: num(e) })} />
      </div>
    {/if}
    {#if value.rateControl === 'quality'}
      <div>
        <span class="lbl">Quality: {value.quality}</span>
        <div class="quality"><Level value={value.quality} max={100} step={1} mark={0} label="Quality" onchange={(v) => set({ quality: Math.max(1, v) })} /></div>
      </div>
    {/if}
  </div>
  <div class="pair">
    <div>
      <label class="lbl" for="kf">Keyframe interval</label>
      <Select id="kf" value={value.keyframeS} options={[1, 2, 3, 4, 5, 10].map((s) => ({ value: s, label: `${s} s` }))} onchange={(v) => set({ keyframeS: v })} />
    </div>
    <div>
      <label class="lbl" for="preset">Quality preset</label>
      <Select id="preset" value={value.preset} options={PRESETS.map(([n, label]) => ({ value: n, label }))} onchange={(v) => set({ preset: v })} />
    </div>
  </div>
  <div class="pair">
    <div>
      <label class="lbl" for="profile">Profile</label>
      {#if isHevc}
        <Select id="profile" disabled value="Main" options={[{ value: 'Main', label: 'Main' }]} />
      {:else}
        <Select id="profile" value={value.profile} options={PROFILES.map(([id, label]) => ({ value: id, label }))} onchange={(v) => set({ profile: v })} />
      {/if}
    </div>
    <div>
      <span class="lbl">Two-pass mode</span>
      <div class="twopass"><Switch checked={value.twoPass} label="Two-pass mode" onchange={(on) => set({ twoPass: on })} /><span>{value.twoPass ? 'On' : 'Off'}</span></div>
    </div>
  </div>
  <p class="muted">A higher preset looks better at the same bitrate and takes more of the graphics card. Two-pass mode looks each picture over once before encoding it; it is made by the NVENC plugin's encoder, and Windows' own encoders have no such pass.</p>
</div>

<style>
  h3 {
    margin: var(--step) 0 0;
    font-size: var(--fs-sm);
    font-weight: var(--fw-bold);
    color: var(--c-text);
  }
  .pair {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: var(--step);
  }
  .pair > div {
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
  }
  .encoder {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    padding-left: var(--step);
    border-left: var(--border-w-2) solid var(--border);
  }
  .quality {
    display: flex;
  }
  .twopass {
    display: flex;
    align-items: center;
    gap: var(--gap);
    min-height: 32px;
  }
  .muted {
    margin: 0;
  }
</style>
