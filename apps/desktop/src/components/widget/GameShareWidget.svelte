<script lang="ts">
  // The game share's widget, over the chat or the call's stage: who is in the call and
  // whose input is on. The host switches each person on and off and ends the share here;
  // everyone else sees the same and can press nothing. The switch is a glyph, no words: a
  // keyboard (crossed out while off) when people play with the keyboard and mouse, a
  // gamepad (greyed while off) when they play with controllers. The host also sees how
  // far away each person is; everyone else, how far away the host is. It is the app's widget
  // (`WidgetFrame`) with a layout of the app's own, as a plugin's widget is with its
  // plugin's: the same box, top line and tab.
  import WidgetFrame from './WidgetFrame.svelte';
  import { app } from '../../lib/app.svelte';
  import { controllerName, GAME_WIDGET, gameShare, type GameShareState } from '../../lib/gameShare.svelte';
  import { iconSvg } from '../../lib/icons';
  import { displayName } from '../../lib/social';
  import { shares } from '../../lib/plugin-share.svelte';
  import { voice } from '../../lib/rtc';
  import type { Scope, WidgetBundle } from '../../lib/widget/layout';

  let { host, share }: { host: string; share: GameShareState } = $props();

  const bundle: WidgetBundle = {
    glyphs: { game: iconSvg('gamepad'), keys: iconSvg('keyboard'), 'keys-off': iconSvg('keyboard-off') },
    pictures: {},
    layout: {
      head: { glyph: 'game', tone: 'iris', title: '{title}', tab: 'count' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        { id: 'main', kind: 'column', gap: 1, align: 'stretch' },
        { id: 'status', kind: 'text', in: 'main', text: '{status}', size: 'small', tone: 'subtle', lines: 2 },
        { id: 'people', kind: 'list', in: 'main', items: '{people}', label: 'People in the call' },
        { id: 'person', kind: 'row', in: 'people', gap: 1, align: 'center' },
        { id: 'person-name', kind: 'text', in: 'person', grow: 1, text: '{item.name}', lines: 1 },
        { id: 'person-ping', kind: 'text', in: 'person', text: '{item.ping}', size: 'small', tone: 'subtle' },
        { id: 'keys-on', kind: 'button', in: 'person', look: 'glyph', glyph: 'keys', label: '{item.label}', tone: 'foam', when: '{item.keysOn}', action: 'allow', value: '{item.id}', enabled: '{host}' },
        { id: 'keys-off', kind: 'button', in: 'person', look: 'glyph', glyph: 'keys-off', label: '{item.label}', tone: 'muted', when: '{item.keysOff}', action: 'allow', value: '{item.id}', enabled: '{host}' },
        { id: 'pad-on', kind: 'button', in: 'person', look: 'glyph', glyph: 'game', label: '{item.label}', tone: 'foam', when: '{item.padOn}', action: 'allow', value: '{item.id}', enabled: '{host}' },
        { id: 'pad-off', kind: 'button', in: 'person', look: 'glyph', glyph: 'game', label: '{item.label}', tone: 'muted', when: '{item.padOff}', action: 'allow', value: '{item.id}', enabled: '{host}' },
        { id: 'nobody', kind: 'text', in: 'main', when: '{!people}', text: 'Nobody else is in the call yet.', size: 'small', tone: 'muted' },
        { id: 'one', kind: 'row', in: 'main', when: '{pads}', gap: 1, align: 'center' },
        { id: 'one-text', kind: 'text', in: 'one', grow: 1, text: 'Everyone plays as one controller', size: 'small' },
        { id: 'one-button', kind: 'button', in: 'one', size: 'small', text: '{shared}', action: 'shared', enabled: '{host}' },
        { id: 'end', kind: 'row', in: 'main', when: '{host}', justify: 'end' },
        { id: 'stop', kind: 'button', in: 'end', size: 'small', text: '{stop}', tone: 'love', action: 'stop' },
        // In the tab: how many are playing.
        { id: 'count', kind: 'row', align: 'center' },
        { id: 'count-text', kind: 'text', in: 'count', text: '{count}', size: 'small', tone: 'subtle' },
      ],
    },
  };

  const mine = $derived(host === app.me?.id);
  const room = $derived(app.me?.voice ?? '');
  const players = $derived(app.inVoice(room).filter((p) => p.id !== host));

  // How far away people are, asked every two seconds: on the host's PC each person, on
  // anyone else's the host.
  let pings = $state<Record<string, number | null>>({});
  $effect(() => {
    const ids = mine ? players.map((p) => p.id) : [host];
    let gone = false;
    const ask = async () => {
      const got = await Promise.all(ids.map(async (id) => [id, await voice.latency(id)] as const));
      if (!gone) pings = Object.fromEntries(got);
    };
    void ask();
    const timer = setInterval(ask, 2000);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  });
  const ping = (id: string) => (typeof pings[id] === 'number' ? `${pings[id]} ms` : '');

  /** Everyone in the call but the host: the people who can play. */
  const people = $derived(
    players.map((p) => {
      const on = share.allowed.includes(p.id);
      const name = p.id === app.me?.id ? 'You' : displayName(p);
      const keys = share.controller === 'keyboard';
      const whose = p.id === app.me?.id ? 'Your input' : `${name}’s input`;
      return { id: p.id, name, on, ping: mine ? ping(p.id) : '', keysOn: keys && on, keysOff: keys && !on, padOn: !keys && on, padOff: !keys && !on, label: `${whose} is ${on ? 'on' : 'off'}` };
    }),
  );
  const status = $derived.by(() => {
    if (mine) {
      if (share.paused) return `${share.name} is not in front on this PC: input waits until it is.`;
      if (share.kind === 'controls') return `Controls only, ${controllerName(share.controller).toLowerCase()}: what people press goes to whatever is in front on this PC.`;
      if (share.kind === 'desktop') return `${controllerName(share.controller)}. The people you switch on control this PC.`;
      return `${controllerName(share.controller)}. Switch on who may play.`;
    }
    const me = app.me?.id ?? '';
    const away = ping(host) ? ` The host is ${ping(host)} away.` : '';
    if (!share.allowed.includes(me)) return `Your input is off. The host switches it on.${away}`;
    if (share.paused) return 'The game is not in front on the host’s PC: input waits until it is.';
    if (share.kind === 'desktop' && share.controller === 'keyboard') return `Your input is on. Watch a screen in full screen to control it.${away}`;
    return (share.controller === 'keyboard' ? 'Your input is on. Watch the stream in full screen to play.' : 'Your input is on. Watch the stream in full screen and use your controller.') + away;
  });
  const scope = $derived<Scope>({
    state: {
      title: share.kind === 'desktop' ? (mine ? 'Remote desktop' : `${displayName(app.person(host) ?? { name: 'Someone' })}’s remote desktop`) : mine ? `Game share · ${share.name}` : `${displayName(app.person(host) ?? { name: 'Someone' })}’s game · ${share.name}`,
      status,
      people,
      host: mine,
      pads: share.controller !== 'keyboard',
      shared: share.shared ? 'On' : 'Off',
      stop: share.kind === 'desktop' ? 'Stop remote desktop' : 'Stop game share',
      count: `${people.filter((p) => p.on).length} of ${people.length} playing`,
    },
    settings: {},
    grants: {},
    place: 'chat',
  });

  function act(action: string, value: unknown) {
    if (!mine) return;
    if (action === 'allow' && typeof value === 'string') void gameShare.allow(value, !share.allowed.includes(value));
    else if (action === 'shared') gameShare.setShared(!share.shared);
    else if (action === 'stop') void gameShare.stop();
  }
</script>

<WidgetFrame {bundle} {scope} name="Game share" small={shares.isSmall(GAME_WIDGET)} onfold={() => shares.fold(GAME_WIDGET)} onaction={act} />
