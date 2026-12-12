# The Studio: scenes, the canvas, effects, audio, outputs, services and external sources

This chapter describes the Studio as the code has it now. The code is the source of truth. Where something could not be determined from the code, the text says so.

## 1. Overview

The Studio is a built-in plugin (`'studio'` in `lib/plugins*.ts`). While it is switched on, its panel (`StudioLauncher.svelte`) sits under the member list. Launching it puts `StudioView.svelte` where the chat was.

The Studio has one picture, the **program**. The program is one channel of this PC (`SourceRef::Program` in `studio.rs`) that is never offered to anyone in a call. It shows the **scene**: video sources layered on a **canvas**, each with a place and effects. The page owns the scenes and hands the one on the program to the back end, which draws it with wgpu (`aw-canvas`), converts the canvas to NV12 and encodes it.

The program is encoded up to two ways at once:

- the **program** itself, at the canvas's size and frame rate, only while something takes it (an output, a recording, a viewer, a look);
- the **preview**, a smaller picture with an encoder of its own, for the Studio's page.

The Studio's sound is separate from a voice share's tracks. It has its own audio sources, effects and six tracks (`studio_audio.rs`). Streaming sends one track. A recording keeps the chosen tracks apart.

**Go Live** sends the program to up to four places at once over RTMP, SRT or WHIP (`aw-transport`). Twitch, YouTube and Kick are reached through accounts the user signs in to (`aw-services`). **Record** keeps the program in a cache and saves it as an MP4, or keeps only the last minutes as a replay buffer.

**External sources** are streams coming in from devices or other PCs (RTMP, SRT, IP cameras over HTTP, a GoPro in webcam mode). They become channels and can be layers of a scene.

### 1.1 Files

| Area | Back end | Page |
| --- | --- | --- |
| Channels, the supervisor, previews | `src-tauri/src/studio.rs` | `lib/studio.ts` |
| The program, its encode, recording | `src-tauri/src/program.rs` | `lib/studioSettings.ts`, `lib/studioState.svelte.ts` |
| The scene model | `src-tauri/src/scene.rs` | `lib/studioScene.ts` |
| The scenes' file copy | `src-tauri/src/scenes_kept.rs` | `lib/studioState.svelte.ts` (`#keep`, `restore`) |
| Drawing the scene | `src-tauri/src/pipeline/scene.rs`, `crates/aw-canvas` | `components/studio/CanvasEditor.svelte` |
| The two encodes | `src-tauri/src/pipeline/video.rs` (`ProgramHooks`, `pump`) | `StudioView.svelte` |
| Transitions | `src-tauri/src/transition.rs`, `aw-canvas/src/canvas/transition.rs` | `StudioPage.svelte` (Canvas tab) |
| Audio | `src-tauri/src/studio_audio.rs`, `pipeline/audio.rs`, `crates/aw-mixer` | `lib/studioAudio.ts`, `Fader.svelte` |
| Outputs | `src-tauri/src/host.rs` (`start_outputs`), `pipeline/outlet.rs`, `pipeline/output.rs`, `aw-transport/src/output.rs`, `rtmp.rs`, `srt/`, `whip.rs`, `ts.rs` | `lib/studioSettings.ts` (`studioGoLive`) |
| Services | `src-tauri/src/services.rs`, `crates/aw-services` | `lib/streamServices.svelte.ts`, `LiveChat.svelte` |
| Automation | `src-tauri/src/automation.rs` | `studioState.svelte.ts` (`act`) |
| Web widgets | `src-tauri/src/webwidgets.rs` | `lib/webWidgets.svelte.ts`, `widgets/WebWidget.svelte` |
| Widget panels | none | `lib/studioWidgets.svelte.ts`, `StudioWidgets.svelte` |
| External sources | `src-tauri/src/external.rs`, `aw-transport/src/ingest/` | `AddSource.svelte`, `lib/studio.ts` |
| Cameras and files | `crates/aw-file`, `src-tauri/src/camera_controls.rs` | `lib/cameraControls.ts`, `CameraSettings.svelte` |
| Effect lists and sliders | none | `lib/studioEffects.ts`, `lib/studioLooks.ts`, `EffectsWindow.svelte` |

All page paths are under `apps/desktop/src`. All `src-tauri` paths are under `apps/desktop`.

## 2. The program channel and the supervisor

### 2.1 Channels

`studio.rs` holds every channel of this PC. A channel is one video source. Calls use channels for shares, and the Studio uses one for its program. The parts that matter here:

- `SourceRef` (serde-tagged by `kind`): `Display { device }`, `Window { exe, title, app }`, `Camera { id, .. }`, `External { id, name }`, `Widget { .. }` (a plugin's widget drawn as a picture, only as a scene layer), `Helper { part, instance, .. }` (a plugin's source, only as a scene layer) and `Program`.
- A supervisor thread runs `tick` every `TICK` (250 ms). It starts a channel's pipeline while the channel is *wanted* and stops it `LINGER` (10 s) after it stopped being wanted.
- A channel is wanted when a viewer watches it while live, the Studio previews it (`shared.preview`), an output sends it (`shared.output_channel()`), or the page looks at it (`shared.looks`).
- `MAX_CHANNELS` is 8. `MAX_RUNNING` is 5 encoder sessions at once. The comment records why: about seven hardware encoder sessions at once crashed now and then on the test PC's driver. The program counts as 2 sessions because its preview has an encoder of its own. A passed-through external source counts as 0.
- A source that failed to start is tried again after `RETRY_FAILED` (5 s).
- A run is restarted when the preset's generation changed (encoded pictures only), when its source changed, or when an external source changed between pass-through and re-encode.

Each `tick` also calls `studio_audio::ensure(shared, program.is_some() || program::in_use())`, so the Studio's audio sources are captured while the Studio is open, streams or records.

### 2.2 Opening and closing

The page side is `Studio` in `lib/studioState.svelte.ts`. `open(canvas)` does this, in order:

1. Reads `studio_settings`, `studio_preview` and `studio_audio_sources`.
2. Once per installation (`saved.seeded`), adds the primary monitor as the first layer of the first scene so the Studio does not open empty.
3. `#start()`: finds a channel whose source is `program`. If the saved id is not one, it takes over a program channel left by an earlier run, or makes one with `add_channel(PROGRAM, program = true, offered = false)`.
4. Hands the active scene over with `set_program_scene`.
5. `#preview(id)`: calls `set_program_channel(id)`, then `start_preview` with a `StreamDecoder` on the canvas element. Preview pictures arrive on a Tauri `Channel` in the format of `pipeline/frame.rs` and are decoded with WebCodecs.
6. Starts three timers: `refresh` every 1 s (program state, output statuses, layer statuses), a clock tick every 1 s, and `loadAudio` every 5 s.

`close()` stops the timers and the preview, clears the next scene and, unless a stream or recording uses the program (`programState().uses` is not empty), calls `set_program_channel(null)` and removes the program channel. A stream or a recording carries on with the Studio closed.

All changes to the program go through `#queue`, a promise chain, so they are applied one at a time in the order asked for. An `#opened` counter drops the work of an earlier `open` that was still running when the Studio closed.

`studio::load_channels` in the back end drops a saved program channel when the channels are read at launch: one still saved was left by a run that ended with the Studio open.

### 2.3 The open and close transition

`App.svelte` runs the visual transition. The time is one CSS variable, `--studio-ms: 260ms`, and one Svelte constant, `RISE = { duration: 260, easing: cubicOut }`.

- `main.studio` changes `grid-template-columns` so the groups' column goes to 0 and the channel panel takes `--studio-left`. The transition uses `cubic-bezier(0.33, 1, 0.68, 1)`.
- `StudioView` is mounted at once when `app.studio` is set.
- What the Studio replaces (the chat, the voice stage or the empty state) is in a `div.cover` with `transition:fold`. `fold` animates `height` from 100% to 0 with `overflow: hidden; z-index: 2`, so the chat closes upward off the preview, which is behind it. Closing runs it backward.
- The Studio's three panels rise from the bottom in the same 260 ms.
- With the Studio open the window's least size is `STUDIO_MIN` (1100 x 560), the left panel has its own kept width (`widths.studio`, default 494, least `STUDIO_NARROWEST`, most 644) and the middle gets at least `STUDIO_MIDDLE` (480).

## 3. The scene model

### 3.1 On the page

`studioState.svelte.ts` keeps all scenes in `localStorage` under `aw.studio.scenes`:

```
Saved { scenes: Scene[], active, channel, seeded, sceneAudio }
Scene { id, name, layers: Layer[] (top first), audio?: number[] }
```

A `Layer` (`SceneLayer` in `lib/studioScene.ts`) has `id`, `source`, `on`, `place` (or null), `effects`, `values` (a plugin source's own settings), `size` (the source's picture size when `place` was set), `capture` (for a screen or a window) and page-only fields (`name`, `game`, `locked`, `refit`). `read()` accepts only text of the expected shape: at least one scene, every layer with `effects` and `place`, and `active` naming a scene.

The web view can lose its storage, so the scenes are also kept in a file (`scenes_kept.rs`):

- `#keep()` writes `localStorage` and, 800 ms after the last change, calls `keep_scenes(text)`. The back end writes `scenes.json` in the data folder (through `scenes.tmp` and a rename). The text must be JSON with a non-empty `scenes` array and at most `MAX` (8 MiB). Before a file older than `AGE` (1 hour) is written over, it is copied to `scenes.<time>.json`; the newest `KEPT` (10) copies stay.
- If `load()` finds nothing usable in `localStorage`, it starts with one empty scene and hands any text it could not read to `keep_unreadable_scenes`, which keeps it as `scenes.unreadable.<time>.json` (the newest 10 stay).
- `restore()` runs once when the module loads. If the page's copy was lost, it asks `kept_scenes` (the file, else the newest copy put aside that reads as scenes), takes those scenes with `channel` cleared and tells the user in a toast. Nothing is written to the file while that answer is awaited.

Limits repeated on both sides: `MAX_LAYERS` = 16, `MAX_EFFECTS` = 12, `MAX_NAME` = 40.

### 3.2 Handing a scene to the back end

`#send()` calls three commands together: `set_program_scene(layers, switched)`, `set_next_scene(next | null)` and `set_studio_audio_scene(ids | null)`. While one send is in flight, the newest scene waits (`#unsent`), so dragging a source sends as many scenes as get through and always the last one.

`sent()` in `studioScene.ts` strips the page-only fields before sending and always states the capture method for a screen or a window (DXGI for a screen and WGC for a window unless the layer was given another).

In `scene.rs`:

- `Scene { layers }` is top first. `check` refuses more than `MAX_LAYERS` layers or more than `MAX_EFFECTS` effects on one layer.
- `set_program_scene(scene, switched)` stores the scene in `Shared` and bumps a version. If `switched` is true it also bumps `switches`, which tells the pipeline that another scene was put on (not that the same scene changed), so the transition runs.
- `set_next_scene(scene)` stores the scene picked to go on next.
- `Layer::chain()` gives the effects in the order they are applied. The page lists effects top first and the top one is applied last, so the list is reversed. Effects that are off are left out. An effect with an `area` becomes `Effect::Within { area, effect }`. For a `SourceRef::Helper` layer, an `Effect::Plugin` for the part is put first.
- `sized(place, made, now)` keeps a layer's scale when its source's picture has another size than when the place was set. The frame takes the picture's new shape about the same middle and is never stretched into the old frame.

The pipeline reports back through `Shared::report`: the canvas size and a `LayerStatus` per layer (`state` is `"starting"`, `"ready"`, `"lost"` or `"failed"`, plus `error`, `width`, `height`). The page reads it with `program_layers` once a second.

### 3.3 Mask pictures and color tables

- `save_mask(width, height, pixels)` keeps a mask as one byte a pixel in `<data folder>\studio-masks\<id>.mask` (8 bytes of width and height, then the pixels). The id is an FNV-1a hash of the size and pixels, so the same picture gets the same id. The longer side is at most `MASK_MAX` (1024). The page makes masks at most `MASK_SIDE` (512) on the longer side from any image the browser reads, by luma (`saveMaskImage`).
- `save_table(steps, pixels)` keeps a color table (a LUT): `steps` squares of `steps` by `steps` side by side, at most `TABLE_MAX` (64) steps a side. It is stored blue first, with 4 bytes of the step count in front. `lib/studioLooks.ts` reads `.cube` files and pictures of tables.
- `mask_path` accepts only ids of 1 to 32 hex digits, so an id cannot name another file.
- An ASCII effect's characters are drawn by the page into a row (`saveCharacters`, at most `MAX_CHARS` = 48, each cell 18 x 30) and kept as a mask picture.

