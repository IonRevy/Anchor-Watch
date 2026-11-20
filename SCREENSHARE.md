# Sharing a phone's or tablet's screen: AirPlay and Android

Research done 2026-11-09 for two options wanted in the Other devices tab: **Start
AirPlay server** and **Start Android screen share server**. The PC is the receiver; a
phone mirrors its screen to it, and the picture becomes a source like an RTMP stream.
Nothing here is built yet. This file says what is possible, what each route needs, and
what is recommended, so the route can be chosen. Effort figures are estimates. Items
marked *not confirmed* could not be checked against a source or a device.

## Short version

| Route | Works with a stock phone | Needs on the PC | Needs a phone app | Licence risk | Effort |
|---|---|---|---|---|---|
| Phone app sends RTMP or SRT (Larix Screencaster) | No | Nothing: works today | Yes | None | Zero |
| Share the window of a receiver already installed (Windows' Wireless Display app, UxPlay, AirServer) | Yes | That receiver | No | None | Zero |
| **AirPlay: drive a UxPlay the user installed, take its H.264 over loopback** | iPhone, iPad, Mac | UxPlay 1.73 or later with GStreamer | No | Low (a separate GPL program) | 1 to 2 weeks |
| AirPlay: ship our own helper built from UxPlay's library | iPhone, iPad, Mac | Nothing | No | Medium: we would distribute GPL code and the FairPlay part | 2 to 3 weeks |
| AirPlay: linked into the app, or written from scratch | iPhone, iPad, Mac | Nothing | No | High | 2 to 10 weeks |
| **Android: Miracast through Windows' own receiver API** | Samsung, Xiaomi and others; not Pixel | The Wireless Display feature; a Wi-Fi Direct adapter | No | None | 1 to 2 weeks after a 2 to 3 day trial |
| Android: scrcpy's server over ADB | Yes, with USB debugging switched on | adb (bundled or installed) | No | Low (Apache-2.0) | 1 to 2 weeks |
| Android: Google Cast ("Cast screen") | n/a | n/a | n/a | Not legitimately possible | n/a |

The two rows in bold are the recommended first builds.

## What an external source is today

A source hands the pipeline a `Feed` of H.264 access units (Annex B, with SPS and PPS on
keyframes), JPEG pictures, or AAC frames (`crates/aw-transport/src/ingest/mod.rs`).
H.264 that viewers can take as it is (Baseline, Main or High, no B-frames) is passed
through untouched; anything else is decoded and encoded again
(`apps/desktop/src-tauri/src/external.rs`). Sound must be AAC that Windows' decoder
plays, which leaves out AAC-ELD (`crates/aw-decode/src/audio.rs`). HEVC is refused.
The tab is in `apps/desktop/src/components/voice/SourcePicker.svelte`; the "Start RTMP
server" and "Start SRT server" buttons are where two more would go.

## AirPlay

**How mirroring works.** Every open receiver uses the older mirroring protocol, not full
AirPlay 2; its authors say Apple may remove it one day, and that iOS 17 still takes it
([RPiPlay](https://github.com/FD-/RPiPlay), [UxPlay](https://github.com/FDH2/UxPlay)).
The receiver announces `_airplay._tcp` and `_raop._tcp` over mDNS
([Apple](https://support.apple.com/guide/deployment/dep9151c4ace)). Control is RTSP-like
over TCP with binary property lists: an exchange of Ed25519 keys (pair-setup), an X25519
handshake (pair-verify), Apple's FairPlay handshake (`fp-setup`), then stream setup
([UxPlay's notes](https://github.com/FDH2/UxPlay/wiki/AirPlay2)). The picture arrives over
TCP as AES-CTR encrypted H.264 with a 128-byte header per packet; the sound as AAC-ELD
over UDP. HEVC is sent only if the receiver asks for it. Video from apps with copy
protection (Netflix, the Apple TV app) arrives black
([AirServer](https://support.airserver.com/support/solutions/articles/43000531769-what-is-the-airplay-screen-mirroring-protocol-)).

**The FairPlay problem.** The handshake can only be answered with code reverse-engineered
from Apple's ("playfair"). UxPlay and RPiPlay both say of it: "The legal status of that
library is unclear." There is no clean, permissively licensed implementation; the one
Rust crate that does mirroring (`shairplay`, LGPL-3) says its FairPlay code is "not a
clean-room implementation". Any route that puts this code inside the app, or ships it
beside the app, carries that risk and the GPL.

**Two more gaps for a receiver written here.** Windows' own crypto has no Ed25519
signatures (*not confirmed* by a Microsoft page), and Windows' AAC decoder does not play
AAC-ELD ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/medfound/aac-decoder)).
A native receiver would need a third-party library for each, against the app's rule of
using only what Windows brings.

**UxPlay** is the receiver that works with current iPhones: GPL-3, active (1.73 in
January 2026, fixes for iOS 27 in September 2026), and since 1.73 it can hand the
decrypted H.264 on as RTP to a local port (`-vrtp`) and the decoded sound as plain PCM
(`-artp`), without showing a window. It builds on Windows through MSYS2; there is no
official Windows download, only a third-party installer
([uxplay-windows](https://github.com/leapbtw/uxplay-windows)), and whether that build
takes `-vrtp` is *not confirmed*.

**Commercial receivers** (AirServer, Reflector) run on Windows but offer no SDK for a
desktop app. Apple offers none for Windows.

**Recommended: drive a UxPlay the user installed.** The app finds `uxplay.exe`, starts it
with the PC's name and two loopback ports, and reads what it sends. New code: a source
kind with a child process, an RTP H.264 reader that feeds the existing `Feed` (so
passthrough works when the phone sends plain H.264), and a way to take PCM sound. The
user sees their PC under Screen Mirroring on the iPhone, then a card like an RTMP
source. It keeps the GPL and FairPlay code out of the app, and it needs neither Ed25519
nor an AAC-ELD decoder. Its weakness is the install: until there is an official Windows
build, "install UxPlay" means the third-party installer or building it.

**The alternative, which is a decision for the owner of the app**: ship a small helper
program built from UxPlay's library beside the app, so nothing needs installing. That
means distributing GPL-3 code and the FairPlay part under the app's name.

## Android

**Google Cast cannot be received.** The phone checks that the receiver holds a
certificate signed by Google, and the check cannot be turned off
([write-up](https://yingtongli.me/blog/2019/12/20/gcast-auth.html)). The one project
that gets past it replays signatures taken from a commercial receiver, which its author
calls a vulnerability he does not expect to last
([Shanocast](https://xakcop.com/post/shanocast/)).

**Miracast is the one built-in Android protocol a PC can receive.** Google took it out
of stock Android in 6.0, so Pixels do not have it, but Samsung (Smart View), Xiaomi and
others kept it. It is H.264 with plain PCM sound over Wi-Fi Direct. Windows has a
receiver built in: the optional feature **Wireless Display** (Settings, Apps, Optional
features), whose app is called Connect on Windows 10. Windows also has an API for an app
to be the receiver itself, `Windows.Media.Miracast`
([Microsoft](https://learn.microsoft.com/en-us/uwp/api/windows.media.miracast.miracastreceiver)),
from Windows 10 1903, usable from an ordinary desktop program (an
[open project](https://github.com/ErnerdXD/miro) does so). It hands the app a media
source to play, so decoded pictures rather than H.264: it would sit beside window and
camera capture in the video pipeline, not in the `Feed`.

- It needs a Wi-Fi adapter that does Wi-Fi Direct. The mode that works over an ordinary
  network (Miracast over Infrastructure) is for Windows senders only.
- On the test PC the API starts but reports that Miracast is not supported, most likely
  because the Wireless Display feature is not installed (*not confirmed*). The PC's
  Wi-Fi adapter (Intel Wireless-AC 9560) reports that it supports wireless display.
- Copy-protected video is expected to fail (*not confirmed*).

**Recommended: Miracast through that API, after a short trial with a real phone**
(install the feature, connect a Samsung or Xiaomi phone, get pictures into a texture).
No phone app, nothing but Windows' own parts, no licence question.

**To cover Pixels and PCs without Wi-Fi Direct: scrcpy's server over ADB.**
[scrcpy](https://github.com/Genymobile/scrcpy) (Apache-2.0) can be driven by any client
and gives plain H.264, which fits the `Feed` with passthrough, and sound from Android 11.
The catch is that the phone's owner must switch on USB debugging in the developer
options, which is not something to ask of a guest.

## What works today, with nothing new built

1. **A phone app that broadcasts the screen.** In Other devices, Start RTMP server (or
   SRT). In [Larix Screencaster](https://softvelum.com/larix/screencaster/) (iPhone and
   Android) add a connection with the address and key shown, keep the encoder on H.264,
   and start the broadcast. The phone and the PC must be on the same network.
2. **Windows' own receiver for Android.** Install Wireless Display, open Connect, cast
   from the phone's Smart View or Cast tile, then share the Connect window from the
   Applications tab. Whether that window can be captured is *not tested*.
3. **Any AirPlay receiver for iPhone** (UxPlay, AirServer, Reflector): mirror to it, then
   share its window from the Applications tab.

## To decide

1. AirPlay: drive a UxPlay the user installs (recommended), or ship a helper built from
   its library (no install, but GPL and FairPlay code distributed with the app)?
2. Android: Miracast first (recommended; needs a Samsung, Xiaomi or similar phone to try
   it with), scrcpy over ADB as well, or only one of them?
3. Which phones are at hand to test with? Neither route can be finished without one.
