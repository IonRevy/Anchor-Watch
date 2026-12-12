# Voice calls

This chapter describes how voice works in Anchor Watch: how the people in a voice channel or a two-person call are connected, what the microphone goes through before it is sent, what each incoming voice goes through before it is heard, and everything around a call (mute and deafen, shared app audio, ringing, join and leave sounds, the taskbar buttons, the settings).

It is written from the code. Where something could not be determined from the code, it says so.

## 1. Overview

- Voice runs in the page, on the web view's own WebRTC (`RTCPeerConnection`). The Rust back end carries no voice audio. It relays the signals that set connections up, holds presence (who is in which voice room, muted, deafened), hands out the list of ICE servers, captures an app's sound for "Share Audio", and puts the call buttons in the Windows taskbar.
- A call is a full mesh. Everyone in a voice room has one peer connection to every other person in it. There is no mixer and no server. The code sets no limit on how many people a room holds.
- A "room" is a string. A group's voice channel is `<group>/<channel>`. A two-person call uses the room of the chat between the two friends, `dm/<a>-<b>`.
- Being in a call is a presence field (`voice`), not a connection state. The page sets it through `set_presence`, the back end tells every online contact, and each page builds its mesh from who presence says is in the room.
- Of every two people, exactly one makes the connection between them: the one with the lower ID. The other asks for one when it needs one. Connections are numbered, so both sides always agree on which one is current.
- The microphone chain and the receive chain are Web Audio graphs in one `AudioContext` at 48 kHz.

### Files

| File | What it holds |
| --- | --- |
| `apps/desktop/src/lib/rtc.ts` | `Link` (one connection and its signals), `Voice` (the mesh, the microphone graph, the receive graph, volumes, ducking, shared audio, levels), `Tunnel`, `startRtc`. The exported instance is `voice`. |
| `apps/desktop/src/lib/microphone.ts` | `openMicrophone`: capture constraints and the noise suppressor node. Used by calls, the mic test and voice memos. |
| `apps/desktop/src/lib/devices.svelte.ts`, `components/DevicePrompt.svelte` | Microphones and speakers plugged in or removed while the app runs: switched to, or asked about. Also where `voice.onerror` is set. |
| `apps/desktop/public/denoise/worklet.js`, `denoise.wasm` | The built-in noise suppressor on the audio thread. |
| `crates/aw-denoise`, `crates/aw-denoise/wasm` | The suppressor itself (RNNoise through the `nnnoiseless` crate) and its WebAssembly wrapper. |
| `apps/desktop/public/plugins/suppressor.js` | The generic worklet that runs a plugin's suppressor in the built-in one's place. |
| `apps/desktop/public/leveler.js` | The voice leveler worklet (`aw-leveler`). |
| `apps/desktop/src/lib/app.svelte.ts` | `AppState`: `joinVoice`, `leaveVoice`, `toggleMute`, `toggleDeafen`, `syncMute`, `calling`, `settledCalls`, `inVoice`, `mayConnect`, `syncVoice`. |
| `apps/desktop/src/lib/alerts.ts` | The app's own sounds: ringer, join, leave, and the wait for an intro. |
| `apps/desktop/src/lib/thumbbar.ts`, `src-tauri/src/thumbbar.rs` | Leave, Mute and Deafen under the taskbar preview. |
| `apps/desktop/src-tauri/src/social.rs` | `rtc` (signal relay and its fallbacks), `rtc_room_allowed`, `Presence`, `set_presence`, `tell_presence`, `ice_servers`, `update_rooms`. |
| `apps/desktop/src-tauri/src/shareaudio.rs` | `share_audio_start`, `share_audio_stop`: one app's sound for the call. |
| `apps/desktop/src-tauri/src/pipeline/audio.rs` | `set_mic_muted`, `MIC_MUTED`, `STUDIO_MIC_MUTED`: the mute as the stream pipeline sees it. |
| `apps/desktop/src/components/CallWidget.svelte` | The call panel at the bottom left. |
| `apps/desktop/src/components/ChannelPanel.svelte` | The people in a voice room (`voicers` snippet), their volume sliders and right-click menu. |
| `apps/desktop/src/components/MusicWave.svelte` | The row for someone's shared app audio: waveform, volume, mute. |
| `apps/desktop/src/components/settings/VoicePage.svelte`, `AudioPage.svelte` | Settings for voice and for the alert sounds. |
| `apps/desktop/src/App.svelte` | Wires it together: `startRtc`, the ringer, join and leave sounds, the "is calling you" banner, the taskbar buttons. |

### What is in these files but belongs to other chapters

- `rtc.ts` also holds the tunnel (`Tunnel`, `FramesIn`, `FramesOut`) and four more data channels on every voice link: plugin packets (`PLUGIN_CHANNEL` 7), game share state (`GAME_CHANNEL` 8), game share input (`INPUT_CHANNEL` 9, unordered, no retransmits) and plugins' games (`APPS_CHANNEL` 10, with the `APPS_ROOM`, `APPS_LOW`, `APPS_MOST` back pressure). They use the same `Link` and the same signaling described here. Their content is described in the tunnel, game share and plugin chapters.
- `apps/desktop/src/lib/audio.ts` (`StreamAudio`) plays the Opus tracks of a watched stream through WebCodecs. It is not part of a call's voice path. See the video chapter.
- `apps/desktop/src/lib/streamVolumes.ts` keeps one volume per streamer for watched streams (`aw.streamVolumes`). `components/VolumeSlider.svelte` is the upright slider of the popped-out stream player (`screens/Pop.svelte`). Both belong to the video chapter.
- `apps/desktop/src-tauri/src/tracks.rs` describes the audio tracks of a screen share. Its only link to voice is the mute (section 11).
- `apps/desktop/src-tauri/src/awake.rs` (`keep_display_awake`) keeps the display on while a stream player fills the screen. It is driven by players (`lib/awake.ts`), not by being in a call.
- `components/voice/VoiceStage.svelte` is the middle panel of a voice channel. It shows streams and a "Join voice" button for someone who is not in the room. Who is in the room is listed in `ChannelPanel.svelte`. The stage's only voice-specific part is that a streamer's name lights up while `app.speaking` contains them.

## 2. Rooms, presence and who is in a call

### Presence fields

`Presence` in `social.rs` carries, among others:

| Field | Meaning |
| --- | --- |
| `voice: Option<String>` | The room one is in, or none. |
| `muted: bool` | The microphone is muted. |
| `deafened: bool` | Nothing is heard (and the microphone is muted too). |
| `live: bool` | Sharing a screen or camera in the room. |
| `intro: bool` | An intro sound is chosen, so people in the room wait for it and hold the join sound back. |

The page changes these with the `set_presence` command (`PresenceChange`; `voice` is a double option, so `null` leaves the room). `Social::set_presence` compares before and after, and on a change calls `share_presence`, which calls `tell_presence`: every contact who is online and has not yet acknowledged the current presence is sent `{ "t": "presence", "presence": ... }`. It is repeated on every housekeeping tick (`TICK_EVERY`, 3 s) until they answer. Presence is a state that is told until taken, not a one-time message.

The back end also derives rooms from presence in `update_rooms`: a person counts as in a room only if they are a live member of that group, or the friend of that `dm/` room. That result goes to the node (`set_rooms`) and gates who may watch shares. It is not used by the voice mesh itself.

### Who the page counts as in a room

`AppState.inVoice(room)` returns the people whose presence says `voice === room` and who are either not offline, or, in our own call, still connected (`voice.linked(id)`, connection state `connected`). The second clause exists because "online" is probed over the internet and can miss answers on a busy line. Someone we still hear has not left.

