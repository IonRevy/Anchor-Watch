# Anchor Watch: design and plan

Rewritten 2026-12-11. This file holds the decisions, the measurements behind them, the limits, what is not done, the risks and what comes next. How each system works moved to `docs/` on that day, a chapter a system, written from the code.

Other documents: `docs/README.md` lists the technical chapters. `README.md` is the short introduction with pictures; `docs/reference.md` says how to build, run and use the app, and holds the threat model. `Plugins/PLUGIN-FORMAT.md` is how a plugin is made: its file, its parts and roles, a game's page, and the image file (`.awi`). `DECENTRALIZED.md` is the design of how friends reach each other with no server in the middle. `TESTING.md` is the two-PC test plan. `UI-SIZES.md` is the sizes and spacing of the window. `SCREENSHARE.md` is research on phone screens as sources (nothing in it is built).

---

## 1. What it is

One window: friends, groups, text chat and voice between PCs, with no server in the middle, and with it a streaming studio: capture and encode, stream to friends and to streaming services with low latency, rewind, record and clip.

There is no host and no viewer. Every running Anchor Watch is a **node**, a server and a client at once. It serves its own channels (video sources) to the people allowed to watch them, watches other nodes' channels, and passes on what it watches.

The window, left to right: your picture and your groups; the group's channels, or your chats with friends; the chat or voice channel in the middle; the members. The call widget sits at the bottom left while you are in a voice channel. The **Studio** (scenes, a program, going live on a service, recording) takes the middle of the window when launched. Settings is a window of its own pages; a stream can be popped out into a small window kept above other apps.

The app has **plugin support**: named places a plugin can fill (a filter, a noise suppressor, a widget, an encoder or decoder, a virtual controller, a game played in a call), with a **developer mode** that reads a plugin from where its build leaves it and reloads it, so a plugin is tried again in seconds. That support is the app's and is what this plan covers. **Plugins themselves are not part of the app.** Each is a work of its own, with its own README, its own plan and its own license, and none is planned or listed here. The ones under `Plugins/` are kept separate from the app for that reason, and stand as worked examples for developers who build their own; `Plugins/PLUGIN-FORMAT.md` says how one is made. Only the Stream Studio and Web Widgets are built into the app (and are off until switched on).

## 2. Decisions that held

| Question | Decision | Why |
|---|---|---|
| Platform | Windows 10 2004 or later only | Capture (Windows Graphics Capture, process loopback), encoding (Media Foundation), cryptography (CNG, DPAPI) are all Windows' own. No crypto or codec library of ours to keep patched, except libopus. |
| Language | Rust for everything outside the page | One workspace, no garbage collector in the media path, the `windows` crate for every system API. |
| Window | Tauri 2 with a Svelte 5 and TypeScript page in WebView2 | Small, and the page gets WebCodecs and WebRTC for free. |
| Picture to the page | Encoded H.264 over a Tauri Channel, decoded with WebCodecs and drawn on a canvas | About 2 ms to deliver, hardware decoded, and the same bytes go to the rewind cache. |
| Streams between nodes | WebRTC (str0m, with Windows' own DTLS) on one UDP port | Low latency, congestion control, NAT traversal, and browsers and WHIP servers speak it. |
| Voice | A WebRTC mesh in the page | The WebView's echo cancellation and jitter buffer are better than anything we would write. Noise suppression is the app's own (`aw-denoise`), or a plugin's. |
| Video codec | H.264, hardware encoder first, software as fallback. HEVC only through a plugin's encoder and decoder, and only where everyone who gets the picture can show it | Every card encodes H.264, every player decodes it, and it can be copied into MP4 without re-encoding. The app has no HEVC code of its own. |
| Audio codec | Opus between nodes, AAC in MP4 and to RTMP and SRT | What each destination takes. |
| Database | SQLite, for settings and lists only | Media never goes into it: the cache is segment files with an index. |
| Servers | None of ours | Friends find each other on the LAN, at their last address, through each other, and through the BitTorrent DHT. A rendezvous server and relay exist as something a user may run, never as something the app needs. |

## 3. How it is built

```
                       the page (Svelte 5, WebView2)
        chat, groups, settings, Studio        voice mesh (WebRTC)
        WebCodecs decode and canvas           sound board playback
                 |  commands and Channels  |
  ---------------+-------------------------+-----------------------------
                       the app (Tauri crate)
   social   host/studio/program   watch/playback   clips   tunnel   ...
                 |                        |
   aw-social   aw-capture  aw-encode   aw-decode  aw-cache  aw-clip
   aw-dht      aw-file     aw-mixer    aw-sound   aw-db     aw-proto
                 |                        |
                 +------ aw-transport ----+----- aw-turn
                    one node: TCP 47800 signaling, UDP 47800 media
```

### Crates

| Crate | What it does |
|---|---|
| `aw-proto` | The messages shared by the page, the app and nodes; `PROTOCOL_VERSION`; the one H.264 reader (NAL units, the sequence parameter set) and the bit reader under it. |
| `aw-capture` | Monitors and windows (`capture/`: by the capture method chosen, one for calls in Settings and one for each of the Studio's sources: DXGI, the default, is Desktop Duplication, with windows cut out of it or printed; WGC is Windows Graphics Capture, whose yellow border only Windows 11 can leave out; a monitor on an AMD card captured by DXGI, AMD Direct Capture through the driver's AMF runtime, loaded only where it is, and not yet run on an AMD card). Pictures are taken when one is due and read where the capture keeps them, never copied for nothing. Desktop, per-app and input audio (WASAPI, process loopback), thumbnails, the list of apps with sound. |
| `aw-encode` | H.264 through Media Foundation (hardware on any card, or software), Opus, AAC, making any sound 48 kHz stereo, and the Media Foundation plumbing the decoders, cameras, clips and the app share (`mf`). |
| `aw-decode` | H.264, AAC and JPEG decoding for sources that cannot be passed through. |
| `aw-file` | Cameras as sources, and reading a clip file's length. |
| `aw-mixer` | The one mixed track that an output to a server sends. |
| `aw-canvas` | The Studio's canvas, drawn with wgpu: `Canvas` (wgpu textures in, a wgpu texture out, the effects in `shaders.wgsl`) is the same on every system; `d3d11::Compositor` is Windows' way in and out of it. |
| `aw-denoise` | Noise suppression for a microphone: the `Suppressor` trait (one 10 ms frame at 48 kHz, in place), RNNoise behind it (nnnoiseless), and `Stream` for packets of any size. A plugin can bring a suppressor of its own (`Plugins/Deep Filter Net`). |
| `aw-plugin` | Plugins: `.awp` files and folders, their `plugin.toml` (parts, roles, permissions, lists), and the dependency check a plugin carries. |
| `aw-wasm` | Plugins' WebAssembly modules in the back end: a suppressor on a Studio audio source, and automations. |
| `aw-diagnose` | A program of its own that checks a PC for what the app needs and writes a report to send back (`Anchor Watch diagnostic.txt`). |
| `aw-transport` | The node: signaling over TCP and over UDP, WebRTC sessions, who may see and watch what, relays between viewers, reconnect, network change and wake detection, STUN, port forwarding (UPnP, PCP, NAT-PMP), hole punching, LAN discovery; the outputs (WHIP, RTMP, SRT); the ingests (RTMP, SRT, IP cameras, GoPro). |
| `aw-turn` | TURN: messages, a relay server, a client, and the relay a friend can run inside the app. |
| `aw-rendezvous` | The optional rendezvous server, with its relay. |
| `aw-social` | Identity, sealed messages, friends, groups that merge, chat and saved chats, address records. |
| `aw-dht` | Publishing and finding sealed records on the BitTorrent Mainline DHT. |
| `aw-sound` | Sound board bites: Ogg Opus with name, ID, age, emoji and volume in the tags. |
| `aw-cache` | The rewind cache: segment files and their SQLite index. |
| `aw-clip` | Clip export: H.264 copied, Opus tracks remixed to AAC, the MP4 writer. |
| `aw-db` | The settings database: one schema, no migrations. |
| `aw-services` | The streaming services' accounts: sign-in (Twitch's device code; Google's and Kick's code brought back to a loopback listener, with PKCE), renewing it, one event shape for chat, subscriptions, money, follows and raids, a reader per service, sending chat within limits, the stream's address and key, emote pictures. Straight from this PC to the service. |

