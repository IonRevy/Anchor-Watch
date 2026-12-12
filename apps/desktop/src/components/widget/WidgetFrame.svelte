<script lang="ts">
  // The app's widget, over the chat and the call's stage: every widget there is one of
  // these, a plugin's and the app's own (the game share's) alike. The box, the line at its
  // top and the tab it becomes when made smaller are the app's; a layout says what the top
  // line shows (its `head`: a picture or a glyph, a title, a note) and draws what is under it.
  //
  // Whole: the head (picture, title over note, the button that makes it smaller), then the
  // layout's mode for now. A head that names an element to go `beside` its picture has the
  // picture at the left, as tall as the title, the note and that element to its right. Smaller: one thin line, which `WidgetLayer` puts at the top
  // beside the other tabs: the picture, the title and note, the row the head names for the
  // tab (a control or two worth keeping at hand), and the button that makes it whole again.
  //
  // Both are put together here as elements like the layout's own and drawn by the same
  // `WidgetNode`, so they look and behave as the rest of the widget does.
  import type { Snippet } from 'svelte';
  import WidgetNode from './WidgetNode.svelte';
  import { iconSvg } from '../../lib/icons';
  import { children, fill, mode, type Element, type Scope, type WidgetBundle } from '../../lib/widget/layout';

  let {
    bundle,
    scope,
    name,
    small,
    onfold,
    onaction,
    resources = {},
    now = 0,
    version = 0,
    draw = () => [],
    notes,
  }: {
    bundle: WidgetBundle;
    scope: Scope;
    /** What the widget is called: read to screen readers, and its title when the layout has no head. */
    name: string;
    small: boolean;
    onfold: () => void;
    onaction: (action: string, value: unknown) => void;
    resources?: Record<string, string>;
    now?: number;
    version?: number;
    draw?: (name: string, w: number, h: number) => unknown[];
    /** Lines under the widget (what went wrong, what was just done). */
    notes?: Snippet;
  } = $props();

  const FOLD = 'aw:fold';
  const head = $derived(bundle.layout.head);
  /** The layout's glyphs and pictures, with the app's two for making it smaller and whole. */
  const drawn = $derived<WidgetBundle>({ ...bundle, glyphs: { ...bundle.glyphs, 'aw:smaller': iconSvg('chevron-up'), 'aw:bigger': iconSvg('chevron-down') } });

  /** What the head reads now, as state the head's own elements read. */
  const shown = $derived.by<Scope>(() => {
    const title = (head ? fill(scope, head.title) : name).trim() || head?.empty || name;
    const note = head?.note ? fill(scope, head.note).trim() : '';
    return { ...scope, state: { ...scope.state, aw_title: title, aw_note: note, aw_line: note ? `${title} · ${note}` : title } };
  });

  /** The elements to draw: the layout's, with the head (or the tab) the app adds. */
  const tree = $derived.by(() => {
    const kids = new Map(children(bundle.layout));
    // The live bubble is in the icon's place: a widget that has one has no icon.
    const live: Element[] = head?.live ? [{ id: 'aw:live', kind: 'dot', tone: 'love', enabled: head.live, label: 'Live' }] : [];
    const icon = (size: 'small' | 'normal', tall = false): Element[] =>
      // A picture that is read (a cover) takes no room while there is none.
      head?.picture ? [{ id: 'aw:icon', kind: 'picture', when: head.picture.startsWith('{') ? head.picture : undefined, source: head.picture, size, round: 'small', tall }] : head?.glyph ? [{ id: 'aw:icon', kind: 'glyph', glyph: head.glyph, tone: head.tone }] : live;
    if (small) {
      const row = head?.tab ? bundle.layout.element.find((e) => e.id === head.tab) : undefined;
      kids.set('aw:tab', [
        ...icon('small'),
        { id: 'aw:line', kind: 'text', text: '{aw_line}', lines: 1, grow: 1 },
        ...(row ? [row] : []),
        { id: 'aw:bigger', kind: 'button', look: 'glyph', glyph: 'aw:bigger', label: 'Bigger', tone: 'subtle', action: FOLD },
      ]);
      return { kids, root: { id: 'aw:tab', kind: 'row', gap: 1, align: 'center' } satisfies Element };
    }
    const body = bundle.layout.element.find((e) => e.id === mode(bundle.layout, scope));
    const tools = head?.tools ? bundle.layout.element.find((e) => e.id === head.tools) : undefined;
    kids.set('aw:titled', [
      { id: 'aw:title', kind: 'text', text: '{aw_title}', weight: 'bold', lines: 1 },
    ]);
    kids.set('aw:about', [
      { id: 'aw:titled', kind: 'row', gap: 1, align: 'center' },
      { id: 'aw:note', kind: 'text', when: '{aw_note}', text: '{aw_note}', tone: 'subtle', size: 'small', lines: 1 },
    ]);
    const beside = head?.beside ? bundle.layout.element.find((e) => e.id === head.beside) : undefined;
    kids.set('aw:head', [
      ...(beside ? [] : icon('normal')),
      { id: 'aw:about', kind: 'column', grow: 1, align: 'start' },
      ...(tools ? [tools] : []),
      { id: 'aw:smaller', kind: 'button', look: 'glyph', glyph: 'aw:smaller', label: 'Smaller', tone: 'subtle', action: FOLD },
    ]);
    // A layout with nothing under its top line (a web page's: the page is not the layout's) has no body.
    const filled = body && (kids.get(body.id)?.length ?? 0) > 0;
    const top: Element = { id: 'aw:head', kind: 'row', gap: 2, align: 'center' };
    if (beside) {
      // The picture at the left, as tall as the top line and what is beside it together.
      kids.set('aw:side', [top, beside]);
      kids.set('aw:top', [...icon('normal', true), { id: 'aw:side', kind: 'column', gap: 1, grow: 1, align: 'stretch' }]);
    }
    kids.set('aw:whole', [beside ? { id: 'aw:top', kind: 'row', gap: 2, align: 'center' } : top, ...(filled ? [body] : [])]);
    return { kids, root: { id: 'aw:whole', kind: 'column', gap: 1, align: 'stretch' } satisfies Element };
  });

  function act(action: string, value: unknown) {
    if (action === FOLD) onfold();
    else onaction(action, value);
  }
</script>

<section class="widget" aria-label={name}>
  <WidgetNode el={tree.root} kids={tree.kids} scope={shown} bundle={drawn} {resources} {now} {version} {draw} onaction={act} />
  {@render notes?.()}
</section>

<style>
  .widget {
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    box-shadow: var(--shadow);
    pointer-events: auto;
    user-select: none;
    min-width: 0;
    /* Never taller than the panel it floats over (`WidgetLayer` says how much room there
       is): what is long in it, a list, scrolls inside. */
    display: flex;
    flex-direction: column;
    max-height: var(--widget-room, none);
    overflow: hidden;
  }
</style>
