<script lang="ts">
  /**
   * An upright volume slider, 0 to 1 in steps of 5%, drawn here: the browser's own
   * slider cannot be made to look right standing up. It fills the height it is given.
   * The knob grows a little while it is dragged, and splashes when it is let go.
   */
  let { level, label, onchange }: { level: number; label: string; onchange: (level: number) => void } = $props();

  /** Clear space at each end, so the knob stops exactly at the ends of the track. */
  const PAD = 12;

  let pressed = $state(false);
  /** Just let go: the knob splashes once. */
  let released = $state(false);

  const set = (v: number) => onchange(Math.round(Math.min(1, Math.max(0, v)) * 20) / 20);

  function at(e: PointerEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    set((r.bottom - PAD - e.clientY) / (r.height - 2 * PAD));
  }

  function down(e: PointerEvent) {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    pressed = true;
    released = false;
    at(e);
  }

  function up() {
    if (pressed) released = true;
    pressed = false;
  }

  function move(e: PointerEvent) {
    if (e.buttons === 1 && (e.currentTarget as HTMLElement).hasPointerCapture(e.pointerId)) at(e);
  }

  function key(e: KeyboardEvent) {
    const to = { ArrowUp: level + 0.05, ArrowRight: level + 0.05, ArrowDown: level - 0.05, ArrowLeft: level - 0.05, PageUp: level + 0.2, PageDown: level - 0.2, Home: 0, End: 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    set(to);
  }
</script>

<div
  class="level"
  class:pressed
  role="slider"
  tabindex="0"
  aria-orientation="vertical"
  aria-label={label}
  aria-valuemin={0}
  aria-valuemax={100}
  aria-valuenow={Math.round(level * 100)}
  aria-valuetext="{Math.round(level * 100)}%"
  onpointerdown={down}
  onpointermove={move}
  onpointerup={up}
  onpointercancel={up}
  onkeydown={key}
>
  <span class="track"><span class="done" style:height="{level * 100}%"></span></span>
  <span class="knob" class:splash={released && !pressed} onanimationend={() => (released = false)} style:bottom="calc(12px + {level} * (100% - 24px))"></span>
</div>

<style>
  .level {
    position: relative;
    width: 36px;
    height: 100%;
    min-height: 48px;
    cursor: pointer;
    touch-action: none;
  }
  .level:focus-visible {
    outline-offset: -2px;
  }
  .track {
    position: absolute;
    left: 16px;
    top: 12px;
    bottom: 12px;
    width: 4px;
    border-radius: 2px;
    background: var(--c-hl-high);
    overflow: hidden;
  }
  .done {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    background: var(--c-iris);
  }
  .knob {
    position: absolute;
    left: 12px;
    width: 12px;
    height: 12px;
    margin-bottom: -6px;
    border-radius: 50%;
    background: var(--c-text);
    transition: transform 0.12s;
  }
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
</style>