### The app (`apps/desktop/src-tauri/src`)

| Module | What it does |
|---|---|
| `main` | Start order: pending reset, crash handling, profile and keys, settings, the node, then the window. |
| `social` | Friends, groups, chat, voice signaling, reaching friends, the outbox; tells the node who may see and watch what. |
| `host`, `studio`, `presets`, `tracks`, `external`, `pipeline/*` | Sharing: channels, their capture and encoding, a share's audio tracks, outputs, external sources. |
| `program`, `scene`, `studio_audio` | The Studio: its program and recording, the scene on the program (layers, places, effects), and its own audio sources and six tracks. |
| `watch`, `playback`, `popout` | Watching: subscriptions, the rewind cache, pop-out windows. |
| `clips` | The clip library and its folders. |
| `shareaudio` | One app's sound for the voice channel. |
| `game` | Game share: the input people in the call send for the host's game, checked and handed to Windows. |
| `sounds`, `stickers`, `themes`, `llm`, `tunnel`, `dht`, `dropped` | What their names say. |
| `pictures` | The profile picture and the header: WebP files named by their hash, checked for format and size wherever they come from. |
| `settings`, `reset`, `crash` | The database, wiping the account, and making a failed start visible. |
| `plugins`, `plugin_exchange`, `automation` | Installed plugins and those in developer mode; getting a plugin from someone who uses it; plugins' `studio.automation` modules. |
| `gamepages`, `overlay`, `awake` | Serving a plugin game's page and keeping its files; the game share host's overlay and its key; keeping the screen on while a stream or a game fills it. |
| `games`, `camera_controls`, `transition`, `webwidgets`, `services` | For the Studio: telling a game's window from others, a camera's own settings, scene transitions, web pages as widgets, the streaming services' accounts. |
| `hevc`, `direct`, `clip_convert` | Which shares go out in HEVC and who is told; decoding a watched HEVC stream with a plugin's decoder into a surface over the page; converting an HEVC clip in a chat as it is watched, and its thumbnail. |
| `debuglog`, `cleanup` | Privacy's debug mode and its clean-up. |
| `gpu_preference`, `folders`, `secrets`, `clipboard` | Windows' graphics preference for the app; the two data folders; Credential Manager; a picture onto the clipboard. |

### The page (`apps/desktop/src`)

`App.svelte` is the window; `screens/Pop.svelte` is a popped-out stream. State lives in `lib/app.svelte.ts`; `lib/social.ts` and `lib/backend.ts` are the calls to the app; `lib/rtc.ts` is the voice mesh; `lib/decoder.ts` is the WebCodecs player; `lib/theme.ts` is the theme variables and built-in themes; `lib/hotkeys.svelte.ts` is the hot key list; `lib/alerts.ts` is the app's own sounds (a friend request, a mention, the ringer, joining and leaving a voice chat); `lib/gameShare.svelte.ts` and `lib/gameApps.svelte.ts` are game share and the games played in a call. Colors, borders, radii and spacing are CSS variables in `app.css` (`--c-*`, `--border`, `--r-*`, `--step`, `--pad-*`, `--gap`), which is what a theme changes.

## 4. How it works

How each system works is written down in `docs/`, one chapter a system, from the code (2026-12-11). This plan no longer repeats it.

| System | Chapter |
|---|---|
| Start-up, windows, settings, data folders, logs, reset, the page, themes and patterns | `docs/app-shell.md` |
| Identity, sealed messages, friends, invites, groups | `docs/identity-and-groups.md` |
| The node, signaling, reaching friends, the DHT, relays, presence, the outbox | `docs/networking.md` |
| Chat, files, video in chat, stickers, the sound board, the app's sounds | `docs/chat-and-files.md` |
| Voice calls | `docs/voice.md` |
| Capture, encoding, channels, watching, rewind, recording and clips | `docs/video-pipeline.md` |
| The Studio, outputs, streaming services, external sources | `docs/studio.md` |
| Game share, remote desktop, the tunnel, games in a call | `docs/game-share-and-tunnel.md` |
| Plugin support | `docs/plugin-support.md` |

Image files (`.awi`) are described in `Plugins/PLUGIN-FORMAT.md` ("An image file"). The app's only part in them is keeping a game's file under that name (`gamepages.rs`).

## 5. Data on this PC

