<script lang="ts">
  import { untrack } from 'svelte';

  /**
   * A volume slider, 0 to `max` %. The track has a small indent at 100% (the middle of a
   * slider that goes to 200%); no number is shown. The knob grows a little while it is
   * dragged, and splashes (as a poll's choice does) when it is let go. `oninput` follows
   * the drag; `onchange` is called once it is let go.
   *
   * The browser's slider does the work and is not seen: the track and knob are drawn here.
   */
  let {
    value,
    max = 200,
    step = 5,
    mark = 100,
    label,
    valuetext,
    oninput,
    onchange,
  }: {
    value: number;
    max?: number;
    step?: number;
    /** Where the indent is, in %. None when it would sit at an end of the track. */
    mark?: number;
    label: string;
    /** What a screen reader says the value is; the value as % when not given. */
    valuetext?: string;
    oninput?: (v: number) => void;
    onchange?: (v: number) => void;
  } = $props();

  /** The knob's width: its centre runs from half a knob in to half a knob short. */
  const KNOB = 14;

  let pressed = $state(false);
  /** Just let go: the knob splashes once. */
  let released = $state(false);
  // svelte-ignore state_referenced_locally
  let shown = $state(value);

  // Follows the value it is given, when that changes: not on letting go, which comes
  // before `onchange` and would put the knob back where it was.
  $effect(() => {
    const given = value;
    untrack(() => {
      if (!pressed) shown = given;
    });
  });

  function letGo() {
    if (pressed) released = true;
    pressed = false;
  }

  const fraction = $derived(Math.min(1, Math.max(0, shown / max)));
  const notch = $derived(mark > 0 && mark < max ? mark / max : null);
</script>

<div class="level" class:marked={notch !== null} class:pressed style:--f={fraction} style:--m={notch ?? 0} style:--knob="{KNOB}px">
  <span class="track"></span>
  <span class="knob" class:splash={released && !pressed} onanimationend={() => (released = false)}></span>
  <input
    type="range"
    min="0"
    {max}
    {step}
    value={shown}
    aria-label={label}
    aria-valuetext={valuetext ?? `${Math.round(shown)}%`}
    onpointerdown={() => ((pressed = true), (released = false))}
    onpointerup={letGo}
    onpointercancel={letGo}
    oninput={(e) => {
      shown = Number(e.currentTarget.value);
      oninput?.(shown);
    }}
    onchange={(e) => {
      letGo();
      onchange?.(Number(e.currentTarget.value));
    }}
  />
</div>

<style>
  .level {
    /* Where the knob's centre is, and where 100% is, along the slider. */
    --at: calc(var(--knob) / 2 + var(--f) * (100% - var(--knob)));
    --mark: calc(var(--knob) / 2 + var(--m) * (100% - var(--knob)));
    position: relative;
    flex: 1;
    min-width: 60px;
    height: 20px;
    display: flex;
    align-items: center;
  }
  .track {
    position: absolute;
    left: 0;
    right: 0;
    top: 50%;
    height: 4px;
    margin-top: -2px;
    border-radius: 2px;
    background: linear-gradient(to right, var(--c-text) var(--at), var(--c-hl-med) 0);
    pointer-events: none;
  }
  /* The indent at 100%: the track is pinched to a hair there. */
  .marked .track {
    clip-path: polygon(
      0 0,
      calc(var(--mark) - 2px) 0,
      calc(var(--mark) - 0.5px) 30%,
      calc(var(--mark) + 0.5px) 30%,
      calc(var(--mark) + 2px) 0,
      100% 0,
      100% 100%,
      calc(var(--mark) + 2px) 100%,
      calc(var(--mark) + 0.5px) 70%,
      calc(var(--mark) - 0.5px) 70%,
      calc(var(--mark) - 2px) 100%,
      0 100%
    );
    border-radius: 0;
  }
  .knob {
    position: absolute;
    left: var(--at);
    top: 50%;
    width: var(--knob);
    height: var(--knob);
    margin: calc(var(--knob) / -2) 0 0 calc(var(--knob) / -2);
    border-radius: 50%;
    background: var(--c-text);
    transition: transform 0.12s;
    pointer-events: none;
  }
  /* Larger while it is dragged; let go, it is its own size again and splashes. */
  .pressed .knob {
    transform: scale(1.3);
  }
  .knob.splash {
    animation: splash 0.6s ease;
  }
  @keyframes splash {
    40% {
      box-shadow:
        0 -10px 0 -5px var(--c-text),
        9px -5px 0 -5px var(--c-text),
        9px 5px 0 -5px var(--c-text),
        0 10px 0 -5px var(--c-text),
        -9px 5px 0 -5px var(--c-text),
        -9px -5px 0 -5px var(--c-text);
    }
    100% {
      box-shadow:
        0 -15px 0 -6px transparent,
        13px -7px 0 -6px transparent,
        13px 7px 0 -6px transparent,
        0 15px 0 -6px transparent,
        -13px 7px 0 -6px transparent,
        -13px -7px 0 -6px transparent;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .knob.splash {
      animation: none;
    }
  }
  /* Over the drawing, unseen: it takes the pointer and the keys. */
  input {
    position: relative;
    width: 100%;
    height: 20px;
    margin: 0;
    background: none;
    appearance: none;
    opacity: 0;
    cursor: pointer;
  }
  input::-webkit-slider-thumb {
    appearance: none;
    width: var(--knob);
    height: var(--knob);
  }
  .level:has(input:focus-visible) .knob {
    box-shadow: 0 0 0 var(--border-w-2) var(--c-foam);
  }
</style>
