<script lang="ts">
  // One share's widget: its plugin's layout in the app's widget (`WidgetFrame`), with the
  // share's state, the widget's own settings and the grants this PC has. The box, its top
  // line and its tab are the app's; what is under the top line is the layout's. Moving it
  // among the call's other widgets is the layer's (`WidgetLayer`).
  import { invoke } from '@tauri-apps/api/core';
  import WidgetFrame from './WidgetFrame.svelte';
  import { app } from '../../lib/app.svelte';
  import { plugins } from '../../lib/plugins.svelte';
  import { shares, type Session } from '../../lib/plugin-share.svelte';
  import type { Scope, WidgetBundle } from '../../lib/widget/layout';

  let { session, name = 'Widget' }: { session: Session; name?: string } = $props();

  let bundle = $state<WidgetBundle | null>(null);
  let failed = $state<string | null>(null);
  $effect(() => {
    const w = session.widget;
    if (!w) return;
    let gone = false;
    shares
      .bundle(w)
      .then((b) => !gone && (bundle = b))
      .catch((e) => !gone && (failed = String(e)));
    return () => {
      gone = true;
    };
  });

  // The clock that moves timelines on between updates: four times a second is enough for
  // seconds to tick and a bar to creep.
  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 250);
    return () => clearInterval(timer);
  });

  const scope = $derived<Scope>(shares.chatScope(session));

  /** The controls of a share are off for everyone but the sharer until the sharer lets
   *  someone use them (right-click a person in the voice channel). Said under the widget:
   *  to a listener who has none, and to the sharer while nobody in the call has any. */
  const hint = $derived.by(() => {
    const offered = plugins.part(session.part)?.part.share?.grants ?? [];
    if (!offered.length || !session.widget || shares.isSmall(session.widget)) return null;
    if (!session.host) {
      if (session.restricted || Object.values(session.grants).some(Boolean)) return null;
      return `${shares.nameOf(session.sharer ?? '')} has not let you use these controls.`;
    }
    const others = app.inVoice(app.me?.voice ?? '').filter((p) => p.id !== app.me?.id);
    if (!others.length || others.some((p) => shares.granted(session.part, p.id).length || shares.isRestricted(session.part, p.id))) return null;
    return 'Only you can use these controls. Right-click a person in the voice channel to let them.';
  });

  function act(action: string, value: unknown) {
    if (action.startsWith('toggle:')) {
      if (session.widget) shares.toggle(session.widget, action.slice(7));
      return;
    }
    // `open:<name>`: the link that name reads, in the user's browser (the back end opens only https).
    if (action.startsWith('open:')) {
      if (typeof value === 'string') invoke('open_widget_link', { url: value }).catch(() => {});
      return;
    }
    session.action(action, value);
  }
</script>

{#snippet notes()}
  {#if session.problem}
    <p class="note">{session.problem}</p>
  {/if}
  {#if session.note}
    <p class="note" role="status">{session.note}</p>
  {:else if hint}
    <p class="note hint">{hint}</p>
  {/if}
{/snippet}

{#if bundle}
  <WidgetFrame
    {bundle}
    {scope}
    {name}
    small={shares.isSmall(session.widget ?? '')}
    onfold={() => session.widget && shares.fold(session.widget)}
    resources={session.resources}
    {now}
    version={session.version}
    draw={(element, w, h) => session.draw(element, w, h)}
    onaction={act}
    {notes}
  />
{:else if failed}
  <section class="failed" aria-label={name}><p class="note">{failed}</p></section>
{/if}

<style>
  .failed {
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    pointer-events: auto;
  }
  .note {
    flex: none;
    margin: 0;
    color: var(--c-love);
    font-size: calc(var(--fs-sm) - 2px);
  }
  .hint {
    color: var(--c-subtle);
  }
</style>
