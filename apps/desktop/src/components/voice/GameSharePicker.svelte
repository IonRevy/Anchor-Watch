<script lang="ts">
  /**
   * Starting a game share, from the gamepad button of the call. It is laid out as the
   * share window is: tabs on top for what is shared, the choices as cards with a picture
   * each, what is chosen in a tray under them, and the buttons at the bottom.
   *
   * - Applications: one application, which people then play.
   * - Remote desktop: one or more of this PC's screens, each its own stream; the people
   *   switched on control the PC through them. It says who to use it with.
   * - Controls only: nothing shared, for a game whose picture comes some other way.
   * - Games: the games plugins bring (role `game.app`), which the people of the call open
   *   together. Nothing of this PC is shared or controlled, so it has no quality and no
   *   controls: the side says what the game is.
   *
   * On the right, how it goes out (size, frame rate, bitrate) and what people play with.
   * An application or a remote desktop is all that is shared: starting it ends whatever
   * else was (controls only leaves that alone).
   */
  import { onDestroy, onMount } from 'svelte';
  import { app } from '../../lib/app.svelte';
  import { listWindows, type MonitorInfo, type WindowInfo } from '../../lib/backend';
  import { gameApps } from '../../lib/gameApps.svelte';
  import { controllerSupport, GAME_BITRATE, GAME_HEIGHTS, GAME_RATES, gameShare, savedChoice, type Controller, type ControllerSupport, type GameChoice, type GameTarget } from '../../lib/gameShare.svelte';
  import { listStudioMonitors, monitorName, sourceName, sourceThumbnail, type SourceRef } from '../../lib/studio';
  import Icon from '../Icon.svelte';
  import Level from '../Level.svelte';
  import Segmented from '../Segmented.svelte';
  import Switch from '../Switch.svelte';

  let { onclose }: { onclose: () => void } = $props();

  type Tab = 'apps' | 'desktop' | 'controls' | 'games';
  const TABS: { id: Tab; label: string }[] = [
    { id: 'apps', label: 'Applications' },
    { id: 'desktop', label: 'Remote desktop' },
    { id: 'controls', label: 'Controls only' },
    { id: 'games', label: 'Games' },
  ];
  const DISCLAIMER = "Use remote desktop with trusted users. Anchor Watch's developers are not responsible for the consequences of your actions.";

  let tab = $state<Tab>('apps');
  let windows = $state<WindowInfo[]>([]);
  let monitors = $state<MonitorInfo[]>([]);
  let loaded = $state(false);
  /** The application picked (its window's id), and the screens picked (their devices), in the order picked. */
  let pickedApp = $state<string | null>(null);
  let pickedScreens = $state<string[]>([]);
  /** The game picked on the Games tab: `<plugin>/<part>`. */
  let pickedGame = $state<string | null>(null);
  const offered = $derived(gameApps.offered);
  const gamePart = $derived(offered.find((x) => `${x.plugin.id}/${x.part.id}` === pickedGame) ?? null);
  let choice = $state<GameChoice>(savedChoice());
  /** Each card's picture, by its key; undefined while it is on its way. */
  let pictures = $state<Record<string, string | null>>({});
  let closed = false;

  const winRef = (w: WindowInfo): SourceRef => ({ kind: 'window', exe: w.exe, title: w.title, app: w.app });
  const monRef = (device: string): SourceRef => ({ kind: 'display', device });
  const window_ = $derived(windows.find((w) => w.id === pickedApp) ?? null);
  /** What Start would share, or null while nothing is chosen. */
  const target = $derived.by((): GameTarget | null => {
    if (tab === 'apps') return window_ ? { kind: 'app', source: winRef(window_) } : null;
    if (tab === 'desktop') return pickedScreens.length ? { kind: 'desktop', sources: pickedScreens.map(monRef) } : null;
    if (tab === 'games') return null;
    return { kind: 'controls' };
  });
  /** What is chosen on this tab, for the tray: a key for its picture, and its name. */
  const chosen = $derived(
    tab === 'apps' ? (window_ ? [{ key: `w${window_.id}`, name: window_.app || window_.title, drop: () => (pickedApp = null) }] : []) : tab === 'desktop' ? pickedScreens.map((d) => ({ key: `m${d}`, name: sourceName(monRef(d)), drop: () => toggleScreen(d) })) : [],
  );

  /** Whether this PC can make controllers (a plugin does); null: not asked yet. */
  let pads = $state<ControllerSupport | null>(null);
  const padsOk = $derived(choice.controller === 'keyboard' || !!pads?.available);
  const ready = $derived(!!target && padsOk && !gameShare.busy);
  const mbps = (kbps: number) => `${(kbps / 1000).toFixed(kbps % 1000 ? 1 : 0)} Mbit/s`;

  function toggleScreen(device: string) {
    pickedScreens = pickedScreens.includes(device) ? pickedScreens.filter((d) => d !== device) : [...pickedScreens, device];
  }

  onMount(async () => {
    void controllerSupport()
      .then((s) => (pads = s))
      .catch(() => (pads = { available: false, plugin: null, problem: null }));
    const [w, m] = await Promise.all([listWindows().catch(() => []), listStudioMonitors().catch(() => [])]);
    if (closed) return;
    windows = w.filter((x) => !x.minimized);
    monitors = m;
    loaded = true;
    // A picture of each, two at a time: a window's picture takes a moment. Screens first: there are few.
    const queue: { key: string; source: SourceRef }[] = [...monitors.map((x) => ({ key: `m${x.name}`, source: monRef(x.name) })), ...windows.map((x) => ({ key: `w${x.id}`, source: winRef(x) }))];
    const next = async () => {
      for (let item = queue.shift(); item && !closed; item = queue.shift()) {
        try {
          const url = URL.createObjectURL(await sourceThumbnail(item.source));
          if (closed) return URL.revokeObjectURL(url);
          pictures = { ...pictures, [item.key]: url };
        } catch {
          // No picture: the icon stands in.
          pictures = { ...pictures, [item.key]: null };
        }
      }
    };
    void next();
    void next();
  });
  onDestroy(() => {
    closed = true;
    Object.values(pictures).forEach((u) => u && URL.revokeObjectURL(u));
  });

  async function start() {
    const room = app.me?.voice;
    if (!room || !ready || !target) return;
    try {
      await gameShare.start(room, $state.snapshot(target) as GameTarget, $state.snapshot(choice));
      onclose();
    } catch (e) {
      app.say(e instanceof Error ? e.message : String(e));
    }
  }

  function startGame() {
    if (!gamePart) return;
    gameApps.start(`${gamePart.plugin.id}/${gamePart.part.id}`);
    onclose();
  }

  async function stop() {
    await gameShare.stop();
    onclose();
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && onclose()} />

