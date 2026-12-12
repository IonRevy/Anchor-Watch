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

- **No sign-up.** No email, no phone number, no password. Open the app and you are in. Behind the scenes you are a key pair that your PC makes on first start, and you share a short friend code with the people you want to talk to.
- **Your stuff stays yours.** Your messages, friends and files live on your PC and your friends' PCs, and nowhere else. Connections are peer-to-peer, so no server stores or passes them along.
- **Private by design.** Everything between friends is end-to-end encrypted and signed, so only the people you sent it to can read it.
- **You are in control.** Nobody can push a file, a plugin or an app onto your PC. You get something only when you ask for it.
- **Leave no trace.** Chats disappear when you close the app unless you choose to keep one, and one button wipes everything the app keeps on your PC.

Having no server has a price, and we would rather tell you up front: a message reaches a friend when both of you are online, and your PC is the only copy of your chats.

## Everything you need to hang out

### Friends and groups

Add a friend with a twelve-character code or a link, and you are talking in seconds. Make a group for your crew with text and voice channels. Nobody owns it: there are no owners or roles, and every member's PC holds a signed copy of the group.

![Your panel: friends, a waiting request, and the code and link buttons](docs/screenshots/friends-profile-panel.png)

More: [adding friends](docs/tour.md#2-adding-friends), [groups](docs/tour.md#3-groups).

### Chat and files

Send messages, pictures, polls, stickers and voice messages, in a group or one to one. Share files of any kind: they come in 256 KB pieces from every member who has the file, each piece checked against its SHA-256 fingerprint, so downloads are quick and safe. Pause one, resume it or cancel it, and if the connection drops it picks up where it stopped. Under a file you sent you can see who is downloading it, how far along they are and how fast.

![A download with Pause and Cancel, and under your own file a row for each person downloading it](docs/screenshots/chat-file-progress.png)

More: [chat and files](docs/tour.md#4-chat-and-files), [stickers and the sound board](docs/tour.md#8-stickers-and-the-sound-board).

### Voice, screens and clips

Jump into a voice channel and talk. The app keeps everyone at a comfortable volume by itself, cleans up background noise, and has a sound board and your own join sound for the fun parts. Share your screen, a window or your camera (H.264, or HEVC where both sides support it), watch your friends', and clip the moment that just happened straight into the chat.

| A voice call | Watching a share |
| --- | --- |
| ![A voice call in a group](docs/screenshots/voice-call.png) | ![Watching someone's shared screen](docs/screenshots/share-watching.png) |

More: [voice calls](docs/tour.md#5-voice-calls), [sharing and watching](docs/tour.md#6-sharing-a-screen-or-camera-and-watching), [clips, rewind and recording](docs/tour.md#7-clips-rewind-and-recording).

### Playing together

Share a game and your friends can play it with you from their own PCs, with their own controllers or keyboard and mouse. Running a game server? Let your friends in through a tunnel: it carries the server's TCP or UDP port between your PCs, so there are no router settings to touch.

| Game share | A tunnel |
| --- | --- |
| ![Choosing what to share for game share](docs/screenshots/gameshare-picker.png) | ![Sharing a game server through a tunnel](docs/screenshots/tunnel-share.png) |

More: [game share](docs/tour.md#10-game-share), [the tunnel](docs/tour.md#9-the-tunnel).

### The Studio

Ready to stream? A full studio is built in: scenes, sources, effects, an audio mixer, recording and a clip buffer. Go live to Twitch, YouTube, Kick or your own server over WHIP, RTMP or SRT, to several places at once.

![The Studio with scenes, sources and live chat](docs/screenshots/studio-overview.png)

More: [the Studio](docs/tour.md#11-the-studio), [going live in detail](docs/reference.md#the-studio-and-going-live).

### Plugins, themes and patterns

Add plugins for games to play in a call, widgets, encoders, a music player and more. If a friend uses a plugin you do not have, the app offers it to you; it is never pushed, and installed plugins must be signed. Make the app look the way you like: change every color, font and corner, and put a pattern or gradient behind it, or write your own.

| A game in a call | A theme with a pattern |
| --- | --- |
| ![Chess from the Castaway plugin](docs/screenshots/plugins-castaway-chess.png) | ![A theme with a fluted glass pattern](docs/screenshots/pattern-fluted-glass.png) |

More: [plugins](docs/tour-plugins.md#plugins), [widgets](docs/tour-plugins.md#widgets), [themes](docs/tour-plugins.md#themes), [patterns](docs/tour-plugins.md#patterns), and the [pattern tool](https://ionrevy.github.io/AW-Pattern-Tool/).

### Your data

Everything the app keeps is in two folders on your PC, and the files with your keys, friends, groups and messages are sealed for your Windows account (DPAPI). Chats are deleted when the app closes unless you choose to save one, and one button removes everything.

![Settings, Privacy: blocked people, clean-up, and the two ways to start over](docs/screenshots/settings-privacy.png)

More: [how your data is stored and deleted](docs/tour.md#13-how-your-data-is-stored-and-how-deleting-works), [the threat model](docs/reference.md#threat-model), [drawbacks](docs/tour.md#15-drawbacks).

## Status

Version 1.0.1. **Check for update** in Settings, About tells you when a newer one is out. The app is in active development: it works, and parts of it have only been tried between a few PCs.

<details>
<summary><b>Still needs work</b></summary>

- **File transfers**: the new chunked, resumable transfer needs measuring between real homes; a transfer does not yet carry on after the app is restarted.
- **Streams between two homes**: some router pairs still connect one way only.
- **App updates**: the app can tell you a newer version is out and open its page; it does not download or install it yet.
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

The full list of what is needed, the other commands, the folder layout and the tests are in the [technical reference](docs/reference.md#prerequisites).

## Credits

- Designed and built by **Christopher Ionescu**.
- Icons by **[Lucide](https://lucide.dev/)**.

## License

[MIT](LICENSE). The icons from Lucide are under Lucide's own license.
