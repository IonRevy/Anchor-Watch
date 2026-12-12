# Anchor Watch

**A decentralized, privacy-first social app.**

Anchor Watch is a place to talk with your friends: text chat, voice calls, screen sharing and streaming, in groups you make yourselves. There is no company server in the middle. Your messages, your friends list and your files live on your own PC, and they travel straight from your PC to your friends' PCs, sealed so that only they can read them.

![The main window: groups on the left, channels, the chat, and who is here](docs/screenshots/start-main-window.png)

## What you can do with it

- **Chat** in groups and in private, with files, pictures, polls, stickers and voice messages.
- **Send files** of any kind. A download comes in checked pieces from every member who has the file, can be paused, resumed or canceled, and carries on where it stopped if the connection drops. Under a file you sent you see who is downloading it, how far and how fast, and you can stop anyone's download.
- **Talk** in voice channels, with a sound board and your own join sound.
- **Share your screen or camera** with the people in a call, and watch theirs.
- **Clip** the last moments of what you watched or shared, and send the clip to the chat.
- **Play together**: share a game so friends can play it with you from their PCs, or let them into a game server on your PC through a tunnel, with no port forwarding.
- **Stream and record** with the built-in Studio: scenes, sources, effects, an audio mixer, and live to Twitch, YouTube, Kick or your own server.
- **Make it yours** with themes, patterns and plugins.

| A voice call | The Studio |
| --- | --- |
| ![A voice call in a group](docs/screenshots/voice-call.png) | ![The Studio with scenes, sources and live chat](docs/screenshots/studio-overview.png) |

## Why it is different

- **No account.** There is no sign-up, no email, no phone number. You are a key that your PC makes on first start, and a friend code you hand to people you want to talk to.
- **No server holds your data.** Nothing is stored anywhere but on the PCs of the people in the conversation.
- **Nothing is sent to you unasked.** Files, plugins and apps are only ever fetched by the person who wants them.
- **You can delete everything.** One button removes what the app keeps on your PC.

The price of having no server is real, and the tour says so plainly: a message reaches a friend when both of you are online, and there is no backup but your own.

## Take the tour

- **[The tour](docs/tour.md)**: every part of the app with pictures, from adding a friend to going live.
- **[Plugins, widgets, themes and patterns](docs/tour-plugins.md)**: what plugins can do, how they are made, and examples in action.
- **[How it works inside](docs/README.md)**: the technical chapters, one per system.

## Status

Anchor Watch runs on Windows 10 and 11. This is version 1.0; **Check for update** in Settings, About tells you when a newer one is out. It is in active development: it works, and parts of it have only been tried between a few PCs.

### Still needs work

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

### Planned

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

**More systems.** Android, macOS and Linux. iOS is possible but limited: an iOS app may connect straight to other devices while it is open, but it cannot stay connected in the background, so being reached while the app is closed needs Apple's push service, which needs a server to send through (the group server could be that). iOS also does not let an app capture other apps' screens freely or load plugins that carry native programs.

**Its own look and sound.** Icons, interface details and sounds made for Anchor Watch, replacing the general-purpose set. Help with this is welcome.

## Credits

