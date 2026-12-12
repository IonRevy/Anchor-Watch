# Capture, encoding, channels, watching, rewind and clips

This chapter describes how a picture on one PC becomes a picture on another: capture, conversion, encoding, the channel that carries it, the relay tree, the viewer's player, the rewind cache, and clip export. It describes the code as it stands. Where something could not be determined from the code, the text says so.

The Studio's scene compositor (`pipeline/scene.rs`), outputs to streaming servers and incoming external sources are covered in other chapters. They are mentioned here only where they share the pipeline.

## 1. Overview

A **channel** is one source of one PC (a monitor, a window, a camera, an external source) offered to a group. Each channel has a number, a name, a thumbnail and a list of audio tracks. A channel's picture is captured and encoded only while something wants it.

The path of one picture:

1. `aw-capture` produces a BGRA texture on the graphics card (Desktop Duplication, Windows Graphics Capture, or AMD Direct Capture).
2. `Nv12Converter` (the Direct3D 11 video processor) scales it and converts it to an NV12 texture on the same device.
3. An `Encoder` (`aw-encode`) takes the NV12 texture and returns one H.264 access unit in Annex B form. No pixel leaves the card on the hardware path.
4. The pipeline's sink hands the access unit to `MediaSender::video` (`aw-transport`), which sends it over one WebRTC session per viewer.
5. A viewer's `ChannelWatch` reassembles the access unit, hands it on to up to two further viewers (the relay tree), and gives it to the app.
6. The app records it in the rewind cache (`aw-cache`) and sends it to the page in a 24-byte framed message (`pipeline/frame.rs`).
7. The page's `StreamDecoder` (`lib/decoder.ts`) decodes it with WebCodecs and draws it on a canvas. Sound is decoded and scheduled by `StreamAudio` (`lib/audio.ts`).
8. A clip is cut from the cache by `aw_clip::export`: video is copied, sound is decoded, mixed and encoded to AAC, and both go into an MP4.

### Files

| Area | Files |
|---|---|
| Capture | `crates/aw-capture/src/capture/mod.rs`, `capture/wgc.rs`, `capture/amd.rs`, `capture/same.rs`, `capture/duplication/{mod,desk,drawn,screen,window}.rs`, `gpu.rs`, `nv12.rs`, `snapshot.rs`, `surface.rs`, `audio.rs`, `processes.rs`, `clock.rs` |
| Encoding | `crates/aw-encode/src/h264.rs`, `software.rs`, `program.rs`, `program_decoder.rs`, `aac.rs`, `opus.rs`, `pcm.rs`, `mf.rs` |
| Decoding (back end) | `crates/aw-decode/src/*` (used for external sources, clip conversion and diagnosis, not for watching) |
| Bitstreams | `crates/aw-proto/src/h264.rs`, `hevc.rs`, `bits.rs` |
| Messages | `crates/aw-proto/src/lib.rs` (join, state, control), `node.rs` (status, channels, relays, thumbnails) |
| Transport, media side | `crates/aw-transport/src/host.rs` (`RtcHost`, `MediaSender`), `viewer.rs` (`Watcher`, `WatchSession`, `Supervisor`), `node.rs` (`Node::watch`, `pick`, relaying), `rtc.rs`, `relay.rs` (TURN client) |
| Rewind cache | `crates/aw-cache/src/lib.rs` |
| Clips | `crates/aw-clip/src/export.rs`, `mp4.rs`, `fmp4.rs`, `mix.rs`, `demux.rs`, `probe.rs` |
| App, sending | `apps/desktop/src-tauri/src/pipeline/video.rs`, `audio.rs`, `frame.rs`, `meter.rs`, `outlet.rs`, `output.rs`, `studio.rs` (channels and their supervisor), `host.rs`, `presets.rs`, `tracks.rs`, `hevc.rs`, `gpu_preference.rs`, `camera_controls.rs` |
| App, watching | `watch.rs`, `playback.rs`, `direct.rs`, `clips.rs`, `popout.rs` |
| Page | `src/lib/decoder.ts`, `audio.ts`, `share.ts`, `encoders.ts`, `group.ts`, `components/voice/{SourcePicker,StreamView,ClipStudio,CameraPreview,OwnView,VoiceStage}.svelte`, `components/{CaptureMethod,GpuPreference,ClipBrowser}.svelte`, `screens/Pop.svelte` |

## 2. Channels and their life cycle

### 2.1 What a channel is

In the app a channel is a `Slot` (`studio.rs`): a `ChannelConfig { id, source: SourceRef, available }` plus what runs for it. Channels are numbered in the order added (`max id + 1`) and saved under the `STUDIO_CHANNELS` setting. With nothing saved, channel 1 is the primary display. `add_channel` refuses a ninth channel (`MAX_CHANNELS` = 8) and refuses a source that already has a channel.

To the transport a channel is an `OwnChannel { id, name, kind, state: StreamState, direct_slots, scope }` (`aw-transport/src/node.rs`). `StreamState` holds the host's name, the track list (`TrackInfo { name, sending, available, muted }`) and `video: Option<VideoDesc { width, height, fps }>`, which is `None` while no picture runs. `scope` is the group or voice room the channels are shared with (`set_share_scope`); only members of that scope may see or watch them.

Channels are announced by pull. Every node polls every linked member every `POLL_EVERY` = 2 s with `POST /v1/node` and gets a `NodeStatus` that lists `channels: Vec<ChannelInfo>` and `relays: Vec<RelayInfo>` (see section 7.1). `status_for` hides scoped channels from non-members.

### 2.2 Going live

`go_live` (`host.rs`) does three things:

