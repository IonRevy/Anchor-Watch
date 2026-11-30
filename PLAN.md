# Anchor Watch: design and plan

Rewritten 2026-11-12 to describe the app as it is built. The earlier version of this file was a phase-by-phase roadmap for a host screen and a watch screen joined by a code; that app no longer exists. What is kept from it are the decisions that held and the measurements that shaped them (section 7).

Other documents: `README.md` says how to build, run and use the app, and holds the threat model. `DECENTRALIZED.md` is the design of how friends reach each other with no server in the middle. `TESTING.md` is the two-PC test plan. `UI-SIZES.md` is the sizes and spacing of the window. `SCREENSHARE.md` is research on phone screens as sources (nothing in it is built).

---

## 1. What it is

One window: friends, groups, text chat and voice between PCs, with no server in the middle, and with it a simplified merger of MonaServer, OBS and VLC: capture and encode, stream to friends and to streaming services with low latency, rewind, record and clip.

There is no host and no viewer. Every running Anchor Watch is a **node**, a server and a client at once. It serves its own channels (video sources) to the people allowed to watch them, watches other nodes' channels, and passes on what it watches.

The window, left to right: your picture and your groups; the group's channels, or your chats with friends; the chat or voice channel in the middle; the members. The call widget sits at the bottom left while you are in a voice channel. The **Studio** (scenes, a program, going live on a service, recording) takes the middle of the window when launched. Settings is a window of its own pages; a stream can be popped out into a small window kept above other apps.

## 2. Decisions that held

