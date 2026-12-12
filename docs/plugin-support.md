# Plugin support in the app

This chapter describes the app's side of plugins: how the app reads a plugin file, where it keeps it, how each kind of part is loaded and run, and where the limits are. It is written from the code as it stands. How a plugin is written (the manifest in full, each part's interface, the layout language) is in `Plugins/PLUGIN-FORMAT.md`; this chapter refers to it and does not repeat it. Which plugins exist is not covered here.

## Overview

A plugin is one file, `<id>.awp`: a zip archive with a `plugin.toml` manifest at its top. The manifest declares **parts**. Each part has a **kind** (what it is made of) and one or more **roles** (where the app uses it). The app has a fixed list of roles and offers a part wherever its roles say. The app has no list of plugins and no rule for any single plugin.

The code is split like this:

| Where | What it holds |
|---|---|
| `crates/aw-plugin` | Reading an archive or a folder, the manifest and its validation, widget layouts, lists, and the message types for native programs (check, helper, encoder, decoder, controller). No app state. |
| `crates/aw-wasm` | Running WebAssembly modules in the back end: audio suppressors (`lib.rs`) and automations (`automation.rs`). |
| `crates/aw-canvas/src/canvas/plugin.rs`, `helper.rs` | Plugin shaders and helper sessions on the Studio canvas. |
| `crates/aw-mixer/src/plugin.rs` | A plugin's audio filter inside the mixer's effect chain. |
| `crates/aw-encode/src/program.rs`, `program_decoder.rs` | Driving an encoder or decoder program with shared pictures. |
| `apps/desktop/src-tauri/src/plugins.rs` | The registry: installed plugins, what is on, stored values, checks, helpers, and every plugin command the page calls. |
| `apps/desktop/src-tauri/src/plugin_exchange.rs` | Getting a plugin from someone who uses it. |
| `apps/desktop/src-tauri/src/automation.rs` | The thread that runs automations and judges what they ask for. |
| `apps/desktop/src-tauri/src/gamepages.rs` | Serving game pages and keeping a game's files. |
| `apps/desktop/src-tauri/src/hevc.rs` | Which shares go out in HEVC, decided by which plugins people have on. |
| `apps/desktop/src-tauri/src/webwidgets.rs` | The built-in Web Widgets' child web views. |
| `apps/desktop/src/lib/plugins.svelte.ts` | The page's copy of the plugin list and the calls to the back end. |
| `apps/desktop/src/lib/plugin-share.svelte.ts` | Share modules and widget sessions, run on the page. |
| `apps/desktop/src/lib/widget/*`, `apps/desktop/src/components/widget/*` | The widget runtime: bindings, drawing as elements, painting to a canvas. |
| `apps/desktop/src/lib/gameApps.svelte.ts`, `components/voice/GameAppView.svelte` | Games in a call and the frame they are shown in. |
| `apps/desktop/public/plugins/suppressor.js` | The audio worklet that runs a suppressor module on the voice microphone. |
| `apps/desktop/src/components/settings/PluginsPage.svelte`, `PluginWindow.svelte`, `PluginRows.svelte`, `components/PluginSetting.svelte`, `components/PluginNotice.svelte` | Settings, System, Plugins; the plugin's window; list rows; one setting's control; the notice that offers to get a plugin. |

Three kinds of plugin code exist, with different reach:

1. **Declared data** (manifest, layouts, lists, settings). The app reads it and draws it.
2. **Sandboxed code**: WGSL shaders, WebAssembly modules, and game pages in a closed frame.
3. **Native programs**, which run as ordinary processes with the user's rights. They need the `native_code` permission.

## The `.awp` archive as the app reads it

### The zip reader

`crates/aw-plugin/src/archive.rs` is the app's own zip reader. It accepts a narrow subset:

- The end record is searched for in the last `22 + 0xffff` bytes.
- Refused: archives split in parts, ZIP64 (an offset of `0xffffffff` or a count of `0xffff`), encrypted entries (flag bit 0), any compression method other than 0 (stored) and 8 (deflate), duplicate names, names that are not UTF-8, and names that fail `check_path`.
- Entries whose name ends in `/` are skipped.
- `file()` inflates with `miniz_oxide`, with the declared size as the limit, then checks the size and the CRC-32 (`crc32`).
- `MOST` is 64 MiB. It applies to the archive file and to the unpacked total. `Files::open` in `lib.rs` refuses a larger archive ("larger than 64 MB") and a folder whose files total more.

