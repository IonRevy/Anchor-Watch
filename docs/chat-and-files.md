# Chat, files, stickers and the sound board

This chapter describes how text chat works in Anchor Watch: the message format, how messages are signed, stored and exchanged, how files and videos travel, and the smaller systems that live beside the chat (polls, voice memos, the LLM commands, stickers, the sound board and the app's own alert sounds).

Everything here is written from the code as it stands. Where something could not be determined from the files read for this chapter, that is said in place.

## 1. Overview

- A **room** is either a group's text channel or a chat between two friends. Every message belongs to one room.
- A **message** is a small JSON object signed by its author. It is kept in memory while the app runs and written, sealed, to a cache folder that is deleted when the app closes. A room the user chose to save is kept in a second folder, for a set time or for good.
- There is no server. A message is sent straight to every member of the room who is online. For members who cannot be reached it waits in an outbox and goes when they are linked again. History is asked of the members who are online.
- A message never carries file bytes. It carries each file's name, size, type and SHA-256 hash. The bytes are fetched from any room member who has them, in pieces of 256 KB, and checked against the hash. A file is only ever asked for by the one who wants it. Nothing is pushed.
- Pictures under 8 MB, voice memos and video thumbnails are fetched by themselves. Every other file is fetched when its reader asks (Save, or playing a video) and those downloads are limited to one every 10 seconds from each person.
- The sound board is a separate system. It does not use chat messages. Its bites are Ogg Opus files that travel over the node's own signaling requests (`sound` and `bite`).

## 2. Where the code is

| File | What it holds |
|---|---|
| `crates/aw-social/src/chat.rs` | `Message`, `Body`, `Attached`, `Thumb`, signing and `check`, `ChatStore` (memory, sealed blocks on disk, the chat key, saved rooms, polls, the picture rate limit), all chat limits |
| `crates/aw-proto/src/limit.rs` | `Downloads`: the "one download every 10 seconds per person" rule, and the refusal text both ends parse |
| `crates/aw-sound/src/lib.rs`, `ogg.rs` | The bite format: Ogg Opus encode, strict read, retag, IDs and ages |
| `apps/desktop/src-tauri/src/social.rs` | `Social::post`, `on_message`, `take_message`, `on_history`, `on_blob`, `fetch_file`, `fetch_pieces`, `fetch_piece`, `watch_file`, `clip_response`, `Outbox`, the Tauri commands the page calls |
| `apps/desktop/src-tauri/src/llm.rs` | `/claude` and `/gpt` |
| `apps/desktop/src-tauri/src/clip_convert.rs` | HEVC clips: conversion to H.264 while watched, thumbnails |
| `apps/desktop/src-tauri/src/stickers.rs` | The stickers folder and its commands |
| `apps/desktop/src-tauri/src/sounds.rs` | The sound board's folder, cards, mutes, copies, sources, commands |
| `apps/desktop/src-tauri/src/clipboard.rs` | Copying a picture to the Windows clipboard |
| `apps/desktop/src-tauri/src/dropped.rs` | The list of files the user dropped on a window in this run |
| `crates/aw-transport/src/node.rs` | `set_sounds`, `fetch_bite`, `play_sound`, and the handlers for the `sound` and `bite` requests |
| `apps/desktop/src/lib/social.ts` | Page-side types and command wrappers, `openClipStream`, `makeVideoThumb`, `copyPicture`, `llmPrefix` |
| `apps/desktop/src/components/chat/` | `ChatView`, `Composer`, `FileItem`, `VideoItem`, `Attachment` (memo and poll), `LinkedText`, `Waveform` |
| `apps/desktop/src/lib/sounds.ts`, `sounding.svelte.ts`, `soundIntro.svelte.ts`, `soundOrder.svelte.ts`, `soundNames.svelte.ts` | The page's side of the sound board and its player |
| `apps/desktop/src/components/SoundBoard.svelte`, `components/sounds/` | The board in Settings, the dock in the main window, the editor |
| `apps/desktop/src/lib/alerts.ts` | The app's own alert sounds, their volumes, the ringer, intro and join sound logic, `mentions` |
| `apps/desktop/src/lib/stickers.svelte.ts`, `lib/picture.ts`, `lib/emoji.ts` | Sticker scaling and order, profile picture scaling, the emoji list for pickers |

## 3. Rooms

A room is named by a string (`chat.rs`):

- `group_room(group, channel)` gives `<group>/<channel>` for a group's text channel.
- `dm_room(a, b)` gives `dm/<lower id>-<higher id>` for a chat between two people. The two IDs are ordered so both sides compute the same name.

A room name is at most 80 bytes (`Message::check`). On disk a room's folder name is the room name with every character that is not an ASCII letter, digit or `-` replaced by `_` (`folder`), so `dm/a-b` becomes `dm_a-b` and `../x` becomes `___x`.

`Social::room_members` (`social.rs`) decides who may read and write in a room, and is the gate for every chat operation:

- For `dm/…`: the name must be exactly what `dm_room` would produce and one of the two IDs must be this user. The members are those two IDs.
- For `<group>/<channel>`: the group must exist, this user must be a member, and the channel must exist, not be deleted and be of kind `ChannelKind::Text`. The members are the group's live members.
- Anything else gives `None`. Nothing is kept or served for a room this user is not in.

## 4. The message model

### 4.1 The `Message` struct

```
Message {
  id: String,                 // 16 lowercase hex digits, random (random_id)
  room: String,
  author: String,             // the author's node ID, 16 lowercase hex digits
  ts: f64,                    // ms since the Unix epoch, whole milliseconds
  body: Body,
  reply_to: Option<String>,   // "replyTo" in JSON, left out when None
  sig: String,                // the author's signature
}
```

Field names are camelCase in JSON. `Message::new(me, room, body, reply_to)` fills in a random ID, the author's ID and `now_ms()`, then signs.

### 4.2 Signing

`signed_bytes` clones the message, sets `sig` to the empty string and serializes the clone with `serde_json::to_vec`. `Identity::sign` signs those bytes and the result is stored in `sig`. `Message::verify(keys)` recomputes the same bytes, checks the signature with the author's `PeerKeys`, and then also runs `check()`. A message that fails either is not a message.

The signature scheme itself is in `crates/aw-social/src/identity.rs`, which is outside this chapter.

Two details follow from signing over JSON:

- The time stamp must be a whole number of milliseconds. A whole `f64` reads back from JSON as the very number that was signed. `check` refuses a stamp with a fraction (`ts.fract() != 0.0`). The test `signatures_survive_json_and_stamps_are_whole` round-trips 3000 messages to prove this.
- The stored copy of a message is never changed. When the page is given a message from someone else, file names and types are cleaned in a copy (`for_page` in `social.rs`). The cleaned copy no longer verifies. The stored one still does, so it can be passed on in history.

### 4.3 What `check` enforces

`Message::check` runs on every message, own or received:

| Field | Rule |
|---|---|
| `id`, `author` | `is_id`: 16 lowercase hex digits (`aw_proto::node::is_node_id`) |
| `room` | at most 80 bytes |
| `ts` | finite, not negative, whole, and at most `MAX_AHEAD_MS` (10 minutes) ahead of this PC's clock |
| `reply_to` | absent, or an ID |

The 10 minute rule exists because a message's time is its place in the room. One dated far ahead would stay the newest for good and make everything after it look read.

A time in the past is not limited. An author can sign a message with any earlier time and it sorts there.

### 4.4 Body types

`Body` is a tagged enum (`"type"` in camelCase).

| `type` | Fields | Limits checked | Notes |
|---|---|---|---|
| `text` | `text` | at most `MAX_TEXT` (4000) characters, not empty after trimming | Plain text. A leading `/claude` or `/gpt` makes it an LLM command (section 18). |
| `poll` | `title`, `options[]` | 2 to `MAX_POLL_OPTIONS` (10) options, title at most `MAX_POLL_TITLE` (300) characters, each option non-empty and at most `MAX_POLL_OPTION` (100) characters | The title may be empty as far as `check` goes. The page requires one. |
| `vote` | `poll` (ID), `choice` (`u32` or null) | `poll` is an ID, `choice` below `MAX_POLL_OPTIONS` | null takes the vote back. Each author's latest vote counts. |
| `files` | `text` (left out of the JSON when empty), `files[]` of `Attached` | 1 to `MAX_FILES` (10) files, note at most `MAX_TEXT` characters, per file see below | Pictures, videos, any file, stickers. |
| `memo` | `size`, `hash`, `durationMs`, `peaks[]` | hash is 64 hex, `size` at most `MAX_MEMO_BYTES` (32 MB), `durationMs` at most `MAX_MEMO_MS + 1000` (10 minutes and one second), at most 512 peaks | A voice memo. Peaks are 0 to 255 per bar. |
| `llm` | `provider`, `text` | text at most `MAX_TEXT * 4` (16000) characters, provider at most `MAX_PROVIDER` (32) bytes | An LLM's answer, posted by the asking user's app. An empty text passes `check`. |
| `delete` | `target` (ID) | target is an ID | The author takes back one of their own messages. |
| `call` | none | the room must start with `dm/` | The author started a call in a two-person chat. |

`Attached` (one file):

| Field | Rule |
|---|---|
| `name` | at most `MAX_FILE_NAME` (255) characters |
| `size` | at most `MAX_FILE_CLAIM` (64 GB) |
| `mime` | at most `MAX_MIME` (128) bytes |
| `hash` | `is_hash`: 64 lowercase hex digits (SHA-256) |
| `thumb` (optional, for a video) | `hash` is a hash, `size` from 1 to `MAX_THUMB` (512 KB), `width` and `height` at most 16384, plus `durationMs` |

`Attached::is_picture` is `mime.starts_with("image/")`.

### 4.5 Which files a message carries

`Body::carried()` lists the files behind a message as `Carried { hash, size, download }`:

- For `files`: each file, with `download = !(is_picture && size < SHOWN_PICTURE_MAX)`. A video's thumbnail is listed too, with `download = false`.
- For `memo`: the one memo file, `download = false`.
- For every other body: nothing.

`download` is what the 10 second rule counts. A file with `download = false` shows or plays by itself and is not counted.

## 5. The store

`ChatStore` (`chat.rs`) is the only place messages live. `Social` holds one behind a mutex (`self.chat`).

### 5.1 In memory

Each room is a `Room`:

- `messages: BTreeMap<(OrdTs, String), Message>`: ordered by time stamp (`f64::total_cmp`), then by ID. This is the order of the room.
- `by_id`: ID to key, for lookups and duplicate detection.
- `saved: Option<SavedInfo>`, the block counters, and `complete` (someone said there is nothing older).

`ChatStore::add` returns `false` for an ID that is already there. If the second message with that ID differs in author or signature, a line is written to the log ("a second message with id … was dropped"). The first one stays.

The page sorts the same way: by `ts`, then by `id` (`ChatView.svelte`).

### 5.2 On disk

Messages are appended one line each to block files named `000000.lines`, `000001.lines` and so on. A new block starts when the current one has `BLOCK_MESSAGES` (100) messages or would pass `BLOCK_BYTES` (64 KB).

Each line is sealed (`seal_line`): 12 random nonce bytes, then the message's JSON under AES-256-GCM with this PC's chat key and the associated data `aw chat line`, all in base64. The chat key is 32 random bytes kept in `chats.key` in the profile's data folder, itself sealed for this Windows account with DPAPI (`storage_key`). It is made the first time. If `chats.key` cannot be read, a new key is made and chats saved under the old one can no longer be read.

| Folder (under the profile's data folder) | Content | Lifetime |
|---|---|---|
| `cache\chats\<room>\` | blocks of every room that is not saved | deleted when the app closes (`ChatStore::close`) and again at the next start (`ChatStore::open`), which covers a crash |
| `cache\blobs\<hash>` | files messages carry, staged or fetched; also `<hash>.part`, `<hash>.staging` and `<hash>.watch` while in progress | same as above |
| `chats\<room>\` | blocks of a saved room, `saved.bin`, and `files\<hash>` | until the room's time is up or the user stops saving it |

The profile's data folder is `%APPDATA%\Anchor Watch`, or the folder in `AW_DATA_DIR` for a debug build's test rig, or `profiles\<n>` under the data folder for a second copy in debug mode (`profile_dir` in `social.rs`).

The block files and `saved.bin` are sealed. The files messages carry (`cache\blobs` and a saved room's `files` folder) are kept as they are.

### 5.3 Saved chats

Saving is per room and local to this PC. The page's menu (`ChannelPanel.svelte`, `KEEP`) offers 10 days, 30 days, 6 months (182 days), a year (365 days) and indefinitely. The command `set_saved(room, days, keep)` turns days into `now_ms() + days * 86_400_000`; no days means for good.

`ChatStore::set_saved(room, keep, until_ms)`:

1. Works out the room's current folder and its target folder (`chats` when keeping, `cache\chats` when not).
2. Sets or clears `Room::saved` (`SavedInfo { until_ms, saved_ms }`).
3. If the folders differ, removes the target, then renames the folder across. If the rename fails it copies the folder and deletes the old one.
4. When keeping: writes `saved.bin` (`{ room, saved: { untilMs, savedMs } }`, sealed with DPAPI) and calls `keep_file` for every file the room's messages carry. `keep_file` copies `cache\blobs\<hash>` to `chats\<room>\files\<hash>` if the blob is here and the copy is not.
5. When not keeping: deletes `saved.bin` and the `files` folder. The messages are back in the cache and go when the app closes.

Later, each file fetched for a saved room is copied next to it as well (`fetch_file` and `watch_file` call `keep_file` after a successful fetch).

Retention:

- At start, `load_saved` reads every folder under `chats` that has a readable `saved.bin`. A room whose `until_ms` has passed is deleted from disk outright. The rest are read back into memory, block by block, line by line. Lines that do not open with the chat key or do not parse are skipped. Messages read back are not verified again.
- While running, `Social::run` calls `ChatStore::expire` once a minute. A room whose time is up goes back to the cache (`set_saved(room, false, None)`), so it is still readable until the app closes.
- `ChatStore::remove` forgets a room entirely (leaving a group, and similar). It deletes the folder and the in-memory room.

`ChatStore::size(room)` is the folder's size on disk, plus, for a room that is not saved, the sizes of the blobs its messages carry. The page shows it beside each chat.

### 5.4 Finding a file

`ChatStore::file_path(hash)` looks in `cache\blobs` first, then in the `files` folder of every saved room. `Social::blob_path` adds profile pictures and headers after that. `partial_path(hash)` is `cache\blobs\<hash>.part`.

## 6. Sending a message

### 6.1 From the page

The page calls the `send_message` command with a room, an `Outgoing` value and an optional `reply_to`. `Outgoing` is what the page may ask for. It is not the same as `Body`:

| `Outgoing` | Becomes | What the back end does first |
|---|---|---|
| `text { text }` | `Body::Text` | trims, refuses more than `MAX_TEXT` characters |
| `poll { title, options }` | `Body::Poll` | trims, cuts the title to 300 and each option to 100 characters, drops empty options |
| `vote { poll, choice }` | `Body::Vote` | nothing |
| `files { text, files[] }` | `Body::Files` | each file is named by a hash that must already be staged (section 9); the size is read from disk and checked against the send limit; a thumbnail is kept only if it is staged and between 1 byte and `MAX_THUMB` |
| `sticker { name }` | `Body::Files` with one file | finds the sticker's full picture by name (`stickers::path`) and stages it with `attach_path` |
| `memo { base64, durationMs, peaks }` | `Body::Memo` | decodes, refuses more than `min(send limit, MAX_MEMO_BYTES)`, stages the bytes, caps the duration at `MAX_MEMO_MS`, keeps at most 256 peaks |
| `delete { target }` | `Body::Delete` | nothing |
| `call` | `Body::Call` | nothing |

There is no `Outgoing` for `Body::Llm`. Only the back end makes those.

After building the body, `send_message`:

1. Looks in the text of a `Text` or `Files` body for an LLM command, or for a reply to an LLM answer (`llm::asked`).
2. Applies the picture rate limit (`ChatStore::picture_wait`, section 16). Over the limit, the send fails with "You can send 10 pictures in 30 seconds here. Try again in N s."
3. Calls `Social::post`.
4. If step 1 found something to ask, starts `llm::answer` in the background.

### 6.2 `Social::post`

1. `room_members(room)` must give a list that includes this user.
2. `Message::new` signs the message. `check` runs.
3. The message is added to the store and the room is marked read.
4. The page hears the event `chat` with `{ room, message }`.
5. `reconnect_room` makes one try at reaching members who are not linked.
6. `broadcast(members, { "t": "msg", "message": m }, keep = true)` sends it.

`broadcast` handles each other member separately:

- Not online: the payload goes into the outbox for that member.
- Online: a thread sends it with `Social::request`. If the request fails, the payload goes into the outbox for that member.

`Social::request` seals the payload for the receiver and sends it through the node's peer channel with `CALL_TIMEOUT` (3 seconds). Sealing, sessions and routes are described in the documentation for friends and transport.

### 6.3 The outbox: messages that wait

`Outbox` (`social.rs`) holds payloads for members who could not be reached.

- One queue per member, at most `MAX_QUEUED_PER_PEER` (200) each and `MAX_QUEUED` (2000) in all. When a queue is full its oldest entry goes. When the total is over, the longest queue loses its oldest.
- The same message ID is not queued twice for one member.
- It is written to `outbox.bin` in the profile folder, sealed for this Windows account with DPAPI, on each tick of `Social::run` when it changed (written to `outbox.tmp` and renamed) and when the app closes. It is read back at start (`Outbox::load`), keeping only payloads of type `msg` for well-formed node IDs.

Delivery has two paths, because a member who cannot be reached may still be able to reach us:

1. **We reach them.** `flush_outbox(peer)` runs after a successful hello and on every tick for members who are online (`flush_outboxes`). It sends each queued payload in order. A payload is removed only after the peer answered. If the peer went offline the rest waits. A payload for a room the peer is no longer in is dropped. A payload the peer refuses while it is online is dropped after `MAX_REFUSALS` (3) refusals.
2. **They reach us.** The answer to their `hi` carries copies of everything queued for them in a `queued` array (`on_hi`). The copies stay in the queue until they say they have them: either a `got` message with the IDs, sent right after, or the `got` field of their next `hi`. On the receiving side (`hello_at`), each queued payload goes through `on_message`, and the IDs taken are remembered in `got_from` (at most 200 per peer).

At start, `restore_waiting` looks at this user's own messages in the outbox. A message whose file is no longer here (the blob cache was cleared) cannot be served any more and is dropped from the outbox. A message that waits for every other member of its room, so it reached no one, is put back into the store so it still shows in the chat.

The page asks `waiting_messages(room)` and gets `{ ids, who }`: the IDs of messages that wait for every other member, and for a two-person chat the friend's name. `ChatView` shows "Waiting to send." under those, and a fuller note under the last one. The event `chat-waiting` tells the page to ask again.

## 7. Receiving a message

All peer payloads arrive in `Social::handle`. It opens the sealed envelope, refuses blocked senders, and refuses anyone who is not a contact (a friend or a member of a shared group), except for the first-contact message types. The payload's `"t"` field selects the handler. Chat uses four: `msg`, `history`, `blob` and `got`.

`on_message(peer, payload)`:

1. Parses `payload.message` as a `Message`.
2. `room_members(m.room)` must exist (we are in that room).
3. The sender must be a member of the room, and so must the message's author. The sender and the author need not be the same person.
4. Calls `take_message`.

`take_message(m, old)` is shared by direct messages, queued messages and history. `old` is true for a message that comes with a room's history:

1. Finds the author's keys (`keys_of`). An unknown author is refused.
2. `m.verify(keys)`: signature and `check`.
3. A message from a blocked author is dropped without an error.
4. For a `delete`: if the target is in the store and was written by someone else, the delete is refused ("only the author can take a message back"). If the target is not in the store, the delete is stored as it is.
5. Adds the message to the store. If it was new:
   - Each carried file is recorded in `blob_rooms` as `(room, hash) -> download`.
   - The page hears `chat` with `{ room, message: for_page(m), old }`.
   - For a voice memo, a thread fetches the file at once (`fetch_file`), so it plays without a wait.

`for_page` cleans every file's name with `clean_file_name` (drops control characters and `\ / : * ? " < > |`, keeps at most 120 characters, `file` if nothing is left) and its type with `clean_mime` (must be `kind/subtype` in ASCII letters, digits and `.+-`, lower-cased; anything else is guessed from the name by `mime_of`).

On the page, `ChatView` adds the message to its list if the room matches, calls `read_room`, and scrolls down if the list was at the bottom.

### Unread counts

`Social::reads` maps a room to the time stamp of the newest message when the room was last marked read (`mark_read`, called by `post`, `open_room` and the `read_room` command). `unread(room)` counts messages newer than that by someone else, leaving out votes and deletes (`ChatStore::unread_since`). The marks of saved rooms are written to `reads.bin` in the profile folder, sealed with DPAPI, each time one changes, and read back at start. Marks of rooms that are not saved are in memory only, since those rooms start each run empty.

## 8. History exchange

Messages exist only where a member's app holds them. History is therefore asked of the other members.

### 8.1 Opening a room

`open_room(room)` (the page's `openRoom`):

1. `room_members` must exist. `reconnect_room` makes one try at unreachable members.
2. The first time a room is opened in this run (`Social::fetched`), a thread asks every other member who is online, one after another, for `{ "t": "history", "room", "limit": PAGE }` (`ask_history`). Every message in the answer whose room matches goes through `take_message`. If anything was added, the page hears `chat-history { room }` and loads the room again.
3. The room is marked read.
4. The newest `FIRST_PAGE` (50) messages of the local store are returned at once, cleaned by `for_page`.

So the page shows what is here immediately and fills in when the others answer.

### 8.2 Scrolling up

When the list is scrolled to within 60 px of its top, `ChatView.older` calls `older_messages(room, before)` with the ID of its oldest message. `Social::older`:

1. Takes up to `PAGE` (50) messages before that one from the local store.
2. If that is fewer than `PAGE`, asks every online member for history before the oldest message it has, sending both `before` (the ID) and `beforeTs` (its time, used when the asked member does not have that message).
3. If no member added anything, the room is marked complete.
4. Returns the page again from the store, and `complete` when the room is marked complete and the page is short.

The page then shows "The beginning of what members online have."

### 8.3 Answering

`on_history(peer, payload)` requires the room to be one we are in and the asker to be a member. The limit is the asked `limit` (default `PAGE`), never more than 100. With `before` it answers `ChatStore::before(room, before, beforeTs, limit)`, otherwise `ChatStore::latest(room, limit)`. The answer is `{ "messages": [...] }` with the stored, signed messages.

Everything a member holds is served, including the delete and vote messages, since those are messages like any other.

## 9. Files: staging

A file must be in `cache\blobs` under its hash before a message can name it. That is staging. The page stages each file as it is added to the message, not on Send, so a file that is too big is refused at once.

| Command | Source | Path in the back end |
|---|---|---|
| `stage_chat_file(name, mime, base64)` | a file the page holds: picked in Send File, or pasted | `attach_bytes`: size against the send limit, `stage_file` (SHA-256 of the bytes, written to `blobs\<hash>` if not there) |
| `stage_chat_path(path)` | a file dropped on the window | `dropped::chosen(path)` must pass, then `attach_path` |
| `stage_clip(id)` | a clip from the clip library | `clips::clip_file`, then `attach_path` |
| `unstage_chat_file(hash)` | a file taken off the message again | deletes `blobs\<hash>` unless some message carries that hash (`ChatStore::carries`) |

`attach_path` checks the size from the file's metadata against the send limit, then calls `stage_path`, then checks the counted size again. `stage_path` reads the file in parts of 1 MB and hashes it without holding it in memory, then copies it to `blobs\<hash>.staging` and renames that to `blobs\<hash>`, so a copy cut short is never taken for the file. The file is read twice: once to hash, once to copy.

Each returns an `Attached` with the cleaned name, the type (`clean_mime` for page files, `mime_of` for paths), the size and the hash.

`dropped.rs` is the guard for paths. The page names files by path, so the back end only opens a path the user really dropped. `dropped::remember` is called from the window's drag and drop handler in `main.rs`. It keeps each path as given and as `canonicalize` resolves it, at most `MAX_KEPT` (128) entries, in memory only. `dropped::chosen` refuses any other path with "Drop the file on the window first."

### The send limit

`Social::send_limit` is the biggest file this user sends. It starts at `DEFAULT_MAX_FILE` (100 MB), is read from the setting `net.file_limit` (`NET_FILE_LIMIT`) at start, and is set with the command `set_file_limit`, clamped to `MIN_MAX_FILE` (1 KB) through `MAX_FILE_CLAIM` (64 GB). It limits only what this user sends. What this PC takes in is limited by `MAX_FILE_CLAIM` alone (`Social::max_file`).

### In the composer

`Composer.svelte` keeps a tray of pending files above the text box:

- Sources: `attachFiles` (picked or pasted `File` objects), `attachPaths` (dropped paths, from `ChatView`'s drag and drop listener), and `app.clipToShare` (a clip chosen in the clip browser).
- At most `MAX_FILES` (10). More are refused with a note.
- A video gets a thumbnail before it counts as ready (`makeVideoThumb`, section 11.4).
- Paste: files on the clipboard are added unless the clipboard also has plain text, a memo is being recorded, a popup is open, or the paste targets another input.
- On Send the page sends `files` with each file's name, type and hash, and the typed text as the note.
- A file removed from the tray, or left when the composer is destroyed, is unstaged, unless another pending entry has the same hash.

## 10. Files: the fetch protocol

### 10.1 The request

One piece of a file is asked with:

```
{ "t": "blob", "room": "<room>", "hash": "<sha-256>", "offset": <u64>, "len": <u64> }
```

and answered with:

```
{ "size": <file size on the sender's disk>, "~bytes": <the piece> }
```

`chat::PIECE` is 256 KB. The sender never returns more than one piece per request.

The piece does not travel as base64 inside the sealed JSON. A payload with a `~bytes` field (`identity::BYTES`, set with `with_bytes`, read with `bytes_of`) is sealed as its JSON without that field, a line break, then the bytes as they are (`plain_of`, `payload_of` in `crates/aw-social/src/identity.rs`). The envelope's body is base64 once, so a piece costs four bytes on the wire for three of file; inside the JSON as well it was 16 for 9.

The hashes of a file's pieces are asked with:

```
{ "t": "blob-map", "room": "<room>", "hash": "<sha-256>", "from": <first piece>, "count": <how many> }
```

and answered by `on_blob_map` with `{ "size": <file size>, "~bytes": <32 bytes of SHA-256 for each piece> }`, at most `MAP_PAGE` (256) pieces a request. It is allowed and counted exactly as a piece is (10.2, 10.3).

### 10.2 Serving a piece: `on_blob`

1. `blob_for(peer, room, hash)` decides whether the asker may have the file:
   - If the hash is a chat file here, a room must be given, the asker must be a member of that room, and a message of that room must carry the hash (`room_carries`). The room need not be the one the file was first seen in.
   - Otherwise the hash may be a profile picture or header, which any contact may fetch, without a room.
   - The refusal is the same text ("no such file here") whether the file is missing or not theirs, so asking reveals nothing.
2. If the file is a download on request, `downloads_out.begin(peer, hash)` applies the 10 second rule. A refusal carries `limit::wait_text(wait)`.
3. The piece is read from `offset`, at most `min(len, PIECE)` bytes, and returned as bytes (10.1).

`room_carries(room, hash)` answers "does a message of this room carry this file, and is it a download". It is looked up once and remembered in `blob_rooms`. If several messages of the room carry the same hash, it counts as a download only if every one of them carries it as a download.

### 10.3 The 10 second rule

`aw_proto::limit::Downloads` keeps, per person, what they last started and when.

- `EVERY` is 10 seconds.
- `begin(who, what)`: allowed if nothing was started by `who` within `EVERY`, or if what was started is the same thing (pieces of one file, or a download taken up again). Otherwise it returns how long is left. An entry is forgotten once its 10 seconds are over. The time is counted from the start of the download and is not pushed out by asking again.
- `once(who)`: like `begin`, but asking for the same thing again is refused too. The sound board uses this for copies.
- `release(who)`: the download never happened and does not count.
- `wait(who)`: how long is left, if anything.
- `REFUSAL` is the fixed sentence "One download every 10 seconds from each person." `wait_text` adds "Try again in N s." `wait_from` reads N back out of any error text, capped at `EVERY`.

Both ends keep one. The sender (`downloads_out`) refuses. The asker (`downloads_in`) does not ask a member it took a different download from in the last 10 seconds. If the two disagree, for example after a restart, what the sender says holds.

Not counted: voice memos, pictures under `SHOWN_PICTURE_MAX` (8 MB), video thumbnails, profile pictures and headers, and a sound bite fetched to be played.

### 10.4 Fetching a whole file: `fetch_file` and `fetch_pieces`

`fetch_file(room, hash, size)`:

1. If the file is already here, returns its path.
2. If the hash is already being fetched (`Social::fetching`), fails with "already being fetched".
3. Runs `fetch_pieces`, then on success `keep_file` (for a saved room).

`fetch_pieces`:

1. Refuses a hash that is not a hash, a size of 0, and a size over `max(MAX_FILE_CLAIM, MAX_MEMO_BYTES)`, which is 64 GB.
2. The sources are the room's other members who are online. None means "No one who has that file is online."
3. For a download on request, `downloads_in.begin(source, hash)` is asked for each source; one that is inside its 10 seconds is left out. None left fails with the wait text.
4. If a fetch of this file stopped part way earlier (`Social::partials` has its piece hashes and which pieces are in `blobs\<hash>.part`, and that file is still `size` long), it carries on from there. Otherwise the piece hashes are asked for (`blob-map`, a page at a time, from the first source that answers them all with the right size) and `.part` is created at its full length with nothing written.
5. The pieces still missing go on a list. Threads take from it: `PIECES_AT_ONCE` (4) for each source, 1 for each while this PC is in a call, at most `MOST_AT_ONCE` (12) in all. Each thread asks its source for one piece, and for the next as soon as that one is in: nothing waits for a batch.
   - A piece is good if it is as long as its place in the file says and its SHA-256 is the one in the map. It is written at its offset, counted, and `file-progress` is emitted.
   - Anything else puts the piece back on the list for whichever thread is free next. A thread stops asking its source after `SOURCE_MISSES` (2) misses in a row, or at once when the source names a wait.
6. If pieces are still missing when every thread has stopped, the hashes and the have-list are put in `Social::partials`, the `.part` file stays, and the fetch fails with "The file stopped coming at N%. Try again to carry on from there." (or the wait text when nothing came). The next `fetch_file` for the hash carries on.
7. When every piece is in, the whole file is hashed: the pieces matched what the source said, the whole must match what the message says. Then `.part` is renamed to `blobs\<hash>`. A mismatch deletes it.
8. A failure emits `file-progress` with received 0 and size 0, which tells the page to drop its bar.

The file is never held in memory on either side. A partial file lives in `blobs\`, which is emptied when the app starts and when it closes, so a fetch is carried on within one run of the app, not across a restart.

#### Pausing

`pause_file(hash)` puts the hash in `Social::paused` (only while it is being fetched); `resume_file(hash)` takes it out and wakes the fetch (`Social::resumed`). A thread asking for pieces stops before its next piece when the hash is paused, so the pieces already asked for still come. With pieces left, `fetch_pieces` then emits `file-progress` with `paused: true`, tells the sources (below) and waits; taken up again, it starts its threads anew for what is missing. The call that started the fetch stays open the whole time, so a Save keeps the place the user chose. In the page the Save button of the file's box is Pause, then Resume, while its download runs (`FileItem.svelte`, `VideoItem.svelte`).

#### Canceling

`cancel_file(hash)` puts the hash in `Social::canceled` and wakes a paused fetch. The threads stop before their next piece; `fetch_pieces` then deletes the `.part` file, tells the sources "stopped" and fails with `CANCELED` ("Download canceled."), which the page shows nothing for. Cancel is the button beside Pause.

The sender can stop one person's download: the X at the end of that person's row calls `stop_sending(peer, hash)`. The pair is kept in `Social::stopped` for `REFUSED_FOR` (30 s); `on_blob` and `on_blob_map` refuse it with "The sender stopped this download." (`not_refused`). The one fetching stops asking that source at the first such answer; with no other source left its fetch fails with the same words, and what arrived is kept as for any stopped fetch. After the 30 seconds they may start it again.

#### What the sender is shown

Each `blob` request of a whole-file fetch carries `have`: how many bytes of the file the one fetching has. For a file downloaded on request, `on_blob` emits `file-sending { hash, peer, have, size, state: "going" }` to this PC's page. The one fetching also sends

```
{ "t": "blob-note", "room": "<room>", "hash": "<sha-256>", "have": <u64>, "state": "paused" | "done" | "stopped" }
```

to its sources when it pauses, finishes or stops (`note_sources`, one short thread each, not waited for). `on_blob_note` allows it as it allows a piece and emits the same event with that state. Nothing is kept in the back end.

The page keeps both directions in `lib/transfers.svelte.ts` (one listener each, started with the app): `transfers.down[hash]` for a download here, `transfers.up[hash]` for the people downloading from here, with a speed taken over the last 4 seconds. `chat/Uploads.svelte` shows the second under the file's box: for each person their picture (24, no name), beside it a bar with the figures under it: percent, bytes of bytes, speed, about how long is left. A row goes 3 s after "done", at once on "stopped", after 30 s of silence, and after 10 minutes paused.

### 10.5 The transport under it

Each piece is one request and one reply over the node's peer signaling (`crates/aw-transport/src/udpsig.rs`). The constants that matter for file speed, as that file has them:

| Constant | Value | Meaning |
|---|---|---|
| `FRAGMENT` | 1150 bytes | payload per datagram |
| `MAX_REPLY` | 4 MB | the largest reply; a 256 KB piece in a sealed envelope fits well inside |
| `MAX_REQUEST` | 1 MB | the largest request |
| `WINDOW` | 32 | fragments in flight when a message starts |
| `MAX_WINDOW` | 512 | the most the window grows to |
| `KEPT_WINDOW`, `WINDOW_KEPT` | 128, 10 s | the next message to the same address starts with the window the last one reached, up to 128, if that was within 10 seconds |

The window grows as fragments are acknowledged and halves on a loss, so a file's pieces go as fast as the path between the two PCs carries. The comments in `udpsig.rs` and `fetch_pieces` give the reason: a fixed window of 32 fragments is about 37 KB a round trip, which at 25 ms is 800 KB a second however fast the line, and pieces asked one after another come no faster than a piece and its round trips. Hence the adaptive window and `PIECES_AT_ONCE` (4).

### 10.6 Which files fetch by themselves

| What | Who starts the fetch | Counted by the 10 second rule |
|---|---|---|
| Voice memo | the back end, when the message arrives (`take_message`), and the page's `Attachment` on mount | no |
| Picture under 8 MB | the page's `FileItem`, on mount, unless held back (section 16) | no |
| Video thumbnail | the page's `VideoItem`, on mount, unless held back | no |
| Picture of 8 MB or more, any other file | the user presses Save | yes |
| Video | the user presses play (streamed, section 11) or Save | yes |

All of them use the same command, `fetch_file(room, hash, size)`, which returns the path. The page then reads the bytes of small files with `file_bytes(hash)` and makes an object URL.

### 10.7 Progress and Save

- `file-progress` carries `{ hash, received, size }`. `FileItem` listens while it is busy with that hash, shows a percentage, and works out a speed from the marks of the last two seconds once 300 ms have passed.
- **Save** calls `save_file_as(room, hash, size, name)`. The back end cleans the name, opens the Windows Save dialog titled "Save a copy" (`themes::save_dialog`, starting in Downloads), then fetches the file if needed and copies it to the chosen place with `std::fs::copy`. It returns the path, or nothing if the user cancelled. The file never passes through the page, so its size does not matter.
- A picture's full-screen view has Copy and Save. Copy goes through `copyPicture` (section 14.4).

## 11. Streamed video in chat

A video in a message is not downloaded before it plays. The page's player asks for byte ranges and the back end fetches just those pieces.

### 11.1 The `clip` protocol

`main.rs` registers the asynchronous URI scheme `clip`, which the web view reaches as `http://clip.localhost/`. Each request is answered on its own thread by `social::clip_response`. The content security policy in `tauri.conf.json` allows it under `media-src`.

The page builds the address with `clipStreamUrl(room, hash, size)`:

```
http://clip.localhost/<room name as hex of its UTF-8 bytes>/<hash>/<size>
```

`clip_response`:

1. Splits the path into exactly three parts. The room is decoded from hex (`unhex`, at most 512 hex digits). The size must be a positive number. Otherwise: 400.
2. Reads `Range: bytes=a-b` or `bytes=a-`. Without a usable range it takes the whole file.
3. Calls `watch_file(room, hash, size, from, to - from)`.
4. Bytes: 206 with `Content-Type: video/mp4`, `Accept-Ranges`, `Content-Range`, `Cache-Control: no-store` and `Access-Control-Allow-Origin: *`. The last header is there so the page can draw a frame to a canvas for a thumbnail.
5. No bytes: 416. An error: 502 with the reason as text.

### 11.2 `watch_file`

`watch_file` returns up to `WATCH_ANSWER` (four pieces, 1 MB) from `start`:

1. If the whole file is here, it is read from disk.
2. Otherwise the size must be between 1 byte and `MAX_FILE_CLAIM` and `start` inside it.
3. A `Watched` entry is made for the hash on first use: a file `blobs\<hash>.watch` set to the full size, and a `have` flag per piece. It is refused if that would leave less than `DISK_MARGIN` (2 GB) free on the disk. A later call with another size for the same hash is refused.
4. Each piece the asked range touches and that is not here yet is fetched with `fetch_piece` and written at its place. The entry's lock is not held while fetching, so a reader of parts that are here does not wait. Two readers may fetch the same piece at once.
5. Every piece but the last must be exactly `PIECE` long, or the file counts as damaged.
6. When every piece is here, the whole file is hashed. If it matches, `.watch` is renamed to `blobs\<hash>` and `keep_file` runs. If not, it is deleted and the read fails.

A player reads the end of an MP4 first, where the index is, and jumps when the viewer does. The piece map makes any order work.

`fetch_piece(room, hash, size, offset)` asks each online member, each at most twice, for the one piece. Watching counts as a download: `downloads_in.begin(source, hash)` is asked first. If every source is inside its 10 seconds, the function sleeps for the shortest wait plus 300 ms and tries one more round. Only after that does it fail with the wait text. The comment explains why: a viewer who starts a second clip from the same person right after the first should wait those seconds, not be told the clip cannot be played.

### 11.3 The tile: `VideoItem.svelte`

- Shows the sender's thumbnail (fetched as a small file of its own), the length from `thumb.durationMs` and a play button. The tile takes the video's own shape from `thumb.width` and `thumb.height`, or 16:9.
- Play first calls `openClipStream` (the HEVC path, below), because the back end can tell from the clip's index whether it is HEVC:
  - The call succeeds: the clip is HEVC and is converted. The player's source is the `MediaSource` URL.
  - The error contains "not HEVC": the clip is the player's own from now on, with `clipStreamUrl` as its source.
  - The error contains "HEVC" otherwise (no decoder plugin): the error is shown and nothing plays.
  - Any other error: the player tries it this once.
- If the player fails, or loads metadata with no picture width, `failed()` asks the back end `clip_problem(room, hash, size)`, which tries to read the first byte and returns the reason if it cannot. That separates "no one who has it is online" from "a kind this app does not show".

### 11.4 Thumbnails

The sender's app makes the thumbnail when the file is added (`makeVideoThumb`):

1. `drawVideoThumb`: the page loads the staged video from `clipStreamUrl` into a hidden `<video>`, seeks to `min(0.5 s, half its length)`, draws the frame to a canvas scaled so its longer side is at most `THUMB_SIDE` (480 px), encodes a JPEG at quality 0.8 and stages it with `stageChatFile('thumbnail.jpg', …)`. It gives up after `THUMB_WAIT_MS` (8 seconds) or if the video has no picture.
2. If that gave nothing, the back end's `clip_thumbnail(hash)` is asked. `clip_convert::thumbnail` decodes the first picture of an HEVC clip with the plugin decoder (it tries the first 30 samples), reads it back from the graphics card, takes every Nth pixel so the longer side is about 480, converts BT.709 limited range to RGB and makes a JPEG. It is staged only if it is at most `MAX_THUMB`.

The thumbnail travels as `Attached::thumb` and is fetched like a picture.

### 11.5 HEVC conversion: `clip_convert.rs`

The web view's player decodes no HEVC. An HEVC clip is converted to H.264 on the graphics card while it is watched.

`clip_stream_open(room, hash, size, out)`:

1. Reads the clip's index with `aw_clip::demux::read` through a reader built on `watch_file`, so only the needed parts are fetched.
2. Requires a video track of kind HEVC with samples ("This clip is not HEVC." otherwise) and a plugin part with the role `video.hevc-decoder` (`plugins::encoder_program`). Without one it fails with the `NO_DECODER` text, and the clip can only be saved.
3. Registers a `Session` (`stop`, `reading`, `jump`, `at`) under a new number and returns `Opened { session, durationMs, width, height }`.
4. Starts a thread "clip fetch" that keeps the file fetched `FETCH_AHEAD` (4 MB) ahead of where the converter reads, one `PIECE` at a time.
5. Starts a thread "clip convert" that runs `stream` and sends its output down the Tauri channel `out`.

`stream`:

- Opens the graphics device at realtime priority (`GpuPriority::Realtime`), starts the plugin's decoder (`ProgramDecoder`, priority `realtime`) and an H.264 encoder (`pipeline::video::clip_encoder`) side by side.
- Encoder settings: the clip's size rounded down to even numbers, its frame rate worked out from the sample count and clamped to 1 through 240, 12,000 kbit/s, High profile, a keyframe every 2 seconds, `RateControl::Quality { quality: 72 }`, `quality_vs_speed: 33`, least delay.
- Works in stretches of about `PIECE_MS` (1000 ms) of pictures and stays at most `AHEAD_MS` (20 seconds) ahead of where the viewer is.
- For each stretch it forces a keyframe, reads each sample (converted from length-prefixed units to Annex B by `annex_b`, with the parameter sets in front of a sync sample), decodes it, copies each decoded picture into one of `RING` (8) NV12 textures and submits it to the encoder. It waits up to 10 seconds for the encoder at each point before failing.
- The sound that belongs to the same stretch is copied as it is.
- A jump (`clip_stream_seek`) restarts decoding at the last sync sample at or before the target. The pictures up to the target are decoded only, not encoded.
- Windows' timer is set to 1 ms for the duration (`FineTimer`).

Each channel message starts with one byte that says what it is:

| Byte | Constant | Body |
|---|---|---|
| 2 | `SAYS_KIND` | the MIME string for the player, such as `video/mp4; codecs="avc1.xxxxxx, mp4a.40.2"` |
| 0 | `SAYS_HEADER` | the fragmented MP4 header (`aw_clip::fmp4::header`) |
| 1 | `SAYS_PIECE` | one piece (`fmp4::piece`) |
| 3 | `SAYS_END` | the clip's end (a jump back may still follow) |
| 4 | `SAYS_FAILED` | why it stopped, as text |

On the page, `openClipStream` creates a `MediaSource`, adds a `SourceBuffer` for the announced kind, and appends pieces as they come. It starts playback with the first piece, tells the back end where the player is once a second (`clip_stream_at`), sends `clip_stream_seek` when the player seeks outside what is buffered, and every `CLIP_TIDY_MS` (5 seconds) removes what lies more than `CLIP_KEPT_S` (20 seconds) behind the player. `close()` sends `clip_stream_close`.

## 12. Polls

- Made in `ChatView`'s Create Poll window: a title (up to 300 characters) and 2 to 10 options (up to 100 characters each).
- Sent as `poll`. The message's ID is the poll's ID.
- A vote is its own message: `vote { poll, choice }`. Clicking the option already chosen sends `choice: null`.
- `ChatStore::tally(room, poll, me)` walks every message of the room in order and keeps each author's latest vote for that poll. It returns `Tally { counts, voters, mine }`. A choice outside the poll's options is ignored.
- The page asks `poll_tally(room, poll)` when the poll is shown and again every time a message arrives in the room (`tick`).
- Votes are not shown as messages and are not counted as unread.

A tally is computed from the votes this PC holds. Votes that are older than what has been loaded from other members are not in it.

## 13. Voice memos

Recording (`Composer.svelte`):

1. The microphone is opened with the call's settings (`openMicrophone`, the chosen device or the default one, noise suppression and echo cancellation as set for calls).
2. A `MediaRecorder` records the processed microphone as `audio/webm;codecs=opus` at 32,000 bit/s, in chunks of 250 ms.
3. Every 100 ms an analyser (FFT size 1024) gives the loudest sample of the moment, stored as `min(255, peak * 3)`. These are the waveform peaks.
4. Recording stops by itself at `MAX_MS` (10 minutes).
5. After stopping, the memo can be scrubbed and played before it is sent, or thrown away.

Sending: the page reduces the peaks to at most `MEMO_BARS` (96) with `resample` and calls `send_message` with `memo { base64, durationMs, peaks }`. The back end stages the bytes and posts `Body::Memo { size, hash, durationMs, peaks }`.

Receiving: the back end fetches the file as soon as the message arrives. `Attachment.svelte` calls `fetch_file` and `file_bytes`, makes a blob URL of type `audio/webm`, and plays it with an `Audio` element. The waveform (`Waveform.svelte`) fits the peaks to the width it has, 3 px bars with 2 px gaps, and scrubs on click or drag.

The message does not say what format the memo is in. The page assumes WebM.

## 14. Replies, deletes, links, copying

### 14.1 Replies

`reply_to` holds the ID of the answered message. In `ChatView`:

- A reply directly under the message it answers is joined to it by a line between the two pictures.
- A reply further down shows a quote: the author's name and the first 100 characters of the answered message, or "a message not here" if it is not loaded.
- The composer's reply bar shows the first 80 characters.
- An LLM answer is a reply to the message that asked.

### 14.2 Deletes

Delete is a message, not an erasure. The author's menu has Delete message, which sends `delete { target }`.

- The back end refuses a delete whose target is here and belongs to someone else.
- The page hides a message only when a delete in its list names it and has the same author (`deleted` in `ChatView`). Deletes and votes are never shown themselves.
- The target stays in the store, in the block files and in what is served as history. Its files stay in the blob cache. Hiding is done by each reader's page.

### 14.3 Links

`LinkedText.svelte` cuts text into plain parts and web addresses (`linkParts`): anything matching `https?://` followed by characters other than whitespace and `< > " ' backtick`. Trailing sentence marks (`. , ; : ! ?`), a closing `]` or `}`, and a closing `)` that has no opening one inside the address are not part of the link.

A click calls the command `open_chat_link` (in `plugins.rs`), which accepts only `http://` and `https://` addresses that pass its own check (`chat_link`) and opens them with `explorer.exe`, so the user's browser shows them. Nothing is opened inside the app.

### 14.4 Copying

The message menu offers Reply, Copy picture (for the picture under the pointer, or the message's only one), Copy text, or Copy file name(s) when there is neither text nor a picture.

`copyPicture` (`social.ts`) draws the shown `<img>` to a canvas, makes a PNG, and sends the back end one raw body: width, height and PNG length (4 bytes each, little-endian), the PNG, then the RGBA pixels. `clipboard::copy_picture`:

- refuses a picture of 0 pixels or more than `MOST_PIXELS` (8192 x 4608), a pixel count that does not match, or a PNG without the PNG signature;
- builds a bottom-up 32-bit `CF_DIB` with see-through parts put on white;
- opens the clipboard (up to 5 more tries, 40 ms apart), empties it, and sets the bitmap and, under the registered format `PNG`, the PNG.

It is done in the back end because the page may only write the clipboard while its window has the focus.

### 14.5 Grouping in the list

Messages by one author within 5 minutes form a run with one picture and name. A run also breaks at any reply and at any line from the app (an LLM answer or a call line).

## 15. Mentions

Mentions are entirely page-side. The message is plain text.

- **Typing.** In `Composer`, an `@` that starts a word opens a list of the room's other members (`others`), narrowed by what follows, matched against the start of each member's name or local nickname, at most `NAMES_MAX` (8) rows. Up and Down move, Enter or Tab or a click inserts, Escape closes. What is inserted is the member's own name, not the local nickname, because that is the name their app knows them by.
- **Matching.** `mentions(text, name)` in `alerts.ts` looks for `@<name>` without regard to case, where the character before the `@` and the character after the name are not a letter, digit or underscore.
- **Showing.** `ChatView.namesMe` marks a `text` or `files` message from someone else whose text names this user. It gets the `mention` class (a gold background).
- **Sound.** `App.svelte` listens to every `chat` event in the main window and plays the `mention` alert for such a message, unless the event says `old` (it came with a room's history) or the message is more than `MENTION_FRESH_MS` (2 minutes) old.

## 16. The picture rate limit

One person may send one room at most `PICTURE_BURST` (10) pictures within `PICTURE_BURST_MS` (30 seconds). Stickers are pictures and count.

- **Sending.** `ChatStore::picture_wait(room, author, more, now)` looks at the author's messages of the last 30 seconds, counts their pictures, and returns how long until `more` further pictures fit, or nothing if they fit now. `send_message` refuses with the wait in seconds. Files that are not pictures, other people and other rooms are not affected.
- **Showing.** A reader's page does the same count over the messages it has loaded (`held` in `ChatView`). A message that takes its author past the limit is held back: each of its pictures shows as a box with **Show**, and its video thumbnails do not load. A held message does not count against the next one. This is the defense against an app that does not keep to the sending rule.

`Body::pictures()` counts files whose type starts with `image/`, whatever their size.

## 17. The call message

Starting a call in a two-person chat posts a line in that chat.

1. `app.joinVoice(room)` (`app.svelte.ts`) checks whether the room is a `dm/` room and the friend is not already in its call (`starts`).
2. If so, after joining it sends `send_message(room, { type: 'call' })`.
3. `Body::Call` is refused by `check` outside a `dm/` room.
4. `ChatView` shows it as a line from "System" with a speaker icon: "You started a call." or "<name> started a call."
5. The last call line from someone who is calling right now (`app.calling`: the friend is in the call of our chat, we are not, and the call is not settled) has **Join** and **Ignore**. Join calls `app.joinVoice(room)`. Ignore adds the friend to `app.settledCalls`.

The ringer and the banner are driven by the same `app.calling` list (section 22).

## 18. The LLM commands

`/claude` and `/gpt` let a user ask a language model from the chat with their own API key. The request goes from the asking user's PC straight to the provider.

### 18.1 Recognizing a command

- Page: `llmPrefix(text)` matches `/claude` or `/gpt` at the start (after optional whitespace), followed by whitespace or the end. The composer colors the command and, on Send, calls `llm_settings`. If no key is set for that provider, it asks for one (a popup that leads to Settings, LLM) instead of sending.
- Back end: `llm::command_in(text)` applies the same rule and also requires a non-empty question and a stored key (`read_key`). It is checked for `Text` bodies and for the note of `Files` bodies. A command anywhere but the start is not a command.
- A reply to an answer carries the conversation on. `llm::asked` first tries `command_in`. Failing that, a message that is not empty, does not start with `/`, and replies to an `llm` message is a question to the same provider, if this user has a key for it. Without a key it is an ordinary message.

### 18.2 The flow

1. The message is posted as usual. Everyone sees the question.
2. `llm::answer` starts a thread and emits `llm { room, message, thinking: <provider label> }`. The page shows "Asking Claude…" or "Asking GPT…" under the message.
3. Only the question is sent, and nothing else of the chat. For a reply, the thread goes with it (`thread`): the chain of replies above the message, followed through `reply_to` back to the first question, at most `THREAD` (40) messages, the nearest ones. An `llm` message is an answer turn. A `text` or `files` message is a member's turn, written `Name: text` with a leading `/claude` or `/gpt` cut off (`said`). Any other kind of message, or one that is not in the local store, ends the chain.
4. `conversation` adds the question as the last turn (with the asker's name in front when there is a thread), drops answers at the very start, and joins neighboring turns of one kind, so the turns alternate between user and assistant. The system text (`instructions`) says who asked, that only this message and its thread were sent, and asks for a brief answer in plain text.
5. The provider is called through `aw_transport::web::Web` with `TIMEOUT` (180 seconds):
   - **Claude**: `POST https://api.anthropic.com/v1/messages` with headers `x-api-key`, `anthropic-version: 2026-10-21` and `anthropic-beta: server-side-fallback-2026-07-01`. The body has `model`, `max_tokens: 16000`, `system`, `output_config: { effort: "low" }`, `fallbacks: "default"` and the turns as `messages`. A `stop_reason` of `refusal` becomes "Claude declined to answer that." The text blocks of the answer are joined with newlines.
   - **GPT**: `POST https://api.openai.com/v1/chat/completions` with `Authorization: Bearer <key>`. The body has `model` and a system message followed by the turns. The answer is `choices[0].message.content`.
   - An empty answer is an error ("Claude gave no answer.", "GPT gave no answer.").
   - A status other than 200 becomes "Claude said: <error message>" or "OpenAI said: <error message>".
6. The answer is cut to `MAX_TEXT * 4` (16000) characters and posted with `Social::post` as `Body::Llm { provider, text }` with `reply_to` set to the asking message. `provider` is the label `Claude` or `GPT`.
7. The page hears `llm { …, done: true }`, or `llm { …, error }` and shows the error as a note.

The request values above are what the code sends. Whether they match the providers' current APIs was not checked for this chapter.

The answer is signed by the asking user, like any message of theirs. The page shows it as a line from the app, headed "<provider> · for <asker's name>", with the LLM icon.

### 18.3 Keys and models

| What | Where |
|---|---|
| API keys | Windows Credential Manager, as generic credentials named `AnchorWatch/llm/claude` and `AnchorWatch/llm/gpt` (`Provider::target`, `secrets.rs`). Never in a file or the settings database. |
| Model names | settings `llm.claude_model` and `llm.gpt_model`. Defaults: `DEFAULT_CLAUDE_MODEL` = `claude-opus-5-5`, `DEFAULT_GPT_MODEL` = `gpt-5`. |

Commands: `llm_settings` (whether each key is set, and the model names), `set_llm_key(provider, key)` (an empty key deletes it), `set_llm_model(provider, model)`. `forget_keys` removes both keys on a reset.

## 19. Stickers

A sticker is a small picture kept on this PC. It has only a name.

### 19.1 Files

Stickers live in `<data folder>\stickers` (`%APPDATA%\Anchor Watch\stickers`, or under `AW_DATA_DIR`). Each is two WebP files:

- `<name>.webp`: at most 256 px on its longer side.
- `<name>.64.webp`: at most 64 px, used as a sound button's icon.

### 19.2 Adding one

`Stickers.add(file)` in `stickers.svelte.ts`:

1. Decodes the file with `createImageBitmap`.
2. Makes both sizes with `webp(picture, max)`: fitted inside `max` x `max` without changing its shape, never scaled up, scaled down by halves and then one smooth step, encoded as WebP at quality 0.9. Only pixels are kept from the original file.
3. Sends one raw body to `add_sticker`: the length of the full picture (4 bytes, little-endian), the full picture, the small one. The wanted name is in the `name` header, percent-encoded.

`add_sticker` checks that both parts start as WebP files do (`RIFF….WEBP`), that the full picture is at most `MAX_FILE_BYTES` (2 MB) and the body at most twice that. The name is cleaned by `clean_name`: letters, digits, `-` and `_` are kept, whitespace and `.` become one space, everything else is dropped, at most `MAX_NAME_BYTES` (28) bytes, and a Windows device name or an empty result becomes `sticker`. `free_name` adds ` 2`, ` 3` and so on if the name is taken. Every window hears the event `stickers`.

The 28 byte limit exists because a sticker used as a button icon is written `s:<name>` and an icon holds 32 bytes.

### 19.3 Other commands

- `stickers`: the names, newest first by file time.
- `sticker(name, small)`: one picture's bytes. The name must equal its own cleaned form and the file must exist, so the page can name nothing else on disk.
- `delete_sticker(name)`: removes both files.

The page keeps the user's order in `localStorage` under `aw.stickerOrder`. Stickers not arranged yet come first, newest first.

### 19.4 Sending one

Pressing a sticker in the composer sends `send_message(room, { type: 'sticker', name })` at once. The back end resolves the name to the full WebP, stages it like any dropped file and posts a `files` message with that one file. The receiver sees an ordinary picture. A sticker counts toward the picture rate limit.

## 20. The sound board

The sound board lets a user play short sounds ("bites") for every friend who is online. It does not use chat messages.

### 20.1 The bite format (`aw-sound`)

A bite is one Ogg Opus file (RFC 7845). Everything about it is in the file's tags, so there is no database.

| Constant | Value |
|---|---|
| `MAX_DURATION_MS` | 15,000 |
| `MAX_BYTES` | 512 KB |
| `MAX_GAIN` | 2.0 (200%) |
| `MAX_NAME_CHARS` | 40 |
| `MAX_ICON_BYTES` | 32 |
| `MAX_PICTURE_BYTES` | 48 KB |
| `RATE` | 48,000 Hz |
| `FRAME` | 960 samples (20 ms) |
| `BITRATE` | 96,000 bit/s |

Tags written by `opus_tags`:

| Tag | Content |
|---|---|
| `TITLE` | the name, trimmed |
| `ANCHOR_ID` | the ID, like `Chris_000` |
| `ANCHOR_AGE` | the age, two digits |
| `ANCHOR_ICON` | an emoji, a few letters, or `s:<sticker name>`; may be empty |
| `ANCHOR_GAIN` | the volume with two decimals, `0.00` to `2.00` |
| `ENCODER` | `Anchor Watch` |
| `METADATA_BLOCK_PICTURE` | optional: a FLAC picture block in base64 holding a WebP as the front cover (the sticker used as icon) |

The volume is applied at playback. It is not baked into the samples, so 200% does not clip the file.

`encode(pcm, meta)` takes interleaved stereo 48 kHz `f32` samples. It refuses empty input, an odd sample count, more than 15 seconds, and an output over 512 KB. Samples that are not finite become silence. The stream is OpusHead (version 1, stereo, no output gain, mapping family 0), OpusTags, then audio pages. The pre-skip comes from the encoder's lookahead, the input is padded with zeros, and the last granule position counts only the real samples, so the decoded length is exact.

`read(bytes)` is strict, because bites come from other people's PCs. It refuses, among other things: a file over 512 KB; anything that is not one Ogg stream with pages in order from first to last; an OpusHead that is not alone on its page, has an unknown version, more than two channels, a mapping family other than 0, or a non-zero output gain (players would apply that on their own, past the volume limit); tags that share a page with sound; header pages with a position; a missing, doubled or non-UTF-8 required tag; an age that is not two digits; a granule position that does not match the packets on its page; no sound; more than 15 seconds. A picture tag that is not a WebP of ours is ignored, not refused. The result is `SoundInfo { meta, duration_ms }`.

`retag(bytes, meta)` gives a bite new tags without encoding again. The sound pages are copied as they are and renumbered and checksummed.

`SoundMeta::check` holds the rules for the details: a valid ID, age 0 to 99, a name of 1 to 40 characters with no control characters, an icon of at most 32 bytes with no control characters, a gain from 0 to 2, and a picture that is a WebP of at most 48 KB. `is_text_control` counts control characters and the direction marks U+202A to U+202E and U+2066 to U+2069, so a name cannot be made to read backwards or run over neighboring text. Emoji joiners pass.

### 20.2 IDs and ages

- **ID**: `<prefix>_<three digits>`. `id_prefix` keeps the ASCII letters and digits of the user's display name, at most 20, or `User` if none are left. `next_id` gives the lowest free number from 000 to 999. IDs are compared without regard to case, because they are file names. A user has at most 1000 buttons.
- **Age**: a random number 00 to 99 drawn when the bite is made (`new_age`). It avoids every age that ID has had before, unless all 100 are used.

The age is what makes a new bite on an old ID a different button. Friends mute by node, ID and age, and cache by the same three. A bite made on a deleted button's ID gets another age, so friends who muted the old one hear the new one, and their cached copy of the old one is not used.

The ages each ID has had are kept in the setting `sound.ages` (`SOUND_AGES`). At start, the ages of the bites in the folder are merged in, so they count as used even if the settings were lost. Deleting a button does not free its age.

### 20.3 Folders (`sounds.rs`)

Under `<data folder>\sounds` (or `<AW_DATA_DIR>\sounds`):

| Path | Content |
|---|---|
| `<id>.opus` | this user's bites. The folder is the board. |
| `friends\<node>-<id>-<age>.opus` | cached copies of friends' bites |
| `sources\<id>-<age>.bin` | the sound a button was cut from, as the file was dropped |
| `sources\<id>-<age>.json` | the part kept: `{ "startMs", "endMs" }` |

`aw_sound::list(dir)` reads every `.opus` file that is a regular file of at most 512 KB, parses as a bite, and is named after the ID inside it. Everything else is skipped. Files are written to a `.part` name first and renamed (`write_file`), so a half-written bite is never listed or served.

Sources never leave this PC. At start, source files whose button no longer exists are deleted.

### 20.4 Publishing the board

`publish` reads this user's bites and gives the node each bite's `SoundCard` and bytes (`Node::set_sounds`). The cards are part of the node's status (`NodeStatus::sounds`), which is how friends see the board.

`SoundCard`: `id`, `age`, `name`, `icon`, `gain`, `durationMs`, `mark`. The `mark` is an FNV-1a hash of the file's bytes, never 0 (`mark_of`). It lets a friend tell a cached copy from the bite as it is now, because a bite cropped again keeps its ID and age.

`board_changed` publishes and emits `sounds-changed` to every window. It runs after every add, edit, copy and delete.

### 20.5 Making and editing a button

Page (`SoundEditor.svelte`, `sounds.ts`):

1. The source is a dropped or picked audio file, or an existing button. Dropped files are taken by extension (`AUDIO_EXTENSIONS`). The back end's `read_audio_file(path)` requires the path to have been dropped (`dropped::chosen`), at most `MAX_IMPORT_BYTES` (50 MB), and audio by its first bytes (`sniff_audio`: WAV, Ogg, FLAC, MP3, M4A, WebM, AAC).
2. The web view decodes it (`decodeAudioData`). A sound under 0.05 seconds is refused.
3. The user sets a name, an icon (an emoji from `allEmoji()` in `emoji.ts`, or a sticker), the part kept (at most `MAX_SECONDS`, 15) and a volume up to 200%.
4. `renderBite` renders the chosen part to 48 kHz stereo with an `OfflineAudioContext`.
5. `packUpload` builds one raw body: the header length (u32, little-endian), a JSON header padded with spaces to a 4 byte boundary, the samples as `f32`, then the source file when one is sent.

Back end:

- `add_sound` parses the body with `parse_upload`. It refuses a source over 50 MB or not audio, an odd number of samples, and more than `MAX_UPLOAD_SAMPLES` (15 seconds), before copying any samples. `save_upload` then, under the `changing` lock, picks the ID and age (a new button: `new_button`; with `replace`: the old button's ID and age), cleans the name and icon (`plain_text`), rounds the volume to two decimals (`tidy_gain`), embeds the sticker's 64 px picture if the icon is `s:<name>` (`icon_picture`), encodes, writes the file and records the age.
- **Sources kept.** If the upload has a crop and either sends a source or one is already kept, the source file and the crop are written to `sources`. A button that is its whole sound keeps none (`forget_source`). Opening such a button later shows the whole source with the kept part marked (`sound_source`, `OwnBite::source`).
- `edit_sound(id, name, icon, gain)` changes only the tags with `retag`. The page uses it when the kept part did not move.
- `delete_sound(id)` removes the bite and its source.

### 20.6 Playing

**Own bites.** `playOwn(bite)` in `sounds.ts`:

1. Refuses if `MAX_PLAYING` (4) bites already play in this window.
2. Tells friends at once with the command `play_sound(id, age, intro)`, but not more often than every `FRIEND_GAP_MS` (300 ms).
3. Loads and decodes the bite (`sound_bite`), and plays it at its volume through the board's volume.

`Node::play_sound` sends a `sound` request (`SoundPlay { code, from, token, id, age, intro }`) to every member who is online and has given this node its token, each on its own thread with a 3 second timeout. The receiving node accepts it only from a member with a valid token and emits `NodeEvent::Sound`, which `host.rs` forwards to the page as the event `node` with `{ type: 'sound', from, id, age, intro }`.

A bite is played for every friend online, whether they are in a call or not.

**Friends' bites.** `SoundDock.svelte` is always mounted in the main window. On a `sound` event, `hear(from, id, age)`:

1. Drops it if that button is muted, if the friend's last play was under 300 ms ago (`FriendGate`), or if 4 bites already play.
2. Finds the card on the friend's board. If it is not there (a new button), the boards are fetched again.
3. Loads the bite with `friend_bite`, plays it at `card.gain * friendLevel(from, id)` through the board's volume, and shows a toast for `TOAST_MS` (4 seconds) with a Mute action.

`friend_bite` (`friend_bytes`) returns the cached file if it is that ID and age, has the card's length, icon and mark. Otherwise it fetches the bite with `Node::fetch_bite(member, id, copy = false)` (a `bite` request, 5 second timeout, answered with the Ogg bytes), checks it with `check_bite` (it must parse as a bite and carry the asked ID and age), and caches it.

The dock also fetches friends' bites ahead (`prefetch`): one at a time, for friends online, skipping muted ones and ones that failed in the last `RETRY_MS` (30 seconds). It refreshes friends' boards on `sounds-changed`, on the node's `members` event and every 15 seconds. The player keeps at most `MAX_DECODED` (96) decoded bites.

**Volumes** on this PC, all in `localStorage`:

| Key | Meaning |
|---|---|
| `aw.soundBoardVolume` | the board's volume, 0 to 2, on top of each button's own, for own and friends' buttons heard in the call |
| `aw.friendSoundLevels` | a level per friend's button (`<node>/<id>`), 0 to 2 |
| `aw.soundOrder` | the order of this user's buttons |
| `aw.sounds.names` | whether the in-call board shows button names |
| `aw.soundIntro` | the ID of the intro button |

**Playing for a call.** A sound belongs to the voice channel it was played in:

- When this user leaves a voice channel, `player.stopAll()` stops everything (`app.svelte.ts`).
- The dock remembers which voice channel a friend was in when their button started here (`playedIn`). When that friend is no longer in it, their sounds are stopped (`player.stopAll(from)`).
- While a button plays, its icon stands in for its owner's profile picture in the voice channel's list (`sounding.svelte.ts`). A sticker icon's picture comes out of the bite file itself (`sound_bite_icon`, `friend_bite_icon`), so friends see it without having the sticker.

### 20.7 Mutes

A mute is `{ node, id, age }` in the setting `sound.mutes` (`SOUND_MUTES`). `set_sound_mute(member, id, age, muted)` replaces any mute of that node and ID. Another age is another button.

`friend_sounds` (which builds the friends' boards from their node status, keeping only cards that pass `valid_card`) also cleans up. For friends who are online right now, mutes and cached files of buttons they no longer offer are dropped (`prune_mutes`, `stale_friend_files`). A friend who is away is left alone.

### 20.8 Copying a friend's button

`copy_friend_sound(member, id, age)`:

1. `SoundState::copies.once(member)`: this PC does not ask a friend for a second copy within 10 seconds.
2. `Node::fetch_bite(member, id, copy = true)`. The friend's node applies the same rule (`copies.once`) and refuses with the standard wait text. If the friend could not be reached at all, the local wait is released.
3. The bytes are checked, given this user's next free ID and a new age, retagged and written. The name, icon, volume and embedded picture stay.

`sound_copy_waits(members)` tells the page how many seconds each friend's wait has left. `waitSeconds` on the page reads the number out of a refusal.

### 20.9 The intro

One button can be the intro (`soundIntro`, key `aw.soundIntro`). On joining a voice channel:

1. `joinVoice` sets presence with `intro: true` if an intro is chosen. The others see `Person.intro`.
2. `playIntro()` plays that button with `intro = true`. It goes out as any play does, flagged as an intro.

On the other side, see section 22.3.

## 21. Profile pictures (`lib/picture.ts`)

`picture.ts` is used for profile pictures, headers and group icons, not for chat pictures. `toWebp(file, kind)` scales a chosen picture down (never up) and encodes WebP at quality 0.9: `AVATAR` is a square cut from the middle, at most 256 px; `GROUP_ICON` a square of at most 64 px; `HEADER` the whole picture, at most 1028 px. These pictures are fetched with the same `blob` request as chat files, without a room.

## 22. The app's alert sounds (`lib/alerts.ts`)

### 22.1 The sounds

Five WAV files in `apps/desktop/public/sounds`:

| Alert | File | Played when (`App.svelte`, main window only) |
|---|---|---|
| `friend-alert` | `friend-alert.wav` | an incoming friend request appears that was not there at the last look |
| `mention` | `mention.wav` | a `chat` event carries a new `text` or `files` message from someone else that names this user (section 15) |
| `ringer` | `ringer.wav` | someone is calling (`app.calling` is not empty); looped |
| `voice-chat-join` | `voice-chat-join.wav` | someone joined the voice chat this user is in, and no intro stands in for it |
| `voice-chat-leave` | `voice-chat-leave.wav` | someone left the voice chat this user is in |

Rules:

- `alert(name)` does not start the same sound again within `AGAIN_MS` (1 second). A run of messages is one alert.
- `ring(on)` loops the ringer while someone calls and pauses it after `RING_MS` (30 seconds). The banner stays.
- Each sound is an `HTMLAudioElement`. It is sent to the speakers chosen for calls with `setSinkId` (`loadVoiceSettings().output`), once per device choice, and again after a `devicechange`. If that device is gone, Windows' default is used.
- If the web view does not allow sound yet (nothing was clicked since the window opened), the alert is skipped.

### 22.2 Volumes

`AlertVolumes` has `all`, `friend`, `mention`, `ringer` and `voice` (join and leave share one). Each is 0 to `ALERT_MAX` (1). A sound plays at `min(1, all * kind)`. 1 is the file as it is; the sliders only turn sounds down. The values are kept in `localStorage` under `aw-alert-volumes`. `setAlertVolume` applies to what is playing too. `tryAlert` plays a kind's sample when a slider in Settings, System, Audio is let go.

### 22.3 Intro or join sound

`joinedVoice(id, intro)` is called when someone appears in the voice chat this user is in:

- No intro announced, or this user switched that person's intro off (`introOff`, kept under `aw-intros-off`, toggled from the person's menu in `ChannelPanel`): the join sound plays at once.
- An intro announced: nothing plays yet. A timer of `INTRO_WAIT_MS` (3 seconds) is set. If the intro has not started by then, the join sound plays after all.
- If the intro was already heard within the last `INTRO_KEPT_MS` (4 seconds), the play arrived before the presence did, and nothing more is needed.

When the intro's `sound` event arrives, `SoundDock.hearIntro` calls `introHeard(id)` (which cancels the timer) and plays the bite. If it does not play (muted, too many sounds, or it could not be fetched), `introMissed(id, held)` plays the join sound if one was being held back.

## 23. Events and commands

Events the back end emits to the page:

| Event | Payload | Meaning |
|---|---|---|
| `chat` | `{ room, message, old }` | a message was added (own or received); `old` is true for one that came with history, and absent for this user's own |
| `chat-history` | `{ room }` | history from other members added messages; load the room again |
| `chat-waiting` | `{}` | what waits to be sent changed |
| `file-progress` | `{ hash, received, size }` | how far a fetch is; both 0 means it failed |
| `llm` | `{ room, message, thinking | done | error }` | the state of an LLM question; `thinking` is the provider's label |
| `stickers` | none | the stickers folder changed |
| `sounds-changed` | none | this user's board or mutes changed |
| `node` | `{ type: 'members' }` or `{ type: 'sound', from, id, age, intro }` | the node's members changed, or a friend played a bite |

Chat commands: `open_room`, `read_room`, `older_messages`, `send_message`, `waiting_messages`, `poll_tally`, `stage_chat_file`, `stage_chat_path`, `stage_clip`, `unstage_chat_file`, `fetch_file`, `file_bytes`, `save_file_as`, `clip_problem`, `clip_stream_open`, `clip_stream_seek`, `clip_stream_at`, `clip_stream_close`, `clip_thumbnail`, `set_saved`, `file_limit`, `set_file_limit`, `copy_picture`, `open_chat_link`, `llm_settings`, `set_llm_key`, `set_llm_model`.

Sticker commands: `stickers`, `sticker`, `add_sticker`, `delete_sticker`.

Sound board commands: `sound_board`, `sound_bite`, `sound_bite_icon`, `sound_source`, `friend_sounds`, `friend_bite`, `friend_bite_icon`, `read_audio_file`, `add_sound`, `edit_sound`, `delete_sound`, `play_sound`, `copy_friend_sound`, `sound_copy_waits`, `set_sound_mute`.

In a plain browser (`npm run dev`), `social.ts`, `sounds.ts` and `stickers.svelte.ts` answer with sample data instead of calling the back end.

## 24. Constants

Chat (`chat.rs` unless noted):

| Constant | Value | Meaning |
|---|---|---|
| `MAX_AHEAD_MS` | 10 minutes | how far ahead of this clock a message's time may be |
| `BLOCK_MESSAGES`, `BLOCK_BYTES` | 100, 64 KB | size of one block file |
| `FIRST_PAGE`, `PAGE` | 50, 50 | messages returned on opening a room; per page of older ones |
| (in `on_history`) | 100 | the most messages one history answer carries |
| `MAX_TEXT` | 4000 characters | a text message or a files note; an LLM answer may be four times that |
| `MAX_POLL_OPTIONS`, `MAX_POLL_TITLE`, `MAX_POLL_OPTION` | 10, 300, 100 | poll limits |
| `MAX_FILE_NAME`, `MAX_MIME`, `MAX_PROVIDER` | 255 characters, 128 bytes, 32 bytes | field limits |
| `DEFAULT_MAX_FILE`, `MIN_MAX_FILE`, `MAX_FILE_CLAIM` | 100 MB, 1 KB, 64 GB | the send limit's default and range; the largest file a message may claim and this PC takes in |
| `MAX_MEMO_MS`, `MAX_MEMO_BYTES` | 10 minutes, 32 MB | voice memo limits |
| `PIECE` | 256 KB | file piece size |
| `SHOWN_PICTURE_MAX` | 8 MB | pictures below this show by themselves |
| `MAX_FILES` | 10 | files per message |
| `PICTURE_BURST`, `PICTURE_BURST_MS` | 10, 30 s | the picture rate limit |
| `MAX_THUMB` | 512 KB | a video thumbnail |
| `PIECES_AT_ONCE` (`social.rs`) | 4 | pieces asked side by side in a download |
| `WATCH_ANSWER` (`social.rs`) | 4 pieces (1 MB) | the most one answer to the video player carries |
| `CALL_TIMEOUT` (`social.rs`) | 3 s | timeout of one peer request, a piece included |
| `MAX_QUEUED_PER_PEER`, `MAX_QUEUED`, `MAX_REFUSALS` (`social.rs`) | 200, 2000, 3 | outbox limits |
| `EVERY` (`limit.rs`) | 10 s | one download per person |
| `THREAD`, `TIMEOUT` (`llm.rs`) | 40 messages, 180 s | the most of a thread sent with a reply; request timeout |
| `DISK_MARGIN` (`social.rs`) | 2 GB | free disk space a streamed video must leave |
| `MENTION_FRESH_MS` (`App.svelte`) | 2 minutes | how old a message may be and still sound as a mention |
| `MAX_KEPT` (`dropped.rs`) | 128 | dropped paths remembered |
| `MOST_PIXELS` (`clipboard.rs`) | 8192 x 4608 | the largest picture copied |
| `THUMB_SIDE` (`clip_convert.rs`, `social.ts`) | 480 px | a thumbnail's longer side |
| `PIECE_MS`, `AHEAD_MS`, `FETCH_AHEAD`, `RING` (`clip_convert.rs`) | 1000 ms, 20 s, 4 MB, 8 | HEVC conversion |

The page repeats some of these in `social.ts` (`MAX_FILES`, `PICTURE_BURST`, `PICTURE_BURST_MS`, `SHOWN_PICTURE_MAX`) and in markup (`maxlength="4000"`, `300`, `100`). They must be changed together with the Rust ones.

## 25. Storage locations

| What | Where |
|---|---|
| Messages of rooms not saved | `<profile>\cache\chats\<room>\NNNNNN.lines` (sealed lines), deleted on close and at start |
| The chat key | `<profile>\chats.key` (DPAPI) |
| Files of messages (staged or fetched) | `<profile>\cache\blobs\<hash>`, deleted on close and at start |
| Saved rooms | `<profile>\chats\<room>\` with `saved.bin` (DPAPI), block files and `files\<hash>` |
| Messages waiting to be sent | `<profile>\outbox.bin` (DPAPI) |
| Read markers of saved rooms | `<profile>\reads.bin` (DPAPI) |
| Stickers | `<data folder>\stickers\<name>.webp` and `<name>.64.webp` |
| Own bites, friends' bites, sources | `<data folder>\sounds\`, `sounds\friends\`, `sounds\sources\` |
| Send limit, sound ages, sound mutes, LLM model names | settings: `net.file_limit`, `sound.ages`, `sound.mutes`, `llm.claude_model`, `llm.gpt_model` |
| LLM API keys | Windows Credential Manager: `AnchorWatch/llm/claude`, `AnchorWatch/llm/gpt` |
| Sticker order, sound order, intro, board volume, friend levels, name switch, alert volumes, intros switched off | the web view's `localStorage`: `aw.stickerOrder`, `aw.soundOrder`, `aw.soundIntro`, `aw.soundBoardVolume`, `aw.friendSoundLevels`, `aw.sounds.names`, `aw-alert-volumes`, `aw-intros-off` |
| Read markers of rooms not saved | memory only |

`<profile>` is the folder `profile_dir` returns. `<data folder>` is `folders::data()` or `AW_DATA_DIR`. They are the same folder except for a second copy in debug mode, whose profile is `profiles\<n>` while stickers and sounds stay in the shared data folder.

## 26. What the tests cover

All of these are unit tests in the named files. No test in the files read for this chapter runs two apps against each other.

`crates/aw-social/src/chat.rs`:

- `signatures_survive_json_and_stamps_are_whole`: signatures after a JSON round trip; fractional stamps refused.
- `messages_verify_only_unchanged_and_by_their_author`.
- `messages_keep_every_field_within_its_limit`: every body type against its limits, the header's IDs and time, and that an empty files note is not serialized.
- `pages_come_newest_last_and_go_back_in_order`: `latest`, `before`, duplicate adds, blocks of 100, `close` clearing the cache.
- `ten_pictures_in_quick_succession_then_a_wait`: `picture_wait` and `carries`.
- `saved_rooms_survive_a_restart_until_their_time_is_up`.
- `each_voters_latest_vote_counts_once`.
- `rooms_have_safe_folder_names`.

`crates/aw-social/src/fuzz_tests.rs`: `fuzz_chat_messages_never_verify_once_changed`.

`crates/aw-proto/src/limit.rs`: `one_download_every_ten_seconds_each`, `a_whole_download_does_not_repeat_within_the_wait`, `the_wait_is_said_in_whole_seconds`.

`crates/aw-sound/src/tests.rs` (34 tests): round trips of details and length, exact sample counts, tone level, pre-skip alignment, non-finite samples, emoji in names, RFC 7845 page layout, the Ogg CRC, `retag` keeping the sound byte for byte, long tags across pages, every refusal of `encode` and `read` (cut-short copies, every changed byte, garbled files with good checksums, oversized files, bad tags, own loudness, wrong lengths), ID prefixes, `next_id`, `is_valid_id`, `new_age`, `list`, camelCase serialization, and the embedded picture.

`apps/desktop/src-tauri/src/social.rs` (chat-related only): `waiting_messages_are_kept_between_runs_and_told_apart_by_room` (the outbox), `llm_commands_are_found_only_at_the_start`, `files_from_others_are_shown_with_clean_names_and_types` (`clean_mime`, `for_page`, and that the stored copy still verifies).

`apps/desktop/src-tauri/src/llm.rs`: `a_question_goes_alone_and_a_reply_takes_its_thread`.

`apps/desktop/src-tauri/src/stickers.rs`: name cleaning, `free_name`, path refusal, `percent_decode`.

`apps/desktop/src-tauri/src/sounds.rs`: the folder following the data folder, ages per ID, merged ages, safe friend file names, mutes by friend, ID and age, pruning, `check_bite` and `valid_card`, the folder as the board, `parse_upload`, `tidy_gain`, `sniff_audio` and `read_audio`.

`apps/desktop/src-tauri/src/clipboard.rs`: the bitmap layout. `apps/desktop/src-tauri/src/dropped.rs`: only dropped files may be opened.

`crates/aw-transport` has tests in `lib.rs` and `node.rs` that fetch a bite between two nodes in one process, check the one-copy-every-10-seconds refusal, and check that `sound` and `bite` are for members with a token only.

Not covered by any test found: `Social::post`, `on_message`, `take_message`, `on_history`, `on_blob`, `fetch_pieces`, `fetch_piece`, `watch_file`, `clip_response`, `restore_waiting`, all of `clip_convert.rs`, and all page-side code of this chapter (no test files exist for `lib/social.ts`, `lib/sounds.ts`, `lib/alerts.ts`, `lib/stickers.svelte.ts` or the chat components).

## 27. Things to know before changing this code

- A message's order is its author's clock. There is no logical clock or sequence number.
- Hiding a deleted message is done by each page. The back end keeps and serves the original.
- `take_message` is the one gate for every incoming message. The check that the author is a member of the room is in `on_message`, which history does not pass through; history relies on the signature and the author's keys being known.
- A fetch that fails starts again from the first byte. The 10 second rule allows taking the same download up again, but `fetch_pieces` always truncates the `.part` file.
- Every piece is one request with a 3 second timeout (`CALL_TIMEOUT`), and four are asked at once from the same member.
- The chat key is tied to this Windows account. Saved chats copied to another account or PC, or kept after `chats.key` is lost, cannot be read.
- History fetched from members goes through the same `chat` event as live messages, marked `old`. Anything that should react only to new messages must check that flag.
