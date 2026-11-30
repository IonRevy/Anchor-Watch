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
    <select id="aenc" class="field"><option>AAC</option></select>
  </div>
  <div>
    <label class="lbl" for="akbps">Audio bitrate</label>
    <select id="akbps" class="field" value={value.audioKbps} onchange={(e) => set({ audioKbps: num(e) })}>
      {#each AUDIO_KBPS as k (k)}<option value={k}>{k} kbit/s</option>{/each}
    </select>
  </div>
</div>

<h3>Video</h3>
<label class="lbl" for="venc">Video encoder</label>
<select
  id="venc"
  class="field"
  value={choiceKey(value.encoder)}
  onchange={(e) => {
    const key = (e.currentTarget as HTMLSelectElement).value;
    set({ encoder: encoders.find((o) => choiceKey(o.choice) === key)?.choice ?? { kind: 'automatic' } });
  }}
>
  {#each encoders as o (choiceKey(o.choice))}<option value={choiceKey(o.choice)}>{optionLabel(o)}</option>{/each}
</select>
{#if kind}<p class="muted">{isHevc && hevc ? `${hevc.part.name} · HEVC` : `${kind} · H.264`}</p>{/if}
{#if recording}
  <label class="lbl" for="vcodec">Video codec</label>
  <select id="vcodec" class="field" value={value.codec} onchange={(e) => set({ codec: (e.currentTarget as HTMLSelectElement).value as VideoCodec })}>
    <option value="h264">H.264</option>
    <option value="hevc" disabled={!hevc && value.codec !== 'hevc'}>HEVC (H.265){hevc ? '' : ' · needs an encoder plugin'}</option>
  </select>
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
      <select id="kf" class="field" value={value.keyframeS} onchange={(e) => set({ keyframeS: num(e) })}>
        {#each [1, 2, 3, 4, 5, 10] as s (s)}<option value={s}>{s} s</option>{/each}
      </select>
    </div>
    <div>
      <label class="lbl" for="preset">Quality preset</label>
      <select id="preset" class="field" value={value.preset} onchange={(e) => set({ preset: num(e) })}>
        {#each PRESETS as [n, label] (n)}<option value={n}>{label}</option>{/each}
      </select>
    </div>
  </div>
  <div class="pair">
    <div>
      <label class="lbl" for="profile">Profile</label>
      {#if isHevc}
        <select id="profile" class="field" disabled><option>Main</option></select>
      {:else}
        <select id="profile" class="field" value={value.profile} onchange={(e) => set({ profile: (e.currentTarget as HTMLSelectElement).value as Profile })}>
          {#each PROFILES as [id, label] (id)}<option value={id}>{label}</option>{/each}
        </select>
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
    margin: 12px 0 0;
    font-size: var(--fs-md, 15px);
    font-weight: 500;
    color: var(--c-text);
  }
  .pair {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
  }
  .pair > div {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .encoder {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-left: 12px;
    border-left: 2px solid var(--border);
  }
  .quality {
    display: flex;
  }
  .twopass {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 32px;
  }
  .muted {
    margin: 0;
  }
</style>
