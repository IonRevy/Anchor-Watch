// The app's own notice of a plugin someone in the call is using that this PC does not
// have, or has in another version. Nothing of it is in a plugin: it is made from the
// plugin's id and version as the call carries them, for any plugin, whatever it is
// used for (a game, a share with or without a widget). Each is told once in a notice with
// Acknowledge and Request plugin (`PluginNeedWidget.svelte`), which goes small when it is
// acknowledged (by the user, or by its 30 seconds running out) and can be opened again to
// ask for the plugin later. Nothing is fetched unasked: what is asked of the other PC
// before that is only how it describes the plugin (its name, version, size and its
// maker's download page).
//
// A built-in part, or a plugin that is here and switched off, is the user's own to switch
// on: there is no notice for those.
import { invoke, isTauri } from '@tauri-apps/api/core';
import { app } from './app.svelte';
import { gameApps } from './gameApps.svelte';
import { shares } from './plugin-share.svelte';
import { BUILT_IN, plugins } from './plugins.svelte';

/** How long the notice waits for an answer before it is taken as acknowledged. */
export const NEED_ASK_MS = 30_000;

/** A plugin as its holder describes it to someone who asks (`plugin_offer`). */
export interface PluginOffer {
  id: string;
  name: string;
  version: string;
  size: number;
  hash: string;
  page: string | null;
}

export interface PluginNeed {
  /** `<who>:<plugin>`. */
  key: string;
  plugin: string;
  /** Who is using it. */
  from: string;
  /** What they use it for, when that has a name ("Chess"). */
  what: string | null;
  /** The version here, when the plugin is here in another version than theirs. */
  have: string | null;
  /** Their version, when it is known. */
  version: string | null;
  /** There is none here, or theirs is newer than the one here. */
  kind: 'missing' | 'newer';
}

/** Whether version `a` (`major.minor.patch`) is newer than `b`. */
export function newer(a: string, b: string): boolean {
  const x = a.split('.').map(Number);
  const y = b.split('.').map(Number);
  for (let i = 0; i < 3; i++) if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0);
  return false;
}

class PluginNeeds {
  acknowledged = $state<Record<string, true>>({});
  /** Opened again from its small form. */
  opened = $state<Record<string, true>>({});
  /** Request plugin was pressed: the fetch's own notice shows. */
  requesting = $state<Record<string, true>>({});
  /** How each holder describes its plugin, once asked; null while it is not known. */
  offers = $state<Record<string, PluginOffer | null>>({});

  /** One for each plugin that is used in the call and is not here. */
  get all(): PluginNeed[] {
    const me = app.me?.id;
    const out: PluginNeed[] = [];
    const add = (from: string, plugin: string, what: string | null, version: string | null) => {
      if (from === me || BUILT_IN.some((b) => b.id === plugin) || out.some((n) => n.plugin === plugin)) return;
      const here = plugins.installed.find((p) => p.id === plugin);
      // Here and off is the user's choice; here in the same version, or a newer one (they
      // are the one to upgrade), is not lacking.
      if (here && (!here.on || !version || !newer(version, here.version))) return;
      const kind = here ? 'newer' : 'missing';
      out.push({ key: `${from}:${plugin}`, plugin, from, what, have: here?.version ?? null, version, kind });
    };
    for (const g of Object.values(gameApps.games)) add(g.host, g.part.split('/')[0], g.name, g.version);
    for (const [from, part] of Object.entries(shares.lacking)) add(from, part.split('/')[0], null, null);
    return out;
  }

  has(plugin: string): boolean {
    return this.all.some((n) => n.plugin === plugin);
  }

  isSmall(n: PluginNeed): boolean {
    return !!this.acknowledged[n.key] && !this.opened[n.key] && !this.requesting[n.key];
  }

  acknowledge(n: PluginNeed) {
    this.acknowledged = { ...this.acknowledged, [n.key]: true };
    this.opened = without(this.opened, n.key);
    this.requesting = without(this.requesting, n.key);
  }

  /** The button that makes it smaller or whole again. */
  fold(n: PluginNeed) {
    if (!this.acknowledged[n.key] || !this.isSmall(n)) return this.acknowledge(n);
    this.opened = { ...this.opened, [n.key]: true };
  }

  request(n: PluginNeed) {
    this.requesting = { ...this.requesting, [n.key]: true };
  }

  /** Asks the holder how it describes the plugin, once. */
  describe(n: PluginNeed) {
    if (n.key in this.offers) return;
    this.offers = { ...this.offers, [n.key]: null };
    if (!isTauri()) return void (this.offers = { ...this.offers, [n.key]: { id: n.plugin, name: 'Castaway', version: '0.29.0', size: 1_900_000, hash: '', page: 'https://example.com/castaway' } });
    invoke<PluginOffer>('plugin_offer', { from: n.from, id: n.plugin }).then(
      (offer) => (this.offers = { ...this.offers, [n.key]: offer }),
      () => {},
    );
  }
}

function without(all: Record<string, true>, key: string): Record<string, true> {
  const { [key]: _, ...rest } = all;
  return rest;
}

export const pluginNeeds = new PluginNeeds();
