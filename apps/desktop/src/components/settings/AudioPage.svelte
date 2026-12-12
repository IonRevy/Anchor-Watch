<script lang="ts">
  /**
   * Settings › System › Audio: how loud the app's own alert sounds are. One slider for
   * all of them, and one for each kind (joining and leaving a voice chat share one).
   * 100%, at the indent, is as the app sets them: half as loud as a voice in a call.
   * Letting a slider go plays its sound once at the new volume.
   */
  import { ALERT_MAX, alertVolumes, setAlertVolume, tryAlert, type AlertVolumes } from '../../lib/alerts';
  import Level from '../Level.svelte';

  const ROWS: [keyof AlertVolumes, string][] = [
    ['all', 'Notification volume'],
    ['friend', 'Friend alert'],
    ['mention', 'Mention'],
    ['ringer', 'Ringer'],
    ['voice', 'Voice chat notification'],
  ];
  let v = $state(alertVolumes());

  function set(which: keyof AlertVolumes, percent: number, done: boolean) {
    v[which] = percent / 100;
    setAlertVolume(which, percent / 100);
    if (done) tryAlert(which);
  }
</script>

{#each ROWS as [which, name] (which)}
  <span class="lbl">{name}: {Math.round(v[which] * 100)}%</span>
  <div class="gain"><Level value={Math.round(v[which] * 100)} max={ALERT_MAX * 100} label={name} oninput={(p) => set(which, p, false)} onchange={(p) => set(which, p, true)} /></div>
  {#if which === 'all'}<p class="muted">Turns every notification sound up or down. Each one below is set on top of it.</p>{/if}
{/each}

<style>
  .gain {
    display: flex;
    max-width: 360px;
  }
  p {
    margin: 0;
  }
</style>
