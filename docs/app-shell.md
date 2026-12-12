# The app shell: start-up, windows, settings, storage, the page and its styles

This chapter describes the frame every other system of Anchor Watch runs in: how the
project is built, what happens between the start of the process and the first picture,
which windows and web views exist, where every byte of state is kept, how the Svelte
page is organized and talks to the Rust back end, and the rules its styles follow.

It is written from the code as it stands. File paths are relative to the repository
root unless they start with `src/` (then they are under `apps/desktop/src/`) or name a
Rust module (then they are under `apps/desktop/src-tauri/src/`).

## 1. Overview

Anchor Watch is one Windows process (`Anchor Watch.exe`; a plain `cargo build` names it `anchor-watch.exe`) built with Tauri 2. The Rust
side owns capture, encoding, transport, the social layer and all files. The page is a
Svelte 5 single-page app drawn by the WebView2 Runtime. The two talk through Tauri
commands (page to back end), Tauri events (back end to page, and window to window) and
two custom URI schemes that serve bytes to the page.

Key facts:

- One main window, with no native frame. The page draws the title bar and resize edges.
- Extra windows load the same page with a `?view=` parameter: POP players and the game
  share overlay. Web widgets are separate web views inside the main window.
- Preferences are split three ways: a SQLite database (back end settings), the web
  view's `localStorage` (page preferences) and Windows Credential Manager (secrets).
- Two data folders named `Anchor Watch`, one under `%APPDATA%` (the user's own data) and
  one under `%LOCALAPPDATA%` (what this PC can make again).
- One copy of the app at a time, unless debug mode is on.
- Development switches (`AW_...` environment variables) are honored by debug builds only.

## 2. Repository layout and build

### 2.1 Layout

| Path | What it is |
|---|---|
| `Cargo.toml` | The workspace: members `apps/desktop/src-tauri` and `crates/*`, resolver 3, edition 2024, `rust-version = "1.90"`, version `1.0.0` (shown as 1.0), `publish = false`. |
| `rust-toolchain.toml` | Channel `stable`, components `rustfmt` and `clippy`, target `x86_64-pc-windows-msvc`. |
| `.cargo/config.toml` | Sets `CMAKE` to the copy that ships with Visual Studio Build Tools (libopus is built with it). The path is absolute and names Visual Studio 18. |
| `apps/desktop/` | The desktop app. `src/` is the page, `src-tauri/` the Rust crate `anchor-watch`, `public/` static files copied into the build (`sounds/`, `denoise/`, `plugins/suppressor.js`, `leveler.js`), `scripts/denoise.mjs`, `dist/` the built page. |
| `apps/desktop/src-tauri/` | `Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json`, `icons/` (`icon.png`, `icon.ico`), `examples/` (`helper_canvas.rs`, `source_canvas.rs`), `src/`. |
| `crates/` | 21 library and tool crates: `aw-cache`, `aw-canvas`, `aw-capture`, `aw-clip`, `aw-db`, `aw-decode`, `aw-denoise`, `aw-dht`, `aw-diagnose`, `aw-encode`, `aw-file`, `aw-mixer`, `aw-plugin`, `aw-proto`, `aw-rendezvous`, `aw-services`, `aw-social`, `aw-sound`, `aw-transport`, `aw-turn`, `aw-wasm`. This chapter covers `aw-db` and `aw-diagnose`. |
| `Icons/` | 180 SVG files, built into the page (section 16). |
| `Plugins/`, `AW Pattern Tool/`, `Ripple Music App/`, `UI edit app/`, `Audio/`, `Layout/` | Plugins, side projects and design sources. Not part of the app's build, except that `Layout/` holds the guide pictures `app.css` refers to. |
| `PLAN.md`, `README.md`, `UI-SIZES.md`, `PATTERNS.md`, `TESTING.md`, `DECENTRALIZED.md`, `SCREENSHARE.md` | Background documents. `TESTING.md` is a working note kept outside the repository. |
| `docs/` | These chapters. |

### 2.2 Front end tooling

`apps/desktop/package.json` (package `anchor-watch-desktop`, ES modules):

| Script | Command | Use |
|---|---|---|
| `dev` | `vite` | The page alone in a browser, at `http://localhost:1420` (browser preview, section 12.4). |
| `build` | `vite build` | Writes `apps/desktop/dist`. |
| `check` | `svelte-check --tsconfig ./tsconfig.json --fail-on-warnings` | Type and Svelte checks. This is the only automated check of the page. |
| `denoise` | `node scripts/denoise.mjs` | Not read for this chapter. |
| `tauri` | `tauri` | The Tauri CLI. |

The only runtime dependency is `@tauri-apps/api` 2.12.4. Dev dependencies: Svelte
5.57.3, Vite 8.3.5, TypeScript 6.0.3, `svelte-check` 4.7.8, `@tauri-apps/cli` 2.12.4.

`vite.config.ts`: fixed port 1420 with `strictPort`, build target `chrome120` (WebView2
is current Chromium, so there are no older-browser transforms), `envPrefix` `VITE_` and
`TAURI_ENV_`, and `server.fs.allow` widened to `..` and `../../../Icons` because the
icons live outside the front end. `svelte.config.js` only sets `vitePreprocess()`.

### 2.3 The Rust crate

`apps/desktop/src-tauri/Cargo.toml` depends on `tauri` 2 with features `protocol-asset`
(the clip library plays files through the asset protocol) and `unstable` (more than one
web view in a window, used by web widgets). All workspace crates except `aw-db` are
Windows-only dependencies.

`build.rs` adds the linker argument `/DEPENDENTLOADFLAG:0x800` on MSVC before calling
`tauri_build::build()`. This makes Windows load the program's imported system DLLs from
System32 only, never from beside the exe. The comment records why: a file named like a
system DLL in the same folder crashed the app at every start.

Workspace profiles:

- `[profile.release]` sets `debug = "line-tables-only"`, so a crash names file and line.
- The WebAssembly compiler's crates (`cranelift-*`, `regalloc2`, `wasmparser`,
  `wasmtime`, `wasmtime-environ`, `wasmtime-internal-cranelift`) are built at
  `opt-level = 2` even in debug builds, because unoptimized they take minutes over a
  plugin's model.

### 2.4 Debug versus release

| | Debug build | Release build |
|---|---|---|
| Console | Kept. `println!` and `eprintln!` show there. | None (`windows_subsystem = "windows"`). Output goes nowhere unless debug mode is on (section 9.2). |
| `AW_...` switches | Honored through `dev_var`. | Ignored. |
| `WEBVIEW2_USER_DATA_FOLDER` | Left alone if the launcher already set it. | Always set to `%LOCALAPPDATA%\Anchor Watch`. |

The Cargo feature `custom-protocol` (`tauri/custom-protocol`) embeds the built page
(`../dist`) in the binary. `npm run tauri build` turns it on. A debug build with the
page embedded is made with `npm --prefix apps/desktop run build` followed by
`cargo build -p anchor-watch --features custom-protocol`; `TESTING.md` calls this the
console build. Without the feature the window loads `devUrl` (`http://localhost:1420`),
which `npm run tauri dev` serves by running `beforeDevCommand` (`npm run dev`).

`bundle.active` is `false` in `tauri.conf.json`: no installer is produced. The product
is the single exe.

### 2.5 Environment switches

`main.rs` defines `dev_var(name)` and `dev_var_str(name)`. Both return `None` unless
`cfg!(debug_assertions)` is true. The stated reason: no launcher or other program can
quietly change a release build's identity, where its settings live, its rendezvous
server or where its clips go.

Switches read through `dev_var` (debug builds of the app only):

| Variable | Read in | Effect |
|---|---|---|
| `AW_DATA_DIR` | `settings.rs`, `crash.rs`, `reset.rs`, `cleanup.rs`, `social.rs`, `plugins.rs`, `scene.rs`, `services.rs`, `sounds.rs`, `stickers.rs`, `themes.rs`, `watch.rs` | One folder replaces both data folders. The database, identity, friends, chats, logs, themes, stickers, sounds, masks and plugins go under it; the rewind cache is `<dir>\cache`, compiled plugin programs `<dir>\plugin-programs`. The copy is never refused as a second copy and claims no profile. Streaming sign-ins use the Credential Manager prefix `AnchorWatch/service-test`. Clean-up skips the Studio replay cache. A reset does not touch `%LOCALAPPDATA%`. |
| `AW_CLIP_DIR` | `clips.rs` `clips_folder` | Clips go to this folder instead of `Videos\Anchor Clips`. |
| `AW_RENDEZVOUS` | `settings.rs` `rendezvous_url` | Overrides the saved rendezvous server. |
| `AW_NO_PORT_FORWARD` | `host.rs` `start_node` | Set: the node does not ask the router to forward ports. |
| `AW_FORCE_RELAY` | `host.rs` `start_node` | Set: `relay_only`, viewers are offered nothing but the relay. |
| `AW_ENCODER` | `pipeline/video.rs` `wanted_encoder` | `software` or `automatic` overrides the saved encoder choice. |
| `AW_SHARE_HEVC` | `hevc.rs` `shares` | Set: shares are encoded in HEVC whatever the setting says (a plugin encoder is still needed). |
| `AW_GAME_DRY` | `game.rs` `dry` | Set: game share hands nothing to Windows and makes no controllers; what would be done is only counted. |
| `AW_PLUGIN_DEV` | `plugins.rs` `Registry::scan` | A `;` separated list of plugin folders loaded after the installed ones. One with the same id wins. |
| `AW_SERVICE_HOSTS`, `AW_SERVICE_CLIENTS` | `services.rs` `Services::start` | Paths of JSON files that override fields of the streaming services' hosts and client ids. |
| `AW_FAKE_EVENTS` | `services.rs` `Services::start` | Path of a file of made-up stream events, replayed 6 seconds after start. |

Switches read directly from the environment (not through `dev_var`):

| Variable | Read in | Effect |
|---|---|---|
| `AW_CAPTURE_LOG` | `crates/aw-capture/src/capture/mod.rs` | Counts captured pictures and reports them. Gated by `cfg!(debug_assertions)` at the point of use. |
| `AW_SW_THREADS` | `crates/aw-encode/src/software.rs` `worker_threads` | Sets the software encoder's slice thread count (1 to 64). Not gated: a release build honors it too. |
| `AW_SW_HEIGHT`, `AW_DUMP_DIR`, `AW_ENCODER_PROGRAM`, `AW_TEST_VIDEO`, `AW_TEST_WINDOW`, `AW_TEST_AT`, `AW_TEST_OWN_COVER` | Test code in `aw-encode`, `aw-decode`, `aw-file`, `aw-capture` | Inputs to tests and measurements. Not read by the app. |

