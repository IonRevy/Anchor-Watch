# Anchor Watch: technical documentation

Written 2026-12-11 from the code. Each chapter describes one system as it is built: the files, types, functions and constants involved, the steps in order, the limits, and what the tests cover. Where a chapter could not settle something from the code it says so.

The code is the source of truth. When a chapter and the code disagree, the code is right and the chapter needs a fix.

| Chapter | What it covers |
|---|---|
| [app-shell.md](app-shell.md) | The repository and its build, the start-up order, windows and web views, the command surface, settings and every data folder, the one-copy rule, crash and debug logs, reset and clean-up, the page's structure, key binds, themes, the pattern behind the app, style presets, the diagnostic tool. |
| [identity-and-groups.md](identity-and-groups.md) | Keys and the ID, sealed messages and sessions, friends, invites and friend codes, the group log (events, order, removal, keys), the files these are kept in, profile pictures. |
| [networking.md](networking.md) | The node and its requests, signaling over TCP and UDP, every way of reaching a friend in the order tried, address records and the DHT, hole punching, relays, the optional rendezvous server, presence, the outbox, what starts a reconnect. |
| [chat-and-files.md](chat-and-files.md) | Messages and their bodies, history, saved chats, file transfer, video in chat, polls, memos, mentions, the `/claude` and `/gpt` commands, stickers, the sound board, the app's own sounds. |
| [voice.md](voice.md) | How a call is formed, signals and their delivery, the microphone chain, noise suppression, the leveler, volumes and ducking, shared app audio, mute and deafen, two-person calls, the taskbar buttons. |
| [video-pipeline.md](video-pipeline.md) | Channels, the capture methods, the path on the graphics card from capture to encoder, encoder settings, how a stream reaches viewers and is passed on, the viewer's player, HEVC through a plugin, audio tracks, the rewind cache, recording and clips. |
| [studio.md](studio.md) | Scenes, the canvas, every video effect, transitions, the preview and the program, the Studio's audio, outputs (WHIP, RTMP, SRT), recording and the replay buffer, the streaming services, automation, web widgets, external sources, camera controls. |
| [game-share-and-tunnel.md](game-share-and-tunnel.md) | Game share and remote desktop (the input path, the safety rules, controllers), the overlay, the tunnel, and games played in a call. |
| [plugin-support.md](plugin-support.md) | The app's side of plugins: the archive and manifest as the app reads them, part kinds and roles and where each is used, how each kind runs, the check, settings, developer mode, getting a plugin from a friend, what a plugin can and cannot reach. |

Other documents, at the root of the repository:

| Document | What it is |
|---|---|
| `README.md` | What the app is, in short, with pictures. |
| `docs/index.html` | The project's website (GitHub Pages serves the `docs` folder): one page with the pictures and the download. `docs/.nojekyll` tells GitHub to serve the folder as it is. |
| `docs/details.html`, `docs/llms.txt`, `docs/sitemap.xml` | The website's technical page, a plain summary for AI assistants, and the list of pages for search engines. Keep their facts in step with the reference. |
| `docs/reference.md` | How to build and run it, how each part is used in detail, the threat model. |
| `PLAN.md` | The decisions, the measurements behind them, the limits, what is not done, the risks, and what comes next. |
| `DECENTRALIZED.md` | The design of reaching friends with no server in the middle, and what of it is built, step by step. `networking.md` is the code's side, with every constant. |
| `UI-SIZES.md` | The window's sizes, spacing and style presets. |
| `PATTERNS.md` | The record of the pattern system's rules. |
| `SCREENSHARE.md` | Research on phone screens as sources. Nothing in it is built. |
| `Plugins/PLUGIN-FORMAT.md` | How a plugin is made. Written for plugin authors; `plugin-support.md` is the app's side. |

The chapters also name `TESTING.md`, the two-PC test plan. It is the author's working note and is not in the repository.
