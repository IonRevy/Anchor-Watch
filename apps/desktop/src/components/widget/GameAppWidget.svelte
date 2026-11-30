<script lang="ts">
  // A plugin's game in the call (`gameApps.svelte.ts`), as a widget over the chat or the
  // call's stage: what is played and whose game it is, who is in it, and the way in. Someone
  // outside it joins here (or is told what it takes); someone in it brings the game back
  // when it was put away, and leaves it; its host ends it. It is the app's widget
  // (`WidgetFrame`): the same box, top line and tab as a plugin's.
  import WidgetFrame from './WidgetFrame.svelte';
  import { app } from '../../lib/app.svelte';
  import { GAME_APP_WIDGET, gameApps, type GameApp } from '../../lib/gameApps.svelte';
  import { iconSvg } from '../../lib/icons';
  import { shares } from '../../lib/plugin-share.svelte';
  import type { Scope, WidgetBundle } from '../../lib/widget/layout';

  let { game }: { game: GameApp } = $props();

  const found = $derived(gameApps.partOf(game));
  const bundle = $derived<WidgetBundle>({
    glyphs: { game: found?.part.game?.glyph ?? iconSvg('gamepad') },
    pictures: {},
    layout: {
      head: { glyph: 'game', tone: 'iris', title: '{title}', note: '{whose}', tab: 'count' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        { id: 'main', kind: 'column', gap: 1, align: 'stretch' },
        { id: 'status', kind: 'text', in: 'main', when: '{status}', text: '{status}', size: 'small', tone: 'subtle', lines: 2 },
        { id: 'people', kind: 'text', in: 'main', text: '{people}', size: 'small', tone: 'subtle', lines: 2 },
        // In the tab: how many are in it.
        { id: 'count', kind: 'row', align: 'center' },
        { id: 'count-text', kind: 'text', in: 'count', text: '{count}', size: 'small', tone: 'subtle' },
      ],
    },
  });

  const me = $derived(app.me?.id ?? '');
  const mine = $derived(game.host === me);
  const inside = $derived(gameApps.inside === game.host);
  const small = $derived(shares.isSmall(GAME_APP_WIDGET));
  const name = (id: string) => (id === me ? 'You' : (app.person(id)?.name ?? 'Someone'));
  const blocked = $derived(inside ? null : gameApps.cannotJoin(game));

  const scope = $derived<Scope>({
    state: {
      title: game.name,
      whose: mine ? 'Your game' : `${name(game.host)}’s game`,
      status: inside ? gameApps.status : '',
      people: game.players.map(name).join(', '),
      count: `${game.players.length} in it`,
    },
    settings: {},
    grants: {},
    place: 'chat',
  });
</script>

<WidgetFrame {bundle} {scope} name={game.name} {small} onfold={() => shares.fold(GAME_APP_WIDGET)} onaction={() => {}}>
  {#snippet notes()}
    {#if !small}
      <div class="body">
        {#if blocked}<p class="why">{blocked}</p>{/if}
        <div class="end">
          {#if inside}
            <button class="btn" onclick={() => (gameApps.shown = !gameApps.shown)}>{gameApps.shown ? 'Put away' : 'Open'}</button>
            <button class="btn stop" onclick={() => gameApps.leave()}>{mine ? 'End game' : 'Leave'}</button>
          {:else}
            <button class="btn" disabled={!!blocked || gameApps.asking === game.host} onclick={() => gameApps.join(game.host)}>{gameApps.asking === game.host ? 'Joining…' : 'Join'}</button>
          {/if}
        </div>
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
  }
  .why {
    margin: 0;
    color: var(--c-subtle);
    font-size: var(--fs-sm);
  }
  .end {
    display: flex;
    justify-content: flex-end;
    gap: var(--btn-gap);
  }
  .btn {
    min-height: calc(3 * var(--step));
  }
  .stop {
    border-color: var(--c-love);
    color: var(--c-love);
  }
</style>