1. It sets `Outlet::link` to a new `LiveLink { generation, media, channels, started }`. Audio tracks read this for every packet, so going live never restarts capture.
2. It sets `HostShared::live`.
3. It calls `studio::publish`, which builds the `OwnChannel` list from every available channel (never the Studio's program) and passes it to `Node::set_channels`. It also fills `live_channels`, the list every audio packet is sent to.

`end_live` clears the link and publishes an empty list. The node then ends each dropped channel and sends `Control::Ended` to its viewers.

On the page, `shareSources` in `lib/share.ts` drives this for a call: it applies the quality, creates audio tracks, adds and removes channels, sets the share scope, and calls `go_live`.

### 2.3 The supervisor: starts on the first taker, stops 10 s after the last

A thread named "studio" (`studio::supervise`) runs `tick` every `TICK` = 250 ms. Each tick:

1. Refreshes this PC's HEVC status (`hevc::refresh`).
2. Reads `node.viewers()`, the Studio preview's channel, the open looks, the output's channel, and the preset with its generation.
3. For each slot with a running picture, stops it if the pipeline ended by itself, if the preset generation changed (encoded pictures only), if the source changed, or if an external source switched between pass-through and re-encode.
4. Decides whether the slot is **wanted**: `live && available && any viewer seat has this channel`, or the Studio previews it, or an output sends it, or a look (`look_channel`) shows it.
5. A wanted slot with no picture is started, unless it failed less than `RETRY_FAILED` = 5 s ago or the encode limit is reached.
6. An unwanted slot with a picture gets `unwanted_since` set. Once that is `LINGER` = 10 s old, the picture is stopped. A viewer who steps away and back within 10 s does not wait for the encoder again.
7. Starts or stops the share's audio tracks (`ensure_audio`): they run while any channel other than the Studio's program runs.
8. Publishes the channels again and takes thumbnails that are due.

The transport has no "first taker" event. The rule is this polling of the seat list. A seat held for a dropped viewer (up to `SEAT_GRACE` = 120 s, section 7.5) is still in the list, so a channel whose only viewer lost its connection keeps encoding for the grace time plus the linger.

### 2.4 The limit of five encodes

`MAX_RUNNING` = 5 counts encoder sessions, not channels. A stream passed through from an external source uses none. The Studio's program counts as two, because its preview has an encoder of its own. A wanted channel that would exceed the limit is not started and its `error` says "At most 5 channels can run at once; this one starts when another stops." The code comment gives the reason: about seven hardware encoder sessions at once crash the test PC's driver now and then.

### 2.5 Starting one picture

`start_slot` calls `start_pipeline`. An external source in pass-through mode becomes `Picture::Passed`. Everything else becomes `Picture::Encoded(VideoPipeline)` with these `VideoSettings` for a call share:

| Setting | Value for a share |
|---|---|
| `max_height`, `fps`, `bitrate_kbps` | from the preset |
| `scale_bitrate` | true (`presets::bitrate_for`) |
| `encoder` | `EncoderChoice::Automatic` |
| `canvas` | none (the picture keeps its own shape) |
| `scale` | `ScaleQuality::Fastest` |
| `keyframe_interval_s` | 10 |
| `tuning` | `Tuning::live()` |
| `codec` | a closure calling `hevc::share_codec(node, id)` |

The Studio's program takes its values from Settings instead (`program::encode_for`) and adds `ProgramHooks`.

The pipeline's sink (a closure in `start_pipeline`) receives each `VideoEvent::Frame` and:

- sends it to viewers with `media.video(id, VideoFrame { data, keyframe, captured })` if the channel is live; `captured` is `None` for a repeat, so repeats stay out of viewers' delay figures;
- sends it to every running output for that channel;
- hands it to the Studio's recording (`program::record_video`);
- sends it to the Studio preview and to looks (`preview_frame`).

After a successful start the slot's keyframe flag is set, so whoever waits gets a keyframe from the new encoder.

## 3. Capture

### 3.1 Methods and how one is chosen

`Capture::open(gpu, target, options)` (`capture/mod.rs`) takes a `Target` (`Monitor(Option<usize>)` or `Window(isize)`) and `CaptureOptions { fps, method, outline }`. `Method` is `Dxgi` (the default) or `Wgc`. The function `ways` gives the order tried:

| Method | Target | Order |
|---|---|---|
| `Wgc` | any | Windows Graphics Capture |
| `Dxgi` | monitor | (AMD Direct Capture if `amd::possible`), Desktop Duplication, Windows Graphics Capture |
| `Dxgi` | window | cut out of the duplicated screen or printed, then Windows Graphics Capture |

`Capture::way()` reports the one in use: "AMD Direct Capture", "Windows Graphics Capture", "Desktop Duplication", "Desktop Duplication, cut out" or "PrintWindow". When an earlier way failed and Windows Graphics Capture took over, `note()` says why, and adds "outline and all" where Windows cannot leave the border out.

A call share uses one choice for everything (`tracks::share_capture`, setting `video.capture`, set on the page by `CaptureMethod.svelte` through `set_share_capture`). Each Studio source has its own.

The model is pull. `Capture::take()` returns the newest picture or `None`; `wait(timeout)` blocks until one arrives. A `Frame` holds the BGRA texture, the content size, and a guard that keeps the texture from being reused until the next `take`.

### 3.2 Desktop Duplication (DXGI)

The code is in `capture/duplication/`.

- One `Desk` exists per device and monitor, kept in the global `DESKS`. A whole-screen capture and every window cut from that screen share one `IDXGIOutput1::DuplicateOutput`.
- The thread "screen capture" calls `AcquireNextFrame(0)`, never with a blocking timeout. On a timeout it sleeps `POLL` = 1 ms and retries for up to `WAIT_MS` = 40 ms. The comment records why: a blocking wait holds the device lock, and with a still desktop a stream fell to 12 pictures a second.
- Each new desktop frame is copied whole (`CopyResource`) into the desk's own BGRA "clean" texture. Dirty and move rectangles are not used.
- The pointer is drawn by the app, not taken from the duplication. `Painter::pointer` reads the cursor with `GetCursorInfo`, renders it with `DrawIconEx` on black and on white, and builds an "over" texture and, for inverting cursors, an "inverts" texture. Shapes are cached per cursor handle.
- A rotated monitor is drawn through a shader with a 2x2 matrix (`Turn`).
- If the duplication is lost, the thread sleeps 100 ms and duplicates again. A monitor missing for more than `MISSING` = 3 s ends the capture.
- Pictures are drawn into a pool of 3 textures (`Pool`). A texture that is held or was published last is not reused. If none is free the picture is dropped without a message.
- Pacing: `set_rate(fps)` stores a wait of 0.9 frame intervals. A watcher draws only when a picture is due, and otherwise notes that it missed one, so the next change is delivered as soon as it is due.
- HDR is not handled. The duplication is always `B8G8R8A8_UNORM`.

### 3.3 A window under DXGI

`Windowed` (`duplication/window.rs`) classifies the window on the thread "window capture" (`look()`): gone, hidden, covered, or clear.

**Clear** means: not cloaked, not layered (or layered with alpha 255), wholly inside one monitor, and nothing above it in Z-order overlapping its frame. The walk up the Z-order is capped at 4000 windows. The target app's own popups and windows it owns do not count as covering.

- While clear, a `Crop` watcher copies the window's rectangle out of the desk's clean texture. A picture goes out only if the look was the same before and after the frame and the frame was presented at least `SETTLE` = 0.5 s after the window last changed. Any window being minimized or restored anywhere resets the settle clock.
- Otherwise the window is printed with `PrintWindow(PW_RENDERFULLCONTENT)`, at most `RATE` = 10 prints a second over all printed windows together (the static `TURN`). An identical print is not sent again.
- If the first print fails or is all black, and the window cannot be cut out either, `unfit` is set and `Capture::take` swaps the source for Windows Graphics Capture.

Other timings: `IDLE` 100 ms, `POLL` 15 ms, `LEAVE` 2 s (covered this long gives up the desk seat), `RETRY` 5 s.

### 3.4 Windows Graphics Capture (WGC)

`Graphics` (`capture/wgc.rs`):

- The item comes from `IGraphicsCaptureItemInterop::CreateForMonitor` or `CreateForWindow`.
- The frame pool is `Direct3D11CaptureFramePool::CreateFreeThreaded`, format `B8G8R8A8UIntNormalized`, `BUFFERS` = 3.
- The `FrameArrived` handler keeps only the newest frame.
- With `outline` false it asks for borderless access once per process and calls `SetIsBorderRequired(false)`. Windows 11 honors this. Windows 10 always draws the border (`graphics_hides_outline()` tells the page).
- `SetIsCursorCaptureEnabled(true)` and `SetMinUpdateInterval(0.9 intervals)` are called and their results ignored.
- A content size different from the pool's recreates the pool. The `Closed` event and `IsWindow` detect a closed window.

WGC delivers a picture at the screen's rate whether or not anything changed. `capture/same.rs` handles that: `Same::ask` draws both textures through a pixel shader that discards equal pixels, inside an occlusion query. A count of 0 means the picture is unchanged and it is dropped. The answer is waited on for `SOON` = 2 ms. A later answer parks the picture; after `LATE` = 60 ms it counts as new, and pictures are then taken without asking for `UNASKED` = 2 s.

### 3.5 AMD Direct Capture

`capture/amd.rs` uses the AMF component `AMFDisplayCapture` through hand-written vtables, loaded from `amfrt64.dll` (at least version 1.4.24.0). It is tried first for a monitor on an AMD card under the DXGI method. Its surfaces are borrowed as Direct3D 11 textures without a copy. The file's header says it has not been run on an AMD card.

### 3.6 Cameras and other sources

`VideoSource` also has `Camera(id)` (`aw_file::CameraReader`, Media Foundation), `External(input)` (`external::ExternalPlayer`) and `Scene` (the Studio). A camera is started early in `encode_loop` so it warms up while the converter and encoder are made; `first_picture()` is waited for last.

`camera_controls.rs` exposes a camera's own settings (brightness, exposure, focus and so on) through `camera_controls`, `set_camera_control` and `reset_camera_controls`. Values are saved per camera under `camera.controls` and applied again whenever the camera is opened.

### 3.7 What ends a source

`Main::lost()` reports a closed window, an unplugged camera or a sender that stopped. The pipeline sends `VideoEvent::SourceLost` once and keeps sending the last picture, so a live stream carries on until the host picks something else. A window keeps the picture size it started with. If it is resized, the converter fits it inside with black around it.

## 4. The zero-copy GPU path

### 4.1 The device and realtime GPU priority

`Gpu::new(priority)` or `Gpu::on_adapter(luid, priority)` (`gpu.rs`) creates a Direct3D 11 device with `BGRA_SUPPORT | VIDEO_SUPPORT` and turns on `ID3D11Multithread` protection.

`GpuPriority` is `Off`, `High` or `Realtime`. `apply_gpu_priority` calls `D3DKMTSetProcessSchedulingPriorityClass` (realtime, falling back to high) and `IDXGIDevice::SetGPUThreadPriority(7)`, then reads the class back. `Gpu::priority` is a string such as "class realtime, thread +7". No privilege is requested. The class applies to the whole process and is never lowered again.

Every video pipeline asks for `Realtime`. Thumbnails use `Off`. The HEVC direct view uses `High`. The recorded reason (`gpu.rs`): at normal priority a running game quadruples encode latency.

### 4.2 Conversion to NV12

`Nv12Converter::with_quality(gpu, in_w, in_h, out_w, out_h, fps, quality)` (`nv12.rs`) sets up the Direct3D 11 video processor:

- Input is RGB full range. Output is BT.709, nominal range 16 to 235. This is the only color mode.
- `ScaleQuality` maps to the processor's usage: `Fastest` to optimal speed, `Balanced` to playback normal, `Sharpest` to optimal quality.
- `fit_rect` places the content centered inside the output with all edges on even pixels and a black background.
- Output goes to a ring of `RING_SIZE` = 8 NV12 textures, used in turn. Nothing checks that the encoder has let a texture go. The comment says the encoder releases each within a frame or two in low-latency mode.
- `load_direct(texture, w, h)` makes an input view on the capture's own texture, so the capture is read where it lies (cache of `DIRECT_VIEWS` = 8). If the driver refuses, it prints once and copies from then on. `load`, `load_content` and `load_slice` copy into the converter's own texture.
- `convert()` runs `VideoProcessorBlt` and then `Flush()`. Without the flush the encoder waits.

### 4.3 The pipeline thread

`VideoPipeline::start` (`pipeline/video.rs`) spawns a thread named "video" and waits up to 15 s for it to report `VideoInfo`. The thread runs `encode_loop`:

1. Start Media Foundation and call `timeBeginPeriod(1)`.
2. Choose the encoder plan (section 5.1). The card for the device depends on it.
3. Make the device at realtime priority.
4. Open the source.
5. Work out the encoded size: `presets::fit(capture_w, capture_h, max_height)` scales down to the preset's height, never up, always to even numbers.
6. Work out the bitrate (`presets::bitrate_for`, section 5.4).
7. Make the converter and open the encoder.
8. Report `VideoInfo` and log how long each step took.
9. Clear a stale keyframe request and run `pump`.
10. Shut down in the fixed order of `Parts::shut_down`.

`pump` is one loop:

- A picture is taken from a capture only when one is due (`now >= last_submit + 0.9 * interval`). A screen at 144 Hz feeding a 60 fps stream is therefore not copied 144 times a second.
- The NV12 texture is submitted with the clock's time as its sample time. `in_flight` maps that time to the capture time and to whether the picture is a repeat.
- Encoder output is polled every pass. While a picture is in the encoder the loop calls `Encoder::pause()` (a 1 ms sleep) instead of waiting for the next deadline.
- The next picture is due one interval after the last was due, not after it was sent. Only a gap of a whole interval or more restarts the count from now. The comments record the measurements behind this: counting from after the draw gave 57 fps for 60, counting from now alone gave 63.

**Repeats.** A share owes nobody a steady rate:

- For three intervals after the last new picture, nothing is repeated. A film at 24 pictures a second is sent as 24.
- Up to `STILL_AFTER` (0.5 s) after the last new picture, the last one is repeated at the full rate, which lets the encoder sharpen it.
- After that, it is repeated every `STILL_REPEAT` (0.25 s). A viewer takes 3 s without pictures for a lost stream, so four a second keeps it alive.
- A requested keyframe does not wait.

The Studio's program repeats at the full rate only while an output takes it (`ProgramHooks::steady`).

**Shutdown order** (`Parts::shut_down`, the comment says 75 runs without a crash): stop the capture, wait for the card to go idle (500 ms), close the preview encoder, release the capture, drain the encoder (1 s), release the converter while the encoder is alive, release the encoder, wait idle again, release the device.

## 5. Encoding

### 5.1 Choosing an encoder

`EncoderChoice` is `Automatic`, `Hardware { adapter, name }` or `Software`. `Encoders::here()` lists what the PC has: `list_encoders` enumerates Media Foundation's hardware H.264 encoders per graphics card with `MFTEnum2` and the card's LUID, then adds Windows' software encoder if present.

`Encoders::plan(choice)` returns an `EncoderPlan { card, hardware, note }`:

- **Automatic**: a hardware encoder on the default card, else one on another card (the device is then made on that card), else software.
- **Hardware**: the named encoder on the card with that LUID, else the same name on any card (a LUID changes when the PC restarts), else as Automatic with a note.
- **Software**: no hardware.

`open_encoder` then tries in this order:

1. If the stream is to be HEVC: a plugin's encoder program with the role `video.hevc-encoder`. If none is on or it refuses, the stream is H.264 with a note.
2. If a hardware encoder is planned and a plugin with the role `video.h264-encoder` is on: that plugin's program. If it stops later, its `fallback` opens `HwEncoder`, then `SwEncoder`.
3. `HwEncoder::new` for the planned hardware encoder.
4. `SwEncoder::new`.

`VideoInfo::encoder_note` carries the reason whenever the running encoder is not the one chosen. A debug build can force the choice with `AW_ENCODER=software|automatic`.

Call shares always use Automatic. The page's `lib/encoders.ts` and the `list_encoders` command serve only the Studio's settings.

### 5.2 The hardware encoder

`HwEncoder` (`aw-encode/src/h264.rs`) wraps the card vendor's asynchronous Media Foundation transform. The app has no vendor-specific code: no branch reads the vendor ID.

Setup, in order: activate the transform, require and unlock async mode, set `MF_LOW_LATENCY`, require Direct3D 11 awareness, hand over a DXGI device manager built on the pipeline's device, apply the codec settings, set the output type (H.264, bitrate, size, frame rate, profile), set the NV12 input type, and start streaming.

`configure_codec` sets these through `ICodecAPI`. Each is a hint; a refusal prints a note and is not fatal.

| Property | Value |
|---|---|
| `AVLowLatencyMode` | true, always |
| `AVEncCommonRateControlMode` | CBR, peak-constrained VBR, or quality (`RateControl`) |
| `AVEncMPVGOPSize` | `fps * max(keyframe_interval_s, 1)` |
| `AVEncMPVDefaultBPictureCount` | 0, always |
| `AVEncCommonMeanBitRate` | `bitrate_kbps * 1000` (CBR and VBR) |
| `AVEncCommonMaxBitRate` | VBR only: `max(peak, bitrate) * 1000` |
| `AVEncCommonQuality` | quality mode only, 1 to 100 |
| `AVEncCommonQualityVsSpeed` | `Tuning::quality_vs_speed`, if set |
| `AVEncVideoMaxNumRefFrame` | `Tuning::max_references`, if set |

The profile is tried as asked, then Main, then Constrained Baseline. The H.264 level and a VBV buffer size are not set for hardware.

`Tuning::live()`, used for every share, is CBR with `quality_vs_speed: Some(0)`, `least_delay: true`, `max_references: Some(1)` and profile High. `least_delay` and `two_pass` reach only a plugin's encoder program.

Frames are submitted as `MFCreateDXGISurfaceBuffer` samples wrapping the NV12 texture, without a copy. `METransformNeedInput` events give input credits; `wants_input()` is true while credits remain. `force_keyframe()` sets `AVEncVideoForceKeyFrame`. A keyframe is detected by `MFSampleExtension_CleanPoint`. There is no way to change the bitrate of a running encoder: a change means a new encoder (`Parts::retune`), which starts with a keyframe.

Teardown: `finish(timeout)` drains, and `Drop` ends streaming, detaches the device manager, calls `IMFShutdown::Shutdown` and `ShutdownObject`. The comments record that skipping these crashed on teardown.

### 5.3 The software encoder and slices

`SwEncoder` (`software.rs`) is Windows' own H.264 encoder on the processor, a synchronous transform that takes NV12 in system memory.

- **Readback**: `submit` copies the picture into one of `STAGING` = 2 staging textures and flushes. `read_back` maps it with `DO_NOT_WAIT` and copies the rows into a memory buffer. Encoding runs on the pipeline thread inside `poll` and `submit`.
- **Slices**: the encoder ignores its own thread count, so threads are driven by slices. `AVEncSliceControlMode` = 0 (by macroblocks) and `AVEncSliceControlSize = ceil(macroblocks / threads)`. `worker_threads()` is half the logical processors, clamped to 3..=8, or `AW_SW_THREADS`.
- **Rate**: on top of `configure_codec` it sets `AVEncCommonBufferSize` to half a second of bits, `AVEncCommonMaxBitRate` to the bitrate, and `AVEncVideoMaxQP` = 51.
- **Parameter sets**: `with_parameter_sets` puts the remembered SPS and PPS into any keyframe that lacks them, after a leading access unit delimiter.

### 5.4 Presets and bitrate

`presets.rs` defines the three built-in presets. A Custom preset is saved as an encoder profile named "Custom".

| Id | Label | `max_height` | `fps` | `bitrate_kbps` |
|---|---|---|---|---|
| `low-latency` (default) | Low latency | 720 | 60 | 3 000 |
| `balanced` | Balanced | 1080 | 60 | 8 000 |
| `quality` | Quality | 2160 | 60 | 18 000 |

Custom limits (`check_custom`): height 240 to 4320, frame rate 5 to 240, bitrate 500 to 100 000 kbit/s.

`bitrate_for` leaves presets up to 1080p alone. A preset above 1080p states the bitrate for a 16:9 picture at its full height. A smaller picture gets `bitrate * (pixels / full)^0.5849625`, clamped at the bottom to a 1080p picture's pixel count, rounded to 100 kbit/s. The curve makes 18 Mbit/s at 4K equal 8 Mbit/s at 1080p. Examples from the tests: 3440x1440 gets 13 300, 2560x1440 gets 11 200.

The picker offers frame rates 5, 24, 30 and 60 (`FPS_CHOICES`). A lower rate than the preset's is saved as a Custom preset with `bitrateAt`: `bitrate * (fps / preset fps)^0.6`, at least 1000 kbit/s.

A change of preset bumps the generation in `HostShared::preset`. The supervisor restarts every encoded picture on its next tick. Viewers stay connected.

### 5.5 Which card the app runs on

`gpu_preference.rs` reads and writes Windows' own per-program graphics preference: the value named by the program's path under `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`, text such as `GpuPreference=2;`. `Preference` is `Auto`, `Saving` (1) or `Performance` (2). Other entries in the text are kept. `Auto` removes the entry. A change takes effect at the next start; `View::pending` says so.

### 5.6 Audio encoders

- `opus.rs`: `OpusTrackEncoder`, 48 kHz stereo, `FRAME_SAMPLES` = 960 (20 ms), low-delay application, in-band FEC on. Share tracks use `OPUS_BITRATE` = 128 000 bit/s each.
- `aac.rs`: Windows' AAC-LC encoder, 48 kHz stereo, 1024 samples a frame, raw frames (no ADTS), bitrates 96, 128, 160 or 192 kbit/s, `ENCODER_DELAY` = 1024 samples. Used for clips and for outputs.
- `pcm.rs`: `Convert` resamples and downmixes to 48 kHz stereo by linear interpolation.

## 6. Audio tracks

### 6.1 The model

A share has up to `MAX_TRACKS` = 6 audio tracks (`tracks.rs`). The frame format and the page take up to 8; the comment says six keeps the rail usable. Each track is one of:

| Kind (`TrackKind`) | Captures | WASAPI source |
|---|---|---|
| `Desktop` | everything the PC plays except Anchor Watch | `Source::ExcludeTree(own sound root)` |
| `App` | one app's whole process tree, by executable name | `Source::IncludeTree(root)`, or `Source::Pipe` where a plugin says the program sends its own sound |
| `Input` | a microphone or other input | `Source::Input(id)` or `Source::DefaultMicrophone` |

`resolve` decides what a track captures right now. The tree left out of the Desktop is the web view's, found with `processes::sound_root`, because Windows does not count the web view's audio process as part of the app's tree. An app track for an app that is not running reports `Note::Waiting` and picks the app up when it starts.

Tracks can be added and removed only while not live (`add_audio_track`, `remove_audio_track`): each viewer's connection is negotiated with one audio section per track that existed when it joined. With `voice.autoTracks` on (the default), `share.ts` makes a Desktop track for each shared display and an app track for each shared window. If that needs a new track while live, it ends the live session first and goes live again.

### 6.2 Who hears what

Every track is sent to every live channel, so the rewind cache and clips have all of them. What a viewer hears is decided by `TrackInfo::muted`, computed per channel in `HostShared::track_infos_for`:

| `plays` value | Muted for viewers of a channel? |
|---|---|
| `"always"` | never |
| `"muted"` | always (still sent, kept for clips) |
| `"source"` (default) | unmuted only with its own kind of picture: Desktop with a monitor, an app track with a window of that app, an input with a camera |

`clips_only` forces `"muted"` for every input track and for an app track on `Anchor Watch.exe`: the people watching are in the call and hear those already.

The page applies the flag (`StreamView.svelte`). It also mutes every track when the streamer runs on the viewer's own PC (`sameMachine`). There is one volume for all tracks of a stream, kept per streamer.

### 6.3 Capture and sending

`AudioTrack::start` (`pipeline/audio.rs`) runs one `Capture` thread per track:

1. `resolve` is asked again every `RESOLVE_EVERY` = 2 s, or at once when `recheck` is set. A different answer restarts capture on the new source.
2. `capture_shared` captures with a 10 ms buffer. An app's sound is captured once per process tree (`shared::take`) and fanned out to every taker, because Windows lets only one capture take an app's sound. A taker more than `BEHIND` = 128 packets behind is dropped.
3. A microphone's samples are zeroed while `MIC_MUTED` is set.
4. The track's gain (0 to `MAX_GAIN` = 4.0) is applied and clamped.
5. `LevelWindow` reports peak and RMS every 50 ms to the page.
6. `TrackEncoder::push` encodes Opus while live. A new live generation gets a fresh encoder. The RTP timeline follows the live session's clock (`LiveLink::started`): a gap is skipped with `OpusTrackEncoder::skip`, so viewers hear a gap, not a jump. A track with Send off also only advances the clock.
7. Each packet's capture time is the WASAPI timestamp of its first sample, extrapolated to the Opus frame.
8. `LiveLink::audio` sends the packet to every live channel with `MediaSender::audio(channel, track, frame)`.

WASAPI details (`aw-capture/src/audio.rs`): shared mode, event driven, 48 kHz stereo float (or 16-bit), with Windows doing all conversion. Process loopback uses `ActivateAudioInterfaceAsync` with `AUDIOCLIENT_ACTIVATION_PARAMS`. There is no device-change notification: an unplugged device ends the capture with an error and the thread tries again after 2 s.

## 7. Transport: from host to viewer

### 7.1 Messages

Signaling messages are JSON, sent as `POST /v1/<name>` over TCP, as datagrams on the media socket, through a rendezvous server, or forwarded by a friend (`Route::Direct`, `Udp`, `Rendezvous`, `Via`).

| Message | Defined in | Fields that matter here |
|---|---|---|
| `NodeAsk` / `NodeStatus` | `aw-proto/src/node.rs` | `channels`, `relays`, `shows_hevc`, `shares_hevc`, `host_time_ms` |
| `ChannelInfo` | `node.rs` | `id`, `name`, `kind`, `state`, `thumb` (version, 0 is none), `direct`, `direct_slots`, `dedicated`, `scope` |
| `RelayInfo` | `node.rs` | `streamer`, `channel`, `parent`, `latency_ms`, `children`, `free` |
| `ThumbAsk` / `Blob` | `node.rs` | `channel`; answer `mime`, `base64` |
| `HostInfo` | `aw-proto/src/lib.rs` | `version`, `state`, `host_time_ms` |
| `JoinRequest` | `lib.rs` | `version`, `code`, `viewer_name`, `offer` (SDP), `session_token`, `channel`, `streamer`, `dedicated`, `node`, `token` |
| `JoinResponse` | `lib.rs` | `viewer_id`, `answer` (SDP), `state`, `session_token` |
| `LeaveRequest` | `lib.rs` | `viewer_id`, `session_token` |
| `Refusal` | `lib.rs` | `reason` (`WrongCode`, `Full`, `Ended`, `TooOld`, `BadRequest`, `Busy`), `message` |
| `Control` (data channel "control") | `lib.rs` | `State { state }`, `Ended`, `Moved` |

`PROTOCOL_VERSION` is 3 and must match exactly.

### 7.2 The media session

The WebRTC library is str0m 0.25 with Windows' own cryptography. One `RtcHost` per node owns one UDP media socket (plus an IPv6 one) and one session per viewer, all driven by the thread "rtc host". Each hop is its own ICE, DTLS and SRTP session.

`rtc::config()` is shared by both ends: H.264, H.265 and Opus enabled, header extension 14 is the absolute capture time, and the video reordering buffer is 4096 packets.

A join, step by step:

1. `Node::watch(WatchRequest { streamer, channel, dedicated }, on_event)` picks a parent (section 7.4).
2. The viewer asks the parent for `info` and gets `HostInfo`.
3. The viewer binds a UDP socket and gathers candidates: host, server-reflexive from STUN when the host is on another network, and relayed if a TURN allocation succeeded.
4. The viewer makes the offer: one receive-only video section, one receive-only audio section per track, and the data channel "control".
5. The parent checks the code, identity, scope and slots, then `Sessions::admit` gives a seat and the SDP answer.
6. The viewer starts its reader and session threads.

The host uses ICE-lite for viewers on its own network and full ICE otherwise. The comment in `host.rs` records the reason for ICE-lite: without it the first DTLS packet could be lost and connecting took 0.8 to 1.2 s.

### 7.3 Packets, keyframes and loss

The app gives whole access units to `MediaSender::video(channel, VideoFrame { data, keyframe, captured })` and whole Opus packets to `MediaSender::audio(channel, track, AudioFrame { data, rtp_time, captured })`. str0m packetizes (single NAL, STAP-A, FU-A) and the viewer's side reassembles. The repository sets no MTU.

- The video RTP timestamp is 90 kHz from the moment the frame was queued. The capture time travels separately in the absolute capture time extension, and only when `captured` is set.
- Audio RTP time is the app's 48 kHz sample count.
- The viewer converts the capture time to its own clock with the offset estimated from `host_time_ms` during `info`.

**Pacing.** There is none of the app's own. Bandwidth estimation is not enabled. Each frame is written to every viewer of the channel and all resulting datagrams are sent at once. A keyframe leaves as one burst. A slow viewer gets no lower bitrate and no dropped frames. The queue from the pipeline to the session thread is unbounded. What the code comments call pacing elsewhere (outputs to servers) is not part of this path.

**Loss.** Retransmission (NACK and RTX) is str0m's default behavior. On top of it, `viewer.rs` does this in `on_media`:

1. A session starts with `waiting_for_keyframe` set.
2. A picture that str0m marks as not contiguous sets it again and counts a freeze.
3. While waiting, every non-key picture is dropped and a PLI is sent, at most once per `KEYFRAME_RETRY` = 500 ms.
4. The first keyframe clears the wait.

**Keyframes on the host.** Each channel has one `Arc<AtomicBool>` installed with `Node::set_keyframe_flag`. The session thread sets it when a viewer connects, when any PLI or FIR arrives, and when a viewer has not yet been sent a keyframe. The pipeline swaps it to false at the top of each pass and forces a keyframe on the next picture. Requests merge: one keyframe serves everyone. The flag outlives pipeline restarts. The scheduled keyframe interval for shares is 10 s, so in practice keyframes come on request.

**Silence.** A viewer that gets no media for `MEDIA_SILENCE_LIMIT` = 3 s treats the stream as lost (15 s, `RESTART_SILENCE_LIMIT`, while the state says the picture is restarting). The host drops a connected viewer that is silent for `VIEWER_SILENCE_LIMIT` = 6 s.

### 7.4 The relay tree

A viewer of a channel passes it on. This keeps the streamer's upload at one copy of each channel.

**Slots.** A streamer serves `direct_slots` viewers per channel directly; the app passes `DEFAULT_DIRECT_SLOTS` = 1. A viewer passes a channel on to `relay_slots` others; the app passes `DEFAULT_RELAY_SLOTS` = 2. A **dedicated** stream (`WatchRequest::dedicated`, used for game shares) comes straight from the streamer and does not count against its direct slots. All sessions of one node, own channels and passed-on ones together, are capped by `MAX_VIEWERS` = 8 (`host.rs`).

**Forwarding.** When a node watches a channel it inserts a `RelayEntry` under a new key (from `RELAY_KEY_BASE` = 1 000 000 upward) and shows it in its status as a `RelayInfo`. `relay_sink` feeds each reassembled picture and Opus packet into the node's own `MediaSender` under that key. The encoded data is not changed, but it is packetized and encrypted again for each child. The capture time is carried on. The relay measures capture-to-arrival latency over the last 120 pictures and publishes the median as `latency_ms`.

**Choosing a path.** The viewer decides, in `pick()`, from statuses that can be 2 s old:

1. Candidates are the streamer (if the request is dedicated, or it has a free direct slot and has not just refused) and every online member whose status lists a relay of the same streamer and channel with `free > 0`.
2. A candidate downstream of this node is excluded: `downstream_of_me` follows `parent` links for up to 32 hops.
3. `choose_parent` scores each: `latency_ms + rtt_ms / 2`, minus `PREFER_RELAY_MS` = 2.0 for a relay. The lowest wins. `rtt_ms` is the smallest of the last 5 poll round trips.
4. Up to four tries are made, after 0, 600, 1300 and 2500 ms (`FIRST_TRIES`). A `Full` refusal marks that parent and tries again. Only the last try falls back to asking the streamer for a dedicated stream.

There is no depth limit.

**Repair.**

- A relay that stops watching on purpose sends `Control::Moved` to its children. A child treats that as "rejoin at once" and runs `pick` again.
- A relay that stalls or vanishes is noticed by the 3 s silence limit or by ICE. The child's `Supervisor` rejoins with `BACKOFF` of 0.5, 1, 2, 5 and then 10 s, running `pick` before each try and avoiding the last parent.
- If rejoins keep coming for `DEDICATED_AFTER` = 4 s, the child asks the streamer for a dedicated stream.
- An upstream `Reconnecting` is passed to children as a state with `video: None`, which gives them the 15 s limit. That is for a blip: once the relay has been without the channel for `SEND_ON_AFTER` = 2 s it sends its children `Control::Moved`, and says it has no free slot until it is back.
- A relay whose own watch ends for any reason but the streamer ending it (`EndReason::HostEnded`) sends `Control::Moved`, not `Ended`: the children ask around, and whoever they ask says if the channel is over.
- A rejoin answered `Full` ("no room here") marks that parent and chooses again. For the first `NO_ROOM_QUICK_TRIES` = 10 such answers in a row the wait before the next try is at most `NO_ROOM_WAIT` = 1 s; after those the `BACKOFF` waits apply.
- After joining `NO_PATH_TRIES` = 2 times without ever carrying media, the watch ends with `EndReason::NoPath`.

**Moving nearer while watching.** After every round of polls each watch is looked at again (`reorder`). It leaves its parent (telling it, so the seat is free) and joins the nearest node when another is at least `REORDER_GAIN_MS` = 25 ms nearer by the same score, has been for `REORDER_HOLD` = 20 s (plus up to 10 s by the node's ID, so two nodes do not move at once) on every look, and the watch has been up with its parent for `REORDER_REST` = 60 s. Only measured values count; a dedicated watch never moves. Nodes do not trade places: the streamer's own slot goes to whoever asked first until it comes free.

**Keyframes through relays.** For a passed-on channel the node installs the upstream session's keyframe flag as the channel's flag, so a child's PLI becomes a PLI to the relay's own parent, up to the streamer.

`relay.rs` is something else: a TURN client used on the media socket when two peers cannot reach each other.

### 7.5 Seats and status

A seat that was connected once is held for `SEAT_GRACE` = 120 s after a drop, so a rejoin with the same `session_token` gets the same viewer id. A seat that never connected is freed after `CONNECT_LIMIT` = 15 s.

`ViewerStatus` (host side, one per seat): `id`, `name`, `connected`, `reconnecting`, `seconds`, `frames_sent`, `keyframe_requests`, `quiet_ms`, `relayed`, `channel`, `dedicated`, `node`. `WatchStats` (viewer side): `video_frames`, `keyframes`, `frames_skipped`, `keyframe_requests`, `audio_packets`, `reconnects`, `relayed`, `rendezvous`, `loss_percent`, `freezes`. Neither has a bitrate or a round-trip time.

## 8. Watching

### 8.1 Subscriptions

`watch.rs` keeps one `Watching` per watched channel, keyed by a subscription number (`sub`). At most `MAX_WATCHED` = 6 channels are watched at once; joins in progress count (`Subs::pending`). The first channel watched is the **focused** one, which commands that name no channel act on.

`watch_channel` (command), step by step:

1. Reserve the place and, if it is the first, the focus claim (`Reservation`, released on any early return).
2. If `record` is true, open the rewind cache on first use and begin a session (`begin_recording`). The page passes `record: !cam`, so a face cam is not recorded.
3. Create a `Playback` whose output closure first offers each message to `Direct::take` (HEVC, section 9) and otherwise sends it to the page's `media` channel.
4. Call `Node::watch` with `event_sink`.
5. Give the playback the session's keyframe requester.
6. Return `WatchInfo { sub, streamer, channel, state, parent, sameMachine, clockUncertaintyMs, focused }`.

`event_sink` turns each `WatchEvent::Video` and `WatchEvent::Audio` (tracks 0 to 7) into an `aw_cache::Record` stamped with the arrival time and hands it to `Playback::on_media`. Connection events go to the page as JSON on the `events` channel: `connected`, `state`, `reconnecting { attempt, retryInMs }`, and `ended` with reason `hostEnded`, `lost`, `noPath` or `refused`.

Other commands: `stop_watching`, `focus_channel`, `retarget_channel`, `watched`, `playback_state`, `playback_control`.

### 8.2 The message to the page

`pipeline/frame.rs` defines the one binary format used for watched streams, the Studio preview and looks. `HEADER_LEN` = 24, little-endian:

| Bytes | Field |
|---|---|
| 0..4 | sequence number (u32), counted per stream |
| 4 | flags: `FLAG_KEYFRAME` 1, `FLAG_REPEAT` 2, `FLAG_PREROLL` 4, `FLAG_JUMP` 8 |
| 5 | stream: 0 video, 1.. audio track + 1, 255 a batch (`STREAM_BATCH`) |
| 6..8 | padding |
| 8..16 | capture time, ms since the Unix epoch (f64, NaN if unknown) |
| 16..24 | send time, same clock (f64) |
| 24.. | one access unit in Annex B, or one Opus packet |

A batch's payload is messages back to back, each after its u32 length. Preroll pictures go in batches of about `BATCH_BYTES` = 512 KiB, because each message to the web view has a fixed cost.

There is no separate configuration message. The decoder is configured from the SPS inside a keyframe.

### 8.3 The page's player

`StreamDecoder` (`lib/decoder.ts`):

- `unbatch` splits batches; `parseMessage` reads the header. The send time is not read.
- `codecFromSps` finds the SPS and builds the codec string `avc1.PPCCLL` from its three bytes.
- `VideoDecoder.configure({ codec, hardwareAcceleration: 'prefer-hardware', optimizeForLatency: true })` with no `description`, so Annex B is passed as it is. The decoder is reconfigured when a keyframe's SPS gives another string, and reset on a keyframe with the jump flag.
- Decoding starts only on a keyframe. The chunk's timestamp is `seq * 1000`.
- Each decoded frame is drawn at once in the output callback with `drawImage` on a 2D canvas (`alpha: false, desynchronized: true`) and closed. There is no frame queue and no `requestAnimationFrame`.
- Preroll frames are decoded and closed without drawing.
- `stats()` gives fps, the median latency over the last `WINDOW` = 120 pictures (drawn minus captured; repeats left out), counts, the codec, bitrate and the last error.
- A decode error is stored as text. The page does not ask for a keyframe on an error; only the back end does (on loss, on going live, on retargeting).
- HEVC is not decoded here. `isHevcKeyframe` only sets an error text.

`StreamAudio` (`lib/audio.ts`):

- One `AudioContext` at 48 kHz with `latencyHint: 'interactive'`, one track object per audio track, each with a WebCodecs `AudioDecoder` for Opus.
- Each decoded block is played by an `AudioBufferSourceNode` scheduled at `nextTime`.
- The jitter buffer adapts: target between `MIN_TARGET_S` = 0.02 and `MAX_TARGET_S` = 0.08 s. An underrun raises it by 0.01 s; ten quiet seconds lower it by 0.005 s. If the smallest lead over one second exceeds the target by `EXCESS_S` = 0.012 s, one packet is skipped.
- A packet with the jump flag restarts the track's timing.
- Gain is the volume squared.

**Audio and video sync.** There is no sync mechanism. Video is drawn as soon as it is decoded. Audio plays 20 to 80 ms ahead on its own clock. PLAN.md records sound arriving about 90 ms after its picture between two PCs on a LAN.

**Latency.** There is no latency target and no catch-up code in the player. The delay is whatever capture, encode, network and decode take.

### 8.4 The stream tile

`StreamView.svelte` mounts a decoder, calls `watch_channel`, and feeds `onMedia` into the decoder and the audio. Before the first picture it shows the channel's thumbnail dimmed. A focused tile polls `playback_state` every 500 ms and shows the transport: Clip, back and forward 10 s (`SKIP_MS`), play or pause, "Back to live", full screen, and a scrub bar. The page shows no latency or statistics and has no playback speed control.

## 9. HEVC sharing through a plugin

The app has no HEVC encoder or decoder of its own. A plugin can take the encoder's place (role `video.hevc-encoder`) and the decoder's place (role `video.hevc-decoder`). `hevc.rs` decides when a share is HEVC.

**What each PC says.** `hevc::refresh`, called every supervisor tick, sets two fields of this PC's `NodeStatus`:

- `shows_hevc`: a decoder part is on here.
- `shares_hevc`: the user turned on `video.shareHevc` and an encoder part is on. The value is that plugin's id.

**What the sharer does.** The pipeline asks `hevc::share_codec(node, channel)` once a second:

1. Without `shares()`, H.264.
2. Take every online member's status. Those that list a relay of this channel are watching it.
3. If anyone watches: HEVC only if every watcher has `shows_hevc`. If nobody watches yet: HEVC only if everyone online has it.

A different answer makes `Parts::retune` open another encoder, which starts on a keyframe. Nobody reconnects, because every session negotiates both H.264 and H.265 and the host switches payload type when a keyframe's parameter sets change kind.

**The fallback.** A viewer without the decoder keeps the share in H.264 for everyone. The page polls `hevc_notice { streamer }` every 4 s; a non-null plugin id shows a notice offering to ask the streamer for that plugin. Declining leaves the share in H.264.

**What the viewer does.** `direct.rs` handles HEVC that arrives:

1. Every message on its way to the page passes `Direct::take`. On a keyframe with HEVC parameter sets, and a decoder plugin on, the stream's video is taken here from then on. On an H.264 keyframe it goes back to the page. Sound always goes to the page.
2. A thread "direct view" per watched stream starts a `ProgramDecoder` and an `aw_capture::surface::Surface`: a child window of the main window with its own swap chain, drawn over the page.
3. The page is told with the `direct-view` event `{ sub, on, width, height, problem }` and reports where the stream is with `place_direct_view` from a `requestAnimationFrame` loop. The surface lets clicks through and is hidden whenever the page must show something there.
4. Preroll pictures are decoded and not drawn.
5. If the decoder cannot start or stops, `broken` is set and all messages go to the page again. The page cannot decode them.

The rewind cache stores HEVC as it arrives, and a clip cut from it gets an `hvc1` track.

## 10. Thumbnails

**The host's side.** `take_thumbnails` runs while live or while the Studio previews. Each available channel gets a thumbnail when it becomes due and again every `THUMB_EVERY` = 300 s (20 s after a failure), each on its own thread:

| Source | How |
|---|---|
| Display, window | `aw_capture::snapshot::display` / `window`: a fresh device at `GpuPriority::Off`, a DXGI capture, the first picture within `FIRST_PICTURE_WAIT` = 2 s, up to `BLANK_ATTEMPTS` = 3 tries if all black |
| Camera that runs | the pipeline's next picture, through the `SnapshotSlot` (3 s wait) |
| Camera that does not run | opened for a moment at 720p30 |
| External source | its latest keyframe, decoded |

The JPEG is at most `THUMBNAIL` = 1280x720, never enlarged, WIC quality `QUALITY` = 0.8. The slot's `thumb_version` goes up and `Node::set_thumbnail` publishes it; `ChannelInfo::thumb` carries the version.

**The viewer's side.** `channel_thumbnail { member, channel, version }` fetches it with `Node::fetch_thumbnail` (the `thumb` message) and caches it per member and channel until a higher version is asked for.

**The picker.** `SourcePicker.svelte` calls `source_thumbnail { source }` once per source, at most `AT_ONCE` = 2 at a time. A source already on a channel returns that channel's latest thumbnail, because a camera in use cannot be opened twice.

## 11. The rewind cache

### 11.1 Where it is and how much it keeps

`watch.rs` opens one `aw_cache::Cache` on first use at `%LOCALAPPDATA%\Anchor Watch\cache` (or `AW_DATA_DIR\cache`). If the folder is in use by another copy of the app, or cannot be opened, a temporary folder `anchor-watch-cache-<pid>` is used and deleted on exit. If that fails too, watching works live only and `PlaybackView::can_rewind` is false.

`rewind_limits()`: `REWIND_MINUTES` = 30 and 2 GiB, over all sessions together. The test notes that at 18 Mbit/s, 2 GiB holds about 15 minutes, so there the size limit decides.

Each watched channel is its own **session**. Every channel watched with `record: true` is recorded, focused or not.

### 11.2 On-disk format

```
<dir>/lock                    empty, held locked while the cache is open
<dir>/index.db                SQLite (WAL, synchronous=NORMAL), user_version = SCHEMA_VERSION = 1
<dir>/segments/<id>.awc       id is the segment row id, ten digits
```

A segment file starts with the 8-byte magic `AWCACHE1`, then records back to back. A record is a 24-byte header (`RECORD_HEADER`) and a payload:

| Bytes | Field |
|---|---|
| 0..4 | payload length (u32) |
| 4 | stream: 0 video, n audio track n-1 |
| 5 | flags: bit 0 keyframe (`FLAG_KEYFRAME`) |
| 6..8 | reserved, 0 |
| 8..16 | arrival time, ms since the Unix epoch on the viewer's clock (f64) |
| 16..24 | host capture time on the same clock (f64, NaN if unknown) |
| 24.. | one access unit in Annex B, or one Opus packet |

Video and all audio tracks are interleaved in arrival order. There is no checksum and no index in the file.

Index tables: `session(id, host_name, code, tracks_json, started_ms, ended_ms)`, `segment(id, session_id, start_ms, end_ms, bytes, closed)`, `keyframe(id, session_id, segment_id, byte_offset, time_ms)`, `gap(id, session_id, start_ms, end_ms)`. Only keyframes are indexed.

### 11.3 Writing, eviction, recovery

`Cache::append_to(session, record)`:

1. Rolls to a new segment when none is open, when the record is `SEGMENT_MS` = 2000 ms after the segment's start, or when the segment reached `SEGMENT_BYTES` = 16 MiB.
2. Writes header and payload in one call. On an error the file is truncated back to the last whole record.
3. Closes a pending gap and inserts a keyframe row if the record is a video keyframe.
4. After a roll, runs `evict`.

`evict` deletes the oldest closed segment while the total exceeds `max_bytes` or the segment ended more than `max_ms` before the newest record. Open segments are never evicted, so the cache can hold one segment more than its limits. Sessions left with no segments and not being recorded are deleted.

A connection drop calls `gap_started_in`; the next record closes the gap.

Nothing is fsynced. At the next open, `recover` truncates unclosed segments to whole records, ends open sessions, drops open gaps, and deletes stray files. An index that cannot be opened or has another schema version is wiped (`wipe`); there is no migration.

### 11.4 Playback

`Playback` (`playback.rs`) decides what the page shows. Its modes are `Live`, `JoiningLive`, `Playing`, `Paused` and `Seeking { target_ms, then_play }`.

- **Live.** `on_media` records each record and, in `Live` mode, sends it to the page at once.
- **Pause.** The mode becomes `Paused`. Recording goes on; nothing is sent. `resume_at` holds the position after the last record sent.
- **Play.** The thread "watch playback" reads the cache from `resume_at` with a `Reader` and sends records at the pace they first arrived: an anchor of wall-clock time and arrival time, with each record due at its arrival offset. Two records more than `GAP_SKIP_MS` = 1000 ms apart are a gap, and the anchor is reset so the gap is skipped. While playing the thread holds `timeBeginPeriod(1)`, because the default 15.6 ms tick delivered 20 ms audio packets late.
- **Seek.** `seek(target_ms)` clamps to the timeline. The thread finds `keyframe_near(session, target)`, the last keyframe at or before the target. Video from there up to the target is sent as preroll (`FLAG_PREROLL`, first one with `FLAG_JUMP`) in batches; sound is skipped. At the target it either plays on or, if paused, shows one picture and stops. Seeking is therefore exact, not only to keyframes.
- **Back to live.** A seek within `LIVE_EDGE_MS` = 500 ms of the newest record, or the `live` control, sets `JoiningLive`. The thread asks the host for a keyframe at once and again every `KEYFRAME_RETRY` = 1 s. The first keyframe that arrives is sent with `FLAG_JUMP` and the mode becomes `Live`. A playback that catches up with the recording by itself goes straight to `Live` from the next record, with no keyframe needed.

Every new run sets `audio_jump` for all eight tracks, so each track's first packet carries the jump flag and restarts its timing.

`PlaybackView` (from `playback_state`): `canRewind`, `mode`, `playing`, `positionMs`, `startMs`, `endMs`, `gaps`, `bytes`, `error`. `startMs` is the oldest keyframe kept. `playback_control` takes `pause`, `play`, `live`, `seek { positionMs }` and `skip { byMs }`. Positions are arrival times in ms since the Unix epoch.

`Playback::of` plays a session that something else records (the Studio's recording). It has no live stream: where another would go live, it pauses, and seeks stop `NEWEST_SHOWN_MS` = 100 ms short of the end.

## 12. Clips and recording

### 12.1 From the page to a file

The Clip button opens `ClipStudio.svelte` over the stream's own canvas. It refuses when the cache cannot be used or less than 1000 ms is recorded. The timeline opens on the last 2 minutes (`WINDOW_MS`) with the last 30 s chosen (`FIRST_MS`); the shortest clip is 1 s (`SHORTEST_MS`). Previewing pauses and seeks the stream's playback. Each track has a level from 0 to 200%. Saving calls `save_clip { request: { sub, inMs, outMs, volumes, mix: true, name, group } }`.

`save_clip` (`clips.rs`):

1. Takes the cache and session of the subscription (`WatchState::recording`).
2. Picks the folder: `Videos\Anchor Clips\<group name>`, or the top folder outside a group (`clips_folder`; two groups with the same name get the start of their id added). `AW_CLIP_DIR` overrides the base in a debug build.
3. Tidies the name (`file_name`: no reserved characters, at most `MAX_NAME_CHARS` = 100, not a device name) and finds a free path (`unique_path`: `name.mp4`, `name (2).mp4`, ...).
4. Runs `aw_clip::export` on a blocking thread. On an error the partial file is removed.
5. Records the clip in the library (`Settings::add_clip`).

### 12.2 Export

`aw_clip::export(cache, ClipRequest { session, in_ms, out_ms, volumes, mix, path, audio_bitrate, recording })` works in two passes over the cache and never re-encodes video.

1. Checks the length: at least `MIN_CLIP_MS` = 500, at most `MAX_CLIP_MS` = 600 000 (10 minutes) unless `recording` is set.
2. Finds the keyframe at or before the in point.
3. Pass 1 reads timings from that keyframe to the out point plus `AUDIO_SLACK_MS` = 1500.
4. `presentation()` builds a strictly increasing timeline from the host capture times. Repeats without a capture time are interpolated; a time that does not increase is moved on by 0.1 ms.
5. The clip starts at the first picture at or after the in point and ends one typical frame gap after the last picture.
6. Volumes are clamped to 0..2 and squared to gains. With `mix` there is one output track named by joining the track names with " + ". Without it, each track with a volume above 0 is its own output.
7. Pass 2 reads the records again. Video is converted from Annex B to length-prefixed samples (`h264::to_sample` or `hevc::to_sample`, which drop parameter sets and delimiters) and copied. Each sample's duration is the difference to the next picture in 90 kHz ticks.
8. Each Opus packet is decoded, placed by its capture time in `Mixer` (`mix.rs`), and the mix is encoded to AAC at `AAC_BITRATE` = 192 000.
9. The edit lists are set and the file is finished.

If eviction removed a record between the passes, the export fails with a message. There is no progress report and no cancel.

### 12.3 MP4 structure

`Mp4Writer` (`mp4.rs`) writes `ftyp`, `mdat`, `moov`, in that order. The index is at the end (not faststart).

- `ftyp`: major brand `isom`, compatible `isom iso2 avc1 mp41`.
- `mdat`: 64-bit size, samples appended as they come.
- `mvhd`: timescale `MOVIE_TIMESCALE` = 1000.
- One `trak` per track. Video uses timescale 90 000 (`VIDEO_TIMESCALE`), audio 48 000.
- `stsd`: `avc1` with `avcC`, or `hvc1` with `hvcC`, or `mp4a` with `esds`. Several video descriptions are allowed; a change of parameter sets mid-clip adds one.
- `stbl`: `stts` (run-length durations), `stss` (video only), `stsc` (one sample per chunk), `stsz`, `co64` (always 64-bit). No `ctts` is written: decode order is taken to be presentation order.
- `mdhd` switches to 64-bit fields when the media duration exceeds 32 bits.
- Track names are carried in `hdlr`: "Video", or the audio track's name.
- The first audio track is enabled; further audio tracks are in the same alternate group and not enabled.

**Edit lists.** Every track has one `edts/elst` entry. Both tracks' media start at the keyframe before the in point, because video is copied and must begin on a keyframe. The edit's `media_time` skips to the in point: for video the ticks between the keyframe and the first picture shown, for audio the same lead-in in samples plus the AAC encoder's priming (`ENCODER_DELAY` = 1024). A player that honors edit lists starts exactly at the in point. The comment in `export.rs` notes that Windows' own reader shifts each track by its skip instead of trimming, and that with equal skips the sound stays in step either way.

### 12.4 Fragmented MP4, demux, probe

- `fmp4.rs` builds a fragmented MP4 in memory: `header()` (`ftyp`, `moov` with `mvex`) and `piece()` (`moof` + `mdat`). H.264 and AAC only. It is used by `clip_convert.rs` to play a clip in the web view through Media Source Extensions while it is still being converted.
- `demux.rs` reads an MP4's `moov` (first video track, first AAC track, sample tables). It is used for HEVC clips the web view cannot decode. It does not read edit lists or `ctts`.
- `probe.rs` reports a file's streams through Media Foundation's source reader. It is a test and diagnosis tool.

### 12.5 The clip library

`list_clips` returns every clip in the library and allows each existing file in Tauri's asset protocol scope, so the page can play it. `ClipBrowser.svelte` shows a tab per folder from `clip_folders` (each group, "Direct messages", "Studio", "Recordings"). `delete_clip` moves the file to the Recycle Bin (`SHFileOperationW` with `FOF_ALLOWUNDO`). `show_clip` and `open_clips_folder` open Explorer. `adopt_strays` runs once at start and adds MP4 files found up to `ADOPT_DEPTH` = 3 folders deep that the library has no record of.

### 12.6 Recording in the Studio

The Studio's recording uses the same cache format in a folder of its own, with limits of 24 hours and 1 TiB for a continuous recording, or the configured minutes (clamped 1 to 60) and 16 GiB for a cached one (`program.rs`). It is exported with `recording: true`, which lifts the 10 minute limit. The details belong to the Studio chapter.

## 13. Pop-out windows

A POP window shows one watched channel in a frameless, see-through, always-on-top window (`popout.rs`).

1. The tile calls `open_pop { sub, title }`. The window loads the same page with `?view=pop&sub=<n>`, starts at 480x270, and uses the same WebView2 arguments as the main window (`BROWSER_ARGS`).
2. `Pop.svelte` calls `watched { sub }`, sets the window's shape with `set_pop_shape { ratio }`, creates its own `StreamDecoder` and `StreamAudio`, and calls `retarget_channel { sub, media }`.
3. `retarget_channel` swaps the subscription's page channel and asks for a keyframe, so the new decoder starts at once. The connection, the playback and the recording are untouched.
4. Closing the window emits `pop-closed` with the subscription. The tile calls `retarget_channel` again and takes the frames back.

The window keeps the picture's shape while resized: `shape::keep` subclasses the window and corrects the rectangle Windows proposes in `WM_SIZING` (`shaped`), with a least width of `MIN_WIDTH` = 200 physical pixels. `set_pop_shape` accepts ratios from 0.2 to 5.0. `set_pop_fullscreen` fills the screen. `pop_clip` brings the main window forward and emits `pop-clip`, which closes the POP window and opens the clip studio.

Volume is mirrored between tile and window with the `stream-volume` event. The POP window has no rewind controls.

## 14. Looks and previews of one's own channels

`look_channel { channel, frames }` (`studio.rs`) sends a channel's encoded pictures to the page in the same frame format, without a viewer or a connection. A channel looked at counts as wanted. `OwnView.svelte` uses it for "View" on an own share and `CameraPreview.svelte` for a camera before it is shared (a channel added with `offered: false`). `stop_look` ends it.

## 15. Limits and constants

| Constant | Value | Where | Meaning |
|---|---|---|---|
| `MAX_CHANNELS` | 8 | `studio.rs` | channels a PC can have |
| `MAX_RUNNING` | 5 | `studio.rs` | encoder sessions at once (the program counts 2) |
| `TICK` | 250 ms | `studio.rs` | supervisor period |
| `LINGER` | 10 s | `studio.rs` | a picture runs this long after nobody wants it |
| `RETRY_FAILED` | 5 s | `studio.rs` | before a failed source is tried again |
| `THUMB_EVERY` | 300 s | `studio.rs` | thumbnail refresh |
| `MAX_VIEWERS` | 8 | `host.rs` | sessions straight from one PC, all channels |
| `DEFAULT_DIRECT_SLOTS` | 1 | `aw-proto/node.rs` | direct viewers per own channel |
| `DEFAULT_RELAY_SLOTS` | 2 | `aw-proto/node.rs` | children per passed-on channel |
| `RELAY_KEY_BASE` | 1 000 000 | `aw-proto/node.rs` | first key of a passed-on channel |
| `MAX_WATCHED` | 6 | `watch.rs` | channels watched at once |
| `MAX_TRACKS` | 6 | `tracks.rs` | audio tracks of a share |
| `MAX_GAIN` | 4.0 | `tracks.rs` | track gain limit |
| `OPUS_BITRATE` | 128 000 | `pipeline/audio.rs` | per track |
| `RESOLVE_EVERY` | 2 s | `pipeline/audio.rs` | a track's source is checked again |
| `STILL_AFTER` / `STILL_REPEAT` | 0.5 s / 0.25 s | `pipeline/video.rs` | repeats of a still picture |
| `DEFAULT_CANVAS` | 1920x1080 | `pipeline/video.rs` | the Studio's canvas when none is given |
| `RING_SIZE` | 8 | `nv12.rs` | NV12 output textures |
| `BUFFERS` | 3 | `wgc.rs` | WGC frame pool |
| `SETTLE` | 0.5 s | `duplication/window.rs` | a window must be clear this long to be cut out |
| `RATE` | 10 /s | `duplication/window.rs` | prints of all printed windows together |
| `KEYFRAME_RETRY` | 500 ms | `viewer.rs` | least time between PLIs |
| `MEDIA_SILENCE_LIMIT` | 3 s | `viewer.rs` | no media means lost |
| `RESTART_SILENCE_LIMIT` | 15 s | `viewer.rs` | the same while the picture restarts |
| `BACKOFF` | 0.5, 1, 2, 5, 10 s | `viewer.rs` | rejoin waits |
| `NO_PATH_TRIES` | 2 | `viewer.rs` | joins without media before giving up |
| `VIEWER_SILENCE_LIMIT` | 6 s | `transport/host.rs` | host drops a silent viewer |
| `SEAT_GRACE` | 120 s | `transport/host.rs` | a dropped viewer's seat is held |
| `POLL_EVERY` | 2 s | `transport/node.rs` | status polls |
| `PREFER_RELAY_MS` | 2.0 | `transport/node.rs` | a relay's head start in the score |
| `FIRST_TRIES` | 0, 600, 1300, 2500 ms | `transport/node.rs` | first join attempts |
| `DEDICATED_AFTER` | 4 s | `transport/node.rs` | rejoins this long ask for a dedicated stream |
| `HEADER_LEN` | 24 | `pipeline/frame.rs` | page message header |
| `BATCH_BYTES` | 512 KiB | `playback.rs` | preroll batch size |
| `GAP_SKIP_MS` | 1000 | `playback.rs` | a longer jump in arrival times is skipped |
| `LIVE_EDGE_MS` | 500 | `playback.rs` | a seek this near the end goes live |
| `REWIND_MINUTES` | 30 | `watch.rs` | rewind time limit (with 2 GiB) |
| `SEGMENT_MS` / `SEGMENT_BYTES` | 2000 / 16 MiB | `aw-cache` | segment roll |
| `MAX_PAYLOAD` | 64 MiB | `aw-cache` | a longer record is damage |
| `MIN_CLIP_MS` / `MAX_CLIP_MS` | 500 / 600 000 | `aw-clip/export.rs` | clip length |
| `AUDIO_SLACK_MS` / `AUDIO_LEAD_MS` | 1500 / 100 | `aw-clip/export.rs` | sound read after and before the pictures |
| `THUMBNAIL` / `QUALITY` | 1280x720 / 0.8 | `snapshot.rs` | thumbnail size and JPEG quality |
| `MAX_SIDE` | 8192 | `aw-proto/h264.rs` | largest picture side accepted |

## 16. Measurements recorded in the code

All are from comments; the test PC is described in PLAN.md section 7.

| Where | What |
|---|---|
| `gpu.rs` | At normal GPU priority a running game quadruples encode latency; realtime fixes it. |
| `h264.rs` | Live tuning took the hardware encoder at 1080p60 from 20% to under 16%; the best-quality end costs 37%. |
| `h264.rs` | Spinning instead of sleeping while a picture is in the encoder cost a third of a processor core per stream to gain half a millisecond (2026-11-14). |
| `pipeline/video.rs` | Encoding costs the card the same whether a picture changed or not: 20% of its encoder for 1080p60, 2% at four a second. |
| `pipeline/video.rs` | Pacing from after the draw gave 57 fps for 60; from now alone, 63. |
| `pipeline/video.rs` | The shutdown order ran 75 times without a crash. |
| `pipeline/video.rs` | Half a 6 Mbit/s stream's picture at 1 Mbit/s showed its blocks; the preview now gets a fifth of a bit per pixel. |
| `software.rs` | About 5 ms for the card to reach the readback with a game running; about 7 ms to encode a 1080p picture on six cores. Half the logical processors as slices is as fast (about 13 ms) on about 40% less processor time. At 1440p no slice count keeps 60 fps. |
| `software.rs` | Without low latency the first picture comes out after the twelfth goes in. |
| `duplication/desk.rs` | A blocking `AcquireNextFrame` on a still desktop brought a stream down to 12 pictures a second. |
| `duplication/window.rs` | Each print holds the compositor for some 30 ms; at 60 prints a second the desktop lost a third to a half of its updates, at 10 it did not. |
| `same.rs` | The occlusion count comes in about a tenth of a millisecond with the card free. |
| `audio.rs` (capture) | Process loopback is bit-exact and runs about 31 to 41 ms behind device loopback (Windows 10 19045). |
| `transport/host.rs` | Without ICE-lite, connecting took 0.8 to 1.2 s. |
| `studio.rs` | About seven hardware encoder sessions at once crash the driver now and then. |
| `watch.rs` | 2 GiB holds about 15 of the 30 minutes at 18 Mbit/s. |
| `export.rs` | Ten minutes is about 1.4 GB at the Quality preset. |
| `decoder.ts` | About 10 ms from capture to drawn at 1440p60. |

## 17. What the tests cover

| Area | Tests (by what they check) |
|---|---|
| `pipeline/video.rs` | Automatic's order (default card, another card, software); a chosen encoder found by card, by name, or falling back with a note; the choice's JSON form; one machine-specific test that expects an NVIDIA card. |
| `presets.rs` | Bitrate scaling for the Quality preset; one bitrate up to 1080p; `fit` keeps the shape, never enlarges, always even; Custom limits. |
| `pipeline/frame.rs` | The header layout. |
| `playback.rs` | Live frames pass through; pause and play from the cache; a seek prerolls from the keyframe and shows from the target; a paused seek shows one picture; going live starts on a fresh keyframe; a gap is skipped; without a cache the player stays live; playing another's recording does not end it. |
| `watch.rs` | The rewind limits; the reservation frees its place and focus claim. |
| `tracks.rs` | The Desktop leaves out the app; clips-only tracks; an app track waits; inputs; failure wording. |
| `clips.rs` | File name tidying; folder names for same-named groups; numbered names; finding stray files. |
| `popout.rs`, `gpu_preference.rs` | The resize rectangle math; parsing and rewriting the registry text. |
| `aw-capture` | `ways`; AMF table offsets; picture comparison on a real card; pool and pacing rules; pointer drawing; `fit_rect`; JPEG snapshots; the audio pipe; process trees. Several duplication tests are `#[ignore]` and run by hand. |
| `aw-encode` | AAC config and priming; Opus packet timing and skipping; resampling; software keyframes with parameter sets; 1080p and Baseline; hardware through the same surface. |
| `aw-decode` | Order and color of decoded pictures; size change midstream; fallback to the processor; B-frames come out in order; garbage input; AAC and JPEG. |
| `aw-proto` | SPS parsing for H.264 and HEVC, hostile and truncated input, NAL splitting, sample conversion, bit reading. |
| `aw-cache` | Reading across segments; following a recording; keyframes by time; gaps; eviction by age and size; two sessions; crash recovery; a damaged index; one app at a time. |
| `aw-clip` | Sample tables; 64-bit durations; edit lists at the in point; HEVC copied with its parameter sets; Windows reads the clip and sound lines up within 30 ms; separate tracks; mixing; damaged files in the demuxer. |
| `aw-transport` | Host and viewer end to end on one PC; through a rendezvous server; through a TURN relay; reconnect after a 4 s outage; a restart with a new code; the host moving; the relay tree with three nodes and a relay leaving; a too-early join finding the relay; seat rules; scoped channels; parent choice. |

**Not covered by any automated test:** the page (there are no page tests); Windows Graphics Capture; the actual NV12 conversion; WASAPI and process loopback; the encoder and decoder program protocol inside `aw-encode`; packet loss short of a total outage; a slow viewer; HEVC on the wire; relay depth above one; the `MAX_VIEWERS` limit; `direct.rs`; the supervisor in `studio.rs`. Every transport test runs in one process on one PC.