## 4. The compositor

### 4.1 Two devices on one card

Capture, cameras, decoders and encoders use Direct3D 11. wgpu has no Direct3D 11 back end, so the canvas is drawn on Direct3D 12 on the same graphics card. `aw-canvas/src/d3d11.rs` (`Compositor`) is the bridge. `aw-canvas/src/canvas.rs` (`Canvas`) is the part that only knows wgpu.

`Compositor::new(device, context, width, height, filter)`:

1. Reads the Direct3D 11 device's adapter LUID and picks the wgpu adapter with the same LUID (`adapters()`, `luid_of`). It fails with "Direct3D 12 does not list the graphics card the pictures are on" if there is none.
2. Opens a wgpu device with `open(adapter)`: default limits except `max_texture_dimension_2d`, and `MemoryHints::MemoryUsage` so memory is taken as needed (a game may be using the card).
3. Casts the Direct3D 11 device to `ID3D11Device5` and the context to a fence-capable context. This needs Windows 10 1703.
4. Makes the canvas's output texture with `shared_texture` on Direct3D 11 and opens it on Direct3D 12 as a wgpu texture (`open_shared`) with `RENDER_ATTACHMENT | COPY_SRC`.
5. Makes two fences with `gate`: `arrived` and `drawn`. Each is created on the Direct3D 11 device and opened on the Direct3D 12 device.

### 4.2 Shared textures

Nothing is copied between the two devices beyond the copy a compositor needs anyway.

