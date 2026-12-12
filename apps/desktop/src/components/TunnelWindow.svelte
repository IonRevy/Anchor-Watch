<script lang="ts">
  /**
   * The tunnel: share a game server on this PC with the group, or join one a member shares.
   * No router port is opened: joining opens the port on your own PC only (localhost), and
   * connections travel to the host over an encrypted link between your two apps. That link
   * needs the two PCs to reach each other: on the same network they always do; over the
   * internet most home routers let them, some mobile and shared connections do not.
   */
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { onMount } from 'svelte';
  import { app } from '../lib/app.svelte';
  import { tunnel } from '../lib/rtc';
  import { displayName, type Person, type TunnelOffer } from '../lib/social';
  import Icon from './Icon.svelte';
  import Popover from './Popover.svelte';
  import Select from './Select.svelte';

  interface Listening {
    port: number;
    proto: 'tcp' | 'udp' | 'both';
    app: string;
  }

  let ports = $state<Listening[]>([]);
  let chosen = $state<Listening | null>(null);
  let manualPort = $state('');
  let manualProto = $state<'tcp' | 'udp' | 'both'>('tcp');
  let name = $state('');
  let joined = $state<{ host: string; address: string } | null>(null);
  let busy = $state(false);
  let guests = $state<string[]>([]);

  const g = $derived(app.currentGroup);
  const me = $derived(app.me);
  /** An offer as a member's presence carries it, checked field by field: it comes from their app, not ours. */
  function validOffer(t: unknown, group: string | undefined): t is TunnelOffer {
    if (!t || typeof t !== 'object' || !group) return false;
    const o = t as Record<string, unknown>;
    return o.group === group && typeof o.name === 'string' && Number.isInteger(o.port) && (o.port as number) >= 1 && (o.port as number) <= 65535 && ['tcp', 'udp', 'both'].includes(o.proto as string);
  }

  const offers = $derived((g?.members ?? []).filter((m): m is Person & { tunnel: TunnelOffer } => !m.me && m.state !== 'offline' && validOffer(m.tunnel, g?.id)));

  // The tunnel can be left from its widget too, or end by itself: this window follows.
  onMount(() =>
    tunnel.subscribe(() => {
      guests = tunnel.guests;
      const host = tunnel.joinedHost;
      const address = tunnel.joinedAddress;
      if (!host) joined = null;
      else if (address) joined = { host, address };
    }),
  );
  onMount(async () => {
    if (isTauri()) ports = await invoke<Listening[]>('listening_ports').catch(() => []);
    // The browser preview has no programs to list: two stand-ins.
    else ports = [{ port: 25565, proto: 'tcp', app: 'java.exe' }, { port: 7777, proto: 'udp', app: 'SkyRacersServer.exe' }];
    guests = tunnel.guests;
    const host = tunnel.joinedHost;
    if (host && isTauri()) {
      const st = await invoke<{ joined: { port: number } | null }>('tunnel_status');
      if (st.joined) joined = { host, address: `localhost:${st.joined.port}` };
    }
  });

  async function offer() {
    if (!g) return;
    const port = chosen?.port ?? Number(manualPort.trim());
    const proto = chosen?.proto ?? manualProto;
    if (!Number.isInteger(port) || port < 1 || port > 65535) return app.say(chosen ? 'Pick the game server, or type its port.' : 'Type a port between 1 and 65535.');
    busy = true;
    try {
      await invoke('tunnel_offer', { group: g.id, port, proto, name: name.trim() || chosen?.app.replace(/\.exe$/i, '') || 'Game server' });
      await app.refresh();
      app.say(`Shared with ${g.name}. Members see it in their tunnel menu.`);
    } catch (e) {
      app.fail(String(e));
    } finally {
      busy = false;
    }
  }

  async function stop() {
    tunnel.stopHosting();
    await invoke('tunnel_stop_offer');
    await app.refresh();
  }

  async function join(p: Person & { tunnel: TunnelOffer }) {
    busy = true;
    try {
      const j = await tunnel.join(p.id, p.tunnel.port, p.tunnel.proto);
      joined = { host: p.id, address: j.address };
      await navigator.clipboard.writeText(j.address).catch(() => {});
    } catch (e) {
      app.fail(String(e));
    } finally {
      busy = false;
    }
  }

  function leave() {
    tunnel.leave();
    joined = null;
  }
