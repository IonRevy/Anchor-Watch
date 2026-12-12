<script lang="ts">
  /**
   * Settings › Voice and Video › Voice: the call's microphone and speakers, its level and a
   * test. With noise suppression on, which suppressor the microphone uses: the built-in one,
   * or a plugin's part whose role is voice.noise-suppressor, with the microphone's own
   * values for it (calls, the mic test and voice memos all use it).
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { MIC_RATE, openMicrophone, retuneSuppressor, suppressorChoice, type Microphone } from '../../lib/microphone';
  import { plugins } from '../../lib/plugins.svelte';
  import { voice } from '../../lib/rtc';
  import Level from '../Level.svelte';
  import PluginSetting from '../PluginSetting.svelte';
  import Select from '../Select.svelte';
  import Switch from '../Switch.svelte';

  let inputs = $state<MediaDeviceInfo[]>([]);
  let outputs = $state<MediaDeviceInfo[]>([]);
  let vs = $state({ ...voice.settings });
  let meter = $state(0);
  let testing = $state.raw<{ mic: Microphone; ctx: AudioContext; an: AnalyserNode } | null>(null);
  let raf = 0;

  // Windows' own "default" and "communications" entries are the first option already.
  const real = (d: MediaDeviceInfo) => d.deviceId && d.deviceId !== 'default' && d.deviceId !== 'communications';

  async function loadDevices() {
    const all = await navigator.mediaDevices.enumerateDevices().catch(() => []);
    inputs = all.filter((d) => d.kind === 'audioinput');
    outputs = all.filter((d) => d.kind === 'audiooutput');
  }

  async function changeVoice(change: Partial<typeof vs>) {
    vs = { ...vs, ...change };
    await voice.updateSettings(change);
    if (testing && ('input' in change || 'noiseSuppression' in change || 'suppressor' in change || 'echoCancellation' in change)) {
      stopTest();
      void startTest();
    }
  }

  /** Counts tests asked for: one that is still starting when another is asked for, or
   *  when the page closes, is let go as soon as its microphone opens. */
  let asked = 0;

  async function startTest() {
    if (testing) return stopTest();
    const mine = ++asked;
    try {
      const ctx = new AudioContext({ sampleRate: MIC_RATE });
      const mic = await openMicrophone(ctx, { device: vs.input, noiseSuppression: vs.noiseSuppression, suppressor: suppressorChoice(vs), echoCancellation: vs.echoCancellation }).catch((e) => {
        void ctx.close();
        throw e;
      });
      if (mine !== asked) {
        mic.close();
        void ctx.close();
        return;
      }
      if (mic.problem) app.fail(mic.problem);
      // The meter shows what a call would send: the microphone after its noise is taken out.
      const an = ctx.createAnalyser();
      an.fftSize = 512;
      mic.out.connect(an);
      testing = { mic, ctx, an };
      // Device names show only once the microphone is allowed.
      await loadDevices();
      const buf = new Uint8Array(an.fftSize);
      const loop = () => {
        if (!testing) return;
        an.getByteTimeDomainData(buf);
        let peak = 0;
        for (const v of buf) peak = Math.max(peak, Math.abs(v - 128));
        meter = Math.min(1, (peak / 128) * vs.inputGain);
        raf = requestAnimationFrame(loop);
      };
      loop();
    } catch (e) {
      app.fail(`The microphone could not start: ${e instanceof Error ? e.message : e}`);
    }
  }

  function stopTest() {
    asked += 1;
    cancelAnimationFrame(raf);
    testing?.mic.close();
    void testing?.ctx.close();
    testing = null;
    meter = 0;
  }

  /** The suppressors there are: the built-in one, and every plugin part with the voice role. */
  const choices = $derived(plugins.forRole('voice.noise-suppressor'));
  const chosen = $derived(choices.find((c) => `${c.plugin.id}/${c.part.id}` === vs.suppressor) ?? null);
  const chosenValues = $derived(chosen ? { ...chosen.part.values, ...(vs.suppressorValues[vs.suppressor ?? ''] ?? {}) } : {});

  /** A plugin's suppressor is chosen: the microphone starts it with what a new one starts with, the first time. */
  function choose(part: string) {
    if (!part) return void changeVoice({ suppressor: null });
    const found = choices.find((c) => `${c.plugin.id}/${c.part.id}` === part);
    const values = vs.suppressorValues[part] ?? { ...(found?.part.values ?? {}) };
    void changeVoice({ suppressor: part, suppressorValues: { ...vs.suppressorValues, [part]: values } });
  }

  /** One of the chosen suppressor's values: kept, and heard at once on every microphone running it. */
  function setValue(key: string, value: number) {
    if (!chosen || !vs.suppressor) return;
    const values = { ...chosenValues, [key]: value };
    void changeVoice({ suppressorValues: { ...vs.suppressorValues, [vs.suppressor]: values } });
    retuneSuppressor(vs.suppressor, chosen.part.settings.map((s) => values[s.key] ?? s.default));
  }

  onMount(() => {
    void loadDevices();
    // The lists follow what is plugged in, and the choice follows a switch made for the user.
    const again = () => {
      void loadDevices();
      vs = { ...vs, input: voice.settings.input, output: voice.settings.output };
    };
    navigator.mediaDevices?.addEventListener('devicechange', again);
    const follow = setInterval(() => (vs.input !== voice.settings.input || vs.output !== voice.settings.output) && again(), 1000);
    return () => {
      navigator.mediaDevices?.removeEventListener('devicechange', again);
      clearInterval(follow);
    };
  });
  onDestroy(stopTest);
</script>

