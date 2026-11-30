// Plugins: extra parts of the app that are off until turned on in Settings › System ›
// Plugins. The Stream Studio and Web Widgets are built in, and which built-in parts are on is kept in
// this page's storage. Installed plugins (`.awp` files) are the back end's
// (`plugins.rs`): it reads them, keeps whether each is on and the values of its
// variables, and runs the check each carries for what it needs on this PC. Checks run
// only from the Plugins page, and one that passed is not run again until the plugin
// changes.
import { invoke, isTauri } from '@tauri-apps/api/core';

const KEY = 'aw.plugins';

export type BuiltInId = 'studio' | 'web-widgets';

export interface BuiltIn {
  id: BuiltInId;
  name: string;
  what: string;
  /** Where its settings are, for its window, when they have a place of their own in Settings; without it they are in the window itself. */
  settingsAt?: string;
}

export const BUILT_IN: BuiltIn[] = [
  {
    id: 'studio',
    name: 'Stream Studio',
    what: 'Scenes, sources and an audio mixer for streaming to Twitch, YouTube or Kick, and for recording. Adds the Studio panel under the member list and the Studio tab here in Settings.',
    settingsAt: 'Its settings are in Settings › Studio, which is there while it is on.',
  },
  {
    id: 'web-widgets',
    name: 'Web Widgets',
    what: 'Shows web pages as widgets in the Studio’s panels: the pop-out pages of a streaming service’s dashboard (stream info, quick actions, the activity feed, the ad manager), or any other page with an https address. Make them in its settings.',
  },
];

/** One setting a plugin declares in its plugin.toml: its own (`[[plugin.setting]]`) or a filter's (`[[effect.setting]]`). */
export interface PluginSetting {
  key: string;
  name: string;
  /** `color`: the number 0xRRGGBB. */
  kind: 'slider' | 'switch' | 'choice' | 'color';
  min?: number;
  max?: number;
  step?: number;
  unit?: string;
  choices?: string[];
  about?: string;
  /** A widget's setting about one place it is drawn: offered only there. */
  place?: 'chat' | 'studio';
  default: number;
}

/** The roles the app offers: where a plugin's part can be used (aw-plugin's `ROLES`). */
export type RoleName =
  | 'studio.video-filter'
  | 'studio.audio-filter'
  | 'voice.noise-suppressor'
  | 'chat.widget'
  | 'studio.video-source'
  | 'voice.shared-audio'
  | 'studio.audio-source'
  | 'game.controller'
  | 'game.app'
  | 'video.h264-encoder'
  | 'video.hevc-encoder'
  | 'video.hevc-decoder'
  | 'studio.automation';

/** Something a sharer can let other people do, in the plugin's words. */
export interface ShareGrant {
  id: string;
  name: string;
}

/** One packet a share sends: who sends it, how large it may be, the grant a listener needs. */
export interface SharePacket {
  name: string;
  from: 'host' | 'listener';
  size: number;
  needs?: string;
}

/** A share part's details: whose sound, the widget it fills, its grants and packets. */
export interface ShareInfo {
  program: string;
  widget: string | null;
  /** Its plugin links it to the program on this PC. */
  link: boolean;
  grants: ShareGrant[];
  packets: SharePacket[];
}

/** One place a part is used, and the kinds of source it is offered for (none: all). */
export interface PluginRole {
  name: RoleName;
  sources?: string[];
}

export interface PluginPart {
  id: string;
  name: string;
  about: string | null;
  kind: 'effect' | 'suppressor' | 'widget' | 'share' | 'controller' | 'encoder' | 'decoder' | 'automation' | 'source' | 'game';
  /** This version of the app can use this kind of part here. */
  runs: boolean;
  /** Where the app uses it. */
  roles: PluginRole[];
  /** The filter's settings. */
  settings: PluginSetting[];
  /** What a new filter of it starts with: set in the plugin's window; each source has its own in the Effects window. */
  values: Record<string, number>;
  /** Why it cannot be used on this PC: a dependency it needs is missing. */
  unavailable: string | null;
  /** What last went wrong while it ran (its helper stopped, a source it could not take). */
  problem: string | null;
  /** For a source: the texts it declares (a title), and what each is set to. The same on every layer of it. */
  texts: { key: string; name: string; most?: number; about?: string; default: string }[];
  textValues: Record<string, string>;
  /** For a source: the size it starts at on the canvas, in pixels; null: as large as the canvas. */
  size: [number, number] | null;
  /** For a share part. */
  share: ShareInfo | null;
  /** For a game part: its page (a path in the plugin), its glyph (SVG text, made safe) and how many people it takes. */
  game: { page: string; glyph: string | null; most: number } | null;
}

