<script lang="ts">
  /**
   * How one output is encoded (Settings › Studio › Output): the AAC bitrate, the video
   * encoder, and that encoder's rate control, bitrate, keyframe interval, speed, profile
   * and B-frames. Used for streaming and for recordings. Which audio tracks an output
   * carries is chosen over it (TrackPicker).
   */
  import { choiceKey, optionLabel, type EncoderOption } from '../../lib/encoders';
  import { AUDIO_KBPS, B_FRAMES, type Encode, type Profile, type RateMode, type Speed } from '../../lib/studioSettings';
  import Level from '../Level.svelte';
  import Segmented from '../Segmented.svelte';

  let { value, onchange, encoders }: { value: Encode; onchange: (v: Encode) => void; encoders: EncoderOption[] } = $props();

  const RATES: { id: RateMode; label: string; description: string }[] = [
    { id: 'cbr', label: 'CBR', description: 'The same bitrate all the time: what Twitch, YouTube and Kick ask for.' },
    { id: 'vbr', label: 'VBR', description: 'More bits where the picture needs them, up to a peak.' },
    { id: 'quality', label: 'Constant quality', description: 'A steady look rather than a steady bitrate. Best for recordings.' },
  ];
  const SPEEDS: [Speed, string][] = [
    ['default', 'The encoder’s own choice'],
    ['speed', 'Fastest'],
    ['balanced', 'Balanced'],
    ['quality', 'Best quality'],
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
{#if kind}<p class="muted">{kind} · H.264</p>{/if}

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
      <label class="lbl" for="speed">Speed and quality</label>
      <select id="speed" class="field" value={value.speed} onchange={(e) => set({ speed: (e.currentTarget as HTMLSelectElement).value as Speed })}>
        {#each SPEEDS as [id, label] (id)}<option value={id}>{label}</option>{/each}
      </select>
    </div>
  </div>
  <div class="pair">
    <div>
      <label class="lbl" for="profile">Profile</label>
      <select id="profile" class="field" value={value.profile} onchange={(e) => set({ profile: (e.currentTarget as HTMLSelectElement).value as Profile })}>
        {#each PROFILES as [id, label] (id)}<option value={id}>{label}</option>{/each}
      </select>
    </div>
    <div>
      <label class="lbl" for="bframes">B-frames</label>
      <select id="bframes" class="field" value={value.bFrames} onchange={(e) => set({ bFrames: num(e) })}>
        {#each B_FRAMES as n (n)}<option value={n}>{n}</option>{/each}
      </select>
    </div>
  </div>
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
</style>