- Designed and built by **Christopher Ionescu**.
- Icons by **[Lucide](https://lucide.dev/)**.

---

# Technical reference

Everything below is for people who build the app or want to know how it works inside. How every system works is in [docs/](docs/README.md), a chapter a system. [PLAN.md](PLAN.md) holds the decisions, the measurements behind them, what is not done yet and what comes next.

Friends, groups, chat and voice run between PCs with no server in the middle, plus a streaming studio: capture and encode, stream to friends and to streaming services with low latency, record and clip. The window is laid out the way people know from Discord (groups, channels, chat, members), so that moving over is easy; that layout is the only thing taken from it.

## Layout

```
Cargo.toml              workspace root
apps/
  desktop               the Anchor Watch app: Svelte front end (src/) and Tauri crate (src-tauri/)
crates/
  aw-capture            display and audio capture: apps with sound, inputs, process loopback, thumbnails
  aw-canvas             the Studio's canvas: sources laid over one another with their effects, drawn with wgpu
  aw-denoise            noise suppression for a microphone (RNNoise, through the nnnoiseless port)
  aw-plugin             plugins: .awp files and folders, plugin.toml, what is said to a plugin's programs, and the dependency check a plugin carries
  aw-mixer              the one mixed track that an output to a server sends
  aw-encode             hardware and software H.264, Opus and AAC encoding; plugins' encoder and decoder programs; sound made 48 kHz stereo
  aw-transport          nodes, groups and relays; WebRTC, signaling, reconnect; WHIP/RTMP/SRT
                        outputs; receiving RTMP, SRT, IP cameras and GoPros (ingest)
  aw-file               cameras as sources (GPU-decoded pictures), and reading a clip file's length
  aw-decode             hardware H.264, AAC and JPEG decoding for streams coming in
  aw-social             friends, groups and chat: keys, sealed messages, groups as logs of signed events, saved chats
  aw-sound              sound board bites: Ogg Opus with name, ID and age in the tags
  aw-rendezvous         rendezvous server: viewers reach hosts by code over the internet
  aw-turn               TURN relay: messages, relay server and client
  aw-cache              viewer rewind cache: segment files and their SQLite index
  aw-clip               clip export: H.264 copied, Opus tracks remixed to AAC, MP4 writer
  aw-db                 SQLite schema and queries (settings, tracks, the clip list)
  aw-dht                finding friends through the BitTorrent Mainline DHT
  aw-proto              messages shared by UI, core and nodes; reading H.264 (NAL units, SPS)
  aw-services           Twitch, YouTube and Kick accounts: sign-in, chat, events, stream keys
  aw-wasm               plugins' WebAssembly modules in the back end (audio filters, automations)
  aw-diagnose           a program that checks a PC for what the app needs and writes a report
docs/                   the technical documentation, a chapter a system
Plugins/                the plugins made here, and PLUGIN-FORMAT.md, which says how one is made
Icons/                  the app's icons, as SVG files
Layout/                 pictures of the window's layout and its spacing and radius guides
AW Pattern Tool/        a site for writing pattern and gradient files, with the format's guide (its own repository, with its own copy of the front end; not part of the app; online at https://ionrevy.github.io/AW-Pattern-Tool/)
```

The desktop app lives in `apps/desktop`: a Svelte 5 + TypeScript front end in `src/`, and the Tauri 2 Rust crate in `src-tauri/`.

## Prerequisites

- Windows 10 2004 or later
- Rust stable with the MSVC toolchain, installed through [rustup](https://rustup.rs)
- Visual Studio Build Tools with the "Desktop development with C++" workload and a Windows 10/11 SDK
- CMake, which builds libopus. The copy bundled with Visual Studio is used automatically through `.cargo/config.toml`; edit that path if Visual Studio is installed elsewhere.
- Node.js 20 or later, for the desktop app's front end

## Desktop app

```bash
npm --prefix apps/desktop install
```

Run it with live reload: the Tauri CLI starts the Vite dev server and opens the window.

```bash
npm --prefix apps/desktop run tauri dev
```

Other front-end commands:

```bash
npm --prefix apps/desktop run check
```

```bash
npm --prefix apps/desktop run dev
```

```bash
npm --prefix apps/desktop run denoise
```

`check` type-checks the Svelte and TypeScript code. `denoise` builds the microphone's noise suppressor (`crates/aw-denoise/wasm`) to WebAssembly and puts it in `public/denoise/`, where the built file is kept; it is needed only after that crate changes, and needs `rustup target add wasm32-unknown-unknown` once. `dev` serves the UI alone at `http://localhost:1420` for layout work in a browser, where calls to the Rust side return sample data.

### The window

Anchor Watch is one window, laid out as in the mockups in `Layout`: your picture and your groups on the left, the group's channels (or your chats) next to them, the chat or voice channel in the middle and the members on the right. The title bar is the app's own; the bubbles close, minimize and maximize. There is no host or viewer: every running Anchor Watch is a node, a server and a client at once, and the sound board, chat and voice work without any stream.

- **Friends**: click your picture; **Get a friend code** and **Copy an invite link** sit at the top of the friends list, with the box to add a friend under them. Click **Get a friend code**. After a few seconds you get twelve characters like `K7Q4-MZ2P-8XAB` to read out or send; your friend types them into that box on their side, and you are friends at once. A code works once and for a day, so it is for one person. Behind it, the invite waits on the BitTorrent network (the DHT that Settings → System → Network has a switch for), sealed with a key made from the code, so only someone with the code can find and read it. With that switch off, or for an invite that should last a week or work for several people, **Copy an invite link**: a long line of text your friend pastes in the same box. Or click a member of one of your groups and **Add Friend**; they Accept or Decline from their profile menu. A friend request that comes in plays a sound. A friend's card shows six words you both see; compare them once, in person or on a call, to be sure no one is in between. **More Options** flips the card to Delete and Block. Invite links work for 7 days and codes for one; Settings → Profile lists each invite you made, as a code or a link, with the time it has left and how often it was used, and **Revoke** stops one at once.
- **Groups**: + makes a group (one text and one voice channel to start) or joins one from a code or an invite link. The **Add people** button above the channels adds friends straight away (they get the group the next time they are online), gives out a code for one person (good for a day), or copies an invite link for anyone, good for 7 days; the group's invites that still work are listed there with Revoke. Anyone in a group can rename it or add channels (**Group options**), rename or delete a channel (right-click it) or take a member out (their card, More Options, **Kick from Group**); there are no owners or roles. Someone taken out cannot come back by themself, and an old invite link does not let them in again; a member has to add them, and the same goes for someone who left. Every change is a signed line in the group's log (**Group options**, **View log**): who made the group, who added, removed or left, renames, channels, and each new group key. A removal sets a new key, which the person removed never gets; a member who was away catches up from the first member they meet, and someone removed while away loses the group the same way. The clip button opens the clip browser: this group's clips first, other groups' and calls with friends' in the tabs on the left. The group's window (the gear over its channels) shows the group's icon with its name under it. Click the name to change it: Enter keeps it, Esc does not. Click the icon to change it: choose one of the pairs of colors, or drop a picture on the box (or click it to pick one), which is cut square as a profile picture is. Every member sees the group's icon, and anyone in the group can change it, as with its name.
- **Staying connected**: the app finds friends again by itself, where they announce themselves on your network, at the addresses they had last time, and over the media port (see Settings → System → Network below). It says hello once when something changes (the app starts, the network changes, a friend's address is learned), not over and over to a friend who cannot be reached. Every friend carries a signed note of where they are, which groups pass along and which the app asks the friends it does reach for, so a friend who moved is found through anyone who met them since. Messages for a friend you cannot reach yet wait, and go the moment they reach you or you them; their card says when it is one way. Files, plugins and everything else that is large are only ever asked for by the PC that wants them: nothing is pushed to you.
- **Chat**: messages are kept while the app runs and deleted from this PC when it closes. Opening a channel asks members online for the latest messages; scrolling up asks for older ones. Right-click a chat or text channel to save it for 10 days up to indefinitely (`%APPDATA%\Anchor Watch\chats`); the list shows the space each takes. **+** adds files, makes a poll or records a voice memo. Files do not go the moment they are chosen: picked in Send File, dropped on the chat or pasted from the clipboard (a screenshot, a picture copied in a browser, files copied in Explorer), they wait above the text box, each with an X to take it off, until you press Send. Up to 10 go as one message, with what you typed as their note. A sticker is sent when you press it. One person can send a chat at most 10 pictures in 30 seconds, stickers included: past that the app says how long to wait, and should another app send them anyway, each shows as a box with **Show** instead of the picture. Reply to a message, or delete your own. To name someone, type `@` and their name: typing `@` lists the chat's members to pick from (arrow keys, then Enter or Tab). On the named person's PC the message has a gold background and a sound plays; everyone else sees it as any other message. A web address in a message is a link: clicking it opens it in your browser. In a call, voices are evened out by themselves: a quiet person is brought up (to 500% at most) and a loud one down until everyone sits at about the same loudness, and that level is remembered for the next call. Right-click a person in the voice channel to see where theirs stands (**Evened out at**); click that row to set it by hand with a slider (0 to 500%), and the number again to hand it back. **Auto adjust voice levels** at the bottom of Settings → Voice switches it off, which puts everyone back at 100% and forgets the levels kept. The volume slider beside their name is yours and works after it. Right-click a picture and **Copy picture** puts it on the clipboard as a picture (so does **Copy** in its full-screen view); **Copy text** copies what was written. A message carries only each file's name, size and fingerprint; the file itself is fetched from a member who has it. Voice memos and pictures under 8 MB are fetched by themselves, so they play and show at once; any other file is fetched when you press **Save**, and those downloads are limited to one every 10 seconds from each person, which both the asking and the sending PC keep to. The file comes in 256 KB pieces from every member online who has it, several at a time (one at a time from each while you are in a call), and each piece is checked against a fingerprint of its own, so a bad piece is asked for again alone. A file in a chat shows how far its download is: a bar along the bottom of its box, with a percentage and the speed beside its size. While it downloads, **Save** becomes **Pause** (then **Resume**) and **Cancel**; a download that stops by itself keeps what arrived and carries on from there the next time you press **Save**, until the app is closed. Under a file you sent, each person downloading it has a row: their picture, a bar, and under it the percentage, the amount, the speed and about how long is left; the X at the end of a row stops that person's download for half a minute. **Largest file you send** (Settings → System → Network) sets how large a file you can send, as a number of KB, MB or GB (100 MB unless changed); what friends send you is not limited by it. **Save** asks where the file should go (Downloads the first time, then wherever the last one went), whatever its size. A video in a chat is a tile with a picture from it and a play button: it plays from whoever has the file without being downloaded first, and the clip browser can put one of your clips into a message. Stickers are put in order by dragging one onto another in Settings → Stickers; the chat's sticker list has the same order.
- **`/claude` and `/gpt`**: with your own API key (Settings → LLM), start a message with `/claude` or `/gpt` and the answer comes back as a reply. Reply to an answer with the command again and the thread of replies goes along as context; nothing else of the chat is sent. Keys are kept in Windows Credential Manager.
- **Voice**: click a voice channel, then **Join voice**. The widget at the bottom left has leave, camera, screen, game share (below) and the sound board, then mute, deafen and settings. Each person in the channel has a volume slider under their picture (up to 200%). **Call** on a friend's card rings them: they see a banner with Join and Ignore, hear the ringer (for 30 seconds at most), and get a message from the system in the chat with that friend, "started a call", with the same two buttons; the chat is made if there was none. While a call is on, **Voice chat** sits under that chat in the chats list with the people in it. A call you joined or ignored does not ring again until the caller has left it. When someone joins or leaves the voice chat you are in, a sound plays; a person who has an intro (Settings → Sound Board) is heard by their intro instead of the join sound. While you are in a call, pointing at the app in the Windows taskbar shows **Leave**, **Mute** and **Deafen** under the window's preview, so they can be pressed without bringing the app forward. Right-click a person in a voice chat, in a group or a call alike, for **Open card** and **Disable custom intro**, which gives that person the ordinary join sound on this PC. Microphone, speakers, level, noise suppression and echo cancellation are in Settings → Voice and Video → Voice. The noise suppression is the app's own (RNNoise, the nnnoiseless Rust port, running in the page as WebAssembly) on the call's microphone, on the mic test there, whose bar shows the microphone after it, and on voice memos; the echo cancellation is the web view's.
- **Sharing in a call**: **Share your screen** opens the picker: Screens, Applications and Other devices (cameras, and streams coming in from a streaming program, a GoPro or another PC). Pick several if you like, and the quality and frame rate (5, 24, 30 or 60 fps); each goes out as a channel of its own to the people in that voice channel or call. The camera button shares your webcam straight away (or asks which, when there are several) and stops it when pressed again.
- **Watching**: someone sharing gets a **Watch stream** button on their tile (one per channel, by name, when they share more than one). The stream shows above the people; its bar has **Focus**, which fills the stage with it, and **Pop out**, which puts it in a small window kept above other apps. A stream watched on the PC that shares it starts muted, or it would echo into the Desktop track. The volume you give a person's stream is kept for that person, and the screen stays on while a stream fills it.
- **Tunnel**: the arrows button shares a game server running on your PC with the group: pick the program (from the ports Windows says are listening) or type its port, name it and choose TCP, UDP or both. Members click Join and connect their game to `localhost:<port>` on their own PC (by address: the game will not list the server among local network games). Nothing is opened on anyone's router; the connections travel over the encrypted link between the two apps.
- **Clips** go to `Videos\Anchor Clips\<group name>` (two groups with the same name get folders told apart by the start of their IDs); clips from calls outside any group go to `Videos\Anchor Clips` itself.
- **Settings** is a window with pages: Profile (picture and header, name, online or away, your UID, your invites; the header is the picture friends see behind your card), Voice and Video (Voice: the call's devices and how far shared audio is turned down while someone talks; Video: the audio tracks that go out with what you share), Sound Board, Stickers, Studio (Connections, Canvas, Audio, Output; there while the Stream Studio plugin is on), LLM, System (Theme: a pattern behind the app, drawn in a gradient or the theme's colors, with the panels and menus see-through over it, and with your own pattern and gradient files added at the foot of its two lists (a file is a script that draws on a canvas or is written as shaders; it runs closed off from the app; the [AW Pattern Tool](https://ionrevy.github.io/AW-Pattern-Tool/) is the site for writing one, with the format's guide); then colors, fonts, borders, radius, spacing, the shadow and shade, and the status colors, with themes to choose from, save, import and export; Audio: how loud the app's own sounds are; Hot keys; Network; Plugins: extra parts of the app, each off until switched on: the built-in Stream Studio and Web Widgets, and plugins added as .awp files with **Add a plugin**; the bug at the top right is developer mode, which reads a plugin from where its build leaves it and gives it a reload; a plugin with settings, or with something missing, has a settings glyph beside its switch, with a red bubble when something it needs is not on this PC, and its window lists what is missing with a link to get each; see Plugins/PLUGIN-FORMAT.md), Privacy (blocked people, and the two ways to start over) and About (the credits, the app's version, and **Check for update**: pressed, it asks this project's GitHub page once for the latest release; a newer version is named, and pressing its name opens the releases page in your browser; nothing is downloaded or installed, and nothing is checked unless you press it). The window is as tall as the app's window allows and keeps its width. **Audio** has a slider for all of the app's sounds together and one each for the friend request, a mention, the ringer and the voice chat's join and leave sounds (those two share one), from 0 to 100%, where 100% is the sound as loud as its file; letting a slider go plays its sound. They play on the speakers chosen for calls. **Hot keys** lists the key binds and lets you change them: click one and press the keys, **Clear** leaves it with none, **Default** gives back the ones it came with. Keys given to one bind are taken from the bind that had them. Opening the group in a place is two boxes: the keys held, and the 1 to 9 they are held with. The binds work while the main window has the keyboard. In **Theme**, **Save as** asks for a name; one of your own themes with that name is replaced, one that comes with the app cannot be. The font is chosen from the fonts installed on the PC, and the group name has a text size of its own. **Privacy** holds the two ways to start over. **Reset App** resets every preference and removes saved themes; your ID, friends, groups, chats, stickers, sound buttons, recordings and clips stay (a custom server's stream key is a preference, and goes; your sign-ins to Twitch, YouTube and Kick stay, and go with Delete All Data). **Delete All Data** removes everything the app keeps on the PC; recordings and clips are spared. Each asks for your name before it works, and restarts the app. Three glyphs at the bottom of Privacy: the bug switches **debug mode** on or off (on, the app restarts and writes everything it prints to `%APPDATA%\Anchor Watch\debug.log`, which is the file to send when something goes wrong), the folder shows that file, and the brush **cleans up**: logs, the rewind cache, the Studio's clip buffer, old emote pictures and leftovers of removed plugins are deleted, and nothing of yours is (your ID, friends, groups, chats, preferences, themes, stickers, sound buttons, plugins, recordings and clips stay). Nothing in the app shows a popup when pointed at.

Icons are the SVG files in `Icons/` and are built into the app. To change one, replace its file (same name) and rebuild.

### Security

Your identity is two keys made on this PC (`identity.bin`, protected by Windows); your ID is a hash of them, so no one can claim it without them. Everything between friends is encrypted end to end and signed: friend requests, group changes, chat, files, voice and tunnel signaling, and the per-friend token your node gives each friend in one of those sealed messages. Requests to your node for status, thumbnails, sound bites, sound plays and a group channel's stream must carry that token, so only friends and group members get them. The same requests travel over TCP to your signaling port or over UDP on your media port; both are checked the same way, and a request from outside your network gets at most one small datagram back until it proves it can receive. What is still plain on your network is the mDNS announcement (your name, this run's code and your node ID) and the `/v1/info` answer, which any device on the LAN can see and nothing proves; a friend is only known to be at an address once a sealed message to them was answered there. A member removed from a group cannot get back in by themself or with an old invite link; invite links work for 7 days, can be revoked, and the list under the invite link shows how often each was used. Reachability from the internet is off by default (Settings → System → Network). The note of where you are on the BitTorrent DHT is encrypted with a key only your friends and group members hold (a new one is made when you block someone or take them out of a group) and signed, so nobody else can read it or plant a false one.

### Threat model

What the app protects, from whom, and what it leaves open. The paragraph above says what is built; this says what it is meant to hold against, so you can decide what to trust it with.

**What is protected, and from whom**

- **Your identity.** A profile is two P-256 keys made on this PC, one to sign and one to agree on secrets with each friend. The private halves are in `identity.bin`, encrypted with DPAPI, so only your Windows account can read them. Who you are to a friend is the hash of those keys: a message that names your ID without the keys behind it is dropped, and making keys for a chosen ID would take about 2^64 tries. The six safety words on a friend's card are worked out from both sides' keys; compare them once and you know nobody is in between.
- **Everything between friends.** Every message between friends is sealed for its reader alone (a secret agreed with ECDH, AES-256-GCM, bound to who sent it and whom it is for) and opens only once: a message already seen is refused, and so is one stamped more than five minutes from this PC's clock. Each link between two friends also agrees an ephemeral key at the start of a session and forgets it when the session ends, so a stolen key file exposes the identity, not past conversations; the first message of each session (the hello, which carries the node token, the signed address record and any relay credentials) still goes under the long-lived secret, so that much is not forward secret.
- **Your node.** Your node makes a token for each friend and hands it over inside a sealed message; every request to your node for status, thumbnails, sound bites, sound plays or a channel must show it, so a code alone lets no one in from the internet. A request from outside your network must carry this run's code, and one that names a member must carry that member's token too; a stranger with the code sees only what is shared with everyone. A member taken out of a group cannot come back by themself, and an old invite link does not let them in; only a member can add them again. Wrong codes from one address outside your network are counted, and the address is turned away after ten in ten minutes; every address on the internet also gets only so many requests per while (2000 in ten seconds), whatever they carry.

**Friend codes**

- A friend code is the whole secret: twelve characters, 60 random bits, turned into keys by a derivation made slow on purpose (300,000 rounds of PBKDF2), so each guess costs a good part of a second of computing. Someone who watches the DHT sees a public key and sealed bytes, and would have to run that derivation for every code there could be to open one; at the scale of a few friends' codes that is out of reach, and a code is useless after one use or one day anyway. What a broken code would give is your name, keys and addresses, and, only if the breaker beat your friend to it, an accepted friendship you would see in your list.
- Whoever holds a code can also put another invite in its place. That is why a code is for one person and one use, why the invite says when it runs out, and why your copy looks at what is behind each code before it refreshes it and takes the code back, with a notice, if it is no longer yours. For a group of people, give each a code, or use a link.

**The relay and the forwarding friend**

- A friend who runs **Help friends connect** carries your calls and streams through their PC, but only as DTLS-SRTP, which they cannot open. What they learn is who talks to whom, when and how much.
- A friend who passes your requests on (the card says "Through Ana") sees the node-level requests they carry, a join's offer for one, as the rendezvous server always did. A sealed message passing through them stays sealed for its reader; the friend sees only that one went by.
- Relay credentials are good for two hours and go only to friends and group members, inside sealed messages. The relay sends only to addresses on the internet, never into the relaying PC's own network and never to itself, so it cannot be used to reach what sits next to it.
- Everything one friend does for another has a budget or a cap: the bytes relayed per second (the cap in Settings → System → Network; what does not fit is dropped), the requests passed on per contact per ten seconds and their size, the punches passed on per contact, the requests being answered at once.

**The DHT**

- Public: that a sealed record exists under a key, which only your contacts can tie to you (a random key of its own, not your ID); that someone looked that key up, though not who; and that a note was left in a mailbox whose name only the two of you can work out.
- Not public: what the record says. It is sealed with a key only your friends and group members hold, carried to them inside sealed messages, and a new one is made when you block someone or take them out of their only group with you, so a blocked person loses your addresses. The record is signed, so a DHT node cannot plant a false one or put an old one back.

**What is not protected, and known limits**

- Metadata. Who talks to whom, when and roughly how much is visible to a forwarding friend, a relay, the other nodes of the DHT and anyone who can watch your network.
- A friend who turns against you keeps everything you ever sent them, and can show it to anyone. Blocking stops what comes next, not what went before.
- On your own network, the mDNS announcement (your name, this run's code and your node ID) and the `/v1/info` answer are plain; any device on the LAN can read them.
- Signaling over TCP to a forwarded port is plain HTTP: sealed messages stay sealed on it, but a join request and its answer are readable on the way, as is the same request when a friend passes it on.
- The STUN servers (Cloudflare's and Google's) learn your address, and that something asked from it; nothing more goes to them.
- TURN over TCP is not built: a network that blocks UDP out cannot use a relay, a friend's or the rendezvous server's.
- No one outside the project has audited the code or the design.
- The cryptography is Windows' own (CNG: P-256, AES-256-GCM, SHA-256, and DPAPI for the key file). That is why the app is Windows-only, and why there is no crypto library of its own to keep patched.
- The parsers for what comes in off the network have tests that feed them deterministic garbage; there has been no fuzzing campaign.
- Two PCs whose clocks are more than five minutes apart refuse each other's messages until one is set right.

**If a key file leaks**

A copy of `identity.bin` opens only with your Windows account's secrets, but whoever has both can be you to your friends and read what is sent to you from then on; what was said before stays closed to them. Delete `identity.bin` and start again, then re-invite your friends: you are a new person to them, with new safety words, and they should delete the old you from their friends.

### The Studio and going live

Every Anchor Watch that is open is a node: it announces itself on your LAN, has a six-character code (such as `K7Q-4MZ`) for this run, and serves its own **channels**. A channel is one video source: a monitor ("Monitor 2"), an app's window (the app's own name, such as "Fortnite"), a camera ("GoPro Webcam") or an external source (below), numbered in the order added, up to 8. Sharing in a call makes one channel per source you pick; the Studio makes one for its program.

The Stream Studio is a plugin: switch it on in Settings → System → Plugins. Its panel then sits under the member list, with the live icon (red while you are live) and **Launch Studio**. Launching it slides the groups away, widens the channel panel into their place (it is empty in the Studio for now), puts the Studio where the chat was (the chat slides up and off, showing the Studio behind it, in the same time as the rest) and the live chat of the Twitch, YouTube and Kick accounts you are signed in to where the members were (with subscriptions, money and follows as lines among the messages, and a box to answer as yourself), and grows the panel upward to show **Record** and **Go Live**; **Close Studio** runs all of that backward.

The Studio is the **preview** (what streams and records) and three panels under it. **Scenes** lists the scenes by name; the one on the program has a bar at the panel's edge, and a double-click renames one. A click on another scene picks it as the **next** one: it comes in beside the live picture (which makes room), with an arrow between them and **Switch** under them, and Sources and the canvas then work on it, so a scene is set up before anyone sees it. Switch sends the live picture off to the left while the next one takes its place, and the bar flashes until it is there; clicking the picked scene again, or the live one, lets it go the way it came. With **Preview scene before transition** off (Settings → Studio → Canvas), a clicked scene goes live at once. **Scene transition** on the same page sets how a scene takes another's place in what is streamed and recorded: **Instant**, **Fade** (the old scene fades into the new one), **Color fade** (out to a color you choose, then in from it), or **Cover**, an image or a video shown over the canvas while the scene changes under it. A fade, a color fade and a cover image take the time set in milliseconds; a cover video plays once at its own length, 30 seconds at most, without its sound. A slider sets how far into the cover's time the scene changes. An image keeps its see-through parts; a video always covers the whole canvas, because Windows does not give a video's see-through parts. If the cover's file is gone, scenes switch at once. **Sources** lists the scene's video sources, layered with the first on top, and under a divider the audio sources; **+** asks Video or Audio. Video opens a window with a preview, the tabs Desktop, Application, Camera and Other (RTMP and SRT servers started there), the tab's sources and Add; Audio opens one with the audio inputs on the left and what the PC plays (everything, or one application) on the right. The eye switches a video source off without removing it. Scenes and sources are put in order by dragging a row's grip onto another row. **Audio** has one bar per audio source: it fills with how loud the source is, and the upright bar behind it is the volume, moved by dragging along the bar; the speaker to its left mutes the source. **Go Live** sends the program to every service switched on in Settings → Studio → Connections, up to four at once: the picture is encoded once and each service gets the same stream. A service that is on has a bar under its name there, and each has its own **Stream to** switch. Twitch, YouTube and Kick are signed in to there (**Sign in** opens the service's own page in your browser; Twitch shows a short code to type on it), and the app asks the service for the stream's address and key itself each time you go live, so there is no key to copy. **+** adds a server of your own, with its address and stream key. Each connection is retried or stopped on its own, and its state shows beside its switch while you are live. A custom server's stream key is never shown once saved, and its address is hidden unless you are typing in it. **Record** is two buttons in one: the wide part starts or stops it, and the arrow past the divide lists the other thing it can be, **Clip Buffer** (only the last minutes are kept, for clips) or Record again; what it was last is remembered. While the Studio is open, the panel at the bottom left stays, with or without a call: without one it is mute, deafen and a settings button that opens the Studio's settings. It rises from the bottom when the Studio opens, as it does when you join a voice channel. The clip studio's timeline opens on the last two minutes. The arrows under its ends move it towards older or newer footage, a quarter of what it shows at a time (30 seconds of two minutes), and the part chosen moves with it. The two buttons to its right show twice as much, up to the whole recording, or half, down to two minutes. The gap between the preview and the three panels is dragged up or down to give either more room, and the left panel has a width of its own while the Studio is open, down to the live chat's narrowest. A stream or recording carries on with the Studio closed. The program is a channel of this PC's that is never offered to your group.

The preview is also the **canvas**. Every video source of the scene has a frame on it: click a source there or in Sources to pick it, drag it to move it (Shift: along one line only), drag a corner to size it with its shape kept or an edge to stretch it, and drag the handle over its top to turn it (it catches at every quarter turn; Shift: in steps of 15°). While sizing, **Shift** does the other of the two (a corner stretches, an edge keeps the shape) and **Ctrl** sizes it from its middle; the two can be held together. With **Alt** held, a corner or an edge **crops** instead: the picture stays where it is and the edge cuts into it, or gives back what was cut. That changes the source's crop effect, adding one if it has none. What is moved, sized or cropped snaps to the canvas's edges and middle and to the other sources' edges and middles, with a line where it caught; Ctrl holds that off while moving, and Settings → Studio → Canvas has **Snap sources while moving and sizing**. The arrow keys move the picked source a pixel at a time, ten with Shift. A right-click on a source has Fit the canvas, Stretch over the canvas, Put in the middle, the two mirrors and Turn upright. A new source is as large as fits, in the middle. The layers are drawn on the graphics card and the result is encoded once, so moving a source restarts nothing. The drawing is done with wgpu (on Direct3D 12); capture and the encoders stay on Direct3D 11, and the two share each picture on the card instead of copying it; a source new to the scene is opened beside the picture, which never waits for it (a camera appears a second or two after it is added), and one that two scenes share stays open when one scene is switched for the other.

Pointing at a source in Sources shows **Effects** beside the bin. It opens a window with the source on top as its effects leave it, the source's effects on the left and the picked effect's settings on the right. **Add** lists the effects there are. They are layered like sources: the one on top of the list is applied last, over the ones under it; a grip drags one to another place, the eye switches one off, the bin removes it. For a video source: **Color** (brightness, contrast, saturation, hue, a tint, opacity), **Sharpness**, **Crop** (the edges cut away: what is left is the source from then on, and stays where it was on the canvas), **Mask** (a rectangle with rounded corners, an ellipse, or any image, whose white stays and whose black goes; with a position and a size of its own within the picture, a soft edge, and inverted if wanted), **Chroma key** (one color made see-through, for a green screen, with the color it spills on what stays taken out), **Levels** (exposure, white balance, highlights and shadows, the black and white points, gamma), **Color table (LUT)** (a look from a `.cube` file or a picture of the table), **Grayscale**, **Blur**, **Pixelate**, **Vignette**, **Drop shadow**, **Outline** and **Glow** (drawn round the source's shape, outside it: put them after a crop or a mask), and the looks **CRT**, **Old film**, **Glitch**, **ASCII** (the picture made of characters, from a group of them to choose or your own) and **Dots**. Every video effect but a crop and the three drawn round the source has **Crop effect**: a rectangle or an ellipse with a horizontal and a vertical position, a size and a soft edge, in which the effect shows while the rest of the picture stays as it was (or, with **Invert crop**, the other way round), so a blur or squares can hide one part of a screen. A camera source's effects always start with **Camera**: the camera's own settings, as far as it offers them (brightness, contrast, saturation, sharpness, white balance, backlight compensation, gain, exposure, focus, zoom, pan, tilt), each a slider over the camera's own range, with **Auto** where the camera can set it itself. They are changed in the camera, before any effect, so they are the same wherever that camera is shown; the entry cannot be removed or moved. What you set is kept for that camera and set again each time it is opened, and **Camera's defaults** puts everything back. For an audio source: **Gain**, **Noise gate**, **Noise suppression**, **Compressor**, **Limiter**, **Equalizer** (bass, middle, treble) and **High-pass**. Noise suppression turns down what is not a voice (a fan, a PC, the street), while you talk too. It has nothing to set, and the sound comes out 10 ms later. It is RNNoise (the nnnoiseless Rust port), made for a room's noise: a loud hiss or music is not what it is for. Calls have the same suppressor on their microphone (Settings → Voice and Video → Voice).

The Studio's sound is its own. Voice shares and the Studio are two apps on the same hardware: they share the mute button and nothing else, so the Studio's audio sources are not the tracks of Settings → Voice and Video → Video, and neither changes the other. The Studio's audio sources are the same in every scene, unless **Use unique per scene audio sources** is on (Settings → Studio → Audio): then audio sources are added to and removed from each scene on its own and only the live scene's sound, while a source in several scenes stays one source, listed once in Settings with one volume and one set of tracks. Each is in any of **six tracks**, set in Settings → Studio → **Audio**, which lists every source with an eye (shown in the Studio's Audio panel or not), its name, the same bar as the Studio's Audio panel (how loud it is now, while the Studio is open, and its volume, with the percentage beside it) and the six tracks. Streaming sends one track, chosen in Settings → Studio → Output → **Streaming** and shown in the theme's love color (red in the built-in themes) wherever the six are; a recording keeps the tracks chosen in Output → **Recording**, each on its own. A track that is chosen has a solid border, one that is not a dashed one. A new source starts on track 1.

A window channel shares only that window, even when other windows cover it. If it is resized, it is scaled to fit with black around it; if it closes, viewers keep its last picture until you choose something else. Windows draws a yellow border around what is captured with WGC, and only Windows 11 can leave it out (see Capture method under Audio tracks). A game in exclusive full screen may show black: switch it to borderless window mode, or share the monitor. **Corner** shows a second monitor or window in a corner of a scene's picture.

Nothing is encoded or sent until someone watches: a channel's picture starts when its first viewer arrives (or the Studio previews it, or a stream or recording wants it) and stops 10 s after the last one leaves, so channels nobody watches cost nothing. At most five channels run at once: more hardware encoder sessions at once crash now and then on the test PC's driver. Taking a channel's thumbnail turns a camera's light on briefly; screens and windows are taken without Windows' yellow border.

**How a stream travels**: you send each channel straight to its first viewer; a member who watches it passes it on, untouched, to up to two others, and a new viewer takes it from whoever is nearest to your capture by measured delay, so your upload carries each channel once however many watch. When someone stops watching, whoever got the channel from them moves to someone else at once; someone whose own stream dropped takes nobody in, and after 2 seconds sends the people watching through them on to find another way. A viewer told there is no room tries again within a second. While watching, a viewer moves to a nearer member only when that gains at least 25 ms, has done so for 20 seconds, and at most once a minute. A viewer whose path keeps failing falls back to a stream straight from you. The app chooses the path by itself; there is no switch for it in the window.

The first time Anchor Watch runs, Windows Defender Firewall may ask whether it may communicate on networks. Allow it on private networks, or friends cannot reach you. It listens on TCP port 47800 for friends' messages and the group's requests and on UDP port 47800 for media (other free ports if those are taken), and, while you have external sources, on TCP 1935 (RTMP), UDP 9000 (SRT) and UDP 8554 (a GoPro's webcam mode).

### Game share

The gamepad button of a call opens Game share: pick an open application (or the Remote desktop or Controls only tab), how it goes out (resolution, frame rate, bitrate) and what people play with (the keyboard and mouse, or Xbox or PlayStation controllers), and press Start. It becomes the one thing you share. A widget at the top of the chat lists who is in the call; switch on the people who may play. They watch your stream in full screen and click the picture, and their keyboard and mouse are then yours until they leave full screen (they hold Esc).

What they press reaches your PC only while the game is in front, their mouse stays inside its window, and the Windows keys are never passed on. A game that runs as administrator takes no input from an app that does not, so Anchor Watch would have to run as administrator too. With "Controls only" nothing you share changes and input goes to whatever is in front, with the mouse free to reach all of the PC: switch on only people you trust with that.

Controllers need a plugin on your PC that makes them (one with a controller part, added in Settings → System → Plugins) and whatever driver that plugin uses; the people playing need neither. Each person whose controller you switch on is then a controller on your PC, up to four: always the kind you chose, whatever they hold (a keyboard and mouse are made into one too). "Everyone plays as one controller" in the widget makes them one, for a game that takes only one. Their keyboard and mouse stay theirs, and there is no rumble.

**Remote desktop** (the window's second tab) shares one or more of your screens, each as its own stream, and lets the people you switch on control your PC through them: they watch a screen in full screen and click it, their pointer over the picture is then your pointer on that screen, and what they type goes to whatever is in front, the Windows keys included. Nothing keeps it to one application, so use it with people you trust; the window says so before you choose a screen. Windows does not let one program control another that runs as administrator, or its own sign-in and permission screens.

While playing or hosting, Ctrl+Shift+G (a hot key you can change) opens and closes the game share's overlay over the game.

**Games** (the window's fourth tab) are of another kind: small games that plugins bring, played together inside the call, with nothing of your PC shared. Pick one and you are its host; the others press **Join** in the widget that appears. Everyone needs the same plugin in the same version. The app has no games of its own. A game's page is closed in: it cannot reach the internet, your files or the rest of the app, and what it keeps (saved games, pictures) is in `%APPDATA%\Anchor Watch\game-files`.

To try what the back end does without anything being pressed: a debug build started with `AW_GAME_DRY=1` only counts what it would hand to Windows (`game_status`).

### Encoders

Shares in a call are encoded with H.264 by **Automatic**: a hardware encoder on the graphics card Windows uses first, else one on any other card, else software. The Studio's streams and recordings use the encoder chosen in Settings → Studio → Output, where every hardware encoder on every card is listed by name (NVIDIA NVENC, AMD's, Intel Quick Sync, so a PC with Intel graphics next to an NVIDIA card can use either), and **Software** is Windows' own H.264 encoder on the processor, for PCs without a hardware encoder. The same page sets the rate control (CBR, as Twitch, YouTube and Kick ask for; VBR; or constant quality, best for recordings), the bitrate, the keyframe interval, the encoder's speed and the H.264 **Profile** (High, Main or Baseline), for streaming and for recordings (recordings and the clip buffer share one set of settings; **Cached recording length** sets how much the clip buffer keeps). **B-frames** is there but only 0 can be chosen. The Studio's preview is a picture of its own: the canvas made smaller and at fewer pictures a second than the program, so the Studio open costs little. The buttons at the preview's bottom left set it: the eye hides the preview altogether, then its size (the full canvas, half or a quarter) and its pictures a second (60, 30 or 15). None of this changes what is streamed or recorded. The program itself is encoded only while it is streamed, recorded or watched; going live or starting a recording starts that encode without the sources starting again. Also there, and Settings → Studio → Canvas sets the canvas's size, the frame rate, and how a source drawn smaller than it is gets filtered (Fastest: bilinear; Balanced: smaller copies of the picture blended, smooth however small it is drawn; Sharpest: the same with the card's anisotropic filter). Software encoding takes about one processor core per 1080p60 channel and may not keep 60 fps at 1440p (about 48 fps on the test PC, fewer with a game running). It cuts each picture into as many slices as half the processor's threads (at least 3, at most 8): as fast as using every thread, on about 40% less processor time, which leaves room for playing the stream or a game on the same PC. `AW_SW_THREADS` sets the count, for measuring. AMD and Intel encoders have not been tried yet: the test PC has neither.

Also on that page: **Quality preset** (P1, fastest, to P7, best) and **Two-pass mode**, which only a plugin's encoder does. A plugin with an encoder part encodes through a card maker's own interface while it is on, and Windows' encoder takes over a stream it refuses. Plugins also bring HEVC (H.265), which the app does not have by itself: with an HEVC encoder part on, a recording can be HEVC (it is H.264, with a note, if there is none; what is streamed is always H.264), and **Share in HEVC when everyone watching can show it** (Settings → Voice and Video → Video, off unless switched on) sends a call's shares in HEVC while every viewer has an HEVC decoder part on, and in H.264 otherwise. **Graphics card preference**, on both pages, is Windows' own setting for which card the app runs on (Let Windows decide, Power saving, High performance) and takes effect the next time the app starts.

### External sources

Pictures and sound from other devices can be channels like any other. In the share picker's **Other devices** tab, or the Studio's **Other** sources, **Start RTMP server** or **Start SRT server** gives an address and a key of its own to send to; a source that is receiving can be shared in a call or put on a scene.

A device that encodes its own H.264 is **passed through**: its stream goes to viewers as it is, with no decoding and no encoder session on your graphics card. That needs Baseline, Main or High profile (8-bit 4:2:0, which every player decodes) and no B-frames. Anything else is decoded and encoded again at your quality, and the source says why: MJPEG cameras, 10-bit or 4:2:2 video, and streams with B-frames (set B-frames to 0 in the sending program, or use the zerolatency tune, to pass it through). A passed-through device keeps its own keyframe interval, which nobody can ask it to change: a viewer who joins or loses packets waits for its next keyframe, so set it to 1 or 2 seconds on the device. Its sound is still turned into Opus for viewers.

- **A streaming program on another PC, or anything that sends RTMP** (a GoPro's live stream from the Quik app's RTMP option, a phone app): start the RTMP server, then in the sending program choose a custom server and type the server shown (`rtmp://<this PC's address>:1935/live`). A server starts with no stream key, so anything on your network that reaches it can send; **Add key** gives it one, and then only a sender with the key is taken. H.264 with AAC sound; B-frames are taken (the stream is then encoded again, see above).
- **SRT** (any encoder that sends it): start the SRT server; send to `srt://<this PC's address>:9000` with the stream ID shown (as one address: `srt://...:9000?streamid=<id>`).

The back end also receives IP cameras by `http://` link (MJPEG, MPEG-TS, single JPEG pictures) and a GoPro in webcam mode at an address it is given (Open GoPro), but the window has no buttons for those yet. None of this has been tried with a real device: the receiving was tested with Anchor Watch's own RTMP and SRT output and with synthetic camera streams.

### Sound board

The sound board button sits in the corner of the window, and on the call widget while you are in a voice channel; it opens the board as a panel. Your buttons come first: press the icon to play the sound for you and for every friend in your group, streaming or not; Edit changes it, right-click deletes it. Then a divider and friends' buttons, friend by friend in alphabetical order, those online first and a divider before the rest, each with a volume for this PC only and a switch to hear it or not. **Copy**, beside a button of a friend who is online, asks their PC for the button and makes it one of yours; a friend gives one copy every 10 seconds, and the app does not ask sooner. In Settings → Sound Board, **Intro** chooses one of your buttons to play by itself whenever you join a voice channel; the others hear it in place of the join sound, unless they switched your intro off for themselves. A sound belongs to the call it was played in: it stops when you leave the voice channel, and a friend's stops when they leave theirs. With the sound board open, drag an audio file onto it (MP3, WAV, M4A, Ogg, FLAC), or use Add in Settings → Sound Board, and give the new button a name, an emoji, an optional crop (at most 15 seconds) and a volume up to 200%, then Save. A button cut from a longer sound keeps that sound on this PC (`sounds\sources`, never sent to friends), so Edit can choose another part of it.

Buttons are Ogg Opus files in `%APPDATA%\Anchor Watch\sounds`, named by their ID: `UserName_000`, from your name and the lowest free number. Each also gets a random two-digit age when made. The name, ID, age, emoji and volume are kept in the file's own tags. Friends can mute one of your buttons; if you delete it and make another with the same ID, it gets a new age, so friends hear the new one. Friends' buttons are kept in `sounds\friends` and fetched ahead, so they play at once.

### Settings → System → Network

Friends reach you on your own network, at the address they last saw you, and over the app's media port (UDP) at the address the internet sees for it: Anchor Watch asks a STUN server for that address when it starts and keeps it on your card, and friends try it along with the others. Your copy tries everyone once when it starts (and once more when this PC moves to another network): every address they had, then a word through a friend you both have, or a note on the DHT, that they should send to you at the same moment, so two PCs behind ordinary home routers find each other without anyone forwarding a port. It does the same when the PC wakes from sleep or the internet comes back after being gone. After that it leaves a friend who did not answer alone, rather than knocking every few seconds: it tries them again when you open their chat or write to them, and they reach you the same way when they start. What you write to someone who cannot be reached is kept in the chat with a note under it (their name, that they are offline, and that the message will send once they are reachable again), waits across restarts, and goes by itself the moment they are linked; in a group it waits only while no one in the group can be reached. The one thing that still happens in the background is a look, every couple of minutes, at the DHT mailboxes of friends who are offline, since that is where their word arrives when nothing else gets through. A PC with an IPv6 address on the internet is also reached straight at it, with no router in the way, when the other PC has one too. Routers that give every connection a new port (some mobile networks, some providers' shared addresses) may still need one side to let friends in. A friend's card says which way you reach them. A signed note of where you are, readable only by your friends, is also kept on the BitTorrent Mainline DHT (the network every torrent client takes part in; nobody runs it), so a friend who moved, whom nobody you both know has met since, is still found; the switch for that is in Settings → System → Network too. When none of a friend's addresses can be reached, a friend you both have passes your requests on to them and brings the answers back (their card then says "Through Ana"), and your calls and streams with them go through a friend's relay, if a friend has turned one on; two friends with no such friend in common and both behind routers that give every connection a new port cannot connect, and the switch below on either side fixes that. **Let friends reach me from other networks** is off by default: on, Anchor Watch also asks your router to forward the app's two ports to this PC (UPnP, PCP, or NAT-PMP, whichever the router answers), whether or not you are streaming, and keeps them forwarded until you switch it off. The page says what came of it: **reachable**, with your address on the internet; a **shared address**, when your internet provider hands one address to many homes (CGNAT) or a second router sits in front, so the router cannot forward to this PC; **not forwarded**, with the two ports to forward by hand to this PC's address in the router's settings; or **no internet**. From outside your network, your node answers only requests that carry the code or a friend's token, and an address that keeps guessing is turned away for a while.

**Help friends connect** (off by default) runs a relay on this PC for your friends and the people in your groups: their calls and streams with each other go through it when their routers keep them apart. It needs the switch above, with the router forwarding (eight more UDP ports are asked for, one per friend relayed at once). Friends get time-limited credentials for it inside sealed messages, nobody else; the relay sends only to addresses on the internet, never into your own network; and it uses your upload for every relayed stream, up to the cap you set (8 Mbit/s unless changed; what does not fit is dropped and the viewer's quality adapts). The page lists who is using it right now and how much.

To see what your network offers without changing anything (your address, your router, the address the internet sees, and whether the router answers UPnP, PCP or NAT-PMP):

```bash
cargo run -p aw-transport --example reach
```

Add `-- --forward` to have it forward TCP and UDP 47800 for 30 seconds and remove them again.

**The rendezvous server**, also set in Settings → System → Network, is optional and only helps viewers of your streams and the relay: it does not bring friends to you, they reach you on your network or at their last address for you. Streamer and viewers set the same one. While friends from other networks are let in, your node registers its code there, and a viewer of your stream who cannot reach you on their own network asks the server instead. The server only passes the joining messages along; the stream goes straight between the two PCs, and works through most home routers without forwarding any ports. It takes about a second longer to connect than on a LAN.

To run a rendezvous server (any small Linux or Windows machine with a public address):

```bash
cargo build -p aw-rendezvous --release
```

```bash
./target/release/aw-rendezvous --listen 127.0.0.1:47900 --trust-proxy
```

Put it behind HTTPS, so the joining messages cannot be changed on the way, for example with Caddy, which gets a certificate on its own:

```bash
caddy reverse-proxy --from rdv.example.com --to localhost:47900
```

Then set `https://rdv.example.com` as the rendezvous server in the app.

**The relay**: when streamer and viewer cannot reach each other directly (both behind routers that give every destination a new port, or behind an internet provider's shared address), the stream goes through a relay. Run it with the rendezvous server by giving it the server's public address:

```bash
./target/release/aw-rendezvous --listen 127.0.0.1:47900 --trust-proxy --relay 203.0.113.9
```

It listens on UDP 3478 and relays from ports the system picks, so the server's firewall must let UDP in. The rendezvous server hands out short-lived credentials for it, only to nodes that registered and to viewers of a live code. To use another standard relay instead, such as coturn with `use-auth-secret`, give `--turn relay.example.com:3478 --turn-secret <the same secret>`. Every relayed viewer's stream passes through the relay, about 6-10 Mbit/s each.

The connectivity redesign that does without a rendezvous server or port forwarding is described in [DECENTRALIZED.md](DECENTRALIZED.md); all of its steps are built (the rendezvous server and its relay remain as an option).

### Sending to a server (WHIP, RTMP, SRT)

The Studio's **Go Live** sends the program to the places switched on in Settings → Studio → Connections: Twitch, YouTube and Kick, each through the account you signed in to there, and custom servers by their address and stream key. The back end speaks three protocols:

- **WHIP** (WebRTC ingest): MediaMTX, Cloudflare Stream, Broadcast Box, and services that take WHIP: the WHIP address and the stream key.
- **RTMP**: Twitch, YouTube, Kick, Facebook, Restream and most streaming servers: the server address the service gives you (`rtmp://…` or, for a secure connection, `rtmps://…`) and the stream key. The key can also go at the end of the address.
- **SRT**: MediaMTX, SRS and other SRT receivers: the address (`srt://server:port`), and the stream ID and passphrase if the server uses them (the address may carry them too, as `?streamid=…&passphrase=…`, and `&latency=` in milliseconds for long distances). An address with no server, such as `srt://:9000`, waits for a receiver to connect to this PC instead.

The badge over the program says how it goes (LIVE and the bitrate). The stream carries the program's picture and one mix of the audio tracks you put in it (services take a single track). If the connection drops it tries again on its own; if the server refuses the key, the stream ID or the passphrase, it stops and says so. Keys and passphrases are saved and not shown again.

To try them without a server, run one on this PC that counts what arrives, and send to it:

```bash
cargo run -p aw-transport --example whip-sink
```

```bash
cargo run -p aw-transport --example rtmp-sink -- 127.0.0.1:1935 my-key --record rtmp.mp4
```

```bash
cargo run -p aw-transport --example srt-sink -- 127.0.0.1:9000 --record srt.ts
```

They take `http://127.0.0.1:47960/whip/live`, `rtmp://127.0.0.1:1935/live` with the key `my-key`, and `srt://127.0.0.1:9000`. The RTMP and SRT servers save what they got, which any player can open.

[MediaMTX](https://github.com/bluenviron/mediamtx) takes all three: `http://<server>:8889/<path>/whip`, `rtmp://<server>:1935` with the path as the stream key, and `srt://<server>:8890` with the stream ID `publish:<path>` (and a passphrase if the path has `srtPublishPassphrase`).

### Signing in to Twitch, YouTube and Kick

Settings → Studio → Connections has a tab for each service. (This build cannot sign in yet: the app's registrations with the three services are not filled in, and every sign-in says so.) **Sign in** opens the service's own page in your browser: you type your password there, never in Anchor Watch, and approve what the app asks for (reading and sending your chat, your subscriber count and events, and your stream key). Twitch shows a short code in the app to type on its page; YouTube and Kick send the browser back to the app by themselves. Everything then goes straight from this PC to the service: there is no server of Anchor Watch's in between.

- **Chat and events** are read while the Studio is open or a stream is sent, and shown in the Studio's live chat. Plugins that ask for it are told them too: an automation can answer in chat as you or show, hide and switch things in the Studio, and a plugin's sources can draw what happens (a goal, a chat panel) on your scenes.
- **Counts for goals**, on the same page, are what plugins' goals show: your subscribers and members, and since the last reset new ones, follows and money. Bits, Kicks and each currency of Super Chats are counted on their own and never added together. **Reset the counts** starts them over.
- **Going live** needs no stream key: the app asks the service for the address and key as your account.
- **YouTube** gives every app a daily allowance that all its users share. Anchor Watch asks for chat only while a broadcast is on, every 10 seconds at most (slower when chat is quiet), and sends at most 30 chat messages a day; the Connections page shows how many are left. When Google says the allowance is used up, chat stops until it is renewed (midnight, Pacific time) and the page says so.
- **Kick** has no way for an app on a PC to be sent events, so its chat is read from the same public chat socket its own site uses. If Kick will not give your chat room's number, the page asks for it (**Chat room ID**); sending and streaming work either way.

A debug build can play made-up chat and events from a file (`AW_FAKE_EVENTS`, one JSON object a line; `crates/aw-services/src/fake.rs` has the format), which is how the live chat and plugins are tried without an account.

### Audio tracks

Settings → Voice and Video → **Video** lists the sound that goes out with what you share, one track each, up to six. Every track is sent and kept, so clips have all of it; viewers hear only the tracks set to play for the picture they watch. The usual set is track 1, your **Microphone**, and track 2, the voice chat (Anchor Watch's own calls, or another voice chat program), both **Clips only**: viewers hear you in the call already. With **Add a track for each screen or app I share** on, a shared screen adds a **Desktop** track (everything you hear) and each shared app a track of its own, playing **With its picture**. Add microphone, Add desktop and Add an app add more; apps are listed once they have played sound, and a track for an app that isn't running waits and starts when it does. Each track has a name, a level and **Who hears it**: Clips only, With its picture or Always. Tracks can be changed while live, but adding and removing waits until you stop sharing. These are a share's tracks; the Studio has audio sources of its own. Below the tracks, **Capture method** chooses how screens and windows shared in calls are captured: **DXGI** (Desktop Duplication, the usual choice: nothing is drawn on the screen) or **WGC** (Windows Graphics Capture, which marks what is captured with a yellow border; **Hide the yellow border** asks Windows to leave it out, which Windows 11 does and Windows 10 cannot). In the Studio every screen, window and game source has its own choice, asked when the source is added. With DXGI a whole screen is copied as it is shown. An app's window is cut out of its screen's picture while nothing lies over it, just as smooth, and printed by Windows while something does, at 10 pictures a second shared between all such windows. A picture cut out of the screen goes out only if the window looked the same before and after it was taken and has done so for half a second, so what lies over or behind the window is not shown. A full-screen game that is not the window in front counts as covered, by the taskbar: share its screen instead. A screen on another graphics card, or a window that prints black and starts covered, is captured with WGC and has its border. A whole screen shown by an AMD graphics card and captured with DXGI is taken with AMD Direct Capture where the driver has it: it never draws the border (not yet tried on an AMD card).

To see which apps and inputs this PC offers:

```bash
cargo run -p aw-capture --example sources
```

If the connection drops, the viewer keeps the last picture on screen and rejoins on its own, trying again after 0.5, 1, 2 and 5 seconds and then every 10 seconds until they stop watching. The streamer keeps a dropped viewer's place for 2 minutes. When the network changes (Wi-Fi to Ethernet, a new address, a VPN, waking from sleep), the viewer rejoins at once instead of waiting for the connection to fall silent; when the streamer's network changes, the stream moves to its new address and tells viewers, who are back within a second.

### Rewind, recording and clips

While you watch, Anchor Watch records each stream you watch to disk (the last 30 minutes, 2 GB at most, in `%LOCALAPPDATA%\Anchor Watch\cache`; the oldest part is deleted as new video arrives). A stream in focus has a bar to pause and go back, and **Clip** opens the clip studio over its last two minutes: set the start and the end, each track's level, a name, and save.

The Studio records too. In Settings → Studio → Output, **Recording** is either **Continuous**, everything from Record to Stop saved as one MP4 in `Videos\Anchor Clips\Recordings` with each chosen track on its own, or **Cached (replay buffer)**, which keeps the last 1 to 30 minutes on this PC while it runs. While either records, **Clip** appears beside the live icon in the Studio's panel: it opens the clip studio on the last two minutes of the recording, which goes on meanwhile, and saves the part you choose in `Videos\Anchor Clips\Studio`, in a second or two, because the video is copied rather than re-encoded. The clip browser has a tab for those and one for the recordings. A picture is encoded once, and the stream's settings come first: recording while you are live saves the stream's feed, and going live while recording switches the recording over to it, in the same file. A clip starts exactly where you set it in browsers, most players and video editors. Windows' own players also show a few seconds from just before it, up to the keyframe interval, because they ignore the MP4 edit list that trims it. Sound and picture stay in step either way.

The **clip browser** (the clip button above a group's channels) lists every clip saved, with a picture from it, by group: this group first, other groups' and calls with friends' in the tabs on the left. Click one to play it in the app, open it in the Windows player, show it in Explorer or delete it (to the Recycle Bin); **Open folder** opens the group's folder.

To check a clip the way Windows reads it:

```bash
cargo run -p aw-clip --example probe -- "path/to/clip.mp4"
```

### Plugin support

Plugins are not part of Anchor Watch. The app offers places to plug into; a plugin is a separate work, made and licensed by whoever wrote it, that fits itself to them. What follows is the app's side. `Plugins/PLUGIN-FORMAT.md` is the full reference and the guide for building one.

**How a plugin works**

- It is one file, `<id>.awp` (a zip with a `plugin.toml` at the top), added in Settings → System → Plugins and off until switched on.
- It is made of **parts**, and each part names its **roles**: the places in the app where it is used. The app offers a part wherever its roles say and nowhere else. The places today: a video filter or an audio filter in the Studio, the noise suppressor of calls, a widget over the chat, a video or audio source in the Studio, a program's sound shared in a call, the controllers of a game share, an H.264 or HEVC encoder, an HEVC decoder, an automation that follows the stream's chat and events, and a game played in a call.
- The app knows its places, never the plugins: it has no list of plugins and no rule for any one of them. A plugin that needs something the app does not offer needs a new general place, added to the format, not code in the app for that plugin.

**What a plugin has access to**

- Its code is WGSL (a video effect) or WebAssembly (sound, a share, an automation). Either gets only what the app hands it: a picture to draw, sound to work on, its own settings, what happens on the stream. Neither can open files, the network or other programs.
- A game is a web page in a closed frame: it loads only its own files, connects nowhere, has no storage and no way into the app. It gets who is playing, packets from the other players, the theme, files dropped on it, and files of its own that the app keeps for it.
- Anything more is a **permission** declared in `plugin.toml` and shown in the plugin's window under "What it is allowed": `native_code` (a program of its own, for what only a system's or a card maker's library offers; it runs outside the sandbox with the app's rights), `local_app` (a named pipe to a program on the same PC, never the network), `stream_events`, `chat_send` and `studio_control` (hearing the stream's chat and events, sending chat as the user, changing the Studio).
- The app downloads and installs nothing for a plugin, and a plugin may not either. What it needs and does not carry is a dependency: its check program names what is missing, and the app shows a link the user follows.

**What a plugin gets from the app**

- **The look.** Its settings are declared, and the app draws them in its own theme. A widget is a layout the plugin describes and the app draws. A game is given the theme's colors, corners, spacing and fonts, and its controls are to be drawn as the app's are.
- **The plumbing.** The Studio's canvas and effect chain, the call's connections (a share's or a game's packets travel on them, never through a server), the app's capture of a program's sound, its encoder and decoder hand-over on the graphics card, kept settings and kept files, and credits for the code bases it uses.
- **Developer mode.** The bug at the top right of the Plugins page reads a plugin from where its build leaves it and gives it a reload, so a change shows without adding the plugin again or restarting.

**Where to learn**

- `Plugins/PLUGIN-FORMAT.md`: the file, `plugin.toml`, every kind of part and its interface, settings, permissions, the check, a game page's messages, and the image file below.
- The plugins under `Plugins/` are worked examples to build from. Each is separate from the app, with a README of its own, and its own terms.

### Image files

**Image files (`.awi`).** An Anchor Watch image is the app's own container for one image and what belongs to it: the picture ready to be shown at several sizes (its mipmaps), a small picture for lists, the file it was made from, and a note of what was done to it (the filter, the largest size, the compression, a crop, turns and mirrors). It was added for plugins that want to keep their images so: a game keeps one as `<name>.awi`. The app's own pictures are not being replaced by it, and the app itself has no use for it yet. The format is in `Plugins/PLUGIN-FORMAT.md` ("An image file") and can be widened later.

### Where things are kept

Your name, picture, presence, tracks, quality, Studio settings are in a SQLite database at `%APPDATA%\Anchor Watch\anchor-watch.db`; friends and invites in `social.bin`, your groups (their logs and keys) in `groups.bin` and your keys in `identity.bin`, all sealed for your Windows account, as are the messages waiting for a friend (`outbox.bin`), how far each chat was read (`reads.bin`) and this PC's chat key (`chats.key`). Saved chats are in `chats`, a folder a chat, as `.lines` files whose every line is sealed with the chat key, with `saved.bin` saying until when the chat is kept; chats that are not saved are in `cache\chats` the same way and deleted when the app closes. None of these is plain text. Sound bites are in `sounds`. LLM API keys and your sign-ins to Twitch, YouTube and Kick are in Windows Credential Manager (a sign-in is a token the service gave the app, never your password, and signing out there tells the service to forget it); a custom server's stream key stays with the settings on this PC and is never shown again. Emote pictures the live chat showed are kept in `%LOCALAPPDATA%\Anchor Watch\cache\stream-images`. Plugins you added are in `plugins`, what games keep in `game-files`, and debug mode's log is `debug.log`, all in `%APPDATA%\Anchor Watch`. If the database is damaged, Anchor Watch moves it aside to `anchor-watch.db.broken`, starts with its defaults and says so; one made by another version of the app is moved aside as `anchor-watch.db.old` the same way. Only one copy of the app opens at a time: starting it again while it is open brings the open window to the front. In debug mode (Settings → Privacy) a second copy does open; it uses `profiles\<n>` and is another person as far as friends can tell.

### Self-tests

The transport's tests run a streamer and a viewer in one process; one of them needs a network that carries multicast and is opt-in:

```bash
cargo test -p aw-transport -- --include-ignored
```

`cargo run -p aw-transport --example reach` reports what your network offers (above); the WHIP, RTMP and SRT sinks (above) receive what the Studio sends; and the probe reads a clip or recording back with Windows' own MP4 reader:

```bash
cargo build -p aw-clip --example probe
```

The app's own unit tests, and those of every crate, run with `cargo test` in the workspace.
