<script lang="ts" module>
  /** Each dropdown's list has an id of its own, for the button to name it. */
  let made = 0;
</script>

<script lang="ts" generics="T extends string | number">
  /**
   * A dropdown of the app's own: a field that shows what is chosen, and a list under it
   * (above it when there is no room below) with the look of a menu (Menu.svelte). The
   * list is drawn over everything, windows included, and is not cut by what scrolls
   * around the field. The keyboard stays on the field while the list is open: the arrows,
   * Home and End move through it, Enter or Space chooses, a letter jumps to the next
   * choice that starts with it, and Escape or Tab closes it.
   */
  import Icon from './Icon.svelte';

  interface Option {
    value: T;
    label: string;
    disabled?: boolean;
    /** A style for this choice's own row (a font shown in its own face). */
    style?: string;
    /** Not a choice: a line of words over the choices after it. Its value is not used. */
    heading?: boolean;
  }

  let {
    value = $bindable(),
    options,
    onchange,
    disabled = false,
    id,
    label,
    class: extra = '',
    style,
  }: {
    value: T;
    options: Option[];
    onchange?: (value: T) => void;
    disabled?: boolean;
    id?: string;
    /** Said for the field where no label on the page names it. */
    label?: string;
    /** More classes for the field: a width its place gives it. */
    class?: string;
    style?: string;
  } = $props();

  const listId = `select-list-${++made}`;

  let field: HTMLButtonElement | undefined = $state();
  let list: HTMLDivElement | undefined = $state();
  let open = $state(false);
  /** The row the keyboard or the pointer is on, by its place in `options`. */
  let active = $state(-1);

  const chosen = $derived(options.findIndex((o) => !o.heading && o.value === value));

  const can = (i: number) => i >= 0 && i < options.length && !options[i].disabled && !options[i].heading;

  /** The nearest row that can be chosen, from `from` on in steps of `by`; `fallback` when there is none. */
  function next(from: number, by: number, fallback: number) {
    for (let i = from; i >= 0 && i < options.length; i += by) if (can(i)) return i;
    return fallback;
  }

  function show() {
    if (disabled || open || !options.length) return;
    active = can(chosen) ? chosen : next(0, 1, -1);
    open = true;
  }

  function close() {
    open = false;
  }

  function choose(i: number) {
    if (!can(i)) return;
    const v = options[i].value;
    close();
    if (v === value) return;
    value = v;
    onchange?.(v);
  }

  /** The next choice after the active one whose name starts with this letter. */
  function jump(letter: string) {
    const want = letter.toLowerCase();
    for (let n = 1; n <= options.length; n++) {
      const i = (Math.max(active, -1) + n) % options.length;
      if (can(i) && options[i].label.trim().toLowerCase().startsWith(want)) {
        active = i;
        return;
      }
    }
  }

  function keys(e: KeyboardEvent) {
    if (disabled) return;
    const k = e.key;
    const letter = k.length === 1 && k !== ' ' && !e.ctrlKey && !e.metaKey && !e.altKey;
    if (!open) {
      if (k === 'ArrowDown' || k === 'ArrowUp' || k === 'Enter' || k === ' ') {
        e.preventDefault();
        show();
      } else if (letter) {
        show();
        jump(k);
      }
      return;
    }
    if (k === 'Tab') {
      close();
      return;
    }
    if (k === 'Escape') {
      // Only the list closes: not the window the field is in.
      e.preventDefault();
      e.stopPropagation();
      close();
      return;
    }
    if (k === 'ArrowDown') active = next(active + 1, 1, active);
    else if (k === 'ArrowUp') active = next(active - 1, -1, active);
    else if (k === 'Home') active = next(0, 1, active);
    else if (k === 'End') active = next(options.length - 1, -1, active);
    else if (k === 'Enter' || k === ' ') choose(active);
    else if (letter) jump(k);
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  /** Puts the list under the field, or above it when there is more room there and it does not fit below. */
  function place() {
    if (!field || !list) return;
    const r = field.getBoundingClientRect();
    const gap = parseFloat(getComputedStyle(list).marginTop) || 0;
    list.style.maxHeight = '';
    list.style.minWidth = `${r.width}px`;
    const h = list.offsetHeight;
    const below = window.innerHeight - r.bottom - 2 * gap;
    const above = r.top - 2 * gap;
    const up = h > below && above > below;
    const room = Math.max(0, up ? above : below);
    if (h > room) list.style.maxHeight = `${room}px`;
    list.style.top = up ? 'auto' : `${r.bottom}px`;
    list.style.bottom = up ? `${window.innerHeight - r.top}px` : 'auto';
    list.style.left = `${Math.max(gap, Math.min(r.left, window.innerWidth - list.offsetWidth - gap))}px`;
  }

  // While it is open: over everything, in its place, and closed by a press anywhere else,
  // by anything scrolling or changing size around it, and by the window losing the keyboard.
  $effect(() => {
    if (!open || !list) return;
    const el = list;
    // The top layer: over every window, cut by nothing.
    if (!el.matches(':popover-open')) el.showPopover?.();
    place();
    const press = (e: PointerEvent) => {
      const t = e.target as Node | null;
      if (t && (el.contains(t) || field?.contains(t))) return;
      close();
    };
    const scrolled = (e: Event) => {
      if (e.target instanceof Node && el.contains(e.target)) return;
      close();
    };
    document.addEventListener('pointerdown', press, true);
    window.addEventListener('scroll', scrolled, true);
    window.addEventListener('resize', close);
    window.addEventListener('blur', close);
    return () => {
      document.removeEventListener('pointerdown', press, true);
      window.removeEventListener('scroll', scrolled, true);
      window.removeEventListener('resize', close);
      window.removeEventListener('blur', close);
    };
  });

  // The choices changed while it is open: it may need another height.
  $effect(() => {
    void options.length;
    if (open && list) place();
  });

  // The active row is kept in view.
  $effect(() => {
    if (!open || !list || active < 0) return;
    list.querySelector<HTMLElement>(`[data-row="${active}"]`)?.scrollIntoView({ block: 'nearest' });
  });

  // Switched off while open: closed.
  $effect(() => {
    if (disabled && open) close();
  });
</script>

<button
  bind:this={field}
  type="button"
  class="field select {extra}"
  class:open
  {id}
  {style}
  {disabled}
  role="combobox"
  aria-label={label}
  aria-haspopup="listbox"
  aria-expanded={open}
  aria-controls={listId}
  aria-activedescendant={open && active >= 0 ? `${listId}-${active}` : undefined}
  onclick={() => (open ? close() : show())}
  onkeydown={keys}
  onkeyup={(e) => e.key === ' ' && e.preventDefault()}
  onblur={close}
>
  <span class="text">{chosen >= 0 ? options[chosen].label : ''}</span>
  <span class="chevron"><Icon name="chevron-down" size={18} /></span>
</button>

{#if open}
  <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
  <div
    bind:this={list}
    class="list"
    popover="manual"
    data-over-settings
    onmousedown={(e) => e.preventDefault()}
    onclick={(e) => {
      // A press in the list is not a press on a label the field is in.
      e.preventDefault();
      e.stopPropagation();
    }}
  >
    <div class="rows" id={listId} role="listbox" aria-label={label}>
      {#each options as o, i (i)}
        {#if o.heading}
          <div class="heading" role="presentation">{o.label}</div>
        {:else}
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <div
          id="{listId}-{i}"
          class="row"
          class:active={i === active}
          class:chosen={i === chosen}
          class:off={o.disabled}
          role="option"
          tabindex="-1"
          aria-selected={i === chosen}
          aria-disabled={o.disabled ? true : undefined}
          data-row={i}
          style={o.style}
          onpointermove={() => can(i) && (active = i)}
          onclick={() => choose(i)}
        >
          {o.label}
        </div>
        {/if}
      {/each}
    </div>
  </div>
{/if}

<style>
  .select {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--gap);
    color: var(--c-text);
    font-size: var(--fs-sm);
    text-align: left;
  }
  .text {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chevron {
    flex: none;
    display: flex;
    color: var(--c-subtle);
    transition: rotate 120ms;
  }
  .open .chevron {
    rotate: 180deg;
  }

  /* The list: a menu's box. What scrolls is inside it, so its corners cut the scroll bar. */
  .list {
    position: fixed;
    inset: auto;
    z-index: 1000;
    display: flex;
    flex-direction: column;
    width: max-content;
    max-width: calc(100vw - 2 * var(--gap-sm));
    max-height: 320px;
    margin: var(--gap-sm) 0;
    padding: 0;
    overflow: hidden;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-base);
    color: var(--c-text);
    font-size: var(--fs-sm);
    box-shadow: var(--shadow);
  }
  /* The scroll bar has the padding at the right for its own, there or not: the rows are as
     far from the edge either way, and the bar adds no width. */
  .rows {
    flex: 1;
    min-height: 0;
    padding: var(--pad-1) 0 var(--pad-1) var(--pad-1);
    overflow-y: auto;
    scrollbar-gutter: stable;
  }
  .rows::-webkit-scrollbar {
    width: var(--pad-1);
  }
  .rows::-webkit-scrollbar-thumb {
    border-width: var(--border-w-2);
  }
  /* Clear of the list's rounded corners. */
  .rows::-webkit-scrollbar-track {
    margin: var(--r-md) 0;
  }
  .row {
    padding: var(--btn-gap) var(--step);
    border-radius: var(--r-sm);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .heading {
    padding: var(--btn-gap) var(--step) 0;
    color: var(--c-muted);
    white-space: nowrap;
  }
  .row.active {
    background: var(--c-overlay);
  }
  .row.chosen {
    color: var(--c-foam);
  }
  .row.off {
    opacity: var(--dim);
    cursor: default;
  }
</style>
