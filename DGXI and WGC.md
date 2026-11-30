# Capture Backends (DXGI vs WGC)

Sunshine on Windows uses the **DirectX Desktop Duplication API** (DXGI) for capture, not relying on proprietary hooks.  It creates a Direct3D 11 device on the chosen GPU, finds the desired monitor output, and calls `IDXGIOutput1::DuplicateOutput` to obtain an `IDXGIOutputDuplication` object.  Each frame is acquired via `AcquireNextFrame`, which delivers an `IDXGIResource` (a GPU texture) containing the *final composited desktop*.  Sunshine’s code then casts this to an `ID3D11Texture2D` and processes it in GPU memory.  This approach captures the completed frame buffer (the DWM desktop image) without any OS overlay or indicator.

Sunshine also added support for **Windows.Graphics.Capture** (WGC) as a “beta” capture mode.  WGC is a WinRT API that can capture individual windows or monitors.  However, WGC typically triggers Windows’ yellow “capture indicator” border around the captured region. To suppress that border on Win10+, an app must declare the `graphicsCaptureWithoutBorder` capability and call `GraphicsCaptureAccess.RequestAccessAsync(Borderless)`, then set `GraphicsCaptureSession.IsBorderRequired = false`.  Sunshine does not rely on WGC by default (and in fact its WGC mode only works in interactive sessions, not as a service).  By using DXGI duplication as the default capture path, Sunshine *never invokes* the OS capture consent UI or border. In practice, Sunshine “captures” the desktop in GPU memory without any yellow outline, whereas WGC capture (if ever used) would only be borderless if the user explicitly allowed it.

# Capture Pipeline

In code, Sunshine’s DXGI pipeline follows these steps:

- **Device/Output Selection:** Enumerate adapters and outputs (monitors) and choose one matching the selected “display” name.  Internally Sunshine calls a helper like `test_dxgi_duplication()` to ensure the output can be captured.  
- **Duplicate Output:** For the chosen output, call `IDXGIOutput1::DuplicateOutput(D3D11Device, &dup)`.  
- **Acquire Frame:** In a loop, call `dup->AcquireNextFrame(timeout, &frameInfo, &dxgiResource)`.  This blocks until a new desktop frame is ready (or the timeout expires).  On success, `dxgiResource` is an `IDXGIResource*` for the updated screen texture, and `frameInfo` contains metadata (dirty/moved rects, cursor info).  
- **Prepare Texture:** Query `dxgiResource` for `ID3D11Texture2D*`.  This texture lives on the GPU.  Sunshine’s **display_vram** capture backend then uses the GPU context to possibly convert or copy this texture into the format needed for encoding.  (For example, it may use a D3DVideoProcessor or shaders to convert RGBA to NV12, or to composite the cursor.)  The code includes helpers like `make_cursor_xor_image` and `set_cursor_texture` to render hardware cursor shapes from `DXGI_OUTDUPL_POINTER_SHAPE_INFO`.  
- **Enqueue Frame:** The captured frame is wrapped in an `img_t` object (a frame buffer shared between capture and encode).  Sunshine pushes this into a thread-safe queue for encoding.  

Sunshine can run capture **synchronously** or **async** (the code has both `video::capture()` and `video::capture_async()`).  In all cases, the capture thread writes GPU-resident frames into a pool for the encode thread to consume.  Because the texture never leaves GPU VRAM, this is a *zero-copy* capture path.  

# Encoding Stage

Once a frame is captured into an `img_t`, the encoder loop takes over. Sunshine supports all major hardware encoders on Windows: **NVIDIA NVENC**, **AMD AMF**, and **Intel QuickSync (Media Foundation)**, plus a software (FFmpeg) fallback.  In practice:

- **NVENC (NVIDIA):** Sunshine has a D3D11 NVENC backend (`d3d_nvenc_encode_device_t`) which can encode directly from the D3D11 texture.  Because capture happens on the GPU, the texture can be passed straight into NVENC without copying back to CPU RAM.  (The NVENC API can be given a `ID3D11Texture2D*` as input.)  
- **AMF (AMD):** Similarly, Sunshine initializes an AMD AMF encoder (through the AMF SDK or via Media Foundation) with the D3D device.  The captured texture (or a converted one) is handed to AMF on the GPU.  
- **Intel QuickSync (Media Foundation):** Sunshine uses the D3D11 VA-API context to feed frames to Intel’s H.264/HEVC encoder.  The `dxgi_init_avcodec_hardware_input_buffer()` call in video.cpp sets up an FFmpeg/MF hardware context on Sunshine’s D3D device, so frames can be enqueued without round-trip.  
- **Software (FFmpeg):** As a last resort, Sunshine can also use a software path (`platf::avcodec_encode_device_t`) that takes frames (possibly downloaded to CPU memory) and encodes via libavcodec (x264/x265).  

