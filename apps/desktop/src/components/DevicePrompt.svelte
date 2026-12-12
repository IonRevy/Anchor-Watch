<script lang="ts">
  /**
   * A new microphone or new speakers were plugged in, and "Auto switch" is off for them:
   * the user is asked whether to switch, above the call's panel. A bar along the foot
   * shrinks from the right for as long as the question stays; when it is gone, the
   * answer is no.
   */
  import { ASK_MS, devices } from '../lib/devices.svelte';
</script>

{#each devices.asks as ask (ask.kind)}
  <div class="ask" role="alertdialog" aria-label="New {ask.kind} device">
    <p>New {ask.kind} device <strong>{ask.name}</strong> has been detected. Would you like to switch?</p>
    <div class="buttons">
      <button class="btn" onclick={() => devices.answer(ask.kind, false)}>No</button>
      <button class="btn primary" onclick={() => devices.answer(ask.kind, true)}>Yes</button>
    </div>
    <span class="left" style:animation-duration="{ASK_MS}ms" style:animation-delay="{Math.min(0, ask.until - ASK_MS - performance.now())}ms"></span>
  </div>
{/each}

<style>
  .ask {
    position: relative;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
    overflow: hidden;
  }
  p {
    margin: 0;
    color: var(--c-text);
    font-size: var(--fs-sm);
    overflow-wrap: anywhere;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: var(--btn-gap);
  }
  /* The time left: full width at first, gone at the left edge when the time is up. */
  .left {
    position: absolute;
    left: 0;
    bottom: 0;
    height: var(--border-w-2, 3px);
    width: 100%;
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