- Each layer has a `Shared` slot: a BGRA texture made on Direct3D 11 and opened on Direct3D 12 with `TEXTURE_BINDING`. `Compositor::load(key, frame, subresource, width, height)` copies the source's newest frame into it with `CopySubresourceRegion`. A frame of another size or format replaces the slot.
- Frames in `B8G8R8A8_UNORM`, `B8G8R8A8_TYPELESS` or `B8G8R8A8_UNORM_SRGB` are copied as they are. Any other format goes through `Other` and `Converter`: the frame is copied to a readable texture and drawn into the shared texture by a small HLSL shader (`CONVERT`). This is the only drawing left to Direct3D 11.
- The copy is wrapped in `ID3D11Multithread::Enter` / `Leave` because the encoder uses the same device from another thread.
- `upload` and `upload_see_through` give a layer a picture from memory instead (a widget, a cover image, a plugin source's blank picture).

### 4.3 The two fences

Order is kept on the graphics card. Neither side waits on the CPU.

1. `hand_over()`: if any frame was loaded since the last draw, `arrived.value` goes up by one, Direct3D 11 signals the fence and flushes, and the wgpu queue is told to wait for that value before its next work (`add_wait_fence`).
2. `draw()`: `drawn.value` goes up by one and the wgpu queue is told to signal it with its next submission (`add_signal_fence`). The canvas is drawn. Then Direct3D 11 is told to wait for `drawn` (`ID3D11DeviceContext4::Wait`), so whatever Direct3D 11 does with the canvas afterwards (the NV12 conversion for the encoder) waits until Direct3D 12 has finished.
3. If the draw fails, the pending signal and wait are removed so nobody waits for work that was never sent.

`render_small` and `snapshot` call `hand_over()` too but read their result back through wgpu, so they do not use the `drawn` fence.

### 4.4 A frame as a list of steps

`Canvas` works a frame out as a list of `Step`s, then sends it in one submission. A `Step` is one render pass: either a clear of a target to black, or one draw (a triangle strip of 4 vertices) into the top left `area` of a target.

- Every draw has a `Constants` block of 8 vec4s (`CONSTANTS_SIZE` = 128 bytes): `pos_x`, `pos_y` (where the rectangle goes), `uv_rect`, `uv_clamp` (half a pixel inside the picture, so nothing beside it is blended in), `texel` (texel size, an opaque or premultiplied flag in `.z`, the time in seconds in `.w`) and three parameter rows `p0`, `p1`, `p2`.
- All blocks of a frame go into one uniform buffer, `stride` apart (128 rounded up to the device's uniform offset alignment). The buffer starts with room for 64 steps and grows to the next power of two when a frame has more. Each pass binds its block with a dynamic offset.
- Bind group 0 is the uniform block and one sampler (clamp to edge, linear, anisotropy 8 when the filter is `Sharp`). Bind group 1 is two textures: the picture and a second one (a mask, a table, or one white pixel when a draw has none).
- The time is seconds since the canvas was made, modulo 3600, so a float keeps enough precision for noise to move.
- Errors that wgpu reports through `on_uncaptured_error` are stored and returned by the next `check()`, so a refused draw is an error from `render`, not a panic.

### 4.5 Lazily compiled pipelines

There are 22 built-in pipelines (`Pipe`, `PIPES`): `Copy`, `Over` (copy with alpha blending), `Color`, `Sharpen`, `Mask`, `Key`, `Checker`, `Blur`, `Pixelate`, `Gray`, `Vignette`, `Levels`, `Crt`, `Film`, `Glitch`, `Ascii`, `Dot`, `Lut`, `Shadow`, `Outline`, `Area`, `Clear`. All share one shader module (`shaders.wgsl`) and one vertex shader `vs`. `Canvas::pipeline(pipe)` makes a pipeline the first time a frame draws with it. The comment gives the reason: compiling them all would hold up the start. Only `Over` blends (`SrcAlpha`, `OneMinusSrcAlpha` for color, `One`, `OneMinusSrcAlpha` for alpha).

The transition's three overlay draws and plugins' passes have their own parts, also made on first use (`transition::Parts`, `plugin::Parts`).

### 4.6 Layers, placement and scaling

`Canvas::layers` draws the layers bottom first on a black target:

1. `apply(key, effects)` runs the layer's effects (section 5) and returns a `Stage`: the texture view, its size, how much of it holds the picture (`content`), and `pad`, the margin effects drew outside the picture.
2. The layer's `Place` is taken (or `fit_place`: as large as fits, in the middle). A place is shares of the canvas: centre `x`, `y`, size `w`, `h`, `rotation` in degrees clockwise, `flip_h`, `flip_v`. The place refers to the picture itself, so `w` and `h` are scaled up by the margin's share. What was drawn round the picture spills over the place.
3. If the filter is not `Fast` and the picture is drawn at less than `SHRUNK` (0.75) of its size on either axis, smaller copies (a mip chain) are made first (`shrink`, `shrunk`, `halve`).
4. `quad(place, canvas)` turns the place into two rows that map a corner (u, v) to clip space, and one `Over` draw puts the layer on the canvas.

A layer with no picture yet is left out.

`Filter` has three values:

| `Filter` | Set by `Scale` in Settings | What it does |
| --- | --- | --- |
| `Fast` | `fastest` | Bilinear only. |
| `Smooth` | `balanced` | Mip chain made each frame for pictures drawn under 0.75 size, trilinear. |
| `Sharp` | `sharpest` | The same with 8x anisotropic filtering. |

The mapping is in `pipeline/video.rs` (`ScaleQuality` to `Filter`). The same `Scale` value also sets the NV12 converter's quality for the program.

A source's own texture has no room for mips, so `shrunk` copies it into a `Target` that has them and remakes that copy only when the picture changed (`Slot::changes`). A working picture already has mip levels when the filter is not `Fast`.

A capture's alpha is ignored: a layer's own picture counts as opaque unless `set_see_through(key, true)` was called for it.

### 4.7 Small pictures

- `render_small(layers)` draws a scene that is not on the program into a target that fits `SMALL` (960 x 540) and reads it back. It is used for the next scene's preview.
- `snapshot(key, effects)` draws one layer with its effects over grey squares (`Checker`) into a target that fits `SNAPSHOT` (640 x 360). It is used by the effects window.
- `read` copies a texture to a mapped buffer and waits up to 5 s for the graphics card.

Both set `keep_history = false`, so plugin effects with history and helper sessions are read but not advanced.

## 5. Video effects

### 5.1 Working pictures, passes and margins

`aw-canvas/src/canvas/effects.rs`. Each layer (`Slot`) has three working pictures (`work: [Option<Target>; 3]`), made when first needed and kept while the source's texture size stays the same.

- Each effect reads the picture as the effect before left it (the source's own texture or a working picture) and draws into a working picture that is free (`free(&[..])`).
- An effect of several draws goes back and forth between the two free ones.
- An effect kept to an area leaves the picture before it alone. `within` then draws `before` and `after` through the area's shape into the third working picture (`Pipe::Area`). This only happens if the effect left the picture's size and margin unchanged. A crop, a shadow, a glow or an outline with an area is applied to the whole picture.
- Shadow, glow and outline draw outside the picture. Before any effect runs, `apply` adds up `Effect::pad(short)` over all effects, and the working pictures are made `2 * room` larger each way. `pad` is capped at `MAX_PAD` (256 pixels) per effect. `padded` copies the picture into the middle of a cleared, see-through working picture and raises `Stage::pad`.
- A crop removes the margin again: it cuts from the picture itself and sets `pad` to 0.

`Effect::animated()` is true for `Crt` with noise or scan lines, `OldFilm` and `Glitch`. `SceneRunner::draw` redraws the canvas for these though no picture changed.

### 5.2 The effects

All parameters are clamped in `one()` before they reach the shader. `short` is the shorter side of the picture itself, in pixels.

| Effect (`kind`) | Pipeline | Draws | Parameters and clamps |
| --- | --- | --- | --- |
| `color` | `fs_color` | 1 | brightness -1..1, contrast 0..4, saturation 0..4, hue in degrees (sent as radians), tint `#rrggbb` (white if unreadable) with amount 0..1, opacity 0..1 |
| `sharpen` | `fs_sharpen` | 1 | amount 0..4 (an unsharp mask) |
| `crop` | `fs_copy` | 1 | left, top, right, bottom as shares 0..1. `crop_rect` rounds to whole pixels and never leaves less than 2 x 2. The result is the layer's picture from then on |
| `mask` | `fs_mask` | 1 | shape rectangle, ellipse or image; feather 0..0.5 and radius 0..0.5 of the mask's shorter side; invert; middle x, y -2..3; size w, h 0..4. An image mask whose picture is missing does nothing |
| `chromaKey` | `fs_key` | 1 | color (green if unreadable), similarity 0..1, smoothness 0..1, spill 0..1 |
| `blur` | `fs_blur` | 4 or 5 | radius 0..0.2 of `short`. See below |
| `pixelate` | `fs_pixelate` | 1 | size 0..0.25 of `short`, at least 1 pixel |
| `grayscale` | `fs_gray` | 1 | amount 0..1 |
| `vignette` | `fs_vignette` | 1 | amount 0..1, radius 0..1.5, softness 0..1.5 |
| `levels` | `fs_levels` | 1 | exposure -4..4 stops, temperature -1..1, tint -1..1, gamma 0.2..4, black 0..0.95, white from black + 0.05 to 1, shadows -1..1, highlights -1..1 |
| `crt` | `fs_crt` | 1 | curvature, scanlines, vignette, noise, each 0..1 |
| `oldFilm` | `fs_film` | 1 | sepia, noise, scratches, vignette, each 0..1 |
| `glitch` | `fs_glitch` | 1 | amount 0..0.5 of the width, slices 1..200, split 0..1, speed 0..4 |
| `ascii` | `fs_ascii` | 1 | size 0..0.25 of the height (at least 4 pixels), count 1..64, color on or off. The atlas is a mask picture; a cell is 0.6 as wide as it is tall. No atlas: nothing happens |
| `dot` | `fs_dot` | 1 | scale 0..0.1 of `short` (at least 2 pixels), angle in degrees, grayscale on or off |
| `lut` | `fs_lut` | 1 | amount 0..1. The table must be 2 to 64 steps a side and `n*n` by `n` pixels. No table: nothing happens |
| `dropShadow` | `fs_clear`, `fs_copy`, `fs_blur`, `fs_shadow` | 7 or 8 | color (black if unreadable), opacity 0..1, blur 0..0.2, x and y -0.2..0.2 of `short` |
| `glow` | same as shadow | 7 or 8 | color (white if unreadable), strength 0..8, distance 0..0.2 of `short`; not moved |
| `outline` | `fs_clear`, `fs_copy`, `fs_outline` | 3 | color (white if unreadable), opacity 0..1, thickness 0..0.1 of `short` (at least 1 pixel) |
| `plugin` | the plugin's own | its passes | see 5.3 |

**Blur** is a Kawase blur. `blur()` picks a reduction `small` of 1, 2, 4 or 8 so that `radius / small` is at most 6. The first draw copies the picture into a smaller area of a working picture (four taps half a reduced pixel apart). Three more draws follow, each with taps `(step + 0.5) * radius / small / 2.5` pixels away on each diagonal, alternating between two working pictures. If `small` is more than 1, a last `Copy` draw scales the result back up. Taps weigh colors by alpha so nothing see-through bleeds its color in.

**Shadow and glow** share `shadow()`: `padded` (a clear and a copy), `blur` on the padded picture, then one `fs_shadow` draw that reads the blurred picture as `tex` and the padded picture as `mask` and puts the colored shape under the picture. A shadow is moved by x and y with strength 1. A glow is not moved and uses `strength`.

**Margins** from `Effect::pad`: shadow `|blur| * 1.5 + max(|x|, |y|) + 1`; glow `|distance| * 1.5 + 1`; outline `max(|thickness|, 1) + 1`; all in pixels of `short`, capped at 256.

A mask or an area that comes after a shadow, glow or outline measures the padded picture, margin included.

### 5.3 Plugin effects

A plugin can take a video effect's place in two ways. The canvas knows nothing of plugins. It asks a loader the app gave it (`set_plugin_loader`, wired to `plugins::part` in `SceneRunner::new`) each time it draws a part.

**A shader** (`PluginPart::Shader`, `canvas/plugin.rs`). The plugin's WGSL is compiled after the canvas's prelude (`plugin_prelude()`: the start of `shaders.wgsl` up to its first effect, then one more texture, `prev`). Its passes (fragment function names) are drawn in order, each into a working picture, each reading what the pass before drew. Up to 12 effect settings arrive as `d.p0` to `d.p2` and up to 8 plugin-wide values in a buffer of their own. With `history`, `prev` holds what the effect drew last frame for that layer; only a program draw (`render`, `render_over`) updates it. The passes are compiled on first use and again when the shader's `version` changes. A shader that does not compile does nothing and says so once in the log.

**A helper** (`PluginPart::Helper`, `canvas/helper.rs`). A program of the plugin's own does the work on pictures shared on the graphics card.

- For each layer and effect position there is a session with an `Exchange`: three (input, output) pairs of BGRA textures and one fence, made on Direct3D 11 and opened on Direct3D 12 (`Lender::exchange` in `d3d11.rs`), with an NT handle of each for the helper.
- For frame `n` the canvas copies the picture into input slot `(n - 1) % 3` and its submission signals the fence to `2n - 1`. After the submission it tells the helper (`HelperLink::frame`). The helper signals `2n` when it has written the output.
- The canvas never waits. It shows the newest finished output, `(done - 1) % 3`, so the effect is one frame late. The next submission waits on the fence value `2 * done` before reading that output.
- A new frame is sent only when the helper has finished the one before, because the fence only goes up.
- A helper behind for more than `LATE` (120) program frames in a row, or one whose `state` is `Failed`, is stopped on that layer and the picture goes on without the effect.
- Only program draws open sessions and send frames. Previews and snapshots show what the program has. Sessions the last program draw did not use are closed (`begin_program`).

A plugin's **source** (`SourceRef::Helper`) uses the same mechanism: a blank see-through picture is uploaded as the layer's picture and the part's helper is the layer's first effect. `pipeline/scene.rs` makes the picture as large as the layer is on the canvas (sides kept within `SOURCE_SIDE`, 16 to 3840) and remakes it once a new size has stayed for `RESIZE_SETTLE` (250 ms).

`examples/helper_canvas.rs` runs a helper effect on the real compositor without the app and measures what comes back. `examples/source_canvas.rs` runs a helper as a source over a magenta background, tells it made-up texts, totals and events, and says how much of the background shows through. Both are for trying a new helper in steps (hello and open, one frame, many).

## 6. Drawing the scene in the pipeline

`pipeline/scene.rs`, `SceneRunner`. It lives inside the program's `VideoPipeline` (`Main::Scene`).

- **Feeds.** A `Feed` is one open source, whichever layers show it. A screen or a window captured another way (`CaptureChoice`) is another feed. Keys count up from 1. `COVER_KEY` (`u64::MAX`) is the transition's cover.
- **Opening.** A source new to the scene is opened on a thread of its own (`open`), because a camera takes a second or more. The layer appears when its source is ready. `SceneRunner::new` waits up to `FIRST_PICTURE` (2.5 s) for the shown layers' first pictures so a stream or a recording does not begin with an empty canvas.
- **Retry.** A source that would not open, or went away, is tried again after `RETRY` (5 s). A closed window or a stopped sender keeps its last picture (`State::Lost`).
- **`poll(take)`.** Takes in a changed scene (`scene::shared().version()`), sources that finished opening and, if `take` is true, each source's newest picture (`take_picture`, then `Compositor::load` or `upload`). `take` is false while no picture is due: a 144 Hz screen sends more pictures than a 60 fps program needs, and each one taken would be a copy and a draw nobody sees.
- **`draw()`.** Draws only if something changed (`dirty`), an effect is animated, a plugin source says it is moving, or a switch is under way.
- **Shared sources.** `take_scene(scene, next, leaving)` keeps the feeds of the program's scene, the next scene and a scene that is going. A source two scenes share stays open across a switch.
- **Reports.** `report()` sends layer statuses for the program's and the next scene's layers when they changed.
- **Stopping.** `stop()` stops every capture and waits up to `OPENING_WAIT` (3 s) for a source still being opened.

The **next-scene preview**: with "preview scene before transition" on (`StudioConfig.preview_scenes`, default true), a clicked scene becomes `studio.next` and is handed over with `set_next_scene`. The pipeline opens its sources beside the program's. `next_scene_snapshot` asks the pipeline for a small JPEG of it (`Compositor::render_small`, at most 960 x 540). Switch (`switchToNext`) puts it on the program with `switched = true`; nothing has to be reopened.

`layer_snapshot(layer)` works the same way for one layer with its effects, for the effects window.

## 7. Transitions

Settings: `Transition { kind, ms, color, cover, cut }` in `transition.rs`, part of `StudioConfig`. Default: `fade`, 300 ms, `#000000`, no cover, cut 0.5.

| `kind` | `Plan` | What `stage(plan, after)` returns |
| --- | --- | --- |
| `instant` | none | The new scene at once. |
| `fade` | `Fade { length }` | The new scene over the old at strength `x*x*(3-2x)` (slow at both ends). |
| `color` | `Color { length, rgb }` | The color at strength `1 - |2x - 1|`; the scene underneath is the new one from `x >= 0.5`. |
| `cover` with an image | `Cover { length, cut, fade: 0.25, alpha: true }` | The image comes and goes over `IMAGE_FADE` (a quarter of the time each); the scene changes at `cut`, clamped to 0.25..0.75. |
| `cover` with a video | `Cover { length: the file's, cut, fade: 0, alpha: false }` | The video at full strength from first picture to last; the scene changes at `cut`. |

`x` is the share of the time gone. `ms` is clamped to `MS` (50 to 10 000). A cover video longer than `VIDEO_MAX` (30 s) is cut short. A cover that is not there (none chosen, not read yet, unreadable) makes the switch instant.

Flow:

1. The page calls `set_program_scene(layers, true)`.
2. `SceneRunner` sees `switches` change and calls `begin_switch`. It reads `program::config().transition`, makes the `Plan`, keeps the leaving scene's layers in `Switching { from, began, plan }` and starts a cover video with `Cover::play`. A switch in the middle of another starts from the scene that was coming.
3. For every picture of the switch, `stage` says what is on the canvas. The pipeline calls `Compositor::render_over(base, &Over { scene, color, picture })`.
4. `Canvas::render_over` (`canvas/transition.rs`) draws the base scene as usual, then up to three overlay draws in the same submission: the other scene (drawn first into a scratch target the size of the canvas), a color, and a picture. The picture is placed by `covering`: as large as needed to cover the canvas, shape kept, centred.
5. When `stage` returns `None` the switch is over and the leaving scene's sources are let go with the next look at the scene.

The cover file is read by `transition::Cover` on its own thread: an image once with Windows' image codecs (longer side at most `IMAGE_MAX`, 3840), a video picture by picture with `aw_file::FileReader`. `keep_cover` looks at the settings every `COVER_LOOK` (1 s) for another file. Extensions `png, jpg, jpeg, bmp, gif, tif, tiff, webp` count as images; anything else is tried as a video. A video's sound is not played and its pictures count as solid, because Windows' decoders give no alpha.

`pick_transition_cover` opens Windows' Open dialog on a thread of its own. `transition_cover(path)` says what a saved file is now.

Because the transition is drawn on the canvas, a stream and a recording show it as the preview does.

## 8. The preview and the program: two encodes

`pipeline/video.rs`. `VideoSettings.program: Option<ProgramHooks>` is set only for the program channel (`studio::start_pipeline`).

```
ProgramHooks {
  taken:   Fn() -> bool   // an output, a recording, a live viewer or a look takes the program
  steady:  Fn() -> bool   // an output runs: a service is owed a steady rate
  preview: Arc<PreviewOptions { hidden, divide, fps }>
  retune:  Arc<AtomicU64> // bumped when only the encoder needs remaking
  encode:  Fn() -> Option<(bitrate_kbps, keyframe_s, Tuning)>
}
```

### 8.1 The program's encode

- `program::encode_for(id)` gives `ProgramEncode`: the canvas size (`canvas_size`: width 320 to 7680 and height within `presets::HEIGHTS`, both made even), fps clamped 5 to 240, bitrate clamped 500 to 100 000 kbit/s, keyframe interval clamped 1 to 10 s, the `Tuning`, the scale quality and the encoder choice.
- `scale_bitrate` is false for the program: its bitrate is exactly as set. A share scales a preset's bitrate to the picture size.
- The program is encoded only while `taken()` is true. When it becomes true, the next picture is a keyframe.
- While `steady()` is true (an output runs) or a keyframe was asked for, the last picture is repeated at the full frame rate whenever no new one came. Otherwise the share rules apply: no repeat until nothing new came for three intervals, then the full rate for `STILL_AFTER` (half a second) so the encoder sharpens the picture, then one repeat every `STILL_REPEAT` (a quarter of a second). A recording keeps each picture's own time, so it is not owed a steady rate.
- The scene is drawn once per outgoing picture, just before conversion, however many pictures its sources sent since.
- Pacing: a new picture is accepted from 9/10 of an interval after the last. The next due time is one interval after the last due time unless the picture was a whole interval late. The comment records the two errors this avoids: 57 fps for 60 when counted from after drawing, and 63 fps for 60 when counted from now alone.

Measurement in the comment: encoding costs the card the same whether a picture changed or not, 20% of its encoder for 1080p60 either way and 2% at four pictures a second.

### 8.2 The preview's encode

`Parts::fit_small` makes a second converter and encoder (`Small`):

- Size: the canvas divided by `divide` (1, 2 or 4), even, at least 64 a side (`small_size`).
- Frame rate: 60, 30 or 15 (`PreviewView::tidy`), never above the program's.
- Bitrate: `small_kbps` = pixels x fps / 5000 kbit/s, clamped 1500 to 16 000. This is a fifth of a bit per pixel. The comment records why it is not tied to the program's bitrate: half a 6 Mbit/s stream's picture got 1 Mbit/s and showed its blocks.
- Fastest scaler, `Tuning::live()`, keyframe interval 10 s.
- It encodes only when the canvas was drawn anew since its last picture, or the page asked for a keyframe. When the canvas stops changing, the last picture is sent `SMALL_SHARPEN` (8) more times so it sharpens, then nothing.
- With `hidden` set there is no preview encoder at all. A preview that could not be made is not tried again with the same size and rate.

Preview pictures go out as `VideoEvent::Preview` and reach only the Studio's preview (`Shown::Preview`). The program's own pictures (`VideoEvent::Frame`) go to live viewers, outputs, the recording and looks at the channel (`Shown::Looks`), not to the Studio's preview.

With the preview hidden and nothing taking the program, the canvas is not drawn. The pipeline then wakes ten times a second to look for a change of scene or of mind.

Preview options are kept under the settings key `studio.preview` and set with `set_studio_preview`. Defaults: not hidden, divide 2, 30 fps. The running pipeline reads them at every picture.

### 8.3 Changing the encode

`program.rs` keeps `uses: (Vec<Use>, Option<Encode>)`: what runs on the program (`Stream`, `Record`) and the encode the first of them started with.

- `program_begin(Stream)` always sets the stream's encode. `program_begin(Record)` sets the recording's encode only when nothing else runs. A recording started while a stream runs saves the stream's feed.
- Going live while a recording runs switches the recording to the stream's feed: the recorder's `keyframed` flag is cleared, so it waits for the new feed's first keyframe and carries on in the same file.
- A stream cannot start while a recording is being made in HEVC (one file holds one codec). The error says to stop the recording or record in H.264.
- `program_end` removes the use. When nothing is left and the encode in use differs from the stream settings, the program goes back to the stream settings.
- `reencode(old, new)`: with the same encoder chosen, only `retune` is bumped. The pipeline then calls `Parts::retune`, which finishes the old encoder (200 ms), opens a new one and starts with a keyframe. Sources, canvas and preview carry on. With another encoder chosen (which may be on another graphics card) `restart_program` restarts all pictures.
- `set_studio_settings` applies a changed canvas (restart) or a changed stream encode (`reencode`) only while the program is idle. A running stream or recording keeps the encode it started with.
- `studioGoLive` on the page waits 1500 ms after `program_begin('stream')` reported a restart, so the service gets the new picture from its first frame.

### 8.4 Encoder choice and plugins

`open_encoder` in `pipeline/video.rs` picks the encoder: a plugin's encoder with role `video.h264-encoder` when one is on and takes the card and stream, else the hardware encoder chosen, else the software encoder. A plugin encoder that stops falls back to the hardware encoder and then the software one. For a recording in HEVC a plugin part with role `video.hevc-encoder` is used; without one the recording is encoded in H.264 and a note says why ("no plugin that encodes HEVC is on" or the plugin's own reason).

## 9. Audio

### 9.1 Sources and tracks

`studio_audio.rs`. Constants: `TRACKS` = 6, `MAX_SOURCES` = 12, `MAX_EFFECTS` = 12 per source, `MAX_LEFT_OUT` = 32 apps per "leave out" effect.

A `SourceConfig` has `id`, `name`, `kind` (`Desktop`, `App`, `Input`), `target` (an app's executable or an input device id, or none for the Windows default), `gain` (1 leaves it as captured, up to `tracks::MAX_GAIN`; the page documents the top as 4 and the fader shows up to 200%), `muted`, `hidden`, `tracks: [bool; 6]`, `effects` and `mono`. The list is saved under `studio.audioSources`. With nothing saved the Studio starts with "Desktop" and "Microphone", both on track 1, the microphone mono.

`ensure(shared, wanted)` starts one `Capture` thread per source while the Studio is open, streams or records, and stops them otherwise.

Per packet (about 10 ms of interleaved stereo at 48 kHz) a source's thread does this, in order:

1. If the config's version changed, rereads it and calls `Chain::set` with the effects that are on.
2. `Chain::process`: the effects.
3. Gain, clamped to -1..1.
4. Mono: left and right averaged and written to both.
5. Levels for the page (`LevelWindow`, every `METER_WINDOW_FRAMES` = 2400 frames, 50 ms): the UI event `studioLevel` with `peakDb`, `rmsDb`, `leftDb`, `rightDb`.
6. If the source is muted, or scenes have their own audio sources and this one is not in the program's scene, it leaves every mix.
7. Otherwise it pushes its samples into `stream_mix` if it is on the streaming track (`program::stream_track()`), and into each `record_mix[t]` it is on.

Levels are sent whether or not anything takes the mixes, so an idle Studio only meters.

`Heard::Waiting` and `Heard::Failed` become a note on the source (`studioAudioNote`), and the source leaves the mixes.

### 9.2 The mix bus

`aw-mixer/src/lib.rs`, `MixBus`. One bus per destination: `stream_mix` and six `record_mix`.

- `set_active(false)` forgets everything. `push` does nothing while the bus is not active, so a mix keeps sound only while something takes it.
- A track joins the mix once it holds `PRIME_FRAMES` (40 ms). It holds at most `MAX_FRAMES` (200 ms); beyond that the oldest sound goes. A track that runs dry must fill up again before it rejoins.
- `take(frames)` sums the primed tracks' oldest sound and clamps to -1..1.

### 9.3 The effects chain

`aw-mixer/src/effects.rs`. `AudioEffect` is serde-tagged by `kind`. `Chain::set` keeps each unit's state when the same kinds come in the same order; anything else starts afresh. As with video, the page lists effects top first and the top one is applied last.

| Effect | Parameters (clamp, value used when not finite) | How it works |
| --- | --- | --- |
| `gain` | `db` -60..30 (0) | Multiplies by `10^(db/20)`. |
| `noiseGate` | `thresholdDb` -96..0 (-40), `attackMs`, `holdMs` 0..5000 (200), `releaseMs` | Opens above the threshold, closes `GATE_HYSTERESIS_DB` (4 dB) below it, held open for `hold`. Attack and release are smoothing times, 0.01..10 000 ms (10). |
| `compressor` | `thresholdDb` -60..0 (-18), `ratio` 1..30 (4), `attackMs`, `releaseMs`, `makeupDb` -30..30 (0) | A smoothed peak envelope; what is over the threshold is turned down by `1 - 1/ratio`, then make-up gain. |
| `limiter` | `ceilingDb` -30..0 (-1), `releaseMs` | Gain goes down at once and comes back gradually. |
| `equalizer` | `lowDb`, `midDb`, `highDb`, each -20..20 (0) | Three biquads: low shelf at 200 Hz (Q 0.707), peak at 1 kHz (Q 0.8), high shelf at 5 kHz (Q 0.707). |
| `highPass` | `hz` 20..500 (80) | One biquad, Q 0.707. |
| `noiseSuppression` | none | `aw-denoise`, one stream per channel. The sound comes out 10 ms later. |
| `leaveOut` | `sources: bool`, `apps: [exe]` | Does nothing to the sound. The capture reads it (9.4). |
| `plugin` | `part`, `settings` | A plugin's audio filter with role `studio.audio-filter` (9.5). |

The biquads are the Audio EQ Cookbook forms, with one state per channel.

### 9.4 Leaving apps out of the Desktop

Windows leaves only one process tree out of a loopback capture. So a Desktop source with a `leaveOut` effect that is on is captured differently.

- `studio_audio::resolve` collects the named apps and, with `sources: true`, the executables of every other source of kind `App`. `tidy_apps` lowercases, sorts and dedupes them and drops Anchor Watch's own executable. If the list is empty the Desktop is captured as usual. Otherwise the source resolves to `Source::AllBut { own, apps }`.
- `pipeline/audio.rs` `capture_all_but` then captures each app that has sound open on its own and mixes them 10 ms at a time. The apps that play are looked up again every `APPS_EVERY` (500 ms), at most `MOST_APPS` (24) at once. System sounds belong to no app and are not in it.
- Windows also lets only one capture take a given app's sound at a time. `pipeline/audio.rs` `take(pid)` therefore shares one capture per process tree among everything that wants it (a call's shared audio, a Studio app source, a Desktop "all but"). A taker more than `BEHIND` (128 packets, about 1.3 s) behind is dropped. The shared capture's buffer is `BUFFER_MS` (10 ms).
- `look_again()` sets every source's `recheck` flag when a source came or went or an effect changed, so a Desktop that leaves the other sources out follows at once. Otherwise a capture checks its source every `RESOLVE_EVERY` (2 s).

### 9.5 Plugin audio filters

`aw-mixer/src/plugin.rs`. The mixer asks a loader the app set (`set_loader`) for a part by `<plugin id>/<part id>`. A filter is made on a thread of its own; until it is ready the sound goes through unchanged. A filter that fails is let go with the reason in the log, and the sound goes through. `plugins_changed()` bumps a generation so running effects ask the loader again.

### 9.6 Per-scene audio

With "unique per scene audio sources" on (`saved.sceneAudio` on the page), each scene lists its audio sources by id. `#send` passes the program scene's list to `set_studio_audio_scene`; sources not in it are silent (step 6 above). With it off, the command gets `null` and every source sounds in every scene. Either way a source is one source with one set of tracks and settings.

### 9.7 The microphone mute

`pipeline/audio.rs` has two flags: `MIC_MUTED` for voice shares and `STUDIO_MIC_MUTED` for the Studio's microphone captures. `set_mic_muted(muted, studio)` sets both. The page links them or not (`aw.studio.linkMute` in `lib/rtc.ts`, `app.linkMute`). While they are not linked, `STUDIO_MIC_MUTED` stays false and the Studio's audience goes on hearing someone who muted for the voice channel only.

## 10. Outputs

### 10.1 Starting

`host.rs` `start_outputs(request { channel?, targets: [id] })`:

1. Refuses an empty list or more than `program::MAX_LIVE` (4) targets.
2. Takes the channel the Studio previews unless one was named, and that channel's keyframe flag.
3. Makes a `Plan` per target id from `program::target(id)`: `Custom { url, secret }` (the address from the settings and the saved key), `Service(service)`, or `Not(reason)`.
4. Stops outputs already running (`take_output`).
5. On a blocking thread, for each plan: a service is asked for its address and key now (`Hub::ingest`); `output_config(url, secret)` picks the protocol with `protocol_of` and builds the config; `Output::start(config, keyframe)` starts it. A target that cannot be started gets a `Failed` status of its own and the others go on. If none started, the reasons joined are the error.
6. Calls `hub.start()`: chat and events are read while a stream is sent, Studio open or not.
7. Starts one `OutputAudio` on `studio_audio::get().stream_mix` for all outputs.
8. `shared.outlet.set_outputs(channel, outputs)`.

`protocol_of(url)`: starts with `srt` is SRT; `http://` or `https://` is WHIP; anything else is RTMP. The saved secret is the stream key for RTMP, the passphrase for SRT and the bearer token for WHIP.

Only target ids cross from the page. Addresses and keys stay in the back end.

`stop_output` takes the outputs off the outlet and drops them on a blocking thread. Dropping ends each on its server (WHIP's DELETE, RTMP's `deleteStream`, SRT's shutdown). `output_status` returns a `TargetStatus` per target.

### 10.2 One encode, several outputs

`pipeline/outlet.rs` `Outlet` holds `(channel, Vec<Arc<Output>>)`. The program's pipeline callback in `studio::start_pipeline` calls `outlet.outputs_for(id)` for every encoded picture and hands the same bytes to each output. Pipelines check the outlet per packet, so starting or stopping an output never restarts capture.

`pipeline/output.rs` `OutputAudio` takes `mix.take(FRAME_SAMPLES)` every 20 ms on its own clock and encodes the mix **once per codec**: Opus at 128 kbit/s for WHIP, AAC for RTMP and SRT at `program::stream_audio_bitrate()` (the setting clamped to 96..192 kbit/s, then the nearest value in `aw_encode::aac::BITRATES` at or below). Every output gets the packets of its kind. The AAC encoder's first frame (priming) is left out so the sound stays in time with the picture. `AAC_CONFIG` is `[0x11, 0x90]` (AAC-LC, 48 kHz, stereo).

### 10.3 What all protocols share

`aw-transport/src/output.rs`.

- `Output::start` validates the address (an unusable address is an error at once) and spawns a thread running `supervise`.
- **Retry.** A dropped or failed session is made again after `BACKOFF`: 500 ms, 1 s, 2 s, 5 s, then 10 s for every further attempt. The attempt count starts over once a session sent media.
- **Refusal.** `Failure::Refused` (a wrong key, an unknown stream) sets `OutputState::Failed { reason }` and the output is not tried again. It drains incoming media until stopped.
- **Late frames.** A frame that waited `LATE` (1500 ms) to be sent is left out, and so is the video after it up to the next keyframe that is on time (`Gate`). The keyframe is asked for only once frames are on time again.
- **Keyframes.** `keyframe_wanted` is set at the start of every session, after frames were left out, and when the server asks.
- **Pacing.** `Pacer` sends at twice the rate media came in over the last second, at least `PACE_FLOOR` (8 Mbit/s), at most `PACE_BURST` (16 KB) at once. The comment records why: a keyframe is dozens of packets at once and a receiver's socket lost some on the test PC.
- **Status.** `OutputStatus { state, protocol, server, framesSent, framesDropped, keyframeRequests, kbps, fps }`, with `kbps` and `fps` over the last 3 s, updated twice a second. States: `Connecting`, `Listening` (SRT's listener mode), `Sending`, `Retrying { attempt, inMs, reason }`, `Failed { reason }`. (Exact variant spellings are in `OutputState`; it serializes camelCase with the tag `state`.)

### 10.4 RTMP

`aw-transport/src/rtmp.rs`. One TCP connection, TLS for `rtmps://`.

1. Handshake: C0 and C1 out, S0, S1, S2 in, C2 (S1 echoed) out. `HANDSHAKE` is 1536 bytes.
2. Set chunk size to `CHUNK` (4096) at once (streams start at `DEFAULT_CHUNK`, 128).
3. `connect` to the application, `createStream`, `publish` with the stream key, each waiting for the server's `_result` or `_error` up to `STEP_LIMIT` (10 s).
4. Media as FLV tags: the H.264 sequence header (an `AVCDecoderConfigurationRecord` with one SPS and one PPS), then each picture with its NAL units length-prefixed; the AAC sequence header, then each raw AAC frame. `onMetaData` is sent from the SPS. Timestamps are milliseconds from when publishing started. Chunk streams: 2 control, 3 command, 4 audio, 5 data, 6 video.
5. Closing: unpublish and delete the stream, as far as the server takes it in a second.

With no key given, the address's last part is the key.

Limits: `MAX_CHUNK` 1 MiB, `MAX_MESSAGE` 16 MiB, `MAX_CHUNK_STREAMS` 64, `MAX_UNFINISHED` 32 MiB (what the other side may make this side hold). Media waits in the channel while `BACKLOG` (256 KiB) is unsent. Nothing written for `STALL_LIMIT` (15 s) while something waits means the connection is stuck. A server that closes within `EARLY_CLOSE` (5 s) of the stream starting most likely refused the key and is treated as a refusal.

### 10.5 SRT

`aw-transport/src/srt/` (`mod.rs`, `conn.rs`, `packet.rs`, `crypto.rs`) and `ts.rs`. Everything is written in this crate after the reference SRT library's behavior on the wire; no SRT library is shipped.

- **Address.** `srt://server:port` with optional `?streamid=`, `passphrase=`, `latency=`, `pbkeylen=` (16, 24 or 32) and `mode=listener|caller`. A value over 60 000 for `latency` is taken as microseconds. Latency is clamped 20 to 8000 ms; the default is `DEFAULT_LATENCY_MS` (120). A passphrase is 10 to 79 characters. A stream ID is at most 512 characters. With no server (`srt://:9000`) or `mode=listener` the output waits for a receiver, one at a time, and reopens at once after a session ends.
- **Handshake.** HSv5: induction, then conclusion with the SRT extensions (version `0x00010503`, flags, latencies, stream ID, key material). Repeated every `HANDSHAKE_REPEAT` (250 ms) for `HANDSHAKE_LIMIT` (3 s).
- **Live mode.** Data packets of at most `MAX_PAYLOAD` (1316 bytes, seven TS packets). The receiver's ACKs are answered with ACKACK; NAKs queue retransmissions, which go first. A packet asked for again within `RESEND_GAP` (15 ms) of its last resend is not sent twice. Retransmissions stop being queued once `MAX_QUEUED` (1 MiB) waits for the pacer. Media waits in the channel while `BACKLOG` (512 KiB) waits. Keepalive every 1 s; nothing from the peer for `PEER_SILENCE` (5 s) ends the connection.
- **Encryption.** AES in counter mode over each payload (Windows CNG). The stream key is random, wrapped with RFC 3394 in a key derived from the passphrase with PBKDF2-HMAC-SHA1, `PBKDF2_ROUNDS` 2048.
- **Refusals.** Rejection codes map to words: `REJ_BADSECRET` (10), `REJ_UNSECURE` (11), `REJ_CRYPTO` (17), `REJ_ROGUE` (4), `REJX_FORBIDDEN` (1403). A busy server is retried; the rest are refused for good.
- **Payload.** `TsMuxer` writes an MPEG transport stream: H.264 on PID `0x100`, AAC with ADTS headers on PID `0x101`, PAT and PMT (PID `0x1000`) before every keyframe and at least every 250 ms, a PCR with every picture, an access unit delimiter before each picture. Times are 90 kHz. Presentation runs `DELAY` (200 ms) behind the clock.

### 10.6 WHIP

`aw-transport/src/whip.rs` (RFC 9725).

1. The output makes an SDP offer with str0m and POSTs it to the address, with the stream key as `Authorization: Bearer`.
2. The server answers 201 with its SDP and a `Location` for the session. `resource()` resolves a full URL or a path against the endpoint. The key is sent only to the server it was meant for, should the session's address point somewhere else.
3. Media is plain WebRTC: the same H.264 the viewers get and one Opus track.
4. A session has `CONNECT_LIMIT` (10 s) to connect.
5. Closing sends DELETE to the session's address (best effort).

Which HTTP statuses count as a refusal rather than a retry was not checked in detail for this chapter.

### 10.7 Test sinks

`rtmp_sink.rs`, `srt_sink.rs` and `whip_sink.rs` are small servers that take a stream and count what arrives. They are built only with the `test-sinks` feature, which the crate's tests and examples turn on. The app is built without them.

## 11. Recording and the replay buffer

`program.rs`.

`start_recording(mode)`:

1. Needs a program channel ("Open the Studio and pick a scene first.").
2. Remembers `mode` in `StudioConfig.record.mode` (the only place it is kept; the page reads it from there).
3. Cache folder: `%LOCALAPPDATA%\Anchor Watch\studio-recording` (continuous) or `...\studio-replay` (cached), from `cache_dir`.
4. A continuous cache folder that still exists was never saved (the app closed or crashed while recording). It is renamed to `studio-recording <stamp>` and the path is returned once in `ProgramView.unsavedRecording` so the page can tell the user.
5. Opens an `aw_cache::Cache` with `Limits`: continuous 24 hours and 1 TiB (`1 << 40`); cached `cache_minutes` clamped 1 to 60 (default 5) and 16 GiB.
6. Begins a cache session whose tracks are named "Track N" for each chosen track in `record_tracks`.
7. `begin(Use::Record)` (section 8.3), asks the channel for a keyframe, stores the `Recorder`, and starts `studio_audio::start_recording(tracks)`.

While recording:

- `record_video(channel, data, keyframe, captured)` is called from the pipeline callback for every program picture. Nothing is kept until the first keyframe (`keyframed`).
- `RecordAudio` (in `studio_audio.rs`) runs one thread: every 20 ms it takes each chosen track's mix and encodes it with Opus at `RECORD_BITRATE` (160 kbit/s). Packets go to `record_audio(position, ..)` with a capture time `MIX_DELAY` (45 ms) in the past, because a mix holds 40 ms before it gives any.

`stop_recording`:

- Continuous: `save(.., Part::Whole)` exports the session as one MP4 in `Videos\Anchor Clips\Recordings` through `aw_clip::export` with `recording: true`, each chosen track on its own, AAC at the recording's `audio_kbps` clamped 96 to 192. The clip is added to the clip list (`settings.add_clip`).
- Cached: nothing is saved.
- Once saved (or there was nothing to save) the cache folder is removed (`remove_cache`, which retries briefly). A failed save keeps the cache for another try.

The clip studio on a running recording (`StudioClip.svelte`): `studio_clip_open` makes a `Playback` on the cache, `studio_clip_control` moves it, and `studio_clip_save { name, inMs, outMs, volumes }` cuts the part into `Videos\Anchor Clips\Studio` with the tracks mixed into one at the levels given. A part shorter than 1000 ms after clamping to what the buffer still holds is refused ("That part is no longer kept.").

HEVC: `Encode.codec` is honored for a recording only. `set_studio_settings` forces `stream.codec` to H.264. See 8.4 for the encoder.

The Settings page offers 1, 2, 5, 10, 15 or 30 minutes for the replay buffer.

## 12. Streaming services

### 12.1 Structure

`crates/aw-services`:

| File | What it holds |
| --- | --- |
| `clients.rs` | `Clients` (the app's registrations), `Hosts` (where each service is), scopes, `KICK_PORT`, `KICK_PATH` |
| `oauth/device.rs`, `loopback.rs`, `pkce.rs`, `mod.rs` | The sign-in flows, `Tokens`, `refresh`, `revoke`; SHA-256 and base64url written here |
| `account.rs` | `Account`: who is signed in, the refresh token in the secret store, the access token of the moment |
| `hub.rs` | `Hub`: the three accounts, a reader thread per service, sending chat, `ingest`, `viewers`, `subscribers` |
| `twitch.rs`, `youtube.rs`, `kick.rs` | Each service's API calls and event reader |
| `event.rs` | `StreamEvent`, `Event`, `Author`, `Fragment`, `Bus` |
| `limits.rs` | Chat sending limits |
| `totals.rs` | Running totals for goals |
| `images.rs` | Emote and badge pictures, fetched and cached |
| `fake.rs` | Made-up events from a file, for debug builds |
| `mock.rs`, `tests.rs` | A stand-in web server and the tests |

Everything goes straight from this PC to the service. There is no server in between.

### 12.2 Client registrations (still empty)

`Clients::default()` has every field empty: `twitch_id`, `google_id`, `google_secret`, `kick_id`, `kick_secret`. `Hub::need_registered` then fails every sign-in with "This build of Anchor Watch cannot sign in to X yet.", and `Status.registered` is false. Debug builds can supply values from JSON files named by `AW_SERVICE_CLIENTS` and `AW_SERVICE_HOSTS`.

The module comment explains what each value is: Twitch's app is a public client with only an ID; Google gives a desktop app a "client secret" that cannot be kept one; Kick requires a client secret on every token request and has no public kind of client, so anyone can read it out of the program.

### 12.3 Sign-in flows

`services.rs` `service_sign_in(service)` starts a flow on a background thread and emits `service-signin { service, error }` when it ends. A flow that was called off (`service_cancel_sign_in`) says nothing.

**Twitch: device code (RFC 8628).**

1. `Hub::twitch_code` posts to `{twitch_id}/oauth2/device` with the client ID and `TWITCH_SCOPES` (`user:read:chat user:write:chat channel:read:subscriptions bits:read moderator:read:followers channel:read:stream_key`).
2. The page shows `user_code`; the back end opens the service's page in the default browser (`open_page`, https only, through ShellExecute).
3. `device::wait` asks the token endpoint every `interval` until approved, expired or stopped. A request that failed on the way is tried again.

**YouTube and Kick: browser with a loopback listener (RFC 8252) and PKCE (RFC 7636).**

1. `Hub::browser_flow` builds a `Flow`. YouTube: `{google_auth}/o/oauth2/v2/auth`, host `127.0.0.1`, any free port, path `/`, scope `https://www.googleapis.com/auth/youtube.force-ssl`, extra `access_type=offline` and `prompt=consent`. Kick: `{kick_id}/oauth/authorize`, host `localhost`, port `KICK_PORT` (47821), path `/kick`, scopes `user:read channel:read chat:write streamkey:read`. Kick accepts only the exact registered address, so the port is fixed.
2. `loopback::begin` binds the listener, makes a random `state` and a 64-character PKCE verifier, and builds the page address with `code_challenge_method=S256`.
3. The browser comes back with a code. `Waiting::answer` ignores stray requests (a favicon), refuses anything without the expected `state`, and answers with a small page of plain text. The listener waits at most `PATIENCE` (300 s).
4. `finish` trades the code and verifier for tokens at the token endpoint.

After either flow, `Hub::adopt` asks the service whose tokens these are (`twitch::who`, `youtube::who`, `kick::who`) and stores them with `Account::adopt`.

### 12.4 Token storage and renewal

- Only the refresh token and the account's `Who` are kept between runs, as JSON in the secret store. `services.rs` `Vault` is Windows Credential Manager, one entry per service under `AnchorWatch/service` (a debug build with a data folder of its own uses `AnchorWatch/service-test`). The comment gives the reason for not storing access tokens: Credential Manager takes at most 2560 bytes an entry and an access token is of no use after the app closes.
- `Account::access` returns an access token good for at least `EARLY` (300 s), renewing first if need be. The lock is held across the renewal so two callers never spend the same one-time refresh token.
- A new refresh token is saved before the access token is used. Twitch's old one is dead from that moment, and a crash between the two must not leave the dead one on disk.
- `oauth::refresh` treats 400 and 401 as the service refusing the token itself (`RefreshError`: sign in again). Anything else may work later and does not sign anyone out.
- `Link::api` retries a request once after a 401 with a renewed token (`Account::expire`).
- `Hub::sign_out` stops the reader, forgets the tokens and asks the service to revoke them, which may fail quietly.
- `HTTP TIMEOUT` is 15 s per request (`http.rs`).

### 12.5 Fetching the stream key

`Hub::ingest(service)` is called each time a stream starts. A service's key is never saved.

- **Twitch**: `GET {twitch_api}/helix/streams/key?broadcaster_id=..`; the address is the constant `INGEST`, `rtmp://live.twitch.tv/app`.
- **YouTube**: the stream bound to the broadcast that is on now (`live_now`), else to an upcoming broadcast (`liveBroadcasts?...broadcastStatus=upcoming`), else the account's first stream (`liveStreams?part=cdn&mine=true`). Address and key come from `cdn.ingestionInfo` (`ingestionAddress`, `streamName`). With none set up the error asks the user to open the service's Go live page once.
- **Kick**: `channel(link)` and its `/stream/url` and `/stream/key`.

All three services are sent to over RTMP (or RTMPS, by the address they give).

### 12.6 Live chat and events

`Hub::start()` starts a reader thread for every signed-in service not already read. It is called when the Studio opens (`services_start`) and when a stream starts; never at launch. `services_stop` stops the readers when the Studio closes, unless a stream is being sent.

`Hub::read` loops: connect, read until it breaks, wait, again. The wait starts at 2 s and doubles to at most 30 s; a connection that held for more than 60 s starts the waits over. A `Stay` error (a quota, a missing room) sets a state and a note and waits `again` without backing off. A refused sign-in sets `State::Off` with "Sign in again".

`State` is `off`, `connecting`, `live`, `waiting` or `failed`.

| Service | How it reads | Details |
| --- | --- | --- |
| Twitch | EventSub WebSocket (`twitch_events`, default `wss://eventsub.wss.twitch.tv/ws`) | Keepalive asked for is `KEEPALIVE` (30 s). Subscriptions are made over the web API within ten seconds of the welcome (`subscribe_all`). `KINDS`: `channel.chat.message`, `channel.subscribe`, `channel.subscription.gift`, `channel.subscription.message`, `channel.cheer`, `channel.follow` (v2), `channel.raid`. A kind the service refuses is left out. Duplicate messages are dropped by id. A session reconnect moves to the new address only if it is as safe as the old. Per-receiver gift copies and first-month resub messages are left out so nothing counts twice. Badge pictures are fetched by `set/version`. |
| YouTube | Polling the Data API | Only while a broadcast is on. `LOOK` (30 s) between checks for a broadcast. Between chat asks: never under `FLOOR` (10 s) or what the service suggests, back to the floor when messages came, longer each time none did, up to `CEILING` (30 s) (`next_wait`). The first answer is the chat so far; only its position is kept. A 403 with the quota reason becomes a `Stay` until the allowance renews. |
| Kick | The public chat socket the service's own site uses (`kick_events`, a Pusher address) | Subscribes to `chatrooms.<room>.v2` and `chatrooms.<room>`. A ping after `QUIET` (60 s) without a word. The room number comes from the site's undocumented channel page data (`room`), which often answers 403; then the user types it in (`set_kick_room`, kept as `services.kickRoom`). Event names are matched by their last part only. Close codes 4000 to 4099 mean do not come back the same way. |

The Kick event names are what the site sends today and are not a documented interface. The module comment says so, and that sending and streaming still work when reading stops.

**One event shape.** `StreamEvent { service, own, time, event }`. `Event` (serde-tagged `kind`, kebab-case) covers a chat message (`id`, `author`, `fragments`, `text`), a new or renewed subscription, gifted subscriptions, money (`unit` is `BITS`, `KICKS` or a currency, `micros` in millionths), a follow and a raid. The exact variant names are in `event.rs`. `Bus::publish` reaches every subscriber and drops the gone.

`services.rs` forwards every event to the page as the Tauri event `stream-event`, status changes as `stream-status`, and totals as `stream-totals`.

**Sending.** `send_stream_chat` calls `Hub::send_chat`: the text is tidied to one line with no control characters (`limits::tidy`), at most 200 characters for YouTube and 500 otherwise, and must pass the service's `Limit`. The message comes back on the bus marked `own`, so the chat panel shows it and nothing answers it.

| Service | `Limit::of` |
| --- | --- |
| Twitch | 18 in 30 s |
| Kick | 5 in 5 s |
| YouTube | 3 in 10 s and `YOUTUBE_SENDS_A_DAY` (30) a day |

The same text within `REPEAT` (30 s) is held on every service. `Status.sends_left` shows the day's remainder.

**Viewers.** `stream_viewers(service)` asks the service at most every 20 s (60 s for YouTube) and only when the page asks (`viewers_every`). The stream analytics widget asks every 10 s while live.

**Totals.** `totals.rs` `Totals { subscribers by service, new_subscribers, follows, money by unit }`, kept as `studio.totals`. Money is never added across units. Twitch and Kick say the subscriber count when the reader connects; YouTube never does, so there it is the ones seen since the last reset. `reset_stream_totals` starts the counts over.

**Pictures.** The page may not load anything from the internet. `stream_image(url)` returns a `data:` address. `images.rs` fetches only from `HOSTS` (`static-cdn.jtvnw.net`, `files.kick.com`) over https, checks the bytes are a picture by how they start, names the cache file by a hash of the address, and trims the cache to `MOST_CACHE` (256 MiB), oldest first.

**Made-up events.** A debug build replays the file named in `AW_FAKE_EVENTS` (`fake.rs`): one JSON object a line with optional `after_ms` and `repeat`. Nothing in a release build reads it.

### 12.7 The live chat panel

`LiveChat.svelte` shows the merged chat with subscriptions, money and follows as lines among the messages, a filter per service, and a box that sends to every service that is on. It only shows; the back end reads and sends.

## 13. Automation

`automation.rs`. Plugins' parts with role `studio.automation` are WebAssembly modules (`aw-wasm`) that are told the stream's events and may ask for things. Nothing here knows any one plugin.

- A thread waits on the hub's event bus, or until the soonest time a module asked to be woken. Modules start with the first event after their plugin is on, never at launch. `sync` starts new parts, restarts changed ones (by `Spec.version`) and stops the rest. A module that fails stays stopped until its version changes.
- A module is never told the app's own messages (`own`).
- `judge(text, allowed)` parses an `Ask` (`deny_unknown_fields`): `Chat { service, text }`, `Studio(StudioAction)` or `Wake(ms)`.
  - `Chat` needs the `chat_send` permission. A text that starts with `/` or `.` after trimming is refused: a chat would take it for a command.
  - `Studio` needs `studio_control`.
  - `Wake` is at most `FURTHEST_WAKE` (24 hours) ahead.
  - Being told anything needs `stream_events`.
- Chat goes through `Hub::send_chat`, so the same limits apply.
- Studio changes are capped at `MOST_ACTS` (10) a second for all automations together.

`StudioAction` (tagged `kind`, lowercase):

| Action | Fields |
| --- | --- |
| `layer` | `scene`, `layer`, `set`: `show`, `hide`, `toggle` |
| `effect` | `scene`, `layer`, `effect`, `set`: `on`, `off`, `toggle` |
| `scene` | `scene` |
| `audio` | `source`, `set`: `mute`, `unmute`, `toggle` |

The page owns the scenes, so the back end emits `studio-act { n, by, action }` and `Studio.act(a)` in `studioState.svelte.ts` carries it out, with the Studio's view open or closed. Only the main window answers. It replies with `studio_act_done(by, problem)`; a change that could not be made (a source deleted since it was picked) is reported on the part.

## 14. Web widgets and the widget panels

**Panels.** `lib/studioWidgets.svelte.ts`: the Studio has two panels for widgets, `left` (the window's left) and `middle` (under the preview's bar while the preview is put away). A widget is in one of them, in rows. Placement is kept in `localStorage` under `aw.studio.widgets`, including widgets that are not there now. Widget ids are `stream-stats` or `web:<id>`. Dragging onto another widget's left or right quarter puts it beside that one; onto the rest, into a row of its own above or below.

**Stream analytics** (`widgets/StreamStatsWidget.svelte`): per place Go Live sends to, the viewers (a service only), bit rate, frames a second and frames left out. The figures are the outputs' own statuses.

**Web widgets** are a built-in plugin (`'web-widgets'`). The list is kept by the page in `localStorage` under `aw.webWidgets`: at most `MAX_WEB_WIDGETS` (12), names up to 40 characters, heights 200 to 1200 pixels (default 360), `https://` only (an address typed without its start is taken as https).

`webwidgets.rs` shows each as a browser view of its own, laid over the place the page gives:

- `web_widget_show(id, url, place)` opens a child webview labeled `web-<id>` the first time, moves it after that, and navigates when the address changed. `label` accepts only lower-case letters, digits and dashes. `address` accepts only `https://`.
- `web_widget_hide`, `web_widget_reload`, `web_widget_close(id | none)`.
- A hidden view keeps running, so a sign-in or a half-filled form is still there when it shows again. All are closed when the Studio is.
- The app's commands are allowed to the app's own views by name in `capabilities/default.json` (`main`, `pop-*` and `overlay`). A `web-<id>` view is not among them, so its page can call nothing of the app.
- The view uses the same browser arguments as the app's other views (`popout::BROWSER_ARGS`); the comment says views that share the app's browser data must agree on them.

The view is drawn over everything in the window. `WebWidget.svelte` therefore hides it whenever its room is not all visible or something of the app's must be on top (a window, a menu, a widget being dragged), by asking the page what element is at the room's middle and corners.

## 15. External sources

### 15.1 Model

`external.rs`. An `ExternalConfig` has `id` (`ext-` and 12 characters), `name` (at most `MAX_NAME_CHARS`, 40), `kind` (`rtmp`, `srt`, `http`, `gopro`), and per kind `key`, `passphrase`, `url` or `address`. At most `MAX_SOURCES` (16). The list is saved sealed (`Settings::set_sealed`) under `external.sources` and opened again at launch (`external::start`).

An RTMP or SRT source starts with no key: any sender that reaches the server is taken for it. `add_external_key(id)` gives it a key (`ingest::new_key()`), and from then on only a sender with that key is taken.

A source is received from the moment it is added until it is removed, so the Studio can say whether it is coming and show its thumbnail. Decoding happens only while its channel's picture runs. A source is not a channel until `add_channel` makes it one, and it can then be a layer of a scene.

Every source has an `aw_transport::ingest::Feed`:

- `push(media)` counts the unit, keeps the pictures since the latest keyframe (at most `GOP_UNITS` 600 or `GOP_BYTES` 48 MiB) and hands it to every subscriber.
- A subscriber starts with the pictures since the latest keyframe, so a decoder shows the current picture at once. One with more than `QUEUE` (2048) units waiting is cut off and starts again from the latest keyframe.
- `begin(from)` starts a session for a new sender; an older sender still connected stops (`is_current`).
- `receiving()` is true while media arrived within `QUIET` (3 s). Sound counts as part of the source for `SOUND_GONE` (10 s) after the last of it.
- `Media` is `H264` (one Annex B access unit, keyframes with SPS and PPS first), `Jpeg` or `Aac` (a raw frame or ADTS frames).

### 15.2 Ingest paths

| Kind | Receiver | Address shown | Notes |
| --- | --- | --- | --- |
| `rtmp` | `ingest::RtmpServer` | `rtmp://<LAN address>:1935/live`, and the key if the source has one | `RTMP_PORT` 1935, or a free port if another program has it. Simple handshake, `connect`, `createStream`, `publish` matched to a source (15.4), acknowledgements (`WINDOW` 2 500 000), pings, FLV tags (also in aggregate messages, type 22). Players are turned away. `MAX_CONNECTIONS` 32, `SETUP_LIMIT` 15 s, `SILENCE` 15 s. The same key published again from elsewhere wins. |
| `srt` | `ingest::SrtServer` | `srt://<LAN address>:9000`, and the key as the stream ID if the source has one | `SRT_PORT` 9000. One UDP port for every caller. Induction with a cookie, conclusion with stream ID, latency and key material. `LATENCY_MS` 120 (the caller's larger one wins), `MAX_CALLERS` 16, `PEER_SILENCE` 5 s, ACK every 10 ms, NAK every 30 ms, `MAX_WAITING` 8192 out-of-order packets. With a passphrase the call must be encrypted and every data packet must be. A sender's key change mid-call is followed. The payload is an MPEG transport stream read by `demux.rs`. |
| `http` | `ingest::HttpCamera` | the link, password left out | `http://` or `https://`. MJPEG (`multipart/x-mixed-replace`), MPEG-TS, or a single JPEG fetched again every `SNAPSHOT_EVERY` (200 ms). Basic or Digest (MD5) authentication from the link's user and password. `CONNECT_LIMIT` 5 s, `SILENCE` 10 s, `MAX_HEADER` 16 KiB, `MAX_PICTURE` 16 MiB, `MAX_REDIRECTS` 3. Reconnects with a growing wait (`BACKOFF`, six steps; the values are in `http.rs`). A password given for an https link is not sent after a redirect to plain http. |
| `gopro` | `gopro::GoProSource` and `ingest::UdpTsListener` | `http://<camera address>` | The camera's control API on port `PORT` (8080): camera info for the name, wired USB control on, webcam start with a port, keep-alive every `KEEP_ALIVE_EVERY` (3 s), stop and exit. The camera sends MPEG-TS over UDP to `GOPRO_UDP_PORT` (8554). No picture for `FIRST_PICTURE` (10 s) restarts the webcam. `CALL_LIMIT` 3 s per call. |

`demux.rs` reads any transport stream by its tables (PAT, then PMT), takes H.264 (`0x1b`) and AAC with ADTS (`0x0f`), follows the 33-bit clock across its wrap, and names other codecs in words instead of showing them. `flv.rs` reads AVC and AAC tags, including the enhanced form with a FourCC; HEVC is refused in words.

`UdpTsListener`: one port takes several senders. A source with an address takes only that sender's datagrams. A source with none takes the first sender that arrives and keeps to it until it goes quiet. The socket's receive buffer is grown to 4 MB (best effort).

### 15.3 Where the servers listen

- The RTMP and SRT servers are opened only while a source needs them and listen on this PC's LAN address only (`ingest::lan_ip()`), not on every interface. Nothing asks the router to forward them.
- When this PC's address changes (`aw_transport::netwatch`), `follow_network` and `rebind` move each server to the new address. The keys are shared (`Keys`), so every source keeps its key. The new listener is started first, so a failure leaves the old one.
- The GoPro UDP port listens on every interface (`ANY`), because a GoPro on USB or its own Wi-Fi reaches this PC through another interface. Each GoPro source takes datagrams from its camera's address.

### 15.4 Keys

`ingest::new_key()` makes 20 characters from `abcdefghjkmnpqrstuvwxyz23456789` (about 100 bits, no easily confused characters). `Keys::find(presented)` accepts a key however a sender wraps it (`KEY?x=1`, `live/KEY`, `publish:KEY`, `#!::r=KEY,m=publish`): any part that is a whole key counts. A sender whose key is not a known one goes to a source that asks for no key (`add_open`): the first that is not receiving, so two senders get two sources, else the first of them. With no such source the sender is refused. An SRT passphrase must be 10 to 79 characters (`prepare`).

### 15.5 Pass-through conditions

`external::mode(id)` decides from what the source sends now (`mode_of`):

| Condition | Mode |
| --- | --- |
| The latest keyframe is H.264 with profile 66, 77 or 100 (Baseline, Main, High: 8-bit 4:2:0) and this sender was not seen sending B-frames | `Passthrough` |
| This sender was seen sending B-frames (`mark_bframes`, until another sender connects) | `Reencode` with a reason that says to set B-frames to 0 |
| The latest keyframe is a JPEG | `Reencode` (MJPEG) |
| H.264 of another profile | `Reencode` (10-bit, 4:2:2, 4:4:4 or Extended) |
| No keyframe yet | `Unknown` |

The supervisor checks the mode every tick and restarts the channel's picture when it changed.

**Passthrough** (`Passthrough::start`, `pass`, `forward`): the source's own access units go to the channel's viewers, the Studio's preview and outputs as they come, with no decoding and no encoder session. Consequences stated in the code:

- The device keeps its own keyframe interval, so keyframe requests cannot be met. A viewer that joins or loses packets waits for the device's next keyframe.
- When the device goes quiet, its last keyframe is sent again every second so viewers keep the picture.
- A presentation time that goes back by less than `REORDER_LIMIT_US` (1 s) in decode order means B-frames, which ends passing through (`PassEnd`). A larger step back is a sender that started over.
- The device's clock is mapped to wall-clock time and started over when it wanders by more than two seconds.

**Re-encode**: `ExternalPlayer` in the video pipeline decodes on the pipeline's own device (`aw-decode`). Of several JPEG pictures only the newest is decoded; every H.264 unit is. `open` waits up to `FIRST_PICTURE` (5 s) for the first picture.

**Sound**: `Sound` decodes the source's AAC, encodes Opus at `OPUS_BITRATE` (128 kbit/s) and sends it as one extra track of its channel only, named "<name> sound", after the host's own tracks. Sound more than `AHEAD_LIMIT` (a quarter second) ahead of the live clock is left out until the clock catches up.

**Thumbnail**: `external::snapshot(id)` decodes the latest keyframe (or JPEG) on a device of its own, at most 1280 x 720.

### 15.6 What the page offers

`AddSource.svelte` (Other) and the call's `SourcePicker.svelte` call `addExternal` only with kind `rtmp` or `srt`. `SourcePicker.svelte` can give a source a key (`addExternalKey`). The `http` and `gopro` kinds exist in the back end (`AddExternal::Http`, `AddExternal::Gopro`) and are covered by tests, but no page code adds them. For a GoPro the back end takes an address the caller gives; `gopro.rs` has no discovery code.

## 16. Cameras, camera controls and video files

`crates/aw-file`.

- `cameras()` lists the video capture devices Media Foundation knows. `CameraReader::open(id, device, max_height, fps)` opens one in its best mode and delivers BGRA Direct3D 11 textures on the caller's device, newest picture only. `begin` starts it without waiting; `first_picture` waits up to `FIRST_PICTURE_WAIT` (3 s), within which a camera another app holds fails.
- Mode choice (`ranked` and `choose_mode`): smoothness before sharpness. Of the modes at most `max_height` tall, those that reach `fps` (or come within a fifth of the best rate any fitting mode reaches) come first, largest first; then the other fitting modes, smoothest first; then modes that are too tall, smallest first. Ties go to the nearest frame rate, then to the format that needs the least decoding (`Format`: what the video processor reads directly, other uncompressed, Motion JPEG, anything else).
- Errors a person can act on are said in plain words: in use by another app, unplugged, not allowed, stopped sending.
- `video.rs` records a measurement: with `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS` on, setting the BGRA output took Media Foundation 8.9 s on the test PC (a USB webcam sending NV12) against 24 ms without, so hardware transforms are left off.
- `FileReader` reads a video file's pictures one after another on the GPU, with `rewind`. A file's sound is not read. `probe` says how long a file is without decoding it.

**Camera controls** (`camera/controls.rs`): Windows has two sets, both asked of the camera's media source: `IAMVideoProcAmp` (the picture) and `IAMCameraControl` (the lens). `KNOWN` lists 17 controls with a key, a name, the set and the number. The controls of every open camera are kept by camera id (`OPEN`), so any thread can call `controls(id)`, `set(id, key, value, auto)` and `defaults(id)`. `remember(id, wanted)` says what to set whenever that camera is opened.

`camera_controls.rs` exposes `camera_controls`, `set_camera_control` and `reset_camera_controls`, and saves what the user set per camera under the settings key `camera.controls`. It is set again whenever the camera is opened, because most cameras forget when they lose power. `init` tells `aw-file` the saved values once at start. A camera nothing has open has no controls to show (`open: false`).

The page shows them as the "Camera" entry of a camera source's effects (`CameraSettings.svelte`). They are changed in the camera itself, so they are the same wherever that camera is shown.

## 17. Settings

### 17.1 The Settings page

`components/settings/StudioPage.svelte` has four tabs. Changes save as they are made (`set_studio_settings`).

| Tab | What it sets |
| --- | --- |
| Connections | A tab per service (sign in, sign out, status, the counts for goals, Kick's chat room ID) and custom servers with an address and a key. The page allows `MAX_CUSTOM` (8) custom servers; the back end keeps at most `MAX_TARGETS` (16) targets. Any number may be switched on; Go Live refuses more than `MAX_LIVE` (4). |
| Canvas | Size (`CANVAS_SIZES`), frame rate (`CANVAS_FPS`: 24, 25, 30, 48, 50, 60), scaler, "preview scene before transition", canvas snapping, the transition. |
| Audio | The audio sources and the tracks each is in (`TrackPicker.svelte`). |
| Output | The streaming track, the recorded tracks, and `EncodeFields.svelte` for streaming and for recording: AAC bitrate (`AUDIO_KBPS`: 96, 128, 160, 192), encoder, rate control, bitrate, keyframe interval, preset P1 to P7, profile, two-pass, and for a recording the codec. The replay buffer's length. |

Defaults (`StudioConfig::default`, `Encode::default`, `RecordConfig::default`):

| Setting | Stream | Recording |
| --- | --- | --- |
| Rate control | CBR | constant quality 80 |
| Bitrate / peak | 6000 / 9000 kbit/s | 12 000 / 18 000 kbit/s |
| Audio | 160 kbit/s | 192 kbit/s |
| Keyframe interval | 2 s | 2 s |
| Preset | 4 | 7 |
| Profile | High | High |
| Two-pass | off | off |

Canvas 1920 x 1080 at 60 fps, scaler `fastest`. Streaming track 1. Recorded tracks: track 1. Targets: Twitch, YouTube, Kick and one custom server, all off. Replay buffer 5 minutes.

`Encode::tuning` maps the preset to `quality_vs_speed = (preset - 1) * 100 / 6` and sets `least_delay: false`.

A target id must be 1 to 32 letters, digits or dashes (`target_id_ok`). A custom server's key is stored sealed with `set_service_key` under `studio.key.<id>` and never handed to the page; `service_keys` only says whether one is saved. Removing a server clears its key.

### 17.2 Keys and storage

Back end (the SQLite settings store, `Settings`):

| Key | Holds |
| --- | --- |
| `studio.config` | `StudioConfig` |
| `studio.preview` | The preview's options |
| `studio.key.<target id>` | A custom server's stream key, passphrase or token, sealed |
| `studio.audioSources` | The audio sources |
| `studio.channels` | The channels |
| `studio.totals` | The running totals |
| `services.kickRoom` | Kick's chat room number when typed in |
| `external.sources` | The external sources, with their keys and passphrases, sealed |
| `camera.controls` | Camera id to control key to what the user set |

Windows Credential Manager: `AnchorWatch/service` (one entry per service: the refresh token and who it is).

Files: `<data folder>\scenes.json` and the copies beside it (3.1), `<data folder>\studio-masks\` (mask pictures and color tables), `%LOCALAPPDATA%\Anchor Watch\studio-recording` and `studio-replay` (recording caches), the picture cache for emotes and badges, `Videos\Anchor Clips\Recordings` and `Videos\Anchor Clips\Studio`.

Page (`localStorage`):

| Key | Holds |
| --- | --- |
| `aw.studio.scenes` | Scenes, the active one, the program channel's id, `seeded`, `sceneAudio` (also in `scenes.json`) |
| `aw.studio.widgets` | Where each Studio widget is |
| `aw.webWidgets` | The web widgets |
| `aw.studio.linkMute` | Whether the mute also mutes the Studio's microphone |

### 17.3 Commands

| Module | Commands |
| --- | --- |
| `studio.rs` | `studio_channels`, `add_channel`, `remove_channel`, `set_channel_source`, `set_channel_available`, `studio_thumbnail`, `source_thumbnail`, `list_cameras`, `start_preview`, `stop_preview`, `look_channel`, `stop_look` |
| `program.rs` | `studio_settings`, `set_studio_settings`, `studio_preview`, `set_studio_preview`, `program_state`, `set_program_channel`, `program_begin`, `program_end`, `start_recording`, `stop_recording`, `studio_clip_open`, `studio_clip_state`, `studio_clip_control`, `studio_clip_close`, `studio_clip_save`, `service_keys`, `set_service_key` |
| `scene.rs` | `set_program_scene`, `set_next_scene`, `next_scene_snapshot`, `program_layers`, `layer_snapshot`, `save_mask`, `save_table` |
| `scenes_kept.rs` | `keep_scenes`, `kept_scenes`, `keep_unreadable_scenes` |
| `transition.rs` | `pick_transition_cover`, `transition_cover` |
| `studio_audio.rs` | `studio_audio_sources`, `add_studio_audio`, `update_studio_audio`, `set_studio_audio_scene`, `move_studio_audio`, `remove_studio_audio` |
| `pipeline/audio.rs` | `set_mic_muted` |
| `host.rs` | `start_outputs`, `stop_output`, `output_status` |
| `services.rs` | `services_status`, `service_sign_in`, `service_open_page`, `service_cancel_sign_in`, `service_sign_out`, `services_start`, `services_stop`, `send_stream_chat`, `stream_viewers`, `stream_totals`, `reset_stream_totals`, `set_kick_room`, `kick_room`, `stream_image` |
| `automation.rs` | `studio_act_done` |
| `webwidgets.rs` | `web_widget_show`, `web_widget_hide`, `web_widget_reload`, `web_widget_close` |
| `external.rs` | `list_external`, `add_external`, `add_external_key`, `remove_external` |
| `camera_controls.rs` | `camera_controls`, `set_camera_control`, `reset_camera_controls` |

### 17.4 Events to the page

| Name | From | Carries |
| --- | --- | --- |
| UI event `channels` | `studio::tick` | Something started or stopped |
| UI event `channelError` | `start_slot` | `channel`, `error` |
| UI event `sourceLost`, `videoEnded` | the pipeline callback | `channel` (and `error`) |
| UI event `thumbnail` | the thumbnail refresh | `channel` |
| UI event `studioLevel` | a source's capture thread | `source`, `peakDb`, `rmsDb`, `leftDb`, `rightDb` |
| UI event `studioAudioNote` | a source's capture thread | `source`, `note` |
| Tauri `stream-event` | `services.rs` | A `StreamEvent` |
| Tauri `stream-status` | `services.rs` | A service's `Status` |
| Tauri `stream-totals` | `services.rs` | `Totals` |
| Tauri `service-signin` | `services.rs` | `service`, `error` |
| Tauri `studio-act` | `automation.rs` | `n`, `by`, `action` |

UI events go through `HostShared::send_ui` to the `events` channel given to `start_preview`.

## 18. Limits and constants by name

| Constant | Value | Where |
| --- | --- | --- |
| `TICK`, `LINGER`, `RETRY_FAILED`, `THUMB_EVERY` | 250 ms, 10 s, 5 s, 300 s | `studio.rs` |
| `MAX_CHANNELS`, `MAX_RUNNING` | 8, 5 | `studio.rs` |
| `MAX_LAYERS`, `MAX_EFFECTS`, `MASK_MAX`, `TABLE_MAX` | 16, 12, 1024, 64 | `scene.rs` |
| `SNAPSHOT`, `SMALL`, `SHRUNK`, `MAX_PAD` | 640 x 360, 960 x 540, 0.75, 256 | `aw-canvas/src/lib.rs` |
| `CONSTANTS_SIZE`, `PIPES` | 128 bytes, 22 | `aw-canvas/src/canvas.rs` |
| `LATE` (helper) | 120 frames | `aw-canvas/src/canvas/helper.rs` |
| `RETRY`, `FIRST_PICTURE`, `OPENING_WAIT`, `RESIZE_SETTLE`, `COVER_LOOK` | 5 s, 2.5 s, 3 s, 250 ms, 1 s | `pipeline/scene.rs` |
| `MS`, `IMAGE_MAX`, `VIDEO_MAX`, `IMAGE_FADE` | 50..10 000 ms, 3840, 30 s, 0.25 | `transition.rs` |
| `DEFAULT_CANVAS`, `STILL_AFTER`, `STILL_REPEAT`, `SMALL_SHARPEN` | 1920 x 1080, 0.5 s, 0.25 s, 8 | `pipeline/video.rs` |
| `MAX_LIVE`, `MAX_TARGETS` | 4, 16 | `program.rs` |
| `TRACKS`, `MAX_SOURCES`, `MAX_EFFECTS`, `MAX_LEFT_OUT`, `RECORD_BITRATE`, `MIX_DELAY` | 6, 12, 12, 32, 160 kbit/s, 45 ms | `studio_audio.rs` |
| `CHANNELS`, `RATE`, `PRIME_FRAMES`, `MAX_FRAMES` | 2, 48 000, 40 ms, 200 ms | `aw-mixer/src/lib.rs` |
| `GATE_HYSTERESIS_DB` | 4 dB | `aw-mixer/src/effects.rs` |
| `METER_WINDOW_FRAMES`, `RESOLVE_EVERY`, `BEHIND`, `BUFFER_MS`, `APPS_EVERY`, `MOST_APPS` | 50 ms, 2 s, 128, 10 ms, 500 ms, 24 | `pipeline/audio.rs` |
| `BITRATE`, `FRAME` (output audio) | 128 kbit/s, 20 ms | `pipeline/output.rs` |
| `BACKOFF`, `LATE`, `PACE_FLOOR`, `PACE_BURST` | 0.5, 1, 2, 5, 10 s; 1500 ms; 8 Mbit/s; 16 KB | `aw-transport/src/output.rs` |
| `STEP_LIMIT`, `STALL_LIMIT`, `EARLY_CLOSE`, `BACKLOG` (RTMP) | 10 s, 15 s, 5 s, 256 KiB | `aw-transport/src/rtmp.rs` |
| `DEFAULT_LATENCY_MS`, `PEER_SILENCE`, `BACKLOG` (SRT), `MAX_PAYLOAD`, `PBKDF2_ROUNDS` | 120, 5 s, 512 KiB, 1316, 2048 | `aw-transport/src/srt/` |
| `CONNECT_LIMIT` (WHIP) | 10 s | `aw-transport/src/whip.rs` |
| `RTMP_PORT`, `SRT_PORT`, `GOPRO_UDP_PORT`, `QUIET`, `QUEUE`, `GOP_UNITS`, `GOP_BYTES` | 1935, 9000, 8554, 3 s, 2048, 600, 48 MiB | `aw-transport/src/ingest/mod.rs` |
| `MAX_SOURCES`, `MAX_NAME_CHARS`, `FIRST_PICTURE`, `OPUS_BITRATE`, `REORDER_LIMIT_US` | 16, 40, 5 s, 128 kbit/s, 1 s | `external.rs` |
| `KICK_PORT`, `EARLY`, `TIMEOUT`, `PATIENCE`, `YOUTUBE_SENDS_A_DAY`, `FLOOR`, `CEILING`, `MOST_CACHE` | 47821, 300 s, 15 s, 300 s, 30, 10 s, 30 s, 256 MiB | `aw-services` |
| `MOST_ACTS`, `FURTHEST_WAKE` | 10 a second, 24 hours | `automation.rs` |
| `FIRST_PICTURE_WAIT` | 3 s | `aw-file/src/camera.rs` |

## 19. Measurements recorded in comments

- `studio.rs`: about seven hardware encoder sessions at once crash now and then on the test PC's driver; hence `MAX_RUNNING` 5.
- `pipeline/video.rs`: the encoder costs 20% of the card's encoder for 1080p60 whether the picture changed or not, and 2% at four pictures a second.
- `pipeline/video.rs`: pacing counted from after drawing gave 57 fps for 60; counted from now alone, 63 fps for 60.
- `pipeline/video.rs`: a preview tied to the program's bitrate got 1 Mbit/s for half of a 6 Mbit/s stream's picture and showed its blocks; a fifth of a bit per pixel is 3 Mbit/s for half of 1080p at 30 fps.
- `pipeline/video.rs`: a still scene asked its sources again at once kept a processor core busy; it now sleeps 2 ms.
- `pipeline/scene.rs`: a screen sends 144 pictures a second against the program's 60, so pictures are taken only when one is due.
- `aw-transport/src/output.rs`: a keyframe sent as one burst lost packets at a receiver on the test PC; hence the pacer.
- `aw-file/src/video.rs`: 8.9 s against 24 ms to set a camera's BGRA output with and without hardware transforms.
- `aw-transport/src/ingest/mod.rs`: Windows' default 64 KB UDP receive buffer does not hold a keyframe's burst of datagrams; 4 MB holds a couple of seconds of a camera's stream.

## 20. What the tests cover

Tests are unit tests in each file unless noted. Several need a graphics card, Media Foundation or a loopback socket.

| Area | Covered |
| --- | --- |
| `aw-canvas/src/lib.rs` | Hex colors, `crop_rect`, `size_after`, `fit_place`, `quad` (corners, rotation, mirror), serde of effects and places |
| `aw-canvas/src/canvas.rs` | Layers drawn where placed, bottom first; a picture drawn much smaller is smoothed; effects in their order; small pictures read back |
| `canvas/effects.rs` | Blur spreads an edge; pixelate, color, mask corners; a mask's place and size; an effect kept to an area; shadow and outline drawn round the picture; tables and characters from pictures; the looks draw and some move |
| `canvas/transition.rs` | A fade between scenes; a color and a picture over the scene; a picture covers the canvas with its shape kept |
| `canvas/plugin.rs` | A plugin shader runs with its settings; a denoise plugin's shader compiles; `prev` is last frame's result |
| `canvas/helper.rs` | A fake helper gets frames and its output is shown a frame late |
| `d3d11.rs` | Direct3D 11 pictures are drawn and the canvas comes back as one; a new frame is seen when drawn small; each frame shows what was loaded for it |
| `aw-mixer` | Each effect (gain, gate, compressor, limiter, equalizer and high-pass, noise suppression per channel), state kept across changed settings, serde; the mix bus priming, clamping and trimming; a plugin filter runs once made |
| `aw-file` | Mode ranking (pure function); a video file through the camera path as BGRA; pictures in memory put the right way up; plain-word errors; listing from any thread; file reading and rewind; `probe`. `camera_mode_timings` and the first camera's controls need a real camera (the timing test is `#[ignore]`) |
| `aw-services` | Device code flow (approved, declined, cancelled, https only); the browser flow with the verifier; renewal, one-time refresh tokens, no race, a service that is down signs nobody out; a whole Twitch run against stand-in servers (sign-in, subscriptions, events, duplicates, sending, limits); per-service parsing of chat items and events; YouTube's wait and quota detection; limits; totals; images; fake events; SHA-256, PKCE, base64url against the standards' examples |
| `aw-transport` outputs (`lib.rs` tests) | The stream to the WHIP, RTMP and SRT sinks; retry until the server is there for each; a wrong RTMP key refused once; SRT refusals not retried; lost SRT packets sent again; SRT waiting for receivers. Two `#[ignore]` tests need third-party programs installed (an SRT player and a media server) |
| `output.rs`, `rtmp.rs`, `ts.rs`, `srt/*`, `whip.rs` | The pacer and the late-frame gate; address parsing; chunking with any chunk size and the reader's limits; FLV tags; the MPEG CRC, PES times, ADTS headers, a forged short table; SRT packets, handshake extensions, stream ID word order, sequence wrap; AES, PBKDF2, key wrap and counter mode against published vectors; WHIP session address resolution |
| `ingest/tests.rs` | Keys however senders wrap them; a new subscriber starts at the latest keyframe; RTMP publishers by key (the crate's own RTMP output as sender); SRT callers by stream ID and passphrase; any transport stream by its tables (other PIDs, B-frame times, the 33-bit wrap, HEVC named); UDP routing by sender; MJPEG and TS cameras over fake web servers, with a password and a reconnect; a fake GoPro control |
| `ingest/srt.rs`, `http.rs`, `flv.rs` | A packet far outside the window; a sender's key change; camera links, redirects and Digest; MJPEG part finding; FLV pictures, other codecs refused, enhanced AVC |
| `studio.rs` | Channel names; serde of sources |
| `program.rs` | Canvas sizes kept within range; the settings as the page sends them; a key kept only under a plain name |
| `scene.rs` | A scene as the page sends it; a resized source keeps its scale; mask ids name no other file |
| `scenes_kept.rs` | Only text with scenes in it is kept |
| `transition.rs` | Settings to plan; fade, color fade and cover stages; images told from videos by name |
| `studio_audio.rs` | A Desktop source names the apps it leaves out; serde of a source |
| `pipeline/audio.rs` | Everything but one app has the others and not that one |
| `pipeline/output.rs` | The AAC config matches what outputs describe; AAC frames come out with their times |
| `external.rs` | Pass-through decision; pictures forwarded unchanged in order; B-frames end passing through; a quiet device keeps its last keyframe; the servers follow this PC's address; views; requests; an RTMP stream becomes pictures and sound |
| `automation.rs` | Asks are read; what is not allowed or not known is refused; a chat command is never sent for a plugin |
| `webwidgets.rs` | Only https addresses and plain ids are taken |

No tests were found for `pipeline/scene.rs` (`SceneRunner`), the program's part of `pipeline/video.rs` (`ProgramHooks`, the preview encoder, `retune`), `host.rs` `start_outputs`, `services.rs`, `camera_controls.rs`, or any page code under `components/studio` and `lib/studio*.ts`.