{#snippet card(key: string, title: string, sub: string, icon: 'monitor' | 'pop-out-player', on: boolean, many: boolean, pick: () => void)}
  <button class="card" class:chosen={on} role={many ? 'checkbox' : 'radio'} aria-checked={on} disabled={gameShare.busy} aria-label={sub ? `${title} · ${sub}` : title} onclick={pick}>
    <span class="thumb">
      {#if pictures[key]}
        <img src={pictures[key]} alt="" draggable="false" />
      {:else}
        <span class="placeholder" class:loading={pictures[key] === undefined}><Icon name={icon} size={34} /></span>
      {/if}
      {#if on}<span class="tick"><Icon name="check" size={16} /></span>{/if}
    </span>
    <span class="label">{title}</span>
    {#if sub}<span class="sub">{sub}</span>{/if}
  </button>
{/snippet}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="veil" onclick={onclose}>
  <div class="box" onclick={(e) => e.stopPropagation()} role="dialog" tabindex="-1" aria-label="Game share">
    <header>
      <span class="title">Game share</span>
      <div class="tabs" role="tablist">
        {#each TABS as t (t.id)}
          <button role="tab" aria-selected={tab === t.id} class:on={tab === t.id} onclick={() => (tab = t.id)}>{t.label}</button>
        {/each}
      </div>
      <button class="x" aria-label="Close" onclick={onclose}><Icon name="circle-x" size={22} /></button>
    </header>

    <div class="main">
      <div class="body">
        {#if tab === 'games'}
          <div class="grid" role="radiogroup" aria-label="Games">
            {#each offered as g (`${g.plugin.id}/${g.part.id}`)}
              {@const id = `${g.plugin.id}/${g.part.id}`}
              <button class="card" class:chosen={pickedGame === id} role="radio" aria-checked={pickedGame === id} aria-label="{g.part.name} · {g.plugin.name}" onclick={() => (pickedGame = id)} ondblclick={startGame}>
                <span class="thumb">
                  <span class="placeholder gameglyph">
                    {#if g.part.game?.glyph}{@html g.part.game.glyph}{:else}<Icon name="gamepad" size={34} />{/if}
                  </span>
                  {#if pickedGame === id}<span class="tick"><Icon name="check" size={16} /></span>{/if}
                </span>
                <span class="label">{g.part.name}</span>
                <span class="sub">{g.plugin.name}</span>
              </button>
            {:else}
              <p class="muted">No games yet. Games come with plugins: add one and turn it on in Settings › System › Plugins.</p>
            {/each}
          </div>
        {:else if !loaded}
          <p class="muted">Looking for what you can share…</p>
        {:else if tab === 'apps'}
          <div class="grid" role="radiogroup" aria-label="Applications">
            {#each windows as w (w.id)}
              {@render card(`w${w.id}`, w.app || w.exe, w.title, 'pop-out-player', pickedApp === w.id, false, () => (pickedApp = w.id))}
            {:else}
              <p class="muted">No open window to share. A minimized window cannot be captured.</p>
            {/each}
          </div>
        {:else if tab === 'desktop'}
          <p class="warn" role="note">{DISCLAIMER}</p>
          <div class="grid" role="group" aria-label="Screens">
            {#each monitors as m (m.name)}
              {@render card(`m${m.name}`, monitorName(m.name), `${m.width}×${m.height}${m.primary ? ' · main' : ''}`, 'monitor', pickedScreens.includes(m.name), true, () => toggleScreen(m.name))}
            {:else}
              <p class="muted">No screens found.</p>
            {/each}
          </div>
        {:else}
          <p class="muted">Nothing is shared and nothing you share changes: for a game whose picture comes some other way, a capture card for one. What the people you switch on press goes to whatever is in front on this PC, and with the keyboard and mouse their pointer can reach all of it. Switch on only people you trust with that.</p>
        {/if}
      </div>

      {#if tab === 'games'}
        <section class="side" aria-label="About the game">
          {#if gamePart}
            <h3>{gamePart.part.name}</h3>
            {#if gamePart.part.about}<p>{gamePart.part.about}</p>{/if}
            <p class="muted">Up to {gamePart.part.game?.most ?? 16} people. From the {gamePart.plugin.name} plugin, version {gamePart.plugin.version}.</p>
          {:else}
            <h3>Games</h3>
          {/if}
          <p class="muted">A game opens here for you, and everyone in the call whose Anchor Watch has the same plugin on can join it from the call’s widget. Nothing of this PC is shared or controlled, and what is played goes straight between the people in it.</p>
        </section>
      {:else}
      <section class="side" aria-label="Quality and controls">
        <h3>Quality</h3>
        <label class="lbl" for="game-size">Resolution</label>
        <select id="game-size" class="field" disabled={tab === 'controls'} value={String(choice.maxHeight)} onchange={(e) => (choice.maxHeight = Number(e.currentTarget.value))}>
          {#each GAME_HEIGHTS as h (h)}<option value={String(h)}>{h === 2160 ? '4K (2160p)' : `${h}p`}</option>{/each}
        </select>
        <span class="lbl">Frame rate</span>
        <Segmented label="Frame rate" fill disabled={tab === 'controls'} value={String(choice.fps)} onchange={(id) => (choice.fps = Number(id))} options={GAME_RATES.map((r) => ({ id: String(r), label: `${r} fps` }))} />
        <span class="lbl">Bitrate <span class="val">{mbps(choice.bitrateKbps)}</span></span>
        <Level
          value={choice.bitrateKbps - GAME_BITRATE.min}
          max={GAME_BITRATE.max - GAME_BITRATE.min}
          step={GAME_BITRATE.step}
          mark={8000 - GAME_BITRATE.min}
          label="Bitrate"
          valuetext={mbps(choice.bitrateKbps)}
          oninput={(v) => (choice.bitrateKbps = v + GAME_BITRATE.min)}
          onchange={(v) => (choice.bitrateKbps = v + GAME_BITRATE.min)}
        />

        <h3>Controls</h3>
        <span class="lbl">Input type</span>
        <Segmented
          label="Input type"
          fill
          value={choice.controller}
          onchange={(id) => (choice.controller = id as Controller)}
          options={[
            { id: 'keyboard', label: 'Keyboard and mouse' },
            { id: 'playstation', label: 'PlayStation' },
            { id: 'xbox', label: 'XInput' },
          ]}
        />
        {#if choice.controller !== 'keyboard'}
          <div class="toggle"><Switch checked={choice.single} label="Emulate single controller" onchange={(on) => (choice.single = on)} /><span>Emulate single controller</span></div>
          {#if pads && !pads.available}
            <p class="problem">{pads.problem ?? 'Controllers need a plugin that makes them on this PC (Settings › System › Plugins). None is on.'}</p>
          {:else}
            <p class="muted">{choice.single ? 'Everyone you switch on plays the one controller together.' : 'Each person you switch on is a controller on this PC, in the order you give them in the game share widget.'} Whatever they hold (the other kind of controller, or a keyboard and mouse) is made into {choice.controller === 'xbox' ? 'an XInput' : 'a PlayStation'} controller on their side.</p>
          {/if}
        {:else if tab === 'desktop'}
          <p class="muted">People watch a screen in full screen and click it. Their pointer over the picture is this PC's pointer on that screen, and what they type goes to whatever is in front.</p>
        {:else if tab === 'controls'}
          <p class="muted">What people press goes to whatever is in front on this PC.</p>
        {:else}
          <p class="muted">People play in full screen. What they press reaches this PC only while the game is in front, and their mouse stays inside its window.</p>
        {/if}
      </section>
      {/if}
    </div>

    {#if tab !== 'controls' && tab !== 'games'}
      <div class="tray" aria-label="Chosen">
        {#each chosen as c (c.key)}
          <div class="mini">
            <span class="minithumb">
              {#if pictures[c.key]}<img src={pictures[c.key]} alt="" draggable="false" />{/if}
            </span>
            <span class="mininame">{c.name}</span>
            <button class="unpick" aria-label="Remove {c.name}" onclick={c.drop}><Icon name="circle-x" size={16} /></button>
          </div>
        {:else}
          <p class="muted hint">{tab === 'apps' ? 'Choose the application people play.' : 'Choose one or more screens. Each is its own stream that people in the call can watch, and the ones you switch on can control.'}</p>
        {/each}
      </div>
    {/if}
    {#if tab === 'games'}
      <footer>
        <span class="muted grow">{gameApps.inside ? 'Starting a game leaves the one you are in.' : 'You are the game’s host: it ends when you end it or leave the call.'}</span>
        {#if gameApps.mine}<button class="btn danger" onclick={() => (gameApps.leave(), onclose())}>End {gameApps.mine.name}</button>{/if}
        <button class="btn primary" disabled={!gamePart} onclick={startGame}><Icon name="gamepad" size={18} />Start</button>
      </footer>
    {:else}
    <footer>
      <span class="muted grow">{tab === 'controls' ? 'Nobody’s input is on until you switch it on.' : 'Starting ends whatever else you share. Nobody’s input is on until you switch it on.'}</span>
      {#if gameShare.mine}<button class="btn danger" disabled={gameShare.busy} onclick={stop}>{gameShare.mine.kind === 'desktop' ? 'Stop remote desktop' : 'Stop game share'}</button>{/if}
      <button class="btn primary" disabled={!ready} onclick={start}>
        <Icon name="gamepad" size={18} />
        {gameShare.busy ? 'Starting…' : tab === 'desktop' ? `Start remote desktop${pickedScreens.length > 1 ? ` ${pickedScreens.length}` : ''}` : 'Start'}
      </button>
    </footer>
    {/if}
  </div>
</div>

<style>
  .toggle {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  /* The share window's own shapes (`SourcePicker`), with the settings beside the choices. */
  .veil {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    align-items: center;
    justify-content: center;
    background: #0008;
  }
  .box {
    width: min(1100px, 94vw);
    height: min(700px, 90vh);
    display: flex;
    flex-direction: column;
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-lg);
    background: var(--c-base);
    overflow: hidden;
  }
  header {
    display: flex;
    align-items: center;
    gap: 18px;
    padding: var(--pad-2) var(--pad-2) 0;
  }
  .title {
    font-size: var(--fs-lg);
  }
  .tabs {
    display: flex;
    gap: 6px;
    flex: 1;
  }
  .tabs button {
    height: 36px;
    padding: 0 14px;
    border: var(--border-w) solid transparent;
    border-radius: var(--r-sm);
    background: none;
    color: var(--c-subtle);
  }
  .tabs button:hover {
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .tabs button.on {
    border-color: var(--c-hl-med);
    background: var(--c-overlay);
    color: var(--c-text);
  }
  .x {
    margin-left: auto;
    display: flex;
    padding: 0;
    border: none;
    background: none;
    color: var(--c-subtle);
  }
  .x:hover {
    color: var(--c-text);
  }
  .main {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr) 380px;
  }
  .body {
    min-height: 0;
    overflow-y: auto;
    padding: 16px var(--pad-2);
  }
  .body > .muted {
    margin: 0 0 12px;
  }
  /* Who to use a remote desktop with: said before anything can be chosen. */
  .warn {
    margin: 0 0 14px;
    padding: var(--pad-1) var(--pad-2);
    border: var(--border-w) solid var(--c-love);
    border-radius: var(--r-md);
    color: var(--c-love);
  }
  .side {
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 16px var(--pad-2) 16px 0;
    padding: var(--pad-1) var(--pad-2) var(--pad-2);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-md);
    background: var(--c-surface);
    overflow-x: hidden;
    overflow-y: auto;
  }
  .side p {
    margin: 0;
  }
  h3 {
    margin: 6px 0 0;
    font-size: var(--fs-sm);
    font-weight: 600;
    color: var(--c-subtle);
  }
  .lbl {
    display: flex;
    justify-content: space-between;
    color: var(--c-subtle);
  }
  .val {
    color: var(--c-text);
    font-variant-numeric: tabular-nums;
  }
  .problem {
    color: var(--c-love);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 14px;
  }
  .grid > .muted {
    grid-column: 1 / -1;
    margin: 0;
  }
  .card {
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 8px;
    border: var(--border-w) solid transparent;
    border-radius: var(--r-md);
    background: none;
    text-align: left;
  }
  .card:hover {
    background: var(--c-overlay);
  }
  .card.chosen {
    border-color: var(--c-text);
  }
  .thumb {
    position: relative;
    aspect-ratio: 16 / 9;
    margin-bottom: 6px;
    display: flex;
    border-radius: var(--r-sm);
    background: var(--c-surface);
    overflow: hidden;
  }
  .thumb img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .placeholder {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--c-muted);
  }
  /* A game's glyph, as large as an icon standing in for a picture. */
  .gameglyph {
    color: var(--c-iris);
  }
  .gameglyph :global(svg) {
    width: 44px;
    height: 44px;
  }
  .placeholder.loading {
    animation: pulse 1.2s ease-in-out infinite;
  }
  @keyframes pulse {
    50% {
      opacity: 0.4;
    }
  }
  .tick {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 24px;
    height: 24px;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: 50%;
    background: var(--c-text);
    color: var(--c-base);
  }
  .label,
  .sub {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .sub {
    color: var(--c-muted);
  }
  .tray {
    flex: none;
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 88px;
    padding: 10px var(--pad-2);
    border-top: 4px solid var(--c-hl-med);
    overflow-x: auto;
  }
  .hint {
    margin: 0;
  }
  .mini {
    position: relative;
    width: 112px;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .minithumb {
    width: 112px;
    height: 63px;
    display: flex;
    border-radius: var(--r-sm);
    background: var(--c-surface);
    overflow: hidden;
  }
  .minithumb img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .mininame {
    font-size: 12px;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .unpick {
    position: absolute;
    top: 3px;
    right: 3px;
    display: flex;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: var(--c-surface);
    color: var(--c-text);
  }
  footer {
    flex: none;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: var(--step) var(--pad-2) var(--pad-2);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
</style>
