# A tour of plugins, widgets, Ripple, themes and patterns

This guide follows on from [the tour of the app](tour.md). It shows what plugins add to Anchor Watch, how they show up while you use it, and how to change the way the app looks.

The pictures were taken from the app's page running on sample data. The people in them (Sam, Ana, Ben and Mira) are made up.

- [Plugins](#plugins)
- [How a plugin is built](#how-a-plugin-is-built)
- [Widgets](#widgets)
- [Plugins in action](#plugins-in-action)
- [Ripple](#ripple)
- [Themes](#themes)
- [Patterns](#patterns)

## Plugins

A plugin adds something to Anchor Watch that the app does not have built in. It can be a game to play in a call, a better noise filter, a way to share music, or a tool for your stream.

The app offers a fixed set of places a plugin can fit into, such as "a game in a call" or "a filter on a camera". A plugin says which places it takes, and the app shows it there and nowhere else. The app never has code for one particular plugin.

You find your plugins in Settings › System › Plugins. Each one has a name, a description and a switch. Every plugin starts switched off.

![The Plugins page in Settings, with a switch for each plugin](screenshots/plugins-list.png)

Stream Studio and Web Widgets are at the top. They are parts of the app that can be switched off like a plugin. **Add a plugin** installs a plugin file from your PC.

![The rest of the list, with one plugin off and one that cannot work on this PC](screenshots/plugins-list-more.png)

### A plugin's window

The gear beside a switch opens the plugin's window. It tells you, in plain words:

- **Who made it and who signed it**, on the top line beside the version.
- **Where it's used**, and what uses it right now.
- **What it is allowed** to do, when it asks for anything.
- **Its settings**, drawn by the app in your theme.

![The Ripple plugin's window: where it is used, what it is allowed, and its widget's settings](screenshots/plugins-window-ripple.png)

A plugin that works with your stream says so here. The Chat Bot plugin sees your stream's chat, sends messages as you, and changes things in your Studio, so its window lists all three.

![The Chat Bot plugin's window, with three things it is allowed to do](screenshots/plugins-window-chat-bot.png)

At the bottom of the window are the plugin's credits and the **Delete plugin** button. The credits are links to the code the plugin uses.

![The bottom of a plugin's window: restricted people, credits and Delete plugin](screenshots/plugins-window-credits.png)

Some plugins need something that is not on every PC, such as a certain graphics card or a driver. The plugin checks for it when you switch it on. If something is missing, a red dot shows on its gear, and its window names what is missing with a button to get it. The button only opens a web page. The app never downloads or runs an installer for a plugin.

![A plugin's window listing a missing dependency, with a Download button](screenshots/plugins-window-dependencies.png)

### What a plugin can and cannot do

Most plugin code runs in a closed box. It gets only what the app hands it: a picture to change, sound to work on, its own settings, or the messages of a game. It cannot open your files, use the network or start other programs.

There is one exception. A plugin may carry a real program for things only Windows or a graphics card maker offers, such as a hardware video encoder. A program like that is not in a closed box. It can do what any program on your PC can do. The plugin has to ask for this, and its window says "Runs a program of its own on this PC".

**Plugins are signed.** An installed plugin carries its author's signature. The app refuses a plugin whose files were changed after it was signed. The first time you install a plugin, the app remembers the key it was signed with, and after that it only takes updates signed with the same key. The plugin's window shows "Signed by Anchor Watch" for the app's own key, or "Signed with key" and a short code you can compare with a friend.

A signature tells you who made a plugin and that nobody changed it on the way. It does not tell you the plugin is safe. That part is your trust in its author.

**Plugins are only ever asked for.** Nobody can push a plugin onto your PC. When a friend in your call uses a plugin you do not have, you get a notice. You choose what happens next:

- **Ignore** closes the notice. Nothing is installed.
- **Download** opens the plugin's own download page in your browser.
- **Request** asks your friend's PC for the plugin file.

![The "Plugin needed" notice with Ignore, Download and Request](screenshots/plugins-needed.png)

If you request a plugin, the app first shows you what is on offer and reminds you to take plugins only from people you trust. It then checks that the file arrived whole and that its signature holds. A plugin that carries a program of its own stays switched off until you say yes once more.

If you leave the notice alone, it folds into a small "Plugin needed" tab after half a minute. If you ignore it, the app carries on without the plugin where it can. A video share that needs a plugin to be shown is asked for in a format the app can show by itself.

When your friend has a newer version of a plugin you already have, the notice offers an upgrade the same way.

![The "Plugin update" notice with Ignore, Download and Upgrade](screenshots/plugins-upgrade.png)

## How a plugin is built

This is a short outline. The full description is in [PLUGIN-FORMAT.md](../Plugins/PLUGIN-FORMAT.md), and how the app loads and runs plugins is in [plugin-support.md](plugin-support.md).

- **One file.** A plugin is a single `.awp` file. Inside, it is a zip archive.
- **`plugin.toml`.** At the top of the archive is a text file that describes the plugin: its id, name, version, author, what it is allowed, its settings, its credits and its parts.
- **Parts.** A part is one thing the plugin adds. The kinds are: a video effect, a sound filter, a widget, a share, an automation, a Studio source, a game, a controller maker, a video encoder and a video decoder. A plugin can have several parts.
- **Roles.** Each part names its roles, which are the places in the app where it is used. For example, `game.app` puts a game in the game share window's Games tab, and `chat.widget` puts a widget over the chat. A part with a role the app does not know is refused.
- **The code.** A video effect is a WGSL shader. Sound filters, shares and automations are WebAssembly. A game is a page (HTML and scripts) shown in a closed frame. A widget is not code at all. It is a layout file, and the app draws it.
- **Native programs, only where needed.** A plugin carries a native program only for what a system or a card maker's library offers. It needs the `native_code` permission, and the plugin's window shows it.
- **Settings.** A plugin declares its settings in `plugin.toml`. The app draws them, so they always match your theme.
- **Dependencies.** What a plugin needs and does not carry is declared too. A small check program in the plugin looks for it and names what is missing.
- **Signing.** The author signs the finished file with their own key. A command in the repository does this (`cargo run -p aw-plugin --example sign`).
- **Developer mode.** While you write a plugin, the app can load it straight from where your build leaves it, with no signature and no install. The bug glyph at the top right of the Plugins page adds one. A plugin in developer mode is marked with a bug in the list and has a reload glyph. It is never offered to friends.

In the first picture of this guide, DeepFilterNet is loaded in developer mode. You can see its bug mark and its reload glyph.

## Widgets

A widget is a small box that floats over the top of the chat, or over the call's stage when you are looking at the call. It shows what is going on in your call without taking you away from the chat.

The box belongs to the app. Every widget has the same frame, the same top line and the same button to make it smaller. A plugin only says what goes inside. This keeps every widget looking like part of the app.

The app has widgets of its own, and they sit beside the plugins' widgets. In this picture a game in the call and a tunnel are the app's own widgets. The music widget on the right comes from the Ripple plugin.

![Three widgets over the chat: a chess game to join, a tunnel, and the Ripple plugin's widget](screenshots/plugins-widgets.png)

Each widget can be whole or small. The arrow at its top right folds it into a tab, and the tab opens it again. You can also drag widgets to change their order.

![The same widgets folded into small tabs](screenshots/plugins-widgets-small.png)

A widget can have settings of its own. The Ripple widget can show the queue under the song.

![The Ripple widget with its queue open](screenshots/plugins-widget-ripple.png)

### Widgets in the Studio

The Studio has two widget panels: one on the left, and one under the preview. **Stream analytics** is the app's own widget. It shows viewers, bitrate, frame rate and dropped frames for each place you stream to.

**Web Widgets** lets you put web pages into the same panels, for example a page from a streaming service that lists your latest events. In the app, each box shows its web page. The picture below was taken in a browser, which cannot show those pages, so the boxes show only their addresses.

![The Studio while live: stream analytics and two web widgets in the left panel](screenshots/plugins-studio-widgets.png)

## Plugins in action

### Castaway: games in a call

Castaway adds games for the people in a call. You start one from the game share window's **Games** tab. Everyone in the call who has the plugin gets a widget with a **Join** button. Nothing leaves the call: what you play goes straight between the people in it.

![The game share window's Games tab with Castaway's games](screenshots/plugins-games-tab.png)

**Whiteboard.** An endless board that everyone draws on at once. You can add pictures and text, and you see where the others are working.

![The whiteboard with a drawing, two texts and another person's pointer](screenshots/plugins-castaway-whiteboard.png)

**Chess.** For two or four players, with a clock, the list of moves and undo.

![A chess game between Ana and Ben](screenshots/plugins-castaway-chess.png)

**Ludo.** For two to four players. The computer plays the empty seats, and takes over for someone who is away.

![A Ludo game with two people and two computer players](screenshots/plugins-castaway-ludo.png)

**Snake.** Play alone for a place on the call's leaderboard, or against each other.

![Snake, with the score and the leaderboard beside the board](screenshots/plugins-castaway-snake.png)

**Connect 4.** For up to four players. The host can also choose Connect 5 or Connect 6.

![A Connect 4 game between Ana and Ben](screenshots/plugins-castaway-connect4.png)

### Ripple: music in a call

The Ripple plugin shares what the Ripple music app plays. Everyone in the call hears the music and gets a widget with the song, its cover and its waveform. The person sharing decides who may use the controls.

![The Ripple widget over the call's stage](screenshots/plugins-widget-call.png)

### Studio Elements and Chat Bot: for your stream

**Studio Elements** adds things for your stream's picture that follow your chat: a sub goal, a donation goal, a hype meter, a chat panel, an emote wall and confetti. Each one is a source you add to a scene.

![The Studio's Add a source window listing Studio Elements' sources](screenshots/plugins-studio-elements.png)

**Chat Bot** listens for commands and key words in your stream's chat on Twitch, YouTube and Kick. A viewer types one, and the bot shows or hides a source, switches scene, mutes a sound, or answers in chat as you. Its window is shown [above](#a-plugins-window).

### Other plugins

These plugins do their work inside the sound or the video, or need hardware, so there is little to show in a picture.

- **Surf** shares one browser tab in a call. Only that tab's sound goes out, and a widget shows what plays. It works with Chrome and Firefox through the Surf for Anchor Watch extension.
- **Deep Filter Net** is a stronger noise filter for your microphone in calls and voice memos, and for microphones in the Studio. It takes out more noise than the built-in one and uses a little more of the processor.
- **NVENC** encodes video on an NVIDIA graphics card through NVIDIA's own encoder, for shares, game shares and the Studio. It also adds HEVC (H.265).
- **Virtual Controllers** lets the people you play with in a game share be Xbox or PlayStation controllers on your PC. It needs the ViGEmBus driver.
- **Webcam Image Denoise** is a filter for cameras in the Studio that takes the grain out of the picture.

## Ripple

Ripple is a music player for the files on your PC. It is an app of its own, and you can use it without Anchor Watch. It has no account and no sign-in, and your music never leaves your PC.

Ripple was built with Anchor Watch in mind. It looks the same, it uses the same themes, and it has a local link that lets other programs on your PC see what is playing. The Ripple plugin uses that link.

![Ripple's library, with a song playing](screenshots/ripple-library.png)

Your music folders become a library of songs, albums, artists, genres and playlists.

![An album in Ripple](screenshots/ripple-album.png)

Ripple also plays podcasts. You can look through the charts, search, or paste a feed's address. Podcasts are the only part of Ripple that goes online.

![Ripple's Podcasts page with the charts](screenshots/ripple-podcasts.png)

You can bookmark shows, download episodes, and pick up an episode where you left it.

![A podcast show in Ripple with its episodes](screenshots/ripple-shows.png)

**Compact view** makes Ripple a small window with the cover, the controls and the queue. It can stay in front of your other windows.

![Ripple's compact view with the controls and the queue](screenshots/ripple-compact.png)

Ripple takes the same theme files as Anchor Watch, so both apps can look alike.

![Ripple's settings on the Theme tab](screenshots/ripple-settings.png)

### How the Ripple plugin shows what is playing

1. You play music in Ripple, and share Ripple in a voice call. With the plugin on, Ripple has its own card in the call's share window.
2. The plugin reads the song, the cover, the waveform, the time and the queue from Ripple through the local link on your PC.
3. Ripple's sound goes out as the call's shared audio. The details go to the others in the call as small messages.
4. Everyone with the plugin sees the widget. The people you allow can pause, skip and seek.

In the Studio, Ripple can be a source too: its sound as an audio source, and the widget as a layer in a scene.

More about the app is in [Ripple's README](../Ripple%20Music%20App/README.md).

## Themes

A theme is a set of colors for the whole app. There are fourteen of them: the grounds (panels, the app behind them, rows), the text colors, and the accents. Each accent means the same thing in every theme. For example, "foam" marks who is online or speaking, and "love" marks live, delete and errors.

You change the theme in Settings › System › Theme. Pick a theme from the list at the top, or change any color by hand. The app changes as you type.

![The Theme page: the theme list, Import, Export and Save as, and the colors](screenshots/theme-colors.png)

The app comes with six themes: Rosé Pine, Rosé Pine Moon, Rosé Pine Dawn, Nord, Gruvbox and Midnight. Widgets, plugin settings and games take the theme's colors too.

![The app in the Gruvbox theme](screenshots/theme-gruvbox.png)

![The app in the light Rosé Pine Dawn theme](screenshots/theme-dawn.png)

**Where themes are stored.** **Save as** keeps your colors as a theme of your own. Each saved theme is a small file, `themes\<name>.json`, in the app's data folder.

**Sharing a theme.** **Export** saves the theme as a file wherever you choose, so you can send it to a friend. **Import** reads such a file. A theme file holds only values for the app's look, such as colors and fonts. Nothing in it runs.

## Patterns

A pattern is a drawing behind the whole app. When a pattern is on, the panels become see-through: you see the pattern through them, blurred and dimmed. Menus and windows over the page do the same.

Switch **Pattern** on in Settings › System › Theme. You then choose:

- **A pattern** from the list on the left, and **a gradient** from the list on the right. Any pattern can be drawn in any gradient, or in your theme's colors.
- **Accent colors.** With a gradient, the app works out matching accent colors from it (Square or Tetradic), or keeps the theme's.
- **Blur**, **Panel dimming** and **Scale**.
- **Movement** and its speed, for a pattern that can move.

![The Theme page with Pattern on: patterns, gradients and the sliders](screenshots/theme-pattern-settings.png)

With a gradient, the app's colors follow it. The text, the panels and the accents are worked out from the gradient, so everything stays readable.

![The app with the Fluted glass pattern](screenshots/pattern-fluted-glass.png)

![The app with the Halftone pattern](screenshots/pattern-halftone.png)

![The app with the Flow lines pattern on a light gradient](screenshots/pattern-flow-lines.png)

### Pattern files and the pattern tool

You can add patterns and gradients of your own. A pattern file is a plain JavaScript file (`.js`). It calls `pattern(...)` for each pattern it holds and `gradient(...)` for each gradient. A pattern is drawn on a canvas with a small toolkit, or written as shaders for the graphics card.

A pattern file is someone's script, so the app runs it in a closed box. It gets a canvas, the colors, the size and the time. It has no network, no files and no storage, and it cannot see the app, your chats or anything on your PC.

To add a file, go to Settings › System › Theme with Pattern on. The last row of each list is "Add a pattern file" or "Add a gradient file".

The pattern tool is a small website for writing these files. You write on the right and see your pattern at once behind a copy of the app on the left. The tool runs your file the same way the app does.

Open it here: **[the pattern tool](https://ionrevy.github.io/AW-Pattern-Tool/)**.

![The pattern tool: the app with a pattern on the left, the file and its text on the right](screenshots/pattern-tool.png)

The tool comes with five example files. One of them, Iridescent glass, is written as shaders in two layers.

![The pattern tool showing the Iridescent glass example](screenshots/pattern-tool-glass.png)

Under the editor are the same settings the app has, a small form that makes a gradient, and the buttons that save your file for Anchor Watch.

![The pattern tool's settings, the gradient maker and the save buttons](screenshots/pattern-tool-settings.png)

The file format, the toolkit and the shader rules are described in the guide on the pattern tool's site, linked above. How the app works out its colors from a pattern is recorded in [PATTERNS.md](../PATTERNS.md).
