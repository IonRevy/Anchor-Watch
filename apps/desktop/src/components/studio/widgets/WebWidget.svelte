<script lang="ts">
  /**
   * A web page as one of the Studio's widgets (the Web Widgets plugin): the app's widget
   * box with the page's name and site on its top line and a button that loads it again,
   * and under that the room the page is shown in. The page itself is a browser view the
   * back end lays over that room (`webWidgets`): this follows where the room is, picture
   * by picture, and says so whenever it moved.
   *
   * The view is over everything in the window, so it is out of sight whenever the room is
   * not all there to be seen, or something of the app's must be on top: the widget made
   * smaller, its panel put away or scrolled so the room is cut off, a window or a menu
   * open, a widget being dragged.
   */
  import { onDestroy } from 'svelte';
  import { isTauri } from '@tauri-apps/api/core';
  import WidgetFrame from '../../widget/WidgetFrame.svelte';
  import { app } from '../../../lib/app.svelte';
  import { iconSvg } from '../../../lib/icons';
  import { contextMenu } from '../../../lib/menu.svelte';
  import { shares } from '../../../lib/plugin-share.svelte';
  import { smallKey, studioWidgets } from '../../../lib/studioWidgets.svelte';
  import { hideView, hostOf, reloadView, showView, type ViewPlace, type WebWidget } from '../../../lib/webWidgets.svelte';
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
      head: { glyph: 'page', tone: 'subtle', title: '{name}', note: '{site}', tab: 'tools' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        { id: 'main', kind: 'row', justify: 'end' },
        { id: 'again', kind: 'button', in: 'main', look: 'glyph', glyph: 'reload', label: 'Load the page again', tone: 'subtle', action: 'reload' },
        { id: 'tools', kind: 'row', align: 'center' },
      ],
    },
  };
  const scope = $derived<Scope>({ state: { name: widget.name, site: hostOf(widget.address) }, settings: {}, grants: {}, place: 'chat' });

  /** Something of the app's has to be on top of where the page would be. */
  const covered = $derived(!!app.popup || !!contextMenu.current || !!studioWidgets.dragging);

  /** Where the room is, if all of it can be seen; null otherwise. */
  function place(): ViewPlace | null {
    if (!room || covered || room.closest('[inert]')) return null;
    const r = room.getBoundingClientRect();
    if (r.width < 40 || r.height < 40) return null;
    // Cut off by the panel it scrolls in: a view cannot be cut off, so it waits.
    const panel = room.closest('[data-studio-panel]')?.getBoundingClientRect();
    if (panel && (r.top < panel.top - 1 || r.bottom > panel.bottom + 1 || r.left < panel.left - 1 || r.right > panel.right + 1)) return null;
    return { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) };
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
    if (action === 'reload') void reloadView(widget.id).catch((e) => (failed = String(e)));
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
    margin-top: var(--btn-gap);
    border-radius: var(--r-sm);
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
