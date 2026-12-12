<script lang="ts">
  /**
   * The sound board in Settings. Your buttons first, as a grid: press one to play the
   * sound here and for every friend in your group, press the pencil at its top right to
   * edit it (right-click to delete it), and drag one onto another to rearrange them; the
   * sound board shows them in the same order. A divider, then friends' buttons, friend by
   * friend in alphabetical order, those online first and a divider before the rest: the
   * icon, the name, a volume for this PC only, Copy (for a friend online: their PC is
   * asked for the button, which becomes one of yours; one every ten seconds from each friend) and a
   * switch to hear it or not. With `adding` (in Settings), an Add button and dropping an
   * audio file anywhere on the window make a new button, and the intro is chosen: the
   * button that plays by itself when you join a voice channel.
   */
  import { onDestroy, onMount } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from './Icon.svelte';
  import Level from './Level.svelte';
  import Menu, { type MenuItem } from './Menu.svelte';
  import Select from './Select.svelte';
  import Switch from './Switch.svelte';
  import BiteIcon from './sounds/BiteIcon.svelte';
  import SoundEditor, { type EditorSource } from './sounds/SoundEditor.svelte';
  import {
    copyFriendSound,
    COPY_EVERY_MS,
    deleteSound,
    friendLevel,
    friendSounds,
    MAX_GAIN,
    MAX_IMPORT_BYTES,
    onAudioDrop,
    onSoundsChanged,
    playOwn,
    seconds,
    setFriendLevel,
    setSoundMute,
    soundBoard,
    soundCopyWaits,
    waitSeconds,
    type BoardView,
    type DroppedFile,
    type FriendBoard,
    type FriendSound,
    type OwnBite,
  } from '../lib/sounds';
  import { soundIntro } from '../lib/soundIntro.svelte';
  import { soundNames } from '../lib/soundNames.svelte';
  import { soundOrder } from '../lib/soundOrder.svelte';

  interface Props {
    /** Friends' boards, which the main window's dock keeps; asked for here without it. */
    friends?: FriendBoard[];
    /** Shows a close button. */
    onclose?: () => void;
    /** Shows an Add button and takes dropped audio files. */
    adding?: boolean;
  }

  let { friends: given, onclose, adding = false }: Props = $props();
  let dropping = $state(false);
  let fetched = $state<FriendBoard[]>([]);
  const friends = $derived(given ?? fetched);

  const MAX_PERCENT = MAX_GAIN * 100;

  const uid = `sound-board-${Math.random().toString(36).slice(2, 8)}`;
  let board = $state<BoardView | null>(null);
  let editor = $state<EditorSource | null>(null);
  let note = $state('');
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  /** Friends' levels on this PC, by `node/id`, as last set here. */
  let levels = $state<Record<string, number>>({});
  const playing = new SvelteSet<string>();

  let destroyed = false;
  const unlisten: (() => void)[] = [];
  const keep = (off: () => void) => (destroyed ? off() : unlisten.push(off));
  let noteTimer: ReturnType<typeof setTimeout> | undefined;

  const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));
  const own = $derived(soundOrder.sort(board?.bites ?? []));
  /** Friends with buttons, by name: those online, then the rest. */
  const byName = $derived([...friends].filter((f) => f.sounds.length).sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' }) || a.node.localeCompare(b.node)));
  const online = $derived(byName.filter((f) => f.online));
  const offline = $derived(byName.filter((f) => !f.online));
  /** The intro, while its button exists. */
  const intro = $derived(own.find((b) => b.id === soundIntro.id) ?? null);

  // Copies: one every ten seconds from each friend. When each may be asked again (ms), and the time.
  let copyAt = $state<Record<string, number>>({});
  let copying = $state<string | null>(null);
  let now = $state(Date.now());
  const copyWait = (node: string) => Math.max(0, Math.ceil(((copyAt[node] ?? 0) - now) / 1000));

  function say(text: string) {
    note = text;
    clearTimeout(noteTimer);
    noteTimer = setTimeout(() => (note = ''), 4000);
  }

  async function refresh() {
    try {
      board = await soundBoard();
      if (!given) fetched = await friendSounds();
    } catch (e) {
      say(`Could not load the sound board: ${errorText(e)}`);
    }
  }

  onMount(() => {
    void refresh().then(async () => {
      // Copies taken before this page opened still count.
      const waits = await soundCopyWaits(friends.map((f) => f.node)).catch(() => ({}) as Record<string, number>);
      copyAt = Object.fromEntries(Object.entries(waits).map(([node, s]) => [node, Date.now() + s * 1000]));
    });
    const tick = setInterval(() => (now = Date.now()), 1000);
    keep(() => clearInterval(tick));
    void onSoundsChanged(refresh).then(keep);
    if (adding)
      void onAudioDrop({
        over: (active, audio) => (dropping = active && audio && !editor),
        drop: (file, names) => {
          dropping = false;
          if (editor) return;
          if (file) editor = { kind: 'file', file };
          else if (names.length) say(`${names[0]} is not a sound. Use an MP3, WAV, M4A, Ogg or FLAC file.`);
        },
      }).then(keep);
  });

  function picked(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const f = input.files?.[0];
    input.value = '';
    if (!f) return;
    const file: DroppedFile = {
      name: f.name,
      read: async () => {
        if (f.size > MAX_IMPORT_BYTES) throw new Error(`${f.name} is bigger than 50 MB. A sound button keeps 15 seconds at most, so cut it shorter first.`);
        return f.arrayBuffer();
      },
    };
    editor = { kind: 'file', file };
  }

  onDestroy(() => {
    destroyed = true;
    unlisten.forEach((off) => off());
    clearTimeout(noteTimer);
  });

  async function play(bite: OwnBite) {
    try {
      const source = await playOwn(bite, () => playing.delete(bite.id));
      if (!source) return say('Four sounds are playing already.');
      playing.add(bite.id);
    } catch (e) {
      say(`Could not play ${bite.name}: ${errorText(e)}`);
    }
  }

  // Rearranging: a button dragged onto another takes its place, as the pointer goes.
  const DRAG_PX = 6;
  let drag = $state<{ id: string; x: number; y: number; moved: boolean } | null>(null);
  /** The press that ended a drag is not a press of the button. */
  let dragged = false;

  function grab(e: PointerEvent, bite: OwnBite) {
    if (e.button !== 0) return;
    drag = { id: bite.id, x: e.clientX, y: e.clientY, moved: false };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function dragTo(e: PointerEvent) {
    if (!drag) return;
    if (!drag.moved) {
      if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < DRAG_PX) return;
      drag.moved = true;
    }
    const over = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>('[data-bite]')?.dataset.bite;
    if (!over || over === drag.id) return;
    const ids = own.map((b) => b.id);
    const to = ids.indexOf(over);
    ids.splice(ids.indexOf(drag.id), 1);
    ids.splice(to, 0, drag.id);
    soundOrder.set(ids);
  }

  function drop() {
    if (drag?.moved) {
      dragged = true;
      // If no click follows (let go off the button), the next press counts again.
      setTimeout(() => (dragged = false), 0);
    }
    drag = null;
  }

  function press(bite: OwnBite) {
    if (dragged) {
      dragged = false;
      return;
    }
    void play(bite);
  }

  function rowMenu(e: MouseEvent, bite: OwnBite) {
    e.preventDefault();
    menu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: 'Edit', action: () => (editor = { kind: 'bite', bite }) },
        soundIntro.id === bite.id ? { label: 'Stop using as intro', action: () => soundIntro.set(null) } : { label: 'Use as intro', action: () => soundIntro.set(bite.id) },
        {
          label: `Delete ${bite.name}`,
          danger: true,
          action: () =>
            void deleteSound(bite.id)
              .then(() => say(`Deleted ${bite.name}.`))
              .catch((err) => say(`Could not delete ${bite.name}: ${errorText(err)}`)),
        },
      ],
    };
  }

  const levelKey = (friend: FriendBoard, sound: FriendSound) => `${friend.node}/${sound.id}`;
  const levelOf = (friend: FriendBoard, sound: FriendSound) => levels[levelKey(friend, sound)] ?? friendLevel(friend.node, sound.id);

  function setLevel(friend: FriendBoard, sound: FriendSound, percent: number) {
    levels = { ...levels, [levelKey(friend, sound)]: percent / 100 };
    setFriendLevel(friend.node, sound.id, percent / 100);
  }

  async function hear(friend: FriendBoard, sound: FriendSound, on: boolean) {
    try {
      await setSoundMute(friend.node, sound.id, sound.age, !on);
    } catch (e) {
      say(`Could not change that: ${errorText(e)}`);
    }
  }

  /** Asks a friend's PC for a copy of their button; it becomes one of this user's. */
  async function copy(friend: FriendBoard, sound: FriendSound) {
    if (copying || copyWait(friend.node)) return;
    copying = levelKey(friend, sound);
    try {
      const bite = await copyFriendSound(friend.node, sound.id, sound.age);
      copyAt = { ...copyAt, [friend.node]: Date.now() + COPY_EVERY_MS };
      say(`Copied ${bite.name} from ${friend.name}. It is one of your buttons now.`);
    } catch (e) {
      const wait = waitSeconds(e);
      if (wait !== null) {
        copyAt = { ...copyAt, [friend.node]: Date.now() + wait * 1000 };
        say(`You can copy one button every 10 seconds from each friend. ${friend.name}'s next in ${wait} s.`);
      } else say(`Could not copy ${sound.name}: ${errorText(e)}`);
    }
    copying = null;
  }

  function closeEditor(saved: OwnBite | null) {
    editor = null;
    if (saved) say(`Saved ${saved.name}.`);
  }
