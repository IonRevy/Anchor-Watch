<script lang="ts">
  /**
   * The sound board in the main window: the call panel's button opens it as a grid of
   * buttons floating over that panel, as wide as it. It is always there, so it also plays friends' bites when
   * they play them (unless muted) with a toast, fetches friends' new bites ahead so their
   * plays start at once, and takes audio files dropped on the window to make a button.
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { introHeard, introMissed, introOff, joinWaits } from '../../lib/alerts';
  import SoundEditor, { type EditorSource } from './SoundEditor.svelte';
  import SoundGrid from './SoundGrid.svelte';
  import { sounding } from '../../lib/sounding.svelte';
  import { iconSticker } from '../../lib/stickers.svelte';
  import {
    FriendGate,
    friendBiteBytes,
    friendKey,
    friendLevel,
    friendSounds,
    isMuted,
    loadFriend,
    onAudioDrop,
    onNodeEvent,
    onSoundsChanged,
    player,
    setSoundMute,
    soundBoard,
    type BoardView,
    type FriendBoard,
    type NodeEvent,
    type OwnBite,
  } from '../../lib/sounds';

  interface Toast {
    key: number;
    who: string;
    icon: string;
    name: string;
    node: string;
    id: string;
    age: number;
  }

  /** A friend's bite that would not load is tried again after this long. */
  const RETRY_MS = 30_000;
  const TOAST_MS = 4000;

  // Opened from the call widget's sound board button (a pop-up in the main window).
  let { open = $bindable(false), anchor }: { open?: boolean; /** The call panel: the board floats over it. */ anchor?: HTMLElement } = $props();
  /** Where the panel goes: over the call panel, as wide as it. */
  let place = $state<{ left: number; width: number; bottom: number; top: number } | null>(null);

  $effect(() => {
    const el = anchor;
    if (!open || !el) {
      place = null;
      return;
    }
    const read = () => {
      const r = el.getBoundingClientRect();
      place = { left: r.left, width: r.width, bottom: window.innerHeight - r.top + 8, top: 44 };
    };
    read();
    const watch = new ResizeObserver(read);
    watch.observe(el);
    window.addEventListener('resize', read);
    return () => {
      watch.disconnect();
      window.removeEventListener('resize', read);
    };
  });
  let board = $state<BoardView | null>(null);
  let friends = $state<FriendBoard[]>([]);
  let editor = $state<EditorSource | null>(null);
  let dragging = $state(false);
  let toasts = $state<Toast[]>([]);
  let saved = $state('');
  const gate = new FriendGate();
  /** The voice channel each friend was in when a button of theirs last started here. */
  const playedIn = new Map<string, string>();

  // A friend who leaves the voice channel they played a button in takes it with them.
  $effect(() => {
    void app.social;
    for (const [from, room] of playedIn) {
      if (app.person(from)?.voice === room) continue;
      playedIn.delete(from);
      player.stopAll(from);
    }
  });
  const failed = new Map<string, number>();
  let toastKey = 0;

  let destroyed = false;
  const unlisten: (() => void)[] = [];
  const keep = (off: () => void) => (destroyed ? off() : unlisten.push(off));
  const timers = new Set<ReturnType<typeof setTimeout>>();
  const later = (ms: number, run: () => void) => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      run();
    }, ms);
    timers.add(timer);
  };

  async function refreshBoard() {
    try {
      board = await soundBoard();
    } catch (e) {
      console.warn('sound board:', e);
    }
  }

  let fetchingFriends: Promise<void> | null = null;
  let friendsAgain = false;

  /** Friends' boards, asked for again if something changed while asking. */
  function refreshFriends(): Promise<void> {
    if (fetchingFriends) {
      friendsAgain = true;
      return fetchingFriends;
    }
    fetchingFriends = (async () => {
      try {
        do {
          friendsAgain = false;
          friends = await friendSounds();
        } while (friendsAgain);
      } catch (e) {
        console.warn('sound board: friends', e);
      } finally {
        fetchingFriends = null;
      }
      void prefetch();
    })();
    return fetchingFriends;
  }

  let prefetching = false;

  /** Fetches and decodes friends' bites before they are played, one at a time. */
  async function prefetch() {
    if (prefetching) return;
    prefetching = true;
    try {
      for (const friend of friends) {
        if (!friend.online) continue;
        for (const sound of friend.sounds) {
          const key = friendKey(friend.node, sound);
          if (sound.muted || player.has(key) || performance.now() - (failed.get(key) ?? -Infinity) < RETRY_MS) continue;
          // Its picture too, so it is there when the button is played.
          sounding.friend(friend.node, sound);
          try {
            await loadFriend(friend.node, sound);
          } catch (e) {
            failed.set(key, performance.now());
            console.warn(`sound board: could not fetch ${friend.name}'s ${sound.name}`, e);
          }
          if (destroyed) return;
        }
      }
    } finally {
      prefetching = false;
    }
  }

  function findCard(from: string, id: string, age: number) {
    const friend = friends.find((f) => f.node === from);
    const lower = id.toLowerCase();
    return { friend, card: friend?.sounds.find((s) => s.id.toLowerCase() === lower && s.age === age) };
  }

  /**
   * A friend's intro (they joined a voice channel). It is not heard from someone whose
   * intro was switched off here. Heard, it stands in for the join sound; if it does not
   * play after all, the join sound that waited for it does.
   */
  async function hearIntro(from: string, id: string, age: number) {
    if (introOff(from)) return;
    const held = joinWaits(from);
    introHeard(from);
    if (!(await hear(from, id, age))) introMissed(from, held);
  }

  /** A friend played a bite: play it here unless it is muted or too much is playing. Whether it plays. */
  async function hear(from: string, id: string, age: number): Promise<boolean> {
    if (isMuted(board?.mutes ?? [], from, id, age)) return false;
    if (!gate.allow(from) || player.busy) return false;
    let { friend, card } = findCard(from, id, age);
    if (!card) {
      // A button made since the last status: their board says what it is.
      await refreshFriends();
      ({ friend, card } = findCard(from, id, age));
    }
    if (card?.muted) return false;
    try {
      const buffer = card ? await loadFriend(from, card) : await player.load(`friend/${from}/${id}/${age}`, () => friendBiteBytes(from, id, age, null));
      // While it plays, its icon stands in for their picture in the voice channel's list.
      const shown = card;
      const done = sounding.started(from, shown?.icon ?? '', () => (shown ? sounding.friend(from, shown) : null));
      if (!player.play(buffer, (card?.gain ?? 1) * friendLevel(from, id), { onended: done, owner: from, inCall: true })) return done(), false;
      const room = app.person(from)?.voice;
      if (room) playedIn.set(from, room);
      else playedIn.delete(from);
      // The toast is text: a sticker icon shows as the speaker there.
      const icon = card?.icon && iconSticker(card.icon) === null ? card.icon : '🔊';
      toast({ who: friend?.name ?? 'A friend', icon, name: card?.name ?? id, node: from, id, age });
      return true;
    } catch (e) {
      console.warn(`sound board: could not play ${id} from ${friend?.name ?? from}`, e);
      return false;
    }
  }

  function toast(t: Omit<Toast, 'key'>) {
    const key = ++toastKey;
    toasts = [...toasts.slice(-2), { ...t, key }];
    later(TOAST_MS, () => (toasts = toasts.filter((x) => x.key !== key)));
  }

  async function muteFromToast(t: Toast) {
    toasts = toasts.filter((x) => x.key !== t.key);
    try {
      await setSoundMute(t.node, t.id, t.age, true);
      toast({ ...t, who: '', name: `Muted ${t.who}'s ${t.name}` });
    } catch (e) {
      console.warn('sound board: mute', e);
    }
  }

  function onNode(event: NodeEvent) {
    if (event.type === 'members') void refreshFriends();
    else if (event.type === 'sound') void (event.intro ? hearIntro(event.from, event.id, event.age) : hear(event.from, event.id, event.age));
  }

  onMount(() => {
    void refreshBoard();
    void refreshFriends();
    void onSoundsChanged(() => {
      void refreshBoard();
      void refreshFriends();
    }).then(keep);
    void onNodeEvent(onNode).then(keep);
    void onAudioDrop({
      over: (active, audio) => (dragging = active && audio && open),
      drop: (file) => {
        // Only while the board is open: otherwise a dropped file goes to the chat.
        if (!file || !open) return;
        editor = { kind: 'file', file };
        open = true;
      },
    }).then(keep);
    // Friends' boards also change without an event when a friend comes back.
    const poll = setInterval(() => void refreshFriends(), 15_000);
    keep(() => clearInterval(poll));
  });

  onDestroy(() => {
    destroyed = true;
    unlisten.forEach((off) => off());
    timers.forEach((t) => clearTimeout(t));
  });

  function editorClosed(bite: OwnBite | null) {
    editor = null;
    if (bite) {
      saved = `Saved ${bite.name}.`;
      later(4000, () => (saved = ''));
    }
  }

  let panel: HTMLDivElement | undefined = $state();

  /** A press outside the board closes it (not the editor: what is being made would be lost). */
  function onpointerdown(e: PointerEvent) {
    if (!open || editor || !panel) return;
    const at = e.target as Element | null;
    if (!at || panel.contains(at) || at.closest('[data-sound-toggle]')) return;
    open = false;
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && open && !editor) open = false;
  }
