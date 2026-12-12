# Game share, remote desktop, the tunnel and games in a call

This chapter covers four things that share one idea: people in a call or a group do something together on one member's PC, or in a page they all open.

| Feature | What it is | Where it travels |
|---|---|---|
| Game share | One member (the host) shares an application and lets chosen people play it with their own keyboard, mouse or controller. | The picture is an ordinary stream. Input comes back on the call's WebRTC connection. |
| Remote desktop | The same, with one or more of the host's screens in the application's place. | Same as game share. |
| Controls only | Input without a picture. | Same input path, nothing shared. |
| Tunnel | A TCP or UDP port of a program on one member's PC, reachable at `localhost` on other group members' PCs. | A WebRTC connection of its own between the two apps. |
| Games in a call | A plugin's web page, opened by the people of a call in a closed frame. | The call's WebRTC connection, a data channel of its own. |

The code is the source of truth for everything below. Where something could not be determined from the code, the text says so.

## 1. Files

### Back end (`apps/desktop/src-tauri/src`)

| File | What it holds |
|---|---|
| `game.rs` | The host's side of game share: parsing input packets, deciding who is let in, focus and confinement rules, `SendInput`, virtual controllers through a plugin's program, the watching thread, the dry-run switch. |
| `overlay.rs` | The host's overlay window and its global hot key (`RegisterHotKey`). |
| `tunnel.rs` | The tunnel: listing listening ports, offering, joining, framing, per-connection flow control, UDP clients. |
| `gamepages.rs` | The `awgame` protocol that serves a plugin's game pages, the content policy, and the files a game keeps on this PC. Also serves the pattern box (not part of this chapter). |
| `games.rs` | Telling a game's window from any other. Used by the window list in `host.rs` for the Studio's sources, not by game share itself. |
| `plugins.rs` | `controller_maker`, `start_controllers`, `controller_usable`, `controller_problem`, `game_file`, `game_files_dir`. |
| `main.rs` | Registers the `awgame` scheme, manages `tunnel::TunnelState`, registers the commands, defines `dev_var`. |

### Shared crate

| File | What it holds |
|---|---|
| `crates/aw-plugin/src/controller.rs` | The interface to a plugin's controller program: `Controllers`, `Kind`, `Report`, `Pad`, `ToController`, `FromController`. |
| `crates/aw-plugin/src/manifest.rs` | `GamePart` (a `game` part: `page`, `glyph`, `most`) and the role table (`game.app`, `game.controller`). |

### Page (`apps/desktop/src`)

