# Anchor Watch UI sizes

Every size and look in the interface comes from a preset in `apps/desktop/src/app.css`.
A stylesheet names the preset; it does not type the value. All lengths are **px**.

## The presets

### Spacing

Everything is built on one step of 9px: a box sits one step inside the box around it, so
a button straight in a panel sits two steps in.

| Preset | Value | Used for |
|---|---|---|
| `--step` | 9 | The distance from a box to the box inside it; gaps between parts of one panel. Two and three steps are written `calc(2 * var(--step))` (18) and `calc(3 * var(--step))` (27) |
| `--pad-1` | 8 | Padding of a box with a border, so its content is one step from its edge (a step less the border) |
| `--pad-2` | 17 | The same, two steps from the edge |
| `--gap` | 8 | Between panels; also the plain 8 gaps inside them |
| `--btn-gap` | 6 | Between buttons side by side; the small vertical padding of rows and fields |
| `--gap-sm` | 4 | Between an icon and its text, between lines that belong together |
| `--gap-xs` | 2 | The smallest gap |
| `--ctl-h` | 36 | A button's or a field's height, a square button's side |

### Corners

| Preset | Value | Used for |
|---|---|---|
| `--r-lg` | 24 | Panels, windows, dialogs |
| `--r-md` | 15 | Sub panels: the text box, group icons, polls, sound buttons, menus |
| `--r-sm` | 6 | Buttons, fields, list rows |
| `--r-xs` | 4 | Small marks inside those: tags, thumbnails, dividers |
| `--r-pill` | 999 | Fully round ends: badges, the switch, chips, waveform bars, the scrollbar thumb |

Circles (profile pictures, status bubbles, knobs) are `50%`.

### Lines

| Preset | Value | Used for |
|---|---|---|
| `--border-w` | 1 | Every box's border |
| `--border-w-2` | 2 | Rings round what is picked or speaking, drop outlines, the focus ring, the reply curve |
| `--rule-w` | 4 | Dividers (`hr`), the tray's top line, the bracket under grouped streams |

### Text

| Preset | Value | Used for |
|---|---|---|
| `--fs-lg` | 20 | Names, titles, headings |
| `--fs-sm` | 14 | Everything else |
| `--fs-xs` | 12 | Small notes, tags, captions |
| `--fs-group` | 24 | A group's initials |
| `--fw-bold` | 600 | Every bold weight (regular text is 400) |
| `--font` | Segoe UI Variable Text | All text |
| `--font-mono` | ui-monospace, Cascadia Mono, Consolas | Codes, keys, addresses |

Body line height is 1.45.

### Layers, shadow and dimming

| Preset | Value | Used for |
|---|---|---|
| `--shadow` | 0 0 `--shadow-blur` `--scrim` | The one shadow, even on every side, under anything that floats |
| `--shadow-blur` | 50 | How far the shadow spreads |
| `--scrim` | `--scrim-color` (black) at `--scrim-strength` (67%) | Behind dialogs; under labels and buttons drawn over a picture or a video; the shadow's color |
| `--scrim-light` | black at 27% (`#0004`) | Behind a panel that opens beside what it belongs to |
| `--scrim-heavy` | black at 80% (`#000d`) | Behind a picture shown full size; the foot of the full-screen stream bar |
| `--on-picture` | white | Words and icons over a picture or a video, in every theme |
| `--dim` | 0.5 | The opacity of anything disabled, switched off or being dragged |

Colors are the `--c-…` presets only. The level meters run foam, gold, love.

## Nothing of the browser's or Windows' own

Every control is the app's own, drawn from the presets. This holds for the app and for
every plugin's page, from the first draft.

| Rule | What to use |
|---|---|
| No hover popups: no `title` attribute on any element | Say it in the interface (a label, a line of text). A control with only an icon gets an `aria-label`, which shows nothing. The one `title` left is on a frame (`iframe`), where it names the frame for a screen reader and shows no popup |
| No `<select>` | `components/Select.svelte`: a `.field` button and the app's own list |
| No browser dialogs (`alert`, `confirm`, `prompt`) | The app's own windows and popups; a delete asks in a popup |
| No default checkbox, radio, range, date or file input as drawn by the browser | A switch (`.toggle`), the app's sliders (`Level.svelte`, `Fader.svelte`), a button that opens the file picker |
| No `<input type="color">` | `components/ColorField.svelte`: a swatch button and the app's own panel (a saturation and brightness square, a hue slider, a hex field, and a pipette that picks from anywhere on the screen) |
| No default scroll bar | The app's scroll bar, which sits in the edge padding that is already there and adds no width |
| No default focus ring or selection color | `:focus-visible` and `::selection` in `app.css` |
| No browser right-click menu on the app's parts | `Menu.svelte` |

