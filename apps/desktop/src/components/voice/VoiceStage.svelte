<script lang="ts">
  /**
   * A voice channel in the middle panel: the streams its people share.
   *
   * Streams on offer are thumbnails, one row for each person who shares, sized so all of
   * them fit the panel, across and down, without scrolling. The person's name lies over
   * their first stream, and a bracket under the row ties several streams of one person
   * together. Clicking a thumbnail watches it; under watched streams the rest make one
   * strip. A stream watched alone is in focus: it fills the panel, with rewind under it and
   * the strip under that, and stays so until another is chosen. Several watched streams
   * share the panel; clicking one brings it into focus, clicking it again (or choosing
   * another from the strip) puts them side by side again.
   *
   * What this PC shares is at the bottom, small: last in the strip under watched streams,
   * or in a row of its own under the others' thumbnails. View shows one live in its
   * thumbnail, as it goes out, and Stop viewing puts the still picture back: no focus,
   * no full screen, no sound. Each has a round button in its top right corner that ends
   * that stream, the others going on. While a stream is in focus they are not there.
   *
   * The stage of the channel one is in stays for the whole call (App.svelte), `shown` or
   * not: streams watched go on playing while another channel is open.
   *
   * Streams are for the people in the channel: looked at from outside (after leaving, or
   * before joining) it offers Join voice and nothing to watch.
   *
   * Who is in the channel is in the channel list on the left, not here.
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { groupMembers, onMembersChanged, Thumbnails, type MemberView } from '../../lib/group';
  import { groupOf, sharedSources, shareSources } from '../../lib/share';
  import { gameShare } from '../../lib/gameShare.svelte';
  import { gameMode } from '../../lib/gameView.svelte';
  import { displayName } from '../../lib/social';
  import { sameSource, studioChannels, studioThumbnail, type ChannelView } from '../../lib/studio';
  import { programState } from '../../lib/studioSettings';
  import Icon from '../Icon.svelte';
  import OwnView from './OwnView.svelte';
  import StreamView from './StreamView.svelte';

  let { room, shown = true }: { room: string; /** False while another channel is open over it. */ shown?: boolean } = $props();

  interface Share {
    key: string;
    streamer: string;
    channel: number;
    /** "Monitor 1". */
    channelName: string;
    /** "Eric · Monitor 1". */
    name: string;
  }

  let nodes = $state<MemberView[]>([]);
  let thumbUrls = $state<Record<string, string>>({});
  let watching = $state<string[]>([]);
  let focus = $state<string | null>(null);
  let off: (() => void) | null = null;
  const thumbs = new Thumbnails(() => (thumbUrls = thumbs.all()));
  /** What this PC shares in this call, each a channel of its own. */
  let mine = $state<ChannelView[]>([]);
  /** Their thumbnails by channel, and the version each is. */
  let mineThumbs = $state<Record<number, string>>({});
  const mineVersions = new Map<number, number>();
  /** The ones viewed live. */
  let looking = $state<number[]>([]);
  /** How often what is shared is read again, for its newer thumbnails. */
  const MINE_EVERY_MS = 5000;

  const people = $derived(app.inVoice(room));
  const joined = $derived(app.me?.voice === room);
  const dm = $derived(room.startsWith('dm/'));
  /** Said in the middle of the panel while no one shares anything; one for each visit. */
  const QUIET = [
    'No streams. Just vibes.',
    'All quiet on the streaming front.',
    'Nothing on. Someone share something embarrassing.',
    'The stage is empty. Break a leg, anyone.',
    'Dead air. The sponsors are furious.',
    'No one is sharing. The pixels have the day off.',
    'Intermission. Snacks are in your own kitchen.',
  ];
  const quiet = QUIET[Math.floor(Math.random() * QUIET.length)];

  /** What the people in this room share with its group: screens, windows and cameras alike. */
  const streams = $derived.by(() => {
    const out: Share[] = [];
    // Only for who is in the channel (the streamer's PC lets no one else in either).
    if (!joined) return out;
    for (const p of people) {
      if (p.me) continue;
      const node = nodes.find((n) => n.card.id === p.id);
      for (const c of node?.status?.channels ?? []) {
        if (c.scope !== room) continue;
        out.push({ key: `${p.id}/${c.id}`, streamer: p.id, channel: c.id, channelName: c.name, name: `${displayName(p)} · ${c.name}` });
      }
    }
    return out;
  });
  const active = $derived(streams.filter((s) => watching.includes(s.key)));
  /** The stream in focus: the only one watched, or the one chosen among several. */
  const focusOn = $derived(active.length === 1 ? active[0].key : active.some((s) => s.key === focus) ? focus : null);
  /** Each streamer with the streams of theirs not watched yet. */
  const rows = $derived(people.map((p) => ({ person: p, idle: streams.filter((s) => s.streamer === p.id && !watching.includes(s.key)) })).filter((g) => g.idle.length));
  /** Our own streams as they show here: not while a stream is in focus, nor behind another channel. */
  const mineShown = $derived(joined && shown && !focusOn ? mine : []);
  /** Under watched streams they are the strip's last group; with none watched, a row of their own. */
  const mineInStrip = $derived(active.length > 0 && mineShown.length > 0);
  /** The watched streams' area. */
  let activeW = $state(0);
  let activeH = $state(0);
  /** Watched streams across: whichever count makes the pictures largest in this area. */
  const cols = $derived.by(() => {
    const n = active.length;
    let best = 1;
    let size = 0;
    for (let c = 1; c <= n; c++) {
      const down = Math.ceil(n / c);
      const w = Math.min((activeW - (c - 1) * 9) / c, (((activeH - (down - 1) * 9) / down) * 16) / 9);
      if (w > size + 1) [best, size] = [c, w];
    }
    return best;
  });

  // The same numbers as in the styles below.
  const GAP = 12;
  const ROW_GAP = 18;
  const STRIP_GAP = 28;
  const BRACKET = 18;
  /** The box the thumbnails are in, and the panel's size. */
  let restW = $state(0);
  let restH = $state(0);
  let stageW = $state(0);
  let stageH = $state(0);
  /**
   * A thumbnail's width, so that everything on offer fits without scrolling.
   * Nothing watched: a row for each streamer, as many across as the longest row and
   * never fewer than two (one stream alone does not fill the panel), and small enough
   * for all rows to fit down the panel. Under watched streams: all of them in one strip,
   * no taller than a fifth of the panel.
   */
  const thumbW = $derived.by(() => {
    const own = mineInStrip ? mineShown.length : 0;
    if (!rows.length && !own) return 0;
    const w = restW - 48 - 2;
    const count = rows.reduce((n, g) => n + g.idle.length, 0) + own;
    if (active.length) {
      const groups = rows.length + (own ? 1 : 0);
      const gaps = (count - groups) * GAP + (groups - 1) * STRIP_GAP;
      return Math.max(40, Math.min((w - gaps) / Math.max(4, count), (stageH * 0.2 * 16) / 9));
    }
    const across = Math.max(2, ...rows.map((g) => g.idle.length));
    const brackets = rows.filter((g) => g.idle.length > 1).length;
    const down = (restH - 36 - 2 - (rows.length - 1) * ROW_GAP - brackets * BRACKET) / rows.length;
    return Math.max(40, Math.min((w - (across - 1) * GAP) / across, (down * 16) / 9));
  });
  /** Our own streams' width in their own row: small, so they are not in the way. */
  const mineW = $derived.by(() => {
    const n = mineShown.length;
    if (!n) return 0;
    return Math.max(40, Math.min(240, (stageW - 40 - 2 - (n - 1) * GAP) / n, (stageH * 0.18 * 16) / 9));
  });

  onMount(async () => {
    const load = async () => {
      nodes = (await groupMembers().catch(() => [])).filter((m) => m.online);
    };
    await load();
    const stop = await onMembersChanged(() => void load());
    // The stage may be gone by now (the listener takes a moment to set up).
    if (gone) stop();
    else off = stop;
  });

  // Pictures of what is shared are for who is in the channel; the streamer's PC gives
  // them to no one else, so no one else asks.
  $effect(() => {
    if (joined) thumbs.update(nodes);
  });

  let gone = false;
  onDestroy(() => {
    gone = true;
    off?.();
    thumbs.dispose();
    for (const url of Object.values(mineThumbs)) URL.revokeObjectURL(url);
  });

  /** Reads what this PC shares in the call again, and each stream's thumbnail when it has a newer one. */
  async function loadMine() {
    const [view, program] = await Promise.all([studioChannels(), programState()]).catch(() => [null, null] as const);
    // The Studio's program is its own channel, not a share.
    const now = view?.live ? view.channels.filter((c) => c.available && c.id !== program?.channel) : [];
    mine = now;
    if (looking.some((id) => !now.some((c) => c.id === id))) looking = looking.filter((id) => now.some((c) => c.id === id));
    for (const c of now) {
      if (!c.thumb || mineVersions.get(c.id) === c.thumb) continue;
      mineVersions.set(c.id, c.thumb);
      studioThumbnail(c.id)
        .then((blob) => {
          const old = mineThumbs[c.id];
          if (old) URL.revokeObjectURL(old);
          mineThumbs = { ...mineThumbs, [c.id]: URL.createObjectURL(blob) };
        })
        // Not taken yet: asked for again at the next look.
        .catch(() => mineVersions.delete(c.id));
    }
  }

  /** As a value of its own: `app.me` is made again with every refresh, and an effect
   *  that read it there would start over every few seconds. */
  const live = $derived(!!app.me?.live);
  // Our own streams: read when what is shared changes, and now and then while sharing.
  $effect(() => {
    void app.sharing;
    if (!joined || !live) {
      mine = [];
      looking = [];
      return;
    }
    void loadMine();
    const timer = setInterval(() => void loadMine(), MINE_EVERY_MS);
    return () => clearInterval(timer);
  });

  // Leaving the call stops every stream watched here.
  let ended = app.callsEnded;
  $effect(() => {
    if (app.callsEnded === ended) return;
    ended = app.callsEnded;
    watching = [];
    focus = null;
  });

  // A stream that is no longer offered is no longer watched.
  $effect(() => {
    const offered = new Set(streams.map((s) => s.key));
    if (watching.some((k) => !offered.has(k))) watching = watching.filter((k) => offered.has(k));
  });

  function watch(key: string) {
    if (!watching.includes(key)) watching = [...watching, key];
    // Another stream chosen: none is in focus, they share the panel.
    focus = null;
  }

  function stop(key: string) {
    watching = watching.filter((k) => k !== key);
    if (focus === key) focus = null;
  }

  function look(id: number) {
    looking = looking.includes(id) ? looking.filter((x) => x !== id) : [...looking, id];
  }

  /** Our own streams being ended now. */
  let ending = $state<number[]>([]);

  /** Ends one of our own streams; what else is shared goes on (the last one ends the share). */
  async function end(c: ChannelView) {
    const room = app.me?.voice;
    if (!room || ending.includes(c.id)) return;
    ending = [...ending, c.id];
    try {
      await shareSources(room, (await sharedSources()).filter((s) => !sameSource(s, c.source)));
      await app.refresh();
      await app.updateSharing();
      await loadMine();
    } catch (e) {
      app.fail(e instanceof Error ? e.message : String(e));
    } finally {
      ending = ending.filter((id) => id !== c.id);
    }
  }

  function onkey(e: KeyboardEvent) {
    if (e.key === 'Escape' && shown && focusOn && active.length > 1 && !document.fullscreenElement && !gameMode.on && !app.popup) focus = null;
  }
