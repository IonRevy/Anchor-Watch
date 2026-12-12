<script lang="ts">
  // Someone in the call is using a plugin this PC does not have, or has in another version
  // (`pluginNeeds.svelte.ts`): the app's own notice of it, the same for every plugin, in
  // the app's widget box. Ignore on the left; on the right the
  // plugin's download page, when its maker gave one, and Request plugin, which fetches it
  // from the person using it. Thirty seconds without an answer is an acknowledgement; the
  // box is then small ("Plugin needed") and opens again with the same words and buttons.
  import WidgetFrame from './WidgetFrame.svelte';
  import PluginNotice from '../PluginNotice.svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { app } from '../../lib/app.svelte';
  import { iconSvg } from '../../lib/icons';
  import { NEED_ASK_MS, pluginNeeds, type PluginNeed } from '../../lib/pluginNeeds.svelte';
  import type { Scope, WidgetBundle } from '../../lib/widget/layout';

  let { need }: { need: PluginNeed } = $props();

  const bundle: WidgetBundle = {
    glyphs: { plug: iconSvg('plug') },
    pictures: {},
    layout: {
      head: { glyph: 'plug', tone: 'iris', title: '{title}', note: '{whose}', tab: 'count' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        { id: 'main', kind: 'column', gap: 1, align: 'stretch' },
        { id: 'count', kind: 'row', align: 'center' },
        { id: 'count-text', kind: 'text', in: 'count', text: '{whose}', size: 'small', tone: 'subtle' },
      ],
    },
  };

  const who = $derived(app.person(need.from)?.name ?? 'Someone');
  const offer = $derived(pluginNeeds.offers[need.key] ?? null);
  const pluginName = $derived(offer?.name ?? need.plugin);
  const small = $derived(pluginNeeds.isSmall(need));
  const acknowledged = $derived(!!pluginNeeds.acknowledged[need.key]);
  const requesting = $derived(!!pluginNeeds.requesting[need.key]);

  $effect(() => pluginNeeds.describe(need));
  $effect(() => {
    if (acknowledged || requesting) return;
    const timer = setTimeout(() => pluginNeeds.acknowledge(need), NEED_ASK_MS);
    return () => clearTimeout(timer);
  });

  const words = $derived(
    need.kind === 'newer'
      ? `${who} is using a newer version of ${pluginName} (${need.version}; you have ${need.have}). Would you like to upgrade?`
      : `${who} is using the ${pluginName} plugin, which you don't have. Only get plugins from people you trust.`,
  );
  const scope = $derived<Scope>({
    state: { title: need.kind === 'missing' ? 'Plugin needed' : 'Plugin update', whose: pluginName },
    settings: {},
    grants: {},
    place: 'chat',
  });
  const openPage = () => offer?.page && void invoke('open_chat_link', { url: offer.page }).catch(() => {});
</script>

<WidgetFrame {bundle} {scope} name={pluginName} {small} onfold={() => pluginNeeds.fold(need)} onaction={() => {}}>
  {#snippet notes()}
    {#if !small}
      <div class="body">
        {#if requesting}
          <PluginNotice
            from={{ id: need.from, name: who }}
            plugin={need.plugin}
            needs={need.what ? `Joining ${need.what}` : `What ${who} shares`}
            auto
            version={need.version}
            ondismiss={() => pluginNeeds.acknowledge(need)}
          />
        {:else}
          <p class="why">{words}</p>
          <div class="end">
            {#if !acknowledged}<button class="btn left-end" onclick={() => pluginNeeds.acknowledge(need)}>Ignore</button>{/if}
            {#if offer?.page}<button class="btn" onclick={openPage}>Download</button>{/if}
            <button class="btn" onclick={() => pluginNeeds.request(need)}>{need.kind === 'newer' ? 'Upgrade' : 'Request'}</button>
          </div>
          {#if !acknowledged}<span class="left" style:animation-duration="{NEED_ASK_MS}ms"></span>{/if}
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
  }
  .why {
    margin: 0;
    color: var(--c-subtle);
    font-size: var(--fs-sm);
  }
  .end {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--btn-gap);
  }
  .btn {
    min-height: calc(3 * var(--step));
  }
  /* Acknowledge sits at the left end; the rest stay at the right. */
  .left-end {
    margin-right: auto;
  }
  /* The time the notice has left: full width at first, gone at the left edge when it is up. */
  .left {
    height: var(--border-w-2);
    border-radius: var(--r-xs);
    background: var(--c-iris);
    transform-origin: left;
    animation: run-out linear forwards;
  }
  @keyframes run-out {
    to {
      transform: scaleX(0);
    }
  }
</style>
