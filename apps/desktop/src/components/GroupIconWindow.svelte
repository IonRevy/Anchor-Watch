<script lang="ts">
  /**
   * A group's icon, changed: the icon on top (as it is now), a row of ready-made pairs of
   * colors, and a box to drop a picture on or click to choose one. Whatever is chosen is
   * the group's icon at once, for every member.
   */
  import { onDestroy, onMount } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { app } from '../lib/app.svelte';
  import { GROUP_ICON, toWebp } from '../lib/picture';
  import { droppedPicture, setGroupIcon, toBase64 } from '../lib/social';
  import GroupIcon from './GroupIcon.svelte';
  import Icon from './Icon.svelte';
  import Popover from './Popover.svelte';

  let { group }: { group: string } = $props();

  const g = $derived(app.social?.groups.find((x) => x.id === group) ?? null);
  // Back to the group's window, which this one was opened from.
  const close = () => (app.popup = { kind: 'groupOptions' });

  /** Pairs of the theme's own colors: one runs into the other, corner to corner. */
  const COLORS: [string, string][] = [
    ['#eb6f92', '#c4a7e7'],
    ['#f6c177', '#eb6f92'],
    ['#ebbcba', '#f6c177'],
    ['#9ccfd8', '#31748f'],
    ['#c4a7e7', '#31748f'],
    ['#9ccfd8', '#c4a7e7'],
    ['#31748f', '#191724'],
    ['#eb6f92', '#26233a'],
  ];

  let busy = $state(false);
  let over = $state(false);

  async function change(set: () => Promise<void>) {
    if (busy) return;
    busy = true;
    try {
      await set();
      await app.refresh();
    } catch (err) {
      app.fail(err instanceof Error ? err.message : String(err));
    } finally {
      busy = false;
    }
  }

  const colors = (from: string, to: string) => change(() => setGroupIcon(group, { kind: 'gradient', from, to }));

  /** Cut square, made no larger than 64x64 and saved as WebP, then the group's. */
  const picture = (file: Blob) =>
    change(async () => {
      const webp = await toWebp(file, GROUP_ICON);
      await setGroupIcon(group, { kind: 'picture', base64: toBase64(await webp.arrayBuffer()) });
    });

  function chosen(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (file) void picture(file);
  }

  const isPicture = (path: string) => /\.(png|jpe?g|webp|gif|bmp|avif)$/i.test(path);

  // In the app a dropped file comes as its path, which a command reads.
  let off: (() => void) | undefined;
  onMount(async () => {
    if (!isTauri()) return;
    off = await getCurrentWebview().onDragDropEvent((e) => {
      const p = e.payload;
      if (p.type === 'enter') over = p.paths.some(isPicture);
      else if (p.type === 'leave') over = false;
      else if (p.type === 'drop') {
        over = false;
        const path = p.paths.find(isPicture);
        if (!path) return void (p.paths.length && app.fail('That is not a picture.'));
        void change(async () => {
          const webp = await toWebp(new Blob([await droppedPicture(path)]), GROUP_ICON);
          await setGroupIcon(group, { kind: 'picture', base64: toBase64(await webp.arrayBuffer()) });
        });
      }
    });
  });
  onDestroy(() => off?.());
</script>

{#if g}
  <Popover onclose={close} width={440}>
    <span class="icon"><GroupIcon group={g} /></span>
    <div class="colors" role="group" aria-label="Colors">
      {#each COLORS as [from, to] (from + to)}
        {@const now = g.icon?.kind === 'gradient' && g.icon.from === from && g.icon.to === to}
        <button class="color" class:now aria-label="Colors {from} and {to}" aria-pressed={now} disabled={busy} style:background="linear-gradient(135deg, {from}, {to})" onclick={() => colors(from, to)}></button>
      {/each}
    </div>
    <label class="box" class:over>
      <span class="up"><Icon name="upload" size={72} /></span>
      <span class="big">Choose an image</span>
      <span class="muted">Drag and drop or click to open explorer.</span>
      <input type="file" accept="image/*" class="sr-only" disabled={busy} onchange={chosen} />
    </label>
  </Popover>
{/if}

<style>
  .icon {
    align-self: center;
    width: 96px;
    height: 96px;
    border: var(--border-w) solid var(--c-hl-high);
    border-radius: var(--r-md);
    background: var(--c-base);
    color: var(--c-subtle);
    font-size: 30px;
    overflow: hidden;
  }
  .colors {
    display: flex;
    justify-content: center;
    gap: var(--gap);
    margin: var(--btn-gap) 0;
  }
  .color {
    width: var(--ctl-h);
    height: var(--ctl-h);
    padding: 0;
    border: var(--border-w) solid var(--c-hl-high);
    border-radius: var(--r-sm);
    cursor: pointer;
  }
  .color:hover,
  .color.now {
    outline: var(--border-w-2) solid var(--c-iris);
    outline-offset: 2px;
  }
  .box {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--btn-gap);
    height: 240px;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    cursor: pointer;
  }
  .box:hover,
  .box.over {
    border-color: var(--c-iris);
  }
  .up {
    color: var(--c-subtle);
    margin-bottom: var(--step);
  }
  .big {
    font-size: var(--fs-lg);
  }
</style>
