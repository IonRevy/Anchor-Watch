<script lang="ts">
  /**
   * Which graphics card Windows starts Anchor Watch on, where a PC has more than one:
   * Windows' own graphics preference for the app. It is one choice for the whole app, read
   * by Windows as the app starts, so it is shown in Settings › Voice and Video › Video and
   * in Settings › Studio › Output as the same dropdown, and a change waits for a restart.
   */
  import { app } from '../lib/app.svelte';
  import { gpuPreference, setGpuPreference, type GpuChoice, type GpuPreferenceView } from '../lib/backend';

  let view = $state<GpuPreferenceView | null>(null);
  void gpuPreference()
    .then((v) => (view = v))
    .catch(() => {});

  const label = (name: string, card: string | null) => (card ? `${name} · ${card}` : name);

  async function choose(preference: GpuChoice) {
    try {
      view = await setGpuPreference(preference);
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
    }
  }
</script>

{#if view}
  <div class="gpu">
    <label class="lbl" for="gpu-preference">Graphics card preference</label>
    <select id="gpu-preference" class="field" value={view.preference} onchange={(e) => void choose((e.currentTarget as HTMLSelectElement).value as GpuChoice)}>
      <option value="auto">Let Windows decide</option>
      <option value="saving">{label('Power saving', view.savingCard)}</option>
      <option value="performance">{label('High performance', view.performanceCard)}</option>
    </select>
    <p class="muted">
      {#if view.pending}Takes effect the next time Anchor Watch starts.{/if}
      {view.cards <= 1
        ? 'This PC has one graphics card, so every choice is that card.'
        : 'The card Windows starts Anchor Watch on: it captures and encodes for calls and for the Studio alike.'}
    </p>
  </div>
{/if}

<style>
  .gpu {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .muted {
    margin: 0;
  }
</style>