<label class="lbl" for="in">Microphone</label>
<div class="device">
  <Select id="in" value={vs.input ?? ''} options={[{ value: '', label: 'Windows default' }, ...inputs.filter(real).map((d) => ({ value: d.deviceId, label: d.label || 'Microphone' }))]} onchange={(v) => changeVoice({ input: v || null })} />
  <div class="toggle"><Switch checked={vs.autoInput} label="Auto switch input device" onchange={(v: boolean) => changeVoice({ autoInput: v })} /><span>Auto switch input device</span></div>
</div>
<label class="lbl" for="out">Speakers or headphones</label>
<div class="device">
  <Select id="out" value={vs.output ?? ''} options={[{ value: '', label: 'Windows default' }, ...outputs.filter(real).map((d) => ({ value: d.deviceId, label: d.label || 'Speakers' }))]} onchange={(v) => changeVoice({ output: v || null })} />
  <div class="toggle"><Switch checked={vs.autoOutput} label="Auto switch output device" onchange={(v: boolean) => changeVoice({ autoOutput: v })} /><span>Auto switch output device</span></div>
</div>
<span class="lbl">Microphone level</span>
<div class="gain"><Level value={Math.round(vs.inputGain * 100)} label="Microphone level" oninput={(v) => (vs.inputGain = v / 100)} onchange={(v) => changeVoice({ inputGain: v / 100 })} /></div>
{#if testing}
  <button class="loud" aria-label="Microphone loudness. Click to end the test" onclick={stopTest}>
    <span class="zones"></span>
    <span class="cover" style:left="{meter * 100}%"></span>
  </button>
{:else}
  <button class="btn test" onclick={startTest}>Test your mic</button>
{/if}
<div class="switches">
  <div class="toggle"><Switch checked={vs.noiseSuppression} label="Noise suppression" onchange={(v: boolean) => changeVoice({ noiseSuppression: v })} /><span>Noise suppression</span></div>
  <div class="toggle"><Switch checked={vs.echoCancellation} label="Echo cancellation" onchange={(v: boolean) => changeVoice({ echoCancellation: v })} /><span>Echo cancellation</span></div>
</div>
{#if vs.noiseSuppression && (choices.length || vs.suppressor)}
  <label class="lbl" for="sup">Noise suppressor</label>
  <Select id="sup" value={chosen ? (vs.suppressor ?? '') : ''} options={[{ value: '', label: 'Built in (RNNoise)' }, ...choices.map((c) => ({ value: `${c.plugin.id}/${c.part.id}`, label: `${c.part.name} (${c.plugin.name})` }))]} onchange={(v) => choose(v)} />
  {#if vs.suppressor && !chosen}
    <p class="muted">The plugin chosen here is off or not installed, so the built-in noise suppression is used.</p>
  {:else if chosen}
    <div class="plugin">
      {#if chosen.part.about}<p class="muted">{chosen.part.about}</p>{/if}
      {#each chosen.part.settings as s (s.key)}
        <PluginSetting setting={s} value={chosenValues[s.key] ?? s.default} onchange={(v) => setValue(s.key, v)} />
      {/each}
    </div>
  {/if}
{/if}
<hr />

<h3>Shared audio</h3>
<div class="switches">
  <div class="toggle"><Switch checked={vs.duck} label="Turn shared audio down while someone talks" onchange={(v: boolean) => changeVoice({ duck: v })} /><span>Turn shared audio down while someone talks</span></div>
</div>
<span class="lbl" class:off={!vs.duck}>How far down: {Math.round(vs.duckAmount * 100)}%</span>
<div class="gain" class:off={!vs.duck}>
  <Level value={Math.round(vs.duckAmount * 100)} max={100} mark={0} label="How far shared audio is turned down" oninput={(v) => (vs.duckAmount = v / 100)} onchange={(v) => changeVoice({ duckAmount: v / 100 })} />
</div>
<p class="muted">At 100% shared audio momentarily goes silent when someone speaks. This modifies the shared audio you hear.</p>

<div class="switches">
  <div class="toggle"><Switch checked={vs.leveling} label="Auto adjust voice levels" onchange={(v: boolean) => changeVoice({ leveling: v })} /><span>Auto adjust voice levels</span></div>
</div>

<style>
  .gain {
    display: flex;
    max-width: 360px;
  }
  /* A device's dropdown, and to its right the switch that takes a new device at once. */
  .device {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .device :global(.field) {
    flex: 1;
    min-width: 0;
  }
  .device .toggle {
    /* One width for both, so the two dropdowns end on the same line. */
    flex: none;
    width: calc(23 * var(--step));
    display: flex;
    align-items: center;
    gap: var(--gap);
  }
  .plugin {
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    max-width: 520px;
  }
  .plugin p {
    margin: 0;
  }
  .off {
    opacity: var(--dim);
  }
  /* The test button and the loudness bar it turns into are the same size. */
  .test,
  .loud {
    align-self: flex-start;
    width: 360px;
    max-width: 100%;
    height: 36px;
  }
  .loud {
    position: relative;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-hl-med);
    overflow: hidden;
    cursor: pointer;
  }
  /* Quiet to loud: green, then orange from 70%, then red (clipping) from 90%. */
  .zones {
    position: absolute;
    inset: 0;
    background: linear-gradient(to right, var(--c-foam) 0 70%, var(--c-gold) 70% 90%, var(--c-love) 90% 100%);
  }
  /* What is louder than the microphone is now stays dark, with the zones faintly seen. */
  .cover {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    background: color-mix(in srgb, var(--c-base) 82%, transparent);
    transition: left 0.05s linear;
  }
</style>
