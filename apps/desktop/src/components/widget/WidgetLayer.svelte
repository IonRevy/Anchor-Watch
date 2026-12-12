<script lang="ts">
  // The widgets of the call, floating over the top of the chat or the call's stage: what is
  // under them goes on underneath. The user's own come first, then others' as they came.
  //
  // A widget the user made smaller is a tab (one thin line, `WidgetFrame`) and goes to the
  // top, beside the other tabs: they share one line, each at most about a third of a wide
  // panel, narrower when there are many, and never stack. The whole widgets sit under the
  // tabs, side by side, each as wide as the room allows, and go to a new row when the panel
  // is too narrow for another.
  //
  // Among the tabs, and among the whole widgets, a box is dragged by any spot of it that is
  // not one of its controls (a button, a timeline that seeks, a queue's songs), or moved with
  // the arrow keys while it has the focus. The order lasts while the widgets do; nothing
  // keeps it. How tall all this is goes to the chat (`shares.layerHeight`), so its oldest
  // message can come out from under it.
  import { tick } from 'svelte';
  import GameAppWidget from './GameAppWidget.svelte';
  import GameShareWidget from './GameShareWidget.svelte';
  import TunnelWidget from './TunnelWidget.svelte';
  import WidgetView from './WidgetView.svelte';
  import { app } from '../../lib/app.svelte';
  import { GAME_APP_WIDGET, gameApps } from '../../lib/gameApps.svelte';
  import { pluginNeeds } from '../../lib/pluginNeeds.svelte';
  import PluginNeedWidget from './PluginNeedWidget.svelte';
  import { GAME_WIDGET, gameShare } from '../../lib/gameShare.svelte';
  import { plugins } from '../../lib/plugins.svelte';
  import { shares, type Session } from '../../lib/plugin-share.svelte';
  import { TUNNEL_WIDGET, tunnel } from '../../lib/rtc';

  let box: HTMLDivElement | undefined = $state();
  $effect(() => {
    if (!box) {
      shares.layerHeight = 0;
      return;
    }
    const seen = new ResizeObserver(() => (shares.layerHeight = box ? box.offsetHeight : 0));
    seen.observe(box);
    return () => {
      seen.disconnect();
      shares.layerHeight = 0;
    };
  });

  // No widget is taller than the panel it floats over: what is long in one (a queue)
  // scrolls inside it. The room a whole widget has is the panel's height less the tabs' line.
  let tabsBox: HTMLDivElement | undefined = $state();
  let room = $state<number | null>(null);
  $effect(() => {
    const panel = box?.parentElement;
    if (!box || !panel) return;
    const measure = () => {
      const gap = parseFloat(getComputedStyle(box!).rowGap) || 0;
      room = Math.max(160, panel.clientHeight - 2 * box!.offsetTop - (tabsBox ? tabsBox.offsetHeight + gap : 0));
    };
    const seen = new ResizeObserver(measure);
    seen.observe(panel);
    if (tabsBox) seen.observe(tabsBox);
    measure();
    return () => seen.disconnect();
  });

  // The tunnel's widget: while this PC shares a game server, or has joined someone's.
  let joinedTunnel = $state(tunnel.joinedHost);
  $effect(() => tunnel.subscribe(() => (joinedTunnel = tunnel.joinedHost)));
  const tunnelShown = $derived(!!app.me?.tunnel || !!joinedTunnel);
  const tunnelSmall = $derived(shares.isSmall(TUNNEL_WIDGET));

  // The call's game shares come first: this PC's, then others'. They are the app's own
  // widgets, in the same box as a plugin's, and are made smaller the same way; they are not dragged.
  const gameSmall = $derived(shares.isSmall(GAME_WIDGET));
  const games = $derived([
    ...(gameShare.mine && app.me ? [{ host: app.me.id, share: gameShare.mine }] : []),
    ...Object.entries(gameShare.theirs).map(([host, share]) => ({ host, share })),
  ]);

  // Plugins' games in the call: this PC's own first, then the one it is in, then the rest.
  const appSmall = $derived(shares.isSmall(GAME_APP_WIDGET));
  const needs = $derived(pluginNeeds.all);
  const needsSmall = $derived(needs.filter((n) => pluginNeeds.isSmall(n)));
  const needsWide = $derived(needs.filter((n) => !pluginNeeds.isSmall(n)));
  // A game whose plugin is not here is told by that plugin's notice, not by a box of its own.
  const apps = $derived(
    Object.values(gameApps.games).filter((g) => !needs.some((n) => n.plugin === g.part.split('/')[0])).sort((a, b) => Number(b.host === app.me?.id) - Number(a.host === app.me?.id) || Number(b.host === gameApps.inside) - Number(a.host === gameApps.inside)),
  );

  const shown = $derived(shares.chat);
  const keys = $derived(shown.map((s) => shares.slotOf(s)));
  const tabs = $derived(shown.filter((s) => shares.isSmall(s.widget ?? '')));
  const wide = $derived(shown.filter((s) => !shares.isSmall(s.widget ?? '')));
  const tabKeys = $derived(tabs.map((s) => shares.slotOf(s)));
  const wideKeys = $derived(wide.map((s) => shares.slotOf(s)));

  /** The boxes a box moves among: the other tabs, or the other whole widgets. */
  const groupOf = (k: string) => (tabKeys.includes(k) ? tabKeys : wideKeys);

  /** What a widget is called: its part's name, and whose share it is when not ours. */
  function nameOf(s: Session): string {
    const part = s.widget ? plugins.part(s.widget)?.part.name : null;
    const whose = s.host ? '' : ` · ${shares.nameOf(s.sharer ?? '')}`;
    return `${part ?? 'Widget'}${whose}`;
  }

  /** A widget's own controls keep the pointer: whatever can be pressed, focused or dragged
   *  in it (the box itself takes the focus too, so it is told apart below). */
  const CONTROLS = 'button:not(:disabled), a[href], input, select, textarea, [tabindex="0"], [draggable="true"]';

  /** Where the pointer went down on a widget, until it has moved far enough to drag it. */
  let held: { key: string; x: number; y: number } | null = null;
  /** The widget being dragged, by its box. */
  let dragging = $state<string | null>(null);
  const slots: Record<string, HTMLElement> = {};

  function grab(e: PointerEvent, key: string) {
    if (groupOf(key).length < 2 || e.button !== 0) return;
    const control = e.target instanceof Element ? e.target.closest(CONTROLS) : null;
    if (control && control !== e.currentTarget) return;
    held = { key, x: e.clientX, y: e.clientY };
    try {
      (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    } catch {
      // A pointer the page cannot hold (it already went up): followed all the same.
    }
  }

  /** While dragging: the box goes before or after the one under the pointer, in its group. */
  function drag(e: PointerEvent) {
    if (!held) return;
    // A few pixels first, so a click on a widget moves nothing.
    if (!dragging) {
      if (Math.hypot(e.clientX - held.x, e.clientY - held.y) < 4) return;
      dragging = held.key;
    }
    for (const key of groupOf(dragging)) {
      const r = slots[key]?.getBoundingClientRect();
      if (!r || key === dragging) continue;
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) continue;
      shares.move(dragging, key, e.clientX >= r.left + r.width / 2, keys);
      return;
    }
  }

  function drop() {
    held = null;
    dragging = null;
  }

  /** The arrow keys on a box (not on one of its controls) move it in its group. */
  function key(e: KeyboardEvent, k: string) {
    if (e.target !== e.currentTarget) return;
    const by = e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : 0;
    const group = groupOf(k);
    const next = group[group.indexOf(k) + by];
    if (!by || !next) return;
    e.preventDefault();
    if (!shares.move(k, next, by > 0, keys)) return;
    // Moving it in the page takes the focus away: it goes back to the box, for the next key.
    void tick().then(() => slots[k]?.focus());
  }
