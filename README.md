# Anchor Watch

**A decentralized, privacy-first social app: peer-to-peer, end-to-end encrypted, with no servers and no account.**

Anchor Watch is a place to talk with your friends: private text chat, group chat, voice calls, screen sharing, file sharing and live streaming, in groups you make yourselves. It is serverless: there is no company server in the middle and nothing to sign up for. Your messages, your friends list and your files live on your own PC, and they travel straight from your PC to your friends' PCs, encrypted end to end so that only they can read them. It is free and open source, for Windows.

![The main window: groups on the left, channels, the chat, and who is here](docs/screenshots/start-main-window.png)

**Version 1.0, for Windows 10 and 11.** Get the program (`Anchor.Watch.exe`) from the [releases page](https://github.com/IonRevy/Anchor-Watch/releases) and run it; there is no installer and no account to make.

| Read | What it is |
| --- | --- |
| **[The website](https://ionrevy.github.io/Anchor-Watch/)** | The short version, with the download. |
| **[The tour](docs/tour.md)** | Every part of the app with pictures, from adding a friend to going live. |
| **[Plugins, widgets, themes and patterns](docs/tour-plugins.md)** | What plugins can do, how they are made, and examples in action. |
| **[Technical reference](docs/reference.md)** | Building the app, how each part is used in detail, and the threat model. |
| **[How it works inside](docs/README.md)** | The technical chapters, one per system. |

## Why it is different

- **No account.** There is no sign-up, no email, no phone number. You are a key that your PC makes on first start, and a friend code you hand to people you want to talk to.
- **No server holds your data.** Nothing is stored anywhere but on the PCs of the people in the conversation.
- **Nothing is sent to you unasked.** Files, plugins and apps are only ever fetched by the person who wants them.
- **You can delete everything.** One button removes what the app keeps on your PC.

The price of having no server is real, and the tour says so plainly: a message reaches a friend when both of you are online, and there is no backup but your own.

## What is in it

### Friends and groups

No sign-up: you are a key your PC makes on first start. You add a friend with a twelve-character code or a link, and make groups with text and voice channels. Nobody owns a group; every member holds a copy of it.

![Your panel: friends, a waiting request, and the code and link buttons](docs/screenshots/friends-profile-panel.png)

More: [adding friends](docs/tour.md#2-adding-friends), [groups](docs/tour.md#3-groups).

### Chat and files

Text, pictures, polls, stickers and voice messages, in groups and in private. Files of any kind come in checked pieces from every member who has them; a download can be paused, resumed or canceled, and carries on where it stopped if the connection drops. Under a file you sent you see who is downloading it, how far and how fast.

![A download with Pause and Cancel, and under your own file a row for each person downloading it](docs/screenshots/chat-file-progress.png)

More: [chat and files](docs/tour.md#4-chat-and-files), [stickers and the sound board](docs/tour.md#8-stickers-and-the-sound-board).

### Voice, screens and clips

Voice channels even out everyone's loudness by themselves, and have a sound board and your own join sound. Share a screen, a window or a camera with the people in the call, watch theirs, and clip the last moments of what you watched or shared straight into the chat.

| A voice call | Watching a share |
| --- | --- |
| ![A voice call in a group](docs/screenshots/voice-call.png) | ![Watching someone's shared screen](docs/screenshots/share-watching.png) |

More: [voice calls](docs/tour.md#5-voice-calls), [sharing and watching](docs/tour.md#6-sharing-a-screen-or-camera-and-watching), [clips, rewind and recording](docs/tour.md#7-clips-rewind-and-recording).

### Playing together

Share a game so friends can play it with you from their PCs, with their own controllers. Or let them into a game server on your PC through a tunnel, with no port forwarding.

| Game share | A tunnel |
| --- | --- |
| ![Choosing what to share for game share](docs/screenshots/gameshare-picker.png) | ![Sharing a game server through a tunnel](docs/screenshots/tunnel-share.png) |

More: [game share](docs/tour.md#10-game-share), [the tunnel](docs/tour.md#9-the-tunnel).

### The Studio

A streaming studio built in: scenes, sources, effects, an audio mixer, recording and a clip buffer, and live to Twitch, YouTube, Kick or your own server over WHIP, RTMP or SRT.

![The Studio with scenes, sources and live chat](docs/screenshots/studio-overview.png)

More: [the Studio](docs/tour.md#11-the-studio), [going live in detail](docs/reference.md#the-studio-and-going-live).

### Plugins, themes and patterns

Plugins add games to play in a call, widgets, encoders, a music player and more; a plugin someone uses and you lack is offered to you, never pushed. Every color, font and corner can be themed, with a pattern or gradient behind the app.

| A game in a call | A theme with a pattern |
| --- | --- |
| ![Chess from the Castaway plugin](docs/screenshots/plugins-castaway-chess.png) | ![A theme with a fluted glass pattern](docs/screenshots/pattern-fluted-glass.png) |

More: [plugins](docs/tour-plugins.md#plugins), [widgets](docs/tour-plugins.md#widgets), [themes](docs/tour-plugins.md#themes), [patterns](docs/tour-plugins.md#patterns), and the [pattern tool](https://ionrevy.github.io/AW-Pattern-Tool/).

### Your data

Everything the app keeps is in two folders on your PC, sealed for your Windows account. Chats are deleted when the app closes unless you choose to save one, and one button removes everything.

![Settings, Privacy: blocked people, clean-up, and the two ways to start over](docs/screenshots/settings-privacy.png)

More: [how your data is stored and deleted](docs/tour.md#13-how-your-data-is-stored-and-how-deleting-works), [the threat model](docs/reference.md#threat-model), [drawbacks](docs/tour.md#15-drawbacks).

## Status

Version 1.0. **Check for update** in Settings, About tells you when a newer one is out. The app is in active development: it works, and parts of it have only been tried between a few PCs.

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
