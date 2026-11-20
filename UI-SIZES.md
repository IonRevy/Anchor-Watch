# Anchor Watch UI sizes

Every size in the new interface, taken from the stylesheets (`apps/desktop/src`). All
lengths are **px** unless a % or another unit is shown. "1fr" means "the rest of the space".

## The shared scale (`app.css`)

These are the defaults (the Rosé Pine theme in `app.css`). Settings → System → Theme changes the colors (`--c-…`), fonts, borders (`--border`, `--border-w`), radii and spacing (`--step`, `--gap`, `--btn-gap`) for one PC.

| Token | Value | Used for |
|---|---|---|
| `--r-lg` | 24px | Panels, cards, dialogs, popups |
| `--r-md` | 15px | Group icons, menus, text box, tool buttons, attachments, sound buttons |
| `--r-sm` | 6px | Buttons, list rows, fields, menu items, badges on clips |
| `--fs-lg` | 20px | Names, titles, headings, member names, popup text |
| `--fs-sm` | 14px | Everything else (body text, labels, buttons) |
| Line height | 1.45 | Body text (the call widget's two lines use 1.25) |

### Corners that are not one of the three

These are shapes rather than rounded boxes, so they sit outside the 24 / 15 / 6 scale:

| Value | Where |
|---|---|
| 50% (circle) | Profile pictures, status bubbles, title-bar bubbles, poll and option circles, the + group icon, slider knob, voice memo play button |
| 4px | Dividers (`hr`), the foam `/claude` box, the LIVE tag, the unread notch on group icons (0 4px 4px 0) |
| 10px | Unread number badge, scrollbar thumb, on/off switch track |
| 3px | Voice memo waveform bars |
| 2px | Poll meter bar, volume slider track |
| 1px | The reply line between pictures |
| 999px (pill) | Sound board play notices ("Eric played …") |

### Text sizes that are not one of the two

| Value | Where |
|---|---|
| 50% of the picture | The initial shown in a profile picture with no image |
| 1 line height | Sound board icons (emoji) use `--fs-lg` with line height 1 |

Icons are not text: their sizes are listed with each area below.

## Window layout (`App.svelte`)

| Part | Size |
|---|---|
| Title bar | 32 tall; padding 0 12 0 18; close / minimise / maximise bubbles 14 × 14, 9 apart |
| Main area padding | 6 top, 16 right, 16 bottom, 4 left |
| Columns | group icons 84 · channels 410 (drag 300–560) · gap 8 · chat at least 320 (1fr) · gap 8 · members 330 (drag 240–560) |
| Channel panel | 8 from the group icons |
| Call widget | 14 below the channel panel, 9 in from the left; as wide as the group icons and channels together |
| Column drag handles | 12 wide, grip icon 14 |
| Empty-chat logo | 80 |
| Toast | 26 from the bottom; padding 10 16; at most 640 wide (90% of the window); corners `--r-md` |
| Incoming call banner | 44 from the top; padding 10 14; gap 12; corners `--r-md` |

## Group icons (`GroupRail.svelte`)

| Part | Size |
|---|---|
| Rail | 84 wide; 12 padding at the bottom |
| Your profile picture | 58 |
| Divider under it | 54 wide, 4 tall, 12 above and below |
| Group icon | 66 × 66 (4 padding inside, so the tile is 58 × 58); 12 apart |
| Selected ring | 2 dashed, corners `--r-lg` |
| Tile | corners `--r-md`; initials at `--fs-lg` |
| Unread notch | 6 × 18, 9 left of the icon |
| + icon | 30 |

## Channel panel (`ChannelPanel.svelte`)

| Part | Size |
|---|---|
| Panel | padding 18 20; corners `--r-lg` |
| Group name | `--fs-lg`; margin 4 6 0 |
| Dividers | 4 tall, 12 above and below |
| Tool buttons (options, tunnel, clips, add people) | 4 across, 8 apart, 40 tall, icons 24, corners `--r-md` |
| Channel rows | 36 tall; padding 0 10 0 4; 8 apart; icons 22; corners `--r-sm`; border only on the open channel |
| Unread badge | at least 20 wide, padding 0 6 |
| People in a voice channel | pictures 32; 6 apart; indented 30; mute / deafen icons 14 |
| LIVE tag | padding 0 5 |

## Call widget (`CallWidget.svelte`)

| Part | Size |
|---|---|
| Widget | padding 16 18 12; corners `--r-lg` |
| Top buttons (leave, camera, screen, game, sound board) | 5 across, 8 apart, 40 tall, icons 26, corners `--r-md` |
| Divider | 4 tall, 12 above and below |
| Signal icon | 26, in a box with 4 padding, corners `--r-sm` |
| Mute / deafen / settings | 34 × 34, icons 20, corners `--r-sm`, 8 apart |

## Chat (`ChatView.svelte`, `Composer.svelte`, `Attachment.svelte`, `Waveform.svelte`)

| Part | Size |
|---|---|
| Chat panel | corners `--r-lg` |
| Message list | padding 8 18 12 |
| Profile pictures (and the LLM star) | 38 |
| Picture column to text | 12 |
| New block of messages | 14 above |
| Each message | padding 1 4; corners `--r-sm` |
| Name to time | 8 |
| Reply line | 2 wide; starts 4 below the first picture (or 10 down its row) and stops 4 above the reply's picture |
| Quoted reply (when not right after) | margin 8 0 2 26; curve 24 × 10 |
| Text box area | padding 0 16 14 |
| Text box | at least 52 tall; padding 6 10; corners `--r-md`; 10 between its parts; grows to 160 |
| Attach / send / stop buttons | 36 × 36; icons 24 (attach, send), 20 (stop), 22 (X) |
| Attach menu | 250 wide; padding 10; items 38 tall, 6 apart, icons 20 |
| Live waveform | runs 10 under the stop square |
| Waveform bars | 3 wide, 2 apart, 30 tall in the text box, 36 in messages; at least 18% tall |
| Picture in a message | at most 440 wide and 320 tall; corners `--r-md` |
| Full-screen picture | 48 around it; Save 16 from the top and right |
| File, poll, voice memo boxes | at most 440 wide; padding 12 (memo 10 14); corners `--r-md` |
| Memo play button | 34 × 34 circle, icon 18 |
| Poll options | 6 apart; padding 6 8; circle 18; meter 4 tall |
| Send File window | 620 wide (90%), 400 tall; upload icon 96 |
| Create Poll window | 620 wide (90%); padding 22 16 16; 16 between parts; options 40 tall |
| API key popup | at most 460 wide; padding 22 26; text `--fs-lg` |

## Members (`MemberList.svelte`)

| Part | Size |
|---|---|
| Panel | padding 14; corners `--r-lg` |
| Profile pictures | 38 (the same as the chat) |
| Rows | padding 6; 14 between picture and name; names `--fs-lg` |
| Dividers between online / away / offline | 4 tall, margin 10 4 |

## Profile menu and cards (`ProfileMenu.svelte`, `FriendCard.svelte`, `MemberCard.svelte`)

| Part | Size |
|---|---|
| Menu | 380 wide; padding 14; 12 between parts; its picture (58) sits exactly on the rail's |
| Mute / deafen / settings | 42 × 42, icons 24, 6 apart |
| Friends / chats switch | padding 8; buttons 46 tall, icons 26, 10 apart |
| Friend rows | pictures 56; padding 6; 16 between picture and name |
| Card | 300 × 470; padding 26 28; 10 between parts; picture 110; back arrow 34 at 22 from the corner |
| Card from the member list | 16 left of the list, level with the member clicked (kept 40 from the top and 16 from the bottom) |

## Clip browser (`ClipBrowser.svelte`)

| Part | Size |
|---|---|
| Window | 1040 × 700 (at most 94% × 90% of the app); corners `--r-lg` |
| Tabs | 220 wide; padding 22 14; tabs 36 tall, 6 apart, corners `--r-sm` |
| Content | padding 22 24; 16 below the header |
| Clips | at least 220 wide, 16 apart; picture 16:9 with corners `--r-md` |
| Clip buttons | 32 × 32, icons 18, 6 apart |

## Share picker (`SourcePicker.svelte`)

| Part | Size |
|---|---|
| Window | 940 × 680 (at most 94% × 90%); corners `--r-lg`; the camera chooser 720 wide, as tall as it needs |
| Header | padding 18 22 0; tabs 36 tall, padding 0 14, 6 apart, corners `--r-sm` |
| Content | padding 16 22 |
| Source cards | at least 200 wide, 14 apart; padding 8; corners `--r-md`; picture 16:9 with corners `--r-sm`; tick 24 circle |
| Server card (RTMP / SRT) | padding 10 12; corners `--r-md`; copy buttons 28 × 28, icons 16 |
| Chosen row | at least 88 tall; padding 10 22; 4 divider above; thumbnails 112 × 63, 10 apart, names 12px |
| Quality and fps switches | buttons 30 tall, padding 0 10, corners `--r-sm`, in a box with corners `--r-md` |
| Footer | padding 12 22 18; 12 between parts |

## Settings (`SettingsWindow.svelte`, `SoundBoard.svelte`, `Level.svelte`)

| Part | Size |
|---|---|
| Window | 920 × 680 (at most 94% × 90%); corners `--r-lg` |
| Tabs | 210 wide; padding 22 14; tabs padding 8 12, 2 apart; parts under a tab padding 6 12 6 26, `--fs-sm` |
| Content | padding 22 30 30; 10 between parts; headings `--fs-lg` |
| Switch with its words (`.toggle`) | 10 between switch and words |
| Video tracks (`VideoPage.svelte`) | rows: 62 label, name, source, 170 playback, 32 remove; 8 apart |
| Output encoder (`EncodeFields.svelte`) | track chips padding 5 10, at most 180 wide, 6 apart; encoder settings indented 12 behind a 2 line |
| Profile picture | 110 |
| Sound board | no box; Add button at the top right (34 clear of the close button) |
| Sound board rows | 48 tall; padding 4 8 4 4; 6 apart; 12 between parts |
| Sound icon | 40 × 40, corners `--r-md` |
| Sound name | 130 wide |
| Edit button / switch | 44 wide (button 34 tall) |
| Volume slider | track 4 tall, knob 14; % bubble 4 above the slider, padding 1 7 |
| On/off switch | 34 × 20, knob 14 |

## Studio (`StudioView.svelte`, `StudioLauncher.svelte`, `LiveChat.svelte`)

| Part | Size |
|---|---|
| Studio panel (under the members) | padding 12 14; corners `--r-lg`; 12 below the list |
| Program | fills the middle column above the deck; corners `--r-lg`; badges 10 from the corner, padding 3 8 |
| Deck | 250 tall; four boxes (1 : 1.3 : 1.1 : 0.9), 8 apart, corners `--r-lg`; slides in 220 ms |
| Scene rows | thumbnails 64 × 36; padding 4; on-air dot 8 |
| Mixer strips | meter 6 tall; mute button icon 16 |
| Live chat | in place of the members, same box |

## Other popups

| Part | Size |
|---|---|
| Group options, invite, tunnel, new group (`Popover`) | padding 22; corners `--r-lg`; 10 between parts |
| Right-click menu | at least 200 wide; padding 6; items padding 7 10 |
| Voice channel tiles | 190 wide; padding 18 12; pictures 84 |
| Sound board popup | 420 wide; 24 from the left, 200 from the bottom; padding 14 |
| Buttons (`.btn`) | at least 36 tall; padding 0 14; corners `--r-sm` |
| Fields (`.field`) | at least 36 tall; padding 6 10; corners `--r-sm` |
