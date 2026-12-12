<script lang="ts">
  /**
   * The middle-left panel. For a group: its name, the options / tunnel / clips / add-people
   * buttons, then its text and voice channels (voice channels list who is in them: a
   * sound board button's icon stands in for a person's picture while it plays, and a
   * person who shares an app's audio has a row under them with that audio's waveform, as
   * it sounds, and its volume; new
   * channels are made in the group options). For the chats list: each open chat with a
   * friend and the space it takes. Right-click a chat or text channel to keep it for
   * longer. Only the open channel has a border.
   */
  import { app } from '../lib/app.svelte';
  import { introOff, setIntroOff } from '../lib/alerts';
  import { editGroup, formatBytes, readRoom, setSaved, type ChannelView, type Person } from '../lib/social';
  import Avatar from './Avatar.svelte';
  import Icon from './Icon.svelte';
  import Level from './Level.svelte';
  import { voice } from '../lib/rtc';
  import { plugins } from '../lib/plugins.svelte';
  import { shares } from '../lib/plugin-share.svelte';
  import { contextMenu } from '../lib/menu.svelte';
  import { sounding } from '../lib/sounding.svelte';
  import Menu, { type MenuItem } from './Menu.svelte';
  import MusicWave from './MusicWave.svelte';

  /** Counts volumes set from a menu, so the sliders are drawn again with them. */
  let volumesSet = $state(0);
  /** Counts every move of a volume slider, so who is muted for me is read again. */
  let volumeMoved = $state(0);
  /** Whether this user muted that person for themself ("Mute for me", or their volume at 0). */
  const silenced = (id: string) => (void volumesSet, void volumeMoved, (voice.settings.volumes[id] ?? 1) === 0);
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);
  let renaming = $state<string | null>(null);
  let renameText = $state('');
  /** The channel whose row asks "delete for everyone?" until Delete or Cancel is pressed. */
  let deleting = $state<string | null>(null);

  const g = $derived(app.currentGroup);

  // A question or rename left open in one group does not carry over to another. This
  // watches the group id string, not the group object: refresh() rebuilds that object
  // every few seconds, and resetting on each rebuild would close the question before
  // anyone could answer it.
  $effect(() => {
    void app.group;
    deleting = null;
    renaming = null;
  });

  const KEEP: [string, number | null][] = [
    ['10 days', 10],
    ['30 days', 30],
    ['6 months', 182],
    ['a year', 365],
    ['indefinitely', null],
  ];

  function saveItems(room: string, saved: { untilMs: number | null } | null): MenuItem[] {
    const items: MenuItem[] = [{ label: 'Save conversation for', heading: true }];
    for (const [label, days] of KEEP) {
      items.push({
        label,
        action: () =>
          void setSaved(room, true, days)
            .then(() => app.refresh())
            .then(() => app.say(days ? `Kept for ${label}.` : 'Kept until you stop saving it.'))
            .catch((e) => app.fail(String(e))),
      });
    }
    if (saved) items.push({ label: 'Stop saving (delete when the app closes)', danger: true, action: () => void setSaved(room, false, null).then(() => app.refresh()) });
    return items;
  }

  function channelMenu(e: MouseEvent, c: ChannelView) {
    e.preventDefault();
    if (!g) return;
    const gid = g.id;
    const items: MenuItem[] = c.kind === 'text' ? saveItems(c.room, c.saved) : [];
    items.push(
      { label: 'Rename channel', action: () => ((renaming = c.id), (renameText = c.name)) },
      { label: 'Delete channel', danger: true, action: () => (deleting = c.id) },
    );
    if (c.kind === 'text') items.push({ label: 'Mark as read', action: () => void readRoom(c.room).then(() => app.refresh()) });
    menu = { x: e.clientX, y: e.clientY, items };
  }

  /** Someone in a voice channel: their card, and what we hear of them. */
  function voicerMenu(e: MouseEvent, p: Person, room: string) {
    const gid = g?.id ?? null;
    const row = e.currentTarget as HTMLElement;
    if (p.me) {
      const items: MenuItem[] = [{ label: 'Profile and friends', action: () => (app.popup = { kind: 'profile' }) }];
      if (app.me?.voice === room) {
        items.push(
          ...(app.me.deafened ? [] : [{ label: app.me.muted ? 'Unmute' : 'Mute', action: () => void app.toggleMute() }]),
          { label: app.me.deafened ? 'Undeafen' : 'Deafen', action: () => void app.toggleDeafen() },
          { label: 'Leave the call', danger: true, action: () => void app.leaveVoice() },
        );
      }
      return contextMenu.open(e, items);
    }
    // The same menu in a group's voice channel and in a call between two people.
    const items: MenuItem[] = [{ label: 'Open card', action: () => (app.popup = { kind: 'member', id: p.id, group: gid, top: row.getBoundingClientRect().top }) }];
    // Their intro (the sound button that plays when they join) is heard, or the join sound in its place.
    const noIntro = introOff(p.id);
    items.push({ label: noIntro ? 'Enable custom intro' : 'Disable custom intro', action: () => setIntroOff(p.id, !noIntro) });
    if (app.me?.voice === room) {
      const silent = (voice.settings.volumes[p.id] ?? 1) === 0;
      items.push(
        { label: silent ? 'Unmute for me' : 'Mute for me', action: () => (voice.setVolume(p.id, silent ? 1 : 0), (volumesSet += 1)) },
        // Their voice is evened out by itself (0 to 500%): this is where it stands now.
        // Clicked, it is set by hand instead, on a slider; the number hands it back.
        ...(voice.settings.leveling || voice.manualOf(p.id) !== null
          ? [{ label: 'Evened out at', level: { read: () => { const g = voice.levelOf(p.id); return g === null ? null : g * 100; }, manual: ((m) => (m === null ? null : m * 100))(voice.manualOf(p.id)), max: 500, set: (v: number | null) => voice.setManual(p.id, v === null ? null : v / 100) } }]
          : []),
      );
      // What they may do with what we share through a plugin: its grants, in its words.
      const shared = app.sharedPlugin ? plugins.part(app.sharedPlugin) : null;
      const grants = shared?.part.share?.grants ?? [];
      if (app.sharedPlugin && grants.length) {
        const part = app.sharedPlugin;
        if (shares.isRestricted(part, p.id)) {
          // On the plugin's restriction list: no grants until it is lifted there.
          items.push({ label: `Restricted from ${shared!.plugin.name}'s controls`, heading: true });
          items.push({ label: 'Lift the restriction', action: () => shares.setRestricted(shared!.plugin.id, p.id, false) });
        } else {
          const have = shares.granted(part, p.id);
          items.push({ label: `Let them control ${shared!.part.name}`, heading: true });
          for (const g of grants) {
            const on = have.includes(g.id);
            items.push({ label: g.name, checked: on, action: () => shares.setGrant(part, p.id, g.id, !on) });
          }
        }
      }
    }
    contextMenu.open(e, items);
  }

  function savedText(saved: { untilMs: number | null } | null) {
    if (!saved) return '';
    if (saved.untilMs === null) return 'Saved';
    const days = Math.max(1, Math.round((saved.untilMs - Date.now()) / 86_400_000));
    return `Saved · ${days} d`;
  }

  /** Deletes the channel for every member, once its row's Delete button confirms it. */
  async function remove(c: ChannelView) {
    if (!g) return;
    try {
      await editGroup(g.id, { kind: 'deleteChannel', channel: c.id });
      await app.refresh();
    } catch (e) {
      app.fail(String(e));
    } finally {
      deleting = null;
    }
  }

  async function rename(c: ChannelView) {
    if (g && renameText.trim() && renameText !== c.name) await editGroup(g.id, { kind: 'renameChannel', channel: c.id, name: renameText.trim() });
    renaming = null;
    await app.refresh();
  }

  function open(c: ChannelView) {
    if (c.kind === 'voice') {
      if (app.me?.voice !== c.room) void app.joinVoice(c.room);
      else app.room = c.room;
    } else app.room = c.room;
  }
