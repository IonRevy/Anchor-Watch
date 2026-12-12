<script lang="ts">
  // The tunnel's widget, over the chat or the call's stage. On the PC that shares a game
  // server: who is connected, how far away each is, and a button to put one out. On a PC
  // that joined: whose tunnel it is, how far away they are, where the game connects, and
  // Leave. It is the app's widget (`WidgetFrame`) with a layout of the app's own.
  import { invoke } from '@tauri-apps/api/core';
  import WidgetFrame from './WidgetFrame.svelte';
  import { app } from '../../lib/app.svelte';
  import { iconSvg } from '../../lib/icons';
  import { shares } from '../../lib/plugin-share.svelte';
  import { TUNNEL_WIDGET, tunnel } from '../../lib/rtc';
  import { displayName } from '../../lib/social';
  import type { Scope, WidgetBundle } from '../../lib/widget/layout';

  const bundle: WidgetBundle = {
    glyphs: { tunnel: iconSvg('chevrons-left-right-ellipsis'), kick: iconSvg('circle-x') },
    pictures: {},
    layout: {
      head: { glyph: 'tunnel', tone: 'foam', title: '{title}', tab: 'count' },
      mode: [{ id: 'full', root: 'main' }],
      element: [
        { id: 'main', kind: 'column', gap: 1, align: 'stretch' },
        { id: 'status', kind: 'text', in: 'main', text: '{status}', size: 'small', tone: 'subtle', lines: 2 },
        { id: 'people', kind: 'list', in: 'main', items: '{people}', label: 'Connected' },
        { id: 'person', kind: 'row', in: 'people', gap: 1, align: 'center' },
        { id: 'person-name', kind: 'text', in: 'person', grow: 1, text: '{item.name}', lines: 1 },
        { id: 'person-ping', kind: 'text', in: 'person', text: '{item.ping}', size: 'small', tone: 'subtle' },
        { id: 'person-kick', kind: 'button', in: 'person', when: '{host}', look: 'glyph', glyph: 'kick', label: 'Kick {item.name}', tone: 'love', action: 'kick', value: '{item.id}' },
        { id: 'nobody', kind: 'text', in: 'main', when: '{!people}', text: 'Nobody has joined yet.', size: 'small', tone: 'muted' },
        { id: 'end', kind: 'row', in: 'main', justify: 'end' },
        { id: 'stop', kind: 'button', in: 'end', when: '{host}', size: 'small', text: 'Stop sharing', tone: 'love', action: 'stop' },
        { id: 'leave', kind: 'button', in: 'end', when: '{!host}', size: 'small', text: 'Leave', tone: 'love', action: 'leave' },
        // In the tab: how many are connected, or how far away the host is.
        { id: 'count', kind: 'row', align: 'center' },
        { id: 'count-text', kind: 'text', in: 'count', text: '{count}', size: 'small', tone: 'subtle' },
      ],
    },
  };

  let guests = $state(tunnel.guests);
  let joined = $state(tunnel.joinedHost);
  let address = $state(tunnel.joinedAddress);
  $effect(() =>
    tunnel.subscribe(() => {
      guests = tunnel.guests;
      joined = tunnel.joinedHost;
      address = tunnel.joinedAddress;
    }),
  );

  /** Shared from this PC: its guests are listed. Otherwise this PC joined someone's. */
  const offer = $derived(app.me?.tunnel ?? null);
  const others = $derived(offer ? guests : joined ? [joined] : []);

  // How far away each is, asked every two seconds while the widget is there.
  let pings = $state<Record<string, number | null>>({});
  $effect(() => {
    const ids = others;
    let gone = false;
    const ask = async () => {
      const got = await Promise.all(ids.map(async (id) => [id, await tunnel.latency(id)] as const));
      if (!gone) pings = Object.fromEntries(got);
    };
    void ask();
    const timer = setInterval(ask, 2000);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  });

  const nameOf = (id: string) => displayName(app.person(id) ?? { name: 'Someone' });
  const ping = (id: string) => (typeof pings[id] === 'number' ? `${pings[id]} ms` : '');
  const people = $derived(others.map((id) => ({ id, name: nameOf(id), ping: ping(id) })));
  const scope = $derived.by<Scope>(() => {
    const theirs = joined ? app.person(joined)?.tunnel : null;
    const group = offer ? app.social?.groups.find((g) => g.id === offer.group)?.name : null;
    return {
      state: {
        host: !!offer,
        title: offer ? `Tunnel · ${offer.name}` : `${nameOf(joined ?? '')}’s tunnel${theirs ? ` · ${theirs.name}` : ''}`,
        status: offer ? `${offer.proto === 'both' ? 'TCP and UDP' : offer.proto.toUpperCase()} ${offer.port}, shared with ${group ?? 'the group'}.` : address ? `Connect your game to ${address}.` : 'Joining…',
        people,
        count: offer ? `${guests.length} connected` : ping(joined ?? ''),
      },
      settings: {},
      grants: {},
      place: 'chat',
    };
  });

  async function act(action: string, value: unknown) {
    if (action === 'kick' && typeof value === 'string') tunnel.kick(value);
    else if (action === 'leave') tunnel.leave();
    else if (action === 'stop') {
      tunnel.stopHosting();
      await invoke('tunnel_stop_offer').catch((e) => app.fail(String(e)));
      await app.refresh();
    }
  }
</script>

<WidgetFrame {bundle} {scope} name="Tunnel" small={shares.isSmall(TUNNEL_WIDGET)} onfold={() => shares.fold(TUNNEL_WIDGET)} onaction={act} />