</script>

<svelte:window {onkeydown} {onpointerdown} />

{#if open}
  <div
    class="panel"
    class:editing={!!editor}
    bind:this={panel}
    role="dialog"
    aria-label="Sound board"
    style:left={place ? `${place.left}px` : null}
    style:width={place ? `${place.width}px` : null}
    style:bottom={place ? `${place.bottom}px` : null}
    style:max-height={place ? `calc(100vh - ${place.bottom + place.top}px)` : null}
  >
    {#if editor}
      {#key editor}
        <SoundEditor source={editor} onclose={editorClosed} />
      {/key}
    {:else}
      <SoundGrid onedit={(source) => (editor = source)} />
    {/if}
    {#if saved}
      <p class="saved" role="status">{saved}</p>
    {/if}
  </div>
{/if}

<div class="toasts" aria-live="polite">
  {#each toasts as t (t.key)}
    <div class="toast">
      {#if t.who}
        <span><strong>{t.who}</strong> played {t.icon} {t.name}</span>
        <span aria-hidden="true">·</span>
        <button type="button" onclick={() => muteFromToast(t)} aria-label="Mute {t.who}'s {t.name}">Mute</button>
      {:else}
        <span>{t.name}</span>
      {/if}
    </div>
  {/each}
</div>


{#if dragging}
  <div class="drop" aria-hidden="true">Drop to make a sound button</div>
{/if}

<style>



  .panel {
    position: fixed;
    /* Without a call panel to sit on: the corner. */
    left: 24px;
    bottom: 24px;
    z-index: 950;
    width: min(420px, calc(100vw - 48px));
    max-height: calc(100vh - 84px);
    overflow: auto;
    padding: var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    box-shadow: var(--shadow);
  }
  /* The editor is fields and buttons, which sit two steps in. */
  .panel.editing {
    padding: var(--pad-2);
  }

  .saved {
    margin: var(--step) var(--step) var(--gap-sm);
    font-size: var(--fs-sm);
  }

  .toasts {
    position: fixed;
    right: 60px;
    bottom: 72px;
    z-index: 960;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: var(--btn-gap);
    pointer-events: none;
  }

  .toast {
    display: flex;
    align-items: center;
    gap: var(--btn-gap);
    max-width: min(360px, calc(100vw - 90px));
    padding: var(--btn-gap) var(--step);
    border-radius: var(--r-pill);
    background: var(--c-iris);
    color: var(--c-base);
    font-size: var(--fs-sm);
    pointer-events: auto;
  }

  .toast span:first-child {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .toast button {
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    font-weight: var(--fw-bold);
    text-decoration: underline;
    cursor: pointer;
  }

  .drop {
    position: fixed;
    inset: var(--step);
    z-index: 1000;
    display: grid;
    place-items: center;
    border: var(--border-w-2) dashed var(--c-iris);
    border-radius: var(--r-md);
    background: color-mix(in srgb, var(--c-base) 80%, transparent);
    font-size: var(--fs-lg);
    font-weight: var(--fw-bold);
    pointer-events: none;
  }
</style>
