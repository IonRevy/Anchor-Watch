<script lang="ts">
  /**
   * A web page as one of the Studio's widgets (the Web Widgets plugin): the app's widget
   * box with one top line (the page's name, a button that loads it again, the button that
   * makes it smaller) and under that the room the page is shown in, out to the box's edges. The page itself is a browser view the
   * back end lays over that room (`webWidgets`): this follows where the room is, picture
   * by picture, and says so whenever it moved.
   *
   * The view is over everything in the window, so it is out of sight whenever the room is
   * not all there to be seen, or something of the app's must be on top: the widget made
   * smaller, its panel scrolled so the room is cut off, a widget being dragged, or anything
   * else of the page's lying over the room (the preview before it is put away, a window, a
   * menu): that is asked of the page itself, at the room's middle and corners.
   */
  import { onDestroy } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import WidgetFrame from '../../widget/WidgetFrame.svelte';
  import { iconSvg } from '../../../lib/icons';
  import { shares } from '../../../lib/plugin-share.svelte';
  import { smallKey, studioWidgets } from '../../../lib/studioWidgets.svelte';
  import { hideView, reloadView, showView, type ViewPlace, type WebWidget } from '../../../lib/webWidgets.svelte';
  import type { Scope, WidgetBundle } from '../../../lib/widget/layout';

  let { widget }: { widget: WebWidget } = $props();

  const key = $derived(smallKey(`web:${widget.id}`));
  const small = $derived(shares.isSmall(key));
  let room: HTMLDivElement | undefined = $state();
  let failed = $state('');

  const bundle: WidgetBundle = {
    glyphs: { page: iconSvg('square-arrow-out'), reload: iconSvg('circle-loading') },
    pictures: {},
    layout: {
      head: { glyph: 'page', tone: 'subtle', title: '{name}', tools: 'tools', tab: 'tools' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        // Nothing under the top line is the layout's: the page is laid there.
        { id: 'main', kind: 'column' },
        { id: 'tools', kind: 'row', align: 'center' },
        { id: 'again', kind: 'button', in: 'tools', look: 'glyph', glyph: 'reload', label: 'Load the page again', tone: 'subtle', action: 'reload' },
      ],
    },
  };
  const scope = $derived<Scope>({ state: { name: widget.name }, settings: {}, grants: {}, place: 'chat' });

  /** Whether the room is what the page has on top at a spot: nothing of the app's lies over it there. */
  function clear(x: number, y: number): boolean {
    const top = document.elementFromPoint(x, y);
    return !!top && !!room && (top === room || room.contains(top));
  }

  /** Where the room is, if all of it can be seen; null otherwise. */
  function place(): ViewPlace | null {
    if (!room || studioWidgets.dragging || room.closest('[inert]')) return null;
    const r = room.getBoundingClientRect();
    if (r.width < 40 || r.height < 40) return null;
    // The room's foot is the widget box's foot, whose rounded corners cut the room's own off: those two
    // spots are looked at far enough in to be inside the curve (0.3 of its radius clears it).
    const curve = parseFloat(getComputedStyle(room.closest('section') ?? room).borderBottomLeftRadius) || 0;
    const foot = 3 + Math.ceil(curve * 0.3);
    const spots: [number, number][] = [[r.left + r.width / 2, r.top + r.height / 2], [r.left + 3, r.top + 3], [r.right - 3, r.top + 3], [r.left + foot, r.bottom - foot], [r.right - foot, r.bottom - foot]];
    if (!spots.every(([x, y]) => clear(x, y))) return null;
    // Cut off by the panel it scrolls in: a view cannot be cut off, so it waits.
    const panel = room.closest('[data-studio-panel]')?.getBoundingClientRect();
    if (panel && (r.top < panel.top - 1 || r.bottom > panel.bottom + 1 || r.left < panel.left - 1 || r.right > panel.right + 1)) return null;
    return { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height), round: Math.max(0, curve - 1) };
  }

  // Looked at with every picture while the widget is there: panels slide and are dragged
  // wider, and nothing else says where the room has got to.
  let last = '';
  $effect(() => {
    void room;
    const w = { ...widget };
    let frame = requestAnimationFrame(function look() {
      frame = requestAnimationFrame(look);
      const at = place();
      const now = at ? `${w.address} ${at.x} ${at.y} ${at.width} ${at.height}` : '';
      if (now === last) return;
      last = now;
      if (at) showView(w, at).then(() => (failed = ''), (e) => (failed = String(e)));
      else void hideView(w.id).catch(() => {});
    });
    return () => cancelAnimationFrame(frame);
  });

  // Gone from here (moved to the other panel, the Studio closing): out of sight, still running.
  onDestroy(() => void hideView(widget.id).catch(() => {}));

  function act(action: string) {
    if (action !== 'reload') return;
    void reloadView(widget.id).catch((e) => (failed = String(e)));
    // The button's arrow goes once round, clockwise.
    const arrow = document.querySelector(`[data-studio-widget="${CSS.escape(`web:${widget.id}`)}"] button[aria-label="Load the page again"] svg`);
    if (!matchMedia('(prefers-reduced-motion: reduce)').matches) arrow?.animate([{ transform: 'rotate(0deg)' }, { transform: 'rotate(360deg)' }], { duration: 600, easing: 'ease-in-out' });
  }
</script>

<WidgetFrame {bundle} {scope} name={widget.name} {small} onfold={() => shares.fold(key)} onaction={act}>
  {#snippet notes()}
    {#if !small}
      <div class="room" bind:this={room} style:height="{widget.height}px">
        {#if failed}<p class="error" role="alert">{failed}</p>{:else if !isTauri()}<p>{widget.address}</p>{/if}
      </div>
    {/if}
  {/snippet}
</WidgetFrame>

<style>
  /* Where the page is laid: plain, so that while the page is out of sight there is a
     quiet box in its place. */
  .room {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    /* Out to the box's edges at the sides and the bottom. */
    margin: var(--btn-gap) calc(-1 * var(--pad-1)) calc(-1 * var(--pad-1));
    background: var(--c-base);
    overflow: hidden;
  }
  .room p {
    margin: 0;
    padding: var(--pad-1);
    color: var(--c-muted);
    font-size: var(--fs-sm);
    text-align: center;
    overflow-wrap: anywhere;
    user-select: text;
  }
  .room .error {
    color: var(--c-love);
  }
</style>
