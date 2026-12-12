# A tour of Anchor Watch

Anchor Watch is a place to chat, talk, share your screen and play together with friends, with no company's server in the middle. Every copy of the app talks straight to your friends' copies, and everything you have is kept on your own PC.

This tour walks through the app in the order a new user meets it. The pictures were taken from the app's page with made-up sample people (Sam is "you"; Ana, Ben, Mira and the others are friends) and a made-up group, Harbor Crew. Each section ends with links to the full description.

Plugins, the Ripple music app, and patterns and gradients have their own tour: [tour-plugins.md](tour-plugins.md).

Contents

1. [Getting started](#1-getting-started)
2. [Adding friends](#2-adding-friends)
3. [Groups](#3-groups)
4. [Chat and files](#4-chat-and-files)
5. [Voice calls](#5-voice-calls)
6. [Sharing a screen or camera, and watching](#6-sharing-a-screen-or-camera-and-watching)
7. [Clips, rewind and recording](#7-clips-rewind-and-recording)
8. [Stickers and the sound board](#8-stickers-and-the-sound-board)
9. [The tunnel](#9-the-tunnel)
10. [Game share](#10-game-share)
11. [The Studio](#11-the-studio)
12. [Settings, page by page](#12-settings-page-by-page)
13. [How your data is stored, and how deleting works](#13-how-your-data-is-stored-and-how-deleting-works)
14. [How it all connects](#14-how-it-all-connects)
15. [Drawbacks](#15-drawbacks)

---

## 1. Getting started

There is no account to make and nothing to sign in to. The first time the app starts it quietly makes your keys and saves them on your PC. From those keys comes your ID (the "UID"), 16 letters and digits that stay yours.

![The main window with a group open: groups on the far left, channels beside them, the chat in the middle, members on the right](screenshots/start-main-window.png)

The window has four parts:

- **Far left:** your picture on top, then one button per group, then **+** to make or join a group.
- **Left panel:** the open group, its four buttons (group options, tunnel, clips, add people), then its text channels and voice channels.
- **Middle:** the chat, or the call while you watch a stream.
- **Right:** the group's members, online first.

### Your profile

1. Open **Settings** (click your picture, then the gear; or press Ctrl+,) and choose **Profile**.
2. Set your name (up to 40 characters; an empty name shows as "Unnamed"), a picture and a header picture, and whether you show as online or away.
3. The same page shows your UID and every invite you have handed out, with the time each has left and a **Revoke** button.

![Settings, Profile: picture, name, status, UID and the list of invites](screenshots/settings-profile.png)

### Your friend code

Click your picture at the top left to open your panel. **Get a friend code** makes a short code such as `K7Q4-MZ2P-8XAB`. It works once, for 24 hours. The next section uses it.

![Your panel with a fresh friend code and the box where a friend's code or link goes](screenshots/friends-friend-code.png)

When something goes wrong, the app says so in a notice at the bottom of the window; a notice about a failure stays until you close it.

![A failure notice at the bottom of the window](screenshots/start-failure-notice.png)

More detail: [Keys and the ID](identity-and-groups.md#31-keys-and-the-id), [Friend codes](identity-and-groups.md#8-invites-links-and-friend-codes), [Pictures](identity-and-groups.md#11-pictures-picturesrs), [The start-up sequence](app-shell.md#3-the-start-up-sequence).

---

## 2. Adding friends

There are three ways to become friends: a friend code, an invite link, or a request to someone you share a group with.

![Your panel: friends list, a waiting friend request with Accept and Decline, and the code and link buttons](screenshots/friends-profile-panel.png)

**With a friend code**

1. Click your picture, then **Get a friend code**.
2. Tell your friend the code (read it out, or send it any way you like).
3. Your friend types it into the box under the buttons in their own panel and presses **Add**.
4. You are friends at once. Only one of you types a code, and there is nothing to accept.

![Typing a friend's code into the box](screenshots/friends-add-by-code.png)

**With an invite link**

1. Click **Copy an invite link** and send the link to your friend.
2. Your friend pastes it into the same box.

A link is good for 7 days and can be used any number of times. Anyone who holds the link can use it until it runs out or you revoke it, so share it with care.

**From a group**

Click a group member who is not yet your friend and choose **Add Friend**. They get a request with a sound, and choose **Accept** or **Decline**. Someone who shares no group with you cannot send you a request.

### A friend's card

Click a friend to open their card. From it you can send a message, start a call, give them a nickname, or open **More Options** to delete or block them. Under the name are six safety words worked out from both of your keys. Compare them once, in person or on a call: if both of you see the same words, you are talking to the right person.

![A friend's card with safety words, Send Message, Call, Change Nickname and More Options](screenshots/friends-card.png)

- **Delete** ends the friendship on both sides.
- **Block** also refuses everything they send. It does not remove them from groups you share, and unblocking later (Settings, Privacy) does not bring the friendship back.

### Direct messages

Each pair of friends has one private chat that only the two of them can read. Open the second tab of your panel to see your chats, or choose **Send Message** on a friend's card.

![The list of direct chats and one chat with a picture and a call line](screenshots/friends-direct-messages.png)

More detail: [User actions](identity-and-groups.md#75-user-actions), [Invite links](identity-and-groups.md#82-invite-links), [Safety words](identity-and-groups.md#33-safety-words), [Rooms](chat-and-files.md#3-rooms).

---

## 3. Groups

A group is a set of people with shared text channels and voice channels. A group has no owner and no ranks: every member may rename it, change its channels and icon, add friends, and remove a member.

### Making a group

1. Press **+** under your groups.
2. Type a name and press **Make**.

The new group starts with one text channel and one voice channel, both called "General".

![The window for making a group or joining one](screenshots/groups-make.png)

### Joining a group

1. Get a code or an invite link from someone in the group.
2. Press **+**, put the code or link in the lower box, and press **Join**.

The PC of the person who invited you must be on and reachable at that moment, because it is the one that adds you and sends you the group.

![Joining a group by pasting an invite link](screenshots/groups-join.png)

### Inviting people

Press the add-people button above the channels. You can add a friend directly, get a code for one person (one use, 24 hours), or copy a link (7 days, any number of uses). Invites that still work are listed with **Revoke**.

![Inviting to a group: a code, a link, working invites, and friends who are not in the group yet](screenshots/groups-invite.png)

### Group options, name and icon

The gear above the channels opens the group's options: invite people, add a text or voice channel, view the log, or leave. Click the icon or the name there to change them. The icon is one of eight color pairs or your own picture.

![Group options](screenshots/groups-options.png)

![Choosing a group icon: a color pair or a picture](screenshots/groups-icon.png)

### Channels

Right-click a channel to rename it, delete it, mark it as read, or choose how long its conversation is saved on your PC (see [Chat and files](#4-chat-and-files)).

![A channel's menu: how long to save the conversation, rename, delete, mark as read](screenshots/groups-channel-menu.png)

### Managing members

Click a member to open their card. **More Options** has **Block** and **Kick from Group**. Removing someone also gives the group a new key that the removed person never receives; they need a member to add them back.

![A member's card](screenshots/groups-member-card.png)

![More options on a member: Block and Kick from Group](screenshots/groups-member-more.png)

To leave a group yourself, open the group options and press **Leave group** twice.

### The log

Every change to a group (a new channel, a rename, someone added or removed) is one signed line in the group's log. **Group options, View log** shows it. When two members made changes that cannot both stand, the app settles it the same way on every PC, and the line that lost is struck through and marked "did not count".

![The group log, with one change that did not count](screenshots/groups-log.png)

A group can hold 200 members and 50 channels.

More detail: [Groups](identity-and-groups.md#9-groups-grouprs), [User actions on groups](identity-and-groups.md#97-user-actions-on-groups), [Group keys](identity-and-groups.md#98-group-keys), [Limits](identity-and-groups.md#910-limits).

---

## 4. Chat and files

A chat holds text, files, pictures, video, stickers, polls and voice messages. Every message is signed by its sender and sealed for each receiver, so only the people in the room can read it.

![A text channel with a poll, a picture and a file](screenshots/chat-poll-and-pictures.png)

### Writing

- Type and press Enter. A message holds up to 4000 characters.
- Type `@` to pick a member. A message that names you gets a gold background and plays the mention sound.
- Reply to a message to quote its start. Only the author can delete a message.
- Links open in your web browser.

![Typing @ lists the members](screenshots/chat-mention-list.png)

### Files, polls and voice messages

The **+** at the left of the message box offers **Send File**, **Create Poll** and **Record Voice Memo**. You can also drop or paste files into the chat; they wait in a tray until you send.

![The menu behind the plus button](screenshots/chat-attach-menu.png)

- **Files:** up to 10 per message. The largest file you may send is 100 MB unless you change it in Settings, System, Network.
- **Polls:** a title and 2 to 10 options. Your latest vote counts; click it again to take it back.
- **Voice messages:** up to 10 minutes, recorded with your call microphone settings and shown as a waveform.

![Recording a voice message](screenshots/chat-voice-memo.png)

### How files travel

Files are never pushed at you. A message only carries the file's name, size and fingerprint. Small pictures, voice messages and video thumbnails are fetched by themselves; everything else is fetched when you press **Save** or play it.

A download comes in pieces from every member who is online and has the file, several pieces at a time, and each piece is checked as it arrives. In a call it slows down so the voice comes first.

While a file downloads, its box shows the percent and the speed, and **Save** is replaced by two buttons:

- **Pause** holds the download where it is. The button becomes **Resume**, which carries on from there.
- **Cancel** gives the download up and throws away what arrived.

A download that stops by itself (the sender went offline, for example) keeps what arrived. Press **Save** again and it carries on from that point, as long as the app has not been closed in between.

**When others download from you.** Under a file you sent, each person downloading it gets a row: their picture, a bar of how far they are, and under the bar the percent, how much has arrived, the speed and about how long is left. A paused download says "Paused". The **X** at the end of a row stops that person's download; they can start it again after half a minute. Rows are shown for files people chose to download, not for pictures that load by themselves or clips played in place.

![A download with Pause and Cancel, and under your own file a row for each person downloading it](screenshots/chat-file-progress.png)

A video shows as a tile with a thumbnail made by the sender, and plays while only the needed parts are fetched.

### When a friend is offline

A message for someone who is offline shows "Waiting to send." and goes out when your two PCs next link up. Waiting messages survive a restart.

![A direct message waiting for a friend who is offline](screenshots/chat-waiting-to-send.png)

### What is kept

By default a chat lives only while the app is open: it is deleted when the app closes. Right-click a chat or channel to save it on this PC for 10 days, 30 days, 6 months, a year, or indefinitely. When you open a room, your app asks the members who are online for their latest messages, and scrolling up asks for older ones.

### Asking an LLM

Start a message with `/claude` or `/gpt` to ask a question. It goes straight from your PC to that provider with your own API key (Settings, LLM), and the answer is posted as a reply.

More detail: [Body types](chat-and-files.md#44-body-types), [Saved chats](chat-and-files.md#53-saved-chats), [The outbox](chat-and-files.md#63-the-outbox-messages-that-wait), [Files: the fetch protocol](chat-and-files.md#10-files-the-fetch-protocol), [Polls](chat-and-files.md#12-polls), [Voice memos](chat-and-files.md#13-voice-memos), [Mentions](chat-and-files.md#15-mentions), [The LLM commands](chat-and-files.md#18-the-llm-commands).

---

## 5. Voice calls

Click a voice channel to join it. Everyone in a call connects directly to everyone else; no server mixes the sound.

![A call in progress: people in the channel, streams to watch, and the call buttons at the bottom left](screenshots/voice-call.png)

The call panel at the bottom left has **Leave**, camera, screen share, game share and sound board on top, and **Mute**, **Deafen** and Settings below.

- **Mute** sends silence. **Deafen** silences what you hear and mutes you too.
- Your microphone goes through echo cancellation and noise suppression (both on by default).
- **Auto adjust voice levels** brings every voice you hear to about the same loudness. It works on your PC, per person, and ignores silence, breathing and hum.
- While you are in a call, Leave, Mute and Deafen also sit under the app's taskbar preview.

### Per-person controls

Right-click a person in the call for their menu: open their card, switch their intro sound off, mute them for yourself only, set their volume, or set their evened-out level by hand.

![The menu for one person in a call](screenshots/voice-participant-menu.png)

### Calling one friend

1. Open a friend's card and press **Call**.
2. The chat shows "started a call". Your friend gets a banner and a ringer, with **Join** and **Ignore**.
3. A call that was answered or ignored stops ringing but can still be joined.

![An incoming call: a banner at the top and Join and Ignore in the chat](screenshots/voice-incoming-call.png)

### New devices

When you plug in a microphone or headphones during a call, the app either switches to it right away (with "Auto switch" on) or asks above the call panel for 30 seconds.

![The prompt asking whether to use a newly plugged-in device](screenshots/voice-device-prompt.png)

More detail: [The mesh](voice.md#3-the-mesh), [The microphone chain](voice.md#6-the-microphone-chain), [The voice leveler](voice.md#8-the-voice-leveler), [Mute and deafen](voice.md#11-mute-and-deafen), [Two-person calls](voice.md#13-two-person-calls-ringing-and-the-call-message), [The taskbar buttons](voice.md#15-the-taskbar-buttons).

---

## 6. Sharing a screen or camera, and watching

In a call you can share a monitor, a single window, or a camera, and several of them at once.

### Sharing

1. In a call, press the screen button (or the camera button).
2. Pick a monitor or a window. Each has a small preview.
3. Pick a quality: **Low latency** (720p), **Balanced** (1080p) or **Quality** (up to 2160p), or set your own.
4. Press **Share**.

![Choosing what to share and at what quality](screenshots/share-source-picker.png)

A share costs nothing while nobody watches: it is only encoded while someone has it open. Your upload stays small as well, because you send each share to one viewer and viewers pass it on to each other.

### Watching

Click a stream tile in the call to watch it. Under the picture are **Clip**, back 10 seconds, play or pause, forward 10 seconds, full screen, and a bar to scrub through what you have watched. Each streamer has their own volume.

![Watching a share, with the controls under it](screenshots/share-watching.png)

A stream can also be popped out into its own small window that stays on top of other windows. It has a volume and a Clip button, but no rewind.

![A stream in its own pop-out window](screenshots/share-pop-out.png)

More detail: [Capture methods](video-pipeline.md#31-methods-and-how-one-is-chosen), [Presets and bitrate](video-pipeline.md#54-presets-and-bitrate), [Audio tracks](video-pipeline.md#6-audio-tracks), [The relay tree](video-pipeline.md#74-the-relay-tree), [The stream tile](video-pipeline.md#84-the-stream-tile), [Pop-out windows](video-pipeline.md#13-pop-out-windows).

---

## 7. Clips, rewind and recording

### Rewind

Every stream you watch (except a face camera) is kept on your disk for a while: the last 30 minutes, or 2 GB over all streams, oldest first out. That is what lets you pause, jump back and scrub in the picture above. **Back to live** returns to the present.

### Cutting a clip

1. While watching, press **Clip**.
2. The clip window opens on the last 2 minutes, with the last 30 seconds chosen.
3. Drag the start and end, set each sound track's level, and give the clip a name.
4. Save. The clip is an MP4 file in your Videos folder, under `Anchor Clips`, in a folder named after the group.

A clip can be 1 second to 10 minutes long. The picture is copied as it was received, not encoded again.

![Cutting a clip: the part to keep, the sound tracks and the name](screenshots/clips-cut.png)

### The clip browser

The clip button above a group's channels opens every clip you have, with tabs per group and for direct messages, the Studio and recordings. From here you can play a clip, open it in Windows, show it in Explorer, or delete it to the Recycle Bin.

![The clip browser](screenshots/clips-browser.png)

Choose a clip's share action to put it in the message box of the open chat; it is sent as a video tile.

![A clip from the browser waiting in the message box](screenshots/clips-share-to-chat.png)

### Recording

Calls are not recorded beyond rewind and clips. Longer recording is part of the Studio: see [Recording and the clip buffer](#recording-and-the-clip-buffer).

More detail: [Where the rewind cache is and how much it keeps](video-pipeline.md#111-where-it-is-and-how-much-it-keeps), [Playback](video-pipeline.md#114-playback), [The clip library](video-pipeline.md#125-the-clip-library), [Recording in the Studio](video-pipeline.md#126-recording-in-the-studio).

---

## 8. Stickers and the sound board

### Stickers

Stickers are your own small pictures. Add them in Settings, Stickers (drag to reorder), then send one from the sticker button at the right of the message box.

![The sticker picker over the message box](screenshots/stickers-picker.png)

![Settings, Stickers](screenshots/settings-stickers.png)

**How they are stored:** each sticker is scaled down to at most 256 pixels and kept as a small picture file in the app's data folder on your PC. A sticker is sent as an ordinary picture, so the person receiving it needs nothing installed.

### The sound board

The sound board is a set of buttons that each play a short sound for your friends. Open it with the megaphone button in the call panel, or Ctrl+Shift+B.

![The sound board open over the call panel](screenshots/sounds-board.png)

**Making a button**

1. Open Settings, Sound Board, and press **Add** (or drag an audio file onto the open board).
2. Give the button a name and an icon (an emoji or one of your stickers).
3. Drag the two handles on the waveform to keep only the part you want (up to 15 seconds), and set its volume.
4. Press **Save**.

![Editing a sound button: name, icon, the part kept, and volume](screenshots/sounds-editor.png)

**How they are stored:** the finished button is a small sound file in the app's data folder. The original file you cut it from stays on your PC and is never sent, so you can open the button again and pick another part. Your friends' apps fetch your buttons ahead of time, so a press plays without a wait.

On the Settings page you can also mute or turn down each friend's buttons for yourself, and copy a friend's button to make it yours.

**Join intro:** choose one of your buttons under "Intro when you join a voice channel". The others in the channel hear it in place of the usual join sound. Anyone can switch your intro off for themselves from your menu in the call.

![Settings, Sound Board: your buttons, the intro choice, and friends' buttons](screenshots/settings-sounds.png)

More detail: [Stickers](chat-and-files.md#19-stickers), [The sound board](chat-and-files.md#20-the-sound-board), [Making and editing a button](chat-and-files.md#205-making-and-editing-a-button), [The intro](chat-and-files.md#209-the-intro).

---

## 9. The tunnel

The tunnel lets group members reach a program that runs on your PC, such as a game server, as if it ran on theirs. Nobody has to open a port on a router. A tunnel belongs to a group, not to a call.

The example here is a Minecraft server, which listens on port 25565.

**Sharing a server (the host)**

1. Start the server on your PC.
2. In the group, press the tunnel button above the channels.
3. The window lists the programs that are listening on your PC. Pick the server (here `java.exe` on port 25565), or type a port and choose TCP, UDP or both.
4. Give it a name and share it.

![The tunnel window listing listening programs, with the Minecraft server's port chosen](screenshots/tunnel-share.png)

**Joining (a guest)**

1. Open the same tunnel window in the group. The offer is listed with the host's name.
2. Press **Join**. The app opens the same port on your own PC and copies `localhost:25565` to the clipboard.
3. In the game, connect to a server by address and paste `localhost:25565`.

![A group member's tunnel offer with a Join button](screenshots/tunnel-join.png)

**How it works:** the two apps open their own direct, encrypted connection. The guest's app listens on the guest's PC only (not on their network) and carries everything that arrives there to the host's app, which hands it to the server. Only members of that group can join, the host can remove a guest, and a guest who leaves the group is dropped. The tunnel carries one port; it does not carry local network discovery, so guests connect by address.

More detail: [The tunnel](game-share-and-tunnel.md#8-the-tunnel), [Offering a port](game-share-and-tunnel.md#81-offering-a-port-host), [Joining](game-share-and-tunnel.md#82-joining-guest), [What the tunnel does not carry](game-share-and-tunnel.md#88-what-the-tunnel-does-not-carry).

---

## 10. Game share

Game share lets friends in a call play a game that runs on one person's PC. The host shares the game's picture and sound; the players' keyboards, mice or controllers are sent back to the host's PC.

**Starting (the host)**

1. In a call, press the gamepad button.
2. Choose a tab:
   - **Applications:** one game or program window. Players' input reaches only that window.
   - **Remote desktop:** whole screens. Players can use anything on your PC, so this is for people you trust fully.
   - **Controls only:** input with no picture.
   - **Games:** small games that come from plugins and are played inside the call.
3. Set the quality and the input type (keyboard and mouse, or a kind of controller).
4. Press **Start**.

![The game share window: tabs, the application to share, quality and input type](screenshots/gameshare-picker.png)

**Who may play**

Nobody's input does anything until the host switches it on. The game share widget lists the players in order, each with a keyboard and a mouse glyph to click. Only the host can change these or stop the share.

![The game share widget above the call: Ana may use keyboard and mouse, Ben the keyboard only](screenshots/gameshare-widget.png)

**The overlay**

Ctrl+Shift+G opens the overlay. For the host it shows the players, their volumes and **Stop game share**, and all players' input is paused while it is open. For a player it shows volumes and ping, and ways to leave full screen or stop watching.

![The host's overlay: input is paused while it is open](screenshots/gameshare-overlay.png)

**What players see:** the game as a stream in the call, which they can watch full screen, with their own keys and mouse (or controller) going to the host once the host has switched them on. Players need nothing extra installed. For controllers, the host needs a controller plugin.

**Safety:** with an application share, input goes in only while that application is in front, and the pointer stays inside its window. Keys held by a player who drops out are released after a moment. Remote desktop and Controls only have no such fence.

More detail: [The game share window and its tabs](game-share-and-tunnel.md#21-the-game-share-window-and-its-tabs), [The input path](game-share-and-tunnel.md#4-the-input-path-end-to-end), [Focus and window confinement](game-share-and-tunnel.md#46-focus-and-window-confinement), [Controllers](game-share-and-tunnel.md#5-controllers), [The overlay](game-share-and-tunnel.md#6-the-overlay-and-its-hot-key), [Games in a call](game-share-and-tunnel.md#9-games-in-a-call).

---

## 11. The Studio

The Studio is for streaming to an audience and for recording: you build a picture from several sources and send it to streaming services or your own server. It is separate from voice calls; the two share your hardware and the mute button, and nothing else.

The Studio is a built-in part that is off at first. Switch **Stream Studio** on in Settings, System, Plugins, then press **Launch Studio** at the bottom right. It opens where the chat was. A stream or recording carries on if you close the Studio.

![The whole Studio: analytics on the left, the canvas in the middle with scenes, sources and audio under it, live chat and the Record and Go Live buttons on the right](screenshots/studio-overview.png)

### Scenes and sources

A **scene** is one layout, for example "Gameplay", "Starting soon" and "Be right back". Click a scene to line it up and press **Switch** to put it on. Double-click a scene to rename it.

A scene is built from **sources**, stacked like layers:

1. Press **+** in the Sources panel.
2. Choose a kind: Desktop, Window, Game, Camera, Audio, Elements, or Other.
3. Pick the screen, window or device. A preview shows what you will get.
4. Press **Add**.

![Adding a game as a source, with its preview and capture method](screenshots/studio-add-source.png)

On the canvas, drag a source to move it and drag its corners to size it. In the first picture the camera has been made small and put in a corner over the game.

### Effects

Each source has an effects button. Effects include color, sharpness, crop, mask, chroma key (green screen), levels, blur, drop shadow, outline, glow and several looks, and they are applied in the order listed. The picture shows a chroma key with the app's color picker open to choose the color that becomes see-through.

![The effects window on a camera: a chroma key with the color picker open](screenshots/studio-effects-chroma-key.png)

### Audio

The Audio panel has a fader and a mute for each sound source (your desktop sound and your microphone to start with). Sources can be put on up to six tracks, and each can have its own audio effects such as a noise gate, a compressor or an equalizer.

### Going live

1. In Settings, Studio, Connections, switch on each place you want to stream to.
2. Press **Go Live**. The picture is encoded once and sent to every place that is switched on.
3. Press **End stream** to stop.

While you are live, the top of the window shows the time and bit rate, and the **Stream analytics** widget shows viewers, bit rate, frames a second and dropped frames. The **Live chat** panel merges the chat of the services you are connected to.

![Live: the timer at the top, stream analytics on the left, End stream on the right](screenshots/studio-live.png)

### Recording and the clip buffer

**Record** saves one continuous MP4 file to your Videos folder under `Anchor Clips\Recordings`. The small arrow beside it switches the button to **Clip Buffer**, which keeps only the last few minutes (5 by default) so you can save a clip after something happened; those clips go to `Anchor Clips\Studio`.

![The arrow beside Record offers the Clip Buffer instead](screenshots/studio-record-modes.png)

More detail: [The scene model](studio.md#3-the-scene-model), [The effects](studio.md#52-the-effects), [Transitions](studio.md#7-transitions), [Audio](studio.md#9-audio), [Outputs](studio.md#10-outputs), [Recording and the replay buffer](studio.md#11-recording-and-the-replay-buffer), [Web widgets and the widget panels](studio.md#14-web-widgets-and-the-widget-panels).

---

## 12. Settings, page by page

Open Settings with the gear in your panel or in the call panel, or with Ctrl+,.

### Profile

Your picture, header, name, status, UID and invites. Shown in [Getting started](#1-getting-started).

### Voice and Video: Voice

Microphone and speaker choice, automatic switching to new devices, microphone level and a test, noise suppression, echo cancellation, turning shared audio down while someone talks, and automatic voice leveling.

![Settings, Voice](screenshots/settings-voice.png)

### Voice and Video: Video

The sound tracks that go with your shares (your microphone, voice chat, desktop sound, single apps) and whether each is sent with the picture or only kept for clips; the capture method for call shares; and which graphics card to prefer.

![Settings, Video](screenshots/settings-video.png)

### Sound Board and Stickers

Shown in [Stickers and the sound board](#8-stickers-and-the-sound-board).

### Studio: Connections

One tab per place to stream to: Twitch, YouTube, Kick, and your own custom servers (the **+** adds one). Each has a switch that decides whether **Go Live** sends there. The page also shows the counts that goals on your stream use.

![Settings, Studio, Connections: a streaming service](screenshots/settings-studio-connections.png)

A custom server needs a name, an address and a stream key. An address starting with `srt` is sent as SRT, one starting with `http` as WHIP, anything else as RTMP.

![Settings, Studio, Connections: a custom server](screenshots/settings-studio-custom.png)

### Studio: Canvas

The size of the picture, how it is scaled down, frames a second, whether a scene is previewed before it goes on, the transition between scenes and its length, and snapping on the canvas.

![Settings, Studio, Canvas](screenshots/settings-studio-canvas.png)

### Studio: Audio

Which sound source goes on which of the six tracks, whether the voice chat mute also mutes the Studio microphone, and whether each scene has its own sound sources.

![Settings, Studio, Audio](screenshots/settings-studio-audio.png)

### Studio: Output

Separately for streaming and recording: the audio track and its quality, the video encoder, bit rate, keyframe interval and quality preset.

![Settings, Studio, Output](screenshots/settings-studio-output.png)

### LLM

Your own API keys and model names for the `/claude` and `/gpt` chat commands. Keys are kept in the Windows Credential Manager.

![Settings, LLM](screenshots/settings-llm.png)

### System: Theme

Every color, the fonts, borders, corner rounding, spacing and shadow, and an optional pattern behind the app. Themes can be saved, exported and imported. Patterns are covered in the plugins tour linked at the top.

![Settings, Theme](screenshots/settings-theme.png)

### System: Audio

The loudness of the app's own alert sounds: a main slider, then friend request, mention, ringer, and the voice channel join and leave sound.

![Settings, System, Audio](screenshots/settings-audio.png)

### System: Hot keys

Click a key bind and press the keys you want; **Clear** removes it, **Default** puts it back. Hot keys work while the app's window is in front (the game share overlay key also works while you host a game share).

![Settings, Hot keys](screenshots/settings-hotkeys.png)

| Does | Default |
|---|---|
| Open or close Settings | Ctrl+, |
| Open the group in that place | Ctrl+1 to 9 |
| Text channel above / below | Alt+Up / Alt+Down |
| Mute | Ctrl+Shift+M |
| Deafen | Ctrl+Shift+D |
| Share your screen | Ctrl+Shift+S |
| Leave the call | Ctrl+Shift+H |
| Open the sound board | Ctrl+Shift+B |
| Game share overlay | Ctrl+Shift+G |

### System: Network

- **Let friends reach me from other networks** (off at first): asks your router to open the app's port.
- **Find friends through the BitTorrent network** (on at first): keeps a note of where you are that only your friends and groups can read, so they find you after your address changes. Friend codes need this.
- **Help friends connect** (off at first): lets friends who cannot reach each other directly send their calls and streams through your PC.
- **Largest file you send** (100 MB at first).
- An optional rendezvous server that you run yourself.

![Settings, Network](screenshots/settings-network.png)

### System: Plugins

Every plugin is off until you switch it on. **Add a plugin** installs one from a file. The two built-in parts, Stream Studio and Web Widgets, are listed here too.

![Settings, Plugins](screenshots/settings-plugins.png)

### Privacy

**Reset App**, **Delete All Data**, and two small buttons at the bottom: the bug (debug mode) and the brush (clean-up). The next section explains each.

![Settings, Privacy](screenshots/settings-privacy.png)

### About

The app's name, credits, version, and the update check. **Check for update** asks the project's GitHub page for its latest release, only when you press it. If there is a newer version, the words change to **Update to version** and its number. Pressing them downloads the new program, with the percent shown, and checks that it is signed by Anchor Watch before it takes the old program's place; a download that fails the check is deleted. The words then read **Restart to use version** and its number: press them, or just close the app, and the next start is the new version, which deletes the old file. A release published without a signed program opens the releases page in your browser instead. The app never checks by itself. If this is the latest version, a short notice says so.

![Settings, About](screenshots/settings-about.png)

More detail: [Settings](app-shell.md#126-settings-componentssettingssettingswindowsvelte), [Key binds](app-shell.md#13-key-binds-srclibhotkeyssveltets), [The Voice settings page](voice.md#the-voice-settings-page), [The Studio settings page](studio.md#171-the-settings-page).

---

## 13. How your data is stored, and how deleting works

Everything is on your PC. There is no copy anywhere else unless a friend's app holds what you sent them.

**Where things are**

- `%APPDATA%\Anchor Watch` holds what is yours: your keys, friends, groups, waiting messages, saved chats, settings, pictures, stickers, sound buttons, themes and plugins. The files with keys, friends, groups and messages are sealed by Windows for your Windows account on this PC, and each saved chat line is encrypted. Pictures and attached files on disk are not encrypted.
- `%LOCALAPPDATA%\Anchor Watch` holds what can be made again: window preferences, the rewind cache, and the Studio's working files.
- `Videos\Anchor Clips` holds your clips and recordings.
- The Windows Credential Manager holds LLM keys and streaming sign-ins.

Because the files are sealed for your Windows account on this PC, copying the folder to another PC does not carry your friends and groups over.

**Chats** are deleted when the app closes unless you chose to save them (right-click a chat or channel).

**Clean-up** (the brush in Privacy) frees space without touching anything you made. It deletes the crash log, old debug logs, the rewind cache (unless you are watching), the Studio's clip buffer files (unless you are recording) and leftovers from plugins, and tells you how much it freed. It never touches your ID, friends, groups, chats, preferences, themes, stickers, sound buttons, plugins, recordings or clips.

**Reset App** puts preferences back to how they were at first and removes saved themes and custom servers' stream keys. You keep your ID, friends, groups, chats, stickers, sound buttons and plugins. You type your name to confirm, and the app restarts.

**Delete All Data** leaves every group and removes every friend first (so their apps know), then deletes both data folders and forgets the stored keys and sign-ins. You start again as a new person.

Neither reset touches `Videos\Anchor Clips`: clips and recordings stay until you delete them yourself.

**Debug mode** (the bug in Privacy) restarts the app and writes everything it does to `debug.log` in the data folder, which helps when reporting a problem.

More detail: [Data folders and files](app-shell.md#7-data-folders-and-files), [Reset](app-shell.md#101-reset-resetrs-componentssettingsresetoptionssvelte), [Clean-up](app-shell.md#102-clean-up-cleanuprs), [Debug mode](app-shell.md#92-debug-mode-debuglogrs), [Data files](identity-and-groups.md#10-data-files), [What is kept on this PC](../DECENTRALIZED.md#410-what-is-kept-on-this-pc).

---

## 14. How it all connects

**No server.** Every running copy of the app is both a server and a client. The only outside things it uses are two public address-lookup (STUN) servers, which tell your app its own public address, and the public BitTorrent network, where your app leaves an encrypted note of where you are.

**Finding each other.** To reach a friend, your app tries, in order: an announcement on your own network; the last signed address it holds for them; asking a few friends you have in common; and the encrypted note on the BitTorrent network, which only your friends and group members can open. If neither side can be reached directly, a mutual friend who is online can pass on a signal so both sides send at the same moment, which gets through most home routers. If that fails too, calls and streams can go through a friend who has **Help friends connect** on.

**One try, then quiet.** The app makes one full attempt and then stops. It does not keep retrying someone who did not answer. It tries again when something changes: the app starts, your address changes, the PC wakes, the internet comes back, your friend's app says hello, or you open or write in their chat.

**Groups kept in step.** A group is its log of signed changes. Whenever two members' apps link up they compare logs and swap the lines the other lacks, and changes also go straight to members who are online. Because every app replays the same lines by the same rules, all members end up with the same group.

**What keeps everyone up to date.** Three things: the group log exchange above; the history exchange (opening a room asks online members for their latest messages); and the outbox (messages for someone offline wait on your PC and go when you next link). Online or away is told only to friends who are online at that moment.

**What is protected.** Messages between friends are sealed end to end and signed. Calls and streams are encrypted, also when they pass through a friend's relay. What is not hidden: who talks to whom and when can be seen by someone watching the network, a friend keeps whatever you sent them, and the code has had no outside audit.

More detail: [One attempt, in order](networking.md#94-one-attempt-in-order), [The hole punch](networking.md#96-the-hole-punch), [What triggers a reconnect](networking.md#10-what-triggers-a-reconnect-and-what-never-does), [The address record and the DHT](networking.md#11-the-address-record-and-the-dht), [Presence](networking.md#12-presence), [A friend's relay](networking.md#142-a-friends-relay-help-friends-connect), [Exchange between members](identity-and-groups.md#9-groups-grouprs), [History exchange](chat-and-files.md#8-history-exchange), [Threat model](reference.md#threat-model), [DECENTRALIZED.md](../DECENTRALIZED.md).

---

## 15. Drawbacks

Having no server has a price. These are the honest limits.

- **Both sides must be online.** A message waits on your PC until your friend's PC is on. Group changes and chat history come only from members who are online at the time.
- **Nothing is backed up.** Everything lives on members' PCs. If you delete your data or lose the PC, there is no copy to restore from, and your keys do not move to another PC by copying the folder.
- **Unsaved chats are gone when the app closes.** Saving a chat is a choice you make per chat, per PC.
- **Some networks cannot connect.** Two people whose routers both scramble their ports, with no mutual friend online, cannot reach each other. A network that blocks outgoing UDP is not handled. With neither router opened and no mutual friend online, linking can take a couple of minutes or wait for the next try.
- **Clocks must roughly agree.** Two PCs whose clocks are more than five minutes apart refuse each other.
- **Big calls cost upload.** In a call you send your voice once per other person, and a slow viewer of a stream does not get a lower quality.
- **File fetches do not resume.** A fetch that breaks starts over, and needs someone online who has the file.
- **Groups have no owner.** Any member can rename the group, change channels or remove someone. This suits groups of people who trust each other.
- **Invite links are bearer links.** Anyone who gets hold of one can use it until it runs out or is revoked.
- **Game share needs trust.** Remote desktop and Controls only put no fence around what players can do on the host's PC.
- **The tunnel carries one port** and no local network discovery; UDP through it is best effort.
- **Streaming services:** signing in to Twitch, YouTube and Kick depends on registrations that are not filled in yet in this build; custom servers work without them.
- **Windows only.**
- **Not everything is measured between real networks yet,** and there has been no outside security audit.

More detail: [Risks and what we do about them](../DECENTRALIZED.md#6-risks-and-what-we-do-about-them), [Known limits of the identity and group code](identity-and-groups.md#17-known-limits-of-the-current-code), [Known limits of voice](voice.md#18-known-limits-and-things-to-be-aware-of), [Client registrations](studio.md#122-client-registrations-still-empty).
