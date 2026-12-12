<script lang="ts">
  /**
   * The canvas, over the Studio's preview: every source of the scene has a frame where
   * it is drawn. Click one to pick it (or pick it in Sources); the picked one is:
   * - moved by dragging it (Shift: along one line only; Ctrl: without snapping);
   * - sized by its corners, its shape kept, and by its edges, stretched. Shift does the
   *   other of the two (a corner stretches, an edge keeps the shape). Ctrl sizes it from
   *   its middle, so both sides move. The two can be held together;
   * - cropped by dragging a corner or an edge with Alt held: the picture stays where it
   *   is and the edge cuts into it (or gives back what was cut). That changes the
   *   source's crop effect, adding one if it has none;
   * - turned by the handle over its top: it catches at every quarter turn, and Shift
   *   turns it in steps of 15°.
   * What is dragged snaps to the canvas's edges and middle and to the other sources'
   * edges and middles, with a line shown where it caught (Settings › Studio › Canvas
   * switches that off). The arrow keys move the picked source a pixel of the canvas at
   * a time, ten with Shift. A locked source has no frame to take hold of: the pointer
   * goes through it to what is under it.
   *
   * The frame is drawn here at once; the picture follows as the program draws it.
   */
  import { studio, type Layer } from '../../lib/studioState.svelte';
  import { tidyAngle, type Place } from '../../lib/studioScene';

  /** `layers`: the scene's, top first. */
  let { layers, onmenu }: { layers: Layer[]; onmenu: (e: MouseEvent, layer: Layer) => void } = $props();

  /** The smallest a source is sized to, and how near snaps, in pixels of the screen. */
  const MIN = 12;
  const SNAP = 7;
  /** A turn this near a quarter turn is one. */
  const SNAP_ANGLE = 6;
  const HANDLES: [number, number][] = [
    [-1, -1],
    [0, -1],
    [1, -1],
    [1, 0],
    [1, 1],
    [0, 1],
    [-1, 1],
    [-1, 0],
  ];

  let holder = $state<HTMLElement>();
  let room = $state({ width: 0, height: 0 });

  $effect(() => {
    if (!holder) return;
    const watch = new ResizeObserver(() => holder && (room = { width: holder.clientWidth, height: holder.clientHeight }));
    watch.observe(holder);
    return () => watch.disconnect();
  });

  /** Where the picture is in the preview: as large as fits, in the middle. */
  const stage = $derived.by(() => {
    const { width, height } = studio.canvas;
    const scale = Math.min(room.width / width, room.height / height) || 0;
    const [w, h] = [width * scale, height * scale];
    return { left: (room.width - w) / 2, top: (room.height - h) / 2, width: w, height: h };
  });

  /** Bottom first, so the topmost is the last drawn and the first clicked. */
  const frames = $derived(
    [...layers]
      .reverse()
      .filter((l) => l.on)
      .flatMap((l) => {
        const place = studio.placeOf(l);
        return place ? [{ layer: l, place }] : [];
      }),
  );

  type Crop = { left: number; top: number; right: number; bottom: number };
  type Grab =
    | { kind: 'move'; id: number; start: Place; x: number; y: number; moved: boolean }
    | { kind: 'size'; id: number; start: Place; hx: number; hy: number }
    | { kind: 'crop'; id: number; start: Place; hx: number; hy: number; crop: Crop }
    | { kind: 'turn'; id: number; start: Place };
  let grab = $state<Grab | null>(null);
  /** Where what is dragged has caught, in pixels of the stage. */
  let guides = $state<{ x: number | null; y: number | null }>({ x: null, y: null });
  /** What it can catch on: the canvas's edges and middle, and the other sources'. */
  let lines: { x: number[]; y: number[] } = { x: [], y: [] };

  const snapping = $derived(studio.config?.snap ?? true);
  /** Turned by a whole number of quarter turns: its edges run along the canvas's. */
  const square = (degrees: number) => Math.abs(degrees / 90 - Math.round(degrees / 90)) < 1e-3;
  /** Turned on its side: its width runs down the canvas. */
  const sideways = (degrees: number) => square(degrees) && Math.abs(Math.round(degrees / 90)) % 2 === 1;

  /** Half the width and height of the box a place takes up on the stage. */
  function reach(p: Place): [number, number] {
    const a = (p.rotation * Math.PI) / 180;
    const [w, h] = [p.w * stage.width, p.h * stage.height];
    return [(Math.abs(w * Math.cos(a)) + Math.abs(h * Math.sin(a))) / 2, (Math.abs(w * Math.sin(a)) + Math.abs(h * Math.cos(a))) / 2];
  }

  function linesFor(id: number) {
    const { width: W, height: H } = stage;
    const found = { x: [0, W / 2, W], y: [0, H / 2, H] };
    for (const f of frames) {
      if (f.layer.id === id) continue;
      const [hw, hh] = reach(f.place);
      const [x, y] = [f.place.x * W, f.place.y * H];
      found.x.push(x - hw, x, x + hw);
      found.y.push(y - hh, y, y + hh);
    }
    return found;
  }

  /** The pointer, in pixels of the stage. */
  function at(e: PointerEvent): [number, number] {
    const box = holder!.getBoundingClientRect();
    return [e.clientX - box.left - stage.left, e.clientY - box.top - stage.top];
  }

  function begin(e: PointerEvent, layer: Layer, place: Place, how: 'move' | 'turn' | [number, number]) {
    if (e.button !== 0) return;
    e.stopPropagation();
    e.preventDefault();
    studio.selected = layer.id;
    const [x, y] = at(e);
    if (how === 'move') grab = { kind: 'move', id: layer.id, start: place, x, y, moved: false };
    else if (how === 'turn') grab = { kind: 'turn', id: layer.id, start: place };
    else if (e.altKey) {
      // The crop effect a drag changes: the topmost that is on.
      const has = layer.effects.find((f) => f.on && f.kind === 'crop');
      const crop = has?.kind === 'crop' ? { left: has.left, top: has.top, right: has.right, bottom: has.bottom } : { left: 0, top: 0, right: 0, bottom: 0 };
      grab = { kind: 'crop', id: layer.id, start: place, hx: how[0], hy: how[1], crop };
    } else grab = { kind: 'size', id: layer.id, start: place, hx: how[0], hy: how[1] };
    lines = linesFor(layer.id);
    window.addEventListener('pointermove', drag);
    window.addEventListener('pointerup', end);
    window.addEventListener('pointercancel', end);
    window.addEventListener('keydown', quiet);
    window.addEventListener('keyup', quiet);
  }

  function end() {
    grab = null;
    guides = { x: null, y: null };
    window.removeEventListener('pointermove', drag);
    window.removeEventListener('pointerup', end);
    window.removeEventListener('pointercancel', end);
    window.removeEventListener('keydown', quiet);
    window.removeEventListener('keyup', quiet);
  }

  /** Alt held during a drag is not Windows's key for the window's menu. */
  function quiet(e: KeyboardEvent) {
    if (e.key === 'Alt') e.preventDefault();
  }

  $effect(() => end);

  /** The nearest of `to` to any of `edges`, if one is within reach: how far to move, and the line. */
  function nearest(edges: number[], to: number[]): { by: number; line: number } | null {
    let best: { by: number; line: number } | null = null;
    for (const edge of edges) {
      for (const line of to) {
        if (Math.abs(line - edge) < Math.abs(best?.by ?? SNAP)) best = { by: line - edge, line };
      }
    }
    return best;
  }

  function drag(e: PointerEvent) {
    if (!grab || !stage.width) return;
    const [px, py] = at(e);
    const { width: W, height: H } = stage;
    const s = grab.start;
    // The start, in pixels of the stage.
    const [cx, cy, w, h] = [s.x * W, s.y * H, s.w * W, s.h * H];
    const a = (s.rotation * Math.PI) / 180;
    const [sin, cos] = [Math.sin(a), Math.cos(a)];
    if (grab.kind === 'move') {
      if (!grab.moved && Math.hypot(px - grab.x, py - grab.y) < 3) return;
      grab.moved = true;
      let [mx, my] = [px - grab.x, py - grab.y];
      // Shift: along the line it has gone furthest on.
      if (e.shiftKey) [mx, my] = Math.abs(mx) > Math.abs(my) ? [mx, 0] : [0, my];
      let [x, y] = [cx + mx, cy + my];
      const found: typeof guides = { x: null, y: null };
      if (snapping && !e.ctrlKey) {
        // Its middle, and with its edges along the canvas's, those too.
        const [hw, hh] = square(s.rotation) ? reach(s) : [0, 0];
        const fx = nearest(hw ? [x, x - hw, x + hw] : [x], lines.x);
        const fy = nearest(hh ? [y, y - hh, y + hh] : [y], lines.y);
        x += fx?.by ?? 0;
        y += fy?.by ?? 0;
        [found.x, found.y] = [fx?.line ?? null, fy?.line ?? null];
      }
      guides = found;
      studio.place(grab.id, { ...s, x: x / W, y: y / H });
    } else if (grab.kind === 'size') {
      const { hx, hy } = grab;
      // Ctrl: from its middle. Shift: a corner stretches, an edge keeps the shape.
      const middle = e.ctrlKey;
      const keep = hx && hy ? !e.shiftKey : e.shiftKey;
      const span = middle ? 2 : 1;
      // The point that stays where it is: the one across from the handle, or the middle.
      const [ax, ay] = middle ? [0, 0] : [-hx * (w / 2), -hy * (h / 2)];
      const [wx, wy] = [cx + ax * cos - ay * sin, cy + ax * sin + ay * cos];
      // The pointer from there, in the source's own unturned frame.
      const [dx, dy] = [(px - wx) * cos + (py - wy) * sin, -(px - wx) * sin + (py - wy) * cos];
      let nw = hx ? Math.max(MIN, dx * hx * span) : w;
      let nh = hy ? Math.max(MIN, dy * hy * span) : h;
      if (keep) {
        const scale = hx && hy ? Math.max(nw / w, nh / h) : hx ? nw / w : nh / h;
        [nw, nh] = [w * scale, h * scale];
      }
      const middleOf = (nw: number, nh: number) => {
        const [mx, my] = middle ? [0, 0] : [hx * (nw / 2), hy * (nh / 2)];
        return [wx + mx * cos - my * sin, wy + mx * sin + my * cos];
      };
      const found: typeof guides = { x: null, y: null };
      if (snapping && square(s.rotation)) {
        // The way the handle goes on the screen, and the size across and down it.
        const [sx, sy] = [Math.round(hx * cos - hy * sin), Math.round(hx * sin + hy * cos)];
        const turned = sideways(s.rotation);
        let [ew, eh] = turned ? [nh, nw] : [nw, nh];
        const [mx, my] = middleOf(nw, nh);
        let fx = sx ? nearest([mx + (sx * ew) / 2], lines.x) : null;
        let fy = sy ? nearest([my + (sy * eh) / 2], lines.y) : null;
        if (keep) {
          // One edge catches and the other follows the shape: the nearer of the two.
          if (fx && fy) {
            if (Math.abs(fx.by) <= Math.abs(fy.by)) fy = null;
            else fx = null;
          }
          const scale = fx ? (ew + fx.by * sx * span) / ew : fy ? (eh + fy.by * sy * span) / eh : 1;
          [nw, nh] = [Math.max(MIN, nw * scale), Math.max(MIN, nh * scale)];
        } else {
          ew = Math.max(MIN, ew + (fx?.by ?? 0) * sx * span);
          eh = Math.max(MIN, eh + (fy?.by ?? 0) * sy * span);
          [nw, nh] = turned ? [eh, ew] : [ew, eh];
        }
        [found.x, found.y] = [fx?.line ?? null, fy?.line ?? null];
      }
      guides = found;
      const [mx, my] = middleOf(nw, nh);
      studio.place(grab.id, { ...s, x: mx / W, y: my / H, w: nw / W, h: nh / H });
    } else if (grab.kind === 'crop') {
      const { hx, hy, crop } = grab;
      // The pointer from the source's middle as it was, in its own unturned frame.
      let [lx, ly] = [(px - cx) * cos + (py - cy) * sin, -(px - cx) * sin + (py - cy) * cos];
      const found: typeof guides = { x: null, y: null };
      if (snapping && square(s.rotation)) {
        // Where each dragged edge is on the screen: across it, or down it when on its side.
        const turned = sideways(s.rotation);
        if (hx) {
          const f = turned ? nearest([cy + lx * sin], lines.y) : nearest([cx + lx * cos], lines.x);
          if (f) lx += f.by * (turned ? sin : cos);
          found[turned ? 'y' : 'x'] = f?.line ?? null;
        }
        if (hy) {
          const f = turned ? nearest([cx - ly * sin], lines.x) : nearest([cy + ly * cos], lines.y);
          if (f) ly += f.by * (turned ? -sin : cos);
          found[turned ? 'x' : 'y'] = f?.line ?? null;
        }
      }
      guides = found;
      const next = { ...crop };
      const cut = (near: 'left' | 'top', far: 'right' | 'bottom', handle: number, at: number, size: number, flipped: boolean) => {
        // The whole of what the crop is given, at the size it is drawn.
        const full = size / Math.max(0.002, 1 - crop[near] - crop[far]);
        // Mirrored, the edge under the handle is the picture's other one.
        const [side, other] = handle < 0 !== flipped ? [near, far] : [far, near];
        const more = (handle > 0 ? size / 2 - at : at + size / 2) / full;
        next[side] = Math.min(Math.max(0, 1 - crop[other] - MIN / full), Math.max(0, crop[side] + more));
      };
      if (hx) cut('left', 'right', hx, lx, w, s.flipH);
      if (hy) cut('top', 'bottom', hy, ly, h, s.flipV);
      studio.cropLayer(grab.id, next);
    } else {
      let angle = (Math.atan2(py - cy, px - cx) * 180) / Math.PI + 90;
      if (e.shiftKey) angle = Math.round(angle / 15) * 15;
      else {
        const quarter = Math.round(angle / 90) * 90;
        if (Math.abs(angle - quarter) < SNAP_ANGLE) angle = quarter;
      }
      studio.place(grab.id, { ...s, rotation: tidyAngle(angle) });
    }
  }

  function nudge(e: KeyboardEvent, layer: Layer, place: Place) {
    const by = e.shiftKey ? 10 : 1;
    const step: Record<string, [number, number]> = { ArrowLeft: [-by, 0], ArrowRight: [by, 0], ArrowUp: [0, -by], ArrowDown: [0, by] };
    const move = step[e.key];
    if (!move || layer.locked) return;
    e.preventDefault();
    studio.place(layer.id, { ...place, x: place.x + move[0] / studio.canvas.width, y: place.y + move[1] / studio.canvas.height });
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="holder" bind:this={holder} onpointerdown={() => (studio.selected = null)}>
  <div class="stage" style:left="{stage.left}px" style:top="{stage.top}px" style:width="{stage.width}px" style:height="{stage.height}px">
    {#each frames as { layer, place } (layer.id)}
      {@const picked = studio.selected === layer.id}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div
        class="frame"
        class:picked
        class:dragging={grab?.id === layer.id}
        class:locked={layer.locked}
        role="group"
        aria-label="The source's place on the canvas"
        tabindex={layer.locked ? -1 : 0}
        style:left="{(place.x - place.w / 2) * 100}%"
        style:top="{(place.y - place.h / 2) * 100}%"
        style:width="{place.w * 100}%"
        style:height="{place.h * 100}%"
        style:transform="rotate({place.rotation}deg)"
        onpointerdown={(e) => begin(e, layer, place, 'move')}
        onkeydown={(e) => nudge(e, layer, place)}
        onfocus={() => (studio.selected = layer.id)}
        oncontextmenu={(e) => ((studio.selected = layer.id), onmenu(e, layer))}
      >
        {#if picked && !layer.locked}
          <span class="stem"></span>
          <span class="handle turn" onpointerdown={(e) => begin(e, layer, place, 'turn')}></span>
          {#each HANDLES as [hx, hy] (`${hx},${hy}`)}
            <span class="handle" class:edge={!hx || !hy} style:left="{(hx + 1) * 50}%" style:top="{(hy + 1) * 50}%" onpointerdown={(e) => begin(e, layer, place, [hx, hy])}></span>
          {/each}
        {/if}
      </div>
    {/each}
    {#if guides.x !== null}<span class="guide down" style:left="{guides.x}px"></span>{/if}
    {#if guides.y !== null}<span class="guide across" style:top="{guides.y}px"></span>{/if}
  </div>
</div>

<style>
  /* Not clipped here: a source may reach past the canvas, and its handles sit on its
     edges. What it is in clips it. */
  .holder {
    position: absolute;
    inset: 0;
    touch-action: none;
  }
  .stage {
    position: absolute;
  }
  .frame {
    position: absolute;
    box-sizing: border-box;
    outline: 1px solid transparent;
    cursor: move;
  }
  .frame.locked {
    pointer-events: none;
  }
  .frame:hover {
    outline-color: color-mix(in srgb, var(--c-iris) 55%, transparent);
  }
  .frame:focus {
    outline-color: var(--c-iris);
  }
  .frame.picked {
    outline: var(--border-w-2) solid var(--c-iris);
  }
  .handle {
    --size: 11px;
    position: absolute;
    width: var(--size);
    height: var(--size);
    margin: calc(var(--size) / -2) 0 0 calc(var(--size) / -2);
    border: var(--border-w-2) solid var(--c-iris);
    border-radius: 2px;
    background: var(--c-base);
    cursor: pointer;
  }
  .handle.edge {
    --size: 9px;
  }
  /* The handle that turns it: over the middle of the top edge, on a stem. */
  .turn {
    left: 50%;
    top: -26px;
    border-radius: 50%;
    cursor: grab;
  }
  .dragging .turn {
    cursor: grabbing;
  }
  /* Where what is dragged has caught. */
  .guide {
    position: absolute;
    background: var(--c-love);
    pointer-events: none;
  }
  .guide.down {
    top: 0;
    bottom: 0;
    width: 1px;
    margin-left: -0.5px;
  }
  .guide.across {
    left: 0;
    right: 0;
    height: 1px;
    margin-top: -0.5px;
  }
  .stem {
    position: absolute;
    left: 50%;
    top: -22px;
    width: 2px;
    height: 22px;
    margin-left: -1px;
    background: var(--c-iris);
    pointer-events: none;
  }
</style>