`AppState.syncVoice()` passes that list to `voice.reconcile(ids)` whenever the social snapshot is refreshed (on every `social` event, on a `node` event, every 5 s from a timer in `App.svelte`, and after each change the page makes itself) and whenever a link comes or goes (`voice.onlinks` calls `app.linksChanged()`).

### Who may connect

Two checks, one on each side of the page boundary:

1. Back end, incoming: the handler for `"rtc"` messages in `social.rs` reads `data.room` and calls `rtc_room_allowed(groups, me, peer, room)`. A group room is allowed only from someone who is a member of that group with us. A `dm/<a>-<b>` room is allowed only from the other of the two, and the room name must be the canonical one (`chat::dm_room`). A `tunnel:<id>` room is allowed from anyone who shares a group with us. Anything else is refused with `RefusalReason::BadRequest`, "You are not in that room."
2. Page: `Voice.take` drops a signal whose `room` is not the room we are in. A goodbye is taken next. Anything else needs two things: `voice.allow(from, room)`, which is `AppState.mayConnect` (a member of the room's group, or the friend whose `room` is this `dm/` room), and the sender being in `wanted`, the list `reconcile` last set from presence.

So the back end checks membership only, and the page also requires that the sender's own presence says they are in the room. A signal that comes before their presence does is dropped; they go on asking, or we go on offering, so the connection comes about once presence shows them.

## 3. The mesh

### Who makes the connection

`Voice.makes(peer)` is `this.me < peer`: of a pair, the one with the lower ID makes every connection between them. The other side never creates a connection on its own. It creates one only when signals for a new connection arrive, and it asks for one with a `want` signal when it has none that works.

The same comparison gives the roles for WebRTC "perfect negotiation": the `Link` is constructed with `polite = this.me > peer`, so the higher ID (the one who does not make connections) is the polite side and yields when two offers collide.

### Numbering (epochs)

Each connection of a pair has a number, the epoch. The maker chooses it in `Voice.make`:

```
epoch = max(Date.now(), (epochs.get(peer) ?? 0) + 1)
```

`epochs` is kept in memory per peer, so numbers rise within one run of the page, and across restarts as long as the clock moves forward. The epoch, as a decimal string, is the link's `id`, and both sides give their `Link` the same id. Every signal carries it in `link`.

Rules on receipt (`Voice.take`, for signals with `items`):

- `Number(link)` must be finite, otherwise the signal is ignored.
- If we are the maker: only signals whose `link` equals our current link's id are taken. Anything else is from a connection we already replaced.
- If they are the maker:
  - `epoch === r.epoch`: taken by the link we have.
  - `epoch < r.epoch`: ignored if our link is `connected`, or was made less than `STAND_MS[0]` (20 s) ago. Otherwise it is accepted as the new one. This covers a maker whose clock was set back.
  - No link, a higher epoch, or the case above: the old link is dropped (`replace`), `connect(from, epoch)` creates a new one, and the signal is taken by it.

### What a `Link` is

`Link` wraps one `RTCPeerConnection`, created with the ICE servers in hand. Its constructor:

- adds itself to the module-level `links` set (so new ICE server lists reach it),
- creates the signal channel: `createDataChannel('signal', { negotiated: true, id: SIGNAL_CHANNEL })` with `SIGNAL_CHANNEL = 100`,
- sends each local ICE candidate as a `{ candidate }` item,
- on `negotiationneeded`, calls `setLocalDescription()` and sends the result as a `{ description }` item,
- starts the beat timer (below).

`Voice.connect(peer, epoch)` then adds the four other negotiated channels (ids 7 to 10), sets `ontrack` and `onconnectionstatechange`, stores the `Remote`, and attaches the microphone track with `attach`. Because both sides create the same negotiated channels and both add their microphone track, both sides produce an offer. The collision is resolved by the polite side. Neither waits for the other.

### Keeping the mesh whole: `reconcile` and `tend`

`Voice.reconcile(participants)` sets `wanted` (everyone in the room except us), drops the `Remote` of anyone no longer wanted, clears their entries in `failures`, `asked` and `gone`, and calls `tend`.

`Voice.tend()` runs once a second while in a call (`setInterval(..., 1000)` started in `join`) and on every `reconcile`. For each wanted person:

1. If their link is `connected`: `stoodAt` is set, `downAt` cleared, and after 10 s of standing the failure count for them is forgotten.
2. Otherwise, if it had stood before, `downAt` is set to now (once).
3. The link is "late" when it went down more than `BACK_MS` ago, or, if it never stood, when it was made more than `STAND_MS[min(failures, 3)]` ago.
4. If we are the maker: with no link, make one, unless they said goodbye less than `GONE_MS` ago. With a late link, count a failure and make a new one.
5. If we are not the maker: with no link or a late one, send a `want` signal, at most once every `WANT_MS`. It carries `seen` (our link's id, or null) and `redo: true` if the link is late.

On the maker, a `want` is handled in `Voice.take`:

- No link to them: make one at once (this bypasses the `GONE_MS` wait).
- A link made less than `SETTLE_MS` ago: nothing. It is still on its way to them.
- Otherwise, if `seen` is not our current link id, or `redo` is set: make a new one.

`make` always drops the old link first (`replace`, with the `swapping` flag set so the callbacks fired by the drop do not re-enter `tend`).

### Failure handling on one link

`pc.onconnectionstatechange` in `Voice.connect`:

- `connected`: our shared app audio, if any, is attached now (section 9).
- `disconnected`: left alone. The browser recovers or fails by itself.
- `failed`: `link.retry()`. The first time, it fetches the ICE servers again (`refreshIce`), applies them with `setConfiguration` and calls `restartIce()`. The new offer goes out through `negotiationneeded`. A second failure does nothing here. `tend` then finds the link late and the pair's connection is made again under a new number.

### Leaving and goodbyes

`Link.close(sayBye)` closes the peer connection and, with `sayBye`, sends `{ kind, room, link, bye: true }` as a sealed message. A goodbye always travels as a sealed message, never on the connection's own channel.

`Voice.take` on a `bye`: if it names our current link (or names none), the time is noted in `gone` and the `Remote` is dropped. A goodbye from an older connection is ignored. The maker then waits `GONE_MS` before making a new connection unasked, because presence may still show the person in the room for a moment.

`Voice.drop` closes the link, removes the `Remote`, forgets the leveler's reported gain, fires `ongone`, `onappgone` and `onlinks`, and disconnects every Web Audio node and audio element of that person so they do not stay for the life of the page.

### Mesh constants

| Constant | Value | Meaning |
| --- | --- | --- |
| `STAND_MS` | 20 s, 25 s, 40 s, 60 s | How long a new connection has to stand before it is made again; the index is the number of failures in a row, capped at the last. |
| `BACK_MS` | 12 s | How long a connection that stood and went has to come back (browser recovery, then one ICE restart). |
| `SETTLE_MS` | 5 s | The maker ignores `want` for this long after making a connection. |
| `WANT_MS` | 3 s | The non-maker repeats `want` this often while it has no working connection. |
| `GONE_MS` | 10 s | After a goodbye the maker waits this long before making a connection unasked. |
| (literal) | 10 s | A connection that stood this long clears the failure count. |
| (literal) | 1 s | `tend` interval. |

## 4. Signals

### Format

A signal is a JSON object. `isSignal` in `rtc.ts` validates the shape and anything else is dropped. There are three forms:

| Form | Fields | Used for |
| --- | --- | --- |
| Items | `kind`, `room`, `link`, `from`, `ack`, `items[]` | Everything a connection says: descriptions, candidates, and for voice the `music` item. |
| Bye | `kind`, `room`, `link?`, `bye: true` | The connection (or, with no `link`, any connection) is over. |
| Want | `kind: 'voice'`, `room`, `want: true`, `seen`, `redo?` | The non-maker asks the maker for a connection. |

`kind` is `'voice'` or `'tunnel'`. `link` is at most 40 characters. `items` holds at most `MOST_ITEMS` (48) entries. `from` and `ack` are non-negative integers.

An item (`Item`, checked by `isItem`) is one of:

| Item | Content |
| --- | --- |
| `{ description }` | An `RTCSessionDescriptionInit` of type `offer`, `answer`, `pranswer` or `rollback`. |
| `{ candidate }` | An `RTCIceCandidateInit`. |
| `{ music, plugin? }` | Voice only: the ID of the sender's stream that carries shared app audio, or `null` when there is none any more; `plugin` names the share part that goes with it. |

### Numbering, acknowledgement and resend

Each `Link` numbers what it says:

- `out` is the list of items the other side has not acknowledged; `base` is the number of the first of them.
- `taken` is how many of the other side's items this side has handled.
- A signal carries `from = base`, `ack = taken` and up to 48 items from the front of `out`. Every signal repeats everything not yet acknowledged.

`Link.take(signal)`:

1. Records the other side's link name (`theirs`).
2. Acknowledgement: `have = ack - base`. If `0 < have <= out.length`, that many items are removed from `out`, `base` moves up, the resend counter and timer are cleared, and anything that did not fit goes out now.
3. Items are handled strictly one after another through a promise chain (`taking`). Item number `n = from + i` is skipped if `n < taken` (seen before), stops the loop if `n > taken` (a gap; a later signal brings it), and is otherwise handled and counted.
4. If anything new was handled, a bare signal is pumped to acknowledge it.

`Link.handle`:

- Description: an offer that collides (`makingOffer` or signaling state not `stable`) is ignored by the impolite side. Otherwise `setRemoteDescription`, then candidates that arrived early are added, then for an offer `setLocalDescription()` and the answer is sent.
- Candidate: if there is no remote description yet, it waits in `early` (at most 64). Otherwise `addIceCandidate`. An error is logged unless it belongs to an ignored offer.
- Anything else goes to `onextra` (voice: the `music` item).

`Link.pump(bare)` sends. If the signal channel (`wire`) is open, the signal goes on it as a JSON string. Otherwise it goes through `rtcSend(peer, signal)` (the `rtc_send` command), one at a time (`sending`). After a send with items outstanding, a resend is scheduled:

| Constant | Value | Meaning |
| --- | --- | --- |
| `RESEND_MS` | 700, 1200, 2000, 3000 ms | Wait before the next resend; the last value repeats. |
| `RESEND_MOST` | 12 | After this many resends with no acknowledgement, nothing more is sent until there is something new to say. A new item or an acknowledgement resets the count. |
| `BEAT_MS` | 3000 ms | While the connection is not `connected`, each side sends a bare signal this often (if nothing is in flight and no resend is scheduled). |
| `BEAT_FOR_MS` | 45 000 ms | The beat runs only this long after the link was made, last connected, or restarted ICE. |
| `MOST_ITEMS` | 48 | Items per signal. |
| `SIGNAL_CHANNEL` | 100 | The negotiated data channel id for signals once a connection stands. |

The beat matters for one fallback path: a side that cannot reach the other can only receive the other's signals in the reply to its own (below), so it has to keep sending something.

The signal channel only accepts the items form. `want` and `bye` always go as sealed messages.

### How a sealed signal travels (`Social::rtc`)

`rtc_send` calls `Social::rtc(to, data)`. The payload is `{ "t": "rtc", "data": <signal> }`, sealed for the recipient like any peer message. The paths, in order:

1. If the last signal to this person went through a go-between (`rtc_via`), that one is tried first (`rtc_through`, with `RTC_VIA_TIMEOUT` = 4 s).
2. Straight to them (`self.request`). On success `rtc_via` is cleared.
3. Every other go-between at once, on scoped threads. A go-between is a contact we reach directly, who is online, and who also knows the recipient (`go_betweens`, at most three, sorted by ID). The first that succeeds is remembered in `rtc_via`.
4. No way at all: the signal waits in `rtc_waiting` (`rtc_wait`). Per recipient at most `RTC_WAITING_MOST` (8) signals are kept, each for at most `RTC_WAITS` (15 s), and only the newest per connection (same `kind`, `room`, `link` and `want`), since each repeats what the ones before it said.

`rtc` returns `Ok` in all four cases. The page does not learn which path was used, or that the signal only waits. It relies on acknowledgement and resend.

The waiting signals are delivered on the way back: when the other person's `"rtc"` message arrives here, the reply is `{ "rtc": [ ...what waited for them... ] }` (`rtc_waiting_for`). On their side, `rtc_handed_back` reads that list from the reply (at most 8), checks each against `rtc_room_allowed`, and emits each to the page as an ordinary `rtc` event. This is how a pair where only one side can reach the other still completes its offer and answer.

On receipt, the back end emits the Tauri event `rtc` with `{ from, data }`. `onRtc` in `lib/social.ts` listens, and `startRtc` routes by `kind` to `voice.take` or `tunnel.take`.

Because signals are sealed peer messages, only contacts can send them, and the DTLS fingerprints in the descriptions come from who they say they come from.

## 5. ICE servers and relays

The page keeps one list, `ice` in `rtc.ts`:

- It starts as one entry with two public STUN servers: `stun:stun.cloudflare.com:3478` and `stun:stun.l.google.com:19302`.
- When the page loads under Tauri, `refreshIce()` asks the back end (`ice_servers` command, wrapped by `iceServers()` in `lib/backend.ts`) and `applyIce()` gives the result to every open link with `pc.setConfiguration`.
- The back end emits `ice-servers` whenever its list changes. The page replaces `ice`, bumps `iceGeneration` (so a fetch that was in flight does not overwrite the newer list) and applies it to every open link.
- A failed link fetches the list again before its one ICE restart (`Link.retry`).

`Social::ice_servers()` builds the list: one entry with the STUN servers from `aw_transport::nat::stun::DEFAULT_SERVERS` (the same two hosts), then one TURN entry per usable friend relay:

```
{ "urls": ["turn:<server>?transport=udp"], "username": ..., "credential": ... }
```

A relay is usable (`usable_relays`) when its credentials were received less than `RELAY_CREDS_FRESH` (115 minutes) ago, the username has not expired (`aw_turn::unexpired`), and the friend is online. Credentials are asked for again after `RELAY_CREDS_RENEW` (90 minutes), at most every `RELAY_CREDS_ASK_EVERY` (5 minutes). `pick_relay` emits `ice-servers` when the resulting list differs from the last one sent (`ice_sent`).

So a call between two people who cannot reach each other directly goes through a friend's relay if a friend has switched "Help friends connect" on. The relay itself (`aw-turn`), how credentials are offered, and the rest of connectivity are described in the networking chapter. Voice has no relay of its own: without a direct path and without a friend's relay, the peer connection does not come up, and `tend` keeps retrying at the `STAND_MS` intervals for as long as both are in the room.

The STUN host names appear in two places: `STUN_SERVERS` in `lib/backend.ts` (the initial list in `rtc.ts` and the browser preview fallback) and `DEFAULT_SERVERS` in `aw-transport`.

## 6. The microphone chain

Everything runs in the `AudioContext` that `Voice.context()` creates on first use, with `sampleRate: MIC_RATE` (48 000), the only rate the suppressor works at. The same context plays the incoming voices.

Node by node, as built by `openMicrophone` (`microphone.ts`) and `Voice.startMic` (`rtc.ts`):

```
getUserMedia stream
  -> MediaStreamAudioSourceNode
  -> [noise suppressor worklet -> GainNode (pass-through), if on]
  -> GainNode (inputGain, 0 to 2)
       -> MediaStreamAudioDestinationNode  -> the track that is sent
       -> AnalyserNode (fftSize 512)       -> own speaking light
```

### Capture

`navigator.mediaDevices.getUserMedia` with:

| Constraint | Value |
| --- | --- |
| `deviceId` | `{ exact: <settings.input> }`, or unset for the Windows default |
| `echoCancellation` | the setting (`echoCancellation`, default on) |
| `noiseSuppression` | always `false`: the web view's suppressor is never used |
| `autoGainControl` | always `true` |

If the chosen device cannot be opened, `startMic` tries again with the Windows default. If that fails too, see "No microphone" in section 12.

### Echo cancellation

Echo cancellation is the web view's own WebRTC audio processing, switched by the capture constraint. It hears what the app plays. The app has no echo canceller of its own. Automatic gain control on the capture side is also the web view's and is always on.

### Noise suppression, built in

With `noiseSuppression` on and no plugin chosen, `rnnoise(ctx)` in `microphone.ts`:

1. Refuses a context that is not at 48 kHz.
2. Fetches `/denoise/denoise.wasm` and compiles it once for the page (`compiled`). A failed fetch is retried on the next open.
3. Adds the worklet module `/denoise/worklet.js` once per context.
4. Creates an `AudioWorkletNode` named `aw-denoise`: one input, one output, one channel, `channelCountMode: 'explicit'`, with the compiled module in `processorOptions`.
5. Waits 300 ms for a `processorerror`; none means it started.

The processor (`Denoise` in `worklet.js`) instantiates the module on the audio thread, calls `aw_denoise_new(128)` and keeps a `Float32Array` view on the buffer `aw_denoise_buffer` returns. Each `process` call copies the 128-sample block in, calls `aw_denoise_process(denoiser, samples)` and copies the block out. It refreshes the view if the module's memory grew. Any message on its port marks it closed; the next `process` frees the denoiser (`aw_denoise_free`) and returns `false`, which ends the processor.

The WebAssembly module is `crates/aw-denoise/wasm` (crate `aw-denoise-wasm`), a thin C-ABI wrapper around `aw_denoise::Stream::rnnoise()`. It is its own Cargo workspace, built for `wasm32-unknown-unknown` by `npm run denoise` (`apps/desktop/scripts/denoise.mjs`), which copies the result to `public/denoise/denoise.wasm`. The built file is kept in the repository.

`crates/aw-denoise`:

- `RATE` = 48 000, `FRAME` = 480 samples (10 ms).
- `Suppressor` is a trait: one frame, in place. `Rnnoise` is the built-in one. It scales samples by 32 768 (RNNoise expects the 16-bit range), replaces non-finite samples with 0, and returns silence for the very first frame (its output fades in and is not usable).
- `Stream` adapts any packet size. Whole frames pass straight through. Any other size (the page's 128-sample blocks) is gathered into frames, and from then on the sound comes out one frame late (`delay()` returns `FRAME`).

Total added delay on the call's microphone: 20 ms (10 ms gathering, 10 ms inside RNNoise, which works on two frames at a time).

### Noise suppression, from a plugin

A plugin part with the role `voice.noise-suppressor` can take the built-in suppressor's place. `suppressorChoice(settings)` resolves the setting `suppressor` (`<plugin>/<part>`) against `plugins.forRole('voice.noise-suppressor')`. If the plugin is off or gone it returns null, which means the built-in.

`pluginSuppressor(choice)` gets the module bytes from the back end (`plugin_module` command), compiles once per part and plugin fingerprint, loads `/plugins/suppressor.js`, creates an `aw-plugin-suppressor` node with the module, the part's values in order and its name, and waits up to 5 s for `{ ready }` on the node's port. If the plugin's suppressor cannot start, `openMicrophone` falls back to the built-in one and sets `problem` to a sentence saying so. `retuneSuppressor(part, values)` posts `{ set: values }` to every running instance, so sliders in Settings act at once without reopening the microphone. The module's required exports are described in `Plugins/PLUGIN-FORMAT.md`.

### A suppressor or microphone that stops

With a suppressor running, `openMicrophone` puts a pass-through `GainNode` after it and hands that on as `mic.out`. If the suppressor stops after it started (`onstop`: a processor error, or a plugin's `{ failed }` message), the source is connected straight to that node, so the voice goes on without noise suppression, and `mic.onproblem` is called with a sentence saying so. `mic.onproblem` is also called when the capture track ends by itself (unplugged, or taken away by Windows). `Voice.startMic` passes both, and `mic.problem`, to `voice.onerror`, which `lib/devices.svelte.ts` shows as a toast.

### Gain, analyser and the sent track

`startMic` connects `mic.out` to a `GainNode` whose gain is `settings.inputGain` (0 to 2, default 1), and that to a `MediaStreamAudioDestinationNode`. The destination's stream (`sent`) holds the track that goes to every peer. An `AnalyserNode` (`fftSize` 512) hangs off the gain node for the own speaking light.

`attach(link, old)` gives a link the track: it finds the link's audio sender that is not the shared-audio sender and calls `replaceTrack`, or calls `addTrack` if there is none. When the microphone is reopened (device or suppressor changed), every link gets the new track through `replaceTrack`, with no renegotiation.

The code does not alter the SDP. Codec, bitrate and packet settings of the voice track are the web view's defaults.

### Mute at the track

`applyMute` sets `track.enabled = !muted && !deafened` on the sent track. A disabled track sends silence; the connection and the graph stay up. The analyser sits before the mute, so `levels()` checks the flags before it counts us as speaking.

## 7. The receive chain

`pc.ontrack` in `Voice.connect` builds one `Input` per incoming stream (keyed by stream ID, so a person's voice and their shared app audio are separate inputs):

```
remote MediaStream
  -> HTMLAudioElement (muted, autoplay): only keeps the stream flowing
  -> MediaStreamAudioSourceNode
       -> AnalyserNode (fftSize 512)            -> speaking detection, waveform
       -> [aw-leveler worklet]                  (voices only act; see below)
       -> GainNode (the listener's volume)
       -> DynamicsCompressorNode (the limiter)
       -> AudioContext.destination
```

- The audio element is muted on purpose. Sound is played through Web Audio so that volumes above 100% are possible.
- The limiter: `threshold` -2 dB, `knee` 0, `ratio` 20, `attack` 0.002 s, `release` 0.08 s. It keeps a voice turned up several times over from clipping.
- The leveler node is inserted between the source and the gain once its module has loaded (`Voice.level`). Until then the stream plays without it.
- The output device is set on the context: `applyOutput` calls `ctx.setSinkId(settings.output ?? '')`, when the context is created and when the setting changes. An error is swallowed, so a device that is gone leaves the output where it was.

### Volume per person

`applyVolume(id, glide)` computes the gain for each of a person's inputs:

```
v = 0                         if deafened, or (shared audio and musicMuted[id])
    volumes[id] ?? 1          for a voice
    musicVolumes[id] ?? 1     for shared audio
v *= manual[id] ?? 1          (voices only)
v *= 1 - duckAmount           (shared audio only, while ducked)
```

It sets `gain.value` at once, or eases with `setTargetAtTime(v, now, glide)` when a time constant is given (ducking). It also tells the input's leveler whether it is on: `settings.leveling && not shared audio && no manual level`.

`voice.setVolume(id, v)` stores `settings.volumes[id]` and applies it. The slider under each person in `ChannelPanel.svelte` is a `Level` component with its default range of 0 to 200%. "Mute for me" in the right-click menu sets the volume to 0 and "Unmute for me" sets it back to 1. A person at volume 0 is drawn with the "silenced" outline instead of the speaking one (`Avatar.svelte`).

## 8. The voice leveler

`public/leveler.js` registers the processor `aw-leveler`. It runs on the listener's PC, one instance per incoming stream, and applies an automatic gain between 5% and 500% that brings the person's speech to one loudness and then holds. It sees only the stream as it arrives, so the listener's own volume for that person never changes what it settles on. It was written for this app and uses no outside code.

### Measuring

Every 10 ms of sound is one frame (`frame = round(sampleRate / 100)`, 480 samples). Channels are averaged to mono for measuring. A frame's loudness is its mean square in dB (`toDb(power) = 10 log10(power + 1e-12)`).

### Constants

| Constant | Value | Meaning |
| --- | --- | --- |
| `TARGET_DB` | -23 | The loudness speech is brought to. |
| `MOST_DB` | 20 log10(5), about +13.98 dB | Highest gain (500%). |
| `LEAST_DB` | 20 log10(0.05), about -26.02 dB | Lowest gain (5%). |
| `NOISE_OUT_DB` | -50 | The gain is never so high that the noise floor comes out above this. |
| `SPEECH_ABOVE_FLOOR_DB` | 12 | A frame is sound when this far above the noise floor. |
| `FAINT_DB` | -50 | And louder than this. |
| `FLOOR_RISE_DB` | 0.02 per frame | The floor creeps up 2 dB per second. |
| `SPEECH_FRAMES_FIRST` | 12 | The gain moves only after 120 ms of unbroken speech. |
| `HEARD_FIRST_S` | 0.4 | And only once 0.4 s of speech has been heard in all. |
| `MEMORY_S` | 3 | Memory of the speech loudness average. |
| `STEP_DB` | 0.06 per frame | Normal speed: 6 dB per second of speech. |
| `FAR_DB` | 6 | More than this far off counts as far. |
| `FAR_STEP_DB` | 0.2 per frame | Speed while far: 20 dB per second. |
| `START_DB` | 1.5 | The gain starts moving when this far from where it should be. |
| `STOP_DB` | 0.25 | And stops when within this. |
| `STEADY_FRAMES` | 100 | The window for the hum test: the last 100 sound frames (1 s). |
| `STEADY_FRAMES_FIRST` | 20 | Fewer than this many (0.2 s) is too little to tell, and is not taken for speech. |
| `STEADY_OLDEST` | 300 | No frame older than 3 s counts. |
| `STEADY_DB` | 6 | Sound that stays within 6 dB of itself is a hum. |
| `UNDER_VOICE_DB` | 18 | Sound this far under the known voice is not their speech. |
| `RELEARN_S` | 3 | Three seconds of such sound that is not a hum makes the leveler learn the person anew. |

### Per frame (`measured`)

1. Noise floor: the first frame sets it. A quieter frame lowers it at once (not below -90 dB). Otherwise it rises by `FLOOR_RISE_DB` (not above -30 dB).
2. Sound: the frame is sound if `level > floor + 12` and `level > -50`.
3. Sound is not yet speech. Two tests:
   - Far under the voice: if the speech loudness is known (`heard >= 0.4`) and the frame is more than 18 dB below it, it is not speech. If it is also not a hum, a counter (`under`) advances by 10 ms. At 3 s, `heard` and `power` are reset and the person is learned anew (they changed microphone, or a kept gain no longer fits).
   - Steady: `steady(level)` keeps the levels of recent sound frames with their frame numbers. If there are fewer than 20, or the spread between the quietest and loudest is under 6 dB, the sound is a hum and not speech.
4. `run` counts speech frames in a row. From the second frame of a run (the first is often a click or a breath), `heard` grows by 10 ms and the speech power average is updated: `power += share * (framePower - power)` with `share = max(1 - exp(-0.01 / 3), 0.01 / min(heard, 3))`. That is a plain mean over the first three seconds and an exponential one with a three second memory after.
5. Gain: only when `run >= 12` and `heard >= 0.4`:
   - `want = TARGET_DB - toDb(power)`
   - `want = min(want, max(0, NOISE_OUT_DB - floorDb))` (the noise cap only limits boosts)
   - clamp to `LEAST_DB` .. `MOST_DB`
   - `off = want - gainDb`. Moving starts when `|off| > 1.5` and stops when `|off| < 0.25`. While moving, the gain steps toward `want` by 0.06 dB, or 0.2 dB while `|off| > 6`.
   Silence, breaths and noise never move the gain.
6. Every 25 frames (four times a second) it posts `{ gain }` to the page. `gain` is linear.

### Applying

`process` multiplies each sample by a gain that ramps linearly across the block from the last applied value to the current one (`10^(gainDb/20)`, or 1 while switched off), so there are no steps to hear.

### Messages and persistence

- Construction: `processorOptions: { gain, on }`. A kept `gain` is taken up as if the speech that led to it had just been heard: `gainDb` is set (clamped), `heard = MEMORY_S`, `power = 10^((TARGET_DB - gainDb) / 10)`. The page always constructs with `on: false` and switches it on through `applyVolume`.
- `{ on: boolean }`: bypass (gain 1) or active. The leveler keeps listening while off, so it resumes from where the person now stands.
- `{ reset: true }`: forget everything learned.

Page side (`Voice.level`): the node's `gain` reports are stored in `leveled` (for display, `levelOf(peer)`), unless the input is the person's shared audio. The gain is saved to `settings.levels[peer]` (rounded to three decimals) when it has moved by more than about 1 dB from the kept value (`|log10(gain / kept)| > 0.05`) and nothing was saved in the last 5 s. That 5 s throttle (`levelsSaved`) is shared by all people in the call. The page does not use the `speaking` and `settled` fields of the report.

Switching "Auto adjust voice levels" off (`levelingChanged`) clears `settings.levels`, clears `leveled`, and posts `{ reset: true }` to every leveler.

### Manual level

The right-click menu's "Evened out at" row (`ChannelPanel.svelte`) shows the current automatic gain as a percentage and lets the listener set it by hand, 0 to 500% (`voice.setManual(id, v)`, stored in `settings.manual[id]`, clamped to 0..5). A manual level switches that person's leveler off and multiplies the volume instead. Setting it back to null hands the voice back to the leveler. The row is shown when leveling is on or a manual level exists.

Shared app audio is never leveled.

## 9. Shared app audio and ducking

### Capturing (back end)

`share_audio_start(exe, pid, out)` in `shareaudio.rs`:

1. Takes a process snapshot and finds the app: the given `pid` if it still runs that exe, otherwise any running copy (`processes::find_app`). It then takes the app's sound root (`processes::sound_root`), because an app that plays through a web view of its own would be silent in its own process tree. If the app is not running the command fails with "<name> is not running."
2. Chooses the source: `Source::Pipe` if a plugin registered an audio pipe for this exe (`plugins::audio_pipe`), otherwise `Source::IncludeTree(pid)` (process loopback of that process tree).
3. Stops any capture already running (one app at a time; `ShareAudioState.running`).
4. Starts a thread ("share audio") that runs `pipeline::audio::capture_shared` with `BUFFER_MS` = 20. Each non-silent packet is sent to the page over the Tauri `Channel` as raw bytes: 48 kHz stereo `f32`, little endian, interleaved. Nothing is sent while the app is silent.
5. When the capture ends (the app closed, it was stopped, or the page dropped the channel) one empty message is sent.

`share_audio_stop` sets the stop flag.

### Sending (page)

`Voice.shareAudio(exe, pid, plugin)` requires being in a room. It creates, in the voice context: a bus `GainNode`, a `MediaStreamAudioDestinationNode` (`musicOut`) and an `AnalyserNode` (512). Each packet from the channel goes to `playMusic`, which de-interleaves it into a two-channel `AudioBuffer` at 48 kHz and schedules it on the bus right after the one before (`musicNext`). Playback runs 40 ms ahead of the audio clock. If the schedule falls closer than 5 ms to the clock or drifts more than 300 ms ahead, it restarts at now + 40 ms.

An empty packet calls `stopAudio()`.

The bus's stream is a second audio track on every voice connection. `attachMusic(remote)`:

- runs for every remote that is `connected` when sharing starts, and for every remote when its connection becomes `connected`. A track added while the first offer and answer were still crossing did not always arrive, so it is never added earlier.
- the first time, `addTrack(track, musicOut.stream)` and remembers the sender and the stream ID. Later, `replaceTrack(track or null)`.
- then says `{ music: <stream ID or null>, plugin: <share part or null> }` on the link, so the other side knows which of our streams is app audio.

`stopAudio()` stops the bus's tracks, replaces the track with null on every remote, says `music: null`, and calls `share_audio_stop`.

Outside Tauri (the browser preview) `shareAudio` builds four oscillators into an analyser that nothing hears, so the waveform has something to show.

### Receiving

`link.onextra` stores `musicId` (and `musicPlugin`) on the `Remote`. From then on the input whose stream ID equals `musicId` is treated as shared audio: its own volume (`musicVolumes`, 0 to 2), its own mute (`musicMuted`), no leveling, and ducking. The `music` item can arrive before or after the track. `applyVolume` is called on both events.

`MusicWave.svelte` shows it: 20 bars read from `voice.musicBands(id, out)` about 30 times a second (`EVERY_MS` 33), only while it sounds. For someone else's audio the bars are also the volume slider (each bar is 10%, 0 to 200%) and the glyph mutes it for this listener. For our own audio the glyph ends the share.

`musicBands` sets the analyser to `WAVE_FFT` (4096), reads the spectrum and takes the peak of each of the bands, which are equally wide in pitch between `WAVE_LOW_HZ` (170) and `WAVE_TOP_HZ` (14 000), mapped from `WAVE_FLOOR_DB` (-80) to `WAVE_TOP_DB` (-16) onto 0..1.

A plugin part with the role `voice.shared-audio` can go with shared audio (its details and controls travel on the plugin data channel). That is described in the plugin chapter.

### Ducking

With the setting `duck` on (default off), shared audio that others share is turned down here while anyone talks, us included.

`Voice.duck(talking)` is called from `levels()` every 150 ms:

- While someone talks, `duckUntil = now + DUCK_HOLD_MS` (700 ms), so the audio does not pump between words.
- Ducked means `settings.duck && (talking || now < duckUntil)`.
- On a change, `applyVolume(id, glide)` runs for every remote with the time constant `DUCK_DOWN_S` (0.06 s) going down and `DUCK_UP_S` (0.25 s) coming back.
- While ducked the shared audio's gain is multiplied by `1 - duckAmount` (`duckAmount` 0 to 1, default 0.6; at 1 it goes silent).

Ducking only changes what this listener hears.

## 10. Speaking detection

`Voice.levels()` runs every 150 ms while in a call (`setInterval(..., 150)` in `join`).

- `level(analyser)` reads the time-domain bytes and returns the peak distance from 128, divided by 128 (0 to 1).
- We are speaking if we are not muted and not deafened and our microphone analyser reads above 0.06. That analyser is after the noise suppressor and the input gain.
- Someone else is speaking if any of their voice inputs reads above 0.06. Their analyser is on the raw incoming stream, before the leveler and the volume, so muting someone for yourself does not stop the detection. The UI hides the speaking outline for them instead.
- Shared audio "sounds" if its analyser reads above `MUSIC_LEVEL` (0.01).

When the set of speakers changes, `onspeaking(set)` fires and `App.svelte` copies it to `app.speaking`. When the shared audio map changes, `onmusic(map)` fires and `App.svelte` copies it to `app.music`; if our own share ended by itself (the app closed) it also clears `app.sharedAudio`.

Speaking is detected locally by every listener. Nobody tells anyone else who is speaking.

## 11. Mute and deafen

State lives in two places that are kept in step: `Voice.muted` / `Voice.deafened` in the page (what is actually so) and `muted` / `deafened` in presence (what others are shown).

### Mute (`AppState.toggleMute`)

1. Does nothing while deafened: deafened is muted, and the mute cannot be taken off until the deafen is.
2. `voice.setMuted(!me.muted)`. If there is no microphone (`noMic`), the mute stays and the reason is returned and shown as a toast.
3. `setPresence({ muted })`.
4. If the Studio is streaming and its microphone is not linked to the call's mute, a toast warns that the stream's audience still hears us.

### Deafen (`AppState.toggleDeafen`)

1. `voice.setDeafened(d)`: `applyMute()` disables the sent track, and `applyVolume` sets every input's gain to 0.
2. `setPresence({ deafened })`.

The app's alert sounds (section 14) are not part of the call graph and still play while deafened.

### What the mute reaches

`Voice.tellMute()` calls the `set_mic_muted` command with `{ muted: off, studio: studioLink && off }`, where `off = muted || deafened`. In `pipeline/audio.rs` this sets `MIC_MUTED` (a screen share's microphone track goes silent, so nothing said while muted is in a stream or a clip) and `STUDIO_MIC_MUTED` (the Studio's microphone captures, only while the two are linked). The link is the setting `aw.studio.linkMute` in `localStorage` (on unless `'0'`), changed in Settings under Studio, Audio (`AppState.setLinkMute`).

Mute and deafen work out of a call too: the presence fields and `set_mic_muted` are set the same way. `CallWidget.svelte` shows its bottom row in the Studio for that reason.

### How others are told

Only through presence. `ChannelPanel.svelte` draws a `mic-off` icon next to someone who is muted or deafened, and a `headphone-off` icon for deafened. There is no in-band mute signal. A muted peer simply sends silence.

### Staying in step

- `ui_ready` in `main.rs` calls `set_mic_muted(false, false)`: a page that starts is in no call, so a mute left on the stream's microphone goes with it.
- At start, `App.svelte` calls `app.syncMute()`: if presence still shows a mute or deafen that the fresh page does not have, presence is corrected.
- `joinVoice` sends `muted` and `deafened` as the call actually has them, together with `voice`.

### Where the controls are

| Control | Where |
| --- | --- |
| Mute and deafen buttons | `CallWidget.svelte`, bottom row. Mute is disabled while deafened. |
| Right-click on yourself in the room | `ChannelPanel.svelte`: Mute or Unmute, Deafen or Undeafen, Leave the call. |
| Hot keys | `lib/hotkeys.svelte.ts`: `mute` (default Ctrl+Shift+M), `deafen` (Ctrl+Shift+D), `leave` (Ctrl+Shift+H). They are handled in the main window's key handler, only while in a call and with no popup open. They are not system-wide. |
| Taskbar | Leave, Mute, Deafen under the window's preview (section 15). |

## 12. Joining and leaving

### `AppState.joinVoice(room)`, in order

1. If we are in another room, `endCall()` first: shares stop, watched streams stop, `voice.leave()`, sound buttons stop.
2. Work out whether this starts a two-person call: the room is a `dm/` room and the friend is not in it yet.
3. `voice.join(room)` is started and not awaited. It sets `voice.room` at once (so signals for the room are taken from now) and opens the microphone, which can take a second or more.
4. `await setPresence({ voice: room, muted, deafened, intro: !!soundIntro.id })`. Presence goes first, so the others see the join and start connecting while the microphone is still opening.
5. `app.room = room`.
6. For a two-person call: the friend's call is marked settled (answered). If this starts the call, the chat message `{ type: 'call' }` is sent (section 13).
7. `playIntro()` plays the user's intro sound button, if one is chosen (sound board chapter).
8. `await` the microphone. If it returned a warning (no microphone) and we are still in the room, `setPresence({ muted: true })` and the warning is shown.
9. On any error: `voice.leave()` and the error is shown.
10. `app.refresh()`, which calls `syncVoice()` and so `voice.reconcile(...)`.

### `Voice.join(room)`

Leaves any other room, sets `room`, runs `startMic()`, then starts the two timers (`levels` every 150 ms, `tend` every 1 s). If the room changed while the microphone was opening, the microphone is closed and nothing else happens.

No microphone: if `startMic` throws (none plugged in, permission, the device failed and the default did too), the room is joined anyway. `noMic` holds the message "The microphone could not start: ... You are in the channel muted and can hear the others.", `muted` is set, and the caller shows it. Unmuting returns the same message until a microphone opens. Changing the input device in Settings runs `startMic` again, which clears `noMic` on success.

### `AppState.leaveVoice()`

`endCall()`, then `setPresence({ voice: null, live: false })`, then `refresh()`.

`Voice.leave()` stops shared audio, drops every remote with a goodbye, clears all per-call maps and both timers, closes the microphone and its nodes, and clears the speaking and music state. The `AudioContext` itself is kept for the life of the page.

### After a page restart

The back end keeps presence while the page reloads. `App.svelte` checks at mount: if presence says we are in a voice room, `leaveVoice()` is called, because the fresh page has no call. The others are told we left.

### Changing settings during a call

`Voice.updateSettings(change)` saves the settings and then:

- `input`, `noiseSuppression`, `suppressor` or `echoCancellation` changed: the microphone is reopened (`startMic`) and the new track replaces the old on every link.
- `inputGain`: set on the live gain node.
- `output`: `applyOutput()`.
- `duck`, `duckAmount`: volumes reapplied.
- `leveling`: `levelingChanged()`.

### Devices that come and go

`lib/devices.svelte.ts` listens for `devicechange` and compares the device list with the one before (the "default" and "communications" entries left out). A new microphone or pair of speakers is switched to at once (`voice.updateSettings`, with a toast) when `autoInput` or `autoOutput` is on. Otherwise `DevicePrompt.svelte` asks above the call panel for `ASK_MS` (30 s), one question per kind, and no answer is a no. When the device in use goes, a toast says so and the setting goes back to null, the Windows default.

## 13. Two-person calls, ringing and the call message

A two-person call is a voice room like any other. Its room is the chat's room, `dm/<a>-<b>`, and `mayConnect` and `rtc_room_allowed` let exactly the other friend in.

### Starting

- "Call" on a friend's card (`FriendCard.svelte`) calls `app.joinVoice(friend.room)`.
- `joinVoice` sees that the friend is not in the room, so after presence is set it sends `sendMessage(room, { type: 'call' })`. On the back end that is `Outgoing::Call`, stored as `Body::Call` (`crates/aw-social/src/chat.rs`). Sending it also creates the chat if there was none. A failure to send is only logged; the call goes on.

### Being called

`AppState.calling` is derived from presence: the friends whose `voice` equals their chat room with us, who are not offline, whose room we are not in, and whose call is not settled.

While `calling` is not empty:

- `App.svelte` shows a banner per caller: "<name> is calling you" with Join (`app.joinVoice(f.room)`) and Ignore (`app.ignoreCall(f.id)`).
- `ring(callers)` is called with the callers' IDs and loops `ringer.wav`. `RING_MS` (30 s) after the newest caller started, the sound pauses; the banner stays. Each caller is rung for once (`rung`): a caller already rung for does not ring again while their call goes on, and a new caller starts the ringer and its 30 s again. With no callers the ringer stops.
- In the chat, `ChatView.svelte` renders the call message as a system line ("<name> started a call." or "You started a call."). The newest call message from someone who is calling right now (`openCall`) has Join and Ignore buttons under it.
- In the chats list, `ChannelPanel.svelte` shows a "Voice chat" row under the chat while anyone is in its room, with the same people rows and right-click menu as a group's voice channel. Clicking it joins.

### Settled calls

`AppState.settledCalls` lists the friends whose current call is settled: answered (we joined, `joinVoice` calls `ignoreCall(friend.id)`) or ignored. A settled call does not ring and shows no banner, but can still be joined from the chats list.

`settleCalls()` runs on every refresh: among the friends who are in their call room now, it keeps those whose room we are in or who were already settled. A friend who leaves the room drops out of the list, so their next call rings again. The effect: someone who stays in a call after we hung up is not "calling" us.

`settledCalls` is in memory only. After a page restart, a friend still sitting in the call room counts as calling again.

## 14. Join and leave sounds, and intros

`lib/alerts.ts` plays five files from `public/sounds`: `friend-alert.wav`, `mention.wav`, `ringer.wav`, `voice-chat-join.wav`, `voice-chat-leave.wav`.

- Each is an `HTMLAudioElement`, created on first use. The same sound is not started again within `AGAIN_MS` (1000 ms).
- Volume: `min(1, volumes.all * volumes[kind])`, where join and leave share the kind `voice`. The sliders are in Settings under System, Audio (`AudioPage.svelte`), 0 to 100% (`ALERT_MAX` = 1). They are stored as `aw-alert-volumes` in `localStorage`. 100% is the file's own level; the sliders only turn it down. Letting a slider go plays that kind's sample once (`tryAlert`).
- Output: `route()` sends each player to the speakers chosen for calls (`loadVoiceSettings().output`) with `setSinkId`, once per player and again after the choice or the device list changes. If the chosen device is gone it falls back to the Windows default.
- If the window has not been interacted with yet, `play()` is refused by the web view and the alert is silently skipped.

### When join and leave play

An effect in `App.svelte` compares who else is in our room now (`app.inVoice(room)` without us) with who was there at the last look. It acts only when the room is the same as last time, so our own joining and leaving make no sound here.

- Someone new: `joinedVoice(id, intro)` with their presence `intro` flag.
- Someone gone: `alert('voice-chat-leave')`.

### Intros

An intro is one of the user's sound buttons, chosen in Settings under Sound Board and kept as `aw.soundIntro` in `localStorage` (`lib/soundIntro.svelte.ts`). On joining, `joinVoice` sets `intro: true` in presence and calls `playIntro()`, which plays the button for everyone as any sound button is played. How sound buttons travel is the sound board chapter's subject.

On the listener's side, `joinedVoice(id, intro)`:

- No intro flag, or this person's intro is switched off here (`introOff(id)`): the join sound plays at once.
- Otherwise, if their intro was heard within the last `INTRO_KEPT_MS` (4000 ms), or a wait is already running: nothing.
- Otherwise a timer of `INTRO_WAIT_MS` (3000 ms) starts. If the intro has not started by then, the join sound plays after all.

`SoundDock.svelte` (`hearIntro`) calls `introHeard(id)` when the person's intro starts here, which cancels the wait, and `introMissed(id, held)` if it then could not play (muted here, could not be fetched), which plays the held join sound.

"Disable custom intro" and "Enable custom intro" in a person's right-click menu toggle `setIntroOff(id, off)`, stored as the list `aw-intros-off` in `localStorage`.

## 15. The taskbar buttons

While in a call, Windows' thumbnail toolbar under the main window's taskbar preview shows Leave, Mute and Deafen.

Page (`lib/thumbbar.ts`):

- An effect in `App.svelte` calls `showCallButtons({ inCall, muted, deafened })` whenever those change. Nothing is handed over until the first time a call is joined, and an unchanged state is skipped.
- `give()` always sends the same three buttons in the same order: ids `LEAVE` = 1, `MUTE` = 2, `DEAFEN` = 3. Out of a call they are `hidden`. Mute is `disabled` while deafened, and its tooltip then reads "Muted while deafened".
- Icons are the app's own SVG icons drawn into a 32 by 32 canvas (`SIDE`), with the stroke width raised to 1.75 (`LINE`), in white, or in `#1b1b1b` when the `taskbar_light` command says the taskbar is light. Pixels are cached per icon and color.
- Hand-overs are chained (`going`), so the last state is what Windows ends with.
- `watchCallButtons` listens for `thumb-button` (a press; the payload is the id) and calls the same `leaveVoice`, `toggleMute`, `toggleDeafen` as everything else. It also listens for `thumb-bar-reset` and gives the buttons again.

Back end (`thumbbar.rs`):

- `set_thumb_buttons(buttons)` accepts 1 to 7 buttons (`MOST`), each with an RGBA icon of at most 64 pixels a side (`MOST_SIDE`) whose length must match. It runs `give` on the window's thread.
- `give` subclasses the main window once (`SetWindowSubclass`), registers the `TaskbarButtonCreated` message, builds an `HICON` per button (`CreateIcon`, 32-bit BGRA), and calls `ITaskbarList3::ThumbBarAddButtons` the first time and `ThumbBarUpdateButtons` after. Windows accepts the row once per taskbar button and only updates it afterwards, which is why the page always sends the same set. Old icons are destroyed after Windows has taken the new ones.
- The subclass procedure `watch` emits `thumb-button` on `WM_COMMAND` with `THBN_CLICKED`, and on `TaskbarButtonCreated` (Explorer restarted) clears `added` and emits `thumb-bar-reset`.
- `taskbar_light` reads `SystemUsesLightTheme` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`. The page reads it once per run.

Windows decides the size of the buttons.

## 16. Settings and where they are stored

All voice settings are in the web view's `localStorage`, not in the back end's settings store. They are per PC and per profile.

### `aw.voice` (`VoiceSettings`, `loadVoiceSettings` / `saveVoiceSettings`)

| Field | Default | Range | Meaning |
| --- | --- | --- | --- |
| `input` | `null` | device id | Microphone; null is the Windows default. |
| `output` | `null` | device id | Speakers; null is the Windows default. Also used by the alert sounds. |
| `inputGain` | 1 | 0 to 2 | Microphone level. |
| `volumes` | `{}` | per person, 0 to 2 | Voice volume. 0 is "muted for me". |
| `musicVolumes` | `{}` | per person, 0 to 2 | Volume of the app audio they share. |
| `musicMuted` | `{}` | per person | Their shared audio is muted here. |
| `noiseSuppression` | `true` | | Noise suppression on the microphone. |
| `suppressor` | `null` | `<plugin>/<part>` | A plugin's suppressor; null is the built-in. |
| `suppressorValues` | `{}` | per part, per key | The microphone's values for each plugin suppressor it has had. |
| `echoCancellation` | `true` | | The web view's echo cancellation. |
| `duck` | `false` | | Turn shared audio down while someone talks. |
| `duckAmount` | 0.6 | 0 to 1 | By how much. |
| `leveling` | `true` | | Auto adjust voice levels. |
| `levels` | `{}` | per person, 0.05 to 5 | The leveler's last gain, taken up in the next call. |
| `manual` | `{}` | per person, 0 to 5 | A level set by hand, in place of the leveler. |
| `autoInput` | `false` | | A microphone that is plugged in becomes the call's at once; off: the user is asked. |
| `autoOutput` | `false` | | The same for speakers or headphones. |

`loadVoiceSettings` spreads the stored object over the defaults, so a missing field takes its default. If storage cannot be written, settings hold for the run only.

### Other keys

| Key | Written by | Meaning |
| --- | --- | --- |
| `aw.studio.linkMute` | `Voice.setStudioLinked` | `'1'` or `'0'`: the Studio's microphone follows the call's mute. On unless `'0'`. |
| `aw-alert-volumes` | `setAlertVolume` | `{ all, friend, mention, ringer, voice }`, each 0 to 1. |
| `aw-intros-off` | `setIntroOff` | IDs of people whose intro is not heard here. |
| `aw.soundIntro` | `soundIntro.set` | The ID of the sound button that is this user's intro. |

Mute, deafen and the room are not in `localStorage`. They live in the back end's presence (`mine`), in memory.

### The Voice settings page

`VoicePage.svelte` (Settings, Voice and Video, Voice): microphone and speaker pickers (from `enumerateDevices`, with the "default" and "communications" entries filtered out), the "Auto switch input device" and "Auto switch output device" switches, microphone level, "Test your mic", the noise suppression and echo cancellation switches, the suppressor picker (shown when noise suppression is on and a plugin offers one or one is set), the chosen plugin's own settings, the ducking switch and amount, and "Auto adjust voice levels".

The mic test opens its own `AudioContext` at 48 kHz and its own `openMicrophone` with the same settings, and shows the peak of the microphone after noise suppression, multiplied by the input gain. It does not play the microphone back. Device names only appear once microphone access has been granted, so the device list is read again after the test opens the microphone.

## 17. What is tested

Automated tests that exist:

| Where | What |
| --- | --- |
| `crates/aw-denoise/src/lib.rs` | Five unit tests: steady room noise goes down by more than 25 dB; a synthetic voice in noise keeps its level (within 3 dB) while the noise between words goes down by more than 12 dB; the first frame is silent and no output is ever NaN or infinite; packets of 128, 441, 1 and 1000 samples give the same sound as whole frames, one frame late; `Stream` takes any `Suppressor`. |
| `crates/aw-denoise/wasm/src/lib.rs` | One test: blocks of 128 through the C-ABI buffer give exactly what `Stream` gives, and a `samples` count larger than the buffer is clamped. |
| `apps/desktop/src-tauri/src/social.rs` | Assertions on `rtc_room_allowed`: a group member is allowed, a kicked member is not, another group's room is not, oneself is not, a `dm/` room only for its two people and only in canonical form, a tunnel room only with a group in common. |

Nothing else in this chapter has an automated test. In particular there are none for `rtc.ts` (the mesh, the signal numbering and resend, epochs), `leveler.js`, `alerts.ts`, `devices.svelte.ts`, `thumbbar.ts` / `thumbbar.rs`, `shareaudio.rs`, or the fallback delivery in `Social::rtc`. No test scripts for them are in the repository.

Manual checks written down:

- `TESTING.md` has two steps that touch voice: joining a voice channel on two PCs on one network, and joining one between two PCs that only reach each other through a third PC's relay (the page's connections then use that relay as a TURN server).
- `PLAN.md` records what was not tried: the call's noise suppression has not been heard by a second person (it was checked with noise through the worklet in the real app, a voice memo, the mic test and a voice channel joined alone); mentions, the alert sounds, the call message and intros replacing the join sound were not heard or tried between two PCs; the leveler's target and timings are "first values, to be tuned by ear". It also records that the taskbar buttons were checked in a test copy of the app.

## 18. Known limits and things to be aware of

- Full mesh: each person sends their voice to every other person separately. The code has no cap on room size.
- The back end relays a room's signals from any member of its group. Only the page requires that the sender's presence shows them in the room (`wanted` in `Voice.take`), and `wanted` is as fresh as the last `reconcile`.
- No relay of the app's own for voice. Two people with no direct path and no friend relaying cannot connect; the mesh keeps retrying.
- The leveler's saved gains are throttled by one shared 5 s timer, so in a larger call some people's levels are saved later than others.
- `settledCalls` is lost on a page restart.
- Hot keys for mute, deafen and leave work only while the main window has the keyboard.
- Epochs depend on the maker's clock across restarts. A clock set back is handled only once the other side's link is neither connected nor younger than 20 s.
