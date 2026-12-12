<script lang="ts">
  /**
   * Settings › System › Hot keys: the key binds, by where they apply. Click a bind and
   * press the keys it should have; Clear leaves it with none, Default gives back the
   * ones it came with. A bind for places 1 to 9 is two boxes: the keys held, which can
   * be changed, and the 1 to 9 they are held with.
   */
  import { onDestroy } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { BINDS, combination, hotkeys, modifiers, type Bind } from '../../lib/hotkeys.svelte';

  const modes = [...new Set(BINDS.map((b) => b.mode))];

  /** The bind waiting for its keys. */
  let asking = $state<string | null>(null);
  /** The modifiers held so far, for a bind that is only those. */
  let held = '';

  function give(bind: Bind, keys: string) {
    const loser = BINDS.find((o) => o.id !== bind.id && o.kind === bind.kind && hotkeys.keys(o.id) === keys);
    hotkeys.set(bind.id, keys);
    if (loser) app.say(`"${loser.what}" had those keys and has none now.`);
    stop();
  }

  // While a bind waits, every key is its own: none reaches the app's shortcuts or closes
  // this window.
  function down(e: KeyboardEvent) {
    const bind = BINDS.find((b) => b.id === asking);
    if (!bind) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (e.key === 'Escape') return stop();
    if (bind.kind === 'modifier') {
      held = modifiers(e) || held;
      return;
    }
    const keys = combination(e);
    if (keys) give(bind, keys);
  }

  function up(e: KeyboardEvent) {
    const bind = BINDS.find((b) => b.id === asking);
    if (!bind || bind.kind !== 'modifier') return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (held) give(bind, held);
  }

  function ask(id: string) {
    stop();
    asking = id;
    held = '';
    window.addEventListener('keydown', down, true);
    window.addEventListener('keyup', up, true);
  }

  function stop() {
    asking = null;
    window.removeEventListener('keydown', down, true);
    window.removeEventListener('keyup', up, true);
  }

  onDestroy(stop);
</script>

{#each modes as mode (mode)}
  <h2>{mode}</h2>
  <div class="keys">
    {#each BINDS.filter((b) => b.mode === mode) as b (b.id)}
      {@const keys = hotkeys.keys(b.id)}
      <div class="key">
        <span class="what">{b.what}</span>
        <button class="bind" class:asking={asking === b.id} class:none={!keys} aria-label="{b.what}: {keys || 'no keys'}. Click to change" onclick={() => (asking === b.id ? stop() : ask(b.id))}>
          {asking === b.id ? 'Press the keys…' : keys || 'None'}
        </button>
        {#if b.kind === 'modifier'}<span class="bind fixed">1 – 9</span>{/if}
        <button class="btn" disabled={!keys} onclick={() => hotkeys.set(b.id, '')}>Clear</button>
        <button class="btn" disabled={hotkeys.isDefault(b.id)} onclick={() => hotkeys.reset(b.id)}>Default</button>
      </div>
    {/each}
  </div>
{/each}

<style>
  h2 {
    margin-top: calc(2 * var(--step));
  }
  h2:first-child {
    margin-top: 0;
  }
  .keys {
    display: flex;
    flex-direction: column;
  }
  .key {
    display: flex;
    align-items: center;
    gap: var(--gap);
    min-height: 44px;
    padding: 0 var(--step);
    border-radius: var(--r-sm);
  }
  .key:nth-child(odd) {
    background: var(--c-surface);
  }
  .what {
    flex: 1;
    min-width: 0;
  }
  /* Every box is the same size, whatever keys it holds. */
  .bind {
    flex: none;
    width: 150px;
    height: 30px;
    padding: 0 var(--gap);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-base);
    color: var(--c-text);
    font: inherit;
    font-variant-numeric: tabular-nums;
    text-align: center;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  button.bind {
    cursor: pointer;
  }
  .bind.fixed {
    width: 64px;
    line-height: 28px;
    color: var(--c-subtle);
  }
  .bind.none {
    color: var(--c-muted);
  }
  .bind.asking {
    border-color: var(--c-iris);
    color: var(--c-iris);
  }
  .btn {
    flex: none;
  }
</style>