`check_path` (`lib.rs`) is the one rule for every path in a plugin: not empty, at most 200 characters, no leading `/`, no `\`, no `:`, no empty segment, no `.` or `..` segment, no control characters.

### Archive or folder

`Plugin::open` takes either an archive (`Kind::Archive`) or a folder (`Kind::Folder`) and treats them alike. A folder is read as the same set of files a packed archive would hold. The result is a `Plugin { manifest, path, kind, fingerprint }`, or a `Refused { path, id, name, reason }`.

Steps of `Plugin::open`:

1. Open the files (`Files::open`), with the size limit above.
2. Read `plugin.toml` as UTF-8.
3. Parse a lenient `Head` first, so a refused plugin can still be listed with its id and name.
4. `Manifest::parse`, which validates (next section).
5. Check that every file the manifest names for this platform exists: an effect's shader or helper, suppressor, share and automation modules, a source's helper, a widget's layout, a game's page and glyph, a controller, encoder or decoder program, and the check program.
6. Read each widget (`read_widget`): the layout, its glyphs and its pictures.
7. Validate each game glyph.
8. Require `THIRD-PARTY-NOTICES.txt` (`NOTICES`) at the top when the manifest has any credit.

### The fingerprint

The fingerprint is the first 16 bytes of a SHA-256, written as 32 hex digits. For an archive it is taken over the archive's bytes. For a folder it is taken over the files sorted by name, each as name, a zero byte, its length, then its bytes. The fingerprint identifies "this plugin as it is now". It is used for:

- the cache folder of unpacked programs and compiled modules,
- the remembered check (`CheckRecord.fingerprint`),
- shader and helper versions on the canvas,
- an automation's version,
- the address of a game's pages,
- the page's cache of widget bundles.

It says what changed, not who made it. That is the signature's work.

### The signature

`aw_plugin::sign`. A signed plugin has a file `SIGNATURE` at its top: the author's public key (P-256) and a signature, in hex, as JSON. The signature is over a fixed opening line, then every other file's name, a zero byte and its SHA-256, in name order. `Plugin::open` checks it for an archive and a folder alike and puts the key in `Plugin.signer`; a signature that does not hold is a refusal ("its files were changed after it was signed"). `sign_archive` signs an `.awp`; `examples/sign.rs` is the tool.

The app decides what a signer may do (`plugins.rs`, `not_the_authors`). For an installed plugin (not in developer mode), in `scan` and in `install_bytes`:

- no signature: refused;
- a key other than the one remembered for its id in `plugins.authors`: refused, naming both keys;
- otherwise taken, and its key remembered for its id if none was.

Deleting a plugin forgets its key (`forget`), which is how a change of keys is accepted. `OWN_KEY` is the key the project's own plugins are signed with; the plugin's window shows "Signed by Anchor Watch" for it and the key's short form for any other.

### The manifest

`crates/aw-plugin/src/manifest.rs`. Every table is read with `deny_unknown_fields`, so an unknown key refuses the plugin. `API` is `1`; a manifest with another `api` is refused. There is no code for older formats.

`Manifest` holds: `plugin` (`About`), the part lists `effect`, `suppressor`, `widget`, `share`, `controller`, `encoder`, `decoder`, `automation`, `source`, `game`, the `check` map (platform to path), `permissions` and `dependency`.

`About` holds `id`, `name`, `version`, `api`, `author`, `description`, optional `page`, and the lists `setting`, `list` and `credit`.

The platforms the format names (`PLATFORMS`) are `windows-x64` and `windows-arm64`. `platform()` gives the one this build is for.

What `validate()` enforces, in groups:

| Group | Rules |
|---|---|
| Identity | `api == API`. `id` is 3 to 32 of `a-z`, `0-9`, `-`, starting with a letter (`check_id`). `version` is `major.minor.patch` in digits. `name`, `author`, `description` are not empty. `page` is `https`, 12 to 300 characters, no white space. |
| Credits | Name up to 60 characters, no `·`, unique; `https` address; license not empty; the license is not one of `NO_CREDIT` (`0BSD`, `Unlicense`, `CC0-1.0`, `MIT-0`, `WTFPL`, `BlueOak-1.0.0`), which `credit_free()` detects. |
| Settings | Key up to 32 of `a-z0-9_`, unique. Slider: `min < max`, default in range, step fits. Color: a whole number from 0 to `WHITE` (16 777 215). Switch: 0 or 1. Choice: at least two named choices. The plugin's own settings have no `place` and there are at most `MOST_PLUGIN` (8). A part has at most `MOST_FILTER` (12). Only a widget's settings may have a `place`. |
| Parts | At least one part. Part ids unique across the plugin. Each part has at least one role, valid for its kind, with no duplicates; a role's `sources` must be a subset of what the role allows. |
| Effect | Exactly one of `shader` (needs `passes`, valid pass names, a checked path) or `helper` (no `passes` or `history`; paths under `native/<platform>/`). |
| Controller, encoder, decoder | Need a `program` map. |
| Game | `page` is `games/*.html`, `glyph` is `games/*.svg`, `most` is 1 to 64 (16 when left out). A game may declare no settings; the error text is "a game has no settings of the app's yet". |
| Source | A helper map; `size` with each side in `SOURCE_SIDE` (16 to 3840); up to `MOST_TEXTS` (4) texts, each capped at `MOST_TEXT` (200) characters, 60 when `most` is left out. |
| Helper programs | One helper program for each platform for the whole plugin. |
| Widget | `layout` is `ui/*.toml`. |
| Share | `program` is a bare file name up to 64 characters. A named `widget` must exist. An `audio.pipe` name is 1 to 64 of `A-Za-z0-9._-` and needs `local_app`. Grant ids are 1 to 24 of `a-z0-9_`, names up to 40. Packet names are 1 to 24, `size` is 1 to `MOST_PACKET` (65 536). `needs` is only for listener packets and must name a grant. |
| Permissions | Any native program requires `native_code`. `chat_send` and `studio_control` need an automation part. `stream_events` needs an automation or a source. `local_app` needs a share part. A list needs an automation. |
| Check and dependencies | Check paths are native paths. Dependency ids valid; named parts exist; platforms valid; software needs a `page` or a download; links are `https`; download labels unique. Every platform that has dependencies must have a `[check]` program. |

`Permissions::in_words()` gives the sentences the plugin's window shows: "Runs a program of its own on this PC", "Talks to another program on this PC", "Sees your stream's chat and events", "Sends chat messages as you", "Shows, hides and switches things in your Studio".

`parts_on(platform)` drops the parts that have no program for the platform: helper effects, controllers, encoders, decoders and sources. `dependencies_on(platform)` does the same for dependencies.

The comment on `About.page` says "Not asked for yet; it will be." The field is optional today. The exchange carries it in an offer; nothing else requires it.

## Installation and storage

### Folders

| What | Where |
|---|---|
| Installed plugins | `%APPDATA%\Anchor Watch\plugins\<id>.awp` (`crate::folders::data()` plus `plugins`). |
| Unpacked programs | `%LOCALAPPDATA%\Anchor Watch\plugins\<id>\<fingerprint>\` (`crate::folders::local()` plus `plugins`). |
| Compiled suppressor modules | `<cache>\<id>\<fingerprint>\compiled\<module with / as _>.sealed`: the compiled module, sealed for this Windows user (`crypto::protect`). |
| A game's kept files | `%APPDATA%\Anchor Watch\game-files\<plugin>\<game>\` (`game_files_dir`). |
| With `AW_DATA_DIR` set (test copies) | Plugins under `<dir>\plugins`, programs under `<dir>\plugin-programs`. |

### Unpacking programs

A program cannot run from inside a zip. `Plugin::native(cache)` gives the folder programs run from:

- For a folder plugin: `<path>/native/<platform>/`, in place.
- For an archive: every entry under `native/<platform>/` is unpacked to `<cache>/<id>/<fingerprint>/`. A marker file `.unpacked` says the folder is whole. Other fingerprint folders under `<cache>/<id>` are removed at that point.

`program(cache, path)` requires the `native/<platform>/` prefix. Nothing else under `native/` is read.

### What the settings database keeps

`plugins.rs` keeps eight keys, all as JSON by plugin id:

| Key | Holds |
|---|---|
| `plugins.on` | The ids that are on. |
| `plugins.settings` | The plugin's own settings, by key. |
| `plugins.parts` | Each part's starting values, by part id and key. |
| `plugins.checks` | The last check of each plugin (`CheckRecord`). |
| `plugins.lists` | The rows of each declared list. |
| `plugins.texts` | A part's texts (sources). |
| `plugins.dev` | Paths of plugins in developer mode. |
| `plugins.authors` | The key each installed plugin's id was first signed with. |

Each use's own values are kept with the use (a filter's in the scene, a widget's in the page's storage), not here.

### The registry

`Registry` in `plugins.rs` is one mutex-guarded value (`REGISTRY`) with: `dir`, `cache`, `plugins`, `refused`, `dev`, `on`, `settings`, `part_defaults`, `lists`, `texts`, `checks`, `shaders`, `helpers`, `starts`, `problems`. A counter `VERSION` is bumped by `save`; `version()` lets other threads (the automation thread) notice a change without holding the lock.

`init` sets the folders and registers `audio_part` as the mixer's loader (`aw_mixer::plugin::set_loader`).

`scan` builds the list in this order:

1. Every `*.awp` in the plugins folder, sorted.
2. In a debug build, the folders named in `AW_PLUGIN_DEV` (separated by `;`).
3. The paths in `plugins.dev`.

When two have the same id, the developer-mode one wins. Otherwise the later one is refused with "another installed plugin has the same id".

### Installing

`install_plugin` takes the file's bytes as the raw request body and calls `install_bytes`:

1. Refuse more than 64 MB.
2. Write the bytes to `.new.awp.part` in the plugins folder.
3. `Plugin::open` on it. A refused file is removed and the reason returned.
4. Rename to `<id>.awp`, replacing an installed plugin with the same id.
5. Scan again.

Installing runs nothing of the plugin. A new plugin is off.

### Removing

`remove_plugin` deletes the file and calls `Registry::forget(id)`, which removes the cache folder and the plugin's entries in `on`, `settings`, `part_defaults` and `checks`. It does not remove the plugin's entries in `lists` and `texts`; those stay in the database. `remove_refused` deletes a refused installed file. The page asks for a second click within 4 seconds before either.

`stale_files(written)` gives the clean-up tool (`cleanup.rs`) the cache folders that belong to no loaded plugin and old `.new.awp.part` files.

## Part kinds and roles

### Kinds

| Kind | Made of | Runs where | `runs` is true |
|---|---|---|---|
| `effect` (shader) | WGSL | The Studio canvas (wgpu) | Wherever the app runs |
| `effect` (helper) | Native program | Its own process, pictures lent on the graphics card | Windows only |
| `suppressor` | WebAssembly | Page audio thread (voice) and back end (`aw-wasm`, Studio audio) | Wherever the app runs |
| `widget` | TOML layout, SVG glyphs, PNG or JPEG pictures | Drawn by the page | Wherever the app runs |
| `share` | WebAssembly module, optional pipe | The page (module); back end (pipe, sound) | Windows only |
| `controller` | Native program | Its own process | Windows only |
| `encoder` | Native program | Its own process, one per stream | Windows only |
| `decoder` | Native program | Its own process, one per stream | Windows only |
| `automation` | WebAssembly | Back end (`aw-wasm`), thread "automations" | Wherever the app runs |
| `source` | Native helper program | As a helper effect on a blank layer | Windows only |
| `game` | Web page | A closed frame in the page | Wherever the app runs |

The last column is `PartView.runs` in `plugins.rs`. The app is built for Windows. The Windows-only kinds depend on `DuplicateHandle` (`Helper::lend` returns an error elsewhere) and on Direct3D shared pictures.

### Roles and where the app uses each

`ROLES` in `manifest.rs` has 14 entries with 13 distinct names; `studio.video-source` is listed for two kinds.

| Role | Kind | Where the app uses it |
|---|---|---|
| `studio.video-filter` | effect | The Studio's Effects window (`components/studio/EffectsWindow.svelte`), on sources of the kinds the part names (`camera`, `display`, `window`, `external`). Loaded on the canvas through `plugins::part` (`pipeline/scene.rs`). |
| `studio.audio-filter` | suppressor | The Effects window of a Studio audio source (`input`, `app`, `desktop`). Loaded in the mixer through `audio_part`. |
| `voice.noise-suppressor` | suppressor | Settings, Voice (`VoicePage.svelte`) as a choice of suppressor; run by `lib/microphone.ts` for calls, the test and voice memos. |
| `chat.widget` | widget | The layer over the chat (`WidgetLayer.svelte`), through `shares.chat`. |
| `studio.video-source` | widget | The Studio's Add source (`studio/AddSource.svelte`): the widget painted to a picture (`studio-feed.ts`, `widget_frame`). |
| `studio.video-source` | source | The Studio's Add source: a blank layer the part's helper draws on (`SourceRef::Helper` in `pipeline/scene.rs`). |
| `voice.shared-audio` | share | The call's source picker (`voice/SourcePicker.svelte`): a program's sound shared in a call, with the plugin's packets. |
| `studio.audio-source` | share | The Studio's Add source: the same program's sound as a Studio audio source. |
| `game.controller` | controller | Game share on the host (`game.rs`: `game_controllers`, `game_start` through `start_controllers`). |
| `game.app` | game | The game share window's Games tab (`lib/gameApps.svelte.ts`) and the frame in `GameAppView.svelte`. |
| `video.h264-encoder` | encoder | `open_encoder` in `pipeline/video.rs`, in place of the hardware encoder. |
| `video.hevc-encoder` | encoder | `open_encoder` for an HEVC Studio recording; `hevc.rs` for HEVC shares; shown in `settings/EncodeFields.svelte` and `VideoPage.svelte`. |
| `video.hevc-decoder` | decoder | `direct.rs` (a watched HEVC stream) and `clip_convert.rs` (an HEVC clip in a chat). |
| `studio.automation` | automation | The automation thread (`automation.rs`). |

No role was found declared and used nowhere. The page finds parts with `plugins.forRole(role, kind?)`; the back end looks them up by role in `encoder_program`, `controller_maker`, `audio_part`, `part` and `plugin_module`.

## Switching on and off, and "active"

A plugin is **on** when its id is in `plugins.on`. A plugin is **active** (`Registry::active`) when it is on and not blocked by its check. Every use in the app asks for active plugins only.

`set_plugin_on(id, on)`:

1. If turning on and the status is not "unchecked" and the plugin is blocked, refuse with the reason.
2. Remove the id from `on`, drop the plugin's running helper and its recorded problems.
3. If turning on, add the id.
4. Clear the shader cache and save.

Turning a plugin with an unchecked check on is allowed on purpose: being on is what lets its check run. It still does nothing until the check has passed, because `active` is false while it is blocked.

Things that react to the switch:

- The canvas asks `plugins::part` again each frame version, so a part of a plugin that went off does nothing where it was added.
- The automation thread sees `version()` change and stops or starts modules.
- `hevc::refresh` tells the node what this PC can show and share.
- On the page, `shares.check()` (called from `App.svelte`) ends widget sessions of parts that are gone.

## The check

A plugin with dependencies on this platform must carry a check program (`[check]`). The format and the messages are in `PLUGIN-FORMAT.md`, "Dependencies and the check". The app's side is `crates/aw-plugin/src/check.rs` and `run_check`, `check_plugins`, `status` and `due` in `plugins.rs`.

### Running it

`check::run(program, folder, adapter, settings, log)`:

1. Start the program in its unpacked folder with no window (`CREATE_NO_WINDOW`), stdin and stdout as pipes, stderr read as its log.
2. Send `hello` with `api`, `adapter`, `platform` and the plugin's own settings by key. `adapter` is the default graphics card's LUID as `0x` and 16 hex digits (`adapter()`).
3. Wait up to `ANSWER` (5 s) for `ready` or `unavailable`. A `ready` with another `api` is refused.
4. Send `quit`, wait `EXIT` (2 s), then kill.

A message is a 4-byte little-endian length, then that many bytes of UTF-8 JSON. `LONGEST` is `1 << 20` bytes for one message.

`Answer::Ready` has a `parts` field. `run_check` does not use it as far as was read.

### When it runs

- Never at start. Only `check_plugins`, which the Plugins page calls when it opens, after a switch was turned on for an unchecked plugin, and after a developer-mode reload. `plugin_exchange::get_plugin` also runs it through `activate`.
- `due()` picks the plugins to check: those with dependencies here, that have not passed as they are now, and that either have a record or are on. A plugin that was never turned on is never run (test `no_check_runs_for_a_plugin_that_was_never_turned_on`).
- The due checks run at once, each on its own scoped thread.
- After the checks, a plugin that is blocked is removed from `on`.

### How a result is remembered

`CheckRecord { fingerprint, passed, reason, needs, parts }` is stored in `plugins.checks`. A record counts only while its fingerprint equals the plugin's. So a pass is remembered until the plugin's files change. A failure is remembered too, and is run again each time the page opens.

`status(p)` gives one of:

| `check` | Meaning |
|---|---|
| `none` | No dependencies here; nothing to check. |
| `unchecked` | Has dependencies, no record for this fingerprint. Blocked with "Its dependencies have not been checked yet." |
| `passed` | Record for this fingerprint, passed. |
| `failed` | Record for this fingerprint, failed. `missing` lists the dependencies. If every part is covered the plugin is `blocked`; otherwise only the named parts are `unavailable`. |

A `needs` entry that names a dependency the manifest does not declare is ignored.

### Missing requirements in the page

`Missing::of` picks one link for each missing dependency: the download the check named by its label, else the dependency's `page`, else the single download when there is exactly one. `host()` gives the host name to show with it. `open_plugin_link` opens a link only when it is one the manifest declares.

`PluginsPage.svelte` shows a red bubble on the settings glyph (`needsAttention`). `PluginWindow.svelte` lists what is missing at the top of the plugin's window.

## Settings a plugin declares

There are two kinds, stored apart.

| Kind | Declared | Stored | Set with |
|---|---|---|---|
| The plugin's own | `[[plugin.setting]]`, at most 8 | `plugins.settings` | `set_plugin_settings` |
| A part's starting values | `[[<part>.setting]]`, at most 12 | `plugins.parts` | `set_part_defaults` |
| A part's texts (sources) | `[[source.text]]`, at most 4 | `plugins.texts` | `set_part_texts` |
| List rows (automations) | `[[plugin.list]]`, at most `MOST_LISTS` (2) | `plugins.lists` | `set_plugin_list` |

Every value is an `f32`. `fit_all` refuses a key the plugin does not declare and passes each value through `Setting::fit`, which keeps a slider within its ends, a switch at 0 or 1, a choice at a position it has and a color within 0 to `WHITE`.

How the page shows one setting (`components/PluginSetting.svelte`):

| `SettingKind` | Control |
|---|---|
| `Slider` | The app's `Level` slider with the declared `min`, `max`, `step` and `unit`. |
| `Switch` | The app's `Switch`. |
| `Choice` | `Segmented` for up to 4 choices, a `select` for more. |
| `Color` | A color input; the value is the color as one number. |

`PluginWindow.svelte` lays the window out in this order: missing dependencies, "Where it's used", "What it is allowed", the plugin's own settings, lists (`PluginRows.svelte`), a section for each kind of part with a Reset, the restricted people list for shares, credits, then Delete.

Lists (`crates/aw-plugin/src/list.rs`): at most `MOST_LISTS` (2) lists, `MOST_FIELDS` (14) fields a list, `MOST_ROWS` (64) rows, text up to `MOST_TEXT` (200) characters. A field is `Text`, `Choice`, `Slider`, `Switch` or `Studio`; a `Studio` field picks a `Layer`, `Effect`, `Scene` or `AudioSource`. `List::fit` keeps rows within what the list declares.

How values reach code:

- **Shader**: the plugin's own in `plugin.v0` and `plugin.v1` (8 floats), a part's in `d.p0` to `d.p2` (12 floats).
- **Helper**: the plugin's own in `hello` and later `configure`; a part's in `open` and later `set`. `set_plugin_settings` sends `configure` to a helper that is running.
- **Back-end WebAssembly**: `aw_plugin_set(position, value)` if the module exports it, and the part's own `set` export.
- **Widget layout**: `{setting.<key>}` bindings.
- **Share module**: not given (the format says "Not given yet").

## How each kind of part is loaded and run

### Shader effects

`crates/aw-canvas/src/canvas/plugin.rs`. `plugins::part` returns `PluginPart::Shader(PluginShader { version, source, passes, history, settings, plugin })`, with `version` the fingerprint.

1. The canvas builds the shader text: its own prelude (the start of `shaders.wgsl` up to the first `@fragment`), a `prev` texture (group 1, binding 2), the `PluginSettings { v0, v1 }` uniform (binding 3, 32 bytes), then the plugin's WGSL.
2. It compiles once for each version. A shader that fails to compile does nothing and logs once.
3. Passes are drawn in the declared order.
4. With `history`, a texture is kept for each (layer, part) pair, so `prev` is what the effect drew the frame before.

### Helpers (helper effects and sources)

A helper is one process for a plugin, shared by all of the plugin's helper parts. Message types are in `crates/aw-plugin/src/helper.rs`.

| To the helper (`ToHelper`) | From the helper (`FromHelper`) |
|---|---|
| `Hello`, `Configure`, `Open`, `Set`, `Frame`, `Close`, `Texts`, `Event`, `Totals`, `Resource`, `Quit` | `Ready`, `Unavailable`, `Opened`, `Failed`, `Animating` |

Starting, in `plugins.rs`:

1. The canvas asks `part(part)` for a helper part. The registry has a `HelperSlot` for the plugin: `Starting`, `Running` or `Failed`.
2. On the first ask, `start_helper` runs on its own thread: unpack, spawn, `hello`, wait for `ready`.
3. Once running, texts and totals are sent.
4. The canvas gets `PluginPart::Helper(PluginHelper { version, link, settings, premultiplied })`. `version` is `<fingerprint>/<start number>`, so a restarted helper opens its sessions afresh. `premultiplied` is true for a source.
5. A helper with no sessions for `HELPER_IDLE` (5 s) is stopped. One that stops by itself is `Failed` until the plugin is turned off and on.

The picture protocol, in `crates/aw-canvas/src/canvas/helper.rs`:

1. For each layer the part is on, the canvas makes an `Exchange`: three input and output picture pairs and one fence, made by the Direct3D 11 side (`d3d11.rs`, `set_exchange_maker`).
2. `Helper::open` lends the handles to the helper's process with `DuplicateHandle` and sends `Open { session, part, width, height, pictures, fence, settings }`.
3. For frame `n`, the canvas copies the layer into input slot `(n - 1) % 3`. Its submission signals the fence at `2n - 1`. The helper is sent `Frame { session, n, slot }`.
4. The helper writes the output of that slot and signals `2n`.
5. The canvas shows the newest finished output, one frame late. It never waits. Frame `n + 1` is sent only when `2n` was reached.
6. `LATE` is 120: after that many program frames in a row with no finished frame, the session is stopped with "The helper stopped keeping up with the picture."
7. A session is closed and opened again when the size or the version changes. Only program draws open sessions (the preview shows the newest output without sending frames).

A **source** part is a helper part on a blank, see-through layer: `scene.rs` opens `Open::Blank` with the size from `source_size(part)` and the helper is the layer's first effect. `source_moving` tells the scene whether the helper said `Animating`.

Stream events reach helpers through `feed_event`, `feed_totals` and `feed_resource` (called from `services.rs`), only for plugins with `stream_events` (`helpers_listening`).

### Suppressors

The same module runs in two places.

**In the back end** (`crates/aw-wasm/src/lib.rs`), for `studio.audio-filter`:

1. `audio_part` (the mixer's loader) finds the part, and `audio_module` loads it once for each (fingerprint, module) into `COMPILED`.
2. `AudioModule::load(bytes, kept)` takes the compiled module from `kept.read` if there is one (`Module::deserialize`); otherwise it compiles with Cranelift and hands the result to `kept.write`. A compiled module is machine code run as read, so `plugins.rs` keeps it sealed for this Windows user: a file anything else wrote or changed does not open and the module is compiled again.
3. Imports are checked: the only import allowed is `aw.log(ptr, len)`. Any other import refuses the module. A log line is cut at 2000 bytes.
4. Required exports: `memory`, `aw_api`, `aw_suppressor_new`, `aw_suppressor_buffer`, `aw_suppressor_process`, `aw_suppressor_set`, `aw_suppressor_free`. Optional: `aw_plugin_set(i32, f32)`.
5. `filter(channels, block, values, own, log)` makes one instance with `StoreLimits`: memory `MOST_MEMORY` (256 MiB), 1 memory, 4 tables, `1 << 20` table elements, 1 instance. It makes one suppressor handle for each channel. The block is 480 samples.
6. `AudioFilter::process` copies samples in, calls, copies out, and replaces a value that is not finite with 0.
7. Time: the engine uses epoch interruption with a clock thread ("plugin module clock") ticking every `TICK` (50 ms). Starting may take `START_TIME` (30 s); one call may take `CALL_TIME` (2 s). A module that runs longer is stopped.

In the mixer (`crates/aw-mixer/src/plugin.rs`), a `PluginUnit` makes the filter on its own thread. Sound passes through unchanged until the filter is ready, and after a failure.

**On the page** (`lib/microphone.ts`, `public/plugins/suppressor.js`), for `voice.noise-suppressor`:

1. The page fetches the bytes with `plugin_module` and compiles once for each `part@fingerprint` with `WebAssembly.compile`.
2. It starts the worklet `aw-plugin-suppressor` with the module, the values and the name. Only at 48 kHz.
3. The worklet instantiates with `{ aw: { log } }`, checks `aw_api() === 1`, calls `aw_suppressor_new(128)`, sets the values, and posts `ready`.
4. Each block of 128 samples is copied into the module's buffer, processed and copied out. The view is remade when the memory grew.
5. If it cannot start, the worklet posts `failed` and the page falls back to the built-in suppressor. The page waits 5 s for `ready`. If it traps while running, sound passes through and the page is told once.
6. A value change is sent as `{ set: [...] }` (`retuneSuppressor`).

The page side has no time limit on a call into the module. `PLUGIN-FORMAT.md` lists timing on the audio thread as not built.

`plugin_module` serves the bytes of a suppressor with the role `voice.noise-suppressor`, or of any share module, and nothing else.

### Widgets

A widget is data: a layout the app draws. The layout language is in `PLUGIN-FORMAT.md`, "The layout file". The app's reader is `crates/aw-plugin/src/layout.rs`.

Limits and checks in `layout.rs`:

- `MOST_ELEMENTS` 200 elements; a glyph up to `MOST_GLYPH` (16 KiB); a picture up to `MOST_PICTURE` (512 KiB).
- Element kinds: `row`, `column`, `stack`, `text`, `picture`, `glyph`, `button`, `timeline`, `list`, `draw`, `spacer`. `allowed` lists the fields each kind may have.
- A parent must be an earlier container or list, so there are no loops. A list has exactly one row child.
- Ranges: `gap` and `pad` 0 to 3, `grow` 0 to 9, `lines` 1 to 4, `height` 1 to 40. Text, label and value up to 200 characters.
- Bindings are `{name}` and `{!name}`. A name has up to 4 dot parts, each up to 32 of `a-z0-9_`. The prefixes `setting.`, `grant.` and `place.` (`PLACES` is `chat` and `studio`) are checked against what is declared; `item.` only inside a list.
- Actions are a plain key (1 to 32 of `a-z0-9_-`), `toggle:<switch>` or `open:<name>`.
- Files are under `ui/`: `.svg` glyphs, `.png`, `.jpg` or `.jpeg` pictures, and must be present.
- Modes: each root is a top-level element; all but the last need a `when`. The head has a picture or a glyph, not both, and its `tab` must be a top-level row. Every element without a parent must be a mode's root or the head's tab.

Glyphs are rewritten by `glyph(svg)`, not passed through. Only the tags in `GLYPH_TAGS` (`svg`, `g`, `path`, `circle`, `ellipse`, `rect`, `line`, `polyline`, `polygon`) and the attributes in `GLYPH_ATTRS` survive. Refused: `on*` attributes, `<`, `>` or `&` in values, `url(`, `script`, DOCTYPE, CDATA, text content, nested `svg`, attributes with a namespace. A `viewBox` is required. Fills and strokes other than `none` become `currentColor`, so a glyph takes the theme's color. `picture(bytes)` accepts PNG or JPEG by their first bytes.

`plugin_widget` hands the page a widget's bundle: the layout, the rewritten glyphs and the pictures as `data:` addresses.

On the page:

- `lib/widget/layout.ts` has the runtime helpers: `read`, `bound`, `holds`, `fill`, `valueOf`, `mode`, `children`, and `merge` (a JSON merge patch on the widget's state).
- `WidgetNode.svelte` draws one element with the app's own styles. Glyphs go in with `{@html}`, which relies on the rewrite above. An `open:` button is disabled unless its address is `https`, and its title shows the host. A list shows `LIST_ROWS` (20) rows, more on request, up to 200. Arrow keys seek a timeline by 5000 ms.
- `WidgetFrame.svelte` draws the box, the top line and the tab. These are the app's, not the plugin's.
- `WidgetLayer.svelte` places widgets over the chat, with drag and arrow-key reordering. The app's own widgets (game share, game, tunnel) use the same runtime; the page's layout types have a few things for them only (`dot`, `Head.tools`, `Head.live`) that the plugin format does not have.
- `WidgetView.svelte` connects one session to the drawing. `toggle:` flips a switch setting of this user. `open:` calls `open_widget_link`.

`open_widget_link` accepts only what `widget_link` allows: `https`, at most 2048 characters, a host, no `@`, printable ASCII; a comma is written as `%2C`. The link is opened with `explorer.exe`.

**Painting for the Studio.** A widget with the role `studio.video-source` is painted, not drawn as elements:

1. `lib/widget/studio-feed.ts` ticks every 100 ms. For each widget layer it keeps a share session running.
2. It repaints when the state or settings changed, or every `MOVING_MS` (200 ms) while a timeline moves.
3. `lib/widget/paint.ts` paints the layout to a Canvas 2D (`paintWidget`), at `FIRST_SCALE` 2, at most 3840 by 2160. A list is painted up to 50 rows. A draw list is at most 2000 items (`rect`, `line`, `path`, `text`; text cut at 200 characters).
4. The pixels go to `widget_frame`: a body of a `u16` name length, the name, `u32` width, `u32` height, then RGBA. The back end refuses a part that is not a widget with `studio.video-source` and a size over 3840 by 2160, and stores the picture as BGRA in a `WidgetPicture`.
5. The scene shows it as `Open::Widget(widget_picture(part))`.

`lib/widget/studio-settings.svelte.ts` keeps each Studio widget's look in `aw.studioWidgets`: width (`WIDGET_WIDTH`: 240 to 960 in steps of 10, 480 unless changed), background and border.

### Shares

A share is a program's sound shared in a call or the Studio, with a WebAssembly module of the plugin's that speaks to the same plugin on other PCs. The interface is in `PLUGIN-FORMAT.md`, "The share part". The module runs on the page (`lib/plugin-share.svelte.ts`).

Loading and running:

1. `Shares.use` fetches the module with `plugin_module` and instantiates it with `WebAssembly.instantiate(buf, {})`. The import object is empty, so a share module that imports anything, `aw.log` included, does not start.
2. `aw_api()` must return 1.
3. A `Session` is made as host (this PC shares) or as listener (someone else shares with a part this PC has).
4. For each call into the module (`aw_share_start`, `aw_share_from_link`, `aw_share_packet`, `aw_share_joined`, `aw_widget_action`, `aw_widget_draw`), the page writes input into `aw_share_buffer`, makes the call, and reads the outputs with `aw_share_output(i)` and `aw_share_output_len(i)`.
5. An output is one byte for the target, then a name and data, each with a `u32` length. Targets: 0 packet, 1 link line, 2 state (merge patch), 3 picture, 4 draw list.

Packets between PCs travel on the call's `plugin` data channel (`rtc.ts`, `PLUGIN_CHANNEL` 7, `sendPlugin`, `onplugin`). A frame is a kind byte (`PACKET` 1, `GRANTS` 2, `HELLO` 3), a `u16` part length and the part, for a packet a `u16` name length and the name, then the data. The app checks each packet against the manifest before the module sees it: the name is declared, the sender is the side that packet is `from`, the size is within the packet's `size`, and a listener packet with `needs` is taken only from someone the host gave that grant.

Limits on a listener's presses, kept by the host's app:

| Constant | Value | Meaning |
|---|---|---|
| `PRESS_BURST` | 5 | Presses allowed at once. |
| `PRESS_PER_SECOND` | 2 | Refill rate. |
| `SPAM_STRIKES` | 15 | Refused presses within the window that pause the person. |
| `SPAM_WINDOW_MS` | 10 000 | The window. |
| `PAUSE_MS` | 60 000 | How long the person is paused. |
| `HOST_PER_SECOND` | 60 | Packets a second taken from a host. |
| `NOTE_MS` | 3000 | How long a hint stays. |

A listener's `HELLO` is answered at most once in 10 s for each person and part.

The page keeps, in its storage: `aw.grants` (who the host allows what), `aw.widgets` (this user's widget settings by part), `aw.widgetsSmall` (folded widgets), `aw.restricted` (people the host restricted).

**The link to a local program.** With `local_app = { pipe }`, the host's module can exchange lines with a program on the same PC. `plugin_link_open`, `plugin_link_write` and `plugin_link_close` open `\\.\pipe\<pipe>`. A line is at most `MOST_LINE` (64 KiB); a longer line is dropped whole. The reader polls every 10 ms with `PeekNamedPipe`. The pipe name comes from the manifest, never from the page.

**The sound.** `plugin_share_programs` lists the program names shares declare, so the source picker can match a running program. With `audio.pipe`, `audio_pipe(program)` gives the pipe the program's own sound comes through, only while that pipe exists (`WaitNamedPipeW`); `shareaudio.rs` and `tracks.rs` use it. Without it the program's sound is captured as any program's is.

### Encoders

`crates/aw-plugin/src/encoder.rs` has the messages; `crates/aw-encode/src/program.rs` drives them. One program process runs for each stream.

1. `open_encoder` (`pipeline/video.rs`) asks `plugins::encoder_program(role)`. It returns the first encoder part with that role in an active plugin, as a `ProgramSpec { name, program, folder, settings, priority, log }`.
2. `ProgramEncoder::new` refuses odd sizes, makes `SLOTS` (3) NV12 pictures that can be shared, each with a keyed mutex, and starts the program.
3. `hello`, then `open` with the `Wanted` fields (codec `h264` or `hevc`, adapter, size, rate, bit rate, rate mode `constant`, `variable` or `quality`, speed, delay, two-pass, references, profile, key frame distance, priority `off`, `high` or `realtime`) and the picture handles. The program answers `opened` or `failed`.
4. For each picture, the app copies it into a free slot under the lock (`LOCK_MS` 200) and sends `picture { n, slot, time, key }`.
5. The program answers `encoded { n, time, key, bytes }` followed by that many raw Annex-B bytes. `LARGEST` is `64 << 20` bytes for one encoded picture. The answer frees the slot.
6. On drop, `quit` and a wait of 2 s.

What happens when it does not work:

- `video.h264-encoder`: if the program refuses the stream, `part_problem` records why and the hardware encoder is used. If it stops mid-stream, the `fallback` closure calls `encoder_stopped` and makes the hardware encoder, or the software one if that fails. After `encoder_stopped` the part rests for `ENCODER_REST` (60 s) before it is tried again.
- `video.hevc-encoder` for a recording: if no plugin is on or the program refuses, the recording is made in H.264 with a note. If it stops mid-recording the stream ends; a recording cannot change codec halfway.

A plugin encoder is used only where the plan has a hardware encoder (`plan.hardware`).

### Decoders

`crates/aw-plugin/src/decoder.rs`, `crates/aw-encode/src/program_decoder.rs`. The only codec is `hevc`.

1. `ProgramDecoder::new` lends `SLOTS` (4) shared NV12 pictures (`LOCK_MS` 500) and sends `open_decoder`.
2. `Program::decode` sends `packet { n, time, bytes }` and the bytes, then reads zero or more `decoded { n, time, slot }` and one `took { n, pictures }`. It waits up to `PICTURE` (3 s) for a packet.
3. The caller is handed the picture with its lock held, to copy or draw from.

Users: `direct.rs` draws a watched HEVC stream on a surface over the page, with priority `high`; `clip_convert.rs` converts an HEVC clip in a chat as it is watched.

### HEVC between people

`hevc.rs` decides which shares go out in HEVC:

- `shows()` is true when `encoder_program("video.hevc-decoder")` finds a decoder.
- `shares()` is true when the user's setting `video.shareHevc` is on (commands `share_hevc`, `set_share_hevc`) and an HEVC encoder is found.
- `refresh(node)` puts both in this PC's status (`shows_hevc`, `shares_hevc`).
- `share_codec(node, channel)` picks HEVC only when every watcher can show it, or, before anyone watches, everyone online can.
- `hevc_notice(streamer)` tells the page when a stream could be HEVC if this PC had the streamer's plugin; `PluginNotice.svelte` in `voice/StreamView.svelte` then offers to ask for it. Declining leaves the stream in H.264.

### Controllers

`crates/aw-plugin/src/controller.rs`. One program makes virtual controllers for the host of a game share.

- `Kind` is `Xbox` or `Playstation`. `Report` is `buttons` (bits 0 to 17 of the standard layout), `lt`, `rt` (`u8`), and `lx`, `ly`, `rx`, `ry` (`i16`).
- Messages: `plug { pad, kind }` answered by `plugged` or `failed`; `state { pad, ... }` with no answer; `unplug { pad }`; `quit`.
- `controller_maker` finds the part; `game_controllers` (`game.rs`) tells the page whether controllers are available and from which plugin; `game_start` calls `start_controllers` when a controller kind is asked for. `controller_problem` records what went wrong.

### Automations

`crates/aw-wasm/src/automation.rs` runs the module; `apps/desktop/src-tauri/src/automation.rs` decides what it may do.

Module limits: memory `MOST_MEMORY` 32 MiB, `START_TIME` 5 s, `CALL_TIME` 1 s, input `MOST_INPUT` 256 KiB, `MOST_OUTPUTS` 16 outputs a call, each `MOST_OUTPUT` 4096 bytes, `1 << 16` table elements. Exports: `memory`, `aw_api`, `aw_automation_buffer`, `aw_automation_configure`, `aw_automation_event`, `aw_automation_wake`, `aw_automation_output`, `aw_automation_output_len`. An automation is compiled each time it starts; it is not cached on disk.

The thread "automations":

1. Subscribes to the stream services' `Hub`.
2. When `plugins::version()` changes, `sync` compares each active automation's `Spec.version` (fingerprint plus its configuration as JSON) and starts, restarts or stops modules. A module that failed is left stopped.
3. Passes an event to a module only if its plugin has `stream_events`. A module is not told the user's own messages (`e.own`).
4. Reads the module's outputs as `Ask`: `Chat { service, text }`, `Studio(StudioAction)` or `Wake(ms)`. A wake is at most `FURTHEST_WAKE` (24 h) ahead.
5. `judge` refuses a chat ask without `chat_send`, a Studio ask without `studio_control`, and any chat text that starts with `/` or `.` (so a module cannot run a chat command as the user).
6. Chat goes out through `hub.send_chat` on its own thread.
7. A Studio change is sent to the page as the event `studio-act { n, by, action }`. The main window's listener in `studioState.svelte.ts` runs `studio.act` and answers with `studio_act_done`. At most `MOST_ACTS` (10) Studio changes a second are passed on, for all automations together.

`StudioAction` is `Layer { scene, layer, set: show | hide | toggle }`, `Effect { ..., set: on | off | toggle }`, `Scene { scene }` or `Audio { source, set: mute | unmute | toggle }`.

### Games

A game is a web page of the plugin's, shown to the people of a call.

**Serving** (`gamepages.rs`). The pages come from the custom address `http://awgame.localhost/<plugin id>/<fingerprint>/games/...` (`awgame://localhost/...` on other systems):

1. Only `GET`.
2. `parts` decodes the path and requires a file under `games/` that passes `check_path`.
3. `kind` allows these endings only: `html`, `js`, `css`, `json`, `svg`, `png`, `jpg`, `jpeg`, `webp`, `gif`, `woff2`, `wasm`, `ogg`, `wav`, `mp3`, `txt`.
4. `plugins::game_file` gives the bytes only for an active plugin whose fingerprint matches the address.
5. Every answer carries the content policy from `policy()`: `default-src 'none'`; scripts, styles, fonts and connections only from the game address; `'wasm-unsafe-eval'` for WebAssembly; pictures and media also from `blob:` and `data:`; workers from the address and `blob:`; no frames, objects, forms or base address. Also `nosniff`, `Access-Control-Allow-Origin: *` and `no-store`.

The same address serves the pattern box under `/-pattern/`, which is not a plugin matter; it is looked for first so no plugin page can stand in for it.

**The frame** (`GameAppView.svelte`). The page is in an `iframe` with `sandbox="allow-scripts allow-pointer-lock"` and no `allow-same-origin`. It has an origin of its own, no storage and no access to the app's page. It talks to the app with `postMessage` only. The messages are in `PLUGIN-FORMAT.md`, "The page's messages".

**In a call** (`lib/gameApps.svelte.ts`):

- Someone starts a game from the Games tab and is its host. The host says `{ t: 'on', id, part, name, version, players }` and `{ t: 'off', id }`; others say `{ t: 'join', id }` and `{ t: 'leave', id }`, on the call's `apps` channel.
- What a host says is checked field by field in `gameFrom` (part pattern, name cut to 80, version to 32, up to 64 players, the host first).
- Joining takes the same plugin in the same version.
- A page's packet is at most `MOST_PACKET` (8 MiB) and travels in pieces of `PIECE` (32 KiB), each with a flags byte and the game's id. A packet is taken only from someone the host says is in the game. The app does not read packets.
- A small `store` for a page is kept in the page's storage under `aw.games.store`, at most `MOST_STORE` (64 KiB) of text.
- The page is handed the theme (`THEME_VARS`; with `panel: true` under a pattern, `VEIL_VARS` too).

**Kept files** (`gamepages.rs`): commands `game_files`, `game_file_write`, `game_file_read`, `game_file_remove`, `game_file_show`, `game_file_dropped`.

| Constant | Value | Meaning |
|---|---|---|
| `MOST_FILE` | 256 MiB | One kept file. |
| `MOST_FILES` | 50 000 | Files one game keeps. |
| `MOST_DROPPED` | 64 MiB | A dropped file handed to the page. |
| `END` | `.awsave` | Ending of a kept file on disk. |
| `IMAGE` | `.awi` | Ending of an image file, kept as it is. |

`kept_name` allows letters, digits, spaces, `-` and `_`, up to 60 characters, and refuses Windows' device names. The page names a file; the app decides the folder. A write goes to `<file>.part` and is then renamed. `game_file_dropped` reads only a file the user dropped (`crate::dropped::chosen`). Kept files are not removed with the plugin.

## Built-in plugins

Two entries in the Plugins list are parts of the app, not plugin files. They are `BUILT_IN` in `lib/plugins.svelte.ts`:

| Id | Name | What the switch does |
|---|---|---|
| `studio` | Stream Studio | `plugins.has('studio')` shows or hides the Studio (`App.svelte`, `SettingsWindow.svelte`). |
| `web-widgets` | Web Widgets | `plugins.has('web-widgets')` enables the Studio's web widgets (`studioWidgets.svelte.ts`). |

Their on and off state is in the page's storage (`aw.plugins`), not in the settings database. They have no manifest, no check and no Delete.

Web Widgets (`webwidgets.rs`) shows web pages as child web views of the main window, labelled `web-<id>` (id up to 40 of `a-z0-9-`), `https` only, with the commands `web_widget_show`, `web_widget_hide`, `web_widget_reload` and `web_widget_close`. `capabilities/default.json` gives the app's commands to the web views `main`, `pop-*` and `overlay` only, so a web widget's page cannot call the back end.

## Developer mode

Developer mode reads a plugin from where its build leaves it, without installing a copy.

- The bug glyph at the top right of the Plugins page calls `pick_dev_plugin` (a Windows open dialog for `*.awp`), then `add_dev_plugin`.
- `open_dev` accepts an `.awp` file, or a folder that has a `plugin.toml` (checked before anything else in the folder is read). The dialog only offers files; a folder comes in through `AW_PLUGIN_DEV` in a debug build or a path already in `plugins.dev`.
- `add_dev_plugin` refuses a file that is an installed plugin, opens the plugin to prove it reads, adds the path to `plugins.dev` and scans.
- At every start `scan` reads the paths in `plugins.dev` again. A path that no longer reads is listed as refused.
- A developer-mode plugin wins over an installed one with the same id.
- `reload_dev_plugin` calls `Registry::reload(folder)`: if the plugin read has the same id, it replaces the old one in place and drops its helper, problems and shader cache; otherwise a full scan. The page then calls `check`, because a changed fingerprint makes the check due again.
- `remove_dev_plugin` takes the path out of `plugins.dev` and leaves the file alone.

## Exchanging a plugin between friends

`plugin_exchange.rs`. The file's own header calls this "the temporary way, kept in one place so it can be taken out whole." It runs over the social ask channel (routed from `social.rs`).

The rule is request only: nothing is pushed. A PC answers questions about a plugin it uses; it never offers one unasked.

Steps on the asking PC (`get_plugin`), started by a click in `PluginNotice.svelte`:

1. `plugin_offer`: ask the other PC `plugin-offer { id }`. The answer is `Offer { id, name, version, size, hash, page }`. `hash` is the SHA-256 of the file in hex.
2. The page shows the offer and the warning "A plugin can hold a program that runs on this PC: get it only from someone you trust."
3. On acceptance, check that the offer's id is the one asked for and that the size is from 1 to 64 MB.
4. Ask `plugin-piece { id, offset }` again and again. Each answer is up to `PIECE` (256 KiB), carried as bytes (`~bytes`, see chat-and-files.md 10.1). `plugin-progress { id, received, size }` is emitted to the page.
5. Compare the SHA-256 of what arrived with the offered hash. A mismatch is refused.
6. `install_bytes` (the same path as Add a plugin, with every check of `Plugin::open`).
7. If the installed id is not the one asked for, it stays installed and off.
8. A plugin that runs programs of its own (`plugins::runs_programs`: it asks for `native_code`) is left installed and off: the user is asked again, knowing what arrived, before any of its programs runs, its check among them.
9. Otherwise `activate`: turn it on and run its check. If the check blocks it, it stays installed and off, with the reason.

On the answering PC (`answer`):

- It answers only when `social.knows(peer)`: a friend, or a fellow member of a group, and not blocked.
- It answers only for a plugin `plugins::shared(id)` gives: active, `Kind::Archive`, and not in developer mode (`in_dev`). An unfinished build is never handed to anyone.
- The same error is returned whether the plugin is missing or the asker is not known.
- The whole file is read for each offer and each piece.

The hash proves the file arrived as the sender has it. Who made the plugin is the signature's to say: `install_bytes` refuses a file that is not signed, was changed after signing, or is signed by another key than the one this PC knows the plugin's id by.

## Security boundaries

| Code | Boundary | What it can reach |
|---|---|---|
| Manifest, layouts, lists | Parsed and validated; unknown fields refused | Nothing; it is data. |
| Glyphs | Rewritten by `layout::glyph` before the page inserts them | Nothing beyond drawing in the theme's color. |
| WGSL shader | Compiled by wgpu inside the canvas's own prelude | The layer's picture, `prev`, its settings. |
| WebAssembly in the back end | wasmtime; only `aw.log` importable; memory, table and instance limits; epoch time limits | Its own memory. |
| Suppressor on the page | The web view's WebAssembly in an audio worklet; only `aw.log` given | Its own memory. No time limit. |
| Share module on the page | The web view's WebAssembly; empty import object | Its own memory. What it outputs is checked by the app (packets against the manifest, state as a patch, pictures as PNG or JPEG). No time or memory limit of the app's. |
| Game page | Sandboxed frame with its own origin; content policy on every file; `postMessage` only | Its own files, the app's messages, the files the app keeps for it. No network. |
| Automation | wasmtime limits; every ask judged against permissions; chat commands refused; 10 Studio changes a second | Stream events (with permission), asks to the app. |
| Web widget page | Its own web view with no capability | The web, as any page. Not the app's commands. |
| Native program (check, helper, encoder, decoder, controller) | None. A normal process with the user's rights | Everything the user can. |

Points to know:

- **Native programs are not sandboxed.** A plugin is signed, which says who made it and that it was not changed, not that it is safe. The gates for a native program are the `native_code` permission (shown in the plugin's window) and the user's act of installing and switching on. A check program runs the first time a plugin with dependencies is turned on.
- **Links.** A plugin can have the app open only: its declared dependency links (`open_plugin_link`), its credits (`open_plugin_credit`), and `https` addresses from a widget's `open:` action after `widget_link`. All go to the default browser through `explorer.exe`. The app downloads and installs nothing for a plugin.
- **Pipes.** The page can open only the pipe a plugin's manifest names, for a plugin that is active.
- **Commands.** The plugin commands are callable from the app's own web views only (`main`, `pop-*`, `overlay`). Game frames and web widgets cannot call them.
- **Compiled modules.** `AudioModule::load` reads a `.cwasm` from the local folder with `Module::deserialize_file`, which trusts the file. The folder is the user's own.
- **The exchange** answers only people the user knows and only for plugins in use, and installs only after the user accepts. The file still carries whatever its sender's copy carries.

## Limits and constants by name

| Constant | Value | Where |
|---|---|---|
| `API` | 1 | `aw-plugin/src/lib.rs`, `aw-wasm/src/lib.rs` |
| `archive::MOST` | 64 MiB | `aw-plugin/src/archive.rs` |
| Path length (`check_path`) | 200 characters | `aw-plugin/src/lib.rs` |
| `MOST_PLUGIN` | 8 settings | `manifest.rs` |
| `MOST_FILTER` | 12 settings a part | `manifest.rs` |
| `MOST_TEXTS`, `MOST_TEXT` | 4 texts, 200 characters | `manifest.rs` |
| `SOURCE_SIDE` | 16 to 3840 | `manifest.rs` |
| `MOST_PACKET` (share) | 65 536 bytes | `manifest.rs` |
| `WHITE` | 16 777 215 | `manifest.rs` |
| Game `most` | 1 to 64, default 16 | `manifest.rs` |
| `MOST_ELEMENTS` | 200 | `layout.rs` |
| `MOST_GLYPH` | 16 KiB | `layout.rs` |
| `MOST_PICTURE` | 512 KiB | `layout.rs` |
| `MOST_LISTS`, `MOST_FIELDS`, `MOST_ROWS`, `MOST_TEXT` | 2, 14, 64, 200 | `list.rs` |
| `check::ANSWER`, `EXIT`, `LONGEST` | 5 s, 2 s, 1 MiB | `check.rs` |
| `encoder::LARGEST` | 64 MiB | `encoder.rs` |
| `decoder::PICTURE` | 3 s | `decoder.rs` |
| Encoder `SLOTS`, `LOCK_MS` | 3, 200 ms | `aw-encode/src/program.rs` |
| Decoder `SLOTS`, `LOCK_MS` | 4, 500 ms | `aw-encode/src/program_decoder.rs` |
| Helper picture pairs | 3 | `aw-canvas/src/canvas/helper.rs` |
| `LATE` | 120 frames | `aw-canvas/src/canvas/helper.rs` |
| `HELPER_IDLE` | 5 s | `plugins.rs` |
| `ENCODER_REST` | 60 s | `plugins.rs` |
| `MOST_LINE` | 64 KiB | `plugins.rs` |
| Widget picture size | 3840 by 2160 | `plugins.rs` (`widget_frame`), `studio-feed.ts` |
| Audio module `MOST_MEMORY`, `START_TIME`, `CALL_TIME`, `TICK` | 256 MiB, 30 s, 2 s, 50 ms | `aw-wasm/src/lib.rs` |
| Automation `MOST_MEMORY`, `START_TIME`, `CALL_TIME` | 32 MiB, 5 s, 1 s | `aw-wasm/src/automation.rs` |
| Automation `MOST_INPUT`, `MOST_OUTPUTS`, `MOST_OUTPUT` | 256 KiB, 16, 4096 | `aw-wasm/src/automation.rs` |
| `MOST_ACTS`, `FURTHEST_WAKE` | 10 a second, 24 h | `src-tauri/src/automation.rs` |
| `PIECE` (exchange) | 256 KiB | `plugin_exchange.rs` |
| `PLUGIN_CHANNEL` | 7 | `lib/rtc.ts` |
| Share press limits | see the table under Shares | `lib/plugin-share.svelte.ts` |
| `MOVING_MS`, `FIRST_SCALE` | 200 ms, 2 | `lib/widget/studio-feed.ts` |
| `LIST_ROWS` | 20 | `WidgetNode.svelte` |
| `WIDGET_WIDTH` | 240 to 960, step 10 | `lib/widget/studio-settings.svelte.ts` |
| Game `MOST_PACKET`, `PIECE`, `MOST_STORE` | 8 MiB, 32 KiB, 64 KiB | `lib/gameApps.svelte.ts` |
| Game `MOST_FILE`, `MOST_FILES`, `MOST_DROPPED` | 256 MiB, 50 000, 64 MiB | `gamepages.rs` |

## What the tests cover

All tests found are unit tests inside the source files. `crates/aw-plugin` and `crates/aw-wasm` have no `tests/` folder. `TESTING.md` does not mention plugins. None of these were run for this chapter.

| File | Tests |
|---|---|
| `aw-plugin/src/lib.rs` | `paths_stay_inside`, `an_archive_and_a_folder_open_alike`, `base64_matches_the_standard`, `a_widget_opens_with_its_glyphs_made_safe`, `programs_are_unpacked_once_per_version` |
| `aw-plugin/src/archive.rs` | `stored_and_deflated_files_come_back`, `bad_names_and_damage_are_refused`, `crc_is_the_zip_one` |
| `aw-plugin/src/manifest.rs` | Nine tests: reading each kind of part, `roles_say_where_a_part_is_used`, `credit_free_licenses_are_told_apart`, `mistakes_are_refused_with_what_is_wrong` |
| `aw-plugin/src/layout.rs` | `a_layout_reads`, `layout_mistakes_are_refused`, `a_place_and_what_a_timeline_shows_are_bindings`, `glyphs_are_rewritten_safe_and_colorless`, `pictures_are_png_or_jpeg` |
| `aw-plugin/src/list.rs` | `a_list_reads_and_checks`, `rows_are_made_to_fit` |
| `aw-plugin/src/check.rs` | `the_wire_reads_as_the_format_says`, `a_program_that_is_not_there_is_an_error` |
| `aw-plugin/src/helper.rs`, `encoder.rs`, `decoder.rs`, `controller.rs` | One each: `messages_read_as_the_format_says` (message shapes only) |
| `aw-wasm/src/lib.rs` | A real module run (skipped when the module file is absent), `a_module_that_never_comes_back_is_stopped`, `a_module_that_imports_more_is_refused` |
| `aw-wasm/src/automation.rs` | A real module run (skipped when absent), `a_module_without_the_automation_functions_is_refused` |
| `aw-canvas/src/canvas/plugin.rs` | `a_plugin_shader_runs_with_its_settings`, one plugin's shader compiling, `prev_is_what_the_effect_drew_last_frame` |
| `aw-canvas/src/canvas/helper.rs` | `a_helper_gets_frames_and_its_output_is_shown_a_frame_late` |
| `aw-mixer/src/plugin.rs` | `a_plugin_filter_runs_once_made_and_takes_its_values` |
| `src-tauri/src/plugins.rs` | `a_widget_opens_only_plain_https_links`, `a_plugin_not_checked_yet_cannot_be_on`, `what_is_missing_decides_what_cannot_work`, `no_check_runs_for_a_plugin_that_was_never_turned_on` |
| `src-tauri/src/automation.rs` | `asks_are_read`, `what_is_not_allowed_or_not_known_is_refused`, `a_chat_command_is_never_sent_for_a_plugin` |
| `src-tauri/src/gamepages.rs` | `only_files_under_games_are_named`, `only_kinds_a_page_uses_are_served`, `a_kept_file_s_name_is_plain`, `the_policy_lets_in_only_the_page_s_own_address`, `the_pattern_box_reaches_nothing` |
| `src-tauri/src/webwidgets.rs` | `only_https_addresses_and_plain_ids_are_taken` |

No test was found for:

- `plugin_exchange.rs` and `hevc.rs`.
- Installing, removing, developer mode and reload (`install_bytes`, `forget`, `reload`, `scan`).
- A helper's start, idle stop and failure in `plugins.rs`; the pipe link; `widget_frame`.
- A real check, encoder, decoder or controller program end to end (only message shapes are tested).
- `aw-encode`'s `program.rs` and `program_decoder.rs` (not determined; their test modules were not read).
- The automation thread's loop and `sync`.
- Anything on the page: `plugin-share.svelte.ts`, the widget runtime and painter, `gameApps.svelte.ts`, `suppressor.js`, the settings pages.

## Not determined

- Whether `crates/aw-plugin/examples/check_template.rs` and `inspect.rs` still build against the current types. They were not read.
- The exact rule `plugin_share_programs` and the source picker use to match a running program to a share.
- Whether `aw-encode`'s program encoder and decoder have tests of their own.