| Where | What |
|---|---|
| `%APPDATA%\Anchor Watch\identity.bin` | The two keys, under DPAPI. |
| `…\social.bin`, `…\outbox.bin` | Friends, invites; messages waiting for a friend. Sealed for the Windows account, as are `reads.bin` and saved chats (each message line with the key in `chats.key`). |
| `…\groups.bin` | The groups: their logs and keys, sealed for this Windows account. |
| `…\anchor-watch.db` | Settings (custom servers' stream keys among them), encoder profiles, audio tracks, the clip list. |
| `…\chats\` | Chats the user chose to save. |
| `…\sounds\`, `…\sounds\friends\`, `…\stickers\`, `…\themes\` | Sound bites, friends' bites, stickers, saved themes. |
| `…\profile\`, `…\header\`, `…\avatars\`, `…\headers\` | Your profile picture and header, and your contacts'. |
| `…\profiles\<n>\` | In debug mode only: a second copy of the app open at the same time is another person, with its own keys and friends. |
| `…\sounds\sources\` | The longer sounds that buttons were cut from. |
| `…\group-icons\`, `…\studio-masks\` | Groups' icon pictures; pictures the Studio's effects use. |
| `…\plugins\<id>.awp` | Installed plugins. Their unpacked and compiled programs are in `%LOCALAPPDATA%\Anchor Watch\plugins\`. |
| `…\game-files\<plugin>\<game>\` | What games keep: `.awsave` files and `.awi` images. |
| `…\debug.on`, `…\debug.log`, `…\debug.previous.log` | Debug mode's mark and its logs. |
| `…\crash.log` | Startup errors and panics; a fault outside Rust, with its code and module; the window's thread not answering for 15 s; and, at the next start, that the run before did not close itself (`crash.rs`). |
| `…\running.txt` | While the app runs: when it started, when it was last alive, the memory it held. Removed when the app closes itself. |
| `%LOCALAPPDATA%\Anchor Watch\cache` | The rewind cache, and emote pictures the live chat showed (`stream-images`). |
| `%LOCALAPPDATA%\Anchor Watch\studio-replay`, `…\studio-recording` | The Studio's clip buffer, and a recording while it is made. |
| `%LOCALAPPDATA%\Anchor Watch\EBWebView` | The web view's own storage. |
| `Videos\Anchor Clips\` | Clips and recordings. |
| Windows Credential Manager | LLM API keys; the streaming services' sign-ins (a refresh token and whose account it is, one entry a service). |

## 6. Rules of the project

- **No backward compatibility.** The app is in alpha. A file or a message in another format is not converted: a database of another version is moved aside as `.old` and made fresh (a damaged one as `.broken`), a field that is missing is an error, and a node with another `PROTOCOL_VERSION` (now 3) is refused. Old code, old names and old formats are removed when found, not kept behind a switch.
- **No hosted service.** Nothing the app needs may depend on a server someone has to run. Changes to how nodes reach each other are agreed before they are made.
- **Quiet reconnect.** No periodic retries toward a friend who cannot be reached.
- **Checks belong to the node that owns the thing.** What a page or another copy of the app does is never trusted to hide a channel or end a stream.
- **Everything that comes in has a cap.** Counts, sizes, waiters, queues and time all have limits, listed in section 8.
- **UI**: sizes and colors come from the variables in `app.css`; the spelling is "color".
- **No other programs named.** Code, text in the window and documents do not name other programs as a model or a comparison. The one exception is the README's sentence on the window's layout. Services the app connects to (Twitch, YouTube, Kick), standards, and libraries it uses are named.

## 7. Measurements that shaped the design

All on the test PC: RTX 2070, Windows 10 19045, 2560×1440 at 144 Hz, usually with a game using the card.

| What was measured | Result | What it decided |
|---|---|---|
| Capture to encoded H.264, zero-copy, game loading the GPU | Realtime GPU priority: 61.4 fps, encode 3.9 ms median and 6.0 ms at the 99th percentile, 7.8 and 15.0 ms from pickup to output. Normal priority: 43.8 fps, 17.3 and 44.2 ms. | The app asks for realtime GPU priority. An explicit `Flush()` after each frame is needed. |
| Process loopback audio (one app, or everything but one app) | Bit-exact, in 10 ms packets, about 31 to 41 ms later than plain loopback; separate captures start up to about 10 ms apart. | Per-app tracks are possible; tracks are aligned by their own timestamps. |
| WebRTC on one PC at 1080p60 | 27.6 ms median glass to glass, 44.1 and 49.3 ms at the 95th and 99th percentiles. | str0m with Windows' DTLS is fast enough. Encoder teardown has an order: stop capture, let the GPU go idle, release capture, finish the encoder, release the converter, release the encoder. |
| Tauri Channel and WebCodecs at 1440p60 | About 10 ms from capture to drawn; about 2 ms of it is delivery; decoding is on the GPU. | The player lives in the page. |
| A stream between two PCs on a LAN | Joined in 0.38 to 0.48 s; video 10.5 to 11.5 ms from capture to drawn; audio 91 to 110 ms. | Audio trails video by about 90 ms (WebView output 50, process loopback 35, Opus 10, jitter buffer 20). The jitter buffer adapts between 20 and 80 ms. |
| Seeking in the rewind cache | About 2.6 ms per picture since the last keyframe. | Seeking is exact, not only to keyframes. |
| Clip export | A second or two, because the video is copied. | Clips start exactly at the in point through an MP4 edit list, which Windows' own players ignore (they show up to one keyframe interval more). Both tracks share one edit, so sound and picture stay in step either way. |
| Port forwarding on the test router | 3.3 s to forward TCP and UDP 47800. | Done in the background at start, never on the way to a friend. |
| Hardware encoder sessions at once | More than five crash the driver now and then. | At most five channels are encoded at once. |
| Capture without Windows' yellow outline on Windows 10 (2026-11-14) | Desktop Duplication keeps up with Windows Graphics Capture (5608 pictures against 5846 in 100 s). PrintWindow takes 20 to 47 ms a print whatever the window's size and stalls the desktop compositor: at 60 prints a second the desktop lost a third to a half of its own updates. A window cut out of its screen's duplication is made at the screen's rate (250 against 251 in 8 s). A scripted test (a window of another process dragged, raised and shown over the captured one, and the captured one moved) found no picture with the cover or the backdrop in it. | One duplication per monitor per device (`desk`) feeds the screen capture and every window cut out of that screen. A window is cut out only while it is in clear view and has been for half a second (checked before and after the frame), otherwise printed; all printed windows share 10 prints a second. The duplication is asked for a frame without waiting, every millisecond: a wait inside `AcquireNextFrame` holds the device's lock, and on a still desktop, where every wait runs out, the Studio's program fell to 12 pictures a second (59 to 60 since). |
| What the Studio costs while open (2026-11-14, a debug copy, one 1440p screen) | The app took 36% of a processor core, 20% with no source at all: the pipeline's thread looked for the hardware encoder's output without pause for the 4 to 8 ms of every 16 a picture is in it. Sleeping a millisecond between looks: 15% and 4%. The web view takes a third to two thirds of a core to decode and draw the 1080p60 preview; its own script is idle 84% of the time. | The thread sleeps while the encoder works, and a picture a millisecond late no longer moves the ones after it (60.0 a second). A scene takes its sources' pictures only when one is due to go out (a 144 Hz screen sent 144 copies a second for 60 pictures). The Studio's preview is drawn at the size it is shown, not at 1080p. Thumbnails are taken without Windows' outline whatever the switch says: each one flashed it. |
| What a shared screen costs the graphics card (2026-11-16, 1440p 144 Hz screen shared at 1080p60, the game running) | The app's own 3D engine use was 1.2% with Windows Graphics Capture and 1.9% with Desktop Duplication: every picture the screen sent (130 to 175 a second) was copied, for 60 encoded. The video encoder took 11 to 15% whatever the bitrate or rate control: its load follows the picture size and frame rate. The desktop compositor adds about 1.6% while Windows Graphics Capture runs. | Pictures are pulled: a capture keeps the newest and hands older ones back unread, the pipeline takes one only when one is due, and the converter reads it where the capture keeps it (`Nv12Converter::load_direct`), copying only where the driver will not. Desktop Duplication draws a window's or a screen's picture only when one is wanted (`Shared::due`). Now 0.4% with Windows Graphics Capture (no copy at all) and 1.3% with Desktop Duplication, at the same 60 pictures a second. Windows 11 is asked to leave the outline out (`GraphicsCaptureAccess`) and, from 24H2, to send no more pictures than are taken (`MinUpdateInterval`); neither is tested (the test PC runs Windows 10). |
| The canvas on wgpu, beside the Direct3D 11 device (2026-11-14) | 240 pictures in a row at 1440p each showed what was loaded for it. Asking for a picture (copy, draw, one effect) takes 0.6 ms of processor time in a release build and 1 to 1.7 ms in a debug one. With four effects on a 1440p screen and the game running, the program first fell from 61 to 56 pictures a second: not the card, but the pacing, which counted a picture's wait from when the one before had been drawn. | Shared textures and two fences are enough. A picture is now due one interval after the one before was due, so the program runs at the set rate exactly (59.6 to 60.2 measured, also with a camera over the screen), whatever drawing costs; shares in a call are paced the same way, and send the set rate where they sent about 61. With the Balanced or Sharpest filter, a source drawn much smaller by four layers had its smaller copies made four times a picture (58 a second); they are now made once for a picture, and not again until it changes (59.8). |
| What the card's encoder costs by setting (2026-11-24, `aw-encode` example `encode_cost`, made-up pictures, NVENC through Media Foundation, another program holding one encoder session beside it) | 1080p60: 20% of the encoder whether the picture changes or not, 2% at four pictures a second. "Quality or speed" at its fastest with one reference picture: 16 to 18%; at its best-pictures end: 37%. Entropy coding off and a two-picture buffer change nothing. 1366 by 1024 at 60: 13 to 15%, where a program using NVENC directly took 6 to 7% for the same size. 1440p60: 29 to 32%. Windows Graphics Capture on Windows 10 hands over 60 pictures a second of a window nothing moves in; Desktop Duplication only what changed (24 a second of a screen playing a film). | Shares use the fastest setting and one reference picture (`Tuning::live`). A share sends only pictures that are new, then repeats the last at the full rate for half a second and four times a second after (`STILL_AFTER`, `STILL_REPEAT`); the Studio's program keeps a steady rate. With Windows Graphics Capture on Windows 10 nothing is saved until pictures are compared on the card. The rest of the gap to NVENC used directly is the encoder's interface: not closed here. |
| NVENC through NVIDIA's own interface against through Media Foundation (2026-11-24, the same example with `program=`, the NVENC plugin's program, alternating runs of nine seconds, nothing else encoding) | The share of the card's encoder depends on how fast the card's clocks run as much as on the encoder: the same 1080p60 stream through Media Foundation took 10.5% with the card at full speed (1110 MHz) and 22% at idle speed (450 MHz). So the row above, and the comparison with the 6 to 7% in it, hold only for the moment they were measured in. At idle speed, 60 pictures a second: 1080p unchanged 22 to 23% through Media Foundation, 15 to 18% through the plugin; 1366 by 1024 always changing 21 to 22% against 17 to 18%. A picture is in the encoder 7 to 8 ms either way. | Encoders are a place for plugins (role `video.h264-encoder`, `Plugins/PLUGIN-FORMAT.md`): the NVENC plugin (`Plugins/NVENC`) encodes every hardware stream on an NVIDIA card while it is on, a program for each stream, and Media Foundation takes over a stream whose program refuses or stops. Compare figures only from alternating runs. |

A stream watched on the PC that shares it feeds back into the Desktop track, so it starts muted there.

## 8. Limits

| What | Limit |
|---|---|
| Channels per node; encoded at once | 8; 5 |
| Sessions sent straight from one PC, over all its channels and those it passes on; channels watched at once | 8; 6 |
| Audio tracks | 6 |
| Group channels; members; events in a group's log | 50; 200; 4096 |
| Chat message; poll options; voice memo | 4000 characters; 10; 10 minutes or 32 MB |
| Sealed message clock window; session key lifetime | 5 minutes; 12 hours |
| Messages waiting for one friend; in all | 200; 2000 |
| Wrong codes from one address before it is refused | 10 |
| Signaling requests in flight, per address; in all | 8; 32 |
| Waiters for word of a voice room; how long | 4; 1.5 s |
| Addresses on a card or record | 8 |
| Tunnel connections per friend; window per connection | 64 TCP, 256 UDP; 1 MB on its way, closed past 2 MB queued |
| TURN permissions per allocation | 64 |
| Rendezvous polls per host | 3 |
| Rewind cache | 30 minutes, 2 GB |
| Sound bite | 15 seconds |
| Profile picture; header | 256 x 256 and 512 KB; 1028 x 1028 and 2 MB |
| Copies of the app open at once | 1; 8 in debug mode |
| Players in a game; a game's packet; waiting for one player | 64 (16 unless the game says); 8 MB; 64 MB |
| A game's kept files; one file; an image file's levels and side | 50000; 256 MB; 16 and 16384 pixels |
| Debug log, one run | 64 MB |

## 9. What is not done

**Not verified**

- The streaming services' sign-in (2026-11-19) has not met a real service: the app's registrations (`aw-services`' `clients.rs`) are still empty, so every sign-in says this build cannot sign in yet. Checked instead: each flow, renewal, a whole Twitch run (sign in, events, send, stream key, sign out) and the event readers' parsing against stand-in servers in `aw-services`' tests; the EventSub socket's welcome from Twitch itself (`ws.rs`, ignored test); the live chat, emote pictures and the Chat Bot plugin in the real app with made-up events. The Studio Elements helper was tried in steps (hello and open, one frame, many; no display driver errors in the System log) on the real compositor (`examples/source_canvas.rs`) and then in the app. Not checked anywhere: the elements in a recording or a live stream, on a second graphics card, or at 4K; YouTube's and Kick's requests against the real APIs (written from their documentation), Kick's socket event names for subscriptions, gifts and Kicks, and going live with a key fetched from a service.

- From 2026-12-07 (mentions, the app's sounds, the call message, intros in place of the join sound): nothing was heard or tried between two PCs. Checked: the type check, `aw-social`'s and `aw-proto`'s tests, and the page in a browser with sample data. Both PCs need the same build, since the call message and the intro mark are new. The chat's slide over the Studio was measured in the browser at its first version only; a flash of the preview on closing was reported for the two-stage version and has not been looked for since.
- From 2026-12-11 (late), written and covered only by unit tests and the type check, not run in the app: the HEVC decoder started again up to three times before the stream goes back to H.264 (`direct.rs`); an HEVC stream in a POP window (the surface's window is moved into the POP window and back before it closes); viewers behind a node that lost a channel being sent on after 2 s (`SEND_ON_AFTER`), and a watch moving to a node at least 25 ms nearer that stayed so for 20 s, at most once a minute (`Reorder` in `aw-transport`'s `node.rs`). The first viewer still takes the streamer's own slot whoever is nearest: nodes do not trade places. The Web Widgets fix (a corner check that landed in the box's rounded corner, so the page was never shown) was found and confirmed in a test copy; the fix itself was not run.
- Nothing in the last rounds of changes has been tried between the two test PCs. The checks are the unit tests, the type check, and a run of the real app alone on one PC.
- The call's noise suppression has not been heard by a second person: it was checked with noise through the worklet in the real app (down 50 dB), a voice memo, the mic test and a voice channel joined alone. Echo cancellation stays the web view's (WebRTC's AEC3, which already hears what the app plays; sonora's is a Rust port of the same and would need that sound fed to it by us, so it was not taken).
- The new video effects were looked at on a captured screen in the real app (and hold 60 pictures a second with CRT, a shadow and a blur on a 1440p screen); none was judged on a camera's picture, and a real `.cube` file was not tried (the reader is tested only through a table made in the test). A camera's controls were tried only with a Logitech BRIO (12 controls), in a dark room: not a camera with none, nor a call share's camera.
- Transitions were read from the preview in the real app with a generated test video; not tried: real stinger files, a recording or a live stream of a transition, the file dialog itself.
- From the round of 2026-11-14 (settings, several services, layout): not tried were four live outputs all succeeding at once, WHIP as a custom server, a real service, the recording defaults on a real recording, a 30-minute recording in the clip studio's timeline, the viewers' clip studio with the new timeline, and Reset App and Delete All Data end to end.
- One-way streaming: PC B could not watch PC A. The fix waits on both PCs' logs from the same attempt.
- The hole punch, IPv6, and a friend's relay have not been measured between real networks (`TESTING.md` scenarios 4, 5 and 8).
- External sources have been tested only against the app's own RTMP and SRT output and synthetic streams, never a real camera or GoPro.

**Not built**

- An effect's area is set with sliders; dragging it on the picture is not built. A mask or an area after a shadow, glow or outline counts the margin they added as part of the picture.
- Outline-free capture, not tested: turned monitors, losing and remaking the duplication, a window across two monitors, the check for windows being minimized, and Windows 11 leaving the border out when asked (**Hide the yellow border**; the test PC runs Windows 10). Its known limits: a full-screen game that is not in front is printed, because the taskbar covers it; shadows of neighbouring windows can show in a cut-out picture; a window made see-through by DWM glass would show what is behind it; a separate graphics device (a voice share, thumbnails) duplicates the screen again.
- A video cover's see-through parts (Windows' decoders give none; a stinger with a see-through lead-in needs a decoder of our own, such as FFmpeg) and its sound.
- More of the Studio: more transitions (gl-transitions), text and image sources, a web page as a source, and more effects (pixi-filters and gl-transitions are MIT and already have WGSL, which the canvas now takes as it is; GPUImage is BSD).
- The app on a Mac and on Linux. A Mac port was begun and taken out again (commit "removed mac port"); no Mac or Linux code is left in the app. The canvas is ready for it (`aw-canvas` draws on Metal and Vulkan as it does on Direct3D 12); capture, the encoders and decoders, cameras and audio are all Windows' own and have no counterpart yet.
- A fixed canvas with a crop for shared windows (a window of an odd shape is encoded at its own size today, which some hardware encoders refuse): the plan is a 16:9 canvas with the window in the middle and the crop sent in the stream itself, as an SEI message with every keyframe and whenever it changes.
- Key binds for keys handled inside the chat, the stream timeline, the Clip Studio and the Studio, and push-to-talk (the ten binds the app's central handler acts on can be changed).
- B-frames above 0: they need a decode time and a display time carried from the encoder through the RTMP and SRT muxers, the MP4 writer, the cache and the preview.
- Showing the program's own stream as the preview when it is live at full size and rate (two encodes of one picture then). Not tested: recording with the preview hidden, the preview's encoder falling back to software, and a call share since the pipeline's loop was rewritten for the two pictures.
- Buttons for IP cameras, GoPro discovery and forcing a re-encode: the back end has them, the window does not.
- TURN over TCP, so a network that blocks UDP out cannot use a relay.
- Custom CSS in themes (asked about, put off).
- Phone screens as sources (`SCREENSHARE.md`).
- An installer and updates (bundling is switched off in `tauri.conf.json`; the build is a single exe).

**Planned: an image sequence (`.awis`)**

Not built: no code reads or writes one, and nothing below is decided beyond what is marked as asked for. The Anchor Watch image sequence is the animated companion of the image file (`.awi`, section 4, "Image files"): a collection of images played as an animation, for plugins to use. The app itself has no use for either kind of file yet.

Asked for:

- **A sequence of frames with a frame rate**, and whatever else an animation needs to play sensibly.
- **Two kinds of source**, chosen by a switch in the sequence editor (a switch like the Tabletop's option switches in Castaway): **a group of images**, one a frame, or **one image cut into a grid of frames**, which is how pixel art is mostly kept. For a grid the editor asks how many columns and how many rows there are, so each block is taken as a frame.
- **The built animation is in the file.** Once edited, the container holds the animation as the user set it up, so opening it never puts it together again from the separate images or from the grid.

Proposed, to be agreed before any of it is written:

- The same shape as an image file, so one reader's first step serves both: a four-byte mark of its own, the head's length, the length of what is needed to play, the head as JSON, the frames, and last the originals (the separate images, or the uncut grid image), which playing never reads.
- The head: `name`; `crisp` (pixel art, kept sharp); the frame's width and height; `rate` in frames a second; an optional hold for single frames, for animations that are not evenly timed; how it ends (`once`, `loop`, or back and forth); `source` (`images`, or `grid` with `columns` and `rows`, and which blocks are used and in what order, since a sheet's last row is often not full); and `make`, as in an image file (filter, turns, mirrors, crop), applied to every frame.
- The frames, built: either one picture a frame, or one sheet of all frames that the reader cuts by the head's numbers. A sheet is one decode and suits pixel art; a picture a frame suits large frames. Which one, or both, is open.
- A small picture (the first frame) for lists, as an image file has.
- Kept by a game as `<name>.awis` beside `.awi`, which needs the back end's kept-file names to allow it (`gamepages.rs`), and a script beside `awi.js` to write and read it.
- Limits, as everything that comes in has: a most for frames, for a frame's side and for the file.

Open questions: whether frames may differ in size; whether a sequence carries sound (not asked for); whether mipmaps are worth their size for frames.

**Known and left**

- The Studio needs a graphics card with a Direct3D 12 driver (cards from about 2012 on have one): its canvas is drawn with wgpu, which has no Direct3D 11 back end. On a card without one the Studio's program does not start and says so. Shares in a call do not use the canvas and need only Direct3D 11.
- Share Audio for an app that has both native sound and a web view gives only the web view's sound.
- Sound buttons are heard by every friend online, in the voice channel or not; only their stopping follows the channel.
- A camera's first picture takes the camera itself about a second (1.2 s for the test PC's Logitech BRIO). The rest of a start was cut from 9 s to 0.4 s by leaving Media Foundation's hardware transforms off for cameras; the start's steps are logged (`camera:` and `video:` lines).
- The group key is made, changed on every removal, handed on and stored sealed, but nothing is encrypted with it yet. Membership is enforced by the log. The natural next use is chat history that members pass on. Decided 2026-12-11: it stays as it is, a secret held for later; its fingerprint is in the signed events, so removing it would mean remaking every group.
- Groups have no single "now": a member who has been away and someone who was removed meanwhile still treat each other as members until one of them meets a member who knows.
- A long-standing member running a changed app can contest being removed by a newer member, by signing a removal of their own as if at the same moment (the longer-standing one stays). A newer member cannot do this to a longer-standing one.
- A group's log holds 4096 events; a member who fills it stops further changes. There is no per-member limit and no way to shorten a log yet.

**Found while documenting (2026-12-11)**

Read from the code while the chapters in `docs/` were written. None of it has been run to confirm, and none of it is fixed. Each chapter's own "known limits" section says more.

Described but not built:

- A way to take a group's picture away from the page (`GroupIconWindow.svelte`; the back end has it).
- Invite links with a number of uses (`new_invite_limited` exists; nothing calls it with more than 1).
- The player's figures (frame rate, delay, bitrate) are worked out and shown nowhere; gaps in a recording are known and never drawn (`decoder.ts`, `PlaybackView.gaps`).
- Clip export has no progress and cannot be stopped (`aw-clip/src/export.rs`).
- A download that fails starts again from the beginning (`fetch_pieces`).
- No sound and picture alignment and no delay target in the viewer's player; no pacing, bandwidth estimate or per-viewer quality on the way to a viewer (str0m's defaults).
- A settings database that was damaged or of another version is replaced without telling the user (`settings.rs`).

Tried on 2026-12-11 in two test copies on one PC, confirmed, fixed the same day and tried again in the copies: read marks of kept chats are written to `reads.bin` and survive a restart; a status that changed while the last one was on its way is sent as soon as that one is answered (0.1 s where it was 1.5 to 3 s); someone who left a group is refused by an invite as someone removed is ("You left this group. A member has to add you back."); a tunnel joined again within a second waits for the port it just left (`tunnel.rs`, `LEFT`); a message that comes with a room's history is marked `old` and a mention sounds only for one written in the last two minutes; a removed plugin's lists and texts go with it (a game's kept files stay: they are the user's saved games). **Not tried**: the channel that keeps encoding after its viewer drops (no source that is safe to share in a test), and everything still in the list below. Looked into afterwards: the tunnel's window follows a leave from the widget; a goodbye from an older tunnel connection is ignored (it could end the connection made right after it), and three leave-and-join rounds through the buttons each passed data on the same port; queued messages are shown in the order of their times, so the order they arrive in does not matter.

Fixed on 2026-12-11 from reading, not seen to fail or to work in a test: a dropped viewer's held seat no longer counts as watching (the channel stops after the usual 10 s and starts again when they are back); a video decoder closed by an error is made again at the next keyframe; each new caller is rung for; mute and deafen flip what the call is, not what presence last said.

Likely faults, to confirm before fixing:

- Someone who left while nobody was online and later uses an invite is counted by the inviter and refused by their own copy (`social.rs`, "a group that could not be taken in").
- The clip studio says once that an HEVC recording cannot be shown: it does not draw HEVC itself.
- Two copies started in the same moment can both pass the one-copy check; the loser ends with a "could not start" box (`second_copy_refused` looks, `profile_dir` claims later).
- In debug mode, extra copies share `crash.log`, `running.txt` and `debug.log` with the first: a false "did not close itself" line, and one copy renames the other's open log.

Old code still to take out (the rule is that old code goes; the rest of this list was taken out on 2026-12-11):

- `toBuffer` (`sounds.ts`) still takes a number array: the web view sends one when its fast path is not there.
- Written twice: the WebView2 arguments (`tauri.conf.json` and `popout.rs`).
- The color field opens the browser's own color picker (six places; `UI-SIZES.md`).

Built on 2026-12-11 (late) and how far each was tried:

- `/claude` and `/gpt` send only the message that asks. A reply to an answer sends that thread (the chain of replies, 40 turns at most). Unit tested; not asked of a real service.
- Scenes are also written to `scenes.json` in the data folder, with a dated copy when the last is over an hour old (10 kept), and read back when the page's storage is empty or unreadable; text that cannot be read is put aside as `scenes.unreadable.<time>.json`, never thrown away. Unit tested; not run in the app.
- A new microphone or speaker: switched to at once with "Auto switch input device" / "Auto switch output device" on (Settings, Voice, off by default), else asked above the call panel for 30 s (no answer is No). A device in use that goes is said, and Windows' default is taken. A noise suppressor that stops mid-call is said and the voice goes on without it; a microphone that stops is said. Type checked; not run in the app.
- Game share says when the game runs as administrator and the app does not (host and players). Compiled; not tried with such a game.
- Web widgets keep the panel's rounded bottom corners (the child view is cut to the shape). Compiled; not run in the app.
- Dropdowns are the app's own (`Select.svelte`, 33 places); no element has a hover `title`. Type checked; not seen in the app.
- A plugin someone in the call uses that this PC lacks (a game's, a share's; not a built-in part, not one that is here and off): a notice in the app's widget box names the plugin and who uses it, with Ignore on the left and Download (when the plugin has a `page`) and Request on the right, for 30 s (no answer ignores); a newer version of a plugin that is here asks whether to upgrade (Ignore, Upgrade); an older one gets no notice. The notice is the app's own, the same for every plugin; it then stays small with "Plugin needed" and opens again. The request fetches the plugin from that person, checks its signature, installs it and turns it on; one not signed by Anchor Watch, or one that runs programs, is left off for the user to turn on, shown who signed it. A game's own box shows once its plugin is here. The HEVC share keeps its own notice on the stream.
- Failure notices: one line in a pill along the bottom, in the love color, closed with its button (`Notices.svelte`, `app.fail`, the back end's `notice.rs`). Told: a share's or the Studio's picture stopping because capture or the encoder failed; a place the Studio sends to dropping or refusing the stream; the disk almost full while recording (under 2 GB, looked at every 64 MB written) and a recording that could not be written; a plugin part that stopped working; the network going away while in a call; a watched stream that is not back 5 s after it dropped. Everything else the app says goes in the same place as a plain pill that leaves by itself. Not told: the fall back from HEVC to H.264.
- Color fields are the app's own (`ColorField.svelte`): a square, a hue slider, a hex field and a pipette that picks from anywhere on the screen (`screenpick.rs`: a still of all screens with a loupe; a click takes the color, Escape or a right click leaves). The picker window has not been run yet.
- The start-up no longer looks for the plain files from before sealing.
- Four test copies on one PC (group, chat, friends, a four-way call with sound on every link, a window shared to three viewers with two of them behind the third, leaving the call and the group): all passed. When the viewer passing the stream on was stopped dead, one viewer behind it was without a picture for 9 s; now a node whose own stream is down takes nobody in and a viewer told "no room" tries again within a second, and both were back in about 5 s, which is how long the streamer takes to notice a viewer that vanished (`VIEWER_SILENCE_LIMIT`, 6 s). Not tried between two PCs.

Closed on 2026-12-11 (compiled and unit tested, not yet tried between two PCs): a voice connection needs the other person's own state to say they are in the room (`Voice.take`); game share passes only the keys the page sends and counts a held key only for an input that is on (`key`, `take_as`); stream keys, passphrases and external sources are sealed in the settings database (`Settings::set_sealed`; ones saved before must be typed again); a plugin fetched from a friend that runs a program is installed and left off until the user says so a second time, and a plugin in developer mode is not offered (`plugin_exchange.rs`); playing a file from a chat is refused when it would leave less than 2 GB on the disk (`watch_file`). Controller pass-through was taken out, with the kind byte it left in the packet. A game share's host keeps its display on while someone is switched on to play.

Weak points, by how much they matter:

- **Plugins.** Closed on 2026-12-11: an installed plugin is signed by its author and the app takes only the key a plugin's id was first seen with (`aw_plugin::sign`, `plugins.authors`); the fingerprint is SHA-256; compiled modules are kept sealed for the Windows user. Tried in a test copy: unsigned, changed, and other-key files are refused at install and at start. What is left: the first key seen for an id is trusted as it comes, and a signature says who made a plugin, not that it is safe. The sealed compiled module was not run in the app.
- **Chat rules a changed app can step round**: a message's time is its author's word (the picture limit counts by it); delete only hides; history can carry a validly signed message from someone not in the room; an LLM answer's label is whatever the sender wrote.
- **Pieces of a file have no hash of their own**, so a bad source is found only when the whole file is in.
- **The replay list is in memory**, so a sealed message caught inside the 5 minute window opens again after a restart. Safety words are 36 bits; IDs are 64.
- **Signaling over TCP is plain HTTP** (the README says so); a proof over UDP is tied to the address alone for 600 s.
- **Relays see the stream in the clear** and nothing proves the pictures are the streamer's; one viewer's keyframe request makes a keyframe for everyone with no limit; queues to the session thread have no bound.
- **Sign-in to the services, once registered**: Kick's secret ships in the program; YouTube's daily quota is shared by every user of the registration; Kick needs port 47821 free.
- Pattern files live in the page's storage and can fill it.
- **Reset** gives the old copy 8 s to let go of its files and does not try again; "all" forgets the saved keys before the restart.
- **Locks**: almost every mutex is `.lock().unwrap()`, so one panic while holding one stops that part for the rest of the run.
- **A game can fill the disk** (50000 files of 256 MB, no total). `crash.log` grows until Clean up.
- `AW_SW_THREADS` is read in release builds too, the one switch that is.

Nothing tests:

- The page: there is no test runner in `apps/desktop`. The voice mesh, the leveler, the player, key binds, themes, the pattern box, game input and the tunnel's flow control have the type check only.
- The app's own side of friends and groups (`on_friend`, `on_join`, `merge_group`, leaving, removing, the group key), of chat (`post`, `on_message`, history, the file pieces), of reaching friends (`attempt`, `tell_presence`, the tick, mailboxes, relays). Their rules are tested in the crates; the code that drives them is not.
- `plugin_exchange.rs`, `hevc.rs`, `clip_convert.rs`, `crash.rs`, `folders.rs`, `thumbbar.rs`, the one-copy rule, the start-up order, `SceneRunner`, the program's two pictures, `services.rs`, `overlay.rs`, the game share's focus check.
- Between the two PCs, `TESTING.md` has no step for remote desktop, files of size, the relay line between viewers, or anything built since 2026-12-11.
- The test rigs (`mesh.ps1`, `lev.mjs`, `av.ps1`, `cast.ps1` and the rest) were scratch files and are not in the repository.

## 10. Risks

| Risk | What is done about it |
|---|---|
| A driver update changes how many encoder sessions work, or how realtime priority behaves | The cap of five and the software encoder as fallback; the measurements in section 7 are the ones to repeat. |
| Two friends both behind routers that give every destination a new port | A friend's relay, or the optional rendezvous relay. Without either, they cannot connect. |
| The DHT is slow, blocked, or its public nodes change | It is one way of several; the switch in Settings → System → Network turns it off, and an invite link is then used in place of a friend code. |
| A relaying friend's upload is used up | A cap (8 Mbit/s unless changed), shown live, and a switch. |
| Clock difference of more than five minutes between two PCs | Their messages are refused; the app says so. |
| No outside audit, no fuzzing campaign | The parsers have tests that feed them garbage; the threat model in `docs/reference.md` says what is and is not protected. |
| No backward compatibility | Right for alpha. Before the first release to people who are not testers, saved data needs a version and a way forward. |
| WebView2 changes its audio pipeline | Voice depends on it; the 90 ms figure in section 7 is the one to watch. |

## 11. What comes next

A proposal, written 2026-12-11. Nothing here is agreed; the order is a recommendation.

**1. Prove what is built, between the two PCs.** Most of what was built since November has run on one PC only. Before anything new: one session with the same build on both PCs, both in debug mode, going through `TESTING.md` plus the missing steps (voice with three people, the ringer and the call message, files of 1 GB, a stream watched both ways, game share, the tunnel, a game in a call, a plugin asked for from a friend, removing and leaving a group). The one-way streaming report is the first thing to settle, and it needs both logs from one attempt.

**2. Fix the likely faults in section 9**, smallest first: the decoder that does not come back, the ringer, the mute toggle, the mention sound on old messages, read marks, the held seat that keeps a channel encoding, the relay that ends its viewers' stream. The presence wait and the rule for someone who left a group need a decision first.

**3. Weak points**: the five that cost little were closed on 2026-12-11 (section 9). Friends, the outbox, read marks and saved chats were sealed on 2026-12-11 (the old plain files are deleted at start, not read). Next: the chat rules a changed app can step round.

**4. Take out the old code** listed in section 9, and bring `PLUGIN-FORMAT.md`, `UI-SIZES.md` and `DECENTRALIZED.md` up to the code.

**5. Tests that stay.** Put the rigs in the repository (a `tests/` folder with the scripts that drive a test copy), add a test runner for the page (the leveler, mentions, the link reader, game input and the tunnel's windows are plain functions), and test the app's side of groups and files with two `Social` values in one process, as `aw-transport` already does with two nodes.

**6. What makes it an app other people can install**: the streaming services' registrations (waiting on Chris), an installer and updates, a version and a way forward for saved data (the end of "no backward compatibility" for anything a user would lose), telling the user when settings were reset, TURN over TCP.

**7. Then features**, in the order they were asked for or put off: the fixed canvas with a crop for odd-shaped windows (held), the theme editor's presets and the smaller control heights, buttons for IP cameras and GoPros, text and image sources, the image sequence (`.awis`), group history that members pass on under the group key, the Tabletop's behavior nodes and initiative combat (a plugin's work, planned in its own documents).

### Plans Chris set out on 2026-12-11

Asked for by Chris and recorded here as he described them. None is designed in detail or started; "we'll figure it out later" is his.

**The group server.** A server program that a group can be linked to, run in Docker or any other system for running server apps, on someone's own home server or NAS.

- Linking: through the add-group button, with a new screen that links straight to the server by an IP address, or through a private network or a tunnel service. The app recognizes that the address is an Anchor Watch server.
- A new server is completely empty: only the server software. The first person who connects sets the administrator code and creates the group on it. Managing it from outside the app (SSH or another way) is open.
- It keeps the group's messages and users, privately, on that server.
- It can store the group's files, with limits, like a NAS for the group.
- It manages voice connections. Streams go from the streamer to the server and from the server to every viewer, so everyone has a direct connection to the server and about the same delay, with no passing along between viewers. The relay line stays for redundancy.
- Server settings: a new entry in the group's menu after the icon, name, invite, text channel, voice channel and logs. It sets how large chats can be, how large saved files can be and how they are saved, and permissions (who can download, who can delete old files).
- A file manager with the server settings: older files, pictures in a gallery, backups of old game servers.
- Project repositories as a plugin for the server, with Anchor Watch as the desktop manager for them.
- Added 2026-12-11: one server runs several groups. Each group is its own instance (a shard) on the server, so one server program serves many groups, each with its own messages, members, files and settings.
- Added 2026-12-11: stickers of the group, kept on the server, beside each person's own, in a tab of their own in the sticker picker. The same for sounds: a group sound board beside each person's own.
- Added 2026-12-11: pictures and sounds are sent once and named after that. Stickers and sound buttons already have IDs; the server stores each one once under its ID, and the chat history holds the ID where the picture or sound was used, not another copy. The same picture sent again costs no more storage or upload.

**File transfers.** Asked for: a manifest and chunks, lost chunks handled, a failed download resumed. Built on 2026-12-11 (he said yes): a file's pieces have hashes of their own (`blob-map`), each piece is checked as it arrives and asked for again alone, pieces come from every member who has the file at once and without waiting in batches, a fetch that stops keeps what arrived and carries on at the next try, a piece travels as bytes in the sealed message (base64 once, not twice), and a call drops it to one piece at a time from each member. Added the same day at his word: pausing a download (Save becomes Pause, then Resume), and for the sender a bar for each person downloading under the file's box (their picture, the bar, figures and time left under it). Also added: Cancel beside Pause (what came is thrown away), and for the sender an X at the end of each person's row that stops that person's download (they are refused the file for 30 seconds, then may start again). Not done: carrying on after the app restarts (the partial file is in the folder emptied at start and close), a true rate cap in a call, bytes with no base64 at all (the routes carry JSON), any change to the UDP path itself. Not measured between two homes.

**A Tor plugin (2026-12-11, his idea after asking whether to swap to Tor, IPFS or libp2p).** Not a swap: an optional plugin, so Tor and its license stay out of the app. It would carry text chat, small files and connection setup over Tor (onion addresses), hiding the user's IP address from friends and from the network, and serve as a slow fallback for router pairs that do not connect directly. Not for voice, video, game share or large files: Tor is TCP only, adds a few hundred milliseconds and carries about 1 MB/s or less. Open: how a plugin gets to carry the app's messages (no part kind does that today, and the app is not to be adapted to a plugin), and how a friend learns the other's onion address. libp2p and IPFS were weighed and not taken: they duplicate the identity, DHT, hole punching and checked-piece transfer the app has, need relay or pinning servers for the hard cases, and public IPFS would announce file hashes.

**The ESP32 controller bridge.** A companion app. A member streams a console's picture through a capture card to the group; members send input through game share's controls-only mode; the companion app gets the input and drives each connected ESP32 as one controller on the console.

**Other systems.** Android, macOS, Linux, possibly iOS. iOS allows direct connections while the app is in front; it does not keep them in the background, so reaching a closed app needs Apple's push service and a server to send through; screen capture of other apps and plugins with native programs are not allowed there.

**Own audio and interface.** Icons, interface and sounds made for this app, in place of the general set; open to someone who wants to contribute them.

**App version and updates (2026-12-11).** This build is 1.0 (written `1.0.0`; it was 1.0B, the beta, for an hour, and he set it to 1.0 before the first upload). A beta is written `x.y.0-beta` and shown with a B. "Check for update" on the About page asks `api.github.com/repos/IonRevy/Anchor-Watch/releases/latest` once, when pressed, and compares the release's tag with the build's version (`update.rs`); a newer one is offered as words that open the releases page. The first and only place the app contacts a service by itself; he said yes. Downloading and installing were built on 2026-12-12 at his word: a release carries the program and `<program>.sig` (`aw_plugin::release`: the version and the program's SHA-256, signed with the key plugins are signed with; `npm run sign-release` in `apps/desktop` writes it). The app fetches the signature first, refuses another key or another version before the large download, downloads to `<program>.new` beside itself, checks the hash against the signature, renames itself to `<program>.old` and the new file into its place, and offers a restart; the next start deletes `.old`. A release without both files is still opened as the releases page. A debug build can be pointed at a stand-in server and key (`AW_UPDATE_FROM`, `AW_UPDATE_KEY`); a release build takes GitHub and Anchor Watch's key alone. A release's tag must read as a version (`v1.0`, `1.0`, `1.1B`); a release marked pre-release is not seen by the check.