Crucially, the pipeline is **GPU-based end-to-end**.  As one Sunshine developer explained, “many video hardware encoders can directly read from video memory, so we feed frames directly from the GPU making a 0-copy encoding pipeline”.  In other words, after duplication the frame stays on the GPU all the way into the encoder.  No expensive CPU `<->` GPU copies are done.  

The encode loop (`video::encode_run`) then takes each GPU-resident frame and passes it into the chosen encoder API.  Encoded H.264/H.265 packets are extracted (via `encode_nvenc` or `encode_avcodec` routines) and queued for network transmission.  

# Performance Optimizations

Sunshine applies several optimizations for low latency:

- **GPU Surfaces & Zero-Copy:** As noted, the use of D3D11 textures and direct-feed to hardware encoders avoids any CPU-side image handling.  On NVIDIA this is akin to what NVFBC did, but Sunshine uses the public DXGI path.  
- **Hardware Cursor Compositing:** The GPU captures include cursor shape data; Sunshine composites the cursor onto the frame with fast GPU shaders rather than copying pixel-by-pixel on the CPU.  
- **Dirty Rectangles:** DXGI’s `DXGI_OUTDUPL_FRAME_INFO` provides dirty and moved rects for partial updates.  In principle Sunshine could track these and skip encoding unchanged pixels, or speed up cursor updates, but at a minimum this metadata is available for optimizations.  
- **Frame Pacing:** Sunshine aligns capture to the target frame rate.  A high-precision timer (`create_high_precision_timer()`) in the display capture context regulates how often it acquires frames.  If the client requests a lower FPS than the display’s refresh, Sunshine will throttle encode timing accordingly (dropping or delaying frames as needed).  
- **Multi-threading:** Capture, encode, and packetizing run on separate threads/queues.  This pipelining maximizes GPU/CPU utilization and keeps latency low.  
- **Zero-copy Encoder Buffers:** For FFmpeg encoders, Sunshine creates hardware frames using `libavutil/hwcontext_d3d11va.h` so FFmpeg can encode directly from D3D11 surfaces.  

These optimizations collectively mean Sunshine’s Windows pipeline is very efficient: it only does DXGI “AcquireNextFrame” (which uses the compositor’s output), then immediately encodes on GPU.  As the developer put it, this matches or even exceeds the performance of proprietary game-streaming (e.g. NV GameStream).

# Yellow Border Handling

Because Sunshine uses DXGI, the Windows 10 “yellow capture border” never appears.  That UI indicator is specifically tied to the newer Windows.Graphics.Capture API.  In brief, **DXGI Desktop Duplication bypasses the capture indicator** entirely.  The captured image is the raw desktop, without any overlay.  By contrast, any use of WGC would normally trigger the border – unless the app does the special UWP-style consent dance.  Sunshine’s developers have noted that disabling this border requires a one-time user permission (`RequestAccessAsync(Borderless)`) and setting `IsBorderRequired = false`. Since Sunshine avoids WGC by default, it **avoids triggering the border** rather than needing to remove it.  

# Network Streaming

After encoding, Sunshine packetizes the video (and audio) into the Moonlight/GameStream protocol over RTSP/RTP.  It runs a built-in RTSP server (on the GameStream base port +21) and uses AES-GCM encryption for control/state.  Video frames are sent as RTP packets with optional FEC for reliability.  (All of this is handled in Sunshine’s `rtsp_stream` code, beyond the scope of the capture pipeline itself.)  In sum, the captured frames go: **DXGI capture → GPU encode → RTSP packet** to the client.

# References

Sunshine’s own developers confirm this design: by default it “uses DXGI API” for capture and feeds frames “directly from the GPU” into encoders.  The official docs and release notes likewise list DXGI as the supported Windows capture method and note WGC as a beta feature only.  Microsoft’s documentation explains that only the WGC API would draw a border, and that it can be disabled with special permission (`IsBorderRequired = false`).  All of these sources align: Sunshine’s capture-to-encode pipeline is based on DXGI duplication and hardware encoding, which inherently avoids the Windows 10 yellow overlay and maximizes performance. 

