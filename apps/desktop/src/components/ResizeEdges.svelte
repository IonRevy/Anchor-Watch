<script lang="ts">
  /**
   * The window's edges and corners, to drag it larger or smaller by. The window has no
   * frame of its own (the page draws everything), so nothing else there takes the drag:
   * thin strips along the edges, with nothing drawn in them, hand it to Windows. A POP
   * window keeps its picture's shape while it is dragged (`popout.rs`).
   *
   * They are away while the window is maximized or fills the screen.
   */
  import { onMount } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import { getCurrentWindow } from '@tauri-apps/api/window';

  type Edge = 'North' | 'South' | 'East' | 'West' | 'NorthEast' | 'NorthWest' | 'SouthEast' | 'SouthWest';
  const EDGES: [Edge, string][] = [
    ['North', 'n'],
    ['South', 's'],
    ['East', 'e'],
    ['West', 'w'],
    ['NorthEast', 'ne'],
    ['NorthWest', 'nw'],
    ['SouthEast', 'se'],
    ['SouthWest', 'sw'],
  ];

  const win = isTauri() ? getCurrentWindow() : null;
  /** Maximized, or the whole screen: there is nothing to drag. */
  let fixed = $state(false);

  async function look() {
    if (!win) return;
    try {
      fixed = (await win.isMaximized()) || (await win.isFullscreen());
    } catch {
      fixed = false;
    }
  }

  onMount(() => {
    void look();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const later = () => {
      clearTimeout(timer);
      timer = setTimeout(look, 120);
    };
    window.addEventListener('resize', later);
    return () => {
      clearTimeout(timer);
      window.removeEventListener('resize', later);
    };
  });

  function drag(e: PointerEvent, edge: Edge) {
    if (e.button !== 0 || !win) return;
    e.preventDefault();
    void win.startResizeDragging(edge).catch(() => {});
  }
</script>

{#if win && !fixed}
  {#each EDGES as [edge, at] (edge)}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="edge {at}" onpointerdown={(e) => drag(e, edge)}></div>
  {/each}
{/if}

<style>
  .edge {
    position: fixed;
    z-index: 1000;
    touch-action: none;
  }
  .n,
  .s {
    left: 12px;
    right: 12px;
    height: 4px;
    cursor: ns-resize;
  }
  .e,
  .w {
    top: 12px;
    bottom: 12px;
    width: 4px;
    cursor: ew-resize;
  }
  .n {
    top: 0;
  }
  .s {
    bottom: 0;
  }
  .e {
    right: 0;
  }
  .w {
    left: 0;
  }
  .ne,
  .nw,
  .se,
  .sw {
    width: 12px;
    height: 12px;
  }
  .ne {
    top: 0;
    right: 0;
    cursor: nesw-resize;
  }
  .nw {
    top: 0;
    left: 0;
    cursor: nwse-resize;
  }
  .se {
    bottom: 0;
    right: 0;
    cursor: nwse-resize;
  }
  .sw {
    bottom: 0;
    left: 0;
    cursor: nesw-resize;
  }
</style>
