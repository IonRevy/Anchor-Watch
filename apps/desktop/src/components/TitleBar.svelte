<script lang="ts">
  /**
   * The window's own top bar, in the app's colors: drag it to move the window, double-click
   * it to maximize. The three bubbles close (love), minimize (gold) and maximize (pine).
   */
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { isTauri } from '@tauri-apps/api/core';

  let { title = 'Anchor Watch' }: { title?: string } = $props();

  const win = isTauri() ? getCurrentWindow() : null;
</script>

<header class="bar" data-tauri-drag-region>
  <span class="title" data-tauri-drag-region>{title}</span>
  <div class="bubbles">
    <button class="bubble min" aria-label="Minimize" onclick={() => win?.minimize()}></button>
    <button class="bubble max" aria-label="Maximize" onclick={() => win?.toggleMaximize()}></button>
    <button class="bubble close" aria-label="Close" onclick={() => win?.close()}></button>
  </div>
</header>

<style>
  .bar {
    height: 32px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 12px 0 12px;
    background: var(--c-surface);
    flex: none;
  }
  .title {
    color: var(--c-muted);
    font-size: var(--fs-sm);
    pointer-events: none;
  }
  .bubbles {
    display: flex;
    gap: 9px;
  }
  .bubble {
    width: 14px;
    height: 14px;
    padding: 0;
    border: none;
    border-radius: 50%;
    opacity: 0.85;
    transition:
      transform 0.1s,
      opacity 0.1s;
  }
  .bubble:hover {
    opacity: 1;
    transform: scale(1.15);
  }
  .close {
    background: var(--c-love);
  }
  .min {
    background: var(--c-gold);
  }
  .max {
    background: var(--c-foam);
  }
</style>