</script>

{#snippet slot(s: Session, movable: boolean)}
  {@const k = shares.slotOf(s)}
  {@const name = nameOf(s)}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="slot"
    class:movable
    class:dragging={dragging === k}
    role="listitem"
    aria-label={movable ? `${name}. The arrow keys move it.` : undefined}
    tabindex={movable ? 0 : undefined}
    bind:this={slots[k]}
    onpointerdown={(e) => grab(e, k)}
    onpointermove={drag}
    onpointerup={drop}
    onpointercancel={drop}
    onkeydown={(e) => key(e, k)}
  >
    <WidgetView session={s} {name} />
  </div>
{/snippet}

{#snippet game(g: (typeof games)[number])}
  <div class="slot" role="listitem"><GameShareWidget host={g.host} share={g.share} /></div>
{/snippet}

{#snippet appBox(g: (typeof apps)[number])}
  <div class="slot" role="listitem"><GameAppWidget game={g} /></div>
{/snippet}

{#snippet needBox(n: (typeof needs)[number])}
  <div class="slot" role="listitem"><PluginNeedWidget need={n} /></div>
{/snippet}

{#snippet tunnelBox()}
  <div class="slot" role="listitem"><TunnelWidget /></div>
{/snippet}

{#if shown.length || needs.length || games.length || apps.length || tunnelShown}
  <div class="layer" bind:this={box} style:--widget-room={room ? `${room}px` : undefined}>
    {#if tabs.length || needsSmall.length || (gameSmall && games.length) || (appSmall && apps.length) || (tunnelSmall && tunnelShown)}
      <div class="tabs" role="list" aria-label="Smaller widgets" bind:this={tabsBox}>
        {#each needsSmall as n (n.key)}{@render needBox(n)}{/each}
        {#if gameSmall}{#each games as g (g.host)}{@render game(g)}{/each}{/if}
        {#if appSmall}{#each apps as g (g.host)}{@render appBox(g)}{/each}{/if}
        {#if tunnelSmall && tunnelShown}{@render tunnelBox()}{/if}
        {#each tabs as s (shares.slotOf(s))}{@render slot(s, tabs.length > 1)}{/each}
      </div>
    {/if}
    {#if wide.length || needsWide.length || (!gameSmall && games.length) || (!appSmall && apps.length) || (!tunnelSmall && tunnelShown)}
      <div class="row" role="list" aria-label="Widgets">
        {#each needsWide as n (n.key)}{@render needBox(n)}{/each}
        {#if !gameSmall}{#each games as g (g.host)}{@render game(g)}{/each}{/if}
        {#if !appSmall}{#each apps as g (g.host)}{@render appBox(g)}{/each}{/if}
        {#if !tunnelSmall && tunnelShown}{@render tunnelBox()}{/if}
        {#each wide as s (shares.slotOf(s))}{@render slot(s, wide.length > 1)}{/each}
      </div>
    {/if}
  </div>
{/if}

<style>
  .layer {
    position: absolute;
    top: var(--pad-1);
    left: var(--pad-1);
    right: var(--pad-1);
    z-index: 2;
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    pointer-events: none;
  }
  /* The tabs: one line, sharing it evenly, never wider than a third of a wide panel. */
  .tabs {
    display: flex;
    gap: var(--btn-gap);
  }
  .tabs .slot {
    flex: 1 1 0;
    max-width: 260px;
    min-width: 0;
  }
  /* The whole widgets: side by side while each can be this wide; narrower, a new row. */
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: var(--btn-gap);
  }
  .row .slot {
    flex: 1 1 260px;
    min-width: min(100%, 220px);
    max-width: 100%;
  }
  .slot {
    border-radius: var(--r-md);
    pointer-events: auto;
  }
  .slot.movable {
    cursor: grab;
  }
  /* A greyed-out button is not a control to the drag: the widget's cursor, not its own. */
  .slot.movable :global(button:disabled) {
    cursor: inherit;
  }
  .slot.dragging {
    opacity: 0.75;
    cursor: grabbing;
  }
</style>
