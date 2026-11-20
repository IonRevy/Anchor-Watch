// Putting the rows of a list in order by dragging a row's grip onto another row.
//
// The grip gets `use:grip`; every row of the list carries `data-reorder` (the list's
// name) and `data-id`. While a grip is dragged, the row under the pointer is where the
// dragged row is asked to go (`onmove`), again and again as the pointer moves, so the
// list follows it. The dragged row carries `data-dragging` for its look.
//
// The pointer is followed on the window, not captured by the grip: the list moves its
// rows about as it is reordered, and a moved element lets a captured pointer go.

export interface Grip {
  /** The list's name: rows of other lists are not places to go. */
  list: string;
  id: number | string;
  /** The dragged row is over the row `onto`: put it where that row is. */
  onmove: (onto: string) => void;
}

/** How far the pointer goes before it is a drag. */
const SLOP = 4;

export function grip(node: HTMLElement, given: Grip) {
  let options = given;
  let from: { x: number; y: number; moved: boolean } | null = null;

  const row = () => node.closest<HTMLElement>(`[data-reorder="${options.list}"]`);

  function move(e: PointerEvent) {
    if (!from) return;
    if (!from.moved && Math.hypot(e.clientX - from.x, e.clientY - from.y) < SLOP) return;
    if (!from.moved) {
      from.moved = true;
      row()?.setAttribute('data-dragging', '');
    }
    const over = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>(`[data-reorder="${options.list}"]`);
    const onto = over?.dataset.id;
    if (onto !== undefined && onto !== String(options.id)) options.onmove(onto);
  }

  function end() {
    from = null;
    document.querySelectorAll(`[data-reorder="${options.list}"][data-dragging]`).forEach((r) => r.removeAttribute('data-dragging'));
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', end);
    window.removeEventListener('pointercancel', end);
  }

  function down(e: PointerEvent) {
    if (e.button !== 0) return;
    e.preventDefault();
    from = { x: e.clientX, y: e.clientY, moved: false };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', end);
    window.addEventListener('pointercancel', end);
  }

  node.addEventListener('pointerdown', down);
  return {
    update(next: Grip) {
      options = next;
    },
    destroy() {
      node.removeEventListener('pointerdown', down);
      end();
    },
  };
}

/** `list` with the item `id` moved to where the item `onto` is. The same list if either is missing. */
export function moved<T extends { id: number | string }>(list: T[], id: number | string, onto: number | string): T[] {
  const from = list.findIndex((x) => String(x.id) === String(id));
  const to = list.findIndex((x) => String(x.id) === String(onto));
  if (from < 0 || to < 0 || from === to) return list;
  const next = [...list];
  next.splice(to, 0, next.splice(from, 1)[0]);
  return next;
}
