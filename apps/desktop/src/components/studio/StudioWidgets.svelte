<script lang="ts">
  /**
   * One of the Studio's two panels for widgets (`studioWidgets`): its widgets in rows,
   * each in the app's widget box; the widgets of a row are side by side and as wide as
   * each other. A widget is dragged by any spot of it that is not one of its controls:
   * onto another widget's top or bottom half to get a row of its own above or below it,
   * onto its left or right end to go beside it, or into the other panel.
   *
   * With the focus on a widget's box: the up and down arrows give it a row of its own
   * above or below; with Ctrl they put it into the row above or below; left and right
   * move it along its row; with Shift they send it to the other panel, while that shows.
   */
  import { tick } from 'svelte';
  import { PANEL_NAME, studioWidgets, webIdOf, type PanelId, type StudioWidgetId } from '../../lib/studioWidgets.svelte';
  import { webWidgets } from '../../lib/webWidgets.svelte';
  import StreamStatsWidget from './widgets/StreamStatsWidget.svelte';
  import WebWidget from './widgets/WebWidget.svelte';

  let { panel }: { panel: PanelId } = $props();

  const rows = $derived(studioWidgets.rows(panel));
  const other = $derived<PanelId>(panel === 'left' ? 'middle' : 'left');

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
    const r = rows.findIndex((row) => row.includes(id));
    const row = rows[r];
    const at = row.indexOf(id);
    const [above, below] = [rows[r - 1], rows[r + 1]];
    if (e.shiftKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      // Only to a panel that shows: the one under the preview is away while the preview is not.
      const there = document.querySelector(`[data-studio-panel="${other}"]`);
      if (!there || there.closest('[inert]')) return;
      studioWidgets.move(id, other);
    } else if (e.key === 'ArrowLeft' && at > 0) studioWidgets.move(id, panel, row[at - 1], 'left');
    else if (e.key === 'ArrowRight' && at < row.length - 1) studioWidgets.move(id, panel, row[at + 1], 'right');
    else if (e.key === 'ArrowUp' && e.ctrlKey && above) studioWidgets.move(id, panel, above[above.length - 1], 'right');
    else if (e.key === 'ArrowDown' && e.ctrlKey && below) studioWidgets.move(id, panel, below[below.length - 1], 'right');
    // A row of its own: above the row before (or its own, when it shares that), below the row after.
    else if (e.key === 'ArrowUp' && (above || row.length > 1)) studioWidgets.move(id, panel, row.length > 1 ? row.find((x) => x !== id)! : above[0], 'above');
    else if (e.key === 'ArrowDown' && (below || row.length > 1)) studioWidgets.move(id, panel, row.length > 1 ? row.find((x) => x !== id)! : below[0], 'below');
    else return;
    e.preventDefault();
    // Moved in the page, it lost the focus: back to its box, wherever that is now.
    void tick().then(() => (document.querySelector(`[data-studio-widget="${id}"]`) as HTMLElement | null)?.focus());
  }
</script>

<div class="widgets" role="list" aria-label="Studio widgets, {PANEL_NAME[panel]}" data-studio-panel={panel}>
  {#each rows as row (row.join(' '))}
    <div class="row" role="presentation">
      {#each row as id (id)}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
        <div
          class="slot"
          class:dragging={studioWidgets.dragging === id}
          role="listitem"
          tabindex="0"
          aria-label="{studioWidgets.names[id]}. The arrow keys move it; with Ctrl, into the row above or below; with Shift, to the other panel."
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
    /* The scroll bar has the gap at the right for its own, there or not: the widgets are
       as far from the panel's edge either way, and the bar is in the middle of the gap. */
    padding: var(--pad-1) 0 var(--pad-1) var(--pad-1);
    overflow-y: auto;
    scrollbar-gutter: stable;
  }
  .widgets::-webkit-scrollbar {
    width: var(--pad-1);
  }
  .widgets::-webkit-scrollbar-thumb {
    border-width: 2px;
  }
  /* Clear of the panel's rounded corners. */
  .widgets::-webkit-scrollbar-track {
    margin: var(--r-md) 0;
  }
  /* A row's widgets share its width evenly and start at its top. */
  .row {
    flex: none;
    display: flex;
    align-items: flex-start;
    gap: var(--btn-gap);
  }
  .slot {
    flex: 1 1 0;
    min-width: 0;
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
