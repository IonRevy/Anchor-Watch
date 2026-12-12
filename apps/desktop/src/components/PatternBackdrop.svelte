<script lang="ts">
  /**
   * The pattern behind the app's page (Settings, System, Theme), there while it is switched
   * on. It draws the pattern on one canvas behind everything, makes the panels and what
   * floats over the page see-through, blurred and dimmed, and sets the interface's colors
   * from the gradient behind the panels (lib/patternColors.ts). A pattern from a file of
   * the user's is drawn in the pattern box (lib/patternBox.ts), which hands back a picture.
   *
   * It works on the page from outside: PANELS names which boxes are panels, by where they
   * are in the main page. A new panel is added there, and one that is moved into another
   * wrapper has to be followed there, or it stays solid. No two see-through panels may lie
   * on top of each other: that place would be blurred and dimmed twice. What floats over a
   * panel is another matter: a widget is blurred and dimmed again over its panel, as a menu
   * is, so what scrolls under it does not show through as it is. A plugin's game that is
   * shown as a panel lies over the whole middle: what is under it is not drawn meanwhile.
   */
  import { pattern as store } from '../lib/pattern.svelte';
  import { adapt, clear } from '../lib/patternColors';
  import { draw as boxDraw } from '../lib/patternBox';
  import { files } from '../lib/patternFiles.svelte';
  import { ground } from '../lib/patternKit.js';
  import { hex, patterns, type RGB } from '../lib/patterns';
  import { COLORS } from '../lib/theme';

  /** The app's panels: what the pattern shows through, blurred. */
  const PANELS = 'main > .left > .panel, main > .left > .blank, main > .call > .call, main > .center > .cover > .chat, main > .center > .cover > .stage, main > .center > .stage-kept > .stage, main > .center > .cover > .empty, main > .center > .studio > .top > .spare > section, main > .center > .studio > .top > .program, main > .center > .studio > .deck > section, main > .right > :not(.veil), main > .center > .game.as-panel';
  /** The layers over the page (menus, windows, notices): whatever in them is filled with the base is see-through too. */
  const LAYERS = '#app > :not(.window, i, canvas)';

  let canvas: HTMLCanvasElement;
  const host = document.getElementById('app')!;
  const root = document.documentElement;
  /** A moving pattern's own time, in seconds: it runs at the chosen speed and keeps its place when a setting changes. */
  let clock = 0;
  /** Goes up when the theme changes (the app sets it on the page's root). */
  let themed = $state(0);

  /** The theme's colors by name (`base`, `text`, `iris`, ...), as the page's root has them. */
  function tokens(): Record<string, RGB> {
    const style = getComputedStyle(root);
    return Object.fromEntries(COLORS.map((v) => [v.name.slice(4), hex(style.getPropertyValue(v.name).trim())]));
  }

  /** The app's variables that are made from other variables, read from its style sheets' `:root` rules. */
  function made(): Record<string, string> {
    const found: Record<string, string> = {};
    for (const sheet of document.styleSheets) {
      for (const rule of sheet.cssRules) {
        if (!(rule instanceof CSSStyleRule) || rule.selectorText !== ':root') continue;
        for (const name of rule.style) {
          const value = rule.style.getPropertyValue(name);
          if (name.startsWith('--') && value.includes('var(--')) found[name] = value.trim();
        }
      }
    }
    return found;
  }

  $effect(() => {
    const retheme = new MutationObserver(() => themed++);
    retheme.observe(root, { attributes: true, attributeFilter: ['style'] });
    root.classList.add('patterned');
    return () => {
      retheme.disconnect();
      root.classList.remove('patterned', 'live-blur', 'solid-widgets');
      host.style.removeProperty('--blur');
      for (const el of document.querySelectorAll<HTMLElement>('[data-panel]')) delete el.dataset.panel;
    };
  });

  $effect(() => {
    const look = store.settings;
    void themed;
    const drawing = store.patterns.find((p) => p.id === look.pattern) ?? store.patterns[0];
    /** The app's own drawing code, or none for a pattern from a file. */
    const own = patterns.find((p) => p.id === drawing.id);
    const file = files.list.find((f) => f.name === drawing.file);
    const theme = tokens();
    // In the theme's colors the pattern runs down the theme's own steps, and the accents stay the theme's.
    const stops =
      look.colors === 'theme'
        ? [theme.base, theme.surface, theme.overlay, theme['hl-med'], theme['hl-high']]
        : (store.gradients.find((g) => g.id === look.gradient) ?? store.gradients[0]).colors.map(hex);
    const harmony = look.colors === 'theme' ? 'theme' : look.accents;
    const ctx = canvas.getContext('2d')!;

    root.classList.toggle('live-blur', look.blur > 0);
    root.classList.toggle('solid-widgets', look.solidWidgets);
    host.style.setProperty('--blur', `${look.blur}px`);

    /** This effect has ended: a picture still on its way from the box is not drawn. */
    let gone = false;
    /** A picture is being drawn in the box; another was asked for meanwhile. */
    let busy = false;
    let wanted = false;
    store.fault = null;

    const sized = () => {
      const dpr = window.devicePixelRatio || 1;
      const w = window.innerWidth;
      const h = window.innerHeight;
      // Sized only when the window is: setting a canvas's size, even to the same, throws its drawing away.
      const pw = Math.round(w * dpr);
      const ph = Math.round(h * dpr);
      if (canvas.width !== pw || canvas.height !== ph) {
        canvas.width = pw;
        canvas.height = ph;
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.globalCompositeOperation = 'source-over';
      ctx.globalAlpha = 1;
      return { w, h, dpr };
    };

    /** A file's pattern: asked of the box, one picture at a time, and drawn when it comes. */
    const ask = () => {
      if (busy) return void (wanted = true);
      busy = true;
      const began = performance.now();
      const { innerWidth: w, innerHeight: h } = window;
      const dpr = window.devicePixelRatio || 1;
      boxDraw(file!.name, file!.source, drawing.index!, { w, h, dpr, stops, scale: look.scale, time: clock })
        .then(
          (picture) => {
            if (!gone) {
              const size = sized();
              ctx.drawImage(picture, 0, 0, size.w, size.h);
              store.drawn = { ms: performance.now() - began, width: canvas.width, height: canvas.height };
              store.fault = null;
            }
            picture.close();
          },
          (err: Error) => {
            if (gone) return;
            // The gradient alone, so the page is not left on the last pattern's picture.
            const size = sized();
            ground(ctx, { ...size, stops, scale: look.scale, time: clock });
            store.fault = err.message;
            wanted = false;
          },
        )
        .finally(() => {
          busy = false;
          if (wanted && !gone) {
            wanted = false;
            ask();
          }
        });
    };

    const paint = () => {
      if (!own) return ask();
      const began = performance.now();
      const { w, h } = sized();
      own.draw(ctx, { w, h, stops, scale: look.scale, time: clock });
      store.drawn = { ms: performance.now() - began, width: canvas.width, height: canvas.height };
    };

    // The interface's colors from the gradient behind the panels. Not every frame: when a
    // setting or the layout has changed, and then only once the layout has come to rest.
    let fitted = '';
    /** Shows what the base color is at the moment. */
    const probe = document.createElement('i');
    probe.style.cssText = 'display:none;background:var(--c-base)';
    host.append(probe);
    const fit = () => {
      const all = [...document.querySelectorAll<HTMLElement>('[data-panel]')];
      // Nothing moved since the last time: the app redraws its lists now and then without changing them.
      const where = all.map((el) => { const r = el.getBoundingClientRect(); return `${r.top},${r.bottom},${r.width}`; }).join('|');
      if (where === fitted) return;
      fitted = where;
      store.report = adapt(host, all, { stops, theme, made: made(), dim: look.dim, harmony });
    };
    let resting: ReturnType<typeof setTimeout> | undefined;
    const settle = () => {
      clearTimeout(resting);
      resting = setTimeout(fit, 160);
    };

    const moving = look.moving && drawing.moves;
    /** Notes the app's panels as they come and go. */
    const mark = () => {
      for (const el of document.querySelectorAll<HTMLElement>(PANELS)) el.dataset.panel = '';
      // In the layers over the page: the boxes filled with the base, found by their color.
      const base = getComputedStyle(probe).backgroundColor;
      const seek = (el: Element) => {
        if (!(el instanceof HTMLElement)) return;
        // Boxes within a box too (a group's picture in its options): none is left a solid block.
        if (el.dataset.float === undefined && getComputedStyle(el).backgroundColor === base) el.dataset.float = '';
        for (const child of el.children) seek(child);
      };
      for (const layer of document.querySelectorAll(LAYERS)) seek(layer);
    };

    // At most once a frame. A still pattern is drawn again only when the window is sized;
    // a moving one is drawn by its own loop.
    let request = 0;
    let redraw = false;
    const again = (draw: boolean) => {
      redraw ||= draw;
      cancelAnimationFrame(request);
      request = requestAnimationFrame(() => {
        mark();
        if (redraw && !moving) paint();
        redraw = false;
        settle();
      });
    };

    mark();
    paint();
    fit();

    // A moving pattern is drawn only while the app is the window in front. Behind another
    // window it stands still and costs nothing: drawing it takes a good part of a processor
    // core, which a game in front should have.
    let loop = 0;
    let last = 0;
    let drawnAt = 0;
    const step = (now: number) => {
      // A window that was hidden or held up draws no frames: the pattern goes on from where
      // it was, and does not jump ahead by the time it missed.
      clock += (Math.min(now - last, 100) / 1000) * look.speed;
      last = now;
      if (now - drawnAt >= 33) {
        drawnAt = now;
        paint();
      }
      loop = requestAnimationFrame(step);
    };
    const rest = () => {
      cancelAnimationFrame(loop);
      loop = 0;
    };
    /** Starts or stops the loop by whether the window is in front (focus in a game's frame counts). */
    const front = () => {
      if (!moving) return;
      if (!document.hasFocus()) return rest();
      if (loop) return;
      last = performance.now();
      loop = requestAnimationFrame(step);
    };
    // After the event: focus that moves into a frame of the page leaves the window, then is in the document again.
    const turned = () => setTimeout(front);
    if (moving) {
      window.addEventListener('focus', turned);
      window.addEventListener('blur', turned);
      front();
    }

    // Marked as soon as the page changes, before it is next drawn: a panel that has just
    // appeared is never shown solid for a frame.
    const changed = new MutationObserver(() => {
      mark();
      again(false);
    });
    changed.observe(host, { childList: true, subtree: true });
    const resized = () => again(true);
    window.addEventListener('resize', resized);

    return () => {
      gone = true;
      cancelAnimationFrame(request);
      rest();
      window.removeEventListener('focus', turned);
      window.removeEventListener('blur', turned);
      clearTimeout(resting);
      changed.disconnect();
      window.removeEventListener('resize', resized);
      probe.remove();
      clear(host);
      store.report = null;
      for (const el of document.querySelectorAll<HTMLElement>('[data-float]')) delete el.dataset.float;
    };
  });
</script>

<canvas bind:this={canvas}></canvas>

<style>
  canvas {
    position: fixed;
    inset: 0;
    z-index: -1;
    width: 100vw;
    height: 100vh;
  }
  /* The app's window and top bar let the pattern through; a panel shows it blurred and
     dimmed by the chosen share of the base. Said here for the whole page, so these outrank
     each piece's own styles. */
  :global(html.patterned #app > .window),
  :global(html.patterned #app > .window > header.bar) {
    background: transparent !important;
  }
  /* In what is see-through the steps are veils (patternColors.ts), handed on here and not set on
     each piece: the panels, the boxes over the page, and the group icons. */
  :global(html.patterned #app [data-panel]),
  :global(html.patterned #app [data-float]),
  :global(html.patterned #app main > .rail .groups) {
    --c-surface: var(--v-surface);
    --c-overlay: var(--v-overlay);
    --c-hl-low: var(--v-hl-low);
    --c-hl-med: var(--v-hl-med);
    --c-hl-high: var(--v-hl-high);
    --border: var(--v-border);
  }
  :global(html.patterned #app [data-panel]),
  :global(html.patterned #app [data-float]) {
    background: var(--panel-dim, transparent) !important;
  }
  :global(html.patterned.live-blur #app [data-panel]),
  :global(html.patterned.live-blur #app [data-float]),
  :global(html.patterned.live-blur #app .rail .group:not(.add) .tile) {
    backdrop-filter: blur(var(--blur));
  }
  /* A widget is a small panel of its own, wherever it is: over the chat and the stage (it
     floats beside their panel, not in it) and in the Studio's widget panels. It blurs what
     is under it by the panels' setting and is dimmed a little more, far less than a panel
     is, so it reads as one. With no blur there is nothing to hide what is under it, and
     with Solid widgets on it is left as it was: filled over the chat, dimmed as a panel
     again in a panel. */
  :global(html.patterned.live-blur:not(.solid-widgets) #app section.widget),
  :global(html.patterned.live-blur:not(.solid-widgets) #app section.failed) {
    --c-surface: var(--v-surface);
    --c-overlay: var(--v-overlay);
    --c-hl-low: var(--v-hl-low);
    --c-hl-med: var(--v-hl-med);
    --c-hl-high: var(--v-hl-high);
    --border: var(--v-border);
    background: color-mix(in srgb, var(--panel-dim, transparent) 40%, transparent) !important;
    backdrop-filter: blur(var(--blur));
  }
  :global(html.patterned.solid-widgets #app [data-panel] section.widget),
  :global(html.patterned.solid-widgets #app [data-panel] section.failed),
  :global(html.patterned:not(.live-blur) #app [data-panel] section.widget),
  :global(html.patterned:not(.live-blur) #app [data-panel] section.failed) {
    background: var(--panel-dim, transparent) !important;
  }
  :global(html.patterned.live-blur.solid-widgets #app [data-panel] section.widget),
  :global(html.patterned.live-blur.solid-widgets #app [data-panel] section.failed) {
    backdrop-filter: blur(var(--blur));
  }
  /* A plugin's game shown as a panel covers the middle of the window, panels and widgets
     and all: they would show through it, dimmed twice, so they are not drawn while it is up. */
  :global(html.patterned #app main > .center:has(> .game.as-panel:not(.away)) > :not(.game)) {
    visibility: hidden;
  }
  /* The Studio's second widget panel lies behind the preview, which in the app is solid and
     hides it. Behind a see-through preview it would show through and dim that part twice,
     so it is there only while the preview is put away (the app marks it inert otherwise).
     It goes once the preview has come back down over it (the app's 260ms). */
  :global(html.patterned #app .studio > .top > .spare[inert]) {
    visibility: hidden;
    transition: visibility 0s 260ms;
  }
  /* As the Studio closes, the chat comes back down over the preview. The chat is see-through
     here, so the preview would show through it until the Studio is taken away, and then be
     gone at once: it fades out over the same time instead. The Studio is closing while its
     deck is on its way out, which the app marks inert. */
  :global(html.patterned #app .studio:has(> .deck[inert]) > .top > .program) {
    opacity: 0;
    transition: opacity 260ms ease-out;
  }
  /* A group's icon is a small panel on the pattern: see-through the same way, with the
     app's own fill for under the pointer or chosen laid over it. */
  :global(html.patterned #app .rail .group:not(.add) .tile) {
    background: linear-gradient(var(--tile-veil, transparent), var(--tile-veil, transparent)), var(--panel-dim, transparent) !important;
  }
  :global(html.patterned #app .rail .group:hover .tile),
  :global(html.patterned #app .rail .group.selected .tile) {
    --tile-veil: var(--c-overlay);
  }
</style>