</script>

<Popover onclose={() => (app.popup = null)} at="panel" width={440}>
  <span class="title"><Icon name="chevrons-left-right-ellipsis" size={22} /> Tunnel</span>
  <p class="muted">Play on a game server one member runs, as if you were on the same network. Nothing is opened on anyone's router. It works between members whose PCs can reach each other: always on the same network; over the internet with most home routers, though not with some mobile or shared connections.</p>

  {#if offers.length || joined}
    <span class="sub">Shared in {g?.name}</span>
    {#each offers as p (p.id)}
      <div class="row">
        <div class="grow">
          <div>{p.tunnel.name}</div>
          <div class="muted">{displayName(p)} · {p.tunnel.proto.toUpperCase()} {p.tunnel.port}</div>
        </div>
        {#if joined?.host === p.id}
          <button class="btn" onclick={leave}>Leave</button>
        {:else}
          <button class="btn primary" disabled={busy} onclick={() => join(p)}>Join</button>
        {/if}
      </div>
    {/each}
    {#if joined}
      <p class="ok">Connect your game to <b class="addr">{joined.address}</b> (copied).</p>
    {/if}
  {/if}

  <span class="sub">Share a game server on this PC</span>
  {#if me?.tunnel}
    <div class="row">
      <div class="grow">
        <div>{me.tunnel.name}</div>
        <div class="muted">{me.tunnel.proto.toUpperCase()} {me.tunnel.port} · {guests.length} {guests.length === 1 ? 'member' : 'members'} connected</div>
      </div>
      <button class="btn danger" onclick={stop}>Stop sharing</button>
    </div>
  {:else}
    <div class="ports">
      {#each ports as p (p.app + p.port)}
        <button class="port" class:on={chosen === p} onclick={() => (chosen = chosen === p ? null : p)}>
          <span class="grow">{p.app}</span>
          <span class="muted">{p.proto.toUpperCase()} {p.port}</span>
        </button>
      {:else}
        <p class="muted">No programs are waiting for connections. Start the game server, or type its port.</p>
      {/each}
    </div>
    {#if !chosen}
      <div class="manual">
        <input class="field" placeholder="Port, like 25565" bind:value={manualPort} inputmode="numeric" pattern="[0-9]*" />
        <Select
          class="proto"
          bind:value={manualProto}
          options={[
            { value: 'tcp', label: 'TCP' },
            { value: 'udp', label: 'UDP' },
            { value: 'both', label: 'Both' },
          ]}
        />
      </div>
    {/if}
    <input class="field" placeholder="Name it (e.g. Minecraft)" bind:value={name} maxlength="40" />
    <button class="btn primary" disabled={busy || (!chosen && !manualPort)} onclick={offer}>Share with {g?.name ?? 'the group'}</button>
  {/if}
</Popover>

<style>
  .title {
    display: flex;
    align-items: center;
    gap: var(--gap);
    font-size: var(--fs-lg);
  }
  p {
    margin: 0;
  }
  .sub {
    margin-top: var(--btn-gap);
    color: var(--c-subtle);
  }
  .row {
    display: flex;
    align-items: center;
    gap: var(--step);
    padding: var(--pad-1) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .ports {
    display: flex;
    flex-direction: column;
    gap: var(--gap-sm);
    max-height: 200px;
    overflow-y: auto;
  }
  .port {
    display: flex;
    gap: var(--step);
    padding: var(--btn-gap) var(--pad-1);
    border: var(--border-w) solid var(--border);
    border-radius: var(--r-sm);
    background: none;
    text-align: left;
  }
  .port:hover {
    background: var(--c-overlay);
  }
  .port.on {
    border-color: var(--c-iris);
    background: var(--c-overlay);
  }
  .manual {
    display: flex;
    gap: var(--gap);
  }
  .manual :global(.proto) {
    width: 110px;
  }
  .ok {
    color: var(--c-foam);
  }
  .addr {
    user-select: text;
  }
</style>
