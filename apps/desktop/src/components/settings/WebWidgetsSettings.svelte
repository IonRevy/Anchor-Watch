<script lang="ts">
  /**
   * The Web Widgets plugin's settings, in its window: the web pages that are widgets in
   * the Studio's panels. Each has a name, an address (https only) and how tall its page is
   * shown; a new one is made from the row at the bottom.
   */
  import { HEIGHT_DEFAULT, HEIGHTS, MAX_NAME, MAX_WEB_WIDGETS, webWidgets, type WebWidget } from '../../lib/webWidgets.svelte';
  import Icon from '../Icon.svelte';

  let name = $state('');
  let address = $state('');
  let note = $state('');
  /** What went wrong with a widget's own row, by its id. */
  let wrong = $state<Record<string, string>>({});

  const full = $derived(webWidgets.list.length >= MAX_WEB_WIDGETS);

  function add() {
    const why = webWidgets.add(name, address);
    note = why ?? '';
    if (!why) name = address = '';
  }

  function change(w: WebWidget, what: Partial<Omit<WebWidget, 'id'>>) {
    const why = webWidgets.change(w.id, what);
    wrong = { ...wrong, [w.id]: why ?? '' };
  }
</script>

<div class="web">
  <span class="lbl">Web pages shown as widgets</span>
  {#each webWidgets.list as w (w.id)}
    <div class="one">
      <div class="row">
        <input class="field name" aria-label="Name" maxlength={MAX_NAME} value={w.name} onchange={(e) => change(w, { name: e.currentTarget.value })} />
        <div class="field unit">
          <input type="number" aria-label="How tall {w.name} is shown" min={HEIGHTS[0]} max={HEIGHTS[1]} step="20" value={w.height} onchange={(e) => change(w, { height: Number(e.currentTarget.value) || HEIGHT_DEFAULT })} />
          <span>px</span>
        </div>
        <button class="bin" aria-label="Remove {w.name}" onclick={() => webWidgets.remove(w.id)}><Icon name="trash" size={18} /></button>
      </div>
      <input class="field" aria-label="Address of {w.name}" spellcheck="false" value={w.address} onchange={(e) => change(w, { address: e.currentTarget.value })} />
      {#if wrong[w.id]}<span class="error" role="alert">{wrong[w.id]}</span>{/if}
    </div>
  {:else}
    <p class="muted">None yet. Give one a name and an address below.</p>
  {/each}

  <form class="one new" onsubmit={(e) => (e.preventDefault(), add())}>
    <span class="lbl">New widget</span>
    <input class="field" aria-label="New widget's name" placeholder="Name" maxlength={MAX_NAME} bind:value={name} disabled={full} />
    <div class="row">
      <input class="field grow" aria-label="New widget's address" placeholder="https://…" spellcheck="false" bind:value={address} disabled={full} />
      <button class="btn primary" disabled={full || !address.trim()}>Add</button>
    </div>
    {#if note}<span class="error" role="alert">{note}</span>{/if}
    {#if full}<span class="muted">There can be {MAX_WEB_WIDGETS} at most.</span>{/if}
  </form>
  <p class="muted small">A page is opened in a browser view of its own, laid over its widget in the Studio. You sign in to a site in that view yourself, once. The page cannot reach Anchor Watch or anything in it.</p>
</div>

<style>
  .web {
    display: flex;
    flex-direction: column;
    gap: var(--step);
  }
  .one {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
  }
  .name,
  .grow {
    flex: 1;
    min-width: 0;
  }
  /* The unit is part of the box, after the number. */
  .unit {
    display: flex;
    align-items: center;
    gap: var(--gap-sm);
    width: 104px;
    flex: none;
  }
  .unit input {
    flex: 1;
    min-width: 0;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
  }
  .unit span {
    color: var(--c-muted);
  }
  .bin {
    display: flex;
    padding: var(--gap-sm);
    border: 0;
    background: none;
    color: var(--c-subtle);
  }
  .bin:hover {
    color: var(--c-love);
  }
  .lbl {
    color: var(--c-subtle);
  }
  .error {
    color: var(--c-love);
  }
  .small {
    font-size: var(--fs-sm);
  }
  p {
    margin: 0;
  }
</style>
