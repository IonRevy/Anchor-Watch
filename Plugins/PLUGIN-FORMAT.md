# The plugin file: `.awp`

How an Anchor Watch plugin is packed and written. Code is WebAssembly or WGSL, a page of the plugin's own for a game, and a native program only where a system's or card maker's library is needed. The whole is packed as `.awp`, with a manifest in TOML.

The app's side is `crates/aw-plugin` (the format and its checks), `apps/desktop/src-tauri/src/plugins.rs` and Settings › System › Plugins. Everything in this file is built unless it is under "Later" or "Not built yet" at the end. The app runs on Windows, so native programs run there only.

## Plugins are built around the app

The app offers a few generic places to plug into, and a plugin fits itself to them. The app never learns what a plugin does inside: it knows a shader's passes but not what they compute, and a check program's answer but not how it looked. It also knows a helper's messages but not the library behind them. When a plugin needs something the app does not offer, the answer is a new generic place to plug into, written into this file, never code in the app for one plugin.

Those places are **roles** (below). Each part says which roles it takes, and the app offers it wherever those roles are used. The app knows its places, never the plugins: it has no list of plugins and no rule for any one of them.

## In short

- A plugin is **one file**, `<id>.awp`. Inside, it is a zip with a `plugin.toml` at the top. While it is being written, the app can load its folder instead.
- Its code is **WGSL** for a video effect, **WebAssembly** (`.wasm`) for an audio part, a share or an automation, or a **page** (HTML and scripts) for a game. Each can do only what the app hands it: a picture to draw, sound to work on, its own settings, what happens on the stream, the packets of the people in a game. None can open files, the network or other programs.
- A **native program** is the exception: a helper, a controller maker, an encoder, a decoder or a check that the plugin carries for one system, for what only that system or a card maker offers. It runs outside the sandbox, so it needs the `native_code` permission.
- Each part names its **roles**: the places in the app it is used, such as a filter for the Studio's cameras or the noise suppressor for voice calls. The app offers a part wherever its roles say, and nowhere else.
- Its **settings** (what the user can set) are declared in `plugin.toml`, and the app draws them in its own theme. There are two kinds, kept apart: the **plugin's own** (one value each for the whole plugin, set in its window) and each **part's** (the plugin's window sets what a new use of the part starts with, and each use has its own: a filter's on its source in the Effects window).
- It **credits** the code bases it uses whose licenses ask for credit, and only those: a line of linked names at the bottom of its window, above Delete.
- Whatever it needs and does not carry (a card maker's runtime, a kind of graphics card, a version of the system) is a **dependency**. The app cannot look for these itself, so the plugin carries a small **check** program that looks and names what is missing. The app shows the missing ones, each with the button the plugin chose: a direct download, or the download page.

The plugins in this folder:

| Folder | Plugin id | Parts | What it does |
|---|---|---|---|
| `Webcam Image Denoise` | `webcam-denoise` | `effect` (three shaders, two helpers) | A filter for camera sources in the Studio, added to a camera in its Effects window, that takes the grain out. See its [README](Webcam%20Image%20Denoise/README.md) |
| `Deep Filter Net` | `deepfilternet` | `suppressor` (one WebAssembly module) | DeepFilterNet in place of RNNoise for voice calls and voice memos, and a filter for the Studio's microphones. See its [README](Deep%20Filter%20Net/README.md) |
| `Ripple` | `ripple` | `widget` (one layout), `share` (one WebAssembly module), `local_app` | Ripple as an audio share in calls and a Studio source, with a widget over the chat (and as a Studio layer) showing the song, its cover and waveform, and controls for the people the host allows. See its [README](Ripple/README.md) |
| `Chat Bot` | `chat-bot` | `automation` (one WebAssembly module), a list of commands, `stream_events`, `chat_send`, `studio_control` | Commands and key words in the stream's chat on Twitch, YouTube and Kick: each shows or hides a source, turns an effect on or off, switches scene, mutes a sound, or answers in chat as the streamer. See its [README](Chat%20Bot/README.md) |
| `Studio Elements` | `studio-elements` | `source` (seven, one helper), `stream_events` | Things for the stream's canvas that follow the chat: a sub goal, a goal for bits, Kicks or Super Chats, a hype meter, a chat panel, an emote wall, confetti and hearts. See its [README](Studio%20Elements/README.md) |
| `NVENC` | `nvenc` | `encoder` (two: H.264 and HEVC), `decoder` (HEVC), one program for all three that is also its check | H.264 and HEVC on an NVIDIA card through NVIDIA's own encoder and decoder interfaces: H.264 in place of Windows' encoder for shares, game shares and the Studio, and HEVC, which the app has no encoder or player of its own for. See its [README](NVENC/README.md) |
| `Virtual Controllers` | `virtual-controllers` | `controller` (one program, also its check) | Xbox and PlayStation controllers on the host's PC for the people playing in a game share, made with the ViGEmBus driver. See its [README](Virtual%20Controllers/README.md) |
| `Castaway` | `castaway` | `game` (six pages) | Games for the people of a call, in the game share window's Games tab: a whiteboard everyone draws, writes and puts pictures on at once, chess for two or four, Ludo for two to four with computer players, Snake alone for a leaderboard or against each other, Connect 4 for up to four, and a tabletop the host runs. See its [README](Castaway/README.md) |
| `Surf` | `surf` | `widget` (two, one layout), `share` (one per browser, WebAssembly), `local_app`, a native bridge that is also its check | A browser tab (Chrome or Firefox) as an audio share in calls and a Studio source: only that tab's sound, through the Surf for Anchor Watch extension (a folder for each browser), with a widget over the chat (and as a Studio layer, showing only what plays) and controls for the people the host allows. See its [README](Surf/README.md) |

## What the user sees

Settings › System › Plugins lists the built-in Stream Studio and Web Widgets and every installed plugin, each with its name, its description and a switch. Everything starts off.

- **Add a plugin** installs an `.awp`, replacing an installed one with the same id.
- Every plugin, built in or installed, has a **settings glyph** to the left of its switch, whether or not it has settings. It is a glyph only, with no button drawn round it.
- A **red bubble** (the theme's love color) sits on the glyph's top right when the plugin's check found something missing.
- The glyph opens the **plugin's window**. When something is missing, it starts with "Anchor Watch has detected missing dependencies for this plugin.", then lists what is missing. Each entry has its name, its note and where its link leads, with a button on the right: **Download** for a direct link to an installer, **Download page** for software, **Learn more** for hardware or a system version. The plugin decides which link each button uses (below). Buttons open the default browser; the app never downloads or runs an installer.
- Then **Where it's used**: each role in words ("A filter in the Studio's Effects window, for cameras"), and what uses it now (the microphone in voice calls, a camera in Scene 1). A plugin that is off says nothing uses it.
- Under that come **What it is allowed** (its permissions in words, when it has any), **Plugin settings** (the plugin's own), then each kind of part's starting values under its own heading (**Filters**, **Noise suppressors**), with a Reset each. A plugin with neither says it has no settings.
- At the bottom of the window, its **credits**: the names of the code bases it uses whose licenses ask for credit, separated by dots (`NVIDIA Maxine VFX SDK · windows-rs · serde`). Each name is a link to the code base's repository or the company's site, opened in the default browser. A plugin that credits nothing has no such line.
- Under the credits, **Delete plugin**, which asks for a second click (**Click again to delete**) before it deletes the plugin's file, its unpacked programs and everything kept for it. A plugin in developer mode has **Remove from developer mode** instead: it is not installed, and its file is left as it is.
- A **built-in** part of the app (the Stream Studio, Web Widgets) has the glyph too. Its window has no Delete: it is part of Anchor Watch, and can only be turned off.
- A plugin that cannot work on this PC cannot be turned on: its switch is greyed out and a red line under the description says why.
- A file that could not be read (made for another version of the format, damaged) is listed with the reason and no switch. An installed one has **Delete** (a second click confirms), so an out-of-date plugin can be removed without its window; one in developer mode has none.

## The `.awp` file

An `.awp` is a zip archive with another name. Inside it:

```
plugin.toml            required, at the top, never inside a folder
THIRD-PARTY-NOTICES.txt  required when it credits anything: their license texts
LICENSE                the plugin's own license (not read by the app)
SIGNATURE              who made it, checked against every other file (see "Signing")
games/                 game pages: their .html, scripts, .wasm modules, styles, glyphs, pictures and fonts
video/*.wgsl           shaders for video effects
audio/*.wasm           WebAssembly modules (by convention: a module may sit in any folder)
native/<platform>/     programs (helpers, controller makers, encoders, decoders, the check), one folder for each system
ui/                    widget layouts (.toml), their glyphs (.svg) and pictures (.png, .jpg)
```

`<platform>` is one of the names the format has: `windows-x64` and `windows-arm64`. The app reads only the folder of the system it runs on.

The app checks these rules before it loads anything. A file that breaks one is listed with the rule it broke:

- `plugin.toml` sits at the top of the archive.
- Every path is relative, uses `/`, is at most 200 characters, and has no `..`, no `.`, no drive letter, no `\` and no leading `/`. Names are matched exactly, so case matters. No file is in the archive twice.
- Entries are stored or deflated. No other compression, no encryption, no archives split into parts, no ZIP64.
- Up to 64 MB, packed and unpacked.
- Every file `plugin.toml` names for this system is in the archive, and `THIRD-PARTY-NOTICES.txt` is at its top when it has credits.
- Programs sit under `native/<platform>/`. For this system, the whole of `native/<platform>/` is unpacked to run (a program cannot run from inside a zip), so a program's libraries can sit beside it. Nothing else under `native/` is read.
- The file's name doesn't matter to the app; the id inside does. By convention it is `<id>.awp`.

## Signing

An installed plugin is signed by its author. The app loads no `.awp` without a signature, outside developer mode.

- **What it is.** A file named `SIGNATURE` at the top of the archive: the author's public key and a signature, both in hex, as JSON (`{"key": "...", "signature": "..."}`). The key is P-256, the kind the app's identities use. What is signed is the name and SHA-256 of every other file, in name order, so it does not matter how the files were packed.
- **What the app checks.** That the signature holds for the files as they are: a plugin with a file changed, added or taken out after signing is refused ("its files were changed after it was signed").
- **Whose key.** The first time a plugin's id is installed, the app remembers the key it was signed with. After that it takes only that key for that id: an update signed by another key, or another plugin using a known id, is refused, naming both keys. A plugin can therefore be passed from friend to friend, and nobody on the way can change it. If an author did change keys, the user deletes the plugin and adds it again.
- **What the user sees.** The plugin's window says who signed it beside its version and author: "Signed by Anchor Watch" for the key built into the app, or "Signed with key" and sixteen characters people can compare (the start of the key's SHA-256).
- **Developer mode** asks for no signature: a plugin read from where it is made is its author's work in progress. Such a plugin is never offered to friends.
- **Signing one.** `cargo run -p aw-plugin --example sign -- <key file> <plugin.awp>...` signs each file in place and says the key. The key file is made the first time, sealed for the Windows user who made it. Whoever has it can sign as its owner: it stays out of any repository. The pack scripts beside the plugins here sign with `.keys\plugin-author.key` when it is on the PC.

A signature says who made a plugin and that it is as they made it. It does not say the plugin is safe: that is the user's trust in its author.

## The plugin's folder

Each plugin's folder under `Plugins/` holds its source and, in `plugin/`, exactly what goes into the `.awp`:

```
Plugins/Webcam Image Denoise/
  plugin/                  the .awp's contents, nothing more
    plugin.toml
    video/denoise.wgsl
    native/windows-x64/maxine.exe
  helpers/                 source of the helper (not packed)
  webcam-denoise.awp       plugin/ packed
```

Packing means zipping the contents of `plugin/`, not the folder itself. Use Windows' own `tar` (`%SystemRoot%\System32\tar.exe`; another `tar` earlier on the path may write no zip), which writes `/` in names:

```powershell
tar.exe -a -c -f webcam-denoise.zip -C plugin plugin.toml LICENSE THIRD-PARTY-NOTICES.txt video native; Move-Item -Force webcam-denoise.zip webcam-denoise.awp
```

Windows PowerShell's `Compress-Archive` can write `\` in entry names, which the app refuses. Most plugins here have a `pack.ps1` that builds and packs in one step ([Castaway's](Castaway/pack.ps1) only packs: its pages are packed as they are). To see what the app will make of a plugin, and run its check on this PC:

```bash
cargo run -p aw-plugin --example inspect -- "Plugins/Webcam Image Denoise/webcam-denoise.awp" --check
```

## `plugin.toml`

A whole example, the DeepFilterNet plugin's ([plugin.toml](Deep%20Filter%20Net/plugin/plugin.toml), shortened):

```toml
[plugin]
id = "deepfilternet"
name = "DeepFilterNet"
version = "0.1.0"
api = 1
author = "Chris"
description = "Noise suppression that takes out more of the noise than the built-in one and leaves the voice closer to how it sounds, for calls and the Studio. Uses about 3 % of a processor core (the built-in about 1 %), and the sound arrives 20 ms later than with the built-in."

[[suppressor]]
id = "dfn3"
name = "DeepFilterNet 3"
about = "The third version of the model, by Hendrik Schröter: full band at 48 kHz, 30 ms late."
module = "audio/deepfilternet.wasm"

# Where it is used: in voice calls' and memos' noise suppression, and as a filter on
# the Studio's microphones.
[[suppressor.role]]
name = "voice.noise-suppressor"

[[suppressor.role]]
name = "studio.audio-filter"
sources = ["input"]

[[suppressor.setting]]
key = "strength"
name = "Strength"
kind = "slider"
min = 0.0
max = 100.0
step = 1.0
unit = "%"
default = 100.0

[[suppressor.setting]]
key = "post_filter"
name = "Post filter"
kind = "switch"
default = 0

[permissions]
# None: a suppressor only gets the sound it works on, and nothing needs checking.
```

The Webcam Image Denoise plugin's [plugin.toml](Webcam%20Image%20Denoise/plugin/plugin.toml) shows effects, a helper, `[check]` and dependencies; Castaway's [plugin.toml](Castaway/plugin/plugin.toml) shows games.

The app refuses a `plugin.toml` with a table or a field it does not know, rather than ignoring it, so a typo does not turn into a part that silently does nothing. The error names what it did not know.

### `[plugin]`

| Field | Required | What it is |
|---|---|---|
| `id` | yes | Lowercase `a-z`, `0-9` and `-`, 3 to 32 characters, starting with a letter. The plugin's identity: whether it is on, its values and its check are kept under it. Never change it after release. |
| `name` | yes | What Settings shows. |
| `version` | yes | `major.minor.patch`. |
| `api` | yes | The version of this format the plugin is written for: `1`. The app loads only plugins of its own version; there is no compatibility with older versions. |
| `author` | yes | Who made it. |
| `description` | yes | One or two sentences for Settings: what it adds and what it costs. |
| `page` | no | The plugin's download link: an `https` link (up to 300 characters) to its maker's own page for it. See "The download link" below. |

and, under it, the plugin's own settings (`[[plugin.setting]]`, below), its lists (`[[plugin.list]]`, under "The `automation` part") and its credits (`[[plugin.credit]]`, next).

### The download link

A plugin is known to other people by three things: its `name`, its `version` and its `page`. When someone in a call uses a plugin that another person there does not have, that person gets a notice from the app that names the plugin and who is using it. The notice is the app's own and the same for every plugin: a plugin declares nothing for it. Its buttons:

| Button | Where | What it does |
| --- | --- | --- |
| Ignore | left | Puts the notice away. No answer in 30 seconds does the same. The notice stays as a small box and can be opened again. |
| Download | right, only when the plugin has a `page` | Opens the link in the browser, for the person to download and install the plugin themselves. |
| Request | right | Asks the person using it for the file. It is fetched, its signature is checked, and it is installed. |

When the plugin is here in an older version than theirs, the notice says they are using a newer version and asks whether to upgrade: Ignore, Download (with a `page`) and Upgrade, which fetches their version the same way. When theirs is the older one there is no notice here: they get it, on their PC.

Guidelines for the link:

- Give every released plugin a `page`. It is the safer way to get a plugin: the file comes from its maker, not through another person.
- Point it at the page where the plugin's releases are listed (a repository's releases page), not at one version's file, so the link stays right when a new version comes out.
- `https` only. A link that is not `https`, or is longer than 300 characters, makes the plugin unreadable.
- Do not change it between versions without need: people who got the plugin from someone else see it only in the version they have.

A plugin is only ever asked for by the one who wants it, never sent unasked (the app's `plugin_exchange`). One that was fetched from another person is turned on by itself only when it is signed by Anchor Watch and runs no program of its own; any other is installed and left off, and the person is shown who signed it before they turn it on.

### Credits

A plugin must credit the code bases it uses whose licenses ask to be credited, and must not credit anything else. One `[[plugin.credit]]` each, under `[plugin]`, in the order they are shown:

```toml
[[plugin.credit]]
name = "NVIDIA Maxine VFX SDK"
url = "https://github.com/NVIDIA-Maxine/Maxine-VFX-SDK"
license = "MIT"

[[plugin.credit]]
name = "serde"
url = "https://github.com/serde-rs/serde"
license = "MIT OR Apache-2.0"
```

| Field | Required | What it is |
|---|---|---|
| `name` | yes | The code base's name, or the company's, as it calls itself: up to 60 characters, no `·`. Shown as a link. |
| `url` | yes | An `https` link to the code base's repository, or, for a company's code with no public repository, the company's site. |
| `license` | yes | The license, as an SPDX expression (`MIT`, `MIT OR Apache-2.0`), under which the plugin uses that code. It is why the credit is there; the app does not show it. |

The plugin's window (from its settings glyph in Settings › System › Plugins) shows the credits as one line at its bottom, above Delete: the names alone, separated by ` · `, each a link that opens in the default browser. Nothing else about them is shown.

**What must be credited.** Everything the `.awp` carries or was made from, under a license that asks to be credited: code built into its programs (a helper's or a check's libraries, as well as code copied in), headers and declarations a program follows, a shader's code taken from elsewhere, models and pictures. Credit a code base once, however many of its packages are used (`windows-rs`, not each `windows-*` crate). MIT, BSD, Apache-2.0, ISC, Zlib, MPL and the like all ask for their notice, and so call for a credit.

**What must not be credited.** Code under a license that never asks for credit (0BSD, the Unlicense, CC0, MIT-0, WTFPL, Blue Oak); code that can be taken under such a license as one of its choices (`Unlicense OR MIT`); code that is only used while building and is not in what is shipped (a Rust proc-macro crate and what only it uses); libraries the plugin does not carry, which the user installs and the plugin loads from the PC (a card maker's runtime, a dependency); a method written from a published paper, with no code taken; and the plugin's own author. The app refuses a credit whose `license` asks for nothing (or offers such a choice), so a plugin cannot pad its line.

**The notices file.** A credit is a link, not a license notice, and most of the licenses that ask for credit (MIT, BSD, Apache-2.0) also ask for their text to go with every copy. So a plugin that credits anything carries `THIRD-PARTY-NOTICES.txt` at the top of its `.awp`, and the app refuses one that credits code bases without it. Plain UTF-8 text, one entry for each credit, in the same order:

```text
================================================================================
windows-rs
https://github.com/microsoft/windows-rs
By: Microsoft Corporation
Used: Built into the helper: the crates windows 0.62.2, windows-core 0.62.2, ...
License: MIT OR Apache-2.0, used here under MIT
================================================================================

<the license text, exactly as the code base ships it>
```

- The name and link are the credit's. **By** is who the code base names as its authors or copyright holders, as it names them. **Used** says what of it is in the plugin, with versions. **License** is the credit's `license`, and which license is used when there is a choice.
- The license text is copied exactly as the code base ships it (its `LICENSE`, `LICENSE-MIT` or `license-mit` file, as in the crate's own download), copyright line included; nothing is written in for one it leaves out. Apache-2.0 also asks for a code base's `NOTICE` file, when it has one, to be copied in the same way.
- A short opening says what the plugin's own license is and what is left out and why, as the credits' rules say.

The Webcam Image Denoise plugin's [THIRD-PARTY-NOTICES.txt](Webcam%20Image%20Denoise/plugin/THIRD-PARTY-NOTICES.txt) is a whole example.

### Parts

A part is something the plugin adds to the app, written as an array of tables named after its kind (`[[effect]]`, `[[suppressor]]`). A plugin may have several, of one kind or of several. Every part has:

| Field | What it is |
|---|---|
| `id` | Unique within the plugin, same characters as the plugin's id. The app knows the part as `<plugin id>/<part id>`. |
| `name` | What the app shows where the part can be chosen (the Effects window's Add list) and in the plugin's window. |
| `about` | Optional: one sentence, shown in the Effects window when the part is picked. |

its roles (`[[<kind>.role]]`, at least one, below) and its settings (`[[<kind>.setting]]`, below; a `game` has none). A plugin has at least one part. The kinds:

| Kind | Its code | What it adds |
|---|---|---|
| `effect` with a `shader` | WGSL | A video effect in the Studio's Effects window |
| `effect` with a `helper` | native program | The same, done by a native program of the plugin's own |
| `suppressor` | WebAssembly | A module that works on sound: a noise suppressor, or another filter on one channel |
| `widget` | a layout (TOML) | A dashboard: a layout the plugin describes and the app draws in its theme, over the chat or as a Studio layer |
| `share` | WebAssembly | A program's sound shared as the app shares any program's, with details and controls the module makes, sent as the plugin's own packets |
| `controller` | native program | Makes game controllers on this PC, for the people playing in a game share |
| `encoder` | native program | Encodes the pictures of a stream (H.264 or HEVC), in place of the system's encoder |
| `decoder` | native program | Decodes video the app's own player does not show (HEVC) |
| `automation` | WebAssembly | A module that is told what happens on the stream and may ask the app to send a chat message or change something in the Studio |
| `source` | native program | A picture of the plugin's own as a layer of a Studio scene, drawn by its helper |
| `game` | a page (HTML, scripts) | A page of the plugin's own that the people of a call open together: a game, a board to work on. The app shows it in a closed frame and carries its packets |

A part with a native program exists only on the systems it names a program for. A part this version of the app cannot run is shown in the plugin's window (with its settings and a note) and not offered anywhere.

### Roles: where a part is used

A part does not say what it is for in words the app has to understand; it names the **roles** it takes. A role is a place the app offers, with the kind of part that fits it, much as an API is. The app knows its roles and offers a part wherever one of its roles is used; it never has a rule for one plugin. A part with no role is refused, and so is a role the app does not know, or one whose kind does not match the part.

| Role | Kind | Where the app uses it | `sources` |
|---|---|---|---|
| `studio.video-filter` | `effect` | A filter on a Studio video source: in its Effects window's Add list, under **Plugins** | `camera`, `display`, `window`, `external` |
| `studio.audio-filter` | `suppressor` | A filter on a Studio audio source: in its Effects window's Add list, under **Plugins** | `input`, `app`, `desktop` |
| `voice.noise-suppressor` | `suppressor` | The noise suppression on the microphone in voice calls and voice memos, in the built-in RNNoise's place, chosen under Settings › Voice and Video › Voice (**Noise suppressor**) | none |
| `chat.widget` | `widget` | Floats over the top of the chat panel or the call's stage, whichever shows, while a share that fills it is on in your call (the sharer's own too), beside the call's other widgets, the user's own first | none |
| `studio.video-source` | `widget` | Add Source › Video › Other: the widget as a picture layer of a scene. A share with role `studio.audio-source` that fills the widget is added with it, and the widget with the share | none |
| `voice.shared-audio` | `share` | The call's share picker, Audio tab: a card of its own, first, in place of its program's card, sharing the program's sound as the call's shared audio track, with the share's details and controls beside it | none |
| `studio.audio-source` | `share` | Add Source › Audio: the program's sound, under the part's name, in place of the program's own entry | none |
| `game.controller` | `controller` | A game share that asks for Xbox or PlayStation controllers: each person the host switches on is a controller the part's program makes on the host's PC. The first such part that is on and can work here is the one used | none |
| `game.app` | `game` | The game share window's **Games** tab: a card for each game. Starting one opens it for the host, and everyone in the call whose app has the same plugin on can join it from the call's widget | none |
| `video.hevc-decoder` | `decoder` | HEVC (H.265) that comes in: a share in a call, a clip in a chat. The app's own player shows none, so the part's program decodes it on a graphics card. The first such part that is on and can work here is used; without one a share is asked for in H.264 | none |
| `video.hevc-encoder` | `encoder` | A Studio recording made in HEVC (H.265), which the app has no encoder of its own for. Settings › Studio › Output offers HEVC as a recording's codec while such a part is on and can work here; the first one is used. A program that will not take the stream leaves the recording to H.264; one that stops halfway ends it | none |
| `video.h264-encoder` | `encoder` | Wherever the app encodes H.264 on a graphics card: a screen or window share in a call, a game share, the Studio's stream, recording and preview. The part's program encodes in place of the system's hardware encoder on the cards it takes. The first such part that is on and can work here is the one used | none |
| `studio.video-source` | `source` | Add Source › Elements: a picture the part's helper draws, as a layer of a scene, drawn anew for whatever size the layer is given. It can be added more than once | none |
| `studio.automation` | `automation` | Beside the Studio, while it is open or a stream is sent: the part's module is told what happens on the stream and may ask for what the plugin's permissions allow | none |

Roles are written after the part's own keys and before its settings, one table each (TOML puts any key written after a `[[effect.role]]` into the role):

```toml
[[effect]]
id = "temporal"
name = "Temporal"
shader = "video/denoise.wgsl"
history = true

[[effect.role]]
name = "studio.video-filter"
sources = ["camera"]       # optional: only these kinds of source are offered it
```

- `sources` keeps a role to some kinds of source, from the role's list. Without it the part is offered for every kind the role has. An empty list is refused.
- A part may take several roles: the DeepFilterNet suppressor is the voice noise suppressor and a Studio audio filter. Each use keeps its own values, wherever it is (below).
- Roles are about places, not about what the code does: a part with the role `studio.video-filter` is offered on cameras whether it denoises, sharpens or draws a hat.
- A new place in the app is a new role, added to this table and to `aw_plugin::manifest::ROLES`.
- One role can be open to more than one kind of part: `studio.video-source` takes a `widget` and a `source`.
- Ripple is the first plugin for the widget and share roles ([README](Ripple/README.md)), but none of them is made for it: a scoreboard during a game, a timer or another player fits them the same way.

## Settings: the plugin's own, and its parts'

Everything the user can change is a **setting** declared in `plugin.toml`. The plugin never draws its settings: the app draws them with its own sliders, switches and buttons, in the user's theme, keeps their values, and hands them to the plugin's code as numbers. Changes reach running code at once.

There are two kinds, and every plugin, every kind of part and every kind of code keeps them apart the same way:

- **The plugin's own settings** are about the plugin as a whole: one value each, wherever its parts are used (a quality level, which model to load).
- **A part's settings** are about one use of one part. A part is *used* somewhere: an effect on a Studio source (a filter), a suppressor on a microphone or an audio source, a widget over a chat. Each use has its own values (one camera's filter at 90 % strength, another's at 60 %), and the plugin's window sets what a new use starts with.

| | The plugin's own settings | A part's settings |
|---|---|---|
| Declared as | `[[plugin.setting]]`, under `[plugin]` | `[[<kind>.setting]]` under its part: `[[effect.setting]]`, `[[suppressor.setting]]`, `[[widget.setting]]`, `[[source.setting]]` and so on. A `game` part has none: its page keeps its own |
| How many | up to 8 | up to 12 for each part |
| Values | one for the whole plugin | one for each use, and the starting values a new use copies |
| Set in | the plugin's window, under **Plugin settings** | starting values: the plugin's window, under the part's kind; each use's own: where the use is (below) |
| Stored as | `plugins.settings` | `plugins.parts` (starting values); each use's own with the use |
| Reach code | by key, or in declared order where code needs fixed places | in declared order, the first at position 0 |

Where each kind of part is used, and where a use's own values are set and kept:

| Kind | A use is | Its own values are set in | And kept |
|---|---|---|---|
| `effect` | the effect on a Studio source: a **filter** | the Studio's Effects window | in the Studio's scene, in the effect |
| `suppressor` | the suppressor on a call's microphone, or on a Studio audio source | the microphone's settings (Settings › Voice and Video › Voice), or the audio source's Effects window | with the microphone's settings, or in the audio source's effect |
| `widget` | the widget, wherever it shows | over the chat, the widget's own buttons (`toggle:<switch>`); in the Studio, the layer's Widget entry | this PC's storage, by part (`aw.widgets`; the Studio's own in `aw.studioWidgets`) |
| `source` | one layer of a scene | the layer's Effects window, under an entry named after the source | in the Studio's scene, with the layer |
| `share`, `controller`, `encoder`, `decoder`, `automation` | the part | the plugin's window only: there is one set of values | `plugins.parts` |

The plugin's window heads each kind's starting values as the user knows them: **Filters** for effects, **Noise suppressors** for suppressors, **Widgets**, **Shares**, **Controllers**, **Encoders**, **Decoders** and **Automations**.

### Declaring them

Both kinds are written the same way; only the table says which kind a setting is.

```toml
[plugin]
id = "webcam-denoise"
# ...

[[plugin.setting]]          # the plugin's own: one value for the whole plugin
key = "quality"
name = "High quality model"
kind = "switch"
default = 1                 # 0 off, 1 on

[[effect]]
id = "temporal"
# ...

[[effect.setting]]          # this part's: each use has its own value
key = "strength"            # a-z, 0-9 and _
name = "Strength"
kind = "slider"             # slider, switch, choice or color
min = 0.0                   # slider: required
max = 100.0                 # slider: required
step = 1.0                  # slider: optional
unit = "%"                  # slider: optional, shown after the number
about = "How much last frame counts where nothing moved."   # optional, shown under it
default = 75.0

[[effect.setting]]
key = "reach"
name = "Motion search"
kind = "choice"
choices = ["Near", "Far"]   # two or more; up to four are buttons side by side, more a list
default = 0                 # the position in choices
```

| Field | Kinds | What it is |
|---|---|---|
| `key` | all | `a-z`, `0-9` and `_`, up to 32 characters. Unique among the plugin's own settings, and within each part; the kinds are apart, so a part and the plugin may each have a `quality`. The key names the value where it is stored: never change it after release. |
| `name` | all | What the app shows beside it. |
| `kind` | all | `slider`, `switch`, `choice` or `color`. |
| `default` | all | A slider's starting value, within `min` and `max`; a switch's 0 or 1; a choice's position in `choices`; a color as the number `0xRRGGBB`. |
| `min`, `max` | slider | Its ends, required, `min` below `max`. |
| `step` | slider | Optional: how far one step goes. |
| `unit` | slider | Optional: shown after the number. |
| `choices` | choice | Two or more names. A value is a position, so new choices go at the end: reordering them changes what stored values mean. |
| `about` | all | Optional: one sentence shown under it. |
| `place` | all, a widget's only | Optional: `chat` or `studio`, for a setting about one place the widget is drawn. It is offered only there: the Studio's Widget entry lists a widget's settings without a place and those with `studio`, never those with `chat`. Its layout can read where it is drawn as `{place.chat}` and `{place.studio}`. |

A field that does not belong to the kind is refused (a `min` on a switch, `choices` on a slider), and so is a default outside the setting's range. A `place` is refused on anything but a widget's setting.

### Values

Every value is a number (a 32-bit float where code gets it): a slider's value, 0 or 1 for a switch, a choice's position, a color as `0xRRGGBB`. The app keeps each within what its setting allows before storing it or handing it over: a slider within its ends, a switch at 0 or 1, a choice at a position it has. A value the user never set is the setting's `default`.

### How they are stored

In the settings database, as JSON, each by plugin id. Only what the user set is stored; anything missing is the default.

`plugins.settings`, the plugins' own settings, by plugin id, then key:

```json
{ "webcam-denoise": { "quality": 1 } }
```

`plugins.parts`, what a new use of each part starts with, by plugin id, then part id, then key:

```json
{ "webcam-denoise": { "temporal": { "strength": 60, "grain": 35 }, "motion-compensated": { "reach": 1 } } }
```

Each use's own values are not in that database: they are kept with the use, by key, the part named as `<plugin id>/<part id>`. A filter's are in the Studio's scene, in the effect itself:

```json
{ "id": 3, "on": true, "kind": "plugin", "part": "webcam-denoise/temporal", "settings": { "strength": 90, "grain": 35 } }
```

A suppressor's are kept the same way: on a Studio audio source in its effect (`{ "kind": "plugin", "part": "deepfilternet/dfn3", "settings": { ... } }`), and for the voice microphone with its settings (`suppressorValues`, by part, beside `suppressor`, the part chosen). A widget's are this user's for that widget, wherever it shows: kept in the page's storage (`aw.widgets`, by part), starting from what the plugin's window set.

The same rules for every kind:

- A new use starts with a copy of its part's starting values. After that the two are apart: changing the starting values does not change uses that exist, and Reset on a use goes back to the current starting values.
- When an update adds a setting, values stored without it take the starting value (for a part) or the default. A stored value for a setting that no longer exists is ignored.
- Removing a plugin removes its `plugins.settings` and `plugins.parts` entries. Uses of its parts that still exist keep their values, doing nothing, until removed.

### How the code gets them

The plugin's own settings travel by key wherever they can, and in declared order where code needs fixed places. A part's travel in declared order, the first at position 0, for the use the code is working on.

| Code | The plugin's own settings | A part's settings |
|---|---|---|
| Shader | `plugin.v0` and `plugin.v1` (a uniform the prelude declares), in declared order: `plugin.v0.x` is the first, `plugin.v1.w` the eighth. The same for every use. | `d.p0`, `d.p1`, `d.p2`, in declared order: `d.p0.x` is the first, `d.p2.w` the twelfth. This use's values. |
| Helper | `settings` in `hello`, every one by key: `{"quality": 1}`. When one changes, `configure` with every one by key. A plugin with none is never sent `configure`. | `settings` in `open` (a session is one use), every one in declared order; `set` with a position and a value when one changes. |
| Check | `settings` in `hello`, every one by key. A change does not run a check that passed again. | None: a check is for the whole plugin. |
| WebAssembly | `aw_plugin_set(position: u32, value: f32)`, an export of the module, once for each after it loads, then when one changes. | The part's own `set` export, with the use's handle: `aw_suppressor_set(h, position, value)`, once for each after `new`, then when one changes. |
| Widget layout | Not read. | `{setting.<key>}` in its bindings; a mode's `when` can read one. |
| Automation module | `aw_automation_configure`, every one by key, with the plugin's lists. | Not given. |
| Encoder, decoder, controller program | `settings` in `hello`, every one by key. | Not given. |
| Share module | Not given. | Not given. |

## Dependencies and the check

### Declaring them

Everything a plugin needs that it does not carry is declared, one `[[dependency]]` each. A plugin that needs nothing beyond the app declares none and has no check. A dependency left out is a plugin that fails with no way for the user to fix it, so this is required, not a courtesy.

```toml
[[dependency]]
id = "maker-runtime"
name = "Maker's Video Runtime"
kind = "software"
parts = ["native-part"]                    # the parts that need it; the whole plugin if left out
platforms = ["windows-x64"]                # where it is needed; everywhere if left out
page = "https://example.com/runtime"       # the download page (software) or the requirements
note = "Pick the installer for your graphics card."

[[dependency.download]]                    # direct links to installers, when there are some
label = "For Series 20 cards"
url = "https://download.example.com/runtime-series20.exe"

[[dependency.download]]
label = "For Series 30 cards"
url = "https://download.example.com/runtime-series30.exe"
```

| Field | Required | What it is |
|---|---|---|
| `id` | yes | Same characters as a part's id, unique within the plugin. The check names dependencies by it. |
| `name` | yes | What the app shows. |
| `kind` | yes | `software` (something to install), `hardware` (a kind of card or device) or `system` (a version of Windows). |
| `parts` | no | The part ids that need it. Left out: the whole plugin. |
| `platforms` | no | The `<platform>`s it is needed on. Left out: every one. |
| `page` | software: this or a download | An `https` page: the maker's download page, or its requirements for hardware and a system. |
| `download` | no | Direct `https` links to installers, each with a `label` that says who it is for. |
| `note` | no | One sentence the app shows with it. |

### The check program

```toml
[check]
windows-x64 = "native/windows-x64/maxine.exe"

[permissions]
native_code = true
```

A plugin with dependencies on a platform must name a check program for it, or it is refused. The check is a native program, so it needs `native_code`. It can be one of the plugin's other programs, since a helper, a controller maker, an encoder and a decoder all begin with the same messages: the denoiser's Maxine helper is its own check.

The app starts the program with no arguments, no console window, and the folder it was unpacked to as its working folder. Messages go over its standard input and output, each a 4-byte little-endian length then that many bytes of UTF-8 JSON. Its standard error is its log, which goes to the app's log. The exchange is short:

1. The app sends `{"type":"hello","api":1,"adapter":"0x...","platform":"windows-x64","settings":{...}}`. `settings` are the plugin's own, by key. `adapter` is the graphics card the Studio draws on: on Windows its LUID as `0x` and 16 hex digits, high part first.
2. The program answers within 5 seconds, with either:
   - `{"type":"ready","api":1}`: nothing is missing. An `api` other than the app's fails the check.
   - `{"type":"unavailable","reason":"...","needs":[{"dependency":"<id>","download":"<label>"}],"parts":["<part id>"]}`. `reason` is shown to the user as it is. `needs` lists what is missing, by dependency id. `download` is optional: the label of the one download that fits this PC (an installer for this card's generation, say). `parts` is optional: the parts that cannot work. Left out, it is the parts the missing dependencies are for.
3. The app sends `{"type":"quit"}`, waits 2 seconds, then ends the program.

A program that does not start, does not answer in time, or answers something else counts as a failed check, with the reason shown. A `needs` entry naming a dependency `plugin.toml` does not declare is ignored and logged. A starting point to copy: `crates/aw-plugin/examples/check_template.rs`.

### When it runs

Only from Settings › System › Plugins, never at start: a long list of plugins costs nothing until the page is opened.

- A check is a program of the plugin's, so none runs for a plugin the user has never turned on. Adding a plugin runs nothing; its row says it will run a program of its own to check what it needs when it is turned on.
- Turning such a plugin on runs its check. If it passes, the plugin is on. If nothing of it can work here, it goes back to off and says why.
- Opening the page runs the checks that are due, all at once, each in its own thread: plugins that have dependencies here, have not passed as they are now, and are on or have been checked before as they are now.
- A check that **passed** is remembered with the plugin's fingerprint (the start of a SHA-256 of its files), and is not run again until the plugin changes (an update, or an edit to a plugin loaded from its folder).
- A check that **failed** is remembered too, so a part that cannot work stays off after a restart. It runs again each time the page opens, so installing what was missing and coming back clears it.
- A plugin that has dependencies and has not been checked as it is now does nothing until its check has run and passed. One that was on and is updated is checked the next time the page opens.

### What a missing dependency stops

| What is missing | Effect |
|---|---|
| A dependency the whole plugin needs (no `parts`), or every part's | The plugin cannot be turned on. One that was on stops working until the check passes. |
| A dependency only some parts need | Those parts are not offered and do nothing where they were added; the rest of the plugin works. The window says why. |

The button each missing dependency gets:

1. The download the check named, if any: **Download**.
2. Otherwise the dependency's `page`: **Download page** (software) or **Learn more** (hardware, system).
3. Otherwise, a dependency with exactly one download: that download.

Links show the host they lead to. Only links declared in `plugin.toml` can be opened. The app never downloads or installs anything, and neither may a check or a helper: installing is the user's to do, with the maker's installer and the maker's terms. A check may point other programs at the plugin's own files, under `HKCU` only (Surf's tells Chrome and Firefox where its bridge is); it changes nothing else. A plugin does not bundle a library its maker gives out separately: it loads the copy on the PC. That keeps plugins small, and keeps their authors out of the maker's terms for passing its files on.

### `[permissions]`

Empty unless the plugin needs something beyond its parts. An unknown name is refused.

| Permission | What it allows |
|---|---|
| `native_code = true` | Running the plugin's own programs: helpers, controller makers, encoders, decoders and the check. Required when there is any. They run with the same rights as Anchor Watch. A plugin fetched from someone in a call that asks for it is not turned on by the fetch: the user is asked again before any of its programs runs. |
| `local_app = { pipe = "<name>" }` | A link to a program on the same PC for the plugin's share modules: the app opens `\\.\pipe\<name>` (1 to 64 of `A-Z a-z 0-9 . _ -`) and passes lines of up to 64 KB to and from the module. Never the network. Only for a plugin with a `share` part. |
| `stream_events = true` | Its automations and its helper are told the stream's chat and events, and its running totals, from the services the user is signed in to: who wrote what, who subscribed, who gave what. |
| `chat_send = true` | Its automations may ask for chat messages to be sent as the user, on those services. The app sends them, within its own limits. |
| `studio_control = true` | Its automations may ask for sources to be shown or hidden, effects switched, scenes switched and sounds muted in the Studio. |

`chat_send` and `studio_control` are only for a plugin with an `automation` part; `stream_events` for one with an `automation` or a `source` part. The plugin's window lists what a plugin is allowed, in words, under **What it is allowed**.

Messages to the same plugin on other members' PCs are not a permission: a `share` part's packets, declared in `plugin.toml`, are what the plugin may send, and the app carries nothing else.

## The `effect` part (video)

A video effect is either a fragment shader that the Studio's canvas draws like its own effects, or a helper (below). It is not WebAssembly: a picture is on the graphics card, and copying it to the processor every frame would cost more than the effect.

```toml
[[effect]]
id = "denoise"
name = "Denoise"
about = "Takes the grain out."
shader = "video/denoise.wgsl"
passes = ["fs_spatial", "fs_temporal"]   # drawn in order, each reading the one before
history = true                           # the last frame this effect drew, as `prev`

[[effect.role]]
name = "studio.video-filter"
```

The app puts its own prelude before the plugin's shader, so the shader declares no bindings and no vertex stage of its own. The prelude is the start of the canvas's [shaders.wgsl](../crates/aw-canvas/src/shaders.wgsl), up to its first effect, and `prev`. `aw_canvas::plugin_prelude()` gives it. It provides:

- `d: Draw`. `d.p0`, `d.p1` and `d.p2` hold this use's settings: the filter's on this source (above). `d.texel.xy` is one pixel of the picture; `d.texel.w` is a time in seconds, for moving effects.
- `smp`, the sampler, and `tex`, the picture as the effect before left it.
- `struct V`, with `i.uv`, the place in the picture.
- `take(uv) -> vec4f`, which reads `tex` within the picture's edges; and `luma(rgb) -> f32`.
- `plugin: PluginSettings` (`@group(1) @binding(3)`), the plugin's own settings: `plugin.v0` and `plugin.v1`.
- `prev: texture_2d<f32>` (`@group(1) @binding(2)`): with `history = true`, what this effect drew last frame, the same size and laid out as `tex` in every pass (read it at the same `uv`, within `d.uv_clamp`). Black at first and after the source changes size. Without `history` it is one black pixel.

Each pass is one function:

```wgsl
@fragment
fn fs_spatial(i: V) -> @location(0) vec4f {
    let c = take(i.uv);
    // ...
    return c;
}
```

How the canvas draws it:

- Each pass draws into a working picture, reading the one before. The first reads the picture as the effects before left it; the last's is the picture from then on.
- What the effect drew becomes `prev` only when the program is drawn. The Effects window's preview reads `prev` without changing it.
- An effect from a plugin keeps the picture its size. Effects that draw outside the edges (a shadow, a glow) stay built in. A plugin effect can be kept to an area of the picture (Crop effect) like a built-in one.
- The shader is compiled the first time it is drawn, and again when the plugin changes. One that does not compile does nothing, and the error goes to the app's log once (its line numbers count the prelude's lines first); the canvas goes on drawing.
- An effect whose plugin is off, removed, or missing a dependency the part needs does nothing; the Effects window says why.

Video effects run where the Studio's canvas does: on Studio sources, the role `studio.video-filter`. A call's camera does not go through the canvas, so no effect runs on it.

## Helpers: native code in a process of its own

Some things a plugin wants exist only as a system's or a graphics card maker's own library: a card maker's video effects that run on its own compute platform, a system's media framework. A shader cannot call them and WebAssembly cannot either. A helper is a small native program, built by the plugin's author for one system, that calls such a library. The app knows nothing about what it calls: it starts the program, shares pictures with it on the graphics card, and stops it. A helper that crashes or hangs takes down only itself.

Helpers run on Windows, where the app shares pictures with them through Direct3D. A helper can also serve as its plugin's check. A plugin has one helper program a system, whichever of its parts (effects and sources) it serves.

An effect part has either a shader or a helper, never both:

```toml
[[effect]]
id = "sharpen-native"
name = "Native Sharpen"

[[effect.role]]
name = "studio.video-filter"

[effect.helper]
windows-x64 = "native/windows-x64/sharpen.exe"

[permissions]
native_code = true
```

- `helper` names the program for each `<platform>` it is built for. On a system it names no program for, the part is not listed at all. Shader parts are listed everywhere.
- `passes`, `shader` and `history` are not allowed beside `helper`: a helper keeps its own past frames.
- A program's libraries sit beside it in `native/<platform>/`, which is unpacked whole.

### Programs for more than one system

A plugin is one id, one `plugin.toml` and one set of values, whichever systems it carries programs for. A file `plugin.toml` names for another system than the one the app runs on need not be in the archive, and is not read when it is.

### How it runs

1. **Unpacking.** This system's `native/<platform>/` is unpacked to `%LOCALAPPDATA%\Anchor Watch\plugins\<id>\<fingerprint>\` the first time a program of it is needed. Another version's folder is removed. A plugin loaded from its folder runs its programs where they are.
2. **Starting.** The app starts the helper the first time the program draws one of its parts, on a thread of its own, so the picture never waits for it: the part does nothing until the helper has answered `ready`. One process serves every source the plugin's parts are on. A part missing from `ready`'s `parts` does nothing and says why.
3. **Talking.** The check's framing, over standard input and output only: no network, no named pipes. Standard error goes to the app's log.
4. **Stopping.** Five seconds after its last session closed, the app sends `quit`, waits 2 seconds, then ends the process. It also ends it with the app, and when the plugin is turned off. A helper that stops by itself is not started again until the plugin is turned off and on.

| From the app | Fields | Meaning |
|---|---|---|
| `hello` | `api`, `adapter`, `platform`, `settings` (the plugin's own, by key) | As for the check. Expects `ready` or `unavailable` within 5 seconds. |
| `configure` | `settings` (the plugin's own, every one, by key) | One of the plugin's own settings changed. Sent only to a plugin that has some. |
| `open` | `session`, `part`, `width`, `height`, `pictures`, `fence`, `settings` (the part's, for this use, every one in declared order) | A source turned the part on: a session is one use. `pictures` and `fence` are shared as below. |
| `set` | `session`, `setting`, `value` | One of the use's values changed, by its position. |
| `frame` | `session`, `n`, `slot` | The picture in `slot` is ready once `fence` reaches `2n - 1`; write the result into the slot's output and signal `fence` to `2n`. Frames count up from 1 and use the slots in turn (frame `n` uses slot `(n - 1) % 3`). |
| `close` | `session` | The source closed or the part was turned off. |
| `quit` | | Finish and exit. |

| From the helper | Fields | Meaning |
|---|---|---|
| `ready` | `api`, `parts` (the ids it can run here) | It can work. |
| `unavailable` | `reason`, `parts`, `needs` | As for the check. |
| `opened` / `failed` | `session`, `reason` for `failed` | Whether `open` worked. |
| `animating` | `on` | Whether what it draws is changing by itself ("The source part"). A filter never needs to say. |

### Sharing pictures

Pictures stay on the graphics card. For each session the app makes three pairs of pictures (input and output, the session's size, BGRA, 8 bits a channel, as the canvas's own) and one fence, and lends them to the helper. The pictures are Direct3D 11 textures made shareable by NT handle (`D3D11_RESOURCE_MISC_SHARED_NTHANDLE`), the same kind as the canvas's own layers, and the fence is an `ID3D12Fence` made with `D3D12_FENCE_FLAG_SHARED`, all on the canvas's card. The app duplicates their NT handles into the helper's process and sends the numbers. The helper opens them with Direct3D 11, 12 or CUDA (`cuImportExternalMemory`, `cuImportExternalSemaphore`) as its library needs, and closes its copies when it has.

### Keeping time

The canvas never waits for a helper:

- Each program frame, the canvas copies the picture as the effects before left it into the next slot's input, and its own work sets the fence to `2n - 1`; then it sends `frame`. It draws the newest output the helper has finished, so a helper effect is **one frame late**. Until the first output is ready, and on a layer whose helper stopped, the picture goes on as if the effect were not there.
- The fence **only goes up**: CUDA (like Vulkan) refuses a signal lower than its value. So the canvas sends frame `n + 1` only once the helper has signalled `2n`. A helper slower than the frame rate skips frames rather than falling behind.
- A helper that has not finished a frame for about two seconds (120 program frames), one that answers `failed`, and one that stops, are stopped on that layer: the Effects window and the plugin's window say why. Turning the plugin off and on starts it afresh.
- The Effects window's preview shows the newest output too, without sending frames.

To try a helper on the real canvas without the rest of the app: `cargo run -p anchor-watch --example helper_canvas -- <helper.exe> [part] [frames] [setting] [WxH]` runs a grainy made-up picture through the Direct3D 11 compositor with the part on it, and prints what comes back. `source_canvas` does the same for a source part.

## WebAssembly rules

A suppressor's `.wasm` runs in two places: in the page's audio thread (a call's microphone, a voice memo) and in the back end (the Studio's audio sources). A share's module runs in the page, an automation's in the back end. So a module has to fit both:

- Built for `wasm32-unknown-unknown`. Not WASI: there is no file system, clock or environment to call.
- It imports nothing except what the app offers in the `aw` module. For now that is only `aw.log(ptr: u32, len: u32)`, which writes a UTF-8 line to the app's log.
- SIMD (`simd128`) is allowed and worth turning on (`-C target-feature=+simd128`). Threads and shared memory are not.
- At most 256 MB of memory, declared or grown (32 MB for an automation). A model is embedded in the `.wasm` (`include_bytes!`): a module reads no files.
- Build with `panic = "abort"`. A panic, a trap or running out of memory never takes the app down: the sound goes on as it came (on the voice microphone, the built-in suppressor takes over when the module cannot start), and the reason goes to the log and, for the microphone, a message.
- Functions are exported plain (`#[unsafe(no_mangle)] pub extern "C"`), as in `crates/aw-denoise/wasm`. Pointers are `u32` offsets into the module's own memory. Handles are pointers the module gave out.
- `aw_api() -> u32` is exported by every module and returns the same number as `api` in `plugin.toml`.

On the audio thread a late answer is a gap in someone's voice: allocate in `new`, never in `process`, and finish well inside the time the samples last (128 samples are 2.7 ms). The app does not time a module on the audio thread: one that runs late is heard as gaps.

## The `suppressor` part

Sound is 48 kHz, one channel, 32-bit floats from -1 to 1. A stereo Studio source gets one suppressor per channel, as the built-in one does in `aw-mixer`'s effects. The app gives blocks of any size up to the one `new` was given (128 in the page; in the back end, the size of the mixer's packets). The suppressor gathers them into frames itself, as `aw_denoise::Stream` does.

| Export | What it does |
|---|---|
| `aw_suppressor_new(block: u32) -> u32` | A suppressor for one microphone or source, with room for `block` samples. 0 if it could not start. |
| `aw_suppressor_buffer(h: u32) -> u32` | Where the app writes a block and reads it back. |
| `aw_suppressor_process(h: u32, samples: u32)` | Suppresses the noise in the buffer's first `samples` samples, in place. |
| `aw_suppressor_delay(h: u32) -> u32` | How many samples late the sound comes back. |
| `aw_suppressor_set(h: u32, setting: u32, value: f32)` | One of the use's values changed, by its position. Called once for each after `new`, then whenever one changes. |
| `aw_plugin_set(setting: u32, value: f32)` | One of the plugin's own settings changed, by its position. Called once for each after the module loads, then whenever one changes. |
| `aw_suppressor_free(h: u32)` | Called once, when the microphone or source closes. |

How the app runs it, by role:

- **`voice.noise-suppressor`**: in the page, on the microphone's audio thread (an `AudioWorklet`, `public/plugins/suppressor.js`). The page asks the back end for the module's bytes (only for a part with this role, of a plugin that is on and can work here), compiles them once for each version of the plugin, and starts one suppressor for each microphone (a call's, a voice memo's, the microphone test), with blocks of 128 samples. A value changed in Settings › Voice reaches every running one at once. A module that cannot start within 5 seconds leaves the built-in suppressor in its place, with a message.
- **`studio.audio-filter`**: in the back end, on the Studio's audio thread, with wasmtime (`crates/aw-wasm`). The module is compiled ahead by Cranelift once for each version of the plugin, and the compiled form is kept beside its programs (`%LOCALAPPDATA%\Anchor Watch\plugins\<id>\<fingerprint>\compiled\`), so later starts take no compiling. Each source's filter is an instance of its own, made on a thread of its own, with one suppressor for each of its two channels and blocks of up to 480 samples (10 ms). Until it is ready, and when its plugin is off or it has failed, the sound goes through as it came.

## The `widget` part

A widget is a small dashboard. **The widget is the app's**: its box (the theme's surface, border and middle radius), the line at its top with the button that makes it smaller, and the tab it is while smaller, the same for every plugin's widget and for the app's own (the game share's). A plugin asks for one and gives what goes in it: a **layout**, with its own glyphs and pictures. It has no button to fold itself, no setting for being small and no say in where it sits. The plugin never draws: it says which elements there are, where each sits and a few style choices from fixed sets, and the app draws them with its own controls. Colors, fonts, sizes and spacing are the theme's, so a widget looks like the rest of the app in every theme, and the same layout is drawn as real controls over the chat and as a picture on a Studio layer. What changes (a song, a score) is **state**, which the plugin's module sets and the layout's bindings read.

```toml
[[widget]]
id = "now-playing"
name = "Now playing"
layout = "ui/now-playing.toml"   # a .toml file under ui/

[[widget.role]]
name = "chat.widget"

[[widget.setting]]
key = "queue"                    # read as {setting.queue}, flipped by toggle:queue
name = "Show the queue"
kind = "switch"
default = 0
```

A widget gets its state from the share part that names it (`widget = "<id>"`, below): it shows over the chat or the call's stage while that share is on in the call, and as a Studio layer while a scene has it (the share then runs for the Studio too, with no call).

**Several at once.** The call's widgets (Ripple shared by one person, Surf by another, the sharer's own among them) sit side by side, each as wide as the room allows and at least about 220 pixels, and go to a new row when the panel is too narrow. A widget's layout is drawn at whatever width it gets, so its rows should `grow` rather than count on a width. The user's own widgets come first, then others' in the order they came. A widget the user made smaller (the app's button at the right of its top line) is a tab, one thin line, and goes to the top instead, beside the other tabs: they share one line, each at most about 260 pixels and narrower when there are many, and never stack; the whole widgets sit under them. Among the tabs, and among the whole widgets, the user drags a box by any spot of it that is not one of its controls (a button, a timeline that seeks, a list's songs), or focuses it and moves it with the arrow keys. The order lasts while the widgets do and is not kept.

### The layout file

`[head]` says what the app shows on the widget's top line, `[[mode]]`s say which element to draw under it, and `[[element]]`s are the elements, flat, each naming the one it sits in (`in`). An element sits in one that comes before it.

```toml
[head]                           # over the chat and the call; a Studio layer has no top line
picture = "{cover}"              # a binding, or a PNG or JPEG under ui/; or glyph = "ui/icon.svg" (with a tone), not both
title = "{title}"                # text with bindings
note = "{artist}"                # optional: under the title, and after it in the tab
empty = "Nothing is playing."    # optional: in the title's place while it reads as nothing
tab = "tab-controls"             # optional: a row (in nothing) drawn in the tab, after the text
beside = "beside-cover"          # optional: a row, column or stack (in nothing) drawn under the title and the note, beside the
                                 # picture, which is then at the left, as tall as the three; what the mode draws goes under both

[[mode]]
id = "studio"
root = "show"                    # a row, column or stack with no `in`
when = "{place.studio}"          # used while this holds; the last mode has no when

[[mode]]
id = "full"
root = "main"

[[element]]
id = "main"
kind = "column"
gap = 1

[[element]]
id = "title"
kind = "text"
in = "main"
text = "{title}"
weight = "bold"
lines = 1

[[element]]
id = "time"
kind = "timeline"
in = "main"
at = "{position}"
length = "{length}"
moving = "{playing}"
wave = "{peaks}"
action = "seek"
enabled = "{grant.seek}"
```

Every element has `id` (a-z, 0-9, `_`, `-`), `kind`, and may have `in`, `when` (shown only while a binding holds), `grow` (0 to 9: its share of the room left in its row or column) and `label` (what a screen reader says). The rest depends on its kind; anything else is refused.

| Kind | Fields | What the app draws |
|---|---|---|
| `row`, `column`, `stack` | `gap`, `pad` (theme steps 0 to 3), `align` (start, center, end, stretch), `justify` (start, center, end, between), `border` | What it holds side by side, one above the other, or on top of each other |
| `text` | `text` (with bindings), `size` (small, normal, large), `tone`, `weight` (normal, bold), `lines` (1 to 4) | The text, cut with an ellipsis after its lines |
| `picture` | `source` (`{binding}` naming a picture the module sent, or `ui/<file>.png/.jpg`), `size`, `shape` (square, wide), `round` (none, small, middle, full), `border`, `tall` | The picture covering its box; an empty box until there is one. `tall = true` makes it as tall as the row it is in (and no smaller than its `size`), so it and what is beside it begin and end on the same lines |
| `glyph` | `glyph` (`ui/<file>.svg`), `size`, `tone` | The glyph in the tone |
| `button` | `glyph` and/or `text`, `look` (button: the theme's button; glyph: just the glyph), `border`, `tone`, `size`, `action`, `value`, `enabled` | A button; one with only a glyph needs a `label` |
| `timeline` | `at`, `length` (ms), `moving`, `wave`, `track`, `elapsed`, `total`, `action`, `enabled` | The time, a track (or the waveform, played part in foam) and the length. While `moving` holds it moves on by itself from the last `at`, counting from when the module last set that field: setting it again to the same number (0 at the start of the next song) starts the count again. Dragging it or the arrow keys (5 s) send `action` with the time in ms. `track`, `elapsed` and `total` are bindings that show the track, the time where it is and the length only while they hold (each always shows without its field); with no track, the two times sit side by side (`1:02 / 3:45`), and a timeline that shows nothing takes no room |
| `list` | `items` (a state list), `value`, `pick`, `reorder`, `enabled`, `gap` | One row each: its one child is the row, which reads the row's own values as `{item.<name>}`. A click sends `pick` with the row's `value`; dragging rows sends `reorder` with every row's `value` in the new order. The app shows 20 rows and, when there are more, an arrow under them that shows them all; a widget is never taller than the panel it floats over, so a long list scrolls inside it |
| `draw` | `name`, `height` (theme steps 1 to 40) | A custom element the module draws (below) |
| `spacer` | | Room, with `grow` |

- **Tones** are the theme's colors by name: `text`, `subtle`, `muted`, `love`, `gold`, `rose`, `foam`, `iris`.
- **Bindings**: `{name}` is state (`{title}`, `{next.title}`, parts joined by dots); `{setting.<key>}` one of the widget's settings; `{grant.<id>}` whether this PC may do what a grant of the share allows (always on the sharer's PC); `{place.chat}` and `{place.studio}` where the widget is drawn (over the chat or the call's stage, or on a Studio layer: a mode with `when = "{place.studio}"` gives the Studio its own look); `{item.<name>}` a list row's value. `{!name}` is the opposite. Text can mix words and bindings (`Next: {next.title}`); `{{` and `}}` are braces.
- **Actions** go to the module (`aw_widget_action`), with the element's `value` where it has one. `toggle:<key>` flips one of the widget's own switches instead, which the app keeps. `open:<name>` opens the link a name reads (`open:url`, `open:item.url`) in the user's browser: only a plain `https` link (at most 2048 characters, no user name in it), and the button's tooltip names the host it leads to.
- **Glyphs** are SVGs of shapes and paths only. The app rewrites each from what it read, refuses one with a script, a link, a style, a picture or text in it, and colors it with the element's tone: a plugin's own colors are dropped. At most 16 KB each.
- **Pictures** the plugin carries are PNG or JPEG, at most 512 KB each. At most 200 elements.
- **Custom elements**: the app calls `aw_widget_draw(name, w, h)` with the box's size in pixels, and the module answers with a draw list (target 4): a JSON array of `{"rect": [x, y, w, h], "tone": "foam", "round": 4}`, `{"line": [x1, y1, x2, y2], "tone": ..., "width": 2}`, `{"path": "M0 0L10 10Z", "tone": ..., "stroke": true}` and `{"text": "3 - 1", "at": [x, y], "tone": ..., "size": "large", "weight": "bold", "align": "center"}`. Colors are tones here too. It is asked again whenever the state changes.

How the app draws it: over the chat or the call's stage, as real controls (`components/widget/`), at the top of the panel with what is under it going on underneath (the chat leaves room above its oldest message); for the Studio, laid out 480 pixels wide unless the user sets another width (the "Widget" entry of the layer's effects, which also has its background, its border and the widget's own settings) and painted as many pixels wide as the layer is on the canvas, so it is sharp at any size (`lib/widget/paint.ts`, `studio-feed.ts`), again when the state changes and five times a second while a timeline moves, and handed to the back end, which every layer showing it draws from.

## The `share` part

A share is a program's sound, shared the way the app shares any program's (the call's shared audio track, a Studio audio source), with details and controls beside it that a WebAssembly module makes and reads. The app carries the module's packets between the sharer (the **host**) and everyone listening, checks them, and never reads them.

```toml
[permissions]
local_app = { pipe = "ripple" }   # the program's link on this PC, if the module talks to it

[[share]]
id = "music"
name = "Music from Ripple"        # what the share picker and Add Source call it
module = "audio/ripple.wasm"
program = "Ripple.exe"            # whose sound is shared
widget = "now-playing"            # the widget part its state fills
audio = { pipe = "ripple-audio" } # optional: the program sends its own sound here

[[share.role]]
name = "voice.shared-audio"

[[share.grant]]                   # what the host can let others do, in the plugin's words
id = "seek"
name = "Seek, play and pause"

[[share.packet]]
name = "position"
from = "host"                     # host: to everyone listening; listener: to the host
size = 64                         # bytes at most, up to 65536

[[share.packet]]
name = "seek"
from = "listener"
needs = "seek"                    # the grant a listener needs to send it
size = 64
```

- **Sharing**: in a call's share picker (Audio tab) the share has a card of its own, first, for as long as the plugin is on and can work here, in place of its program's card. It can be picked once its program has sound, as an app can, or at once while the program sends its own sound (its `audio` pipe is open: Surf's, while the browser extension is linked), before anything plays. Otherwise it is greyed, saying why: "Ripple isn't running", or that the plugin isn't linked in the program yet. Sharing it shares the program's sound as any app's is, and tells everyone which share part goes with it.
- **Listening**: someone in the call whose app has the same plugin on runs the module as a listener, and gets the widget over their chat. Someone without it hears the sound, with no widget and no controls. Volume is each listener's own, as with any shared audio.
- **Grants**: the host right-clicks a person in the call and ticks what they may do (kept on the host's PC, by share part and person). The app tells that person, whose widget's `{grant.*}` bindings follow. A listener with no grant reads, under the widget, "Request permission from the user who's streaming to use these controls."; the sharer is told nothing there.
- **What the app checks**, before the module sees a packet: that it is declared, from the right side, no larger than its `size`; on a listener's PC, that it comes from the person sharing, and at most 60 a second. A module's own packet that is undeclared or too large is not sent.
- **Presses cannot be spammed**, and both sides hold to it:
  - **The listener's app** lets a few presses through at once (5), then 2 a second. Past that, the widget says "Too many presses. Wait a moment." and nothing is sent. It sends nothing at all while the sharer has restricted or paused it, and greys out the buttons.
  - **The sharer's app** counts again what arrives, since a changed app may not hold back. It drops a listener's packet without the grant it `needs`, and anything past the same 5-then-2-a-second. Someone turned away 15 times within 10 seconds is paused for a minute: nothing of theirs is taken, and their buttons grey out until it is over.
- **The restriction list**: at the bottom of the plugin's window, under its settings, for a plugin whose shares take presses. The sharer adds people (friends and members of their groups) who may never use that plugin's widget controls, whatever grants they have. Their app is told and greys out the buttons; the sharer's app drops everything they send. It is kept on the sharer's PC by plugin (`aw.restricted`). A restricted person's right-click menu in the call says so, with **Lift the restriction**.
- **How packets travel**: on a data channel of each voice connection (the one the call already has, peer to peer), never through a server.
- **The link** (`local_app`): on the host's PC, the app opens the program's pipe for the module and passes it the lines the program sends, and writes the lines the module makes.
- **The program's own sound** (`audio = { pipe = "<name>" }`, which needs `local_app`): a program of the plugin maker's own can hand over its sound itself, on `\\.\pipe\<name>`. The pipe carries interleaved stereo 32-bit floats, little-endian, at 48 kHz, and nothing else, all the time the program runs (silence included). While the plugin is on, the app reads the program's sound there instead of capturing it, wherever it is used: the call's shared audio, a Studio audio source on that program, a voice share's app track. So:
  - only what the program sends is shared, not every sound its process makes;
  - the program can send its sound before its own volume, so the host turning it down does not turn it down for listeners;
  - Windows' limit of one capture of a program at a time does not apply.

  Without `audio`, the program's sound is captured as any app's is. Windows lets only one capture take a program's sound, so the app captures each program once and shares that between the call and the Studio.

### The module's interface

Plain `extern "C"` exports; every number is a `u32`, a pointer an offset into the module's memory, and the module imports nothing. The app writes what it hands in into the module's buffer (`aw_share_buffer`), makes the call, and reads the outputs it returns before the next call. `module/src/exports.rs` in Ripple's plugin is a complete example.

| Export | The buffer holds | Called |
|---|---|---|
| `aw_api() -> u32` | | Once: 1 |
| `aw_share_buffer(len) -> ptr` | | Before each call that hands bytes in |
| `aw_share_start(is_host) -> n` | | A session starts: 1 on the host's PC, 0 on a listener's |
| `aw_share_from_link(len) -> n` | one line from the program | Host only, for each line the link reads |
| `aw_share_joined() -> n` | | Host only, when someone's connection opens or their listener's session starts and asks (at most every 10 s each): its packets go to that person alone |
| `aw_share_packet(name, data, by, from_host) -> n` | the packet's name, its data, the sender's name (lengths as the arguments) | A packet arrived, already checked |
| `aw_widget_action(len) -> n` | JSON `{"action": "...", "value": ...}` | A press in this PC's widget |
| `aw_widget_draw(element, w, h) -> n` | the custom element's name | A `draw` element needs drawing |
| `aw_share_output(i) -> ptr`, `aw_share_output_len(i) -> len` | | Output `i` of the last call |

Each output is a target byte, then a name and data, each a little-endian `u32` length and its bytes:

| Target | Name | Data | The app |
|---|---|---|---|
| 0: packet | the packet's name | the packet | Sends it: from the host to everyone (or to the one who joined), from a listener to the host |
| 1: link | | one line | Writes it to the program (host only) |
| 2: state | | a JSON merge patch (RFC 7386) | Applies it to this PC's widget state |
| 3: resource | its name | PNG or JPEG bytes | Keeps it for a `picture` binding naming it |
| 4: draw | the element's name | a draw list (JSON) | Paints it (`aw_widget_draw` only) |

The module runs in the page, a session for each share that is used: one as host while the share is on in a call or a Studio layer shows its widget, and one as listener for each person sharing with a part this PC has.

## The `automation` part

An automation is a WebAssembly module that is **told what happens on the stream** and may **ask the app to act**. It runs in the back end (`crates/aw-wasm`, `automation.rs`), the same on every system, beside the Studio: from the first event after its plugin is on, while the Studio is open or a stream is sent. It never runs at launch.

```toml
[permissions]
stream_events = true     # it is told chat and events
chat_send = true         # it may ask for chat messages to be sent
studio_control = true    # it may ask for changes in the Studio

[[automation]]
id = "bot"
name = "Chat bot"
module = "automation/chat-bot.wasm"

[[automation.role]]
name = "studio.automation"
```

The module follows the WebAssembly rules above: it imports nothing but `aw.log`, has at most 32 MB of memory, 5 seconds to start and 1 second for any call after. What it exports:

| Export | What it is |
|---|---|
| `aw_api() -> i32` | The format's version, 1 |
| `aw_automation_buffer(len: i32) -> i32` | Where the app may write `len` bytes (up to 256 KB) for the next call; 0 if it has no room |
| `aw_automation_configure(len: i32)` | Its settings and lists, as JSON in the buffer: `{"settings": {"<key>": <number>}, "lists": {"<key>": [<row>, ...]}}`. Called when it starts; a change to either starts the module afresh |
| `aw_automation_event(len: i32, now_ms: f64)` | One stream event, as JSON (below). Only with `stream_events` |
| `aw_automation_wake(now_ms: f64)` | The time it asked to be woken at has come |
| `aw_automation_output(i: i32) -> i32`, `aw_automation_output_len(i: i32) -> i32` | After any of the three calls: what it asks for. Output `i`'s place in its memory and its length, 0 for no such output. Up to 16, each one JSON object of up to 4 KB |

`now_ms` is milliseconds since 1970: a module has no clock of its own.

**A stream event** is the same shape for every service:

```json
{"service": "twitch", "own": false, "time": 1700000000000,
 "event": {"kind": "chat", "id": "...", "text": "!hype now",
           "author": {"id": "7", "name": "Ada", "color": "#ff7f50",
                      "roles": {"broadcaster": false, "moderator": true, "vip": false, "subscriber": true},
                      "badges": [{"url": "https://...", "animated": false}]},
           "fragments": [{"kind": "text", "text": "!hype now"}]}}
```

| `kind` | Fields | What it is |
|---|---|---|
| `chat` | `id`, `author`, `fragments`, `text` | A chat message. A fragment is `text`, or an `emote` with its `name` and `image` |
| `sub` | `author`, `tier`, `months`, `gifted_by`, `text` | A new or renewed subscription or membership |
| `gift-subs` | `author`, `count`, `tier` | Someone gave subscriptions away |
| `money` | `author`, `unit`, `micros`, `text` | Bits, a Super Chat or Sticker, Kicks. `unit` is `BITS`, `KICKS` or a currency (`USD`); `micros` is millionths of it. Amounts in different units are never added together |
| `follow` | `author` | |
| `raid` | `from`, `viewers` | |

`service` is `twitch`, `youtube` or `kick`. A module is never told a message the app sent itself (`own`), so it cannot answer its own answers.

**What a module may ask for**, one JSON object an output:

| Output | Needs | What the app does |
|---|---|---|
| `{"chat": {"service": "twitch", "text": "..."}}` | `chat_send` | Sends it as the signed-in account, through the same limits as the chat box (a burst, a repeat within 30 seconds and YouTube's daily allowance are held back). A message a chat would take for a command of its own (starting with `/` or `.`) is never sent for a plugin |
| `{"studio": {"kind": "layer", "scene": 1, "layer": 4, "set": "show"}}` | `studio_control` | Shows, hides or toggles (`show`, `hide`, `toggle`) a source of a scene |
| `{"studio": {"kind": "effect", "scene": 1, "layer": 4, "effect": 2, "set": "on"}}` | `studio_control` | Turns one of a source's effects `on` or `off`, or toggles it |
| `{"studio": {"kind": "scene", "scene": 3}}` | `studio_control` | Puts a scene on the program |
| `{"studio": {"kind": "audio", "source": 5, "set": "mute"}}` | `studio_control` | Mutes, unmutes or toggles a Studio audio source |
| `{"wake": 1700000000000}` | nothing | Calls `aw_automation_wake` at that time (at most a day ahead). The latest one asked for stands |

The numbers are the Studio's own ids, which a module gets from a `studio` field of its plugin's list (below): it never has to know what is in the Studio. All automations together get ten Studio changes a second. An ask the plugin has no permission for, one the app does not know, and a change to something that is no longer there are not carried out, and the plugin's window says why under **Where it's used**. A module that fails a call is stopped until its plugin changes.

### Lists: rows the user fills in

A plugin that needs more than single values declares a **list** (`[[plugin.list]]`, up to 2): rows the user adds and removes in the plugin's window, each with the same fields. The plugin says what a row is made of; the app draws the rows, keeps them (`plugins.lists`) and hands them to the plugin's automations when they are configured. A list needs an automation part to read it.

```toml
[[plugin.list]]
key = "commands"
name = "Commands"
about = "What viewers can type, and what happens."
row = "command"          # "Add a command"
max = 64                 # up to 64

[[plugin.list.field]]
key = "trigger"
name = "Command"
kind = "text"
most = 40
hint = "hype"

[[plugin.list.field]]
key = "action"
name = "What it does"
kind = "choice"
choices = ["Only answers in chat", "Shows a source"]

[[plugin.list.field]]
key = "layer"
name = "Source"
kind = "studio"
pick = "layer"
when = { field = "action", is = [1] }
```

| Field `kind` | Its value in a row | Also takes |
|---|---|---|
| `text` | text, one line | `most` (characters, 120 unless said, 200 at most), `hint`, `default_text` |
| `choice` | the choice's place, from 0 | `choices`, `default` |
| `slider` | a number | `min`, `max`, `step`, `unit`, `default` |
| `switch` | 0 or 1 | `default` |
| `studio` | what was picked, or `null` | `pick`: `layer`, `effect`, `scene` or `audio-source` |

- A list has up to 14 fields. `about` puts a sentence under any of them.
- `when` shows a field only while a choice field **before it** in the row is at one of the values listed, so a row asks only for what its other answers use. A hidden field keeps its value.
- A `studio` field is a pick from what is in the Studio now. Its value is `{"scene": 1, "layer": 4, "name": "Camera in Scene 1"}` (with `"effect"` for an effect; `{"source": 5, "name": ...}` for an audio source): the Studio's own ids, and the name as it was when picked. Hand the ids back in a `studio` ask.
- A row is one line in the plugin's window until it is opened: its first text, then what its last shown choice says. A list with a switch whose key is `on` shows a row that is off dimmed.
- Whatever the page sends is made to fit before it is kept: no more rows than `max`, each value one its field can hold, nothing a field did not declare.

## The `source` part

A source is **a picture of the plugin's own in the Studio**: a layer of a scene like a screen or a camera, moved, sized, turned and given effects like any other. The plugin's helper draws it (a native program, as for a helper effect: "Helpers" above), with see-through parts wherever it likes, so it sits over the sources under it. It is in Add Source › Elements (the third kind of source, beside Video and Audio), and can be added to a scene more than once: each layer is one of its own, with its own values.

```toml
[permissions]
native_code = true
stream_events = true      # only if what it draws follows the stream

[[source]]
id = "sub-goal"
name = "Sub goal"
about = "A bar that fills as people subscribe."
helper = { windows-x64 = "native/windows-x64/studio-elements.exe" }
size = [800, 140]          # what a new layer starts at, in canvas pixels; left out: the canvas

[[source.role]]
name = "studio.video-source"

[[source.setting]]
key = "fill"
name = "Bar"
kind = "color"
default = 0x9ccfd8

[[source.text]]
key = "title"
name = "Title"
most = 40
default = "Sub goal"
```

- `helper` names the program for each system; the part exists only where it has one. A plugin has one helper program a system, whichever of its parts (effects and sources) it serves.
- `size` is 16 to 3840 a side: the size a new layer of it has on the canvas. Without it a new layer is as large as the canvas, which suits things that cross the whole of it. It is only where a layer starts: **the picture is always as large as the layer is on the canvas**, whatever shape the user gives it, so nothing a helper draws is ever stretched. A helper lays out for the `width` and `height` its `open` names, not for the manifest's size.
- **Settings** (`[[source.setting]]`, up to 12) are each layer's own, set in the layer's Effects window under an entry named after the source; the plugin's window sets what a new layer starts with.
- **Texts** (`[[source.text]]`, up to 4) are lines of text the user sets: `key`, `name`, `most` (characters, 60 unless said, 200 at most), `about`, `default`. A text is one value for the part, the same on every layer of it, set in the plugin's window (`plugins.texts`).

**How it is drawn.** To the helper a source is a session like a filter's: `open` (with the part's id, the picture's size, three pairs of pictures and the fence, and the layer's values in order), then `frame` for each picture the program draws, `set` when one of the layer's values changes, `close` when the layer goes. When the layer is given another size (once it has kept it for a quarter of a second, so not at every step of a drag), the session is closed and another opened with the new size and new pictures: what an element shows should not depend on what its session remembers (a goal shows its count at once, it does not fill from nothing again). The pictures and the fence are shared and kept in time exactly as "Sharing pictures" and "Keeping time" say. Two things differ from a filter:

- **There is nothing to read.** The input of each pair is a see-through picture; the helper draws into the output and need not open the inputs (it closes the handles all the same). It still waits for the fence to reach `2n - 1` before it signals `2n`: the fence only goes up.
- **The colors come multiplied by their alpha** (premultiplied BGRA, what Direct2D draws). The canvas divides them again as it reads the picture. A pixel the helper leaves clear shows what is under the layer.

**Standing still.** A helper says `animating` with `on = false` when nothing it draws is changing, and `on = true` when something is again. While it says no, the canvas is not drawn again for its sake and it is sent no frames; one that never says is taken to be animating always. Say no only after the frame that shows the final state has been followed by one more that looks the same: what a helper draws is shown a frame late.

**What it is told of the stream** (with `stream_events`), besides the messages every helper gets:

| To the helper | Fields | Meaning |
|---|---|---|
| `texts` | `part`, `texts` (by key) | A part's texts, all of them: after `hello`, and when the user changes one |
| `totals` | `totals` | The stream's running totals: after `hello`, and when they change |
| `event` | `event` | Something happened on the stream: the same shape an automation is told ("The automation part") |
| `resource` | `url`, `path` | A picture an event named (an emote) is on this PC now: a PNG, GIF, JPEG or WebP file the helper may read. Sent once the app has fetched it, a moment after the event; an event's emote whose picture never comes is not drawn |

`totals` is `{"subscribers": {"twitch": 40, "kick": 5}, "new_subscribers": 7, "follows": 12, "money": {"BITS": 350000000, "EUR": 5000000}}`: how many subscribers (members) each service's channel has now; then, since the user last reset the counts (Settings › Studio › Connections), new subscribers, follows, and money in millionths **by its unit**. Money in different units is never added together or turned into another: a goal counts one unit.

A plugin has no network, so it never fetches a picture itself: the app does, from the services' own picture servers only, and keeps them (`%LOCALAPPDATA%\Anchor Watch\cache\stream-images`). A helper that does not know a message leaves it alone: later versions of the app may say more.

## The `controller` part

A controller maker: a native program that makes game controllers on this PC as the app asks for them. The app knows what a controller is and how it stands; what makes one appear to games (a driver, a bus) is the program's business. It exists for the same reason a helper does: such things are a system's or a maker's own, and the app carries none of them.

```toml
[[controller]]
id = "vigem"
name = "ViGEm controllers"

[[controller.role]]
name = "game.controller"

[controller.program]
windows-x64 = "native/windows-x64/vigem-pads.exe"

[permissions]
native_code = true
```

The part exists on the systems it has a program for. The program is started as a check is (no arguments, no console, in the folder it was unpacked to, its standard error to the app's log), and greeted the same way: `hello`, answered with `ready` or `unavailable` within 5 seconds, so one program can be both the part and the plugin's check. It is started when a game share that asks for controllers starts, and told `quit` (then given 2 seconds) when the share ends; it is also ended when its plugin is turned off. A program that stops by itself takes its controllers with it, and the host is told.

After `hello`, the app says (the check's framing, on the program's standard input), for controllers numbered from 0, at most four:

| Message | Fields | What it means |
|---|---|---|
| `plug` | `pad`, `kind` (`xbox` or `playstation`) | A controller of that kind appears. Answered with `plugged` (`pad`) or `failed` (`pad`, `reason`) |
| `state` | `pad`, `buttons`, `lt`, `rt`, `lx`, `ly`, `rx`, `ry` | The whole controller as it is now. Sent whenever it changes, up to a few hundred times a second, and never answered |
| `unplug` | `pad` | It goes |
| `quit` | | Every controller goes and the program ends |

A controller's state is in the layout web browsers call standard, the same for every make. `buttons` is a number, bit by bit: 0 A or cross, 1 B or circle, 2 X or square, 3 Y or triangle, 4 and 5 the left and right bumpers, 6 and 7 the triggers as buttons, 8 back or share, 9 start or options, 10 and 11 the sticks pressed, 12 to 15 the pad's up, down, left and right, 16 the guide or PS button, 17 the touchpad pressed. `lt` and `rt` are how far the triggers are pulled (0 to 255). The sticks are -32767 to 32767, right and down being more. Turning that into what its kind of controller sends is the program's work (`Plugins/Virtual Controllers/helper`).

The app decides everything else: who plays, which kind each controller is (always the kind the host chose), whether everyone is one controller, and that a controller is at rest while the game is not in front.

## The `encoder` part

An encoder: a native program that turns the pictures of a stream into H.264 or HEVC, in place of the system's hardware encoder (which the app uses for H.264 only). The app knows what it asks for (a size, a rate, a bit rate) and what comes back; what does the encoding (a card maker's own interface) is the program's business. It exists for the same reason a helper does: such an interface is a maker's own, and the app carries none of them.

```toml
[[encoder]]
id = "h264"
name = "NVENC H.264"

[[encoder.role]]
name = "video.h264-encoder"

[encoder.program]
windows-x64 = "native/windows-x64/nvenc.exe"

[permissions]
native_code = true
```

The part exists on the systems it has a program for. The program is started as a check is (no arguments, no console, in the folder it was unpacked to, its standard error to the app's log), and greeted the same way: `hello`, answered with `ready` or `unavailable` within 5 seconds, so one program can be both the part and the plugin's check.

**One program runs for each stream.** The app starts one whenever it would start the system's hardware encoder (the user's choice of encoder being a hardware one, or Automatic finding one), and tells it `quit` when the stream ends. The app has no list of which cards a plugin is for: the program is told the card and says whether it takes it.

After `hello`, in the check's framing:

| From the app | Fields | Meaning |
|---|---|---|
| `open` | `codec`, `adapter`, `width`, `height`, `fps`, `kbps`, `rate`, `peak_kbps`, `quality`, `speed`, `least_delay`, `two_pass`, `references`, `profile`, `keyframe_every`, `priority`, `pictures` | The stream. Answered `opened`, or `failed` with a `reason` within 5 seconds |
| `picture` | `n`, `slot`, `time`, `key` | The picture in `slot` is ready: picture `n` (counted from 1), of time `time`, to be a keyframe if `key` |
| `quit` | | The stream ends and the program with it |

| From the program | Fields | Meaning |
|---|---|---|
| `opened` | | It encodes this stream |
| `failed` | `reason` | It does not take this card or stream, or cannot go on. At any time; the stream is over for it then |
| `encoded` | `n`, `time`, `key`, `bytes` | Picture `n`, encoded: whether it came out a keyframe, and how many bytes it is. **Those bytes follow the message as they are**, with no framing of their own, and the next message follows them |

What `open` says:

- `codec`: `h264` or `hevc`. A part is asked only for what its role says it encodes (`video.h264-encoder`, `video.hevc-encoder`); one program can serve two parts, one for each. HEVC is Main profile: 8 bits, 4:2:0, with VPS, SPS and PPS before every keyframe.
- `adapter`: the graphics card the pictures are on, as in `hello`. A stream's card is not always the one `hello` named.
- `width`, `height` (even), `fps` (pictures a second at most; fewer come when the screen is still) and `kbps`.
- `rate`: `constant`, `variable` (up to `peak_kbps`) or `quality` (`quality`, 1 the smallest to 100).
- `speed`: 0 the fastest to 100 the best pictures; left out, the encoder's own choice. The Studio's seven quality presets, P1 to P7, are 0, 16, 33, 50, 66, 83 and 100.
- `least_delay`: true for a stream watched as it is made (a share, a preview), which also asks for speed 0: the least delay comes before how the pictures look. Left out, false.
- `two_pass`: true when each picture is to be looked over once before it is encoded (the Studio's two-pass mode). An encoder with no such pass encodes as it would without. Left out, false.
- `references`: how many earlier pictures a picture may be made from; left out, the encoder's choice.
- `profile`: `baseline`, `main` or `high`.
- `keyframe_every`: a keyframe every this many pictures, and whenever `key` asks for one.
- `priority`: `off`, `high` or `realtime`: how far ahead of other programs' work on the card the app puts its own. The program does the same with its work, or a running game delays its pictures.
- `pictures`: the shared pictures, as handles already in the program's process, which it closes when it has opened them.

What must come back is the stream as Annex-B, one access unit a picture, in the order the pictures were sent and each one once: no B-frames, nothing held back. A keyframe carries the stream's parameter sets. The colors are BT.709 in limited range, and the stream should say so.

### Sharing pictures

Each picture is a Direct3D 11 NV12 texture of the stream's size on the stream's card, shareable by NT handle (`D3D11_RESOURCE_MISC_SHARED_NTHANDLE`) with a keyed mutex (`D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX`), always locked with key 0. The app writes a picture under the lock, then sends `picture`; the program takes the lock, copies the picture to one of its own, and gives the lock back at once. A slot is the app's to write again when the program has answered `encoded` for it, so the program may fall behind by as many pictures as there are slots and no more: the app then leaves pictures out rather than queue them.

### When it does not work

- A program that answers `failed` to `open` (not its card, the card's limit of encodes at once reached) leaves that stream to the system's encoder. The reason is shown in the plugin's window.
- A program that stops, or says `failed`, mid-stream: the system's encoder takes over where it left off, starting with a keyframe, and no encoder program is started for a minute.

To try one without the app: `cargo run --release -p aw-encode --example encode_cost -- 1920 1080 60 10 live moving 4000 program=<path>` encodes made-up pictures through the program and prints what came back; `AW_ENCODER_PROGRAM=<path> cargo test -p aw-decode` decodes what it makes and checks the colors.

## The `decoder` part

A decoder is a native program too, declared as an encoder is (`[[decoder]]` with `id`, `name`, `about`, `[[decoder.role]]` and `[decoder.program]`, and `native_code` among the permissions). It decodes a kind of video the app's own player does not show, into pictures the app lends it on the graphics card. Its one role so far is `video.hevc-decoder`.

It is greeted as a check and an encoder are (`hello`, answered `ready` or `unavailable`), so one program can be a plugin's check, its encoders and its decoder; `ready` lists the parts it can do here by their ids. One program runs for each stream. After the greeting the app says:

| Message | Fields | What it means |
|---|---|---|
| `open_decoder` | `codec`, `adapter`, `width`, `height`, `priority`, `pictures` | The stream. `codec` is `hevc`. `pictures` are shared NV12 pictures of that size, each with a lock, as handles in the program's process (two at least). Answered `opened`, or `failed` with a `reason`, within 5 seconds |
| `packet` | `n`, `time`, `bytes` | One encoded picture: its `bytes` bytes (Annex B, parameter sets before every keyframe) follow the message as they are |
| `quit` | none | The stream ends, and the program with it |

and the program answers a `packet` with:

| Message | Fields | What it means |
|---|---|---|
| `decoded` | `n`, `time`, `slot` | A picture came out and is in the lent picture `slot`, put there under its lock. `time` is the time of the packet it came from. Pictures come in the order they are shown |
| `took` | `n`, `pictures` | Everything packet `n` gave has been said: the app does not wait for more |
| `failed` | `reason` | The stream is over (it changed size, the card was lost) |

The lent pictures are used in turn, so a picture is good until as many more have come as pictures were lent, less one: the app reads each one as it is told of it. A stream that changes size is opened again by the app with pictures of the new size.


## The `game` part

A game is **a page of the plugin's own that the people of a call are in together**: a board game, a whiteboard, anything several people look at and change at once. It is the one kind of part that draws itself, because what a game looks like is the game. The app gives it a frame to draw in, says who is there, and carries its packets between them; it never reads what they say.

```toml
[[game]]
id = "chess"
name = "Chess"
about = "Chess for two or four, with clocks."
page = "games/chess/index.html"    # an .html file under games/
glyph = "games/chess/icon.svg"     # optional: its card's glyph, made safe and colored as a widget's
most = 16                          # optional: people in it at once, the host included (1 to 64; 16 unless said)

[[game.role]]
name = "game.app"
```

A game needs no permission: its page can do less than any other code a plugin carries.

**Where it shows.** The game share window has a **Games** tab beside Applications, Remote desktop and Controls only, with a card for every game of the plugins that are on. Starting one makes its starter the **host** and opens the game over the middle of the app's window, under a top line of the app's own: the game's glyph and name, its `status`, how many are in it, **Put away** (the page keeps running, and the call's widget brings it back) and **End game** (**Leave** for someone who joined). The call gets a widget for it (the app's own, like the game share's): what is played, who is in it, and **Join** for everyone whose app has the same plugin on in the same version. Someone without it is told which plugin it takes. The game ends when its host ends it or leaves the call; a person is in one game at a time.

**What the page is.** An ordinary web page: HTML, scripts, styles, pictures and fonts, all from the plugin's `games/` folder (any file under it, by a path relative to the page). The app shows it in a frame that is shut off from everything else:

- It has an origin of its own and no storage: no cookies, no `localStorage`, nothing of the app's page.
- It loads nothing from anywhere but `games/` (and `blob:` and `data:` pictures and sound it makes itself): no network, no other page, no frames, no inline scripts. Scripts are files (`<script src>`); inline styles are allowed. A file is served only if it is of a kind a game has a use for: `.html`, `.js`, `.css`, `.json`, `.txt`, `.svg`, `.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.woff2`, `.wasm`, `.ogg`, `.wav`, `.mp3`.
- Its address holds the plugin's fingerprint, so a page never mixes two versions' files, and nothing is cached from one version to the next.
- It may run WebAssembly (a `.wasm` file under `games/`) and workers, which can do no more than the page can. The frame's origin is one of its own, so a worker cannot be started from a file's address: the page reads the script with `fetch` (which reaches `games/` and nothing else) and starts the worker from a `blob:` of it. Workers get no shared memory, so a module built for threads does not run: use a single-threaded build.
- It cannot leave its page, open a window or download a file. It may hold the pointer while something is dragged (pointer lock). A file chooser (`<input type="file">`) and pasting work; dropping files on it does not (the app takes drops itself and hands them on, below). The keys are the game's as soon as it is shown, with no click on it first.
- The app's own commands are out of its reach.

So a game cannot open files, the network or other programs any more than a shader can. What it has is the app's messages.

### The page's messages

The page and the app talk with `postMessage`: the page to `window.parent`, the app to the page's window. Every message is an object with `aw` naming it. A page takes messages only from `window.parent`.

| From the page | Fields | Meaning |
|---|---|---|
| `ready` | `api` (1), `panel` (`true`, or left out) | The page has loaded and listens. The app answers `hello`. Sent once. With `panel` the page is shown as a panel of the app's (below, "As a panel") |
| `send` | `data` (a string or an `ArrayBuffer`, up to 8 MB), `to` (a person's id; left out: everyone else in the game) | A packet for the same page on the others' PCs |
| `status` | `text` (up to 80 characters) | One line about the game as it stands ("Blitz 3+2 · White to move"), shown on the game's top line and in its widget on this PC |
| `store` | `value` (anything JSON holds, up to 64 KB as text) | Kept on this PC for this game and handed back in the next `hello`: what the user chose (a color scheme), not the game |
| `files` | `id` | Asks which files this game keeps on this PC. The app answers `kept` with `files` |
| `write` | `id`, `name`, `data` (an `ArrayBuffer`, up to 256 MB) | Keeps a file on this PC under that name, in place of one of the same name: a saved board, a campaign. Answered with `kept` and `files` |
| `read` | `id`, `name`, and to have only a part of it `from` (a byte's place; left out: the beginning) and `len` (how many bytes; left out: all the rest) | Asks for a kept file. Answered with `kept` and `data` |
| `remove` | `id`, `name` | Deletes a kept file. Answered with `kept` and `files` |
| `show` | `id`, `name` | Opens Explorer where the kept files are, with that one selected. Answered with `kept` |

| From the app | Fields | Meaning |
|---|---|---|
| `hello` | `api`, `me` (`{id, name}`), `host` (the host's id), `players` (`[{id, name}]`, the host first, then as they joined), `theme` (`{dark, backdrop, vars}`), `fonts` (the names of the fonts on this PC), `store` (what `store` kept, or `null`) | Who and where the page is. Once, after `ready` |
| `players` | `players` | Someone joined or left. Sent to everyone in the game |
| `packet` | `from` (a person's id), `data` | A packet another person's page sent |
| `theme` | `theme` | The user changed the app's theme, or the pattern behind the app or its colors |
| `drop` | `files` (`[{name, data}]`, `data` an `ArrayBuffer`, up to 20 files of 64 MB at most), `x`, `y` (where on the page, in its pixels) | The user dropped files on the game. A page hears of no drop by itself (the app takes every drop on its window), so the app hands on the ones that land on the frame. Nothing else on the PC is read |
| `kept` | `id` (the asking message's), and `files` (`[{name, size, at}]`, the newest first; `at` in milliseconds since 1970), `data` (an `ArrayBuffer`) or `error` (why it could not be done, in words) | The answer to `files`, `write`, `read`, `remove` and `show` |

- **People** are named by the app's own ids, which are the same on every PC. `me.id === host` on the host's PC. A name is what this PC calls that person.
- **Packets** go straight from one person's PC to another's, on the call's own connections (never through a server), in order and without loss between any two people. A packet sent to everyone is sent to each, so two people's packets can reach a third in either order: a game that needs one order for everyone sends through its host. The app takes a packet only from someone in the game, keeps a page to 8 MB a packet and 64 MB waiting for any one person (more is dropped), and cuts large ones up on the way; the page never sees that.
- **Kept files** are a game's own, on this PC only: `game-files/<plugin id>/<game id>/<name>.awsave` in the app's data folder. A page names a file and never sees a path. A name is letters, digits, spaces, `-` and `_`, up to 60 characters. A name with `.awi` after it is an image file (below) and is kept as `<name>.awi`, with no `.awsave`; the page names it with the `.awi`, and `files` lists it so. One game keeps 50000 files at most, each of 256 MB at most; how much they hold together has no limit but the disk's. They stay when the plugin is updated or removed; Delete All Data deletes them.
- **Joining late**: the app only says who is there. Bringing a newcomer up to date is the game's work: the host's page sees `players` grow and sends that person what they need.
- **The theme**: `vars` holds the app's colors and shapes by their CSS names (`--c-base`, `--c-surface`, `--c-overlay`, `--c-text`, `--c-subtle`, `--c-muted`, `--c-love`, `--c-gold`, `--c-rose`, `--c-foam`, `--c-iris`, `--c-hl-low`, `--c-hl-med`, `--c-hl-high`, `--border`, `--border-w`, `--r-sm`, `--r-md`, `--r-lg`, `--step`, `--btn-gap`, `--gap`, `--fs-sm`, `--fs-lg`, `--font`), and `dark` says whether it is a dark theme.
- **As a panel**: a page that sends `panel: true` with `ready` is treated as one of the app's own panels. Its `theme` is then the colors the app's panels have at the moment: while the user has a pattern behind the app (Settings, Theme), that is the set made from the pattern's gradient, with its accent colors, and not the chosen theme's own; `dark` says which side that set is on. `backdrop` is `true` while a pattern is behind the app: the app then draws the pattern behind the page, blurred and dimmed as behind its own panels, and the page must leave its own background out (`html` and `body` transparent) for it to show. `vars` then also holds the steps as veils (`--v-surface`, `--v-overlay`, `--v-hl-low`, `--v-hl-med`, `--v-hl-high`, `--v-border`): a little white or black to lay over whatever shows through, which is what the app's panels use for their rows and boxes, so none is a solid block on the pattern. What floats over the page (a menu, a window) keeps the solid ones. The page is never handed the pattern itself. A page that does not ask is shown as before: on a solid ground, in the chosen theme's colors. Castaway's `shared/base.css` does all of this for a page that uses its classes.
- **The app's look is the look of a game's controls.** Everything of a game that is a control (a bar, a button, a panel, a menu, a list, a field) is drawn as the app draws its own: the theme's corners (`--r-sm` for a button or a row, `--r-md` for a box), its spacing (`--step`, `--btn-gap`, `--gap`), its font and its two sizes, and no sizes or corners of the game's own. `Plugins/Castaway/plugin/games/shared/base.css` has the app's pieces ready (`.btn`, `.field`, `.panel`, `.floating`, `.menu` and `.menu-row`, `.glyph-btn`, `.segmented`, `.switch`, dropdowns, sliders, scroll bars). The web view's own right-click menu never shows in a game: a page shows a menu of its own, drawn as the app's, or none. **A scroll bar never adds to the spacing:** it stands in the padding that is already there between what scrolls and the edge of its box, against that edge, and what scrolls is as wide as it would be with no bar (so no gap is left for a bar beside the content, and nothing moves aside when one shows). What the game itself looks like (a board, a canvas) is its own.

`Plugins/Castaway/plugin/games/shared/aw.js` is a small script that does the talking (`aw.on('hello', ...)`, `aw.on('drop', ...)`, `aw.send(data, to)`, `aw.status(text)`, `aw.store(value)`, and `aw.files()`, `aw.write(name, bytes)`, `aw.read(name)` (`aw.read(name, from, len)`: a part of it), `aw.remove(name)`, `aw.show(name)` (Explorer opens with that file chosen) as promises) and puts the theme's variables on the page; another plugin may copy it.

### An image file

An Anchor Watch image (`.awi`) is one image as one file: the picture ready to be shown, how it was made, and the file it was made from. Any plugin may keep its images so, and what reads one from one plugin reads one from another. `Plugins/Castaway/plugin/games/shared/awi.js` writes and reads it (`awi.pack(...)`, `awi.open(bytes)`, `awi.parse(bytes)`); another plugin may copy it.

| Bytes | What |
|---|---|
| 4 | `AWI1` |
| 4 | The head's length, the low byte first |
| 4 | The length of the small picture and the levels together, the low byte first |
| the head | JSON, UTF-8: `{ "v": 1, "name", "crisp", "make", "small": { "type", "size" } or null, "levels": [{ "w", "h", "type", "size" }], "original": { "type", "size" } or null }` |
| `small.size` | A small picture of the image (for a list or a tile), or nothing |
| each level's `size` | The levels (mipmaps), the largest first: each a picture a browser reads (`type`: `image/png`, `image/webp`, `image/jpeg`), `w` by `h` pixels (0: not known). 1 to 16 of them, a side at most 16384 |
| `original.size` | The file the image was made from, as it was added, or nothing |

- `name` is what the image is called. `crisp`: pixel art, shown with its pixels sharp however large.
- `make` says how the levels were made from the original, in the words of whoever made them, or is `null`. The tabletop writes `{ on, max, filter, comp, crop, turn, fx, fy }`: whether there are mipmaps, the most pixels of the longer side, `smooth` or `near`, `lossless`, `high`, `medium` or `low`, what is cut off each side (left, top, right, bottom, as parts of 1, or `null`), quarter turns, and mirrored across and up and down. A reader that does not know a `make` shows the levels as they are.
- The original is last, so that showing the image never reads it: the first twelve bytes say where it begins (12 + the head's length + the third field). A reader takes the first part of the file (`read` with `from` and `len`) and the original only to make the levels anew.
- Later versions add fields to the head; a reader takes `v` 1 and leaves alone what it does not know.

### What the app checks

- The page and everything it loads come from `games/` of a plugin that is on; the frame can be on no other address.
- A packet reaches a page only from someone the host's app says is in the game, for the game that is running, and only on a PC that joined it.
- Joining takes the same plugin in the same version, so two people's pages always speak the same packets.

To try a page without the app, serve `Plugins/Castaway` from a local web server and open its `harness.html` in a browser: it stands in for the app, shows up to four copies of a game side by side and passes their packets between them.

## Where plugins live

- **Installed**: `%APPDATA%\Anchor Watch\plugins\<id>.awp`, through Add a plugin. Removing one deletes the file, its unpacked programs, and what was kept for it.
- **Developing**: developer mode reads a plugin from where it is made instead of copying it into the app. The bug at the top right of Settings › System › Plugins asks for the plugin's `.awp` (where your build leaves it); the app remembers the file and reads it at every start. Such a plugin has a bug at the left of its bar and a reload under its settings glyph: after a new build, reload reads the file again, so the change shows without adding the plugin again or restarting (what ran of the plugin starts afresh, and its check runs again because its fingerprint changed). It wins over an installed copy with the same id. Its window has "Remove from developer mode", which leaves the file as it is. In a debug build, `AW_PLUGIN_DEV` names folders of plugin files (separated by `;`) for the run; those reload the same way but are not removed from the app.
- **Programs**: unpacked to `%LOCALAPPDATA%\Anchor Watch\plugins\<id>\<fingerprint>\`, with compiled WebAssembly modules in its `compiled\`, each sealed for this Windows user so that a file anything else wrote or changed is not run but compiled again. Folders of plugins and versions that are gone are removed.
- **Games**: what a game's page asked to keep (`store`) is in the page's storage, by part (`aw.games.store`); its kept files are in `game-files/` in the data folder (`gamepages.rs`).
- **What is kept**, in the settings database, all by id so it survives an update: whether each is on (`plugins.on`), its own settings (`plugins.settings`), its parts' starting values (`plugins.parts`) and texts (`plugins.texts`), the rows of its lists (`plugins.lists`) and its last check (`plugins.checks`); where the plugins in developer mode are is in `plugins.dev`, and the key each installed plugin's id belongs to in `plugins.authors`. Each use's own values are kept with the use: a filter's in the Studio's scenes (see `How they are stored`).

## Later

- **An image sequence (`.awis`)**: the animated companion of the image file, with a frame rate, made from a group of images or from one image cut into a grid of columns and rows, the built animation kept in the file. Planned and not built; the plan is in `PLAN.md`.
- **Signing**: an `.awp` signed with the author's Anchor Watch identity, so a plugin passed between friends shows who made it and that it wasn't changed. This matters as soon as plugins are shared rather than installed by their user.
- **A plugin's icon** shown in Settings.
- **Data files** a module reads through the app (a model too large to embed).
- **More roles**: a filter on a call's camera (`voice.camera-filter`), which does not go through the canvas; a widget of its own, with no share (a scoreboard fed by its module alone).
- **A share's settings** handed to its module, and settings of the app's for a game.
- **A pack command** that checks `plugin.toml`, builds and zips in one step, whole and for each platform.
- **Helpers in a sandbox of the system's own** (an AppContainer), so a helper can reach the graphics card and its library but not the user's files or the network.

## Where the code is

- The format and its checks: `crates/aw-plugin` (`manifest.rs`, `archive.rs`, `layout.rs`, `list.rs`, and what is said to each kind of program: `check.rs`, `helper.rs`, `controller.rs`, `encoder.rs`, `decoder.rs`).
- The app's registry, the checks and the plugin's window: `apps/desktop/src-tauri/src/plugins.rs`, `components/settings/PluginsPage.svelte`, `PluginWindow.svelte`, `PluginRows.svelte`, `lib/plugins.svelte.ts`.
- Effects and sources on the canvas: `crates/aw-canvas` (`canvas/helper.rs`, `d3d11.rs`), `pipeline/scene.rs`.
- Suppressors: `public/plugins/suppressor.js` and `lib/microphone.ts` in the page, `crates/aw-wasm` and `aw-mixer`'s `plugin.rs` in the back end.
- Widgets and shares: `components/widget/`, `lib/widget/`, `lib/plugin-share.svelte.ts`, the plugin channel in `lib/rtc.ts`.
- Automations: `aw-wasm`'s `automation.rs`, the app's `automation.rs`, `services.rs`.
- Encoders and decoders: `aw-encode`'s `program.rs` and `program_decoder.rs`, `pipeline/video.rs`, `hevc.rs`.
- Games: `gamepages.rs` (the `awgame` address the pages are served from, and kept files), `lib/gameApps.svelte.ts`, the apps channel in `lib/rtc.ts`, `components/voice/GameAppView.svelte`.
- Getting a plugin from someone who has it on: `plugin_exchange.rs`.

## Not built yet

1. Timing WebAssembly modules on the audio thread, and stopping one that keeps running late.
2. A plugin's icon in Settings.
3. Everything under "Later".