| File | What it holds |
|---|---|
| `lib/gameShare.svelte.ts` | `GameShare`: the host's and the viewers' state of game shares, starting and stopping, who is switched on, the order of players. |
| `lib/gameInput.ts` | `InputState` (the packet builder), `InputCapture` (events to packets), `PadAsKeys`, `KeysAsPad`, `padAs` (translation to what the host asked for). |
| `lib/gameView.svelte.ts` | `gameView`: what a widget or an overlay shows of a share. `watchPings`, `gameMode`, `setVoiceVolume`. |
| `lib/gameOverlayHost.svelte.ts` | `HostOverlay`: drives the host's overlay window from the main window. |
| `lib/gameApps.svelte.ts` | `GameApps`: games in a call, their membership, packets and the message interface to the game's page. |
| `lib/rtc.ts` | The data channels (`game`, `input`, `apps`), `InputIn`, `FramesIn`, `FramesOut`, `Tunnel`, `startRtc`. |
| `components/voice/GameSharePicker.svelte` | The game share window with its four tabs. |
| `components/voice/StreamView.svelte` | The stream player. For a game share's stream it is the full-screen player that captures input. |
| `components/voice/GameOverlay.svelte` | The overlay panel (used by the player, by the host's overlay window, and by the plain-browser fallback in `App.svelte`). |
| `components/voice/GamePlayers.svelte` | The list of players with their input switches. |
| `components/voice/GameAppView.svelte` | The closed frame a plugin's game runs in. |
| `components/TunnelWindow.svelte` | The tunnel popup: share a port, join an offer. |
| `components/widget/GameShareWidget.svelte`, `GameAppWidget.svelte`, `TunnelWidget.svelte` | The three widgets of the app's own. |
| `components/widget/WidgetLayer.svelte`, `WidgetFrame.svelte`, `WidgetNode.svelte`, `WidgetView.svelte` | The widget layer, the app's widget box, the element renderer, and a plugin share's widget. |
| `screens/OverlayWindow.svelte` | The page of the host's overlay window (`?view=overlay`). |

## 2. Game share: the model

A game share lives inside a call. One person is the **host**. Everyone else in the call is a possible **player**. The host decides:

- what is shared (`GameKind`: `app`, `desktop` or `controls`),
- what people play with (`Controller`: `keyboard`, `xbox` or `playstation`),
- whether everyone plays as one controller (`single`),
- which inputs of which person are on (`Device`: `keys`, `mouse`, `pad`),
- the order of the players (which is the order of the controllers).

Nobody's input is on until the host switches it on. Only the host can switch it.

The picture is not special. An application or a screen goes out as an ordinary share of that source (`shareSources` in `lib/share.ts`). Starting an application or a remote desktop share first ends whatever else this PC shares. Viewers watch it with the ordinary stream player. `StreamView` asks for such a stream with `dedicated: true` in `watchChannel`. How a dedicated watch differs is outside this chapter.

The host's back end translates nothing between input types. Every player sends what the host asked for. A player who holds something else has their own page make it (section 4.3).

### 2.1 The game share window and its tabs

`GameSharePicker.svelte` opens from the gamepad button of the call (`CallWidget`, `ongame`). It has four tabs (`TABS`):

| Tab | Id | What Start does |
|---|---|---|
| Applications | `apps` | `gameShare.start` with `{ kind: 'app', source }`. One open, not minimized window is picked (radio). |
| Remote desktop | `desktop` | `gameShare.start` with `{ kind: 'desktop', sources }`. One or more screens are picked (checkboxes). Each becomes its own stream. The tab shows a fixed warning (`DISCLAIMER`). |
| Controls only | `controls` | `gameShare.start` with `{ kind: 'controls' }`. Nothing is shared and nothing shared changes. |
| Games | `games` | `gameApps.start(part)`. This is not a game share at all: see section 9. |

The right side of the first three tabs holds the quality and the controls:

- Resolution from `GAME_HEIGHTS` (720, 1080, 1440, 2160), frame rate from `GAME_RATES` (30, 60, 120), bitrate from `GAME_BITRATE` (1000 to 50000 kbit/s in steps of 500). They are disabled on the Controls only tab.
- Input type: Keyboard and mouse, PlayStation, XInput.
- With a controller chosen: the switch "Emulate single controller" (`choice.single`).

The choice is kept in the web view's storage under `aw.gameShare` (`CHOICE_KEY`) and read back by `savedChoice`, which checks every field. The default is `DEFAULT_CHOICE`: 1080p, 60 fps, 8000 kbit/s, keyboard, not single.

Start is enabled when something is chosen, no share is starting, and, if a controller was chosen, `controllerSupport()` (the command `game_controllers`) says a controller maker is available.

### 2.2 Starting a share (`GameShare.start`)

1. The choice is saved. A running game share of this PC is ended first (`end`).
2. If there are sources (application or screens): if anything is shared now, it is stopped (`stopSharing`), `app.updateSharing()` runs, and the page waits 400 ms. The Custom preset is saved with the chosen height, rate and bitrate (`saveCustomPreset`). The sources are shared into the call's room (`shareSources`).
3. `studioChannels()` is read to find the channel id of each source. A source with no channel throws ("could not be shared").
4. The command `game_start` is invoked with the target, the controller and `single`. For a remote desktop the target lists each screen as `{ channel, device }`.
5. `mine` is set (a `GameShareState`), `voice.takesInput` is set to true, the order is brought in line with the call (`place`), everyone is told (`tell`), `onhost(true)` arms the overlay key, and a one-second timer starts (`look`).

`game_start` in `game.rs` does this:

1. For a controller, it starts the plugin's controller program (`plugins::start_controllers`) or, in a dry run, makes a `Pads` with `Maker::Dry`. A failure to start is returned as the error.
2. It checks the target. An application must be a window source. A remote desktop needs 1 to `studio::MAX_CHANNELS` (8) screens.
3. It looks for the application's window once, before taking the lock (`studio::find_window`).
4. Under the lock it releases whatever a previous share held, replaces `GAME` with a new `Game`, and starts the watching thread (`watch`).

### 2.3 What the host says of its share

The host sends its state as JSON text on the `game` data channel (section 3) to everyone in the call, and again whenever it changes. It is also sent to one person when their channel opens (`voice.ongamepeer`).

| Message | Fields |
|---|---|
| `{ t: 'state', ... }` | `kind`, `channels` (the host's stream ids; empty for controls only), `name`, `controller`, `single`, `order`, `on` (person id to a list of devices), `paused`, `minimized`, `elevated`, `held` |
| `{ t: 'end' }` | The share ended. |

A receiver reads it with `stateFrom`, field by field. Limits applied on receipt: 16 channels, 64 entries in `order`, 64 entries in `on`, 80 characters of `name`. Unknown kinds or controllers drop the message.

`paused` means the application is not in front on the host's PC. `held` means the host has its overlay open. In both cases players send nothing. `minimized` (the application is not in front because it is minimized) and `elevated` (it runs as administrator and the app does not, section 4.9) only change the status sentence.

`GameShare.of(streamer, channel)` says whether a stream belongs to a game share. For `controls` every stream of that host counts. For the others the channel must be in `channels`.

### 2.4 While the share runs

Once a second `look` runs on the host:

- If this PC left the call, or none of the shared sources is still shared, the share ends.
- `game_status` is read. If the back end is no longer active, the share ends. A changed `problem` (controllers) is said once with `app.say`. When `elevated` turns true the host is told once with `app.say`. A changed `paused`, `minimized` or `elevated` is stored and told to everyone.
- `place` brings the order in line with who is in the call.

When someone's call connection ends (`voice.ongone`), their state is forgotten, and if they had inputs on, each is switched off. Someone who comes back must be switched on again.

### 2.5 Stopping

`GameShare.stop` calls `end` and, unless the share was controls only, `stopSharing`. `end` clears the timer, sets `voice.takesInput` to false, tells everyone `{ t: 'end' }`, calls `onhost(false)`, and invokes `game_stop`. `game_stop` ends the overlay (`overlay::end`), takes the `Game` out and releases everything anyone held.

## 3. The data channels

All three channels are made in `Voice.connect` in `rtc.ts` on the call's peer connection to each person. They are negotiated with fixed ids, so neither side waits for the other to offer them.

| Label | Id constant | Options | Carries |
|---|---|---|---|
| `game` | `GAME_CHANNEL` = 8 | reliable, ordered (defaults) | The host's state, as text. |
| `input` | `INPUT_CHANNEL` = 9 | `ordered: false`, `maxRetransmits: 0` | Input packets from a player to the host, as bytes. |
| `apps` | `APPS_CHANNEL` = 10 | reliable, ordered | Games in a call: text control messages and packet pieces. |

The `input` channel never sends a lost packet again and never holds one back for another. The packet format makes up for that (section 4.2).

The tunnel does not use the call's connection. It has a connection of its own (section 8).

## 4. The input path, end to end

### 4.1 Capture on the player's PC

The player is `StreamView.svelte`. For a stream that belongs to a game share (`game` is not null) the player is bare. It opens in game mode at once (`enterGame`) and has no buttons, timeline or volume on it.

**Game mode** (`gaming`): the window is made full screen (`setPopFullscreen(true)`, the command `set_pop_fullscreen`), then the page's own full screen is requested on the player's root. `gameMode.on` is set, and the display is kept on (`keepAwake`). The web view ends its own full screen when Escape is held. The player still fills the window then, and the next click asks for it again. Game mode ends only from the overlay ("Leave full screen" or "Stop watching") or when the share ends.

An `InputCapture` exists only while all of these hold (`$effect` in `StreamView`):

- game mode is on,
- `mayPlay`: at least one device is switched on for this PC, the stream is live (not played back from earlier), and the share is neither `paused` nor `held`,
- the player's overlay is closed.

So nothing is taken, and nothing sent, unless the host would hand it on.

`InputCapture.start` adds capturing listeners on `document` for `keydown`, `keyup`, `mousedown`, `mouseup`, `wheel`, and for mouse movement either `pointerrawupdate` (where the web view has it) or `mousemove`. It also:

- asks for the keyboard lock (`navigator.keyboard.lock()`), so Escape and similar keys reach the page,
- starts a beat timer (`BEAT_MS` = 100) that sends a packet while input is going out, so the host knows the player is still there,
- starts a controller reader (`PAD_MS` = 4),
- asks for the pointer lock, unless this is a remote desktop played with keyboard and mouse.

**Pointer handling in a game** (application or controls only): the pointer is locked to the player's root with `requestPointerLock({ unadjustedMovement: true })`. If that is refused it is asked again without the option. Movement is `movementX` and `movementY` multiplied by `devicePixelRatio`. Keys and buttons are taken only while the pointer is locked (`this.pointer`). When the lock is lost, everything held is released and a packet says so.

**Pointer handling in a remote desktop** (`points` is true): nothing is locked. The first click on the picture takes control and is swallowed, down and up (`swallow`). From then on, every `mousemove` sets where the pointer is over the picture: the fraction across and down the canvas (`aim`), stored as 0 to 65535 with the channel id (`InputState.point`). Relative movement is not sent.

**Keys**: `onKey` first asks `options.own(e)`. That is the overlay's key combination. It is never sent, and what is held is released for it. Other keys are mapped by `e.code` through the table `SCAN` to a set 1 scan code. An extended key has `0xE0` in the high byte. A key that is not in `SCAN` is not sent. The table has no entry for, among others, Num Lock, Scroll Lock, Pause and the media keys. The Windows keys (`MetaLeft` 0xE05B, `MetaRight` 0xE05C) are in the table and are always sent. The host passes them on only in a remote desktop.

**Buttons**: the page's numbers 0 to 4 (left, middle, right, back, forward).

**Wheel**: `wheelDeltaY` and `wheelDeltaX` where the web view has them, else `deltaY` and `deltaX` scaled by 1.2. Up and right are positive, 120 for one notch.

**Send pacing** (`flush`): a press goes out at once. Movement goes out at most every `MOVE_GAP_MS` = 4 ms. `voice.sendInput(streamer, bytes)` sends on the `input` channel and drops the packet if the channel is not open.

**Window loses focus** (`onBlur`): everything is released, a controller is set to rest.

A device the host switched off sends nothing at all: `options.keys`, `options.mouse` and `options.pad` gate each handler.

### 4.2 The packet (`InputState.packet`, `parse` in `game.rs`)

Every packet carries the whole state, so a lost packet is made up for by the next one. All fields are little-endian.

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | The constant 3. |
| 1 | 4 | `run`: a random number made when the capture begins. A new run means the player began again. |
| 5 | 4 | `number`: the packet's number, counting up. |
| 9 | 4 | Mouse x total since the run began (i32, wraps). |
| 13 | 4 | Mouse y total. |
| 17 | 4 | Wheel total, up and down. |
| 21 | 4 | Wheel total, sideways. |
| 25 | 4 | `newest`: the number of the newest press. |
| 29 | 1 | `n`: how many presses follow, at most `MOST_EVENTS` = 16. |
| 30 | 3 × n | Each press: kind (1 key down, 2 key up, 3 button down, 4 button up) and a u16 code (scan code, or button number 0 to 4). Oldest first. The last one is press number `newest`. |
| 30 + 3n | 16 | The controller: whether the player holds one (0 or 1), one unused byte, buttons (u32), left and right trigger (u8 each), left x, left y, right x, right y (i16 each). |
| 46 + 3n | 10 | Pointing: a flag (0 or 1), one unused byte, x and y across the picture (u16 each, 0 to 65535), the host's channel id (u32). |

A packet is 56 to 104 bytes. `parse` rejects a packet whose first byte is not 3, whose length is not exactly `30 + n*3 + 16 + 10`, whose `n` is over 16, or that holds an unknown press kind, a scan code that is not accepted, a button over 4, a controller kind over 3, or a pointing flag over 1. The controller's buttons are masked to 18 bits (`0x3_FFFF`).

A scan code is accepted (`key`) only if it is one the page sends: with a high byte of 0, a low byte of 0x01 to 0x44, 0x47 to 0x53 or 0x56 to 0x58; with a high byte of 0xE0, a low byte listed in `EXTENDED_KEYS` (the 18 extended keys of `SCAN`). Any other code, the extended power and sleep keys among them, rejects the packet.

### 4.3 Translation to the host's input type

This is all in `gameInput.ts`, on the player's PC.

| Host asked for | Player holds | What is sent |
|---|---|---|
| Keyboard and mouse | Keyboard and mouse | Keys, buttons, movement and wheel as they are. |
| Keyboard and mouse | A controller | `PadAsKeys`: left stick is W, A, S, D. Right stick moves the mouse. Right trigger is the left button, left trigger the right button. Each button is a key (`BUTTON_KEY`). Not used in a remote desktop. |
| A controller | A controller (either kind) | `padAs`: the controller as it stands, said to be the kind asked for. For XInput the touchpad button (bit 17) is cleared. |
| A controller | Keyboard and mouse | `KeysAsPad`: W, A, S, D are the left stick. The mouse's speed moves the right stick. The mouse's left button is the right trigger, the right button the left trigger. Each key is a button (`KEY_BUTTON`, the reverse of `BUTTON_KEY` plus C as B). Only while the pointer is locked. |

Constants of the translation:

| Name | Value | Meaning |
|---|---|---|
| `PUSHED` | 0.5 | A stick or trigger past this counts as a key held. |
| `LET_GO` | 0.35 | Back under this it is let go. |
| `DEAD` | 0.14 | A stick this close to its middle is at rest. |
| `LOOK_SPEED` | 1600 | Right stick as mouse: counts a second at full push, squared response. |
| `FULL_LOOK` | 14 | Mouse as right stick: counts in one reading that push it all the way. |

The controller is read with `navigator.getGamepads()`. Only a connected controller with `mapping === 'standard'` is used, and of several the one with the newest `timestamp` (`newestPad`). It is read only while the document has the focus. Its kind is guessed from its id string (`padKind`).

The button layout is the web's standard one and is the same in `Report` (`controller.rs`): bits 0 to 3 are A/cross, B/circle, X/square, Y/triangle; 4 and 5 the bumpers; 6 and 7 the triggers as buttons; 8 back/share; 9 start/options; 10 and 11 the sticks pressed; 12 to 15 up, down, left, right; 16 guide/PS; 17 the touchpad. Sticks are -32767 to 32767, right and down positive. Triggers are 0 to 255.

### 4.4 From the host's page to the back end

On the host, `input.onmessage` passes a packet on only while `voice.takesInput` is true. It goes to `InputIn.push(peer, packet)`.

`InputIn` keeps one call at a time per person. While a call is on its way, packets queue (at most `INPUT_WAITING` = 32, the oldest dropped). The next call carries all of them, oldest first, each after two bytes of its length (little-endian). The command is `game_input` with a raw body and the header `x-peer` naming the person. The page knows whose connection a packet came on, so the name is not taken from the packet.

The reason for the batching is in the code comment: one call per packet is hundreds of calls a second, and the web view queues calls beyond a few at once, which made input late and bursty.

`game_input` splits the body (`packets`) and calls `take_input` for each. A length that runs past the end of the body ends the list.

### 4.5 What the host lets in (`take_input`)

In order:

1. The packet must parse.
2. A share must be running.
3. The person must have something switched on (`g.allowed`), and the host's overlay must not be open (`g.held`). Otherwise the packet is dropped silently.
4. `in_front()` is asked (section 4.6) and stored in `g.front`.
5. `Inputs::take_as` turns the packet into a list of `Act` (section 4.7). It is given what is switched on for the person: a press of a device that is off is skipped and never counts as held.
6. Then, by mode:
   - **A controller was asked for**: nothing is handed to Windows as keys or mouse. What `take` counted as held is cleared, and the controllers are synced (`sync_pads`).
   - **Keyboard and mouse, and input may go in**: acts of a device that is off are removed (`Allow::takes`: a key act needs `keys`, everything else needs `mouse`). Pointing acts are turned into desktop places (`placed`). The rest is injected (`inject`).
   - **Keyboard and mouse, and the application is not in front**: nothing is injected. Everything held is released, so no key is stuck down when the application comes back.

### 4.6 Focus and window confinement

`Game::in_front`:

- With no application (controls only, remote desktop) it is always true, and there is no window to confine to.
- With an application: the remembered window must still be a window (`IsWindow`), and the foreground window (`GetForegroundWindow`) must belong to the same process (`GetWindowThreadProcessId`). The foreground window is returned for confinement.

The application's window is found by executable and title (`studio::find_window`). The watching thread looks again every `FIND_EVERY` = 1 s, or at once when the window is gone. It does this with the share unlocked, because the search asks things of every window on the PC.

`inject(acts, inside)`: when a window is given and the acts hold a relative move or a button press, `keep_inside` first clamps the cursor into that window's client area (`GetCursorPos`, `GetClientRect`, `ClientToScreen`, `SetCursorPos`). Then all acts go to Windows in one `SendInput` call.

Rules by kind of share:

| Rule | Application | Controls only | Remote desktop |
|---|---|---|---|
| Input goes in only while the application is in front | yes | no | no |
| Pointer kept inside the application's window | yes | no | no |
| Windows keys (0xE05B, 0xE05C) passed on | no | no | yes |
| Pointing at a place on a picture | no | no | yes |

`Inputs.desktop` is the switch for the last two rows. It is true when the share has screens.

### 4.7 Ordering, loss and held keys (`Inputs::take_as`)

Per person the host keeps a `Person`: the run, the last packet number, the last totals, the newest press seen, what they hold, when they were last heard, their controller and where they last pointed.

- **A new run**: whatever the person held is released, and they count from nothing.
- **An old or repeated packet**: `number` must be newer than the last by wrapping comparison. Otherwise the packet gives nothing.
- **Movement and wheel**: the difference between the packet's total and the last total. A difference over `MOST_MOVE` = 8000 in either direction is treated as a broken count and gives no move, but the total is still taken.
- **Presses**: `newest` minus the last `newest` says how many presses are unseen. That many, from the end of the packet's list, are done in order. Since a packet carries up to 16 presses, up to 16 presses can be lost in a row and still be made up.
- **Shared keys**: `Inputs.held` counts how many people hold each key or button. `Down` goes to Windows when the count goes from 0 to 1, `Up` when it returns to 0. A key two people hold stays down until both let go.
- **Key repeat**: a key down for a key the same person already holds is passed on as another `Down`. Windows does not repeat sent keys by itself.
- **Pointing**: in a remote desktop a `Point` act is made when the place differs from the last one.

Everything a person holds is released when:

- the host switches any of their inputs off (`game_allow`),
- they are not heard from for `QUIET` = 700 ms (`Inputs::quiet`, run by the watching thread every 150 ms),
- the application leaves the front, or the host's overlay opens (`release_all`),
- they begin a new run,
- the share stops or is replaced.

### 4.8 What Windows is handed (`input`)

Everything goes through `SendInput` with `dwExtraInfo` set to `MARK` = `0x4157_4753`, so anything on the PC that wants to tell sent input from typed input can.

| Act | `INPUT` |
|---|---|
| `Down(Key)`, `Up(Key)` | `INPUT_KEYBOARD`, `KEYEVENTF_SCANCODE`, the low byte as `wScan`, `wVk` 0. `KEYEVENTF_EXTENDEDKEY` when the high byte is 0xE0. `KEYEVENTF_KEYUP` for up. |
| `Move(dx, dy)` | `MOUSEEVENTF_MOVE`, relative. |
| `MoveTo(x, y)` | `MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`, with the place scaled to 0 to 65535 over the whole virtual desktop (`of_desktop`, `GetSystemMetrics` with `SM_XVIRTUALSCREEN` and the like). |
| `Wheel(by)` | `MOUSEEVENTF_WHEEL`. |
| `SideWheel(by)` | `MOUSEEVENTF_HWHEEL`. |
| `Down(Button)`, `Up(Button)` | 0 left, 1 middle, 2 right; 3 and 4 as `MOUSEEVENTF_XDOWN` / `XUP` with data 1 and 2. |

Keys are sent by scan code, not by virtual key, so they act as a second keyboard would with the host's own layout.

For a remote desktop, `Game::placed` turns `Point(channel, x, y)` into `MoveTo`. It finds the screen the channel shows by its device name (`\\.\DISPLAY1` and so on) in `screen_rects` (`EnumDisplayMonitors`, `GetMonitorInfoW`), refreshed at most every `FIND_EVERY`. `within` maps 0 to 65535 onto the screen's rectangle. Pointing at a channel that is not a screen of this share is dropped.

### 4.9 Keys never passed on, and administrator limits

- The overlay's key combination never leaves the player's page.
- Keys missing from `SCAN` are never sent by the page.
- The Windows keys are dropped by the host outside a remote desktop (`windows_key`).
- No other key or combination is filtered by the code. Alt+Tab, Alt+F4, Ctrl+Esc and the like are passed on as their separate keys. With an application chosen, input stops as soon as another process's window is in front.

**Administrator limits**: `SendInput` is subject to the Windows rule that a process cannot send input to a window of a process with more rights. The app does not work around that; it reports it. `Game::out_of_reach` is true when an application is shared and `above_us` says its window's process runs as administrator while the app does not (`elevated`, which reads `TokenElevation`; a process that cannot be opened to ask counts as one that does). `game_status` returns it as `elevated`, the host is told once with a toast, and the status sentence of the host and of the players says so. Keys and mouse still go to `SendInput` and are dropped by Windows; controllers are not held back that way. There is no check for a remote desktop or controls only. Whether the secure desktop (sign-in and permission screens) takes input was not determined from the code; by the same Windows rule it does not.

### 4.10 Commands of game share

None of these runs on the app's main thread (`#[tauri::command(async)]`): they wait for the share's lock.

| Command | Arguments | Does |
|---|---|---|
| `game_controllers` | none | `ControllerSupport { available, plugin, problem }`. Available when a controller maker exists or in a dry run. |
| `game_start` | `target`, `controller`, `single` | Section 2.2. |
| `game_stop` | none | Ends the overlay, takes the share out, releases everything. |
| `game_allow` | `peer`, `allow { keys, mouse, pad }` | Sets which inputs of a person are on. Turning any off releases what they hold. Syncs controllers. |
| `game_order` | `order` | The players in the host's order, at most 64 kept. Syncs controllers. |
| `game_hold` | `on` | The host's overlay opened or closed. Open: everything is released, controllers at rest, no input is taken. |
| `game_status` | none | `GameStatus { active, controller, paused, minimized, elevated, injected, pads, problem }`. |
| `game_input` | raw body, header `x-peer` | Section 4.4. |

State is one global: `static GAME: Mutex<Option<Game>>`. There is one game share per PC at a time.

## 5. Controllers

### 5.1 The plugin's side of the interface

The app makes no controller itself. A plugin part of kind `controller` with the role `game.controller` brings a native program. `plugins::controller_maker` picks the first such part of a plugin that is on, has a program for this platform and is not marked unavailable. `plugins::start_controllers` starts it through `aw_plugin::controller::Controllers::start`.

The program is spoken to over its standard input and output with the same framing as a plugin's check (`check::read`, `check::write`). The exchange:

| Direction | Message (`type`) | Fields | Meaning |
|---|---|---|---|
| App to program | `hello` | `api`, `adapter`, `platform`, `settings` | Greeting. |
| Program to app | `ready` | `api`, `parts` | It can work. `api` must equal the crate's `API`. |
| Program to app | `unavailable` | `reason`, `parts`, `needs` | It cannot work here. The reason becomes the error. |
| App to program | `plug` | `pad` (from 0), `kind` (`xbox` or `playstation`) | A controller appears. |
| Program to app | `plugged` | `pad` | It is there. |
| Program to app | `failed` | `pad`, `reason` | It could not be made. |
| App to program | `state` | `pad`, `buttons`, `lt`, `rt`, `lx`, `ly`, `rx`, `ry` | The controller as it is now. Never answered. |
| App to program | `unplug` | `pad` | It goes. |
| App to program | `quit` | none | Everything goes and the program ends. |

`Controllers` tracks each pad as `Pad::Plugging`, `Pad::Plugged` or `Pad::Failed(reason)`. When the program's output ends, every pad becomes `Failed` and `running()` turns false. Dropping `Controllers` sends `quit`, waits up to `EXIT` = 2 s, then kills the program. The program's standard error lines are logged with the plugin's id.

The app waits for the answer to `hello` for `check::ANSWER` = 5 s (`crates/aw-plugin/src/check.rs`).

### 5.2 Which controllers exist (`Game::wanted_pads`, `Pads::set`)

With a controller asked for:

- Each person whose `pad` input is on is one controller on the host's PC. They get it from the moment they are switched on, whatever they hold and before they send anything.
- The order is the host's `order`. Anyone switched on who is not in it comes after, sorted by id.
- The kind is always the one the host chose: `Kind::Playstation` for `playstation`, else `Kind::Xbox`.
- At most `MOST_PADS` = 4 are made. With more people switched on, the first four get one and the problem text says so ("A game share makes up to 4 controllers: someone switched on has none.").
- With `single` there is exactly one controller, played by everyone switched on (`together`): any button anyone holds, each trigger as far as whoever pulls it most, each stick axis as far from the middle as whoever pushes it most.
- While input is not live (the application is not in front, or the host's overlay is open) and for a person who went quiet, the controller stays and stands at rest (`Report::default()`).
- A person switched off loses their controller.

`Pads::set` brings the program in line with that list:

1. It finds how many slots from the front already match (same person, same kind).
2. Every slot after that is unplugged, last first.
3. The wanted ones are plugged in order. Windows numbers controllers as they are plugged in, so one out of place takes every later one with it.
4. A slot is sent `state` only when its report changed.
5. A `Failed` pad's reason, or the over-four text, becomes `problem`. It is stored for the Plugins page with `plugins::controller_problem` when it changes.

The watching thread also checks, every 150 ms, that the program still runs and that the plugin is still usable (`plugins::controller_usable`). If not, the controllers are dropped and `Game.lost` holds the reason, which `game_status` returns as `problem`.

When a controller is asked for, a player's keys and mouse are never handed to Windows by the host. A player without a controller still plays: their own page makes a controller of their keyboard and mouse (section 4.3).

### 5.3 The kind of controller

Only one mode exists in the code: every controller is the kind the host chose, and each player's page relabels what it holds to that kind (`padAs`). The host is told only that the player holds one.

There is no rumble or any other feedback from the host to a player.

## 6. The overlay and its hot key

The overlay is one component, `GameOverlay.svelte`: a panel that slides in from the left (240 ms, none with reduced motion) while the rest dims. It shows a title, a status sentence, the players (`GamePlayers`), volumes, and buttons. Its content comes from `gameView(host, share, pings)`.

The key is the hot key `gameOverlay` in `lib/hotkeys.svelte.ts`, default `Ctrl+Shift+G`. If the user left it without keys, the default is used, because the overlay is the only way out of the player.

### 6.1 On a player's PC

The overlay is inside the full-screen player. `StreamView.gameKey` toggles it on the key (not on repeats). While it is open the `InputCapture` is torn down, so nothing goes to the host. It shows the game's volume, each other person's voice volume (0 to 2, `setVoiceVolume`), the ping to the host (`watchPings`, every 2 s), "Leave full screen" (`leaveGame`) and "Stop watching".

### 6.2 On the host's PC

The host plays in another program's window, so the key and the panel need the operating system.

**The key** (`overlay.rs`, `game_overlay_arm`): `HostOverlay.start` sets `gameShare.onhost`. When a share begins it invokes `game_overlay_arm` with the keys; when it ends, with `null`. The command parses the bind (`parse`, `virtual_key`) and starts a thread named "overlay key" that calls `RegisterHotKey(None, HOTKEY_ID, mods | MOD_NOREPEAT, key)` with `HOTKEY_ID` = `0x4157` and then runs a message loop. Each `WM_HOTKEY` emits `game-overlay-key` to the main window. `disarm` posts `WM_QUIT` to that thread, which unregisters the key. If the keys change while a share runs, an effect arms the new ones.

Binds `parse` accepts: the modifiers `Ctrl`, `Alt`, `Shift`, `Win`, and one key that is a letter, a digit, `F1` to `F24`, `Num 0` to `Num 9`, `Space`, the arrows, `Tab`, `Enter`, `Home`, `End`, `PageUp`, `PageDown`, `Insert`, `Delete`, or one of `; = , - . / ` [ \ ] '`. Anything else returns an error that tells the user to choose other keys. A combination another program already holds also returns an error.

**The window** (`game_overlay_show`): label `overlay`, the app's page at `index.html?view=overlay`, no decorations, no shadow, transparent, always on top, not in the taskbar, not resizable. It is built once and then shown and hidden. On show it:

1. remembers the foreground window in `BEHIND` (unless that is the overlay itself),
2. takes the monitor that window is on (`MonitorFromWindow`, `GetMonitorInfoW`) and sets its own position and size to that monitor's rectangle,
3. shows itself and takes the focus.

On hide it hides and gives the foreground back to `BEHIND` (`SetForegroundWindow`). A game in exclusive full screen stays above the window; that is a Windows rule noted in the module comment. The key still pauses input then.

**The flow**:

1. The key is pressed. `hostOverlay.toggle()` runs in the main window.
2. `show(true)`: `open` is set, `gameShare.hold(true)` tells everyone `held: true` and invokes `game_hold`, then `game_overlay_show { on: true }`.
3. The overlay window's page (`OverlayWindow.svelte`) emits `game-overlay-act` `{ t: 'ready' }`. The main window answers with `game-overlay-state` (`OverlayState`: `open`, `view`, `keys`) and sends it again whenever what it shows changes.
4. What is pressed in the overlay comes back as `OverlayAct`: `close`, `stop`, `set` (peer, device, on), `move` (peer, onto), `volume` (peer, volume). The main window does it.
5. `show(false)`: the state is sent with `open: false` so the panel slides away, and after `AWAY_MS` = 260 ms `game_overlay_show { on: false }` hides the window.

The overlay window keeps no state of its own. The capability file `capabilities/default.json` lists the web view `overlay` beside `main` and `pop-*`.

In a plain browser (no Tauri) there is no second window: `App.svelte` shows the host's overlay itself and listens for the key on the page.

## 7. The dry-run switch

`dry()` in `game.rs` is true when the environment variable `AW_GAME_DRY` is set and the build is a debug build (`dev_var` in `main.rs` ignores every `AW_` switch in a release build).

In a dry run:

- `inject` hands nothing to Windows. It adds the number of acts to `INJECTED` and prints `game (dry): [...]` with the acts.
- `game_start` with a controller makes `Pads` with `Maker::Dry` and the part name `dry/dry`. No plugin program is started. Each plug, unplug and state adds 1 to `INJECTED`.
- `game_controllers` reports controllers as available even with no plugin.

`game_status().injected` returns the counter, so a test can drive the whole path from a second instance's page to the host's back end and read how much would have been done. Everything before `inject` (parsing, who is let in, focus check, ordering) runs as usual, so with an application chosen the focus rule still applies.

## 8. The tunnel

The tunnel makes a program that listens on one member's PC reachable at `localhost:<port>` on other group members' PCs, without forwarding a port on any router. It belongs to a group, not to a call.

### 8.1 Offering a port (host)

`TunnelWindow.svelte` (the popup `app.popup = { kind: 'tunnel' }`, opened from the group panel) lists what can be shared with the command `listening_ports`:

- `listening_sockets` reads the IPv4 listener tables of Windows (`GetExtendedTcpTable` with `TCP_TABLE_OWNER_PID_LISTENER`, `GetExtendedUdpTable` with `UDP_TABLE_OWNER_PID`).
- A port is left out unless `offerable(port)`: 1024 and above, or 80, and not 3389, 5985, 5986 or 47001.
- A socket is left out when `system_owned`: process id 4, or the image name `svchost.exe` or `Anchor Watch.exe`.
- The same program on the same port with both protocols becomes one row with `Proto::Both`.

The user picks a row, or types a port and chooses TCP, UDP or Both, and may name it (40 characters in the field). `tunnel_offer(group, port, proto, name)` then checks:

1. the port is not 0 and is `offerable`,
2. no system-owned process listens on that port with that protocol (a port nothing listens on yet is fine),
3. this user is a member of the group.

It stores the `Offer` in `TunnelState.offer` and puts a `TunnelOffer { group, port, proto, name }` into this member's presence (`social.set_presence`). There is one offer per PC at a time.

Other members receive the offer with presence. On receipt it is passed through `TunnelOffer::cleaned`: an offer with port 0 or a group that is not a node id is dropped, and the name is cleaned. The page checks it again (`validOffer` in `TunnelWindow`): the group must be the one shown, the port 1 to 65535, the protocol one of three.

`tunnel_stop_offer` clears the offer, closes every member's TCP connections, clears the output channels and takes the offer out of presence. The page calls `tunnel.stopHosting()` first, which closes each guest's link with a goodbye.

### 8.2 Joining (guest)

`Tunnel.join(host, port, proto)` in `rtc.ts`:

1. Leaves any tunnel joined before. A PC is in one tunnel at a time (`TunnelState.joined` is one `Option`).
2. Makes a `Link` of kind `tunnel` in the room `tunnel:<host id>`. Its signaling goes the same way as a call's (see the voice chapter).
3. Creates two data channels on it: `tcp` (`ordered: true`, reliable) and `udp` (`ordered: false`, `maxRetransmits: 0`). These are not negotiated by id; the host receives them in `ondatachannel` and tells them apart by label.
4. Makes a Tauri `Channel` (`out`) for frames from the back end and invokes `tunnel_join { host, port, proto, out }`.

`tunnel_join` tries the host's port number first, then the next ones, 20 candidates in all (`port..port + 20`). If this PC left a tunnel on one of those ports less than a second ago (`LEFT`), that port is waited for first, for up to 600 ms, so leaving and joining again at once gives the same port. A candidate is taken when every wanted protocol binds on `127.0.0.1`. If none does, the error is "No free port near that one here." and the page closes the link with a goodbye. The result is `JoinedTunnel { port, address: "localhost:<port>" }`. The tunnel window copies the address to the clipboard.

The listener is on the loopback address only, so only programs on the guest's own PC can connect to it.

Two threads then serve the local port:

- **TCP**: a non-blocking accept loop (50 ms sleep when idle). Each accepted connection gets the next stream number (from 1), a `Pipe` with a writer thread, an `OPEN` frame to the host, and a reader thread (`pump`). When the reader ends, the stream is removed and a `CLOSE` frame is sent.
- **UDP**: a receive loop (250 ms read timeout). Each local sender address gets a stream number (from 1), kept in `udp_clients`. Each packet goes out as a `DATAGRAM` frame with that number.

### 8.3 Accepting a guest (host)

`Tunnel.take` on the host handles a signal for the room `tunnel:<my id>`:

1. A goodbye drops the guest.
2. A new guest is let in only if `allow(from, room)` holds and the guest is not in `kicked`. `allow` is `app.mayConnect`: this PC offers a tunnel and the sender is a member of the group it was offered to. Otherwise a goodbye is sent back.
3. A `Link` and a Tauri `Channel` are made, and `tunnel_host_attach { peer, out }` is invoked. The back end checks again that an offer exists and that the peer is a member of the offer's group (`social.is_group_member`), then stores the channel in `host_out`.
4. The data channels arrive in `ondatachannel`.

The back end also accepts signals for a tunnel room only from someone who shares a group with this user (`rtc_room_allowed` in `social.rs`).

**Membership changes**: `tunnel::check_guests` runs whenever friends or groups change. A guest who is no longer a member of the offer's group is dropped in the back end, and the event `tunnel-guest-dropped` tells the page, which closes the link with a goodbye (`dropGuest(peer, true)`).

**Kick**: `Tunnel.kick(peer)` adds the peer to `kicked`, closes the link with a goodbye and invokes `tunnel_host_detach`. A kicked guest is refused until the tunnel is shared anew (`stopHosting` clears `kicked`). The set lives in the page only.

**Connection loss**: on either side, the first `failed` state of the peer connection gets one ICE restart (`Link.retry`). A second failure, or a close, drops the guest on the host and leaves the tunnel on the guest, so the local port closes instead of leading nowhere.

### 8.4 Frames

The back end and the page exchange frames. The page passes them over the data channels unchanged.

A frame is one byte of type, four bytes of stream number (big-endian), then the payload.

| Type | Constant | Direction | Payload | Meaning |
|---|---|---|---|---|
| 1 | `OPEN` | guest to host | empty | A TCP connection started on the guest's local port. |
| 2 | `DATA` | both | bytes | Bytes of a TCP connection. At most `CHUNK` = 16 KB per frame as read. |
| 3 | `CLOSE` | both | empty | A TCP connection ended. |
| 4 | `DATAGRAM` | both | one UDP packet | The stream number is the guest's local client. |
| 5 | `CREDIT` | both | a u32 count, big-endian | So many window bytes of this TCP connection were written at this end. |

Frames of type 4 travel on the `udp` channel; everything else on the `tcp` channel (`FramesOut.push`).

### 8.5 Order: one batched call at a time

A TCP connection's bytes must come out exactly as they went in. Two parallel Tauri calls can overtake each other, so `FramesIn` (page) makes one call at a time per direction. While a call is on its way, frames queue. The next call carries as many as fit in `CALL_BYTES` = 1 MB (always at least one), each after four bytes of its length (little-endian). The commands are `tunnel_host_frame` (with the header `x-peer`) and `tunnel_join_frame`. The back end splits the body with `frames` and handles each in order. A length that reaches past the end ends the list.

In the other direction the back end sends each frame on the Tauri `Channel`, and `FramesOut` sends them on the data channel in the order they came.

### 8.6 Flow control: the window and credit

Each TCP connection has, at each end, a `Pipe`:

- a queue of chunks to write to the local program (`tx`), served by a writer thread (`PipeEnd::write_from`),
- a `Flow`: how many bytes this end has sent that the other end has not yet written.

Costs are counted in window bytes: a frame costs its payload length plus `FRAME_COST` = 64, so a flood of tiny frames is held too.

**Sending side** (`pump`): reads up to `CHUNK` from the local program, then calls `Flow::take(n + FRAME_COST)`. `take` waits until the cost fits in `WINDOW` = 1 MB, or the window is empty (so one oversized frame always goes). Only then is the `DATA` frame sent, and only then is more read. So a program that sends faster than the link carries is slowed down by its own socket, as on a network.

**Receiving side** (`Pipe::write`, `write_from`): a `DATA` payload is queued, never written in the command. The writer thread writes it to the local program and counts what it wrote. When `CREDIT_EVERY` = `WINDOW / 4` (256 KB) has been written, or the queue is empty, it sends a `CREDIT` frame with the count. The other end's `Pipe::credited` gives that much back to its `Flow` (`Flow::give`).

**Guards**:

- If more than `MAX_QUEUED_BYTES` = `2 * WINDOW` waits to be written at one end, the other side is not keeping to its window and the connection is closed.
- A write to a local program that stopped reading gives up after `WRITE_TIMEOUT` = 10 s and the connection closes.
- `Flow::close` wakes anyone waiting in `take`.

**In the page** (`FramesOut`): TCP frames wait in order while the `tcp` channel's `bufferedAmount` is at or over `SEND_ROOM` = 2 MB, and drain again on `bufferedamountlow` (`SEND_LOW` = 512 KB) or when the channel opens. The comment gives the reason: the web view throws away what is sent into a full channel. A UDP frame that finds the `udp` channel closed or with `SEND_ROOM` or more buffered is dropped, as on a network.

Because every connection has its own writer thread and its own window, one slow connection does not stall the others.

### 8.7 The host's side of a connection (`host_frame`)

For each frame from a guest, an offer and an attached output channel must exist. The target is `127.0.0.1:<offer.port>`.

- **`OPEN`** (only when the offer includes TCP): an old connection under the same stream number is closed. If the guest already has `MAX_TCP_PER_PEER` = 64 connections, a `CLOSE` is sent back. Otherwise the `Pipe` is stored at once, so data that arrives while connecting waits in order. A thread connects to the target with a 3 s timeout, sets no-delay and the write timeout, checks the guest is still attached, starts the writer thread and runs `pump`. When it ends, the entry is removed (only if it is still this very connection, `host_tcp_remove`) and `CLOSE` is sent.
- **`DATA`**: queued on the stream's pipe.
- **`CREDIT`**: given to the stream's flow.
- **`CLOSE`**: the pipe is removed and closed.
- **`DATAGRAM`** (only when the offer includes UDP): each guest stream number gets its own UDP socket bound to `127.0.0.1:0` and connected to the target, so the game server sees each remote client as a distinct local port. At most `MAX_UDP_PER_PEER` = 256 per guest; beyond that packets for new clients are dropped. A reader thread (`udp_reader`) passes answers back as `DATAGRAM` frames. It wakes every `UDP_CHECK` = 5 s to see whether the socket is still wanted, and gives up after `UDP_IDLE` = 300 s without traffic in either direction. An error on receive (the server is gone) removes the entry so the next packet starts afresh.

The guest's side (`join_frame`) is the mirror: `DATA` and `CREDIT` and `CLOSE` go to the stream's pipe, and a `DATAGRAM` is sent from the local UDP socket to the client address that owns the stream number.

### 8.8 What the tunnel does not carry

- Only the one offered port, to `127.0.0.1` on the host. Nothing else of the host's PC or network.
- Only IPv4 loopback on both ends. A server that listens only on IPv6 is neither listed nor reached.
- No broadcasts or multicast. A game's local network discovery does not find the server; the player connects by address.
- UDP is best effort: no retransmission, no ordering, dropped when the channel is full.
- Ports Windows itself or this app listens on cannot be offered.
- One offer per PC, one joined tunnel per PC.

### 8.9 Commands and events of the tunnel

| Command | Does |
|---|---|
| `listening_ports` | What can be shared: `[{ port, proto, app }]`, sorted by program then port. |
| `tunnel_offer` | Section 8.1. |
| `tunnel_stop_offer` | Stops offering. |
| `tunnel_host_attach` | Stores the output channel for a guest, after the membership check. |
| `tunnel_host_detach` | Forgets a guest and closes their TCP connections. |
| `tunnel_host_frame` | Frames from a guest (raw body, header `x-peer`). |
| `tunnel_join` | Opens the local port and starts its threads. |
| `tunnel_join_frame` | Frames from the host (raw body). |
| `tunnel_leave` | Stops the local port and closes its connections. |
| `tunnel_status` | `{ offering, guests, joined: { host, port, connections } }`. |

Event: `tunnel-guest-dropped` (payload: the peer's id), from the back end to the page.

These commands are plain `#[tauri::command]` functions, except `tunnel_join`, which is `#[tauri::command(async)]` because it may wait for a port just left. The comments in `tunnel.rs` say the frame commands run on the app's main thread, which is why nothing in them waits on a program: connecting and writing are done by threads.

## 9. Games in a call

### 9.1 The part

A game is a plugin part of kind `game` with the role `game.app` (`GamePart` in `manifest.rs`): an id, a name, an optional `about`, a `page` (an `.html` file under `games/`), an optional `glyph` (an `.svg` under `games/`, made safe by the back end before the page shows it), and `most`, how many people can be in it (1 to 64, 16 when not given). A game part takes no settings of the app's.

`gameApps.offered` is every part with the role `game.app` of a plugin that is on. These are the cards of the Games tab.

### 9.2 Starting, joining, leaving

Control messages are JSON text on the `apps` channel. A text over 16384 characters is ignored.

| Message | From | To | Meaning |
|---|---|---|---|
| `{ t: 'on', id, host, part, name, version, players }` | host | everyone with an open `apps` channel | The game as it is now. Sent on every change, and to a person whose channel opens. |
| `{ t: 'off', id }` | host | everyone | The game ended. |
| `{ t: 'join', id }` | someone | the host | Asks to be let in. |
| `{ t: 'leave', id }` | a player | the host | Leaves. |

`gameFrom` checks a host's `on` message: `id` is an integer from 0 to 2^32 - 1; `part` matches `<plugin>/<part>` with each side 3 to 32 characters of lower-case letters, digits and hyphens, starting with a letter; `players` is at most 64 unique strings of at most 128 characters, and the first must be the sender. `name` is cut to 80 characters and `version` to 32. The sender of the message is taken as the host; the `host` field in the message is not trusted.

**Start** (`gameApps.start(part)`): this PC must be in a call and the plugin on. Any game this PC is in is left. A `GameApp` is made with a random 32-bit id, this PC as host and only player, and the plugin's version. This PC enters it and everyone is told.

**Join** (`gameApps.join(host)`): `cannotJoin` must return null. It refuses when this PC does not have the plugin, has it off, has another version (`plugin.version` must equal the game's `version`), or the game is full. Then `join` is sent and `asking` is set. If the host's next `on` message lists this PC, it enters. If no answer comes in 6 s, the user is told the host did not answer.

**The host's answer** (`heard`): a joiner is added when they are in the same call, not already in, and the game has fewer than `most` players. Otherwise the game is said again to them as it is. The host's list is the truth of who is in the game.

**Leave**: a player sends `leave`. A host leaving sends `off`, which ends the game for everyone. A person is in one game at a time.

**Ends by themselves**: once a second (`look`) a PC in a game leaves it when it left the call or when `partOf` no longer finds the plugin on in the same version. When a peer's connection ends (`gone`), a game that peer hosted is removed, and the peer is taken out of a game this PC hosts.

**Version match**: joining compares the plugin's version string. The fingerprint is not compared between PCs; it is used only in the local address of the page.

### 9.3 Packets between players

The app carries the pages' packets and never reads them.

- A page's packet is text or bytes, at most `MOST_PACKET` = 8 MB.
- It is cut into pieces of `PIECE` = 32 KB. Each piece is: one flags byte (bit 0: the last piece; bit 1: the packet is text), the game's id (four bytes, little-endian), then the piece's bytes.
- The `apps` channel keeps order, so pieces need no numbers.
- `send` gives the pieces to `voice.sendApps(peer, pieces)` for each player of the game except this PC, or for one player when the page named one.

`sendApps` takes all of a packet's pieces or none. They wait in `appsWaiting` and go out while the channel's `bufferedAmount` is under `APPS_ROOM` = 1 MB; `pumpApps` runs again on `bufferedamountlow` (`APPS_LOW` = 256 KB). It returns false when the channel is not open or more than `APPS_MOST` = 64 MB would wait for that person.

On receipt (`piece`): pieces from one person are collected in `coming`. Pieces with another game id, or more than 8 MB in all, drop what was collected. A whole packet is delivered only if its game id is the game this PC is in and the sender is in the host's player list. A packet from someone the host has not named yet is kept for up to 5 s (at most 64 such packets) and delivered if the host names them (`playersChanged`). Packets that arrive before the page said `ready` wait in `inbox` (at most 4096).

### 9.4 The closed frame

`GameAppView.svelte` shows the page in an `iframe` over the middle of the window:

- `src` is `gameApps.address`: `http://awgame.localhost/<plugin id>/<fingerprint>/<page>`.
- `sandbox="allow-scripts allow-pointer-lock"`. There is no `allow-same-origin`, so the page has an origin of its own: no storage, no cookies, nothing of the app's page.
- `referrerpolicy="no-referrer"`.
- The app's own content policy (`tauri.conf.json`) has `frame-src awgame: http://awgame.localhost`, so a frame can be on no other address.

"Put away" hides the frame (`visibility: hidden`) and leaves the page running. The game's widget brings it back. The frame is given the keyboard focus when shown, unless the user is typing elsewhere.

**The `awgame` protocol** (`gamepages::response`, registered in `main.rs` with `register_uri_scheme_protocol("awgame", ...)`):

1. Only `GET`. Anything else is 405.
2. A path under `/-pattern/` is the pattern box (another chapter).
3. The path is percent-decoded and split into plugin id, fingerprint and file (`parts`). The file must start with `games/` and pass `aw_plugin::check_path`. Paths with `..`, empty segments or bad escapes are refused.
4. The file's kind must be one of: `html`, `js`, `css`, `json`, `svg`, `png`, `jpg`, `jpeg`, `webp`, `gif`, `woff2`, `wasm`, `ogg`, `wav`, `mp3`, `txt` (`kind`). Others are 404.
5. `plugins::game_file` serves it only when the plugin is installed and active, the fingerprint in the address is the loaded one, and the plugin has a game part. So a page never mixes two versions' files.

Every answer carries:

- `Content-Security-Policy` from `policy()`: `default-src 'none'`; scripts from the `awgame` origin and `'wasm-unsafe-eval'`; styles from the origin and inline; images and media from the origin, `blob:` and `data:`; fonts from the origin; `connect-src` the origin only; workers from the origin and `blob:`; `frame-src 'none'`; `object-src 'none'`; `form-action 'none'`; `base-uri 'none'`.
- `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`, `Access-Control-Allow-Origin: *` (the frame's origin is opaque, so its own font and fetch requests count as cross-origin).

**What a game page can reach**: its own plugin's files under `games/`, WebAssembly and workers made from those files, pointer lock, and `postMessage` to the app's page.

**What it cannot reach**: the network, any other address, the app's page or its Tauri commands, storage of any kind, other frames, forms, plugins' files outside `games/`.

### 9.5 The message interface between app and page

The page talks to the app with `window.parent.postMessage`. The app accepts a message only when its `source` is the frame's window and it is an object with a string `aw` (`fromPage`). The app posts to the frame with the target origin `*`, because an opaque origin cannot be named.

From the page:

| `aw` | Fields | What the app does |
|---|---|---|
| `ready` | `panel` (optional boolean) | Marks the page as listening, answers with `hello`, then delivers what waited in `inbox`. `panel: true` asks to be shown as a panel of the app's (its colors, see-through under a pattern). Accepted once. |
| `send` | `data` (string or `ArrayBuffer`), `to` (optional person id) | Sends a packet to one player or to all others. |
| `status` | `text` | Shown in the frame's top line and the widget, cut to 80 characters. |
| `store` | `value` (anything JSON) | Kept in the web view's storage under `aw.games.store`, per game part, at most `MOST_STORE` = 64 KB of JSON text. Handed back in the next `hello`. |
| `files` | `id` | Lists the kept files. |
| `write` | `id`, `name`, `data` (`ArrayBuffer`) | Keeps a file. |
| `read` | `id`, `name`, `from`, `len` (optional) | Reads a file, or part of it. |
| `remove` | `id`, `name` | Deletes a file. |
| `show` | `id`, `name` | Opens Explorer with the file selected. |

Everything but `ready` is ignored until `ready` was handled.

To the page:

| `aw` | Fields | When |
|---|---|---|
| `hello` | `api: 1`, `me { id, name }`, `host`, `players [{ id, name }]`, `theme { dark, backdrop, vars }`, `fonts` (the system's font names), `store` | In answer to `ready`. |
| `players` | `players` | The host's list changed. |
| `packet` | `from`, `data` | A packet from another player. |
| `theme` | `theme` | The app's theme changed (watched with a `MutationObserver`, sent 100 ms after the last change). |
| `drop` | `files [{ name, data }]`, `x`, `y` | The user dropped files on the frame. |
| `kept` | `id`, and `files` or `data` or `error` | The answer to a file request, with the `id` the request carried. |

The theme's `vars` are the CSS variables named in `THEME_VARS` (colors, borders, radii, spacing, font sizes and the font), plus `VEIL_VARS` when the page is a panel under a pattern.

**Dropped files** (`GameAppView`, `gameApps.dropped`): the app hears every drop on its window (`onDragDropEvent`). A drop whose place is inside the frame, while the game is shown and neither the Studio nor a popup is open, is handed on: up to 20 files, each read with `game_file_dropped`. That command serves only a path the user really dropped (`dropped::chosen`) and at most `MOST_DROPPED` = 64 MB. The answer goes to the page only if it is still the same game.

### 9.6 Files a game keeps

A page has no storage, so it asks the app to keep files. They are in `game-files/<plugin id>/<game id>/` beside the plugins folder in the app's data folder (`plugins::game_files_dir`: the parent of the plugins directory). The folder is given only for a game part of a plugin that is on and usable.

- The page names a file; the app decides where it is. A name is letters, digits, spaces, `-` and `_`, 1 to 60 characters, and none of the Windows device names (`kept_name`).
- On disk a file is `<name>.awsave` (`END`). A name that ends in `.awi` (`IMAGE`) is kept under that name as it is.
- One file is at most `MOST_FILE` = 256 MB. One game keeps at most `MOST_FILES` = 50,000 files. There is no limit on their total size.
- A write goes to `<file>.part` first and is then renamed, so a failed write leaves the old file whole.
- Lists are sorted newest first: `KeptFile { name, size, at }` with `at` in milliseconds since 1970.

| Command | Arguments | Returns |
|---|---|---|
| `game_files` | `part` | The list. |
| `game_file_write` | raw body, headers `part` and `name` (percent-encoded) | The list. |
| `game_file_read` | `part`, `name`, `from`, `len` | The bytes. |
| `game_file_remove` | `part`, `name` | The list. |
| `game_file_show` | `part`, `name` | Nothing; opens `explorer.exe /select,`. |
| `game_file_dropped` | `path` | The bytes of a dropped file. |

The page never names the game: `gameApps.kept` always passes the `part` of the game this PC is in.

## 10. Recognizing games (`games.rs`)

`games::is_game(exe, path, known)` says whether a program is a game. It is used by the window list in `host.rs`, which marks each window with `game` for the Studio's Game source. The game share window does not use it; its Applications tab lists every open window.

Any one of three signs is enough:

1. The file is named as Unreal Engine names a shipped game: it ends in `-win64-shipping.exe` or `-wingdk-shipping.exe`.
2. Windows took it for a game: its full path is in `HKCU\System\GameConfigStore\Children\*\MatchedExeFullPath` (`known_to_windows`, at most `MOST_KNOWN` = 2000 entries).
3. Its path contains a folder a game shop installs into (`SHOP_FOLDERS`): `\steamapps\common\` (Steam), `\epic games\` (Epic), `\xboxgames\` (Xbox), `\gog galaxy\games\` and `\gog games\` (GOG), `\ea games\` and `\origin games\` (EA), `\ubisoft game launchers\games\` (Ubisoft), `\riot games\` (Riot).

A path that contains one of `NOT_GAMES` is never a game: the shops' own launchers and shared runtime folders.

## 11. The widgets

`WidgetLayer.svelte` floats the call's widgets over the top of the chat or the call's stage. It shows, in this order: the game shares (this PC's first, then others'), the plugins' games (this PC's own first, then the one it is in, then the rest), the tunnel's widget, then the plugin shares' widgets. The first three kinds are the app's own and are not dragged. Each kind can be made smaller as a group; the keys are `GAME_WIDGET` = `'game'`, `GAME_APP_WIDGET` = `'game-app'` and `TUNNEL_WIDGET` = `'tunnel'` in `shares.isSmall` and `shares.fold`. Smaller widgets become tabs on one line at the top.

`WidgetFrame.svelte` is the box every widget uses: a head (glyph or picture, title, note, the button that makes it smaller), then the layout's body, drawn element by element with `WidgetNode.svelte`. The app's own widgets give it a `WidgetBundle` written in the component, the same structure a plugin's widget layout has. `WidgetView.svelte` is the same frame around a plugin share's layout and is not specific to this chapter.

| Widget | Shown when | Shows | Actions |
|---|---|---|---|
| `GameShareWidget` | This PC hosts a game share, or someone in the call does (`gameShare.mine`, `gameShare.theirs`). | The title and status sentence from `gameView`; the players in the host's order with their controller number, ping and input glyphs (`GamePlayers`). In the tab: "N of M playing". | Host only: switch each input, drag a row to reorder (`gameShare.move`), "Stop game share" or "Stop remote desktop". Everyone else sees the same and can press nothing. |
| `GameAppWidget` | A plugin's game runs in the call (`gameApps.games`). | The game's name, whose it is, the page's status, who is in it. In the tab: "N in it". | Outside: Join, or the reason it cannot be joined. Inside: Open or Put away, Leave. Host: End game. |
| `TunnelWidget` | This PC offers a tunnel (`app.me.tunnel`) or has joined one. | Host: protocol, port, group, each guest with ping. Guest: whose tunnel, the address to connect to, ping to the host. | Host: kick a guest, Stop sharing. Guest: Leave. |

Pings are the nominated ICE candidate pair's `currentRoundTripTime` (`roundTrip` in `rtc.ts`), asked every 2 s. On the host's PC the game share widget shows each player's ping; on a player's PC only their own row shows the ping to the host.

`GamePlayers` shows a crossed-out glyph for an input that is off. For the host each glyph is a button. With `single`, every row is numbered 1.

The status sentences come from `gameView` and are, for the host: input paused while the overlay is open; the application is minimized; it runs as administrator; it is not in front; controls only; remote desktop; or what was asked for. For a player: input is off; the host paused input; the application is minimized; it runs as administrator on the host's PC; the game is not in front on the host's PC; or input is on and what the host asked for.

## 12. Limits and constants

### Game share

| Name | Where | Value |
|---|---|---|
| `MOST_EVENTS` | `game.rs`, `gameInput.ts` | 16 presses in a packet |
| `MOST_MOVE` | `game.rs` | 8000 counts in one packet |
| `QUIET` | `game.rs` | 700 ms without a packet releases what a person holds |
| `FIND_EVERY` | `game.rs` | 1 s between searches for the window, and between screen lookups |
| watch loop | `game.rs` (`watch`) | 150 ms |
| `MOST_PADS` | `game.rs` | 4 controllers |
| `MARK` | `game.rs` | `0x4157_4753` in `dwExtraInfo` |
| order kept | `game_order` | 64 people |
| screens | `game_start` | 1 to 8 (`studio::MAX_CHANNELS`) |
| `MOVE_GAP_MS` | `gameInput.ts` | 4 ms between movement packets |
| `BEAT_MS` | `gameInput.ts` | 100 ms beat |
| `PAD_MS` | `gameInput.ts` | 4 ms controller reading |
| `INPUT_WAITING` | `rtc.ts` | 32 packets per person waiting for a call |
| `GAME_CHANNEL`, `INPUT_CHANNEL`, `APPS_CHANNEL` | `rtc.ts` | 8, 9, 10 |
| `GAME_HEIGHTS`, `GAME_RATES`, `GAME_BITRATE` | `gameShare.svelte.ts` | 720/1080/1440/2160; 30/60/120; 1000 to 50000 step 500 |
| look timer | `gameShare.svelte.ts` | 1000 ms |
| wait after stopping a share | `gameShare.svelte.ts` (`start`) | 400 ms |
| `HOTKEY_ID` | `overlay.rs` | `0x4157` |
| `AWAY_MS` | `gameOverlayHost.svelte.ts` | 260 ms |
| `EXIT` | `controller.rs` | 2 s for the controller program to quit |

### Tunnel

| Name | Where | Value |
|---|---|---|
| `CHUNK` | `tunnel.rs` | 16 KB read at a time |
| `WINDOW` | `tunnel.rs` | 1 MB per connection |
| `FRAME_COST` | `tunnel.rs` | 64 window bytes per frame |
| `CREDIT_EVERY` | `tunnel.rs` | 256 KB (`WINDOW / 4`) |
| `MAX_QUEUED_BYTES` | `tunnel.rs` | 2 MB (`2 * WINDOW`) |
| `MAX_TCP_PER_PEER` | `tunnel.rs` | 64 |
| `MAX_UDP_PER_PEER` | `tunnel.rs` | 256 |
| `UDP_IDLE` | `tunnel.rs` | 300 s |
| `UDP_CHECK` | `tunnel.rs` | 5 s |
| `WRITE_TIMEOUT` | `tunnel.rs` | 10 s |
| connect timeout | `host_frame` | 3 s |
| local port candidates | `tunnel_join` | 20 |
| wait for a port just left | `tunnel_join` | up to 600 ms, if left less than 1 s ago |
| UDP buffer | `tunnel.rs` | 65536 bytes |
| `SEND_ROOM`, `SEND_LOW` | `rtc.ts` | 2 MB, 512 KB |
| `CALL_BYTES` | `rtc.ts` | 1 MB per call to the back end |

### Games in a call

| Name | Where | Value |
|---|---|---|
| `MOST_PACKET` | `gameApps.svelte.ts` | 8 MB |
| `PIECE` | `gameApps.svelte.ts` | 32 KB |
| `MOST_STORE` | `gameApps.svelte.ts` | 64 KB of JSON text |
| control text | `heard` | 16384 characters |
| join wait | `join` | 6000 ms |
| early packets | `piece` | 64 packets, 5 s |
| inbox | `deliver` | 4096 packets |
| dropped files | `dropped` | 20 per drop |
| `APPS_ROOM`, `APPS_LOW`, `APPS_MOST` | `rtc.ts` | 1 MB, 256 KB, 64 MB |
| `MOST_FILE` | `gamepages.rs` | 256 MB |
| `MOST_FILES` | `gamepages.rs` | 50,000 |
| `MOST_DROPPED` | `gamepages.rs` | 64 MB |
| name length | `kept_name` | 60 characters |
| `most` | `manifest.rs` | 1 to 64, default 16 |
| `MOST_KNOWN` | `games.rs` | 2000 registry entries |

## 13. What the tests cover

All tests in this area are Rust unit tests in the modules themselves. There are no page-side test files in the repository for `gameInput.ts`, `gameShare.svelte.ts`, `gameApps.svelte.ts` or the tunnel classes in `rtc.ts`. `TESTING.md` (two-PC testing) has manual steps for them: step 9 (game share, controllers, remote desktop, controls only), step 10 (the tunnel) and step 11 (a game in a call).

| Module | Test | What it shows |
|---|---|---|
| `game.rs` | `a_packet_is_read_whole_or_not_at_all` | The packet layout; every kind of malformed packet is rejected; the controller's buttons are masked. |
| | `a_call_carries_packets_in_order_and_stops_at_one_cut_short` | The batched body of `game_input`. |
| | `what_a_lost_packet_carried_is_made_up_by_the_next` | Lost, late and repeated packets. |
| | `a_key_two_people_hold_stays_down_until_both_let_go` | Shared holds and key repeat. |
| | `what_someone_holds_is_let_go_when_they_stop` | Release on switch-off, quiet, new run, and release of everything. |
| | `a_count_that_jumps_is_not_a_move` | `MOST_MOVE` and wrapping totals. |
| | `keys_and_buttons_become_the_inputs_windows_takes` | The `INPUT` structures for keys, moves, wheel and buttons. |
| | `remote_desktop_points_at_places_and_passes_the_windows_keys` | Windows keys and pointing only in a remote desktop; `within`, `of_desktop`, `placed`; `screen_rects` on the test PC. |
| | `the_keyboard_and_the_mouse_are_switched_on_each_by_itself` | `Allow::takes`. |
| | `each_person_switched_on_is_a_controller_of_the_kind_asked_for_in_the_hosts_order` | `wanted_pads`: order, rest when not live or quiet, single controller, switch-off. |
| | `controllers_out_of_order_are_made_again_in_order`, `controllers_are_made_told_and_taken_away_as_few_times_as_it_takes` | `Pads::set` with `Maker::Dry`, the limit of four, `together`. |
| | `windows_takes_what_is_sent` (ignored by default) | The one test that calls `SendInput`: presses and releases F24. |
| `overlay.rs` | `binds_are_read_as_windows_takes_them` | `parse` of key binds. |
| `tunnel.rs` | `frames_round_trip`, `a_call_from_the_page_is_its_frames_in_order` | Framing and the batched call body. |
| | `a_connection_reads_no_further_ahead_than_its_window` | `Flow`: waiting, credit, close. |
| | `what_is_written_is_credited_and_too_much_queued_closes` | `Pipe` over a real loopback socket: credit, and closing past `MAX_QUEUED_BYTES`. |
| | `only_a_games_port_can_be_offered` | `offerable`, `system_owned`. |
| | `an_offer_from_a_member_is_read_carefully` | `TunnelOffer` defaults and `cleaned`. |
| `gamepages.rs` | `only_files_under_games_are_named`, `only_kinds_a_page_uses_are_served` | Path and file kind checks. |
| | `the_policy_lets_in_only_the_page_s_own_address` | The content policy. |
| | `a_kept_file_s_name_is_plain` | `kept_name`, `page_name`. |
| `games.rs` | `games_are_told_by_where_they_are_and_what_they_are_called`, `windows_own_list_is_read_without_failing` | `is_game`, the registry read. |
| `controller.rs` | `messages_read_as_the_format_says` | The JSON of `plug`, `state`, `failed`, `ready`. |
| `social.rs` | (in its room test) | `rtc_room_allowed` for `tunnel:` rooms. |

Not covered by any test in the repository: `take_input` and the focus check as a whole, `keep_inside`, the watching thread, the overlay window and `RegisterHotKey`, `host_frame` and `join_frame` end to end, the UDP paths, `check_guests`, the `awgame` response as a whole, the kept-file commands on disk, and everything in the page (capture, translation, pacing, the data channels, membership of games, piece assembly).

## 14. Known gaps between the code and other documents

These are listed so a developer does not rely on text that the code does not back.

- `reference.md` says that with controllers asked for only a person "who holds a controller" is a controller on the host's PC and that a player's "keyboard and mouse stay theirs". In the code everyone switched on is a controller from the moment they are switched on, and a player without a controller plays with keyboard and mouse made into a controller (`KeysAsPad`) while the pointer is locked.
- `reference.md` says a player leaves full screen by holding Esc and that "Everyone plays as one controller" is in the widget. In the code the player is left only from the overlay, and the switch is "Emulate single controller" in the game share window.
