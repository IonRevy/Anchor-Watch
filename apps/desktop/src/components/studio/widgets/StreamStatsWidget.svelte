<script lang="ts">
  /**
   * Stream analytics, one of the Studio's widgets: how the stream goes on each place Go
   * Live sends to, and nothing about the others. Each place is a section marked by its
   * icon on the first line: how many are watching (a service only; a server of your own
   * has no such count), the bit rate and the frames a second that leave this PC for it,
   * and the frames left out because the connection could not keep up. A figure there is
   * none of now (not live, or not connected yet) is a dash.
   *
   * The figures are the outputs' own, read each second with the Studio's other state; the
   * viewers are asked of each service every ten seconds while live, and the back end asks
   * the service itself less often than that (`stream_viewers`).
   *
   * Left of its title, where a widget's icon is, a bubble is lit, and blinks, while the
   * stream is live.
   *
   * It is the app's widget (`WidgetFrame`) with a layout made here from the places.
   */
  import WidgetFrame from '../../widget/WidgetFrame.svelte';
  import { iconSvg } from '../../../lib/icons';
  import { shares } from '../../../lib/plugin-share.svelte';
  import { serviceOf, type Target } from '../../../lib/studioSettings';
  import { services, type ServiceId } from '../../../lib/streamServices.svelte';
  import { studio } from '../../../lib/studioState.svelte';
  import { smallKey } from '../../../lib/studioWidgets.svelte';
  import type { Element, Scope, Tone, WidgetBundle } from '../../../lib/widget/layout';

  const KEY = smallKey('stream-stats');
  const VIEWERS_EVERY_MS = 10_000;
  const NONE = '–';
  const TONE: Record<Target['kind'], Tone> = { twitch: 'iris', youtube: 'love', kick: 'foam', custom: 'subtle' };

  /** The places shown: those being sent to now, or, while not live, those Go Live would send to. */
  const places = $derived.by(() => {
    const all = studio.config?.targets ?? [];
    const sent = new Set(studio.outputs.map((o) => o.id));
    return all.filter((t) => (sent.size ? sent.has(t.id) : t.on));
  });
  const live = $derived(studio.streaming && studio.outputs.length > 0);

  // How many are watching, by service, while live.
  let viewers = $state<Partial<Record<ServiceId, number | null>>>({});
  const asked = $derived(live ? [...new Set(places.map(serviceOf).filter((s): s is ServiceId => !!s))] : []);
  $effect(() => {
    const list = asked;
    if (!list.length) {
      viewers = {};
      return;
    }
    let gone = false;
    const ask = async () => {
      const got = await Promise.all(list.map(async (s) => [s, await services.viewers(s).catch(() => null)] as const));
      if (!gone) viewers = Object.fromEntries(got);
    };
    void ask();
    const timer = setInterval(ask, VIEWERS_EVERY_MS);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  });

  const count = (n: number) => n.toLocaleString();

  /** Each place's lines, as label and the state key its value is read from. */
  const sections = $derived(
    places.map((t, i) => {
      const o = studio.outputs.find((x) => x.id === t.id);
      const sending = o?.state === 'sending';
      const service = serviceOf(t);
      const watching = service ? viewers[service] : undefined;
      const rows: [string, string][] = [
        ...(service ? [['Viewers', typeof watching === 'number' ? count(watching) : NONE] as [string, string]] : []),
        ['Bitrate', sending ? `${count(o.kbps)} kb/s` : NONE],
        ['FPS', sending ? String(Math.round(o.fps)) : NONE],
        ['Dropped frames', o ? count(o.framesDropped) : NONE],
      ];
      return { key: `s${i}`, target: t, rows };
    }),
  );

  const total = $derived(Object.values(viewers).reduce<number>((sum, n) => sum + (n ?? 0), 0));

  const bundle = $derived.by<WidgetBundle>(() => {
    const element: Element[] = [
      { id: 'main', kind: 'column', gap: 2, align: 'stretch' },
      { id: 'none', kind: 'text', in: 'main', when: '{!places}', text: 'Switch on a place to stream to in Settings › Studio › Connections.', size: 'small', tone: 'muted', lines: 3 },
      // In the tab: how many are watching in all.
      { id: 'tab', kind: 'row', align: 'center' },
      { id: 'tab-text', kind: 'text', in: 'tab', text: '{watching}', size: 'small', tone: 'subtle' },
    ];
    for (const s of sections) {
      element.push({ id: s.key, kind: 'column', in: 'main', gap: 0, align: 'stretch' });
      s.rows.forEach(([label], j) => {
        const row = `${s.key}-${j}`;
        element.push({ id: row, kind: 'row', in: s.key, gap: 1, align: 'center' });
        // The place's icon marks its first line; the others start where that line's text does.
        element.push({ id: `${row}-icon`, kind: 'glyph', in: row, glyph: j === 0 ? s.target.kind : 'blank', tone: TONE[s.target.kind], label: j === 0 ? s.target.name : undefined });
        element.push({ id: `${row}-label`, kind: 'text', in: row, text: label, grow: 1, lines: 1, tone: 'subtle' });
        element.push({ id: `${row}-value`, kind: 'text', in: row, text: `{${row}}`, lines: 1 });
      });
    }
    return {
      glyphs: { twitch: iconSvg('twitch'), youtube: iconSvg('youtube'), kick: iconSvg('kick'), custom: iconSvg('rss'), blank: '<svg viewBox="0 0 24 24"></svg>' },
      pictures: {},
      layout: { head: { title: 'Stream analytics', live: '{live}', tab: 'tab' }, mode: [{ id: 'full', root: 'main' }], element },
    };
  });

  const scope = $derived.by<Scope>(() => {
    const state: Record<string, unknown> = {
      places: places.length > 0,
      live,
      watching: live && asked.length ? `${count(total)} watching` : '',
    };
    for (const s of sections) s.rows.forEach(([, value], j) => (state[`${s.key}-${j}`] = value));
    return { state, settings: {}, grants: {}, place: 'chat' };
  });
</script>

<WidgetFrame {bundle} {scope} name="Stream analytics" small={shares.isSmall(KEY)} onfold={() => shares.fold(KEY)} onaction={() => {}} />
