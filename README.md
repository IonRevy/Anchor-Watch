# Anchor Watch

**A decentralized, privacy-first social app: peer-to-peer, end-to-end encrypted, with no servers and no account.**

Anchor Watch is a place to hang out with your friends. Chat in private or in groups, hop in a voice call, share your screen, send files and go live, all in groups you make yourselves. It is serverless: there is no company server in the middle and nothing to sign up for. Your messages, your friends list and your files live on your own PC, and they travel straight from your PC to your friends' PCs, encrypted end to end so that only they can read them. It is free and open source, for Windows.

![The main window: groups on the left, channels, the chat, and who is here](docs/screenshots/start-main-window.png)

**Version 1.0.1, for Windows 10 and 11.** Grab the program (`Anchor.Watch.exe`) from the [releases page](https://github.com/IonRevy/Anchor-Watch/releases) and run it. That is all: no installer, no account.

| Read | What it is |
| --- | --- |
| **[The website](https://ionrevy.github.io/Anchor-Watch/)** | The short version, with the download. |
| **[The tour](docs/tour.md)** | Every part of the app with pictures, from adding a friend to going live. |
| **[Plugins, widgets, themes and patterns](docs/tour-plugins.md)** | What plugins can do, how they are made, and examples in action. |
| **[Technical reference](docs/reference.md)** | Building the app, how each part is used in detail, and the threat model. |
| **[How it works inside](docs/README.md)** | The technical chapters, one per system. |

## What makes it different

- **No sign-up.** No email, no phone number, no password. Open the app and you are in. Behind the scenes you are two P-256 key pairs that your PC makes on first start, one to sign and one to agree on secrets, and your ID is a hash of them. You share a short friend code with the people you want to talk to.
- **Your stuff stays yours.** Your messages, friends and files live on your PC and your friends' PCs, and nowhere else. Connections are peer-to-peer, so no server stores or passes them along.
- **Private by design.** Everything between friends is end-to-end encrypted and signed, so only the people you sent it to can read it: a secret agreed with ECDH, AES-256-GCM, and a fresh key for every session that is forgotten when the session ends.
- **You are in control.** Nobody can push a file, a plugin or an app onto your PC. A message carries only a file's name, size and SHA-256 fingerprint; the bytes move when you ask for them.
- **Leave no trace.** Chats disappear when you close the app unless you choose to keep one, and one button wipes everything the app keeps on your PC. The app has no telemetry and contacts nobody by itself.
- **Light.** One program of about 52 MB with no installer, built in Rust. Idle with its window open it holds about 120 MB of memory and under 1% of one processor core (measured on one Windows 10 PC, version 1.0).

Having no server has a price, and I would rather tell you up front: a message reaches a friend when both of you are online, and your PC is the only copy of your chats.

## How it works with no server

<details>
<summary><b>How friends are found and reached</b></summary>

- **Finding a friend.** A friend code is twelve characters (60 random bits), good once and for a day. The invite behind it waits on the BitTorrent DHT, sealed with a key derived from the code by 300,000 rounds of PBKDF2, so only someone holding the code can find it and read it. Invite links last 7 days and can be revoked.
- **Finding each other again.** On one network, PCs announce themselves over mDNS. Across the internet, each PC asks a STUN server for the address the internet sees and publishes it on the DHT as a signed record, encrypted with a key only your friends and group members hold.
- **Getting through routers.** Two PCs send to each other over UDP at the same moment (a hole punch), set up by a word passed through a mutual friend or a sealed note on the DHT. Most router pairs need no port forwarding; the app can also ask a router to forward a port (UPnP, PCP or NAT-PMP), and a friend can switch on a relay for their groups when two routers refuse.
- **Staying quiet.** The app tries each friend once when it starts or the network changes. It does not keep knocking on a friend who cannot be reached.
- **Groups without an owner.** A group is a log of signed events that every member's PC holds and checks. There are no owners or roles, and a member who was taken out cannot return with an old invite.

</details>

More: [the threat model](docs/reference.md#threat-model), [how it works inside](docs/README.md).

## Everything you need to hang out

### Friends and groups

Add a friend with a twelve-character code or a link, and you are talking in seconds. Make a group for your crew with text and voice channels. Nobody owns it: there are no owners or roles, and every member's PC holds a signed copy of the group.

<details>
<summary><b>Technical details: codes, safety words and your node</b></summary>

- **Friend codes** work once and for a day; **invite links** work for 7 days and can be revoked.
- **Safety words**: six words on a friend's card, derived from both sides' keys. Compare them once to know nobody sits in between.
- **Your node** answers a friend's requests (status, thumbnails, a stream) only with a token it handed that friend inside a sealed message. Being reachable from the internet is off by default.

</details>

![Your panel: friends, a waiting request, and the code and link buttons](docs/screenshots/friends-profile-panel.png)

More: [adding friends](docs/tour.md#2-adding-friends), [groups](docs/tour.md#3-groups).

### Chat and files

Send messages, pictures, polls, stickers and voice messages, in a group or one to one. Share files of any kind: they come in 256 KB pieces from every member who has the file, each piece checked against its SHA-256 fingerprint, so downloads are quick and safe. Pause one, resume it or cancel it, and if the connection drops it picks up where it stopped. Under a file you sent you can see who is downloading it, how far along they are and how fast.

<details>
<summary><b>Technical details: messages, history and file pieces</b></summary>

- **Messages** are sealed for their reader alone and open once: a replayed message is refused, and so is one stamped more than five minutes off. A message for a friend who is offline waits on your PC and goes out when you next connect.
- **History** is asked from the members who are online when you open a channel. A chat can be saved for 10 days up to indefinitely, per chat and per PC.
- **Files** are fetched several pieces at a time from every online member who has them. A bad piece is asked for again alone, and the whole file is checked against its fingerprint at the end.

</details>

![A download with Pause and Cancel, and under your own file a row for each person downloading it](docs/screenshots/chat-file-progress.png)

More: [chat and files](docs/tour.md#4-chat-and-files), [stickers and the sound board](docs/tour.md#8-stickers-and-the-sound-board).

### Voice, screens and clips

Jump into a voice channel and talk. The app keeps everyone at a comfortable volume by itself, cleans up background noise, and has a sound board and your own join sound for the fun parts. Share your screen, a window or your camera (H.264, or HEVC where both sides support it), watch your friends', and clip the moment that just happened straight into the chat.

<details>
<summary><b>Technical details: codecs, capture and how a stream travels</b></summary>

- **Voice** is Opus over direct WebRTC connections. Noise suppression is RNNoise, compiled to WebAssembly with SIMD (a plugin adds DeepFilterNet), and the leveler brings every voice to about the same loudness.
- **Video** is encoded by the graphics card where it has an encoder (NVIDIA, AMD, Intel) and by Windows' software encoder otherwise. HEVC is used when a plugin provides it and everyone watching can show it.
- **Capture** is DXGI desktop duplication or Windows Graphics Capture, chosen for calls and for each Studio source.
- **Many viewers**: a stream goes straight to its first viewer, and each viewer passes it on, untouched, to up to two others, so the person sharing does not upload one copy for each.
- **Clips** are MP4. Viewers can rewind a stream, and a clip in the chat plays as it arrives, without being downloaded first.

</details>

| A voice call | Watching a share |
| --- | --- |
| ![A voice call in a group](docs/screenshots/voice-call.png) | ![Watching someone's shared screen](docs/screenshots/share-watching.png) |

More: [voice calls](docs/tour.md#5-voice-calls), [sharing and watching](docs/tour.md#6-sharing-a-screen-or-camera-and-watching), [clips, rewind and recording](docs/tour.md#7-clips-rewind-and-recording).

### Playing together

Share a game and your friends can play it with you from their own PCs, with their own controllers or keyboard and mouse. Running a game server? Let your friends in through a tunnel: it carries the server's TCP or UDP port between your PCs, so there are no router settings to touch.

<details>
<summary><b>Technical details: input and tunnels</b></summary>

- **Game share** sends the game's picture out and brings input back: keyboard and mouse, or controllers that appear on the host's PC as Xbox or PlayStation controllers. Each player's input is translated to the type the host's game expects.
- **Tunnels** make a port on one member's PC reachable at `localhost:<port>` on the others', over the connections the group already has. Windows' own services and the app itself are never exposed.

</details>

| Game share | A tunnel |
| --- | --- |
| ![Choosing what to share for game share](docs/screenshots/gameshare-picker.png) | ![Sharing a game server through a tunnel](docs/screenshots/tunnel-share.png) |

More: [game share](docs/tour.md#10-game-share), [the tunnel](docs/tour.md#9-the-tunnel).

### The Studio

Ready to stream? A full studio is built in: scenes, sources, effects, an audio mixer, recording and a clip buffer. Go live to Twitch, YouTube, Kick or your own server over WHIP, RTMP or SRT, to several places at once.

<details>
<summary><b>Technical details: canvas, audio, output and recording</b></summary>

- **Canvas**: scenes are composed on the graphics card (wgpu), from screens, windows, cameras, images, video, web widgets and plugin sources, with effects such as chroma key.
- **Audio**: a mixer with separate tracks for the desktop, single apps and microphones, and effects per source.
- **Output**: H.264 with CBR, VBR or constant-quality rate control; an NVENC plugin adds presets and two-pass encoding.
- **Recording**: continuous MP4, or a clip buffer that keeps the last few minutes.
- **Inputs from other devices**: the Studio can receive RTMP and SRT, so a second PC, a phone or a camera can be a source.

</details>

![The Studio with scenes, sources and live chat](docs/screenshots/studio-overview.png)

More: [the Studio](docs/tour.md#11-the-studio), [going live in detail](docs/reference.md#the-studio-and-going-live).

### Plugins, themes and patterns

Add plugins for games to play in a call, widgets, encoders, a music player and more. If a friend uses a plugin you do not have, the app offers it to you; it is never pushed, and installed plugins must be signed. Make the app look the way you like: change every color, font and corner, and put a pattern or gradient behind it, or write your own.

<details>
<summary><b>Technical details: plugin files, signatures and patterns</b></summary>

- **Plugins** are single `.awp` files. Their code runs as WebAssembly or as shaders, inside the app's sandbox; a plugin that carries a native helper program says so before you add it.
- **Signatures**: an installed plugin must be signed (P-256), the app remembers the first key it saw for each plugin, and refuses a file that was changed or signed by another key.
- **Developer mode** loads a plugin straight from its folder and reloads it from the bar, with no signing needed while you work.
- **Themes** can be saved, exported and imported. **Patterns** are script files that draw with canvas or shader layers, run in a closed box with no access to the app.

</details>

| A game in a call | A theme with a pattern |
| --- | --- |
| ![Chess from the Castaway plugin](docs/screenshots/plugins-castaway-chess.png) | ![A theme with a fluted glass pattern](docs/screenshots/pattern-fluted-glass.png) |

More: [plugins](docs/tour-plugins.md#plugins), [widgets](docs/tour-plugins.md#widgets), [themes](docs/tour-plugins.md#themes), [patterns](docs/tour-plugins.md#patterns), and the [pattern tool](https://ionrevy.github.io/AW-Pattern-Tool/).

### Your data

Everything the app keeps is in two folders on your PC, and the files with your keys, friends, groups and messages are sealed for your Windows account (DPAPI). Chats are deleted when the app closes unless you choose to save one, and one button removes everything.

<details>
<summary><b>Technical details: folders and deleting</b></summary>

- **`%APPDATA%\Anchor Watch`** holds what is yours: keys, friends, groups, waiting messages, saved chats, settings (SQLite), stickers, sounds, themes and plugins.
- **`%LOCALAPPDATA%\Anchor Watch`** holds what can be made again: caches and working files.
- **Your identity** does not travel with a copied folder: the key file opens only for the Windows account that made it.
- **Three ways to delete**: Clean-up frees space without touching what you made, Reset puts preferences back, and Delete All Data leaves your groups, removes your friends and deletes both folders.

</details>

![Settings, Privacy: blocked people, clean-up, and the two ways to start over](docs/screenshots/settings-privacy.png)

More: [how your data is stored and deleted](docs/tour.md#13-how-your-data-is-stored-and-how-deleting-works), [the threat model](docs/reference.md#threat-model), [drawbacks](docs/tour.md#15-drawbacks).

## Status

Version 1.0.1. **Check for update** in Settings, About finds a newer version on this project's releases page, downloads it, checks that it carries Anchor Watch's signature (over the version and the program's SHA-256) and swaps it in; you only restart. The app asks only when you press it. It is in active development: it works, and parts of it have only been tried between a few PCs.

<details>
<summary><b>Still needs work</b></summary>

- **File transfers**: the new chunked, resumable transfer needs measuring between real homes; a transfer does not yet carry on after the app is restarted.
- **Streams between two homes**: some router pairs still connect one way only.
- **App updates**: downloading and swapping in a newer version is built and tested against a stand-in server; the first real update from the releases page has yet to happen.
- **Streaming service sign-in**: Twitch, YouTube and Kick sign-in is not registered with the services yet.
- **Studio**: several outputs at once, transitions and the newer video effects need testing on real streams.
- **Recording**: long recordings and the recording defaults need testing.
- **Game share**: games that run as administrator, and more controller types.
- **Screen color picker**: screens with different scaling, and HDR.
- **Failure notices**: written, not yet seen in real failures.
- **Plugins**: download pages for each plugin, and the Tabletop game is unfinished.
- **HEVC**: sharing and watching in HEVC needs more testing across graphics cards.
- **Voice**: the noise suppressor and the voice leveler need tuning on more microphones.
- **Testing at large**: groups of more than a handful of people, and long sessions.
- **Security review**: the cryptography is Windows' own (CNG), but the design has had no independent audit.

</details>

<details>
<summary><b>Planned</b></summary>

**A group server.** An optional server program for a group, run by one of its members on their own hardware: a home server or NAS, in Docker or any other way of running server apps. Nothing changes for groups without one.

- A group is linked to its server from the "add group" button, with a new screen that takes the server's address. The address can be an IP address, or come through a private network or a tunnel service. The app recognizes that it is talking to an Anchor Watch server.
- A new server is empty. The first person to connect sets the administrator code and makes the group.
- The server keeps the group's messages and its members, so history is there whoever is online. Everything stays on that server, privately.
- The server stores the group's files, with limits the administrator sets, like a small NAS for the group.
- Voice and streams go through the server: each person has one connection to it, so everyone gets a stream with about the same delay. The relay between viewers stays as a fallback.
- Server settings in the group's menu, next to the icon, name, invites, channels and logs: how much chat is kept, how large files may be and how they are kept, and permissions (who may download, who may delete old files).
- A file manager: browse older files, see pictures in a gallery, keep backups (a game server's world, for example).
- Project repositories on the server, as a plugin: the group keeps its projects' history there and uses Anchor Watch to manage them.
- Several groups on one server: each group is its own instance on it, with its own messages, members, files and settings.
- Group stickers and a group sound board, kept on the server and shown in a tab of their own beside each person's own.
- Send once, refer to it after: a sticker or sound is stored on the server once under its ID, and the chat history refers to that ID where it was used. Sending the same picture again takes no more storage.

**A controller bridge for consoles.** A companion app for ESP32 boards. A member streams their console's picture into the group through a capture card; the others send controller input through game share (controls only); the companion app hands each player's input to an ESP32 board that the console sees as a controller. One board per player.

**A Tor plugin.** Optional, and off unless you install it. It carries text chat, small files and the setting up of connections through the Tor network, so friends and anyone watching the network do not see your IP address. It also gives a slow way through when two routers will not connect directly. Voice, video, game share and large files stay on direct connections: Tor is too slow for them.

**More systems.** Android, macOS and Linux. iOS is possible but limited: an iOS app may connect straight to other devices while it is open, but it cannot stay connected in the background, so being reached while the app is closed needs Apple's push service, which needs a server to send through (the group server could be that). iOS also does not let an app capture other apps' screens freely or load plugins that carry native programs.

**Its own look and sound.** Icons, interface details and sounds made for Anchor Watch, replacing the general-purpose set. Help with this is welcome.

</details>

## Building it

You need Windows 10 2004 or later, Rust (stable, MSVC), Visual Studio Build Tools with the C++ workload, and Node.js 20 or later. Then:

```bash
npm --prefix apps/desktop install
```

```bash
npm --prefix apps/desktop run tauri dev
```

The app is one Rust workspace: the back end and the media path in `crates/` and `apps/desktop/src-tauri`, the window in Svelte 5 inside Tauri 2 (Windows' WebView2), and cryptography from Windows itself (CNG and DPAPI) rather than a bundled library.

The full list of what is needed, the other commands, the folder layout and the tests are in the [technical reference](docs/reference.md#prerequisites).

## Credits

- Designed and built by **Christopher Ionescu**.
- Icons by **[Lucide](https://lucide.dev/)**.

## License

[MIT](LICENSE). The icons from Lucide are under Lucide's own license.
