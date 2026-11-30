<script lang="ts">
  // The game share's widget, over the chat or the call's stage: how input stands, and the
  // people who play, in the host's order (`GamePlayers`: the controller each is, a handle
  // the host drags a row by, how far away they are, their inputs). The host switches each
  // input on and off, orders the players, and ends the share here; everyone else sees the
  // same and can press nothing. It is the app's widget (`WidgetFrame`): the same box, top
  // line and tab as a plugin's.
  import WidgetFrame from './WidgetFrame.svelte';
  import GamePlayers from '../voice/GamePlayers.svelte';
  import { app } from '../../lib/app.svelte';
  import { GAME_WIDGET, gameShare, type GameShareState } from '../../lib/gameShare.svelte';
  import { gameView, watchPings } from '../../lib/gameView.svelte';
  import { iconSvg } from '../../lib/icons';
  import { shares } from '../../lib/plugin-share.svelte';
  import type { Scope, WidgetBundle } from '../../lib/widget/layout';

  let { host, share }: { host: string; share: GameShareState } = $props();

  const bundle: WidgetBundle = {
    glyphs: { game: iconSvg('gamepad') },
    pictures: {},
    layout: {
      head: { glyph: 'game', tone: 'iris', title: '{title}', tab: 'count' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        { id: 'main', kind: 'column', gap: 1, align: 'stretch' },
        { id: 'status', kind: 'text', in: 'main', text: '{status}', size: 'small', tone: 'subtle', lines: 2 },
        // In the tab: how many are playing.
        { id: 'count', kind: 'row', align: 'center' },
        { id: 'count-text', kind: 'text', in: 'count', text: '{count}', size: 'small', tone: 'subtle' },
      ],
    },
  };

  const mine = $derived(host === app.me?.id);
  const small = $derived(shares.isSmall(GAME_WIDGET));

  let pings = $state<Record<string, number | null>>({});
  $effect(() => watchPings(() => (mine ? gameShare.players(host, share) : [host]), (got) => (pings = got)));

  const view = $derived(gameView(host, share, pings));
  const scope = $derived<Scope>({
    state: { title: view.title, status: view.status, count: `${view.players.filter((p) => p.on.length).length} of ${view.players.length} playing` },
    settings: {},
    grants: {},
    place: 'chat',
  });
</script>

<WidgetFrame {bundle} {scope} name="Game share" {small} onfold={() => shares.fold(GAME_WIDGET)} onaction={() => {}}>
  {#snippet notes()}
    {#if !small}
      <div class="body">
        <GamePlayers players={view.players} controller={view.controller} single={view.single} host={mine} onset={(peer, device, on) => void gameShare.set(peer, device, on)} onmove={(peer, onto) => gameShare.move(peer, onto)} />
        {#if mine}
          <div class="end"><button class="btn stop" onclick={() => void gameShare.stop()}>{share.kind === 'desktop' ? 'Stop remote desktop' : 'Stop game share'}</button></div>
        {/if}
      </div>
    {/if}
  {/snippet}
</WidgetFrame>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin-top: var(--btn-gap);
    min-height: 0;
    overflow-y: auto;
  }
  .end {
    display: flex;
    justify-content: flex-end;
  }
  .stop {
    min-height: calc(3 * var(--step));
    border-color: var(--c-love);
    color: var(--c-love);
  }
</style>