## What is deliberately not a preset

These were checked in the audit of 2026-12-07 and left as typed values.

| What | Why |
|---|---|
| Plain black behind video (`#000`) | Right in every theme |
| Corners of 1 to 2 on slider tracks, meters and canvas handles | Sized to the bar they round |
| Negative offsets (-0.5 to -10) | They centre a knob or a handle on its track, or overlap two parts |
| 1 gaps between list rows and 1 padding on tiny labels | Hairlines |
| The group icons' offsets (`App.svelte` rail margin, `GroupRail.svelte`) | Built round the 4 each icon has around it |
| Offsets tied to another part's size (voice members under the channel icon, the reply line from the middle of a picture, room for an icon beside text) | They follow that part, not the scale |
| Large one-off room: 56 above the full-screen stream bar, 48 round a full-size picture, 150 / 120 to place a side panel | Layout, not spacing |
| Glyph sizes (emoji and initials at 20 to 30, the sound tile's scaling sizes) | They are pictures, not text |
| Smaller control heights (34, 32, 30, 28) | Not decided yet |
| Line heights, `z-index` values, animation times | Not part of the scale |
| The pulse of a loading placeholder (opacity 0.4) | An animation, not a dimmed state |

## How the raw values were mapped (2026-12-07)

| Was | Became |
|---|---|
| 2, 4 | `--gap-xs`, `--gap-sm` (no change) |
| 3 | `--gap-sm` (4) |
| 5, 6, 7 | `--btn-gap` (6) |
| 8 | `--gap`, or `--pad-1` as padding in a bordered box |
| 9, 10, 12 | one step (9), or `--pad-1` as padding in a bordered box |
| 14, 16, 18, 20, 22 | two steps (18), or `--pad-2` as padding in a bordered box |
| 24, 26, 30 | three steps (27) |
| Text 11, 13 | `--fs-xs` (12) |
| Text 15, 16 | `--fs-sm` (14) |
| Text 18 | `--fs-lg` (20) |
| Weights 500, 700 | `--fw-bold` (600) |
| Opacity 0.4 to 0.6 | `--dim` (0.5) |
| Eleven different shadows | `--shadow` |
| Black at 40% to 80% | `--scrim`; under 40% `--scrim-light`; over 80% `--scrim-heavy` |
| Corners 10, and 3 on waveform bars | `--r-pill` |
| White text, the meters' green and orange, the pop-out window's own greys and red | `--on-picture`, `--c-foam`, `--c-gold`, `--c-subtle`, `--c-love` |

The theme editor (Settings → System → Theme) changes the colors, `--border`, `--border-w`,
the three main radii, `--step`, `--gap`, `--btn-gap`, the two main text sizes, the font,
and the shade and shadow (`--scrim-color`, `--scrim-strength`, `--shadow-blur`). The other
presets added on 2026-12-07 are not in the editor.

## Sizes by area (measured 2026-12-07)

Read from the stylesheets after the preset pass, with each preset shown as its default
value. Padding is as written: a box with a border has 1 more between its edge and its
content. Icon sizes come from the markup.

### Window (`App.svelte`, `TitleBar.svelte`)

| Part | Size |
|---|---|
| Title bar | 32 tall; padding 0 9; close / minimise / maximise bubbles 14 × 14, 9 apart |
| Main area padding | 9 top, 8 right, 8 bottom, 8 left |
| Columns | group icons 70 · channels 410 (never under 240) · gap 8 · chat at least 320 · gap 8 · members 330 (never under 240; 56 with only pictures) |
| Studio open | the group icons close; the left panel is 494 (never under 310); the middle never under 480 |
| Members show only pictures | when the window is under 1100 wide, or the column is dragged under 148 |
| Channel panel | 4 from the group icons |
| Call panel | 8 below the channel panel |
| Right column | 8 between the member list and the Studio panel |
| Empty-chat logo | 80; 9 above its line of text |
| Notices (`Notices.svelte`) | pills (`--r-pill`), centered, 27 from the bottom, 8 apart, three at most; 36 tall at least, 17 to the sides, text `--fs-sm`; at most 720 wide (90% of the window). A failure is filled with `--c-love`, text `--c-text`, and ends in an 18 close button (icon 18) 8 from the pill's end; anything else is `--c-overlay` with the border and goes by itself. In the top layer, over lists and menus |
| Incoming call banner | 44 from the top; padding 8 8 8 17; gap 6; corners `--r-md` |

### Group icons (`GroupRail.svelte`)

| Part | Size |
|---|---|
| Rail | 64 wide in a 70 column, 6 in from the column's left; 9 padding at the bottom |
| Your profile picture | 58 |
| Divider under it | 56 wide, 4 tall, 9 above and 5 below |
| Group icon | 64 × 64 (4 padding inside, so the tile is 56 × 56); 1 apart; corners `--r-md` + 4 |
| Tile | corners `--r-md`; initials at `--fs-lg` |
| Unread notch | 4 × 18 at the icon's left edge |
| + icon | 30 |

### Channel panel (`ChannelPanel.svelte`)

| Part | Size |
|---|---|
| Panel | padding 17; corners `--r-lg` |
| Group name | `--fs-group` (24); 6 below |
| Tool buttons | 4 across, 6 apart, 32 tall, icons 24 (tunnel 36), corners `--r-sm` |
| Channel rows | at least 36 tall; padding 0 8 0 4; 6 apart; 8 between parts; icons 22; corners `--r-sm` |
| Rename field in a row | at least 30 tall |
| Delete confirm | 9 left of it; its buttons at least 28 tall, padding 0 9 |
| Unread badge | at least 20 wide, padding 0 6, a pill |
| People in a voice channel | pictures 32; 6 apart; 8 to the name; indented 18; mute / deafen icons 14 |
| A person's volume slider | 84 wide |
| On-air dot | 9 × 9, 15 left of the row |

### Call panel (`CallWidget.svelte`)

| Part | Size |
|---|---|
| Panel | padding 17; corners `--r-lg` |
| Top buttons (leave, camera, screen, game, sound board) | 5 across, 6 apart, 40 tall, icons 26, corners `--r-sm` |
| Divider | 4 tall, 9 above and below |
| Signal box | 34 × 34, corners `--r-sm` |
| Where you are (two lines) | padding 0 4 |
| Mute / deafen / settings | 34 × 34, icons 20, corners `--r-sm`, 6 apart |

### Chat (`ChatView.svelte`, `Composer.svelte`, `Attachment.svelte`, `FileItem.svelte`, `Waveform.svelte`)

| Part | Size |
|---|---|
| Chat panel | corners `--r-lg` |
| Message list | padding 8 18 9 |
| Profile pictures | 38 |
| Picture column to text | 9 |
| New block of messages | 18 above |
| Each message | padding 1 4; corners `--r-sm` |
| Name to time | 8 |
| Reply line | 2 wide; starts 4 below the first picture (or 10 down its row) |
| Quoted reply | margin 8 0 2, from the middle of the picture; curve 26 × 10 |
| Text box area | padding 0 8 8 |
| Text box | at least 54 tall; padding 8; corners `--r-md`; 9 between its parts; text grows to 160 |
| Attach / send / stop buttons | 36 × 36; icons 24 (attach, send, stickers), 20 (stop, mic), 22 (X) |
| Attached file chips | 64 tall, at most 220 wide, 6 apart |
| Reply strip over the text box | padding 4 9; 6 below |
| Attach menu | 250 wide; padding 8; items at least 38 tall, 6 apart, padding 0 8, icons 20 to 22 |
| Sticker menu | 340 wide; 4 across, 6 apart |
| Waveform bars | 3 wide, 2 apart, round ends |
| Picture in a message | at most 440 wide and 320 tall (a small one 216); corners `--r-md` |
| Full-size picture | 48 around it; its buttons 16 from the top and right |
| File, poll, voice memo boxes | at most 440 wide; padding 8 (memo 8 17 8 8); corners `--r-md` |
| Memo play button | 34 × 34, icon 18, corners `--r-sm` |
| Poll options | 6 apart; padding 6 8; circle 18; meter 4 tall |
| Drop outline | 8 in from the panel; 2 dashed; corners `--r-md` |
| Send File window | 620 wide (90%), 400 tall; upload icon 96 |
| Create Poll window | 620 wide (90%); padding 22 8 8; 9 between parts; options at least 40 tall |
| API key popup | at most 460 wide; padding 17 26; text `--fs-lg` |

### Members (`MemberList.svelte`)

| Part | Size |
|---|---|
| Panel | padding 4; corners `--r-lg` |
| Profile pictures | 38 |
| Rows | padding 4; 1 apart; 18 between picture and name; names `--fs-lg`; round ends |
| Dividers between online / away / offline | 4 tall, margin 4 |

### Profile menu and cards (`ProfileMenu.svelte`, `FriendCard.svelte`, `MemberCard.svelte`)

| Part | Size |
|---|---|
| Menu | 380 wide; padding 8; 9 between parts; 16 from the bottom; its picture (58) sits exactly on the rail's |
| Picture to name | 18 |
| Mute / deafen / settings | 42 × 42, icons 24, 6 apart |
| Friends / chats switch | padding 8; buttons 46 tall, icons 26, 6 apart; corners `--r-md` |
| Friend list | padding 4; rows padding 4, 1 apart; pictures 56; 18 between picture and name |
| Add a friend | 6 between parts; 9 under it |
| Card | 300 × 470; padding 26 17 17; 6 between parts; picture 110; back arrow 34, 18 from the corner |
| Card from the member list | 16 left of the list, level with the member clicked |

### Clip browser (`ClipBrowser.svelte`)

| Part | Size |
|---|---|
| Window | 1040 × 700 (at most 94% × 90%); corners `--r-lg` |
| Tabs | 220 wide; padding 17; tabs at least 36 tall, padding 0 8, 6 apart, corners `--r-sm` |
| Content | padding 18 27; 18 below the header |
| Clips | at least 220 wide, 18 apart; picture corners `--r-md`; length label 6 from the corner |
| Clip buttons | 32 × 32, icons 18, 6 apart |
| Player | 9 between the video and its bar |

### Share picker (`SourcePicker.svelte`)

| Part | Size |
|---|---|
| Window | 940 × 680 (at most 94% × 90%); the camera chooser 720 wide; corners `--r-lg` |
| Header | padding 17 17 0; tabs 36 tall, padding 0 17, 6 apart, corners `--r-sm` |
| Content | padding 18 17; headings 4 above and 9 below, 18 above a second one |
| Source cards | at least 200 wide, 18 apart; padding 8; corners `--r-md`; picture corners `--r-sm`; tick 24 circle, 6 from the corner |
| Server card (RTMP / SRT) | padding 8; 6 between rows; copy buttons 28 × 28, icons 16; address text `--fs-xs` |
| Chosen row | at least 88 tall; padding 9 17; 4 line above; thumbnails 112 × 63, 9 apart; names `--fs-xs` |
| Quality and fps switches | buttons 30 tall, padding 0 8, 2 apart, in a box with 2 padding |
| Footer | padding 9 17 17; 9 between parts |

### Settings (`SettingsWindow.svelte`, `EncodeFields.svelte`, `VideoPage.svelte`)

| Part | Size |
|---|---|
| Window | 920 × 680 (at most 94% × 90%); corners `--r-lg` |
| Tabs | 210 wide; padding 17; tabs padding 8, 2 apart; parts under a tab padding 6 9 6 8, behind a 2 line |
| Content | padding 18 27 27; 9 between parts; headings `--fs-lg` with 9 above and 2 below |
| Profile header | 120 tall, out to the page's edges; the picture (110) sits 65 up onto it; 18 to the name |
| Switch with its words | 9 between them; a list of switches 8 apart |
| Debug row (Privacy) | 9 above; buttons padding 6, icons 28 |
| Video tracks | columns 62, name, source, 170, 32; 8 apart |
| Output encoder | two columns 9 apart; encoder settings indented 9 behind a 2 line |
| On/off switch | 34 × 20, knob 14 |
| Volume slider | 20 tall; track 4; knob 14 |

### Sounds (`SoundBoard.svelte`, `SoundGrid.svelte`, `SoundDock.svelte`)

| Part | Size |
|---|---|
| Sound board page | 9 between parts |
| Sound tiles (page) | at least 96 wide, 9 apart; padding 8 6 8; icon 40 at 28; corners `--r-md` |
| Sound rows | at least 48 tall; padding 4 8 4 4; 6 apart; 9 between parts; icon 40 × 40; name 130 wide |
| Copy button | 36 × 36 |
| Sound grid (in a call) | tiles at least 58 wide, 9 apart, padding 4; names `--fs-xs` |
| Sound board popup | 420 wide; 24 from the left and the bottom; padding 8 (17 while editing); corners `--r-lg` |
| Play notices | pills, padding 6 9, 6 apart; 60 from the right, 72 from the bottom |

### Voice stage (`VoiceStage.svelte`)

| Part | Size |
|---|---|
| Stage | corners `--r-lg` |
| Join row | padding 9 18; 18 between parts |
| Watched streams | padding 8; 9 apart |
| Streams on offer | padding 18 6; rows 18 apart, 18 in from the sides; thumbnails 12 apart; streamers 28 apart in the strip |
| Bracket under one person's streams | 4 line, 36 tall, 14 clear of the previews at the sides and under them |
| Your own streams' row | padding 0 20 18; each at most 240 wide |
| Thumbnails | corners `--r-lg` |

### Studio (`StudioView.svelte`, `StudioLauncher.svelte`, `LiveChat.svelte`)

| Part | Size |
|---|---|
| Studio panel (under the members) | padding 17 (8 0 with only pictures); corners `--r-lg` |
| Its buttons | 6 apart; live icon and Clip 36 × 36; the round buttons 38 |
| Program | corners `--r-lg`; 18 around the picture; top row 26 tall |
| Preview / program switch | buttons at least 26 wide, 22 tall, padding 0 6 |
| Deck | 8 below the program; three boxes (1 : 1.3 : 1.3), 8 apart, corners `--r-lg` |
| Box headers | at least 34 tall; padding 8 8 4 17 |
| Scene and source rows | scenes at least 36 tall, sources 32; 2 apart; list padding 0 8 8 |
| Mixer strips | columns 26 and the rest, 6 apart; padding 2 4 4 |
| Live chat | header padding 18 18 9; list padding 9 18; messages padding 4 6; text bar padding 9; service chips are pills, padding 2 9 |

### Shared parts and popups (`app.css`, `Popover.svelte`, `Menu.svelte`)

| Part | Size |
|---|---|
| Buttons (`.btn`) | at least 36 tall; padding 0 17; 8 between icon and text; corners `--r-sm` |
| Fields (`.field`) | at least 36 tall; padding 6 8; corners `--r-sm` |
| Dropdown (`Select.svelte`) | The closed button is a `.field`; the list sits 4 below it (above when there is no room), padding 8; options padding 6 9; at most 320 tall; corners `--r-md` |
| Downloads from this PC (`chat/Uploads.svelte`) | Rows `--step` apart and `--step` under the file's row; in a row the person's picture at 24, `--step`, then a column: the bar (4 tall, `--r-pill`, `--c-hl-med` filled with `--c-foam`, `--c-muted` when paused), 4, the figures in `--fs-xs` muted; at the end of the row an X (18 in a round 18 × 18 button, `--c-muted`, `--c-love` on hover) that stops that person's download |
| Color field (`ColorField.svelte`) | The closed swatch is 36 × 36 with 4 padding, corners `--r-sm` (34 × 26 in the effects window and 56 × 30 for a plugin's setting, both with 2 padding); the panel sits 4 below it (above when there is no room), 236 wide, padding 8, 9 between parts, corners `--r-md`; square 218 × 144, corners `--r-sm`; hue slider 14 tall, round ends; knobs 14 with a 2 ring; hex field and a 36 × 36 pipette button (icon 18), 6 apart |
| Dividers (`hr`) | 4 tall, 9 above and below, corners `--r-xs` |
| Scrollbars | 10 wide, thumb inset 3 |
| Popups (`Popover`) | padding 17; 9 between parts; at most 92% × 86% of the window; corners `--r-lg` |
| Right-click menu | at least 200 wide; padding 8; items padding 6 9, icons 18 |
| Volume row in a menu | number 5 characters wide; 9 to the slider |
