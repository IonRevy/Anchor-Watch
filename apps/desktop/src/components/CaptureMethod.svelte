<script lang="ts">
  /**
   * How a screen or a window is captured: by DXGI (Desktop Duplication, which draws
   * nothing on the screen) or by WGC (Windows Graphics Capture, which draws a yellow
   * border round what it captures). With WGC comes a switch to have the border left out,
   * which Windows 11 does when asked and Windows 10 cannot; where it cannot, that is said.
   *
   * Calls have one choice (Settings › Voice and Video › Video). Each of the Studio's
   * screen, window and game sources has its own, asked for as it is added and changed in
   * its Source entry.
   */
  import { captureHidesBorder, type CaptureChoice, type CaptureMethod } from '../lib/backend';
  import Segmented from './Segmented.svelte';
  import Switch from './Switch.svelte';

  let { value, onchange, disabled = false }: { value: CaptureChoice; onchange: (v: CaptureChoice) => void; disabled?: boolean } = $props();

  const METHODS: { id: CaptureMethod; label: string }[] = [
    { id: 'dxgi', label: 'DXGI' },
    { id: 'wgc', label: 'WGC' },
  ];
  /** Whether this Windows leaves the border out when asked; null until it has said. */
  let hides = $state<boolean | null>(null);
  void captureHidesBorder().then((can) => (hides = can));

  const about = $derived(
    value.method === 'dxgi'
      ? 'Copies the screen as it is shown.'
      : `Windows marks what is captured with a yellow border.${!value.outline && hides === false ? ' Windows 10 cannot hide it.' : ''}`,
  );
</script>

<div class="capture">
  <div class="line">
    <span class="name">Capture method</span>
    <Segmented label="Capture method" options={METHODS} value={value.method} {disabled} onchange={(id) => onchange({ ...value, method: id as CaptureMethod })} />
    {#if value.method === 'wgc'}
      <span class="hide">
        <Switch checked={!value.outline} label="Hide the yellow border" {disabled} onchange={(hide) => onchange({ ...value, outline: !hide })} />
        <span>Hide the yellow border</span>
      </span>
    {/if}
  </div>
  <p class="muted">{about}</p>
</div>

<style>
  .capture {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--btn-gap) var(--step);
  }
  .name {
    color: var(--c-subtle);
  }
  .hide {
    display: flex;
    align-items: center;
    gap: var(--gap);
    margin-left: var(--btn-gap);
  }
  .muted {
    margin: 0;
  }
</style>