/** Something in the Studio a list's row picked: by the Studio's own ids, with its name as it was then. */
export interface StudioPick {
  scene?: number;
  layer?: number;
  effect?: number;
  source?: number;
  name?: string;
}

/** One field of a list's rows (`[[plugin.list.field]]`). */
export interface PluginListField {
  key: string;
  name: string;
  kind: 'text' | 'choice' | 'slider' | 'switch' | 'studio';
  about?: string;
  min?: number;
  max?: number;
  step?: number;
  unit?: string;
  choices?: string[];
  /** What a `studio` field picks. */
  pick?: 'layer' | 'effect' | 'scene' | 'audio-source';
  /** A text field's longest text. */
  most?: number;
  hint?: string;
  /** Shown only while the choice field named is at one of these. */
  when?: { field: string; is: number[] };
  default?: number;
  default_text?: string;
}

/** A list the user fills in, in the plugin's window (`[[plugin.list]]`). */
export interface PluginList {
  key: string;
  name: string;
  about?: string;
  /** What one row is called. */
  row: string;
  max: number;
  field: PluginListField[];
}

/** One row: a value for each field, by its key. */
export type Row = Record<string, number | string | StudioPick | null>;

export interface MissingDependency {
  id: string;
  name: string;
  note: string | null;
  kind: 'software' | 'hardware' | 'system';
  /** What its button does, as the plugin chose: a direct download, or a page. */
  link: 'download' | 'page' | null;
  /** The download's label, for a direct download. */
  download: string | null;
  /** Where the link leads. */
  host: string | null;
}

export interface InstalledPlugin {
  id: string;
  name: string;
  version: string;
  /** Changes when its files do. */
  fingerprint: string;
  author: string;
  description: string;
  /** Who and what it credits, as its licenses ask: shown under the description, each linking to its repository or site. */
  credits: { name: string; url: string; host: string | null }[];
  /** In developer mode: read from where it is made (its .awp, or the folder of its files), not installed. */
  dev: boolean;
  /** That file or folder, which its reload reads again. */
  folder: string | null;
  /** It can be deleted (an installed file) or taken out of developer mode (a folder added here). */
  removable: boolean;
  /** Turned on by the user. */
  wanted: boolean;
  /** On and working. */
  on: boolean;
  /** The plugin's own settings, one value each for the whole plugin, set in its window only. */
  settings: PluginSetting[];
  values: Record<string, number>;
  /** The lists it declares, and each one's rows. */
  lists: PluginList[];
  rows: Record<string, Row[]>;
  /** What it is allowed, in words. */
  permissions: string[];
  parts: PluginPart[];
  check: 'none' | 'unchecked' | 'checking' | 'passed' | 'failed';
  /** What its check said, when it did not pass. */
  reason: string | null;
  missing: MissingDependency[];
  /** Why it cannot be turned on. */
  blocked: string | null;
  native: boolean;
}

/** A plugin file that could not be read, and why. */
export interface RefusedPlugin {
  file: string;
  name: string | null;
  reason: string;
  /** An installed file, so it can be deleted (not a folder being written). */
  deletable: boolean;
  /** The folder of a plugin in developer mode: it can be read again, or taken out. */
  folder: string | null;
}

interface PluginList_ {
  plugins: InstalledPlugin[];
  refused: RefusedPlugin[];
}

function read(): BuiltInId[] {
  try {
    const on = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return Array.isArray(on) ? BUILT_IN.map((p) => p.id).filter((id) => on.includes(id)) : [];
  } catch {
    return [];
  }
}

/** Something it needs is missing (or its check could not tell): the red bubble. */
export const needsAttention = (p: InstalledPlugin) => p.missing.length > 0 || p.check === 'failed';

class Plugins {
  on = $state<BuiltInId[]>(read());
  installed = $state<InstalledPlugin[]>([]);
  refused = $state<RefusedPlugin[]>([]);
  checking = $state(false);

  /** Whether a built-in part is on. */
  has(id: BuiltInId): boolean {
    return this.on.includes(id);
  }

  set(id: BuiltInId, on: boolean) {
    this.on = on ? [...this.on.filter((x) => x !== id), id] : this.on.filter((x) => x !== id);
    try {
      localStorage.setItem(KEY, JSON.stringify(this.on));
    } catch {
      // Not kept: it holds until the app closes.
    }
  }