</script>

<!-- Our own streams: a still picture with View, or the live one with Stop viewing. -->
{#snippet own()}
  <div class="group" class:many={mineShown.length > 1}>
    {#each mineShown as c, i (c.id)}
      {#if looking.includes(c.id)}
        <div class="thumb live">
          <OwnView channel={c.id} source={c.source} />
          {#if i === 0}<span class="who">You</span>{/if}
          <span class="cname">{c.name}</span>
          <button class="unlook" aria-label="Stop viewing your stream {c.name}" onclick={() => look(c.id)}><Icon name="eye-off" size={18} /></button>
          <button class="end" aria-label="End your stream {c.name}" disabled={ending.includes(c.id)} onclick={() => end(c)}><Icon name="screen-share-off" size={18} /></button>
        </div>
      {:else}
        <div class="thumb">
          <button class="view" aria-label="View your stream {c.name}" onclick={() => look(c.id)}>
            {#if mineThumbs[c.id]}
              <img src={mineThumbs[c.id]} alt="" draggable="false" />
            {:else}
              <span class="blank"></span>
            {/if}
            {#if i === 0}<span class="who">You</span>{/if}
            <span class="eye"><Icon name="eye" size={30} /></span>
            <span class="cname">{c.name}</span>
          </button>
          <button class="end" aria-label="End your stream {c.name}" disabled={ending.includes(c.id)} onclick={() => end(c)}><Icon name="screen-share-off" size={18} /></button>
        </div>
      {/if}
    {/each}
  </div>
{/snippet}

<svelte:window onkeydown={onkey} />

<section class="stage" class:idle={!active.length} class:focus={!!focusOn} bind:clientWidth={stageW} bind:clientHeight={stageH}>
  {#if !joined}
    <div class="join">
      <span>{people.length ? `${people.length} in this channel` : 'No one is here yet.'}</span>
      <button class="btn primary" onclick={() => app.joinVoice(room)}>Join voice</button>
    </div>
  {/if}

  {#if active.length}
    <div class="active" style:--cols={focusOn ? 1 : cols} bind:clientWidth={activeW} bind:clientHeight={activeH}>
      {#each active as s (s.key)}
        <div class="slot" class:hidden={!!focusOn && focusOn !== s.key}>
          <StreamView
            streamer={s.streamer}
            channel={s.channel}
            name={s.name}
            poster={thumbUrls[s.key] ?? null}
            group={dm ? null : groupOf(room)}
            focused={focusOn === s.key}
            onfocus={active.length > 1 ? () => (focus = focusOn === s.key ? null : s.key) : undefined}
            onstop={() => stop(s.key)}
          />
        </div>
      {/each}
    </div>
  {/if}

  {#if rows.length || mineInStrip}
    <div class="rest" bind:clientWidth={restW} bind:clientHeight={restH}>
      <div class="groups" style:--w="{thumbW}px">
        {#each rows as g (g.person.id)}
          <div class="group" class:many={g.idle.length > 1}>
            {#each g.idle as s, i (s.key)}
              <button class="thumb" aria-label="Watch {s.name}" onclick={() => watch(s.key)}>
                {#if thumbUrls[s.key]}
                  <img src={thumbUrls[s.key]} alt="" draggable="false" />
                {:else}
                  <span class="blank"></span>
                {/if}
                {#if i === 0}<span class="who" class:speaking={app.speaking.includes(g.person.id)}>{displayName(g.person)}</span>{/if}
                <!-- A game share's stream is played, not watched: a gamepad where the eye is. -->
                <span class="eye"><Icon name={gameShare.of(g.person.id, s.channel) ? 'gamepad' : 'eye'} size={30} /></span>
                <span class="cname">{s.channelName}</span>
              </button>
            {/each}
          </div>
        {/each}
        {#if mineInStrip}{@render own()}{/if}
      </div>
    </div>
  {:else if !active.length && joined}
    <p class="none">{quiet}</p>
  {/if}

  {#if mineShown.length && !mineInStrip}
    <div class="minebar" style:--w="{mineW}px">{@render own()}</div>
  {/if}
</section>

<style>
  .stage {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  .join {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: calc(2 * var(--step));
    padding: var(--step) calc(2 * var(--step));
    color: var(--c-subtle);
  }
  .none {
    margin: auto;
    padding: 0 24px;
    color: var(--c-muted);
    font-size: var(--fs-lg);
    text-align: center;
  }

  /* Watched streams: as large as the room left allows. */
  .active {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: repeat(var(--cols), minmax(0, 1fr));
    grid-auto-rows: minmax(0, 1fr);
    gap: var(--step);
    padding: var(--pad-1);
  }
  .slot {
    min-width: 0;
    min-height: 0;
  }
  .slot.hidden {
    display: none;
  }

  /*
   * In focus one stream has the panel, with the streams not watched in a strip under
   * its bar. Others that are watched go on playing unseen.
   */
  .stage.focus .join {
    display: none;
  }
  .stage.focus .active {
    padding: var(--pad-1);
  }

  /* Streams not watched: under the watched ones, or the whole panel when none is. */
  .rest {
    flex: none;
    display: flex;
    flex-direction: column;
    padding: calc(2 * var(--step)) var(--btn-gap) calc(2 * var(--step));
    overflow: hidden;
  }
  .stage.idle .rest {
    flex: 1;
    max-height: none;
  }
  /*
   * One row for each streamer. A thumbnail's width (--w) is worked out in the script
   * from this box's size, so everything fits and scales with the page; nothing scrolls.
   */
  .groups {
    --gap: 12px;
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: calc(2 * var(--step));
    padding: 0 calc(2 * var(--step));
    overflow: hidden;
  }
  /* Under watched streams: every streamer's row side by side, in one strip. */
  .stage:not(.idle) .groups {
    flex-direction: row;
    justify-content: center;
    gap: 28px;
  }
  /* Our own streams with none watched: one small row at the foot of the panel. */
  .minebar {
    --gap: 12px;
    flex: none;
    display: flex;
    justify-content: center;
    padding: 0 20px calc(2 * var(--step));
    overflow: hidden;
  }
  .group {
    position: relative;
    flex: none;
    display: flex;
    gap: var(--gap);
  }
  /* Several streams of one person: a bracket under them, its ends coming up beside the row. */
  .group.many {
    padding-bottom: calc(2 * var(--step));
  }
  .group.many::after {
    content: '';
    position: absolute;
    /* As far from the previews at its sides as under them (the row's padding, less its own line). */
    left: calc(var(--rule-w) - 2 * var(--step));
    right: calc(var(--rule-w) - 2 * var(--step));
    bottom: 0;
    height: 36px;
    border: var(--rule-w) solid var(--c-hl-high);
    border-top: 0;
    border-radius: 0 0 calc(var(--r-lg) + var(--rule-w)) calc(var(--r-lg) + var(--rule-w));
    pointer-events: none;
  }
  .thumb {
    position: relative;
    flex: none;
    width: var(--w);
    aspect-ratio: 16 / 9;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: #000;
    color: var(--c-text);
    overflow: hidden;
    cursor: pointer;
  }
  .thumb:hover {
    border-color: var(--c-iris);
  }
  /* One of our own, viewed live: not a button, so nothing happens on the picture. */
  .thumb.live {
    cursor: default;
  }
  .thumb.live:hover {
    border-color: var(--c-hl-med);
  }
  /* One of our own as a still picture: the picture is the button that views it. */
  .view {
    position: absolute;
    inset: 0;
    padding: 0;
    border: none;
    background: none;
    color: inherit;
    cursor: pointer;
  }
  /* Ends the stream: a round button in the top right corner, in the color of what ends things. */
  .end {
    --in: clamp(4px, calc(var(--w) * 0.07), 18px);
    --size: clamp(20px, calc(var(--w) * 0.16), 36px);
    position: absolute;
    top: var(--in);
    right: var(--in);
    display: grid;
    place-items: center;
    width: var(--size);
    aspect-ratio: 1;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: var(--c-love);
    color: var(--c-base);
    cursor: pointer;
  }
  .end:hover {
    filter: brightness(1.15);
  }
  .end:disabled {
    opacity: var(--dim);
    cursor: default;
  }
  .end :global(.icon) {
    width: 54% !important;
    height: 54% !important;
  }
  /* Stop viewing: beside it, two steps in where the thumbnail has the room. */
  .unlook {
    position: absolute;
    top: clamp(4px, calc(var(--w) * 0.07), 18px);
    right: calc(clamp(4px, calc(var(--w) * 0.07), 18px) + clamp(20px, calc(var(--w) * 0.16), 36px) + 6px);
    display: grid;
    place-items: center;
    width: clamp(20px, calc(var(--w) * 0.16), 36px);
    aspect-ratio: 1;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: var(--scrim);
    color: var(--c-text);
    cursor: pointer;
  }
  .unlook:hover {
    background: var(--c-hl-high);
  }
  .unlook :global(.icon) {
    width: 54% !important;
    height: 54% !important;
  }
  .thumb img,
  .blank {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .blank {
    background: var(--c-overlay);
  }
  /* The streamer's name, over the top of their first stream. */
  .who {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    padding: 0.4em 0.7em 1em;
    background: linear-gradient(var(--scrim), transparent);
    font-size: clamp(11px, calc(var(--w) * 0.075), 34px);
    font-weight: var(--fw-bold);
    line-height: 1.2;
    text-align: left;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* The color of the ring a profile picture gets while its owner talks. */
  .who.speaking {
    color: var(--c-foam);
  }
  .eye {
    position: absolute;
    left: 50%;
    top: 50%;
    display: grid;
    place-items: center;
    /* A sixth of the thumbnail's width, within reason. */
    width: clamp(22px, calc(var(--w) * 0.16), 68px);
    aspect-ratio: 1;
    transform: translate(-50%, -50%);
    border-radius: 50%;
    background: var(--scrim);
  }
  .eye :global(.icon) {
    width: 54% !important;
    height: 54% !important;
  }
  .thumb:hover .eye {
    background: var(--c-iris);
    color: var(--c-base);
  }
  .cname {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    padding: 1em 0.6em 0.4em;
    background: linear-gradient(transparent, var(--scrim));
    font-size: clamp(10px, calc(var(--w) * 0.06), 15px);
    text-align: center;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
