<script lang="ts">
  /**
   * Which graphics card Windows starts Anchor Watch on, where a PC has more than one:
   * Windows' own graphics preference for the app. It is one choice for the whole app, read
   * by Windows as the app starts, so it is shown in Settings › Voice and Video › Video and
   * in Settings › Studio › Output as the same dropdown, and a change waits for a restart.
   */
  import { app } from '../lib/app.svelte';
  import Select from './Select.svelte';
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
      app.fail(e instanceof Error ? e.message : String(e));
    }
  }
</script>

{#if view}
  <div class="gpu">
    <label class="lbl" for="gpu-preference">Graphics card preference</label>
    <Select
      id="gpu-preference"
      value={view.preference}
      options={[
        { value: 'auto', label: 'Let Windows decide' },
        { value: 'saving', label: label('Power saving', view.savingCard) },
        { value: 'performance', label: label('High performance', view.performanceCard) },
      ]}
      onchange={(v) => void choose(v as GpuChoice)}
    />
    {#if view.pending}<p class="muted">Takes effect the next time Anchor Watch starts.</p>{/if}
  </div>
{/if}

<style>
  .gpu {
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
  }
  .muted {
    margin: 0;
  }
</style>
