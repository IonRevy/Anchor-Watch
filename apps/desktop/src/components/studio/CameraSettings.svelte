<script lang="ts">
  /**
   * The "Camera" entry of a camera source's effects: the settings the camera itself
   * offers (brightness, exposure, focus, zoom...), each a slider over the camera's own
   * range, with Auto where the camera can set it itself. They are changed in the camera,
   * before any picture leaves it, so this entry is always first and cannot be removed.
   */
  import { onDestroy } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { cameraControls, resetCameraControls, setCameraControl, shownValue, type CameraControl } from '../../lib/cameraControls';
  import Level from '../Level.svelte';
  import Switch from '../Switch.svelte';

  let { id, name }: { id: string; name: string } = $props();

  /** null: not asked yet. */
  let open = $state<boolean | null>(null);
  let controls = $state<CameraControl[]>([]);
  /** The setting being dragged: what the camera says of it meanwhile is not shown. */
  let held: string | null = null;
  let closed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  // Asked again every second: the camera may still be starting, and what it sets itself
  // (exposure, focus, white balance on Auto) moves.
  async function look() {
    if (closed) return;
    try {
      const got = await cameraControls(id);
      if (closed) return;
      open = got.open;
      controls = got.controls.map((c) => (c.key === held ? (controls.find((o) => o.key === c.key) ?? c) : c));
    } catch {
      open = false;
    }
    timer = setTimeout(look, 1000);
  }

  void look();
  onDestroy(() => {
    closed = true;
    clearTimeout(timer);
  });

  /** One change at a time for a setting; of those asked meanwhile only the last is sent. */
  const busy = new Set<string>();
  const next = new Map<string, { value: number; auto: boolean }>();

  async function send(key: string, value: number, auto: boolean) {
    controls = controls.map((c) => (c.key === key ? { ...c, value, auto: c.auto === null ? null : auto } : c));
    if (busy.has(key)) {
      next.set(key, { value, auto });
      return;
    }
    busy.add(key);
    try {
      const now = await setCameraControl(id, key, value, auto);
      if (!next.has(key) && held !== key) controls = controls.map((c) => (c.key === key ? now : c));
    } catch (e) {
      next.delete(key);
      app.fail(typeof e === 'string' ? e : e instanceof Error ? e.message : 'The camera did not take that setting.');
    }
    busy.delete(key);
    const waiting = next.get(key);
    if (waiting) {
      next.delete(key);
      void send(key, waiting.value, waiting.auto);
    }
  }

  async function reset() {
    try {
      const got = await resetCameraControls(id);
      open = got.open;
      controls = got.controls;
    } catch (e) {
      app.fail(typeof e === 'string' ? e : 'The camera could not be put back to its defaults.');
    }
  }
</script>

<header><span>Camera</span><button class="btn" disabled={!open || !controls.length} aria-label="Every setting as the camera came" onclick={reset}>Camera's defaults</button></header>
<div class="settings">
  <p class="muted">{name}'s own settings. They are changed in the camera itself, before any effect, and are the same wherever this camera is shown.</p>
  {#if open === null}
    <p class="muted">Asking the camera…</p>
  {:else if !open}
    <p class="muted">The camera is not open yet (it may be starting, or another app may have it). Its settings show here once it is.</p>
  {:else if !controls.length}
    <p class="muted">This camera has no settings an app can change.</p>
  {:else}
    {#each controls as c (c.key)}
      <div class="param" class:self={c.auto}>
        <span class="lbl">{c.name}</span>
        <Level
          value={c.value - c.min}
          max={c.max - c.min}
          step={c.step}
          mark={c.default - c.min}
          label={c.name}
          valuetext={shownValue(c)}
          oninput={(v) => ((held = c.key), void send(c.key, v + c.min, false))}
          onchange={(v) => ((held = null), void send(c.key, v + c.min, false))}
        />
        <span class="val">{shownValue(c)}</span>
        {#if c.auto !== null}
          <span class="auto"><Switch checked={c.auto} label="{c.name}: set by the camera" onchange={(on) => send(c.key, c.value, on)} /><span>Auto</span></span>
        {/if}
      </div>
    {/each}
  {/if}
</div>

<style>
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--gap);
    padding: var(--pad-1) var(--pad-1) var(--btn-gap) var(--pad-2);
    color: var(--c-subtle);
  }
  .settings {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    padding: 0 var(--pad-2) var(--pad-2);
  }
  .settings > p {
    margin: 0;
  }
  .param {
    display: grid;
    grid-template-columns: 120px minmax(0, 1fr) 64px 84px;
    align-items: center;
    gap: var(--step);
  }
  /* Set by the camera: the slider shows what it chose, and moving it takes over. */
  .self :global(.level) {
    opacity: var(--dim);
  }
  .val {
    text-align: right;
    color: var(--c-subtle);
    font-variant-numeric: tabular-nums;
  }
  .auto {
    grid-column: 4;
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    color: var(--c-subtle);
  }
</style>
