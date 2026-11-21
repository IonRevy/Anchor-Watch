<script lang="ts">
  /**
   * One of the Studio's two panels for widgets (`studioWidgets`): its widgets one under
   * another, each in the app's widget box. A widget is dragged by any spot of it that is
   * not one of its controls: onto another widget to go before or after it, or into the
   * other panel. With the focus on its box, the up and down arrows move it in the panel
   * and the left and right arrows send it to the other one, while that one shows.
   */
  import { tick } from 'svelte';
  import { PANEL_NAME, studioWidgets, webIdOf, type PanelId, type StudioWidgetId } from '../../lib/studioWidgets.svelte';
  import { webWidgets } from '../../lib/webWidgets.svelte';
  import StreamStatsWidget from './widgets/StreamStatsWidget.svelte';
  import WebWidget from './widgets/WebWidget.svelte';

  let { panel }: { panel: PanelId } = $props();

  const mine = $derived(studioWidgets.in(panel));
  const other = $derived<PanelId>(panel === 'left' ? 'middle' : 'left');
  let root: HTMLDivElement | undefined = $state();

  /** A widget's own controls keep the pointer (as over the chat: `WidgetLayer`). */
  const CONTROLS = 'button:not(:disabled), a[href], input, select, textarea, [tabindex="0"], [draggable="true"]';

  function grab(e: PointerEvent, id: StudioWidgetId) {
    if (e.button !== 0) return;
    const control = e.target instanceof Element ? e.target.closest(CONTROLS) : null;
    if (control && control !== e.currentTarget) return;
    studioWidgets.grab(e, id);
  }

  function key(e: KeyboardEvent, id: StudioWidgetId) {
    if (e.target !== e.currentTarget) return;
    const at = mine.indexOf(id);
    if (e.key === 'ArrowUp' && at > 0) studioWidgets.move(id, panel, mine[at - 1], false);
    else if (e.key === 'ArrowDown' && at < mine.length - 1) studioWidgets.move(id, panel, mine[at + 1], true);
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      // Only to a panel that shows: the one under the preview is away while the preview is not.
      const there = document.querySelector(`[data-studio-panel="${other}"]`);
      if (!there || there.closest('[inert]')) return;
      studioWidgets.move(id, other);
    }
    else return;
    e.preventDefault();
    // Moved in the page, it lost the focus: back to its box, wherever that is now.
    void tick().then(() => (document.querySelector(`[data-studio-widget="${id}"]`) as HTMLElement | null)?.focus());
  }
</script>

<div class="widgets" class:target={!!studioWidgets.dragging} role="list" aria-label="Studio widgets, {PANEL_NAME[panel]}" data-studio-panel={panel} bind:this={root}>
  {#each mine as id (id)}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div
      class="slot"
      class:dragging={studioWidgets.dragging === id}
      role="listitem"
      tabindex="0"
      aria-label="{studioWidgets.names[id]}. Up and down move it; left and right send it to the other panel."
      data-studio-widget={id}
      onpointerdown={(e) => grab(e, id)}
      onkeydown={(e) => key(e, id)}
    >
      {#if id === 'stream-stats'}
        <StreamStatsWidget />
      {:else}
        {@const page = webWidgets.list.find((w) => w.id === webIdOf(id))}
        {#if page}<WebWidget widget={page} />{/if}
      {/if}
    </div>
  {/each}
</div>

<style>
  /* The whole panel, so a widget can be dropped anywhere in it, also while it is empty. */
  .widgets {
    flex: 1;
    width: 100%;
    height: 100%;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    padding: var(--pad-1);
    overflow-y: auto;
  }
  .slot {
    flex: none;
    border-radius: var(--r-md);
    cursor: grab;
  }
  .slot:focus-visible {
    outline: 2px solid var(--c-foam);
    outline-offset: 2px;
  }
  /* A greyed-out button is not a control to the drag: the widget's cursor, not its own. */
  .slot :global(button:disabled) {
    cursor: inherit;
  }
  .slot.dragging {
    opacity: 0.75;
    cursor: grabbing;
  }
  /* In a panel the widgets lie on it: no shadow as over the chat. */
  .slot :global(.widget) {
    box-shadow: none;
  }
</style>