  private take(list: PluginList_) {
    this.installed = list.plugins;
    this.refused = list.refused;
  }

  async load() {
    if (isTauri()) this.take(await invoke<PluginList_>('plugins_list'));
  }

  /** Runs the checks that are due: plugins that have not passed as they are now. */
  async check() {
    if (!isTauri()) return;
    this.checking = true;
    try {
      this.take(await invoke<PluginList_>('check_plugins'));
    } finally {
      this.checking = false;
    }
  }

  async turn(id: string, on: boolean) {
    this.take(await invoke<PluginList_>('set_plugin_on', { id, on }));
  }

  /** The list again, quietly: for a window that shows what went wrong while a part ran. */
  async refresh() {
    try {
      await this.load();
    } catch {
      // Shown as it was.
    }
  }

  /** The plugin's own settings (stored as `plugins.settings`). */
  async setSettings(id: string, values: Record<string, number>) {
    this.take(await invoke<PluginList_>('set_plugin_settings', { id, values }));
  }

  /** The texts of one of its source parts (stored as `plugins.texts`). */
  async setPartTexts(id: string, part: string, texts: Record<string, string>) {
    this.take(await invoke<PluginList_>('set_part_texts', { id, part, texts }));
  }

  /** The rows of one of its lists (stored as `plugins.lists`). */
  async setList(id: string, list: string, rows: Row[]) {
    this.take(await invoke<PluginList_>('set_plugin_list', { id, list, rows }));
  }

  /** What one of its parts starts with where it is used (stored as `plugins.parts`). */
  async setPartDefaults(id: string, part: string, values: Record<string, number>) {
    this.take(await invoke<PluginList_>('set_part_defaults', { id, part, values }));
  }

  async install(file: File) {
    this.take(await invoke<PluginList_>('install_plugin', new Uint8Array(await file.arrayBuffer())));
  }

  async remove(id: string) {
    this.take(await invoke<PluginList_>('remove_plugin', { id }));
  }

  /**
   * Developer mode: asks for a plugin's .awp and adds it where it is. The plugin is read
   * from that file from then on. False when none was chosen.
   */
  async addDev(): Promise<boolean> {
    const folder = await invoke<string | null>('pick_dev_plugin');
    if (!folder) return false;
    this.take(await invoke<PluginList_>('add_dev_plugin', { folder }));
    return true;
  }

  /** Reads a plugin in developer mode again from its folder. */
  async reloadDev(folder: string) {
    this.take(await invoke<PluginList_>('reload_dev_plugin', { folder }));
  }

  /** Takes a folder out of developer mode; its files stay as they are. */
  async removeDev(folder: string) {
    this.take(await invoke<PluginList_>('remove_dev_plugin', { folder }));
  }

  /** Deletes an installed file that could not be loaded (out of date, damaged). */
  async removeRefused(file: string) {
    this.take(await invoke<PluginList_>('remove_refused', { file }));
  }

  /** One of its credits (by its place in the list), in the default browser. */
  async openCredit(id: string, credit: number) {
    await invoke('open_plugin_credit', { id, credit });
  }

  /** A missing dependency's button: its download, or its page, in the default browser. */
  async openLink(id: string, dependency: string, download: string | null) {
    await invoke('open_plugin_link', { id, dependency, download });
  }

  /** A part by its full id, `<plugin>/<part>`, whether its plugin is on or not. */
  part(full: string): { plugin: InstalledPlugin; part: PluginPart } | null {
    const [id, partId] = full.split('/');
    const plugin = this.installed.find((p) => p.id === id);
    const part = plugin?.parts.find((x) => x.id === partId);
    return plugin && part ? { plugin, part } : null;
  }

  /**
   * The parts that fill `role`, for a source of `kind` where the role has kinds of source:
   * from plugins that are on, that this app can run and that can work on this PC. Every
   * place a plugin can be used asks this; none knows a plugin by name.
   */
  forRole(role: RoleName, kind?: string): { plugin: InstalledPlugin; part: PluginPart }[] {
    return this.installed
      .filter((p) => p.on)
      .flatMap((plugin) =>
        plugin.parts
          .filter((part) => part.runs && !part.unavailable && part.roles.some((r) => r.name === role && (!kind || !r.sources || r.sources.includes(kind))))
          .map((part) => ({ plugin, part })),
      );
  }
}

export const plugins = new Plugins();

void plugins.load().catch((e) => console.error('plugins:', e));