</script>

<section class="board" class:dropping class:adding aria-labelledby="{uid}-title">
  {#if editor}
    {#key editor}
      <SoundEditor source={editor} onclose={closeEditor} />
    {/key}
  {:else}
    <header>
      {#if adding}
        <!-- In Settings the tab is the title: here, whether the sound board in a call shows
             its buttons' names (this page always does). -->
        <div class="names" id="{uid}-title"><Switch checked={soundNames.shown} label="Show button names in the sound board" onchange={(on) => soundNames.set(on)} /><span>Button names in the sound board</span></div>
      {:else}
        <h2 id="{uid}-title">Sound Board</h2>
      {/if}
      {#if adding}
        <label class="btn" aria-label="Choose an audio file, or drop one on this window"><Icon name="upload" size={18} /> Add <input type="file" accept="audio/*,.mp3,.wav,.m4a,.ogg,.oga,.opus,.flac" class="sr-only" onchange={picked} /></label>
      {/if}
      {#if onclose}
        <button type="button" class="close" aria-label="Close the sound board" onclick={onclose}><Icon name="circle-x" size={22} /></button>
      {/if}
    </header>
    {#if adding && board && !board.error}
      <label class="intro" aria-label="Plays for everyone, like any button, each time you join a voice channel">
        <span>Intro when you join a voice channel</span>
        <Select value={intro?.id ?? ''} options={[{ value: '', label: 'None' }, ...own.map((bite) => ({ value: bite.id, label: bite.name }))]} onchange={(v) => soundIntro.set(v || null)} />
      </label>
    {/if}

    {#if board?.error}
      <p class="error" role="alert">{board.error}</p>
    {:else if board && board.bites.length === 0}
      <p class="muted">No sound buttons yet. {adding ? 'Press Add or drop' : 'Drag'} an audio file (MP3, WAV, M4A, Ogg or FLAC) {adding ? 'here' : 'onto the app'} to make one. Friends in your group hear it when you press it.</p>
    {:else if board}
      <ul class="grid" class:arranging={!!drag?.moved} aria-label="Your sound buttons">
        {#each own as bite (bite.id)}
          <li data-bite={bite.id} class:playing={playing.has(bite.id)} class:dragging={drag?.moved && drag.id === bite.id} oncontextmenu={(e) => rowMenu(e, bite)}>
            <button
              type="button"
              class="tile"
             
              aria-label="Play {bite.name}"
              onpointerdown={(e) => grab(e, bite)}
              onpointermove={dragTo}
              onpointerup={drop}
              onpointercancel={drop}
              onclick={() => press(bite)}
            >
              <span class="tpic"><BiteIcon icon={bite.icon} {bite} /></span>
              <span class="tname">{bite.name}</span>
            </button>
            <button type="button" class="tedit" aria-label="Edit {bite.name}" onclick={() => (editor = { kind: 'bite', bite })}><Icon name="edit" size={14} /></button>
            {#if intro?.id === bite.id}<span class="tintro">Intro</span>{/if}
          </li>
        {/each}
      </ul>
    {/if}

    {#snippet friendList(list: FriendBoard[])}
      {#each list as friend (friend.node)}
        {@const wait = copyWait(friend.node)}
        <section class="friend" aria-label="{friend.name}'s sound buttons">
          <h3>{friend.name}{#if !friend.online}<span class="away">Offline</span>{/if}</h3>
          <ul class="list">
            {#each friend.sounds as sound (levelKey(friend, sound))}
              <li class="row" class:off={sound.muted}>
                <span class="pic" aria-hidden="true"><BiteIcon icon={sound.icon} friend={{ node: friend.node, card: sound }} /></span>
                <span class="name">{sound.name}</span>
                <Level value={Math.round(levelOf(friend, sound) * 100)} max={MAX_PERCENT} label="{friend.name}'s {sound.name} volume" onchange={(v) => setLevel(friend, sound, v)} />
                {#if friend.online}
                  <button
                    type="button"
                    class="copy"
                    disabled={!!copying || wait > 0}
                    aria-label="Copy {friend.name}'s {sound.name} to your sound board"
                   
                    onclick={() => copy(friend, sound)}
                  >
                    <Icon name="copy" size={18} />
                  </button>
                {:else}
                  <!-- Nothing to copy from someone who is away; the rows stay in line. -->
                  <span class="nocopy"></span>
                {/if}
                <span class="end"><Switch checked={!sound.muted} label="Hear {friend.name}'s {sound.name}" onchange={(on) => hear(friend, sound, on)} /></span>
              </li>
            {/each}
          </ul>
        </section>
      {/each}
    {/snippet}

    {#if online.length}
      <hr />
      {@render friendList(online)}
    {/if}
    {#if offline.length}
      <hr />
      {@render friendList(offline)}
    {/if}

    {#if note}
      <p class="note" role="status">{note}</p>
    {/if}
    {#if dropping}
      <div class="drophint">Drop to make a sound button</div>
    {/if}
  {/if}
</section>

{#if menu}
  <Menu {...menu} onclose={() => (menu = null)} />
{/if}

<style>
  .board {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: var(--step);
  }
  .drophint {
    position: absolute;
    inset: calc(-1 * var(--step));
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w-2) dashed var(--c-hl-high);
    border-radius: var(--r-lg);
    background: color-mix(in srgb, var(--c-base) 88%, transparent);
    font-size: var(--fs-lg);
    pointer-events: none;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  /* In Settings, clear of the window's close button. */
  .adding header {
    padding-right: 34px;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-lg);
    font-weight: 400;
  }
  .names,
  .intro {
    display: flex;
    align-items: center;
    gap: var(--step);
  }
  .intro :global(.field) {
    width: auto;
    min-width: 180px;
    margin-left: auto;
  }
  /* The button that is the intro says so, at its top left. */
  .tintro {
    position: absolute;
    top: var(--step);
    left: var(--step);
    padding: 0 var(--btn-gap);
    border-radius: var(--r-sm);
    background: var(--c-iris);
    color: var(--c-base);
    font-size: var(--fs-xs);
    line-height: 20px;
    pointer-events: none;
  }
  .arranging .tintro {
    visibility: hidden;
  }
  .friend {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
  }
  .friend h3 {
    display: flex;
    align-items: baseline;
    gap: var(--gap);
    margin: 0;
    font-size: var(--fs-sm);
    font-weight: var(--fw-bold);
  }
  .away {
    color: var(--c-muted);
    font-weight: 400;
  }
  .copy {
    width: var(--ctl-h);
    height: var(--ctl-h);
    flex: none;
    display: grid;
    place-items: center;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: var(--c-overlay);
    color: var(--c-subtle);
  }
  .nocopy {
    width: var(--ctl-h);
    flex: none;
  }
  .copy:hover:not(:disabled) {
    background: var(--c-hl-med);
    color: var(--c-text);
  }
  .close {
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .close:hover {
    color: var(--c-text);
  }
  hr {
    margin: var(--gap-sm) 0;
  }
  /* This user's buttons: a grid, each with its pencil at the top right. */
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(96px, 1fr));
    gap: var(--step);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .grid li {
    position: relative;
    min-width: 0;
  }
  .tile {
    width: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--gap-sm);
    padding: var(--pad-1) var(--btn-gap) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    color: var(--c-text);
    cursor: pointer;
    touch-action: none;
    user-select: none;
  }
  .tile:hover {
    border-color: var(--c-hl-high);
    background: var(--c-overlay);
  }
  .grid:not(.arranging) .tile:active {
    transform: scale(0.96);
  }
  .playing .tile {
    border-color: var(--c-text);
  }
  .arranging .tile {
    cursor: grabbing;
  }
  /* The one being moved shows where it would land. */
  .dragging .tile {
    border-style: dashed;
    border-color: var(--c-text);
    opacity: var(--dim);
  }
  .tpic {
    width: 40px;
    height: 40px;
    display: grid;
    place-items: center;
    font-size: 28px;
    line-height: 1;
    pointer-events: none;
  }
  .tpic :global(img) {
    max-width: 100%;
    max-height: 100%;
  }
  .tname {
    max-width: 100%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    font-size: var(--fs-sm);
    pointer-events: none;
  }
  .tedit {
    position: absolute;
    top: var(--step);
    right: var(--step);
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    padding: 0;
    border: none;
    border-radius: var(--r-sm);
    background: var(--c-base);
    color: var(--c-subtle);
    cursor: pointer;
  }
  .tedit:hover {
    color: var(--c-text);
  }
  .arranging .tedit {
    visibility: hidden;
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--step);
    min-height: 48px;
    padding: var(--gap-sm) var(--pad-1) var(--gap-sm) var(--gap-sm);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
  }
  .row:hover {
    background: var(--c-overlay);
  }
  .pic {
    width: 40px;
    height: 40px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    font-size: var(--fs-lg);
    line-height: 1;
    overflow: hidden;
  }
  .name {
    width: 130px;
    flex: none;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .off .pic,
  .off .name {
    opacity: var(--dim);
  }
  .end {
    width: 44px;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .note {
    margin: 0;
  }
  .error {
    margin: 0;
    color: var(--c-love);
  }
</style>