| Question | Decision | Why |
|---|---|---|
| Platform | Windows 10 2004 or later only | Capture (Windows Graphics Capture, process loopback), encoding (Media Foundation), cryptography (CNG, DPAPI) are all Windows' own. No crypto or codec library of ours to keep patched, except libopus. |
| Language | Rust for everything outside the page | One workspace, no garbage collector in the media path, the `windows` crate for every system API. |
| Window | Tauri 2 with a Svelte 5 and TypeScript page in WebView2 | Small, and the page gets WebCodecs and WebRTC for free. |
| Picture to the page | Encoded H.264 over a Tauri Channel, decoded with WebCodecs and drawn on a canvas | About 2 ms to deliver, hardware decoded, and the same bytes go to the rewind cache. |
| Streams between nodes | WebRTC (str0m, with Windows' own DTLS) on one UDP port | Low latency, congestion control, NAT traversal, and browsers and WHIP servers speak it. |
| Voice | A WebRTC mesh in the page | The WebView's echo cancellation, noise suppression and jitter buffer are better than anything we would write. |
| Video codec | H.264, hardware encoder first, software as fallback | Every card encodes it, every player decodes it, and it can be copied into MP4 without re-encoding. |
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
| `aw-denoise` | Noise suppression for a microphone: the `Suppressor` trait (one 10 ms frame at 48 kHz, in place), RNNoise behind it (nnnoiseless), and `Stream` for packets of any size. An optional DeepFilterNet plugin would bring a `Suppressor` of its own. |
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

### The page (`apps/desktop/src`)

`App.svelte` is the window; `screens/Pop.svelte` is a popped-out stream. State lives in `lib/app.svelte.ts`; `lib/social.ts` and `lib/backend.ts` are the calls to the app; `lib/rtc.ts` is the voice mesh; `lib/decoder.ts` is the WebCodecs player; `lib/theme.ts` is the theme variables and built-in themes; `lib/hotkeys.ts` is the hot key list. Colors, borders, radii and spacing are CSS variables in `app.css` (`--c-*`, `--border`, `--r-*`, `--step`, `--pad-*`, `--gap`), which is what a theme changes.

## 4. How it works

### Identity and sealed messages

A profile is two P-256 keys made on this PC, one to sign and one to agree on secrets, kept in `identity.bin` under DPAPI. The ID (the UID in Settings → Profile) is a hash of both public keys. Every message between two people is sealed for its reader (ECDH, then AES-256-GCM, with sender and reader bound in), stamped with the time, and opens once: a repeat is refused, and so is one more than five minutes from this PC's clock. Each link also agrees a session key that is forgotten after 12 hours, so a stolen key file does not open old traffic. Six safety words per friend, worked out from both sides' keys, show that nobody sits in between.

### Friends and groups

A group's icon is an entry in its log (`Action::SetIcon`): two colors, or a picture's hash, or none; whoever may rename the group may set it, and the latest stands. One costs an event of under 600 bytes of the log's 4096. A picture is a WebP of at most 64×64 and 64 KB, as it is never shown larger (the page cuts a chosen picture square and scales it down to that) kept in `group-icons` and served by hash through the same "blob" request as profile pictures; a member who lacks it asks the member whose copy of the group just came in, or who just came online (`want_group_icons`). Not built: taking an icon away from the page, and the icon beside the group's name in the channel panel and in invites. Not tested: the icon and its picture arriving on a second member's PC.

A friend is added by a **friend code** (twelve characters, one use, one day; the invite waits on the DHT sealed with a key made from the code) or an **invite link** (seven days). A group has text and voice channels (50 at most) and members (200 at most), no owner and no roles.

**Who is in a group** is worked out from its log, `aw-social/src/group.rs`. Every change (the group made, someone added, taken out or leaving, a rename, a channel, a new key) is an event: signed by the member who made it, stamped with their clock, and naming the latest events they had seen. Members keep a copy of the log each and hand each other what the other lacks, in any order and through anyone; an event proves itself, so nothing has to be delivered to a member who is away, and two copies with the same events always give the same members.

- **Order**: an event comes after the events it names. Where that leaves a choice, a longer-standing member's event comes first, then the earlier time, then the smaller ID. An event must be later than what it names, and one stamped more than ten minutes ahead of this PC's clock is not taken yet; a clock alone never decides who is in.
- **Removal wins**: what a removed member signed without having seen their removal is void, and they come back only through an event that has seen it. Two members taking each other out at once: the one who has been in longer stays. Leaving is final in the same way.
- **The group's ID** is the start of the ID of the event that made it, so nobody can make another history for the same group.
- **Keys**: the group has a secret key, named in the log by its fingerprint. Every removal names a new one (the remover makes it; after someone leaves, the longest-standing member around does). The key itself goes from member to member in sealed messages, only to someone the log says is in, and never waits on disk for someone who is away: they ask for it when they next meet a member. Nothing is encrypted with it yet (see section 9).
- **Being out**: a member who was away when they were taken out learns it from the first member their copy reaches for, who shows them the log up to their removal and nothing after. Their app then deletes the group's log, keys and chats, and keeps only the event that took them out. The same when leaving.
- **On disk**: logs and keys are in `groups.bin`, sealed for the Windows account (DPAPI), so a byte changed by another program makes the file fail to open; the events are signed besides.
- **The log is shown** in Group options, View log.

### Reaching friends

In order: the same network (mDNS announcement); the addresses a friend had last time; the address the internet sees for the media port (asked of a STUN server at start); a forwarded port when the user lets friends in (UPnP, PCP or NAT-PMP, TCP and UDP 47800); a signed **address record** that friends pass along and that sits sealed on the DHT under a key only contacts know; a hole punch timed through a friend both sides reach, or through a note in a DHT mailbox; a friend's relay (**Help friends connect**); and, if set, the rendezvous server and its relay. Signaling travels over TCP or inside UDP on the media port, checked the same way.

The app links to each friend once it has reached them and gives them a token for its node in a sealed message; every request to the node must carry it. Reconnecting is **quiet**: one try when something changes (the app starts, the network changes, the PC wakes, a friend's address is learned), never a timer that keeps knocking on a friend who cannot be reached. Messages for a friend who is away wait in the outbox and go when they appear.

### Chat

Files in chats (2026-11-15): the sender's limit is a setting (`net.file_limit`, 1 KB to 64 GB, 100 MB unless changed); the receiver takes whatever a message may claim (`MAX_FILE_CLAIM`, 64 GB). Neither side holds a file in memory: it is staged with `stage_path` (hashed and copied a part at a time) and fetched into its `.part` file piece by piece, hashed on the way (`crypto::Sha256`), with `file-progress` events for the page's bar. Save asks where the copy goes (Windows' Save dialog, `save_file_as`, 2026-11-20): the back end fetches the file and copies it there, so no file is handed to the page to be saved; the box shows how far it is and how fast. Measured between two copies on one PC, debug build: 40 MB in 32 s. Not tested: a file of a gigabyte or more, a file dropped on the window at the new sizes, a download failing half way. The stickers' order is the page's (`aw.stickerOrder`): arranged ones in their order, new ones before them.

Messages are signed, kept in memory while the app runs, and asked of the members online when a channel is opened. A chat can be saved to disk for 10 days up to indefinitely. Files, polls, voice memos, replies, stickers, and `/claude` or `/gpt` with the user's own API key (kept in Windows Credential Manager).

### Voice

Joining a voice channel makes a WebRTC connection to each other person in it, signaled through sealed messages. Each person has a volume of their own (0 to 200%). Mute and deafen are told to the others. **Share Audio** sends one app's sound into the call as a second track: the others see it as a row with a 20-bar waveform (170 Hz to 14 kHz) that is also its volume slider (0 to 200%), and it is turned down while someone speaks by the amount set in Settings → Voice. A call to a friend outside any group works the same way.

The microphone is opened by the page (`microphone.ts`): the call's, the one tested in Settings and the one a voice memo is recorded from. The web view cancels the echo and evens the level; the noise is taken out by `aw-denoise`, built to WebAssembly (`crates/aw-denoise/wasm`, 397 KB, `npm run denoise` builds it into `public/denoise/`) and run in an audio worklet, for which the CSP allows `'wasm-unsafe-eval'` and every audio context a microphone goes into is 48 kHz. The sound comes out 20 ms later (10 ms gathered into frames, 10 ms the suppressor's own). `useSuppressor` puts another in its place, which is where a DeepFilterNet plugin would come in. If it cannot start, the microphone works without it and a message says why.

### Channels

A **channel** is one video source of a node: a monitor, a window, a camera, an external source, or the Studio's program. Up to 8 per node. Sharing in a call makes one per source picked.

Nothing is captured or encoded until someone wants the picture (a viewer, the Studio's preview, an output or a recording), and it stops 10 seconds after the last one leaves. At most five channels are encoded at once. The pipeline is zero-copy on the GPU: the captured texture is converted to NV12 by the video processor (which also scales it), and goes to the hardware encoder as a texture. The Studio's program is a scene instead: its sources are captured on the same device and drawn over one another on a BGRA canvas by `aw-capture`'s `compose` (Direct3D 11 shaders: each layer's effects in passes of their own, then the layer placed, sized and turned), and the canvas is converted and encoded like any picture. The process runs at realtime GPU priority, which is what keeps the frame rate when a game has the card (section 7).

Audio goes out as up to six tracks (microphone, desktop, one per app), each with a name, a level and who hears it: clips only, with its picture, or always.

### Who may see and who may watch

Two checks, both made by the node that owns the channel:

- **See**: a channel shared in a group is listed, with its thumbnail, only for that group's members; one shared in a call with a friend only for that friend. To anyone else it does not exist, and asking for it is answered as for a channel that is not there.
- **Watch**: a channel shared in a voice channel is sent only to the people who are in that voice channel right now. The app tells its node who is in each room every time that changes. A viewer who leaves the voice channel is sent "ended" and cut off by the streamer's own node, whatever their copy of the app does. Someone who asks a moment before their arrival is known waits up to 1.5 seconds for it (four waiters at most), and admission is checked again after the session is set up.

Wrong codes and requests are counted per address and refused past a limit; signaling in flight is capped per address.

### How a stream travels

The streamer sends each channel straight to its first viewer. A member who watches it passes it on, untouched, to up to two others; a new viewer takes it from whoever is nearest the capture. So the streamer's upload carries each channel once, however many watch. When a viewer in the middle stops, those behind them move at once; a viewer whose path keeps failing falls back to the streamer.

A viewer who gets no media for 3 seconds (15 while the picture restarts) rejoins after 0.5, 1, 2, 5, then every 10 seconds; the streamer keeps their seat for 2 minutes and drops a silent viewer after 6 seconds. A network change or a wake from sleep makes the viewer rejoin at once.

### Watching, rewind and clips

Up to six channels are watched side by side. Every frame received goes to the page for decoding and to the rewind cache (the last 30 minutes, 2 GB at most, in about 2-second segments). Pausing or seeking plays from the cache at the pace the frames arrived, and returns to live when it catches up. **Clip** opens the last two minutes: set the in and out points and each track's level, and the export copies the H.264 and remixes the audio to AAC, in a second or two. Clips are kept per group under `Videos\Anchor Clips`.

### Game share

Someone in a call shares one application and lets the people they choose play it from where they are (the gamepad button of the call; `GameSharePicker.svelte`, laid out as the share window is: tabs for Applications, Remote desktop and Controls only, cards with pictures, a tray of what is chosen; `lib/gameShare.svelte.ts`, `game.rs`). People play with the keyboard and mouse, or, when the host asks for them, with controllers.

- **The picture** is an ordinary share of the application's window, the only one: starting a game share ends whatever else was shared, at the size, frame rate and bitrate chosen in its window (the Custom preset). Viewers take it straight from the host (`dedicated`), never by way of another viewer. **Controls only** shares nothing and changes nothing shared: for a game whose picture comes some other way (a capture card), with the input going to whatever is in front on the host's PC.
- **What the host says** of the share (which stream it is, what to play with, whose input is on, whether input waits) goes to everyone in the call on the call's own connections, on a reliable channel (`game`, `rtc.ts`), and again whenever it changes. Nobody's input is on until the host switches it on in the game share widget, which is the app's widget (`WidgetFrame`) as a plugin's is, with a layout of the app's own; everyone else sees it and can press nothing.
- **Input** is taken on the viewer's PC while the stream is full screen and the pointer is locked to it (`lib/gameInput.ts`), and goes to the host on a second channel (`input`) that never sends a lost packet again and never holds one back for another. Each packet therefore carries more than itself: the mouse's movement and the wheel as totals since the viewer began, and the newest sixteen presses, numbered, so the host works out what is new to it and a lost packet is made up for by the next. A press is sent the moment it happens, moves at most every 4 ms, and a packet every 100 ms says the viewer is still there.
- **On the host** the page passes each packet to the back end in one call, and `game.rs` hands it to Windows (`SendInput`: keys by scan code, the mouse as movement, as a second keyboard and mouse would). It lets in only people the host switched on; with an application chosen, only while that application is in front, and it keeps the pointer inside its window; never the Windows keys. A key several people hold stays down until the last lets go, and everything a person holds is let go when they are switched off, go quiet for 0.7 s, leave full screen, or the share ends. Nothing slow is done with the share locked: the application's window is looked for by the watching thread with the share unlocked (once a second, and at once when it is gone), and input only asks Windows what is in front. None of the share's commands runs on the app's main thread, and `aw_capture::capture::windows` passes over this app's own windows before asking anything of them: asking a window of one's own process for its title waits for that window's thread, and when that thread was waiting for the share, the app stopped answering for good (the hang of 2026-11-18).
- **Remote desktop** is the same with the host's screens in the application's place (the window's second tab, which says in the user's words who to use it with): one or more screens, each its own stream, and the people switched on control the PC through them. Nothing is locked: where the viewer's pointer is over a screen's picture is where the host's pointer goes on that screen (each packet says where it is now, as a share of the picture and the channel it is on; `game.rs` turns that into a place on the desktop, on the screen that channel shows), the click that takes control is not passed on, and what is typed goes to whatever is in front, the Windows keys too. There is no application to keep it to, so it is the whole PC.
- **Controllers**: with Xbox or PlayStation controllers asked for, the viewer's page reads their controller instead (the Gamepad API's standard layout, every 4 ms, while the stream is full screen and the window has the focus) and every packet carries all of it, so nothing has to be made up for; their keyboard and mouse stay theirs. On the host each person switched on who holds a controller is one on the host's PC, up to four: the kind the host chose whatever they hold (emulate), or the kind they hold (pass through), or all of them one controller together (any button anyone holds, each stick as far as whoever pushes it most), for a game that takes only one. A controller is at rest while its person is quiet or the game is not in front, and goes when they are switched off. Windows has no way to make a controller without a driver, so the app does not: it starts the program of a plugin part with the role `game.controller` and tells it which controllers there are and how each stands (`aw_plugin::controller`, PLUGIN-FORMAT.md). `Plugins/Virtual Controllers` is that plugin, for the ViGEmBus driver. Nothing goes back to the person playing (no rumble).

### The Studio

A plugin (Settings → System → Plugins), off until switched on. Scenes, each a list of video sources layered with the first on top, every one moved, sized and turned on the canvas (the preview) and given effects (color, sharpness, crop, mask, chroma key, levels, a color table, grayscale, blur, pixelate, vignette, drop shadow, outline, glow, and the looks CRT, old film, glitch, ASCII and dots), each of which can be kept to an area of the picture; the scene picked is the one on the program. The page keeps the scenes and hands the one on the program to the back end (`scene`), which draws it (`pipeline/scene`, on `aw-canvas`): a change is picked up between two pictures, and a source new to the scene is opened on a thread of its own. A scene picked to go on next is handed over too: its sources are opened beside the program's and it is drawn small on request for the page to show, so switching to it reopens nothing. The Studio's sound is its own (`studio_audio`): audio sources with a volume, a mute and effects (gain, noise gate, noise suppression, compressor, limiter, equalizer, high-pass; `aw-mixer`'s `effects`; and for the Desktop "Leave out apps", which takes the apps that are sources of their own, and any others picked, out of it: Windows leaves only one app out of a capture, so the Desktop is then each playing app captured on its own and mixed, `pipeline/audio.rs` `capture_all_but`), each in any of six tracks; streaming sends one track, a recording keeps the chosen ones apart. Voice shares and the Studio share the mute button and nothing else. An audio mixer whose bars are level and volume in one, **Go Live** to Twitch, YouTube, Kick or a custom server over WHIP, RTMP or SRT, and recording (continuous, or a replay buffer of 1 to 30 minutes). The program is encoded as Settings → Studio says (canvas, scaler, encoder, rate control, keyframe interval), separately from the share quality. An output that drops is retried with a backoff; one that is refused stops and says why.

Several outputs at once: `StudioConfig.targets` holds the services; `start_outputs` starts an `Output` for each target that is on (four at most), the outlet hands every encoded picture to all of them, and one `OutputAudio` encodes the streaming track once per codec (AAC for RTMP and SRT, Opus for WHIP) for all. Each output keeps its own retry and refusal. Measured against the repo's own sinks: an RTMP and an SRT server each got the same 1261 pictures and 1023 audio frames from one encode, while a wrong key and a dead address failed and retried on their own. `Encode` has `profile` (through `Tuning.profile` to the encoder's output type) and `b_frames`. The record button's mode (`continuous` or `cached`) is the page's choice, kept in `aw.studio.recordMode` and handed to `start_recording`.

The program's two pictures (`pipeline/video.rs`, `ProgramHooks`): the preview is the canvas through a converter and an encoder of its own (`VideoEvent::Preview`), at the size and rate set under it (`studio.preview`; half size at 30 unless changed), and only when the canvas was drawn anew. The program's own encoder gets pictures only while `taken` says something takes them (an output, a recording, a viewer, a look). A change of encode with the same encoder chosen makes only the encoder again (`reencode`, `Parts::retune`); another encoder or canvas restarts the pipeline. The program counts as two of the five encodes at once. Measured, a debug copy with one 1440p screen: the Studio open took 15% of a core in the app and about 72% in the web view; now 7.5% and 18% at the default (10% and 30% in a second run), 3.4% and 4.4% with the preview hidden. Much of the web view's share was not the preview but the audio level bars gliding to each level, which had the window drawn at the screen's rate; they are set, not glided, now. Live with the preview hidden: 1252 pictures of 1920×1080 in 20.9 s at a local server. A recording beside a half-size preview at 30: 477 pictures in 7.9 s.

The call panel (`CallWidget`) is shown in a call and whenever the Studio is open, and comes and goes with a slide from the bottom. In the Studio the left panel is at least 324 px wide (the channel panel's narrowest plus the groups' column), so the call panel's buttons always fit. The clip studio's timeline (`ClipStudio.svelte`, shared by the Studio and watched streams) shows a window of the recording, from two minutes up to all of it in doublings; the back end's playback already reached the whole recording.

The canvas is drawn with wgpu, which has no Direct3D 11 back end, while capture, cameras, decoders and the encoders are all Direct3D 11. So on Windows there are two devices on the one card, and what crosses between them is shared, not copied: every source has a texture made on the Direct3D 11 device and opened on the Direct3D 12 one (the frame is copied into it, as it was copied into the old compositor's own), and the canvas is such a texture too. Two fences keep the order on the card, with no waiting on the processor: Direct3D 12 does not draw before Direct3D 11's copies are done, and Direct3D 11 does not read the canvas before it is drawn. A picture in a format that cannot be copied into BGRA (a camera's, with no alpha) is drawn in by a few lines of Direct3D 11 shader, the only ones left. wgpu unloads Direct3D 12 with the last of its own things, so the compositor lets go of its fences and its device first.

A layer's effects (`aw-canvas`'s `canvas/effects.rs`) go through three working pictures: each effect reads the picture as the one before left it and draws into one that is free, and one made of several draws (a blur is five or six, a wide one worked out on a smaller copy) goes back and forth between the two that are. An effect kept to an area (`Effect::Within`, made from the `area` an effect carries on the page) leaves the picture before it alone, so the two are put together through the area's shape into the third. A shadow, a glow and an outline are drawn outside the picture: it gets a margin for them, the working pictures are made that much larger, and the margin is left out when the layer is placed, so its place stays the place of the picture itself. A shader is compiled into a pipeline when first drawn with (there are 22), not at the start. Effects that move (CRT, old film, glitch) get the time since the canvas was made, and a layer that has one is drawn every picture though its source did not change. A color table is read on the page (`studioLooks.ts`: a `.cube` file, or a picture of the squares) and kept by the back end as squares side by side (`save_table`); an ASCII effect's characters are drawn on the page in a row, thinnest first, and kept as a mask picture.

Scene transitions (`transition`, drawn by `aw-canvas`'s `canvas/transition`): the page says when another scene was put on the program (`set_program_scene`'s `switched`); the pipeline keeps the leaving scene's sources open and asks `stage` what is on the canvas at each moment: the new scene over the old at a growing strength, a color over one then the other, or a cover picture over a cut. Whatever goes over the scene is drawn in the same send to the card as the scene, so the fences between the two devices still hold. A cover is read on a thread of its own: an image once (Windows' image codecs), a video picture by picture with `aw_file::FileReader`, its first picture read ahead so playing starts at once. Measured: 59.9 pictures a second through 3-second fades, color fades and covers between two scenes of a 1440p screen.

A camera's own controls are not a canvas effect (`aw-file`'s `camera::controls`: `IAMVideoProcAmp` and `IAMCameraControl`, asked of the camera's media source). Every open camera's controls are kept by camera id, so any thread can list and set them; the app saves what the user set by camera (`camera.controls` in the settings) and tells `aw-file`, which sets it whenever that camera is opened. The Studio shows them as the fixed "Camera" entry of a camera source's effects (`CameraSettings.svelte`).

### Streaming services (`aw-services`, `services.rs`)

The user signs in to Twitch, YouTube and Kick in Settings → Studio → Connections; the app is registered with each service once (`clients.rs`: an ID for Twitch, an ID and a secret that is none for Google, an ID and a secret Kick insists on) and there is no server of ours. A sign-in is a refresh token in Credential Manager with whose account it is; the access token lives in memory and is renewed five minutes early, one renewal at a time, the new refresh token saved before the access token is used (Twitch's are spent in one use). A service that is down signs nobody out; one that refuses the token does.

`Hub` holds the three accounts, a reader thread per signed-in service, and the bus every `StreamEvent` goes out on (the page as `stream-event`, plugins' automations, later the totals). Readers start when the Studio opens or a stream starts, never at launch, and come back with waits of 2 to 30 seconds. Twitch: the EventSub WebSocket (`aw-transport`'s `ws.rs`, our own RFC 6455 client over the system's TLS), subscribed to within its ten seconds; a kind the sign-in has no leave for is left out and the rest work. YouTube: the Data API asked for chat only while a broadcast is on, every 10 seconds at least and up to 30 when quiet, because all users share one daily allowance (5 units an ask, 20 a message sent; 30 sends a day); a used-up allowance stops the reader until it is renewed. Kick: its official API for who, sending and the stream key; its site's public Pusher socket for reading, since its official events are web hooks.

Going live sends only the ids of the places switched on (`start_outputs`); a service's address and key are asked of it then, as the account, and never saved. A custom server keeps its address and saved key. Sending chat (`Hub::send_chat`) is the one way out for the chat box and plugins alike: one line, 500 characters (200 on YouTube), a burst and a repeat within 30 seconds held back, and the message put back on the bus marked `own`.

The totals (`aw-services`' `totals.rs`, kept as `studio.totals`): subscribers by service (asked of Twitch and Kick when their reader connects, counted on YouTube), and since the last reset new subscribers, follows and money by unit, never added across units.

A plugin's own picture in a scene is a `source` part (`SourceRef::Helper`): a see-through picture the size the part says (`Open::Blank`, `Compositor::upload_see_through`) with the part's helper as the layer's first effect, so it rides the helper effects' sharing of pictures and fence unchanged. What a source's helper writes has its colors multiplied by its alpha (`PluginHelper::premultiplied`, undone in `take()` of `shaders.wgsl`). The canvas is drawn again for a source only while its helper says it is animating. Helpers of plugins with `stream_events` are told events, totals, and where each emote's picture is once the app has fetched it (`plugins::feed_*`). The Studio Elements plugin is seven such parts and one Direct2D helper.

Plugins plug in through the role `studio.automation` (`automation.rs`, `aw-wasm`'s `automation.rs`): a WebAssembly module told the events, which may ask for a chat message or a Studio change. The app judges each ask against the plugin's permissions; Studio changes go to the page as `studio-act`, because the page owns the scenes, and are answered with `studio_act_done`. A plugin's list of rows (`[[plugin.list]]`, `aw-plugin`'s `list.rs`) is how the Chat Bot plugin's commands are declared and drawn.

### External sources

RTMP and SRT servers the user starts, each with a key of its own; IP cameras by link and GoPros in the back end. A source already in 8-bit 4:2:0 H.264 with no B-frames is passed through without decoding; anything else is decoded and encoded again.

### The rest

Key binds (`hotkeys.svelte.ts`): nine binds, each a combination written by where the keys are on the keyboard ("Ctrl+Shift+M"), or the modifiers held with 1 to 9; what the user changed is kept in the web view's storage (`aw.hotkeys`).

Reset (`reset.rs`): `preferences` clears the settings, saved encoder settings and audio tracks in the database (`aw-db`'s `reset_preferences`; the name and the list of clips stay), the `themes` folder and the web view's storage; `all` empties both data folders and forgets the /claude and /gpt keys. A custom server's stream key is a setting and goes with either; the streaming services' sign-ins (`AnchorWatch/service/<service>` in Credential Manager) go with `all` only. Neither has been run end to end in a test: they reach the real Credential Manager.

The rendezvous server stays: unset by default, and when set it is how viewers outside the network join a stream by its code.

The data folders are named after the app (`folders.rs`): `%APPDATA%\Anchor Watch` and `%LOCALAPPDATA%\Anchor Watch`, the web view's storage in the second (`WEBVIEW2_USER_DATA_FOLDER`, set before any window exists). Tauri's own folders, named after the identifier, are not used. Data in the folders of the old name is not moved by the app.

A dropdown's list is drawn by the web view from the app's styles (`appearance: base-select` in `app.css`, the look of `Menu.svelte`), not by Windows.

No element has a `title`: nothing shows a popup when pointed at. A control that is only a glyph has an `aria-label`.

- **Sound board**: buttons are Ogg Opus bites, played for everyone in the group; friends' bites are fetched ahead. Names can be hidden in the call's board, where buttons are square and the icon fills the space. A friend's button can be copied (their PC is asked, and gives one copy every 10 seconds); one button can be the intro, played on joining a voice channel; a sound stops when whoever played it leaves the voice channel.
- **Copying a picture** from the chat (the message's menu, or Copy in the full-screen view) is done by the back end (`clipboard.rs`): the page hands over the pixels and a PNG, and the clipboard gets a bitmap (see-through parts on white) and the PNG. The page's own clipboard needs the window's focus and failed silently without it.
- **The app's widgets**: the game share's and the tunnel's (`components/widget/GameShareWidget.svelte`, `TunnelWidget.svelte`) are the app's widget with layouts of the app's own. Both say how far away people are (the connection's own round-trip time, `roundTrip` in `rtc.ts`, asked every 2 s). The tunnel's lists who is connected with a kick button (a kicked guest is not let back in until the tunnel is shared anew); a guest sees the host and Leave. A list in any widget shows 20 rows and an arrow for the rest, and no widget is taller than the panel it floats over: its list scrolls, with no bar (`WidgetLayer` gives the room as `--widget-room`).
- **What a member shows** (in a call or not, muted, the tunnel offered) is a state, not a message: each contact who is online and has not taken the current one is told on every tick until they answer (`tell_presence` in `social.rs`), and afresh after a hello. Before, a change was sent once, and whoever missed it kept showing the old state. In a call, someone the call is still connected to stays in it while their online state flickers (`app.inVoice`), and each call connection names itself in its signals (`link`), so when one side starts over the other does too instead of each waiting for the other (`Link.isAnother`).
- **Evening out voices** (`public/leveler.js`, an audio worklet written for the app, no outside code): each person's voice in a call goes stream -> leveler -> the listener's volume for them -> a limiter. The leveler measures 10 ms frames, tells speech from the room by a noise floor it learns, and moves an automatic gain (5% to 500%) only while the person speaks until their speech sits at -23 dB, then holds; it never raises their room noise above -50 dB. It sees only the stream, so the volume after it changes nothing in it. The gain is kept per person (`aw.voice` `levels`) and taken up again in the next call. Shared app audio is not evened out. Off with **Auto adjust voice levels** at the bottom of Settings → Voice: every level goes back to 100% and the kept ones are forgotten. The target and the timings are first values, to be tuned by ear.
- **Links in chat**: a web address in a message is a link (`LinkedText.svelte`); a click has the back end open it in the user's browser, `http` and `https` only (`open_chat_link`).
- **A message's files** (`aw-social/src/chat.rs`, `Body::Files`): 1 to 10 files and a note that may be empty. The page hands each file to the back end as it is added to the message (`stage_chat_file`, `stage_chat_path`; picked, dropped, or pasted from the clipboard) and names them by hash on Send; one taken off again is let go (`unstage_chat_file`). Pictures in quick succession: 10 within 30 seconds per person per room (`ChatStore::picture_wait`), refused when sending and held back when shown (`ChatView`).
- **One download every 10 seconds per person** (`aw-proto/src/limit.rs`): a copy of a sound button, and a file from a chat that is fetched on request (Save). The sending PC refuses a second inside the 10 seconds and the asking PC does not send it. What plays or shows by itself is not counted: voice memos, pictures under 8 MB, profile pictures, and a sound button fetched to be played.
- **Stickers**: small WebP pictures, sent in chat and used as button icons.
- **Profile picture and header**: the page scales a chosen picture down (never up) and saves it as WebP: the picture cut square, 256 x 256 at most; the header whole, 1028 x 1028 at most. Friends get the hash with your presence and fetch the file once; the header is the background of the card they see. The app checks format and size again on both ends.
- **Tunnel**: a TCP or UDP port of a game server on this PC, reached by group members at `localhost` on theirs, carried over the encrypted link. Each connection has its own writer and its own window (1 MB may be on its way and not yet written at the other end; the reader of a connection waits for credit before it reads on), so a server that sends faster than the link carries, or a game that is slow to read, slows its own connection down and nothing is dropped, and one slow player cannot stall the rest. The page hands the frames it gets to the back end one call at a time, in order: calls made side by side overtook one another, which a game sees as a broken connection (Minecraft: "incorrect header check"). Members join by address (`localhost:<port>`); the tunnel carries connections to that one port, not the broadcasts games use to find servers on a local network.
- **Themes**: every color, font, border, radius and spacing variable can be changed; six built-in themes (Rosé Pine is the default); themes are saved to a folder, imported and exported as small JSON files that hold only what differs from the default.
- **Reset**: Delete All Data and Reset App each ask for the user's name, then leave a note and restart; the wipe happens at the next start, before anything is opened, and is refused while a second copy of the app is open. Clips are never deleted.

## 5. Data on this PC

| Where | What |
|---|---|
| `%APPDATA%\Anchor Watch\identity.bin` | The two keys, under DPAPI. |
| `…\social.json`, `…\outbox.json` | Friends, invites; messages waiting for a friend. |
| `…\groups.bin` | The groups: their logs and keys, sealed for this Windows account. |
| `…\anchor-watch.db` | Settings (custom servers' stream keys among them), encoder profiles, audio tracks, the clip list. |
| `…\chats\` | Chats the user chose to save. |
| `…\sounds\`, `…\sounds\friends\`, `…\stickers\`, `…\themes\` | Sound bites, friends' bites, stickers, saved themes. |
| `…\profile\`, `…\header\`, `…\avatars\`, `…\headers\` | Your profile picture and header, and your contacts'. |
| `…\profiles\<n>\` | A second copy of the app open at the same time is another person, with its own keys and friends. |
| `…\crash.log` | Startup errors and panics; a fault outside Rust, with its code and module; the window's thread not answering for 15 s; and, at the next start, that the run before did not close itself (`crash.rs`). |
| `…\running.txt` | While the app runs: when it started, when it was last alive, the memory it held. Removed when the app closes itself. |
| `%LOCALAPPDATA%\Anchor Watch\cache` | The rewind cache. |
| `Videos\Anchor Clips\` | Clips and recordings. |
| Windows Credential Manager | LLM API keys; the streaming services' sign-ins (a refresh token and whose account it is, one entry a service). |

## 6. Rules of the project

- **No backward compatibility.** The app is in alpha. A file or a message in another format is not converted: the database is moved aside as `.old` and made fresh, a field that is missing is an error, and a node with another `PROTOCOL_VERSION` (now 2) is refused. Old code, old names and old formats are removed when found, not kept behind a switch.
- **No hosted service.** Nothing the app needs may depend on a server someone has to run. Changes to how nodes reach each other are agreed before they are made.
- **Quiet reconnect.** No periodic retries toward a friend who cannot be reached.
- **Checks belong to the node that owns the thing.** What a page or another copy of the app does is never trusted to hide a channel or end a stream.
- **Everything that comes in has a cap.** Counts, sizes, waiters, queues and time all have limits, listed in section 8.
- **UI**: sizes and colors come from the variables in `app.css`; the spelling is "color".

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
| What the card's encoder costs by setting (2026-11-24, `aw-encode` example `encode_cost`, made-up pictures, NVENC through Media Foundation, Sunshine holding one session beside it) | 1080p60: 20% of the encoder whether the picture changes or not, 2% at four pictures a second. "Quality or speed" at its fastest with one reference picture: 16 to 18%; at its best-pictures end: 37%. Entropy coding off and a two-picture buffer change nothing. 1366 by 1024 at 60: 13 to 15%, where Sunshine (NVENC directly) takes 6 to 7% for the same size. 1440p60: 29 to 32%. Windows Graphics Capture on Windows 10 hands over 60 pictures a second of a window nothing moves in; Desktop Duplication only what changed (24 a second of a screen playing a film). | Shares use the fastest setting and one reference picture (`Tuning::live`). A share sends only pictures that are new, then repeats the last at the full rate for half a second and four times a second after (`STILL_AFTER`, `STILL_REPEAT`); the Studio's program keeps a steady rate. With Windows Graphics Capture on Windows 10 nothing is saved until pictures are compared on the card. The rest of the gap to Sunshine is the encoder's interface: not closed here. |
| NVENC through NVIDIA's own interface against through Media Foundation (2026-11-24, the same example with `program=`, the NVENC plugin's program, alternating runs of nine seconds, nothing else encoding) | The share of the card's encoder depends on how fast the card's clocks run as much as on the encoder: the same 1080p60 stream through Media Foundation took 10.5% with the card at full speed (1110 MHz) and 22% at idle speed (450 MHz). So the row above, and the comparison with Sunshine's 6 to 7% in it, hold only for the moment they were measured in. At idle speed, 60 pictures a second: 1080p unchanged 22 to 23% through Media Foundation, 15 to 18% through the plugin; 1366 by 1024 always changing 21 to 22% against 17 to 18%. A picture is in the encoder 7 to 8 ms either way. | Encoders are a place for plugins (role `video.h264-encoder`, `Plugins/PLUGIN-FORMAT.md`): the NVENC plugin (`Plugins/NVENC`) encodes every hardware stream on an NVIDIA card while it is on, a program for each stream, and Media Foundation takes over a stream whose program refuses or stops. Compare figures only from alternating runs. |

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
| Copies of the app open at once | 8 |

## 9. What is not done

**Not verified**

- The streaming services' sign-in (2026-11-19) has not met a real service: the app's registrations (`aw-services`' `clients.rs`) are still empty, so every sign-in says this build cannot sign in yet. Checked instead: each flow, renewal, a whole Twitch run (sign in, events, send, stream key, sign out) and the event readers' parsing against stand-in servers in `aw-services`' tests; the EventSub socket's welcome from Twitch itself (`ws.rs`, ignored test); the live chat, emote pictures and the Chat Bot plugin in the real app with made-up events. The Studio Elements helper was tried in steps (hello and open, one frame, many; no display driver errors in the System log) on the real compositor (`examples/source_canvas.rs`) and then in the app. Not checked anywhere: the elements in a recording or a live stream, on a second graphics card, or at 4K; YouTube's and Kick's requests against the real APIs (written from their documentation), Kick's socket event names for subscriptions, gifts and Kicks, going live with a key fetched from a service, and Keychain on a Mac (the sign-ins have no store there yet).

- Nothing in the last rounds of changes has been tried between the two test PCs. The checks are the unit tests, the type check, and a run of the real app alone on one PC.
- The call's noise suppression has not been heard by a second person: it was checked with noise through the worklet in the real app (down 50 dB), a voice memo, the mic test and a voice channel joined alone. Echo cancellation stays the web view's (WebRTC's AEC3, which already hears what the app plays; sonora's is a Rust port of the same and would need that sound fed to it by us, so it was not taken).
- The new video effects were looked at on a captured screen in the real app (and hold 60 pictures a second with CRT, a shadow and a blur on a 1440p screen); none was judged on a camera's picture, and a real `.cube` file was not tried (the reader is tested only through a table made in the test). A camera's controls were tried only with a Logitech BRIO (12 controls), in a dark room: not a camera with none, nor a call share's camera.
- Transitions were read from the preview in the real app with a generated test video; not tried: real stinger files, a recording or a live stream of a transition, the file dialog itself.
- From the round of 2026-11-14 (settings, several services, layout): not tried were four live outputs all succeeding at once, WHIP as a custom server, a real service, the recording defaults on a real recording, a 30-minute recording in the clip studio's timeline, the viewers' clip studio with the new timeline, and Reset App and Delete All Data end to end.
- One-way streaming: PC B could not watch PC A. The fix waits on both PCs' logs from the same attempt.
- The hole punch, IPv6, and a friend's relay have not been measured between real networks (`TESTING.md` scenarios 4, 5 and 8).
- External sources have been tested only against the app's own RTMP and SRT output and synthetic streams, never a real camera or GoPro.

**Not built**

- Remote game controls (the button is in the call widget).
- An effect's area is set with sliders; dragging it on the picture is not built. A mask or an area after a shadow, glow or outline counts the margin they added as part of the picture.
- Outline-free capture, not tested: turned monitors, losing and remaking the duplication, a window across two monitors, the check for windows being minimized, Windows 11's own switch (OBS asks `GraphicsCaptureAccess` for borderless capture first; we do not). Its known limits: a full-screen game that is not in front is printed, because the taskbar covers it; shadows of neighbouring windows can show in a cut-out picture; a window made see-through by DWM glass would show what is behind it; a separate graphics device (a voice share, thumbnails) duplicates the screen again.
- A video cover's see-through parts (Windows' decoders give none; a stinger with a see-through lead-in needs a decoder of our own, such as FFmpeg) and its sound.
- More of the Studio: more transitions (gl-transitions), text and image sources, a web page as a source, and more effects (pixi-filters and gl-transitions are MIT and already have WGSL, which the canvas now takes as it is; GPUImage is BSD).
- The app on a Mac and on Linux. The canvas is ready for it (`aw-canvas` draws on Metal and Vulkan as it does on Direct3D 12); capture, the encoders and decoders, cameras and audio are all Windows' own and have no counterpart yet.
- A fixed canvas with a crop for shared windows (a window of an odd shape is encoded at its own size today, which some hardware encoders refuse): the plan is a 16:9 canvas with the window in the middle and the crop sent in the stream itself, as an SEI message with every keyframe and whenever it changes.
- Key binds for keys handled inside the chat, the stream timeline, the Clip Studio and the Studio, and push-to-talk (the nine binds the app's central handler acts on can be changed).
- B-frames above 0: they need a decode time and a display time carried from the encoder through the RTMP and SRT muxers, the MP4 writer, the cache and the preview.
- Showing the program's own stream as the preview when it is live at full size and rate (two encodes of one picture then). Not tested: recording with the preview hidden, the preview's encoder falling back to software, and a call share since the pipeline's loop was rewritten for the two pictures.
- Buttons for IP cameras, GoPro discovery and forcing a re-encode: the back end has them, the window does not.
- TURN over TCP, so a network that blocks UDP out cannot use a relay.
- Custom CSS in themes (asked about, put off).
- Phone screens as sources (`SCREENSHARE.md`).
- An installer and updates (bundling is switched off in `tauri.conf.json`; the build is a single exe).

**Known and left**

- The Studio needs a graphics card with a Direct3D 12 driver (cards from about 2012 on have one): its canvas is drawn with wgpu, which has no Direct3D 11 back end. On a card without one the Studio's program does not start and says so. Shares in a call do not use the canvas and need only Direct3D 11.
- Share Audio for an app that has both native sound and a web view gives only the web view's sound.
- Sound buttons are heard by every friend online, in the voice channel or not; only their stopping follows the channel.
- A camera's first picture takes the camera itself about a second (1.2 s for the test PC's Logitech BRIO). The rest of a start was cut from 9 s to 0.4 s by leaving Media Foundation's hardware transforms off for cameras; the start's steps are logged (`camera:` and `video:` lines).
- The group key is made, changed on every removal, handed on and stored sealed, but nothing is encrypted with it yet. Membership is enforced by the log. The natural next use is chat history that members pass on.
- Groups have no single "now": a member who has been away and someone who was removed meanwhile still treat each other as members until one of them meets a member who knows.
- A long-standing member running a changed app can contest being removed by a newer member, by signing a removal of their own as if at the same moment (the longer-standing one stays). A newer member cannot do this to a longer-standing one.
- A group's log holds 4096 events; a member who fills it stops further changes. There is no per-member limit and no way to shorten a log yet.

## 10. Risks

| Risk | What is done about it |
|---|---|
| A driver update changes how many encoder sessions work, or how realtime priority behaves | The cap of five and the software encoder as fallback; the measurements in section 7 are the ones to repeat. |
| Two friends both behind routers that give every destination a new port | A friend's relay, or the optional rendezvous relay. Without either, they cannot connect. |
| The DHT is slow, blocked, or its public nodes change | It is one way of several; the switch in Settings → System → Network turns it off, and an invite link is then used in place of a friend code. |
| A relaying friend's upload is used up | A cap (8 Mbit/s unless changed), shown live, and a switch. |
| Clock difference of more than five minutes between two PCs | Their messages are refused; the app says so. |
| No outside audit, no fuzzing campaign | The parsers have tests that feed them garbage; the threat model in `README.md` says what is and is not protected. |
| No backward compatibility | Right for alpha. Before the first release to people who are not testers, saved data needs a version and a way forward. |
| WebView2 changes its audio pipeline | Voice depends on it; the 90 ms figure in section 7 is the one to watch. |

## 11. MonaServer2

`MonaServer2-master/` is the upstream source, kept to read: its RTMP, SRT and MPEG-TS code was the reference for ours. Nothing is built from it and nothing links to it.
