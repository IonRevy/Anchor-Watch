<script lang="ts">
  /**
   * Settings › Network: the switch that lets friends and viewers on other networks reach
   * this PC. On, the router is asked to forward the app's ports and what came of it is
   * shown: reachable (with the address), a shared address (the provider's, or a second
   * router's), not forwarded (with the ports to forward by hand), or no internet.
   * Below it, the DHT switch and "Help friends connect": whether this PC relays friends'
   * calls and streams, with its address, cap and users while it does.
   */
  import { onDestroy, onMount } from 'svelte';
  import { dhtEnabled, liveStatus, relayStatus, setDhtEnabled, setHelpFriends, setInternet, setRelayCap, type InternetView, type RelayStatus } from '../../lib/backend';
  import { fileLimit, setFileLimit } from '../../lib/social';
  import Switch from '../Switch.svelte';

  const LABEL = 'Let friends reach me from other networks';
  const DHT_LABEL = 'Find friends through the BitTorrent network';
  const RELAY_LABEL = 'Help friends connect';
  let dht = $state(true);

  // The biggest file this user sends: a number and its unit.
  const UNITS = [
    { id: 'KB', bytes: 1024 },
    { id: 'MB', bytes: 1024 ** 2 },
    { id: 'GB', bytes: 1024 ** 3 },
  ];
  let limit = $state<{ amount: number; unit: string } | null>(null);

  /** `bytes` in the largest unit it is a round enough number of. */
  function shownLimit(bytes: number) {
    const unit = [...UNITS].reverse().find((u) => bytes >= u.bytes && Number.isInteger((bytes / u.bytes) * 100)) ?? UNITS[0];
    return { amount: Math.round((bytes / unit.bytes) * 100) / 100, unit: unit.id };
  }

  async function changeLimit(amount: number, unit: string) {
    const size = UNITS.find((u) => u.id === unit) ?? UNITS[1];
    const wanted = Math.round((Number.isFinite(amount) && amount > 0 ? amount : 1) * size.bytes);
    try {
      // What comes back is what holds (1 KB at least, 64 GB at most).
      const kept = await setFileLimit(wanted);
      limit = kept === wanted ? { amount: Math.round((kept / size.bytes) * 100) / 100, unit } : shownLimit(kept);
    } catch (e) {
      problem = e instanceof Error ? e.message : String(e);
    }
  }
  /** While the router is being asked, the answer is looked up again this often; so is
   *  the relay while it is on. */
  const POLL_MS = 2000;

  let view = $state<InternetView | null>(null);
  let busy = $state(false);
  let problem = $state('');
  let poll: ReturnType<typeof setTimeout> | undefined;
  let relay = $state<RelayStatus | null>(null);
  let relayPoll: ReturnType<typeof setTimeout> | undefined;

  /** The switch shows on whenever reachability was asked for, whatever came of it. */
  const on = $derived(!!view && view.state !== 'off');

  onMount(async () => {
    view = (await liveStatus().catch(() => null))?.internet ?? null;
    if (view?.state === 'opening') later();
    dht = await dhtEnabled().catch(() => true);
    relay = await relayStatus().catch(() => null);
    if (relay?.on) relayLater();
    limit = shownLimit(await fileLimit().catch(() => 100 * 1024 ** 2));
  });

  async function toggleDht(want: boolean) {
    try {
      dht = await setDhtEnabled(want);
    } catch (e) {
      problem = e instanceof Error ? e.message : String(e);
    }
  }

  onDestroy(() => {
    clearTimeout(poll);
    clearTimeout(relayPoll);
  });

  /** Looks the relay up again while it is on: its users and their rates change. */
  function relayLater() {
    clearTimeout(relayPoll);
    relayPoll = setTimeout(async () => {
      relay = (await relayStatus().catch(() => null)) ?? relay;
      if (relay?.on) relayLater();
    }, POLL_MS);
  }

  async function toggleRelay(want: boolean) {
    problem = '';
    clearTimeout(relayPoll);
    try {
      relay = await setHelpFriends(want);
    } catch (e) {
      problem = e instanceof Error ? e.message : String(e);
    }
    if (relay?.on) relayLater();
  }

  /** Saves the cap as typed, kept to 1–100 Mbit/s. */
  async function changeCap(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const mbps = Math.min(100, Math.max(1, Math.round(Number(input.value)) || 1));
    input.value = String(mbps);
    try {
      relay = await setRelayCap(mbps);
    } catch (err) {
      problem = err instanceof Error ? err.message : String(err);
    }
  }

  /** Looks the answer up again while the router is still being asked. */
  function later() {
    clearTimeout(poll);
    poll = setTimeout(async () => {
      view = (await liveStatus().catch(() => null))?.internet ?? view;
      if (view?.state === 'opening') later();
    }, POLL_MS);
  }

  async function toggle(want: boolean) {
    if (busy) return;
    busy = true;
    problem = '';
    clearTimeout(poll);
    try {
      view = await setInternet(want);
      if (view.state === 'opening') later();
    } catch (e) {
      problem = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="toggle"><Switch checked={on} label={LABEL} onchange={toggle} /><span>{LABEL}</span></div>
{#if view?.state === 'opening'}
  <p class="muted">Asking your router to open the app's ports…</p>
{:else if view?.state === 'open'}
  <p class="ok">Reachable at <span class="addr">{view.address}</span> ({view.how}).</p>
{:else if view?.state === 'shared'}
  <p class="muted">Your router's address ({view.routerIp}) is shared with other homes, so it cannot open ports to this PC. Friends on other networks may not always reach you.</p>
{:else if view?.state === 'notForwarded'}
  <p class="muted">Your router did not open the ports ({view.reason}). Forward ports {view.signalPort} and {view.mediaPort} (TCP and UDP) to {view.localIp} in its settings. Your internet address is {view.publicIp}.</p>
{:else if view?.state === 'offline'}
  <p class="err">No internet connection: {view.reason}</p>
{:else}
  <p class="muted">Asks your router to open the app's ports, so friends and viewers outside your home network can connect.</p>
{/if}
<div class="toggle"><Switch checked={dht} label={DHT_LABEL} onchange={toggleDht} /><span>{DHT_LABEL}</span></div>
<p class="muted">Keeps a note of where you are on the public BitTorrent network, readable only by your friends and groups, so they can find you when your address changes.</p>
<div class="toggle"><Switch checked={!!relay?.on} label={RELAY_LABEL} onchange={toggleRelay} /><span>{RELAY_LABEL}</span></div>
{#if relay?.on && relay.eligible}
  <p class="ok">Relaying at <span class="addr">{relay.address}</span> for up to {relay.slots} friends.</p>
  <label class="cap">Up to <input class="field" type="number" min="1" max="100" step="1" value={relay.capMbps} onchange={changeCap} /> Mbit/s</label>
  {#if relay.users.length}
    <ul class="users">
      {#each relay.users as u (u.id)}
        <li>{u.name}: {u.rateMbps.toFixed(1)} Mbit/s now, {Math.round(u.totalMb)} MB so far</li>
      {/each}
    </ul>
  {/if}
{:else if relay?.on}
  <p class="muted">{relay.why}</p>
{:else}
  <p class="muted">Friends who cannot reach each other directly send their calls and streams through this PC, using your upload. Needs the first switch on and open ports.</p>
{/if}
{#if limit}
  <label class="lbl" for="file-limit">Largest file you send</label>
  <div class="cap">
    <input id="file-limit" class="field" type="number" min="1" step="any" value={limit.amount} onchange={(e) => limit && changeLimit(Number(e.currentTarget.value), limit.unit)} />
    <select class="field unit" aria-label="Unit" value={limit.unit} onchange={(e) => limit && changeLimit(limit.amount, e.currentTarget.value)}>
      {#each UNITS as u (u.id)}<option value={u.id}>{u.id}</option>{/each}
    </select>
  </div>
  <p class="muted">Files you send in chats can be this large. What friends send you is not limited by it.</p>
{/if}
{#if problem}
  <p class="err" role="alert">{problem}</p>
{/if}

<style>
  .addr {
    user-select: text;
  }
  .cap {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .cap .field {
    width: 80px;
  }
  .cap .unit {
    width: 76px;
  }
  .users {
    margin: 0;
    padding-left: 20px;
  }
</style>