`WEBVIEW2_USER_DATA_FOLDER` is the WebView2 Runtime's own variable; `folders.rs`
`place_webview` sets it (section 2.4).

## 3. The start-up sequence

`main()` in `main.rs`, in order. Steps 1 to 6 run before Tauri exists.

1. `crash::install()`. Sets the panic hook and the unhandled exception filter
   (section 9.1).
2. `social::second_copy_refused()`. If another copy holds the first profile and debug
   mode is off, the open copy is asked to come forward and this process returns from
   `main` (section 8). Nothing of the open copy's has been touched yet.
3. `debuglog::start()`. If `debug.on` exists, stdout and stderr are redirected into
   `debug.log` from here on (section 9.2).
4. `crash::check_webview2()`. Looks for the WebView2 Runtime in the registry. If it is
   missing a message box offers the download page; Yes opens it and ends the start, No
   tries to start anyway.
5. `folders::place_webview()`. Sets `WEBVIEW2_USER_DATA_FOLDER` so the web view makes
   its `EBWebView` folder under `%LOCALAPPDATA%\Anchor Watch`. Done before any other
   thread exists, because it changes the process environment.
6. `reset::run_pending()`. Carries out a reset the last run asked for (section 10.1).
7. The Tauri builder is made and two URI schemes are registered: `awgame` (synchronous,
   `gamepages::response`) and `clip` (asynchronous; each request is answered on a new
   thread by `social::clip_response`, because fetching a part from another PC takes time
   and must not block the web view's thread).
8. The `setup` closure runs once the app handle exists:
   1. `Settings::open` opens the database (section 6.1).
   2. `tracks::init_share_capture`, `gpu_preference::init` (records the graphics
      preference Windows had at start), `hevc::init`.
   3. `program::init`, `camera_controls::init`, `tracks::init`, `studio_audio::init`,
      `plugins::init`, `scene::init`.
   4. `external::start`. External sources start first so channels made of them receive
      at once.
   5. `social::profile_dir` picks the profile folder and claims its mutex. In the first
      copy it also starts the thread that waits for the come-forward event.
   6. `Identity::load_or_create(dir\identity.bin)` loads this profile's keys.
   7. `host::HostState::new(settings, app, identity id)` is built and managed.
   8. `social::Social::start(app, node, identity, dir, dht_on)` with `net.dht`
      (default on). Then `set_relay_cap` (`net.relay_cap`, default 8),
      `set_send_limit` (`net.file_limit`, if set) and `set_help_friends` (`net.relay`,
      default off). `Social` is managed as `Arc<Social>`.
   9. `tunnel::TunnelState::default()` is managed.
   10. `services::Services::start`, then `automation::start` with its hub. `Services`
       is managed.
   11. `crash::watch` starts the run watch thread (section 9.1).
   12. `Settings` is managed.
   13. A thread runs `clips::adopt_strays`: clip files the library has no record of are
       taken in.
   14. `sounds::start`: the sound board gives the node its bites. This comes after the
       host state and settings.
9. `watch::WatchState` and `shareaudio::ShareAudioState` are managed, the window and
   web view event handlers are set (section 4.4) and the command handler is registered
   (section 5).
10. `builder.build(...)`. On failure the error is printed, `crash::fatal` logs it and
    shows a message box, and the process exits with code 1. A failed `setup` (for
    example "Anchor Watch is already open." from `profile_dir`) arrives here.
11. `app.run(...)`. On `RunEvent::Exit`: `HostState::shut_down`, `WatchState::shut_down`,
    `Social::close` (clears the chat cache and saves the outbox) and `crash::closed`
    (removes `running.txt`).

The page then starts (section 12.1). When it has loaded it calls the command `ui_ready`,
which prints `UI ready` and calls `pipeline::audio::set_mic_muted(false, false)`: a page
that starts, or starts again, is in no call, so any mute it left on the stream's
microphone tracks is lifted.

## 4. Windows, web views and what each loads

All windows share one WebView2 environment, which takes one set of browser arguments.
The string exists twice and the two must be kept equal by hand: `additionalBrowserArgs`
in `tauri.conf.json` for the main window and `popout::BROWSER_ARGS` for everything made
in code. A web view created with different arguments is not made at all
(`webwidgets.rs`). The arguments are:

```
--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion,IntensiveWakeUpThrottling
--autoplay-policy=no-user-gesture-required
--disable-renderer-backgrounding
--disable-background-timer-throttling
--disable-backgrounding-occluded-windows
```

Sound may start without a click (a friend's sound bite, a POP window's channel), and a
page keeps full speed while its window is hidden or minimized, because the call and a
game share's input run in the main window's page while the user is in a game.

### 4.1 The windows

| Label | Made by | Loads | Properties |
|---|---|---|---|
| `main` | `tauri.conf.json` | `index.html` (or the dev URL) | 1440 x 860, minimum 720 x 560, `decorations: false`, `shadow: false`. Title `Anchor Watch`. |
| `pop-<sub>` | `popout::open_pop` | `index.html?view=pop&sub=<n>` | 480 x 270, no decorations, no shadow, transparent, always on top. Title `POP · <title>`. One per watched channel that is popped out. |
| `overlay` | `overlay::game_overlay_show` | `index.html?view=overlay` | No decorations, no shadow, transparent, always on top, not in the taskbar, not resizable, created hidden. Placed over the monitor the foreground window (the game) is on. |
| `web-<id>` (a web view, not a window) | `webwidgets::web_widget_show` | An external `https://` address | A child web view of the main window, positioned by the page in logical pixels. Hidden views keep running. The id must be 1 to 40 characters of lower-case letters, digits and dashes. |

`open_pop` is an `async` command on purpose: a synchronous command runs on the main
thread on Windows, and a web view window built there waits for that same thread, so the
app would hang.

A POP window keeps its picture's shape while it is resized. `popout::keep_shape`
subclasses the window (`SetWindowSubclass`, subclass id `0x504f50`) and corrects the
rectangle Windows proposes in `WM_SIZING` with `shaped(edge, rect, ratio, min_width)`.
Top and bottom edges set the height and the width follows; every other edge and corner
sets the width. The minimum width is `MIN_WIDTH` = 200 physical pixels. `set_pop_shape`
accepts ratios from 0.2 to 5.0. When a POP window is destroyed, `pop-closed` is emitted
with its subscription number.

The overlay's key is registered with Windows (`RegisterHotKey`, id `0x4157`) on its own
thread for as long as a game share runs; a press emits `game-overlay-key` to `main`.
When the overlay is put away, the window that was in front before is brought forward
again.

### 4.2 Capabilities

`capabilities/default.json` names web views, not windows: `main`, `pop-*` and `overlay`.
They get `core:default` plus window permissions: start dragging, start resize dragging,
set minimum size, set size, is-maximized, is-fullscreen, minimize, toggle maximize,
internal toggle maximize and close. A web widget's view (`web-<id>`) matches none of the
names and gets no access to the app's commands.

### 4.3 Content security policy and URI schemes

The policy for the app's own page, from `tauri.conf.json`:

| Directive | Value |
|---|---|
| `default-src` | `'self'` |
| `script-src` | `'self' 'wasm-unsafe-eval'` |
| `connect-src` | `'self' ipc: http://ipc.localhost` |
| `img-src` | `'self' data: blob:` |
| `media-src` | `'self' blob: asset: http://asset.localhost clip: http://clip.localhost` |
| `style-src` | `'self' 'unsafe-inline'` |
| `frame-src` | `awgame: http://awgame.localhost` |

The page can reach no network address itself. Everything that leaves the PC goes through
the back end.

| Scheme | Address on Windows | Served by | What it serves |
|---|---|---|---|
| `asset` | `http://asset.localhost/...` | Tauri's asset protocol | Clip files. The configured scope is empty; `clips::list_clips` adds each existing clip file to the scope with `allow_file`, so only those can be read. |
| `clip` | `http://clip.localhost/<room in hex>/<hash>/<size>` | `social::clip_response` | A video a chat message carries, by range, read from disk or fetched in parts from a member who has it. |
| `awgame` | `http://awgame.localhost/<plugin id>/<fingerprint>/games/...` | `gamepages::response` | A plugin's game pages, GET only, for the plugin version loaded now. Every answer carries its own policy (`gamepages::policy`): `default-src 'none'`; scripts, styles, pictures, media, fonts and `connect-src` only from the same address (scripts may also compile WebAssembly, styles may be inline, pictures and media may also be `blob:` or `data:`); workers from it or `blob:`; no frames, objects, forms or base URI. |
| `awgame` | `http://awgame.localhost/-pattern/box.html` and `box.js` | `gamepages::pattern_box` | The pattern box (section 14.4). Checked before any plugin path, so no plugin can stand in for it. Its policy is tighter: `default-src 'none'; script-src <origin>; worker-src blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'`, with `nosniff` and `no-store`. |

### 4.4 Window events handled by the back end

- A `DragDrop::Drop` on any window or web view calls `dropped::remember(paths)`. Tauri
  reports a drop on the window or on its web view depending on version, so both are
  listened to and a path heard twice is kept once. Commands that open a file by path
  check it with `dropped::chosen`: only a file the user dropped in this run may be
  opened, so a page script can read nothing else from disk. At most `MAX_KEPT` = 128
  paths are kept, in memory only, each as given and as `canonicalize` resolves it.
- `WindowEvent::Destroyed` calls `awake::window_closed(label)`, so a window that kept
  the display on no longer does.

### 4.5 Small Windows integrations

- `awake.rs`: `keep_display_awake(on)` is called by a window when one of its players
  fills the screen. While any window holds it, a dedicated thread named `display awake`
  calls `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)`,
  and `ES_CONTINUOUS` alone when none does. One thread says it and takes it back because
  the state belongs to a thread.
- `thumbbar.rs`: the buttons under the main window's taskbar preview. The page draws the
  icons and sends pixels; `set_thumb_buttons` takes 1 to 7 buttons (`MOST`), each icon
  at most 64 pixels a side (`MOST_SIDE`), and gives them to `ITaskbarList3` on the
  window's thread (`ThumbBarAddButtons` once, `ThumbBarUpdateButtons` after). A press
  emits `thumb-button` with the button's id. When Explorer restarts
  (`TaskbarButtonCreated`) it emits `thumb-bar-reset` and the page sends the buttons
  again. `taskbar_light` reads `SystemUsesLightTheme` so the page can draw dark icons.
- `clipboard.rs`: `copy_picture` takes a raw request body (width, height and PNG length
  as 4-byte little-endian numbers, the PNG, then RGBA pixels) and puts a `CF_DIB` bitmap
  (see-through parts on white) and a `PNG` format on the clipboard. Limit: 8192 x 4608
  pixels (`MOST_PIXELS`). The clipboard is opened with up to 5 retries 40 ms apart. It is
  done in the back end because the page may only write the clipboard while focused.
- `gpu_preference.rs`: reads and writes Windows' per-program graphics preference at
  `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`, value name the exe's full path,
  text such as `GpuPreference=2;` (1 power saving, 2 high performance). Other entries in
  the same text are kept. "Let Windows decide" removes the entry. A change takes effect
  at the next start; `View.pending` says so by comparing with `AT_START`.
- `main.rs` `open_link`: opens a link with `explorer.exe`, but only one listed in
  `LINKS`, which holds `https://lucide.dev/` (the About tab's credit).

## 5. The command surface

All commands are registered in one `tauri::generate_handler!` list in `main.rs`. The
page calls them with `invoke('<name>', args)`. Counts are from that list.

| Module | Commands | Area |
|---|---|---|
| `main` | 2 | `ui_ready`, `open_link` |
| `social` | 52 | Friends, invites, groups, presence, rooms and messages, files, pictures, `rtc_send`, network switches (`dht_enabled`, relay, file limit), `ice_servers` |
| `plugins` | 25 | Listing, checks, on and off, settings, install and remove, developer plugins, links, widgets, modules |
| `host` | 24 | Monitors, windows, presets, profile and name, audio tracks, encoders, go live, outputs, rendezvous server, share scope |
| `program` | 17 | Studio settings and preview, program state, recording, the Studio clip, custom servers' stream keys |
| `sounds` | 15 | The sound board and friends' bites |
| `services` | 14 | Streaming service sign-in, chat, totals, viewers |
| `studio` | 12 | Preview, channels, thumbnails, cameras, looks |
| `tunnel` | 10 | Port tunnel host and guest |
| `watch` | 9 | Group view, watching channels, playback |
| `game` | 8 | Game share |
| `scene` | 7 | Scenes, layers, masks, tables |
| `scenes_kept` | 3 | `keep_scenes`, `kept_scenes`, `keep_unreadable_scenes`: the Studio's scenes in a file |
| `gamepages` | 6 | A game's own files |
| `tracks` | 6 | Track play rules, automatic tracks, capture method |
| `studio_audio` | 6 | Studio audio sources |
| `themes` | 6 | `themes`, `system_fonts`, `save_theme`, `theme`, `delete_theme`, `export_theme` |
| `clips` | 6 | The clip library |
| `clip_convert` | 5 | Clip streaming and thumbnails |
| `popout` | 5 | `open_pop`, `close_pop`, `pop_clip`, `set_pop_shape`, `set_pop_fullscreen` |
| `debuglog` | 4 | `debug_mode`, `set_debug_mode`, `debug_log_kept`, `show_debug_log` |
| `stickers` | 4 | Stickers |
| `webwidgets` | 4 | `web_widget_show`, `web_widget_hide`, `web_widget_reload`, `web_widget_close` |
| `external` | 4 | External sources |
| `camera_controls` | 3 | Camera controls |
| `hevc` | 3 | HEVC sharing |
| `llm` | 3 | `llm_settings`, `set_llm_key`, `set_llm_model` |
| `direct` | 2 | `place_direct_view`, `direct_view_size` |
| `gpu_preference` | 2 | `gpu_preference`, `set_gpu_preference` |
| `overlay` | 2 | `game_overlay_arm`, `game_overlay_show` |
| `plugin_exchange` | 2 | `plugin_offer`, `get_plugin` |
| `reset` | 2 | `reset_ready`, `reset_app` |
| `shareaudio` | 2 | Shared app audio |
| `thumbbar` | 2 | `set_thumb_buttons`, `taskbar_light` |
| `transition` | 2 | Transition covers |
| `automation`, `awake`, `cleanup`, `clipboard`, `pictures`, `pipeline::audio` | 1 each | `studio_act_done`, `keep_display_awake`, `clean_up`, `copy_picture`, `dropped_picture`, `set_mic_muted` |

Shared state reaches commands through Tauri's managed state: `Settings`,
`host::HostState`, `Arc<social::Social>`, `tunnel::TunnelState`, `services::Services`,
`watch::WatchState`, `shareaudio::ShareAudioState`. Several modules keep their own
process-wide statics instead (for example `plugins::REGISTRY`, `awake::HOLDS`,
`thumbbar::ROW`, `dropped::CHOSEN`).

Long work is kept off the web view's thread in three ways: `async` commands that call
`tauri::async_runtime::spawn_blocking` (`clean_up`, the `blocking` helper in
`social.rs`), `#[tauri::command(async)]` (`copy_picture`, `set_thumb_buttons`), and
plain threads.

### 5.1 Events

Events found by searching for `emit` in the back end and `listen` in the page.

| Event | From | Meaning |
|---|---|---|
| `social` | `social.rs` | The social snapshot changed. The page calls `app.refresh()`. |
| `node` | `host.rs` | The node's state changed. The page refreshes. |
| `toast` | `social.rs` | A line of text for the page's toast. |
| `chat`, `chat-history`, `chat-waiting`, `file-progress` | `social.rs` | Messages, older messages, messages waiting to be delivered, file transfer progress. |
| `rtc`, `ice-servers` | `social.rs` | Call signals and the ICE server list. |
| `llm` | `llm.rs` | Progress and answers of `/claude` and `/gpt`. |
| `sounds-changed` | `sounds.rs` (`CHANGED`) | The board or the mutes changed. Every window hears it. |
| `stickers` | `stickers.rs` | The sticker list changed. |
| `plugin-progress` | `plugin_exchange.rs` | A plugin being fetched. |
| `stream-status`, `stream-event`, `stream-totals`, `service-signin` | `services.rs` | Streaming services. |
| `studio-act` | `automation.rs` | An automation asks the page to act; answered with `studio_act_done`. |
| `direct-view` | `direct.rs` | The direct video surface. |
| `tunnel-guest-dropped` | `tunnel.rs` | A tunnel guest left. |
| `pop-closed`, `pop-clip` | `popout.rs` | A POP window closed; its Clip button was pressed. |
| `thumb-button`, `thumb-bar-reset` | `thumbbar.rs`, to `main` only | Taskbar button pressed; buttons must be sent again. |
| `game-overlay-key` | `overlay.rs`, to `main` only | The overlay key was pressed. |

Events sent between windows by the page itself: `game-overlay-state` (main to overlay),
`game-overlay-act` (overlay to main), `stream-volume` and `pop-hello` (`src/lib/group.ts`).

## 6. Settings storage

### 6.1 The SQLite database (`crates/aw-db`, `settings.rs`)

File: `%APPDATA%\Anchor Watch\anchor-watch.db` (`settings::FILE_NAME`), or
`<AW_DATA_DIR>\anchor-watch.db`. The database is always in the data folder itself, not
in a `profiles\<n>` folder: every profile on the PC shares these preferences.

`aw_db::Db` wraps one `rusqlite::Connection` (SQLite is compiled in, feature `bundled`).
`Settings` holds it behind a `Mutex`. On open: `busy_timeout` 2 seconds
(`BUSY_TIMEOUT`), `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = on`.

The schema version is SQLite's `user_version`; this build's is `SCHEMA_VERSION` = 5.
`prepare` runs in an `IMMEDIATE` transaction, so two processes opening a new file at the
same moment cannot both create the tables:

- `user_version` 5: used as it is.
- `user_version` 0: the tables in `SCHEMA` are created and the version is set.
- anything else: the error `OtherSchema`.

There is no migration path. `Db::open` handles an unusable file like this:

| Case | What happens |
|---|---|
| Not a SQLite file, or corrupt (`NotADatabase`, `DatabaseCorrupt`) | Renamed to `anchor-watch.db.broken`; a new database is started. |
| Another schema version | Renamed to `anchor-watch.db.old`; a new database is started. |
| Any other error (cannot open, cannot create the folder) | `Settings::open` falls back to an in-memory database. Nothing is kept after the run. |

`move_aside` also renames the `-wal` and `-shm` files and deletes an earlier file of the
same suffix first, so there is at most one `.broken` and one `.old`. `Settings::open`
prints which case happened. The user is not told in the interface.

Tables:

| Table | Columns | Notes |
|---|---|---|
| `profile` | `id` (always 1), `display_name`, `created_at`, `updated_at` | The user's name. |
| `setting` | `key` (primary key), `value_json`, `updated_at` | `WITHOUT ROWID`. Values are JSON. |
| `encoder_profile` | `id`, `name` (unique, `NOCASE`), `max_height`, `fps`, `bitrate_kbps`, `created_at`, `updated_at` | Each number has a `CHECK (> 0)`. Holds the Custom quality. |
| `clip` | `id`, `path`, `host_name`, `in_ms`, `duration_ms`, `tracks_json`, `mixed`, `bytes`, `created_at` | The clip library's records. Listed newest first. |
| `audio_track` | `id`, `position`, `name`, `kind` (`desktop`, `app` or `input`), `target`, `send` (default 1), `gain` (default 1.0) | A new database starts with `Desktop` and `Microphone`. |

Times are milliseconds since the Unix epoch.

`Settings` API: `get::<T>(key)`, `set(key, &value)`, `get_sealed::<T>(key)`,
`set_sealed(key, &value)`, `name_or(fallback)`, `set_name`,
`encoder_profile`, `save_encoder_profile`, `audio_tracks`, `add_audio_track`,
`update_audio_track`, `remove_audio_track`, `add_clip`, `adopt_clip`, `clips`, `clip`,
`delete_clip`. Saving is best effort: a failed read returns `None` and a failed write is
printed, and the app goes on from memory. A setting whose stored JSON no longer reads as
the type asked for reads as unset.

`set_sealed` is for a setting that holds a secret (a stream key, a passphrase): the JSON
is sealed for this Windows user (DPAPI, as the identity file is) and stored as hex, so
the database file alone gives nothing away. `get_sealed` reads only what `set_sealed`
wrote; anything else under the key reads as unset.

`name_or` returns the saved name, else the `USERNAME` environment variable, else the
fallback, passed through `clean_name`: control and invisible characters removed
(the list in `is_invisible`), whitespace collapsed to single spaces, 40 characters at
most (`MAX_NAME_CHARS`).

Setting keys found in the code. This list was made by searching for key constants; a
key built another way could be missing.

| Key | Declared in | Holds |
|---|---|---|
| `host.preset` | `settings.rs` | A quality preset id, or the Custom id. |
| `live.internet` | `settings.rs` | "Let friends reach me from other networks". Default off. |
| `net.rendezvous` | `settings.rs` | The rendezvous server's address. Unset by default. |
| `net.dht` | `settings.rs` | Find friends through the DHT. Default on. |
| `net.relay`, `net.relay_cap` | `settings.rs` | Help friends connect (default off) and its Mbit/s cap (default 8). |
| `net.file_limit` | `settings.rs` | Largest file sent in a chat, in bytes. |
| `studio.channels` | `settings.rs` | The Studio's channels. |
| `external.sources` | `settings.rs` | External sources, with their keys and passphrases. Sealed. |
| `sound.ages`, `sound.mutes` | `settings.rs` | Sound button ages; friends' buttons muted. |
| `llm.claude_model`, `llm.gpt_model` | `settings.rs` | The models `/claude` and `/gpt` ask. |
| `camera.controls` | `camera_controls.rs` | Camera control values. |
| `video.shareHevc` | `hevc.rs` | Share in HEVC. |
| `video.capture` | `tracks.rs` | The capture method for shares. |
| `voice.trackPlays`, `voice.autoTracks` | `tracks.rs` | Track play rules; automatic tracks. |
| `plugins.on`, `plugins.settings`, `plugins.parts`, `plugins.checks`, `plugins.lists`, `plugins.texts`, `plugins.dev` | `plugins.rs` | Plugin state: which are on, their settings, part defaults, remembered checks, lists, texts, developer folders. |
| `studio.config`, `studio.preview` | `program.rs` | Studio settings and the preview's view. |
| `studio.key.<target id>` | `program.rs` `service_key` | A custom server's stream key, sealed. Never handed back to the page (`service_keys` returns only whether one is saved). |
| `studio.audioSources` | `studio_audio.rs` | Studio audio sources. |
| `studio.totals`, `services.kickRoom` | `services.rs` | Stream totals; a chat room id. |

`Db::reset_preferences` deletes every row of `setting`, `encoder_profile` and
`audio_track` in one transaction. `profile` and `clip` stay.

### 6.2 The page's `localStorage`

The page keeps its own preferences in the web view's storage, which lives in
`%LOCALAPPDATA%\Anchor Watch\EBWebView`. Every window of the app shares it, and the
`storage` event is used to keep windows in step (theme, pattern).

| Key | Module | Holds |
|---|---|---|
| `aw.columns` | `App.svelte` | Column widths: `left`, `right`, `studio`, `compact`. |
| `aw.hotkeys` | `lib/hotkeys.svelte.ts` | Key binds the user changed. |
| `aw.theme`, `aw.theme.name` | `lib/theme.ts` | The theme's changed variables; the saved theme it came from. |
| `aw.themes` | `lib/theme.ts` | Saved themes in the browser preview only. |
| `aw.pattern` | `lib/pattern.svelte.ts` | Pattern settings. |
| `aw.pattern.files` | `lib/patternFiles.svelte.ts` | The user's pattern files: text and what each holds. |
| `aw.voice`, `aw.studio.linkMute` | `lib/rtc.ts` | Voice settings; whether the Studio's microphone follows the call's mute. |
| `aw.shareQuality`, `aw.share.madeTracks` | `lib/share.ts` | The share quality chosen last; tracks made for shares. |
| `aw.streamVolumes` | `lib/streamVolumes.ts` | Volume and mute per streamer. |
| `aw.soundBoardVolume`, `aw.friendSoundLevels` | `lib/sounds.ts` | Sound board volume; levels per friend. |
| `aw.soundIntro`, `aw.sounds.names`, `aw.soundOrder` | `lib/soundIntro.svelte.ts`, `soundNames.svelte.ts`, `soundOrder.svelte.ts` | The intro button; whether names show; button order. |
| `aw.stickerOrder` | `lib/stickers.svelte.ts` | Sticker order. |
| `aw.plugins` | `lib/plugins.svelte.ts` | The page's plugin preferences. |
| `aw.grants`, `aw.widgets`, `aw.widgetsSmall`, `aw.restricted` | `lib/plugin-share.svelte.ts` | Share grants and widget state. |
| `aw.gameShare`, `aw.games.store` | `lib/gameShare.svelte.ts`, `lib/gameApps.svelte.ts` | Game share choices; game apps' state. |
| `aw.studio.scenes` | `lib/studioState.svelte.ts` | The Studio's scenes (also kept in `scenes.json`, section 7). |
| `aw.studio.widgets`, `aw.studioWidgets` | `lib/studioWidgets.svelte.ts`, `lib/widget/studio-settings.svelte.ts` | Studio widget panels; widget settings as Studio layers. |
| `aw.studio.deck`, `aw.studio.previewFolded` | `components/studio/StudioView.svelte` | Studio layout state. |
| `aw.webWidgets` | `lib/webWidgets.svelte.ts` | Web widgets. |
| `aw-alert-volumes`, `aw-intros-off` | `lib/alerts.ts` | Alert sound volumes; friends whose intros are off. |

Every reader wraps `JSON.parse` in `try` and falls back to defaults, and most filter
what they read to known shapes (`cleaned` in `theme.ts` and `pattern.svelte.ts`, `load`
in `hotkeys.svelte.ts`). The purposes above are from the modules' names and comments;
the feature chapters describe the contents.

### 6.3 Windows Credential Manager (`secrets.rs`)

Generic credentials (`CRED_TYPE_GENERIC`, `CRED_PERSIST_LOCAL_MACHINE`), user name
`Anchor Watch`, at most 2,560 bytes each (`MOST`, Windows' limit). `read` returns the
blob as UTF-8 text or `None`; `write` refuses longer values; `delete` ignores a missing
entry.

| Target name | Written by | Holds |
|---|---|---|
| `AnchorWatch/llm/claude`, `AnchorWatch/llm/gpt` | `llm.rs` | The API keys for `/claude` and `/gpt`. |
| `AnchorWatch/service/<service id>` | `services.rs` (`REAL`) | A streaming service sign-in. The refresh token is kept, not the access token, because of the size limit. |
| `AnchorWatch/service-test/<service id>` | `services.rs` (`TEST`) | The same, when `AW_DATA_DIR` is set. |

## 7. Data folders and files

`folders.rs` defines the two folders. `data()` is `%APPDATA%\Anchor Watch`, `local()` is
`%LOCALAPPDATA%\Anchor Watch`. Tauri's own folders, named after the identifier
`com.anchorwatch.app`, are not used.

`%APPDATA%\Anchor Watch` (the user's own; in a debug-mode second copy the profile files
are under `profiles\<n>\` instead):

| Entry | Written by | What |
|---|---|---|
| `anchor-watch.db` (+ `-wal`, `-shm`) | `settings.rs` | The settings database. `.broken` and `.old` copies may sit beside it. |
| `identity.bin` | `aw_social::identity`, loaded in `main.rs` | This profile's keys. Per profile. |
| `social.bin`, `groups.bin` | `aw-social` | Friends and invites; the groups. A damaged `social.bin` is kept as `social.bin.broken`. Per profile. |
| `outbox.bin` | `social.rs` | Messages waiting for a friend. Per profile. |
| `reads.bin` | `social.rs` | How far each chat was read, so what was read before a restart is not counted as new. Per profile. |
| `chats.key` | `aw-social/src/chat.rs` | This PC's chat key, which every message line on disk is sealed with. Per profile. |
| `chats\<room>\` | `aw-social/src/chat.rs` | Saved chats: message blocks `<number>.lines`, `saved.bin` (until when the room is kept) and `files\`. Per profile. |
| `cache\chats\<room>\`, `cache\blobs\` | `aw-social/src/chat.rs` | The chat cache (`.lines` blocks for every room) and received files. Cleared when the app closes. Per profile. |
| `profile\`, `header\`, `avatars\`, `headers\`, `group-icons\` | `pictures.rs` | The user's own picture and header; contacts' pictures and headers; group pictures. Per profile. |
| `scenes.json`, `scenes.<time>.json`, `scenes.unreadable.<time>.json` | `scenes_kept.rs` | The Studio's scenes as the page has them, copies put aside before an hour-old file is written over (the newest 10 stay), and text the page could not read as scenes (the newest 10 stay). |
| `sounds\`, `sounds\friends\`, `sounds\sources\` | `sounds.rs` | Sound bites, friends' bites, the longer sounds buttons were cut from. |
| `stickers\` | `stickers.rs` | Stickers. |
| `themes\<name>.json` | `themes.rs` | Saved themes. |
| `studio-masks\` | `scene.rs` | Mask pictures. |
| `plugins\*.awp` | `plugins.rs` | Installed plugins. |
| `game-files\<plugin>\<game>\` | `plugins.rs` `game_files_dir` | What games keep. |
| `profiles\<n>\` | `social::profile_dir` | Profiles of extra copies, `n` from 1 to 7, debug mode only. |
| `crash.log`, `running.txt` | `crash.rs` | Section 9.1. |
| `debug.on`, `debug.log`, `debug.previous.log` | `debuglog.rs` | Section 9.2. |
| `reset.pending` | `reset.rs` | Section 10.1. Exists only between a reset request and the next start. |

`identity.bin`, `social.bin`, `groups.bin`, `outbox.bin`, `reads.bin`, `chats.key` and
`saved.bin` are sealed for this Windows account (DPAPI, `aw_social::crypto::protect`).
The `.lines` files are sealed with the chat key.

`%LOCALAPPDATA%\Anchor Watch` (this PC's, can be made again):

| Entry | Written by | What |
|---|---|---|
| `EBWebView\` | WebView2 | The web view's storage, including the page's `localStorage`. |
| `cache\` | `watch.rs` `rewind_dir` | The viewer rewind cache (`index.db`, `segments\`, `lock`). If it cannot be used, a temporary folder `%TEMP%\anchor-watch-cache-<pid>` is used. |
| `cache\stream-images\` | `services.rs` | Emote pictures fetched for stream chats. |
| `studio-replay\`, `studio-recording\` | `program.rs` | The Studio's caches for the two record modes. A recording never saved is set aside as `studio-recording <stamp>`. |
| `plugins\<fingerprint>\compiled\*.cwasm` and unpacked programs | `plugins.rs` | Plugin programs. |

Outside both folders:

- `Videos\Anchor Clips\<group name>\` (or `Documents\Anchor Clips` if there is no Videos
  folder): clips and recordings (`clips::clips_folder`). No reset or clean-up touches it.
- `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`: the graphics preference.
- Credential Manager entries (section 6.3).

## 8. The single-copy rule

The code is in `social.rs` (`second_copy_refused`, `profile_dir`, `claim`, `held`,
`copies_open`, `ask_forward`, `come_forward_when_asked`). It uses named kernel objects
in the `Local\` namespace, so the rule is per Windows session.

| Object | Name |
|---|---|
| Profile mutex | `Local\AnchorWatch-profile-<n>`, `n` from 0 to 7 |
| Come-forward event | `Local\AnchorWatch-come-forward` (auto-reset) |

Flow at start (`second_copy_refused`, step 2 of section 3):

1. If `AW_DATA_DIR` is set (debug builds) or debug mode is on, the copy is allowed.
2. If profile 0 is held (`OpenMutexW` succeeds), `ask_forward` runs at once: it opens the
   event, calls `AllowSetForegroundWindow(ASFW_ANY)` so the other copy may take the
   front, and sets the event.
3. The new copy then polls every 100 ms for up to `CLOSING_WAIT` = 3 seconds. If the
   mutex is released in that time it starts normally: this covers an app that restarts
   itself, where the new copy starts while the old one is closing.
4. If the mutex is still held after 3 seconds, `main` returns.

Later, in `setup`, `profile_dir` does the claiming:

1. With `AW_DATA_DIR`: that folder is the profile, and no mutex is claimed.
2. `claim("profile-0")` (`CreateMutexW`; true unless `ERROR_ALREADY_EXISTS`). On success
   the copy is the first one: `come_forward_when_asked` starts a thread named
   `come forward` that waits on the event and, each time it is set, shows, unminimizes
   and focuses the `main` window. The profile folder is the data folder.
3. If profile 0 is taken and debug mode is off, the result is the error
   "Anchor Watch is already open." This happens when two copies start in the same moment.
   The error fails `setup`, so the start ends through `crash::fatal`.
4. With debug mode on, profiles 1 to 7 are tried in order. The folder is
   `profiles\<n>`. If all are taken: "too many copies of Anchor Watch are open".

The mutex is never released explicitly; it goes with the process. A debug-mode second
copy has its own keys, friends, groups and chats, so to friends it is another person. It
shares the settings database, themes, stickers, sounds, plugins, logs and the web view's
storage with the first copy.

`copies_open()` counts held profiles 0 to 7. `reset.rs` uses it to refuse a reset while
another copy is open.

## 9. Crash and debug logging

### 9.1 `crash.rs`

All files are in `crash::folder()`: `AW_DATA_DIR` or the data folder.

- `crash.log`. `log(text)` appends an entry headed
  `--- <Unix seconds> (Unix time) · Anchor Watch <version> · <Windows name> build <n>`.
  The file is only ever appended to; Clean up is what deletes it.
- Panics. The hook installed by `install()` builds
  `Panic on thread '<name>' at <file>:<line>: <message>`. On the thread named `main` it
  calls `fatal` (log and message box); on any other thread it only logs, because that
  part stops and the app goes on.
- Faults outside Rust. `SetUnhandledExceptionFilter(fault)` logs
  `Fault 0x<code> at <module>+0x<offset> on thread '<name>'` once, then on x86_64 a
  second entry with up to 48 return addresses walked with `RtlLookupFunctionEntry` and
  `RtlVirtualUnwind`, innermost first. The filter returns 0, so Windows ends the app as
  it would have.
- `fatal(text)` logs and shows one message box ("Anchor Watch could not start." with the
  text and the log's path). `SHOWN` keeps it to one box per run.
- The run watch. `watch(app)` first reads `running.txt`: if it exists, the run before did
  not close itself, and its last note is copied into `crash.log`. Then a thread named
  `run watch` loops every `ASK_EVERY` = 5 seconds: it posts a closure to the main thread
  that stores the time, and compares. If the main thread has not answered for `FROZEN` =
  15 seconds it logs that the app looks frozen; when answers come again within 10 seconds
  it logs that too. Each loop it rewrites `running.txt` with the version, start time,
  last-alive time and the back end's memory in MB (`PagefileUsage`), and ", its window
  frozen" when so.
- `closed()` removes `running.txt` on a clean exit.
- `check_webview2()` looks for the value `pv` under
  `Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}` in
  `HKLM\SOFTWARE\WOW6432Node`, `HKLM\SOFTWARE` and `HKCU\Software`. An empty value or
  `0.0.0.0` counts as not installed.

### 9.2 Debug mode (`debuglog.rs`)

Debug mode is a file, `debug.on` (`MARK`), in the same folder. It is a file and not a
setting so that it can be read before anything else starts and the log holds the start
of the run.

At start (`start()`), if the mark exists:

1. `debug.log` is renamed to `debug.previous.log`.
2. A new `debug.log` gets a header line with the version, the Windows version and the
   start time in UTC.
3. An anonymous pipe is made and `SetStdHandle` points both stdout and stderr at its
   writing end, which is leaked on purpose (never closed). Rust asks Windows for these
   handles at each print, so every later line on any thread goes into the pipe.
4. A thread named `debug log` reads lines and writes each as `HH:MM:SS.mmm <line>` (UTC).
   It stops writing after `MAX_BYTES` = 64 MB for the run, with one closing line, and
   while `WRITING` is false. It keeps reading the pipe either way.

Commands: `debug_mode` (is the mark there), `set_debug_mode(on)`, `debug_log_kept` (is
there a `debug.log`), `show_debug_log` (opens File Explorer with the file selected,
using a raw `/select,"<path>"` argument because the path has a space in it).

Turning the mode on writes the mark and restarts the app after 300 ms, long enough for
the command's answer to reach the page. Turning it off sets `WRITING` to false and
deletes the mark; the log stays.

Debug mode also lifts the single-copy rule (section 8).

## 10. Reset and clean-up

### 10.1 Reset (`reset.rs`, `components/settings/ResetOptions.svelte`)

Nothing is deleted while the app runs, because the database, the keys and the web view's
storage are open and Windows does not delete open files. The reset is a note and a
restart.

In the page (Settings, Privacy): each of the two buttons asks for the user's name to be
typed (compared without case). Then:

1. `reset_ready` is called. It fails if `copies_open()` is more than this copy
   ("Another copy of Anchor Watch is open...").
2. For `all` only: the page leaves every group and removes every friend, so others see a
   departure. It waits at most `GOODBYE_MS` = 4000 ms for this.
3. `reset_app(mode)` validates the mode (`preferences` or `all`), checks `blocked()`
   again, writes `reset.pending` (JSON `{"mode": "..."}`) in the data folder, and for
   `all` calls `llm::forget_keys()` and `services::forget_all()` at once (Credential
   Manager is not a folder). It restarts the app after 300 ms.
4. The page calls `localStorage.clear()` in case the web view's storage outlives the
   restart.

At the next start (`run_pending`, step 6 of section 3):

1. The note is read and deleted first. If it cannot be deleted nothing else happens, so a
   later run can never delete again.
2. The run waits 700 ms for the old process to finish closing, then allows 8 seconds in
   total; each delete is retried every 200 ms while something still has the file open.
3. The mode is carried out.

| | Reset App (`preferences`) | Delete All Data (`all`) |
|---|---|---|
| Database | `reset_preferences`: `setting`, `encoder_profile`, `audio_track` emptied. Name and clip list stay. | Deleted with the folder. |
| `themes\` | Deleted. | Deleted. |
| `%LOCALAPPDATA%\Anchor Watch\EBWebView` | Deleted (the page's preferences). | Deleted. |
| Everything else in `%APPDATA%\Anchor Watch` (identity, friends, groups, chats, sounds, stickers, plugins, logs, other profiles) | Kept. | Deleted (`empty(dir, &[])`). |
| Everything else in `%LOCALAPPDATA%\Anchor Watch` | Kept. | Deleted. |
| LLM keys and streaming sign-ins | Kept. | Forgotten. |
| Custom servers' stream keys (`studio.key.*` settings) | Deleted with the settings. | Deleted. |
| `Videos\Anchor Clips` | Never touched. | Never touched. |
| The graphics preference in the registry | Not touched. | Not touched. |

With `AW_DATA_DIR`, only that folder is treated and `%LOCALAPPDATA%` is left alone.

### 10.2 Clean-up (`cleanup.rs`)

Settings, Privacy, the brush. `clean_up` runs on a blocking thread and returns
`Cleaned { bytes, left }`: the bytes deleted and, in words, what was left because it is
in use. It deletes only what the app can do without:

| What | Rule |
|---|---|
| `crash.log` | Always. |
| `debug.previous.log`, and `debug.log` unless it is being written now | `debuglog::delete_logs`. |
| The viewer rewind cache | `WatchState::clear_rewind`; left if a channel is being watched. |
| `studio-replay` | `empty_cache`; left if the Studio is recording. Skipped with `AW_DATA_DIR`. `studio-recording` is the user's and is never touched. |
| `cache\stream-images\*` | Files older than `PICTURES_IN_USE` = 10 minutes. |
| Plugin leftovers | `plugins::stale_files(BEING_WRITTEN)`: unpacked and compiled programs of plugins that are gone or replaced, and half-installed plugins older than 10 minutes. |
| `%TEMP%\anchor-watch-cache-*` | Rewind caches of runs that ended badly, unless their lock is held. |

`empty_cache(dir)` opens the cache's `lock` file and tries to lock it. If another holder
has it the function returns `None` and deletes nothing. Otherwise it deletes `index.db`,
`index.db-wal`, `index.db-shm` and `segments`, then the lock file. Anything else in the
folder stays.

Not cleaned: files sent in chats (deleted every time the app closes) and the web view's
own cache.

## 11. Themes on disk (`themes.rs`)

Saved themes are files `themes\<name>.json`. The back end checks only that a theme is a
JSON object of a sensible size under a name that can be a file name; the page validates
each value when it loads one (section 14.1).

| Constant | Value |
|---|---|
| `MAX_BYTES` | 64 KiB per theme |
| `MAX_NAME_BYTES` | 40 bytes |
| `MAX_THEMES` | 200 |

`clean_name` keeps letters, digits, `-`, `_` and single spaces, and returns an empty
name for a Windows device name (`NUL`, `COM1`, ...), which would otherwise be saved to a
device and reported as saved. `themes` lists only files whose name is already clean, so
a file put there under another name is never offered. `export_theme` shows Windows' Save
dialog (`save_dialog`, an `IFileSaveDialog` on its own single-threaded COM apartment
thread, with overwrite prompt) and writes the JSON where the user chose.
`system_fonts` lists installed font families with `EnumFontFamiliesExW`, without the
`@` vertical variants, sorted and without duplicates.

## 12. The page's architecture

### 12.1 Start (`src/main.ts`)

1. `startTheme()` applies the saved theme to the root element before anything is drawn
   and listens for `storage` events so another window's change is followed.
2. If `?view=` is `pop` or `overlay`, the class `pop-view` is added to `<html>`, which
   makes the page's background transparent (`app.css`).
3. `App` is mounted on `#app`.

### 12.2 `App.svelte`: views, layout and transitions

`App.svelte` reads the URL parameters once. `view === 'pop'` renders `screens/Pop.svelte`
with `sub`; `view === 'overlay'` renders `screens/OverlayWindow.svelte`; anything else is
the main window. All three render the app's right-click `Menu` when one is open.

The main window, top to bottom in the markup:

- `ResizeEdges`, then `PatternBackdrop` if the pattern is on.
- `.window`: `TitleBar` (with `StudioTimers` in its middle) and `<main>`, a row of:
  `GroupRail`; `.left` (`ChannelPanel`, or `StudioWidgets panel="left"` in the Studio);
  `.device-asks` (`DevicePrompt`); `.call` (`CallWidget`, while in a call, or in the
  Studio while the mute is linked);
  the left drag edge; `.center`; the right drag edge; `.right` (`MemberList` or, in the
  Studio, `LiveChat`; under it `StudioLauncher` while the `studio` plugin is on).
- `.center` holds, in order: the kept voice stage (`VoiceStage` for the room one is in,
  alive for as long as the call is, hidden with the class `away` when another room is
  shown); `StudioView` while the Studio is open; `.cover`, which is what the Studio
  replaces (`ChatView`, a `VoiceStage` for a voice room one is not in, or the empty
  state); `WidgetLayer`; `GameAppView`.
- Outside `.window`: incoming call banners, the popups chosen by `app.popup`, the share
  pickers, `CameraPreview`, `SoundDock`, the host overlay (browser preview only) and the
  toast.

Columns and resizing (constants in `App.svelte`):

| Constant | Value | Meaning |
|---|---|---|
| `RAIL` | 70 | The group icons' column. |
| `GAP` | 8 | Space at the window's sides and between columns. |
| `NARROWEST` | 240 | Least width of the channel panel and the members' column. |
| `STUDIO_NARROWEST` | 310 | Least width of the left panel in the Studio. |
| `COMPACT` | 56 | The members' column showing only pictures. |
| `SNAP` | 148 | Dragged narrower than this, the members' column snaps to `COMPACT`. |
| `CHAT` | 320 | Least width of the chat. |
| `STUDIO_MIDDLE` | 480 | Least width of the Studio's middle. |
| `AUTO_COMPACT` | 1100 | Window narrower than this: members show only pictures. |
| `WINDOW_MIN` | 720 x 560 | Minimum window size. |
| `STUDIO_MIN` | 1100 x 560 | Minimum window size while the Studio is open. |
| default widths | left 410, right 330, studio 494 | From `loadWidths()`. |
| drag maximum | 560 (644 for the Studio's left panel) | In `dragEdge`. |

`shown` derives the drawn widths from the asked widths and the window's width, so the
channel panel gives way before the chat does. An effect sets the window's minimum size
through the Tauri window API when the Studio opens or closes, and widens the window if it
is narrower. `dragEdge` captures the pointer on the edge element for the whole drag
(otherwise a game's frame under the pointer would take the moves) and saves the widths to
`aw.columns` when the drag ends. While a column or the window is being resized the class
`resizing` turns easing off.

Transitions: `RISE` is 260 ms with `cubicOut`. The call panel slides with it. `fold` uses
the same timing to change `.cover`'s height from 100% to 0, so the chat closes upward off
the Studio's preview in one motion and comes back down when the Studio closes.

On mount, the main window only: `hostOverlay.start()`, `app.refresh()`, leaving a stale
call (the page restarted while the app ran on), `uiReady()`, `app.syncMute()`,
`startRtc`, the voice callbacks, `onSocial`, the taskbar buttons, the mention alert on
`onChat`, listeners for `node` and `toast`, and a 5 second timer that calls
`app.refresh()`.

### 12.3 State (`src/lib/app.svelte.ts` and the stores)

State is kept in classes with Svelte 5 runes (`$state`, `$derived`), each exported as one
instance. There is no store library. A module whose name ends in `.svelte.ts` holds
reactive state.

`app` (class `AppState`) is the main window's shared state:

- `social`: the snapshot from `social_state`, replaced whole by `refresh()`.
- `group`, `room`, `chats`: what is open. `openGroup`, `openChats`, `closeChats`,
  `openDm` change them.
- `popup`: a tagged union `Popup` (`profile`, `settings`, `soundboard`, `groupOptions`,
  `groupIcon`, `groupLog`, `tunnel`, `addGroup`, `invite`, `member`, `clips`,
  `studioClip`). One popup at a time.
- Call state: `speaking`, `music`, `sharedAudio`, `sharing`, `callsEnded`,
  `settledCalls`, and the methods `joinVoice`, `leaveVoice`, `toggleMute`,
  `toggleDeafen`, `syncMute`, `inVoice`, `mayConnect`, `syncVoice`.
- `studio`, `linkMute`.
- `toast` and `say(text)`. A toast stays `max(5000, 75 * length)` ms.

Other stores used by the shell: `pattern`, `files` (pattern files), `hotkeys`,
`contextMenu`, `plugins`, `shares`, `gameApps`, `gameShare`, `hostOverlay`, `studio`.

### 12.4 Talking to the back end, and the browser preview

Components do not call `invoke` in most cases. They call functions in `src/lib/*.ts`
that wrap one command each and give it a type (`lib/backend.ts`, `lib/social.ts`,
`lib/group.ts`, `lib/studio.ts`, `lib/sounds.ts`, `lib/theme.ts` and others). A few
components call `invoke` directly for commands with no wrapper (`SettingsWindow.svelte`
for debug mode, clean-up and `open_link`; `ResetOptions.svelte`).

Every wrapper checks `isTauri()`. In a plain browser (`npm run dev`) there is no back
end, and the wrapper returns sample data or changes module-level mock variables instead.
This is the browser preview, used for layout work. Examples from `lib/backend.ts`: one
2560 x 1440 monitor, `mockTracks`, `mockPreset`, `mockGpu` (two cards), `mockInternet`,
`mockRelay`, `mockOutputs`, `mockClips`. Other preview behavior:

- Saved themes are kept in `localStorage` under `aw.themes`; export is a download.
- `systemFonts()` returns a fixed list of seven fonts.
- The pattern box is written into the frame with `srcdoc` (section 14.4).
- The game share's host overlay is drawn inside the page, and its key is handled by the
  page's `keydown` handler.
- A POP view shows the thumbnail because no pictures arrive.
- Reset says what it would do and does nothing.

Back end to page: `listen('<event>', handler)` from `@tauri-apps/api/event`
(section 5.1). `rtc.ts` and others also use Tauri channels for streams of data; 13
places in the page create or type a `Channel`.

### 12.5 Shared components

| Component | Role |
|---|---|
| `TitleBar.svelte` | The window's top bar. Dragging moves the window, a double click maximizes. Three bubbles: Minimize, Maximize, Close, each with an `aria-label`. A `middle` snippet shows in the bar. |
| `ResizeEdges.svelte` | Eight invisible strips (`North` ... `SouthWest`) that call `startResizeDragging`. Hidden while the window is maximized or full screen (checked on resize, debounced 120 ms). |
| `Menu.svelte` | The right-click menu at a point. Takes the keyboard while open: arrows, Home and End move, Enter or Space chooses, Tab or Escape closes, and focus returns to what had it. Rows (`MenuItem`) can be headings, checked, dangerous, a typed or dragged number (`number`), a value read four times a second (`shows`), or a level that can be taken over by hand (`level`). |
| `Popover.svelte` | A card over the app, closed with Escape or a click outside. Default width 380; `at` is `center` or `panel`. |
| `Switch.svelte` | An on/off switch with a required `label`. |
| `Segmented.svelte` | A row of options with a required `label`; arrow keys move between options as in a radio group. Options can show an icon in place of the label, which then names the button. |
| `Level.svelte` | A volume slider, 0 to `max` % (default 200, step 5), with an indent at `mark` (default 100). The browser's range input does the work unseen; the track and knob (14 px) are drawn. `oninput` follows the drag, `onchange` fires on release. |
| `Secret.svelte` | A value hidden until clicked (the UID, a group's key). |
| `Icon.svelte` | Section 16. |

`lib/menu.svelte.ts` holds `contextMenu`. The browser's own menu never shows:
`App.svelte` routes every `contextmenu` event to `contextMenu.fallback`. A row's handler
runs before its panel's and calls `preventDefault`; `open` then leaves the event alone.
A text box always gets the text menu, selected text gets Copy, and anything else gets
nothing.

### 12.6 Settings (`components/settings/SettingsWindow.svelte`)

One window for every preference, opened as `app.popup = { kind: 'settings', tab? }`.
Tabs (`ALL_TABS`): Profile; Voice and Video (Voice, Video); Sound Board; Stickers;
Studio (Connections, Canvas, Audio, Output), present only while the `studio` plugin is
on; LLM; System (Theme, Audio, Hot keys, Network, Plugins); Privacy; About. A tab with
parts opens its first part. A page has no title of its own; its tab names it.

Pages in `components/settings/`: `VoicePage`, `VideoPage`, `StickerPage`, `StudioPage`,
`ThemePage`, `AudioPage`, `HotkeysPage`, `PluginsPage` (with `PluginRows`,
`PluginWindow`), `ResetOptions`, `InternetSetting`, `WebWidgetsSettings`, plus the
helpers `EncodeFields` and `TrackPicker`. The Privacy tab holds reset, debug mode (the
bug glyph, with a folder glyph beside it while a log exists) and clean-up (the brush).
LLM keys are saved with `set_llm_key` and the page says they went to Windows Credential
Manager. Links on the About tab go through `open_link`.

### 12.7 The other screens

- `screens/Pop.svelte`: a POP window. It takes the channel's frames over from the main
  window (`retarget_channel`), plays picture and sound, and gives the channel back when
  closed. Buttons show while the pointer is on the window. While it fills the screen it
  holds the display awake.
- `screens/OverlayWindow.svelte`: the game share overlay. It keeps no state: it listens
  for `game-overlay-state`, renders `GameOverlay`, and emits `game-overlay-act` (first
  `{ t: 'ready' }`).

## 13. Key binds (`src/lib/hotkeys.svelte.ts`)

Binds work while the main window has the keyboard, not from other apps. The one
exception is the game share overlay key, which `overlay.rs` registers with Windows while
this PC hosts a game share.

| Id | Mode | Does | Default |
|---|---|---|---|
| `settings` | Anywhere | Open or close Settings | `Ctrl+,` |
| `group` | Anywhere | Open the group in that place on the left (modifier held with 1 to 9) | `Ctrl` |
| `channelUp` | Anywhere | The text channel above | `Alt+Up` |
| `channelDown` | Anywhere | The text channel below | `Alt+Down` |
| `mute` | Voice chat | Mute or unmute | `Ctrl+Shift+M` |
| `deafen` | Voice chat | Deafen or undeafen | `Ctrl+Shift+D` |
| `share` | Voice chat | Share your screen | `Ctrl+Shift+S` |
| `leave` | Voice chat | Leave the call | `Ctrl+Shift+H` |
| `soundboard` | Voice chat | Open the sound board | `Ctrl+Shift+B` |
| `gameOverlay` | Game share | Open or close the overlay | `Ctrl+Shift+G` |

Rules in `hotkey(e, does)`:

- A held key counts once (`e.repeat` is ignored).
- Keys are named by position (`e.code`), so a bind is the same on any layout. Digits are
  matched by `Digit1` to `Digit9`.
- A combination with no Ctrl, Alt or Win is ignored while a text box has the keyboard.
- `settings` toggles Settings but never opens it in place of another open window.
- While a popup or picker is open, every other bind is left alone.
- Group and channel binds do nothing in the Studio. The voice binds need a call.
- A handled key gets `preventDefault`.

`hotkeys.set(id, keys)` stores only what differs from the default in `aw.hotkeys`; `''`
means no keys. Giving a bind keys another bind of the same kind has takes them from the
other.

## 14. Themes and the pattern

### 14.1 Theme variables (`src/lib/theme.ts`)

A theme is a map from CSS variable name to value, holding only what differs from
`app.css`. `applyTheme` sets those on the root element, removes the rest, and sets
`color-scheme` to `light` or `dark` from the base color's brightness (so scroll bars and
pickers follow). `saveTheme` writes `aw.theme`.

`THEME` lists what the editor can change. Each value is validated by `clean` for its
kind:

| Group | Variables | Kind and limits |
|---|---|---|
| Colors | `--c-base`, `--c-surface`, `--c-overlay`, `--c-text`, `--c-subtle`, `--c-muted`, `--c-iris`, `--c-foam`, `--c-gold`, `--c-rose`, `--c-love`, `--c-hl-low`, `--c-hl-med`, `--c-hl-high` | `#rrggbb` only |
| Fonts | `--font`, `--font-mono` | Font list, 1 to 200 characters from a safe set |
| | `--fs-sm` 10 to 24, `--fs-lg` 12 to 36, `--fs-group` 12 to 30, `--fs-xs` 8 to 20 | px |
| | `--fw-bold` 400 to 900, step 100 | number |
| Borders | `--border` | A reference `var(--c-...)` to any color variable; default `--c-hl-med` |
| | `--border-w` 0 to 6, `--border-w-2` 0 to 8, `--rule-w` 0 to 12 | px |
| Radius | `--r-lg` 0 to 48, `--r-md` 0 to 36, `--r-sm` 0 to 24, `--r-xs` 0 to 12 | px |
| Spacing | `--step` 2 to 24, `--gap` 0 to 24, `--btn-gap` 0 to 24, `--gap-sm` 0 to 16, `--ctl-h` 24 to 56 | px |
| Shadow and shade | `--shadow-blur` 0 to 120 px, `--scrim-color` color, `--scrim-strength` 0 to 1, `--dim` 0.1 to 1 | |
| Status | `--st-online`, `--st-away`, `--st-offline`, `--st-voice`, `--st-live` | A reference to one of iris, foam, gold, rose, love, muted |

A theme file is `{ "anchorWatchTheme": 1, "vars": { ... } }` (`exportTheme`,
`importTheme`). Import rejects text that is not JSON, a file without the marker, and a
file whose values are all unknown or invalid; unknown names and bad values are dropped.

Built-in themes (`BUILTIN`): Rosé Pine (the default, an empty map: `app.css` as it is),
Rosé Pine Moon, Rosé Pine Dawn, Nord, Gruvbox and Midnight. The others change the 14
colors only. A built-in is listed under the id `builtin:<name>`; it cannot be deleted
and a saved theme cannot take its name. `aw.theme.name` remembers which saved theme the
current one came from.

### 14.2 The pattern behind the app

Off by default. When `pattern.settings.on` is true, `App.svelte` mounts
`components/PatternBackdrop.svelte`, which:

1. Draws the pattern on one canvas behind everything, sized to the window in device
   pixels.
2. Marks the app's panels with `data-panel` (the selector list `PANELS`, by their place
   in the main page) and, in the layers over the page (`LAYERS`), every box filled with
   the base color with `data-float`. Marked boxes are made see-through, blurred and
   dimmed by styles keyed on the root classes `patterned` and `live-blur` and the
   variable `--blur`.
3. Works out one set of interface colors from the gradient behind the panels
   (section 14.3).

Rules stated in the component: a new panel must be added to `PANELS`, and one moved into
another wrapper must be followed there, or it stays solid; no two see-through panels may
lie on top of each other, or that place is blurred and dimmed twice.

Settings (`PatternSettings` in `lib/pattern.svelte.ts`, key `aw.pattern`):

| Field | Default | Range |
|---|---|---|
| `on` | `false` | |
| `pattern` | the first pattern (`hatching`) | A built-in id or `own:<file>:<index>` |
| `colors` | `gradient` | `gradient` or `theme` |
| `gradient` | the first gradient (`indigo-hour`) | A built-in id or `own:<file>:g<index>` |
| `blur` | 12 | 0 to 40 px |
| `dim` | 0.3 | 0 to 0.9 |
| `scale` | 1 | 0.5 to 3 |
| `moving` | `false` | |
| `speed` | 1 | 0.1 to 4 |
| `accents` | `square` | `square`, `tetradic` or `theme` |
| `solidWidgets` | `false` | |

`lib/patterns.ts` holds 19 patterns drawn in code on a 2D canvas (`hatching`,
`flow-lines`, `film-grain`, `digits`, `ring-halftone`, `engraving`, `triangle-dots`,
`led-matrix`, `hex-dots`, `fluted-glass`, `wave-lines`, `contour-bands`, `ascii`,
`braille`, `mezzotint`, `diamond-dots`, `bayer-dither`, `pixel-dither`, `halftone`) and
20 gradients of five colors each. Each pattern has a `draw(ctx, o)` function and a
`moves` flag. The drawing helpers are in `lib/patternKit.js` (`ground`, `inkFill`,
`hatch`, `lines`, `marks`, `glyphs`, `cells`, `grain`, `bayer`, `rnd`, `soft` and color
helpers), shared with user pattern files.

Drawing schedule: a still pattern is drawn once, and again only when the window is
resized or a setting or the theme changes. A moving one runs a `requestAnimationFrame`
loop that draws at most every 33 ms and advances its own clock by at most 100 ms a frame
times `speed`, so a hidden window does not jump ahead. A `MutationObserver` on `#app`
re-marks panels as soon as the page changes, so a new panel is never solid for a frame.
With `colors: 'theme'` the pattern runs down the theme's own steps (base, surface,
overlay, hl-med, hl-high) and the accents stay the theme's.

`pattern.drawn` records the last draw's time and size, `pattern.report` the colors last
worked out, and `pattern.fault` what went wrong in a user's pattern.

### 14.3 Colors from the gradient (`src/lib/patternColors.ts`)

`adapt(host, panels, settings)` produces one set of colors for the whole page from the
gradient behind the panels and sets them on `#app`: the solid colors, and the steps
(`surface`, `overlay`, `hl-low`, `hl-med`, `hl-high`) again as veils under `--v-...`
names for the see-through pieces. A veil is a little lighter or darker than whatever
shows through, never a solid block. `clear(el)` takes it back.

- Text colors are moved until their contrast against the ground reaches a target, capped
  by `CAP`: text 10, subtle 5, muted 3.2, accent 4.5 (WCAG 2 contrast ratios). `LEAN` =
  1.6 is how much better the other side must be before words switch between light and
  dark.
- The four accents gold, rose, foam and iris (`FOUR`) take hues set around the color
  wheel from the gradient's own hue: `square` at 0, 90, 180, 270 degrees, `tetradic` at
  0, 60, 180, 240. Each keeps the lightness and strength the theme gives it. Love (live,
  delete, errors) is always the theme's own.
- The fit is not done every frame: only when a setting or the layout has changed, and
  then 160 ms after the layout comes to rest, and only if a panel's position or width
  actually changed.

### 14.4 User pattern files and their closed box

A user adds a `.js` file in Settings, System, Theme. A file calls `pattern({...})` and
`gradient({...})`. A pattern has a `draw` function for a 2D canvas, or a `shader` string
or `layers` array of fragment shaders (at most 4 layers; each later layer can read the
one before it with `behind(p)`).

Storage (`lib/patternFiles.svelte.ts`): the file's text and what it was found to hold
are kept in `aw.pattern.files`. Limits: 256 KB of text per file (`MOST_TEXT`), 100 files
(`MOST_FILES`), a name of at most 40 characters. A gradient is plain colors once read
and is never run again.

The file's text never runs in the app's page. `lib/patternBox.ts` is the app's side and
`lib/patternBoxFrame.js` the script inside the box:

1. `open()` creates a hidden `<iframe sandbox="allow-scripts">`. The sandbox gives it an
   origin of its own: no storage, no access to the app, no popups, no forms. In the app
   its source is `http://awgame.localhost/-pattern/box.html`, served with the policy in
   section 4.3 (`connect-src 'none'`: no network at all). In the browser preview and on
   the pattern tool's site the same script is written into `srcdoc` with a
   `Content-Security-Policy` meta tag (`default-src 'none'; script-src 'unsafe-inline';
   worker-src blob:; connect-src 'none'`).
2. The frame says `ready`. The app sends the toolkit's source (`patternKit.js` as text)
   and the names it exports. The frame wraps it into one frozen value `kit`.
3. `load(id, source)`: the frame builds a worker from a `Blob` made of a preamble, the
   file's text inside a block, and a tail that posts what `pattern` and `gradient` calls
   were made. A plain worker, not a module worker. If the worker has not answered in
   `LOAD_MS` = 4000 ms it is terminated.
4. The app checks the answer (`checked`): at least one pattern or gradient, at most 64 of
   each, names trimmed to 40 characters, gradients of 2 to 8 colors each matching
   `#rrggbb`. A mistake becomes a `FileError`, with the line in the user's file where the
   box could tell.
5. `draw(id, source, index, shot)`: the worker draws on an `OffscreenCanvas` (or with
   WebGL 2 for shaders), at most 8192 pixels a side, and transfers an `ImageBitmap` back.
   A draw that takes longer than `DRAW_MS` = 5000 ms terminates the worker, and every
   pending request of that file is answered with the reason.
6. `PatternBackdrop` asks for one picture at a time (a request made meanwhile is
   remembered and asked after). On an error it draws the gradient alone and sets
   `pattern.fault`.

Messages are checked on both sides: the frame listens only to its parent, and the app
only to the frame's window.

## 15. Style presets and UI rules

Every color and size in the interface comes from a custom property declared on `:root`
in `src/app.css`. A stylesheet names the preset; it does not type the value.
`UI-SIZES.md` is the written record of the audit of 2026-12-07.

| Preset | Value | Used for |
|---|---|---|
| `--step` | 9px | From a box to the box inside it. Two and three steps are written `calc(2 * var(--step))` and `calc(3 * var(--step))`. |
| `--pad-1`, `--pad-2` | `step - border-w`, `2 * step - border-w` | Padding of a bordered box, so its content is one or two steps from its edge. |
| `--gap` | 8px | Between panels. |
| `--btn-gap` | 6px | Between buttons side by side. |
| `--gap-sm`, `--gap-xs` | 4px, 2px | Icon to text; the smallest gap. |
| `--ctl-h` | 36px | A button's or field's height, a square button's side. |
| `--r-lg`, `--r-md`, `--r-sm`, `--r-xs`, `--r-pill` | 24, 15, 6, 4, 999px | Panels and windows; sub panels and menus; buttons, fields, rows; tags and dividers; full round ends. |
| `--border`, `--border-w`, `--border-w-2`, `--rule-w` | `var(--c-hl-med)`, 1, 2, 4px | Every border; rings and the focus ring; dividers. |
| `--fs-lg`, `--fs-group`, `--fs-sm`, `--fs-xs`, `--fw-bold` | 20, 24, 14, 12px, 600 | Names and titles; group initials; everything else; small notes; every bold weight. |
| `--font`, `--font-mono` | Segoe UI Variable Text ..., ui-monospace ... | Text; codes and numbers. |
| `--scrim-color`, `--scrim-strength`, `--scrim` | `#000000`, 0.67, a `color-mix` of the two | The dark layer behind dialogs and over pictures. |
| `--scrim-light`, `--scrim-heavy` | `#0004`, `#000d` | Lighter and heavier shades. |
| `--shadow-blur`, `--shadow` | 50px, `0 0 var(--shadow-blur) var(--scrim)` | The one shadow round anything that floats: an even edge with no drop. |
| `--on-picture` | `#fff` | Words and icons over a picture or video, in every theme. |
| `--dim` | 0.5 | Opacity of anything disabled, switched off or being dragged. |
| `--st-online`, `--st-away`, `--st-offline`, `--st-voice`, `--st-live` | foam, gold, muted, iris, love | Status bubbles. |

Rules stated in `app.css` and `UI-SIZES.md`:

- Three corner radii share one center where boxes nest. Each level sits one step inside
  the one around it, so a button straight in a panel sits two steps in.
- A box's 1px border counts toward its padding (`--pad-1`, `--pad-2`).
- A divider (`<hr>`) is a solid `--c-hl-med` bar, `--rule-w` tall, with a step above and
  below and no border.
- Body text is `--fs-sm` with line height 1.45, `user-select: none`; inputs are
  selectable.
- Shared classes: `.btn` (with `.primary` and `.danger`), `.field`, `.muted`,
  `.llm-cmd`, `.sr-only`.
- Dropdown lists are drawn by the web view from the app's styles
  (`appearance: base-select` on `select` and `::picker(select)`), with the look of a
  menu.
- Scroll bars are 10px with a pill thumb in `--c-hl-med` and a transparent track.
- `html.pop-view` makes the page transparent (POP windows and the overlay).
- Values deliberately left as typed are listed in `UI-SIZES.md` under "What is
  deliberately not a preset" (plain black behind video, hairlines, offsets tied to
  another part's size, `z-index`, animation times, and control heights 34, 32, 30 and 28
  marked "not decided yet").

## 16. Icons (`src/lib/icons.ts`, `components/Icon.svelte`, `Icons/`)

The icons are the SVG files in the repository's `Icons` folder (180 files; the About tab
credits Lucide). `import.meta.glob('../../../../Icons/*.svg', { query: '?raw', eager: true })`
builds every file's text into the page. Each uses `currentColor`, so it takes the color
of the text around it. To change an icon, replace its file under the same name and
rebuild. A name with no file shows as a red crossed box.

The icons are drawn with 1-unit lines. A dot drawn as a zero-length line would be a
single pixel, so `pathDots(d)` finds sub-paths that are one move and one line shorter
than 0.05 units, and each is drawn again as a filled circle of radius `DOT_RADIUS` = 1.

`<Icon name size label />`: `size` defaults to 20. With a `label` the icon has
`role="img"` and `aria-label`; without one it is `aria-hidden`.

## 17. Accessibility rules

- No title popups. `PLAN.md` states that no element has a `title`, so nothing shows a
  popup when pointed at. A control that is only a glyph has an `aria-label`. The page
  has about 300 `aria-label` attributes. The one `title` attribute in the page is on
  the game frame in `GameAppView.svelte`, where it names the frame.
- Icons are hidden from screen readers unless given a label (section 16).
- `:focus-visible` draws a `--border-w-2` foam outline with a 2px offset everywhere.
- `.sr-only` hides text visually while leaving it to screen readers; file inputs are
  hidden this way inside their labels.
- `Menu` implements menu keyboard handling and returns focus; `Segmented` behaves as a
  radio group; `Level` exposes a native range input with `label` and `valuetext`.
- The incoming call banner has `role="alert"` and the toast `role="status"`.
- The pattern's color fitting keeps text contrast toward fixed targets (section 14.3).
- The pattern box frame is `aria-hidden` with `tabIndex = -1`.

## 18. The diagnostic tool (`crates/aw-diagnose`)

A separate exe for a PC the app crashes on. It sends nothing anywhere and changes
nothing. Build with `cargo build --release -p aw-diagnose`; the result,
`target\release\aw-diagnose.exe`, needs no other file. Its `build.rs` links the Visual
C++ runtime statically (the universal C runtime stays a DLL) and sets the same
`/DEPENDENTLOADFLAG:0x800` as the app.

How it runs:

1. `aw-diagnose` with no arguments runs the report. `--no-open` leaves the report closed
   and does not wait for Enter. `--step <name> [arg]` runs one check and exits with its
   code; the report uses this to run each check in a process of its own.
2. Each check's output goes to a temporary file. A check has `PATIENCE` = 45 seconds;
   after that it is killed and marked `FROZE`. Exit code 0 is `OK`, 1 is `FAILED`,
   anything else `CRASHED` with the code. A fault inside a check is printed as module
   plus offset with the call chain, the same way the app's crash log does it.
3. Checks, in order (`steps.rs`): `cards` (graphics cards, drivers, monitors), `device`
   (the Direct3D 11 device), `screen` (the primary monitor captured for three seconds and
   converted), `canvas` (the Studio canvas on Direct3D 12), `audio` (devices, one second
   of playback capture and one of the microphone), `opus` (one second of silence
   encoded), `encoders` (the H.264 encoders the app would offer), then one `encoder`
   check per encoder found (opened as the app opens it, two seconds of pictures, decoded
   again).
4. The report then gathers: Windows version and edition (with a note for N editions,
   which lack video codecs), processor, memory, the WebView2 Runtime's version, whether the app's
   folders exist, `running.txt`, the last 150 lines of `crash.log`, Windows' event log
   records of crashes and hangs of `Anchor Watch.exe` (8 newest) and of
   `msedgewebview2.exe` (4 newest) read with `wevtutil`, and the two newest Windows Error
   Reporting folders for the app with the list of loaded modules that are not Windows'
   own and whether a dump is kept.
5. Lines naming the computer and user are dropped from event records and the user's
   profile path is replaced by `%USERPROFILE%`.
6. The report is saved as `Anchor Watch diagnostic.txt` beside the exe, or in the
   temporary folder if that fails, or printed if both fail. It is opened in Notepad
   unless `--no-open` was given.

## 19. What the tests cover

There are no tests of the page. `npm run check` (types and Svelte warnings) is the only
automated check of the front end, and no test runner is installed.

Rust unit tests in this chapter's area (`cargo test` in the workspace):

| Where | What is tested |
|---|---|
| `crates/aw-db` | Name set and kept; settings round trip as JSON; a setting of another shape reads as unset; encoder profiles by name without case and refusing zero values; a file keeps everything across opens; two connections share one file; clips newest first; default and edited audio tracks; an adopted clip keeps its time; a database of another version is set aside as `.old`; a damaged file is set aside as `.broken`. |
| `settings.rs` | `clean_name`. |
| `reset.rs` | `empty` keeps what is named and nothing else; `reset_preferences` leaves the identity, sounds, stickers, name and clips and removes themes and settings. |
| `cleanup.rs` | `empty_cache` refuses a locked cache, empties an unlocked one and leaves what is beside it. |
| `debuglog.rs` | `date` and `clock`. |
| `secrets.rs` | Write, read, overwrite, the size limit and delete, against the real Credential Manager under a test name. |
| `themes.rs` | Name cleaning (including device names), the JSON and size check, the font list (expects Segoe UI), listing saved themes. |
| `gpu_preference.rs` | `parse` and `with` on the registry text. |
| `popout.rs` | `shaped` for each edge and the minimum width. |
| `clipboard.rs` | `dib`: bottom-up, blue first, on white. |
| `dropped.rs` | Only dropped files may be opened, by either form of the path. |
| `gamepages.rs` | Includes `the_pattern_box_reaches_nothing` (the box's policy and path). |
| `overlay.rs`, `webwidgets.rs` | One test each (not read in detail). |
| `scenes_kept.rs` | Only text with scenes in it is kept. |
| `fuzz_tests.rs` | Deterministic fuzzing (fixed-seed xorshift64) of what the app reads off the DHT: mutated sealed records and notes never open, wrong keys never open, mutated JSON inside a good seal never panics and a changed record never verifies, stale notes are refused. This belongs to the networking chapter; it lives in the app crate. |
| `crates/aw-diagnose` | `crash_reports_list_what_is_not_windows`. |

Not covered by any test found: `main.rs` (start-up order, `dev_var`, `open_link`),
`crash.rs`, `folders.rs`, `awake.rs`, `thumbbar.rs`, the single-copy code in
`social.rs`, `debuglog::start` and the stdout redirection, `reset::run_pending` and
`reset_app` end to end, `clean_up` as a whole, `copy_picture` against the real
clipboard, `export_theme` and the Save dialog, and everything in the page (themes,
patterns, the pattern box, key binds, layout).