</script>

<section class="panel">
  {#if app.chats}
    <h1>Chats</h1>
    <hr />
    <div class="list">
      {#each app.social?.dms ?? [] as d (d.room)}
        <button
          class="row chat"
          class:active={app.room === d.room}
          onclick={() => (app.room = d.room)}
          oncontextmenu={(e) => {
            e.preventDefault();
            menu = { x: e.clientX, y: e.clientY, items: saveItems(d.room, d.saved) };
          }}
        >
          <Icon name="messages-square" size={22} />
          <span class="name">{d.name}</span>
          {#if d.unread}<span class="badge">{d.unread}</span>{/if}
          <span class="size">{d.saved ? '● ' : ''}{formatBytes(d.size)}</span>
        </button>
        <!-- The chat's call, while someone is in it: its row and who is there, as a group's voice channel. -->
        {#if app.inVoice(d.room).length}
          <button class="row" aria-label={app.me?.voice === d.room ? `Voice chat with ${d.name}` : `Join the voice chat with ${d.name}`} onclick={() => (app.me?.voice === d.room ? (app.room = d.room) : void app.joinVoice(d.room))}>
            <Icon name="volume-max" size={22} />
            <span class="name">Voice chat</span>
          </button>
          {@render voicers(d.room)}
        {/if}
      {:else}
        <p class="empty">No chats yet. Open a friend's card and choose Send Message.</p>
      {/each}
    </div>
  {:else if g}
    <h1>{g.name}</h1>
    <hr />
    <div class="tools">
      <button class="tool" aria-label="Group options" onclick={() => (app.popup = { kind: 'groupOptions' })}><Icon name="settings" size={24} /></button>
      <button class="tool" aria-label="Tunnel" onclick={() => (app.popup = { kind: 'tunnel' })}><Icon name="chevrons-left-right-ellipsis" size={36} /></button>
      <button class="tool" aria-label="Clips" onclick={() => (app.popup = { kind: 'clips', group: g.id })}><Icon name="clip" size={24} /></button>
      <button class="tool" aria-label="Add people" onclick={() => (app.popup = { kind: 'invite', group: g.id })}><Icon name="user-plus" size={24} /></button>
    </div>
    <hr />
    <div class="list">
      {#each g.channels as c (c.id)}
        {#if renaming === c.id}
          <form class="row" onsubmit={(e) => (e.preventDefault(), void rename(c))}>
            <!-- svelte-ignore a11y_autofocus -->
            <input class="field" bind:value={renameText} autofocus onblur={() => void rename(c)} maxlength="40" />
          </form>
        {:else if deleting === c.id}
          <div class="row confirm">
            <span class="name">Delete {c.name} for everyone?</span>
            <button class="btn danger" onclick={() => void remove(c)}>Delete</button>
            <button class="btn" onclick={() => (deleting = null)}>Cancel</button>
          </div>
        {:else}
          <button class="row" class:active={app.room === c.room} class:unread={c.unread > 0} onclick={() => open(c)} oncontextmenu={(e) => channelMenu(e, c)} aria-label={c.kind === 'text' ? savedText(c.saved) || c.name : `Join ${c.name}`}>
            <Icon name={c.kind === 'text' ? 'message-square-more' : 'volume-max'} size={22} />
            <span class="name">{c.name}</span>
            {#if c.unread}<span class="badge">{c.unread}</span>{/if}
            {#if c.saved}<span class="size">{formatBytes(c.size)}</span>{/if}
          </button>
          {#if c.kind === 'voice'}
            {@render voicers(c.room)}
          {/if}
        {/if}
      {/each}
    </div>
  {:else}
    <p class="empty">Make a group with +, or join one from an invite.</p>
  {/if}
</section>

<!-- Who is in a voice channel or a call, under its row. -->
{#snippet voicers(room: string)}
            {@const people = app.inVoice(room)}
            {@const c = { room }}
            {#if people.length}
              <div class="voicers">
                {#each people as p (p.id)}
                  {@const face = sounding.face(p.id)}
                  {@const quiet = !p.me && silenced(p.id)}
                  <!-- svelte-ignore a11y_no_static_element_interactions -->
                  <div class="voicer" oncontextmenu={(e) => voicerMenu(e, p, c.room)}>
                    {#if p.live}<span class="on-air" role="img" aria-label="Live"></span>{/if}
                    {#if face}
                      <span class="face" class:speaking={!quiet && app.speaking.includes(p.id)} class:silenced={quiet}>{#if face.url}<img src={face.url} alt="" draggable="false" />{:else}{face.icon}{/if}</span>
                    {:else}
                      <Avatar person={p} size={32} bubble={false} speaking={app.speaking.includes(p.id)} silenced={quiet} />
                    {/if}
                    <span>{p.nickname || p.name}</span>
                    {#if p.muted || p.deafened}<Icon name="mic-off" size={14} />{/if}
                    {#if p.deafened}<Icon name="headphone-off" size={14} />{/if}
                    {#if !p.me && app.me?.voice === c.room}
                      {#key volumesSet}<span class="vol"><Level value={Math.round((voice.settings.volumes[p.id] ?? 1) * 100)} label="{p.nickname || p.name}'s volume" oninput={(v) => (voice.setVolume(p.id, v / 100), (volumeMoved += 1))} /></span>{/key}
                    {/if}
                  </div>
                  {#if app.music[p.id] !== undefined}
                    <div class="music">
                      <MusicWave id={p.id} on={app.music[p.id]} adjust={!p.me && app.me?.voice === c.room} name={p.nickname || p.name} onend={p.me ? () => void app.stopAudio() : undefined} />
                    </div>
                  {/if}
                {/each}
              </div>
            {/if}
{/snippet}

{#if menu}
  <Menu {...menu} onclose={() => (menu = null)} />
{/if}

<style>
  .panel {
    display: flex;
    flex-direction: column;
    min-height: 0;
    height: 100%;
    padding: var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
  }
  /* 40px in all, which puts the divider under it level with the one under the profile
     picture (GroupRail): 58px of picture there, a border, the padding and this here. */
  h1 {
    margin: 0 0 var(--btn-gap);
    font-size: var(--fs-group);
    line-height: 34px;
    font-weight: 400;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tools {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: var(--btn-gap);
  }
  .tool {
    height: 32px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .tool:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    overflow-y: auto;
    min-height: 0;
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--gap);
    min-height: var(--ctl-h);
    padding: 0 var(--pad-1) 0 var(--gap-sm);
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
    text-align: left;
    flex: none;
  }
  .row:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .row.active {
    background: var(--c-overlay);
    border-color: var(--c-hl-high);
    color: var(--c-text);
  }
  .row.unread {
    color: var(--c-text);
  }
  .row .field {
    min-height: 30px;
  }
  .confirm {
    padding-left: var(--step);
    color: var(--c-text);
  }
  .confirm .btn {
    min-height: 28px;
    padding: 0 var(--step);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .badge {
    min-width: 20px;
    padding: 0 var(--btn-gap);
    border-radius: var(--r-pill);
    background: var(--c-love);
    color: var(--c-base);
    text-align: center;
  }
  .size {
    color: var(--c-muted);
    font-variant-numeric: tabular-nums;
  }
  /* The pictures start 36px from the panel's left edge: its border, its padding and this. */
  .voicers {
    display: flex;
    flex-direction: column;
    gap: var(--btn-gap);
    padding: 0 0 4px calc(36px - var(--pad-2) - 1px);
  }
  .voicer {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--gap);
    color: var(--c-subtle);
  }
  /* Their volume for you, there when the pointer is on the row. */
  .vol {
    display: flex;
    width: 84px;
    min-width: 0;
    /* Clear of the panel's edge: the knob at 200% (larger while held) stays inside it. */
    margin: 0 var(--gap) 0 auto;
    opacity: 0;
  }
  .voicer:hover .vol,
  .vol:focus-within {
    opacity: 1;
  }
  /* A sound board button's icon, where the person's picture was, while it plays. */
  .face {
    flex: none;
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    border-radius: 50%;
    background: var(--c-overlay);
    font-size: 20px;
    line-height: 1;
    overflow: hidden;
  }
  .face.speaking {
    box-shadow: 0 0 0 var(--border-w-2) var(--c-foam);
  }
  /* Muted for me: the same outline, there all the time. */
  .face.silenced {
    box-shadow: 0 0 0 var(--border-w-2) var(--c-love);
  }
  .face img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  /* Shared audio: under the person's picture, 18px to the right of its left edge: a
     glyph, then the sound's bars (also its volume slider). */
  .music {
    display: flex;
    align-items: center;
    gap: var(--gap);
    padding-left: calc(2 * var(--step));
    color: var(--c-subtle);
  }
  /* Live: a dot to the left of the person's picture, blinking. */
  .on-air {
    position: absolute;
    left: -15px;
    top: 50%;
    width: 9px;
    height: 9px;
    margin-top: -4.5px;
    border-radius: 50%;
    background: var(--c-love);
    animation: on-air 1.4s ease-in-out infinite;
  }
  @keyframes on-air {
    50% {
      opacity: 0.15;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .on-air {
      animation: none;
    }
  }
  .empty {
    color: var(--c-muted);
    padding: var(--gap) var(--btn-gap);
  }
</style>
