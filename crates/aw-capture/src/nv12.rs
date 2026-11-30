use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use anyhow::{Context, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
    D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::core::Interface;

use crate::gpu::Gpu;

/// NV12 textures handed to the encoder are reused round-robin. The encoder releases
/// each one within a frame or two in low-latency mode, so eight is plenty.
const RING_SIZE: usize = 8;

/// How many textures read straight from (`Nv12Converter::load_direct`) keep their input
/// views: a capture hands out pictures from a few textures of its own, made again when
/// a window changes size.
const DIRECT_VIEWS: usize = 8;

/// Converts captured BGRA frames to NV12 (BT.709, limited range) on the GPU with the
/// D3D11 video processor, which is the fixed-function path drivers optimise for.
///
/// The output size is fixed. A captured window that changes size is scaled to fit, its
/// shape kept, with black around it: the encoder and viewers carry on undisturbed.
pub struct Nv12Converter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// The main picture: our copy of the latest frame loaded, kept so a static screen
    /// can be re-encoded.
    main: Input,
    /// Textures read straight from, newest last, with their input views.
    direct: Vec<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    /// The driver will not read the capture's textures straight: they are copied.
    direct_refused: bool,
    /// What the next conversion reads: our copy, or one of `direct`.
    current: Current,
    /// The part of the picture the processor is set to take, as last set.
    placed: Option<(u32, u32)>,
    output: (u32, u32),
    ring: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next: usize,
}

/// One picture the processor reads: our copy of the latest frame captured for it.
struct Input {
    staging: ID3D11Texture2D,
    view: ID3D11VideoProcessorInputView,
    size: (u32, u32),
    /// BGRA, or BGRX from some decoders.
    format: DXGI_FORMAT,
    /// The part of `staging` that holds the picture.
    content: (u32, u32),
}

/// The picture's stream number in the video processor.
const MAIN: u32 = 0;

/// What the next conversion reads.
#[derive(Clone)]
enum Current {
    Main,
    Direct(ID3D11VideoProcessorInputView),
}

/// How the graphics card's video processor scales pictures. It picks the filter itself;
/// this says whether to favour speed or detail.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ScaleQuality {
    /// The cheapest filter (usually bilinear): what a game running alongside needs.
    #[default]
    Fastest,
    /// What the card uses for video playback.
    Balanced,
    /// The sharpest the card offers, at some extra GPU time.
    Sharpest,
}

impl Nv12Converter {
    pub fn new(gpu: &Gpu, in_w: u32, in_h: u32, out_w: u32, out_h: u32, fps: u32) -> Result<Self> {
        Self::with_quality(gpu, in_w, in_h, out_w, out_h, fps, ScaleQuality::Fastest)
    }

    pub fn with_quality(
        gpu: &Gpu,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
        quality: ScaleQuality,
    ) -> Result<Self> {
        let video_device: ID3D11VideoDevice = gpu.device.cast()?;
        let video_context: ID3D11VideoContext = gpu.context.cast()?;

        let rate = DXGI_RATIONAL {
            Numerator: fps,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: in_w,
            InputHeight: in_h,
            OutputFrameRate: rate,
            OutputWidth: out_w,
            OutputHeight: out_h,
            Usage: match quality {
                ScaleQuality::Fastest => D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
                ScaleQuality::Balanced => D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                ScaleQuality::Sharpest => D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
            },
        };

        unsafe {
            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&content)
                .context("GPU has no D3D11 video processor")?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;

            // Capture is full-range RGB. Output BT.709 limited range, what players expect for HD H.264.
            // Bitfield layout: Usage(1) RGB_Range(1) YCbCr_Matrix(1) YCbCr_xvYCC(1) Nominal_Range(2).
            let rgb_full = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let bt709_limited = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4),
            };
            // No driver "enhancements" (sharpening, noise reduction, upscaling): what is shared is what is on the screen.
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, MAIN, false);
            video_context.VideoProcessorSetStreamColorSpace(&processor, MAIN, &rgb_full);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &bt709_limited);

            // Black where a resized window does not fill the picture.
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        R: 0.0,
                        G: 0.0,
                        B: 0.0,
                        A: 1.0,
                    },
                },
            };
            video_context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);

            let main = Input::new(
                &gpu.device,
                &video_device,
                &enumerator,
                &D3D11_TEXTURE2D_DESC {
                    Width: in_w,
                    Height: in_h,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ..Default::default()
                },
            )?;

            let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut ring = Vec::with_capacity(RING_SIZE);
            for _ in 0..RING_SIZE {
                let nv12 = texture(&gpu.device, out_w, out_h, DXGI_FORMAT_NV12)
                    .context("GPU cannot create NV12 render targets")?;
                let mut view = None;
                video_device.CreateVideoProcessorOutputView(
                    &nv12,
                    &enumerator,
                    &output_desc,
                    Some(&mut view),
                )?;
                ring.push((nv12, view.context("no NV12 output view")?));
            }

            Ok(Self {
                device: gpu.device.clone(),
                context: gpu.context.clone(),
                video_device,
                video_context,
                enumerator,
                processor,
                main,
                direct: Vec::new(),
                direct_refused: false,
                current: Current::Main,
                placed: None,
                output: (out_w, out_h),
                ring,
                next: 0,
            })
        }
    }

    /// Copies a captured frame into our own texture so the capture pool can have its buffer back.
    pub fn load(&mut self, captured: &ID3D11Texture2D) {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { captured.GetDesc(&mut desc) };
        // A frame we cannot take is dropped; the last one is shown again.
        let _ = self.load_content(captured, desc.Width, desc.Height);
    }

    /// Like `load`, for a frame whose picture fills only `width` x `height` of its texture
    /// (a window being resized). A texture of another size replaces our copy of it.
    pub fn load_content(
        &mut self,
        captured: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.load_slice(captured, 0, width, height)
    }

    /// Like `load_content`, for a picture in one slice of a texture array (decoders hand
    /// out pictures like that).
    pub fn load_slice(
        &mut self,
        texture: &ID3D11Texture2D,
        subresource: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        Self::load_into(
            &self.device,
            &self.context,
            &self.video_device,
            &self.enumerator,
            &mut self.main,
            texture,
            subresource,
            width,
            height,
        )?;
        self.current = Current::Main;
        self.place_content(self.main.content);
        Ok(())
    }

    /// Makes the next conversions read `texture` itself, the top-left `width` x
    /// `height` of it, with no copy of our own: for a capture that keeps the texture
    /// unchanged until it is given another. Where the driver will not read a texture
    /// like that, it is copied as [`Nv12Converter::load_content`] does.
    pub fn load_direct(&mut self, texture: &ID3D11Texture2D, width: u32, height: u32) -> Result<()> {
        if self.direct_refused {
            return self.load_content(texture, width, height);
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let known = self
            .direct
            .iter()
            .position(|(t, _)| t.as_raw() == texture.as_raw());
        let view = match known {
            Some(i) => self.direct[i].1.clone(),
            None => match input_view(&self.video_device, &self.enumerator, texture) {
                Ok(view) => {
                    if self.direct.len() == DIRECT_VIEWS {
                        self.direct.remove(0);
                    }
                    self.direct.push((texture.clone(), view.clone()));
                    view
                }
                Err(e) => {
                    eprintln!("nv12: the capture's textures are copied ({e:#})");
                    self.direct_refused = true;
                    return self.load_content(texture, width, height);
                }
            },
        };
        let content = (width.min(desc.Width).max(1), height.min(desc.Height).max(1));
        self.current = Current::Direct(view);
        self.place_content(content);
        Ok(())
    }

    /// Sets the processor to take `content` of its input, fitted to the output, if it is
    /// not set so already.
    fn place_content(&mut self, content: (u32, u32)) {
        if self.placed != Some(content) {
            let target = fit_rect(content, self.output);
            self.place(MAIN, content, target);
            self.placed = Some(content);
        }
    }

    /// Copies a frame into `input`, noting how much of it holds the picture.
    #[allow(clippy::too_many_arguments)]
    fn load_into(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        video_device: &ID3D11VideoDevice,
        enumerator: &ID3D11VideoProcessorEnumerator,
        input: &mut Input,
        captured: &ID3D11Texture2D,
        subresource: u32,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { captured.GetDesc(&mut desc) };
        if (desc.Width, desc.Height) != input.size || desc.Format != input.format {
            *input = Input::new(device, video_device, enumerator, &desc)?;
        }
        unsafe {
            context.CopySubresourceRegion(&input.staging, 0, 0, 0, 0, captured, subresource, None)
        };
        input.content = (width.min(desc.Width).max(1), height.min(desc.Height).max(1));
        Ok(())
    }

    /// Which part of a stream's picture to take, and where in the output it goes.
    fn place(&self, stream: u32, content: (u32, u32), target: RECT) {
        let source = RECT {
            left: 0,
            top: 0,
            right: content.0 as i32,
            bottom: content.1 as i32,
        };
        unsafe {
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.processor,
                stream,
                true,
                Some(&source),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.processor,
                stream,
                true,
                Some(&target),
            );
        }
    }

    /// Converts the most recently loaded frame (copied or read straight) into the next
    /// NV12 texture in the ring.
    pub fn convert(&mut self) -> Result<ID3D11Texture2D> {
        let (nv12, view) = &self.ring[self.next];
        self.next = (self.next + 1) % self.ring.len();

        let stream = |view: &ID3D11VideoProcessorInputView| D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: null_mut(),
            pInputSurface: ManuallyDrop::new(Some(view.clone())),
            ppFutureSurfaces: null_mut(),
            ppPastSurfacesRight: null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: null_mut(),
        };
        let input = match &self.current {
            Current::Main => self.main.view.clone(),
            Current::Direct(view) => view.clone(),
        };
        let mut streams = [stream(&input)];
        let result = unsafe {
            self.video_context
                .VideoProcessorBlt(&self.processor, view, 0, &streams)
        };
        for s in &mut streams {
            unsafe { ManuallyDrop::drop(&mut s.pInputSurface) };
        }
        result.context("BGRA to NV12 conversion failed")?;
        // Submit the copy and conversion to the GPU now. Without this they can sit in the
        // command buffer until the next frame, and the encoder waits on them.
        unsafe { self.context.Flush() };
        Ok(nv12.clone())
    }
}

/// Where a picture of `content` size goes in a frame of `output` size: as large as fits,
/// its shape kept, centred, on even pixels (NV12 halves the color resolution).
pub fn fit_rect(content: (u32, u32), output: (u32, u32)) -> RECT {
    let (cw, ch) = (content.0.max(1) as f64, content.1.max(1) as f64);
    let (ow, oh) = (output.0 as f64, output.1 as f64);
    let scale = (ow / cw).min(oh / ch);
    let even = |v: f64| ((v / 2.0).round() * 2.0) as i32;
    let w = even(cw * scale).min(output.0 as i32);
    let h = even(ch * scale).min(output.1 as i32);
    let left = even((ow - w as f64) / 2.0);
    let top = even((oh - h as f64) / 2.0);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

impl Input {
    /// A texture the video processor can read, of `like`'s size and format, with its
    /// input view.
    fn new(
        device: &ID3D11Device,
        video_device: &ID3D11VideoDevice,
        enumerator: &ID3D11VideoProcessorEnumerator,
        like: &D3D11_TEXTURE2D_DESC,
    ) -> Result<Self> {
        let (width, height) = (like.Width, like.Height);
        let staging = texture(device, width, height, like.Format)?;
        let view = input_view(video_device, enumerator, &staging)?;
        Ok(Self {
            staging,
            view,
            size: (width, height),
            format: like.Format,
            content: (width, height),
        })
    }
}

/// The video processor's view of a texture it reads.
fn input_view(
    video_device: &ID3D11VideoDevice,
    enumerator: &ID3D11VideoProcessorEnumerator,
    texture: &ID3D11Texture2D,
) -> Result<ID3D11VideoProcessorInputView> {
    let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPIV {
                MipSlice: 0,
                ArraySlice: 0,
            },
        },
    };
    let mut view = None;
    unsafe {
        video_device.CreateVideoProcessorInputView(
            texture,
            enumerator,
            &input_desc,
            Some(&mut view),
        )?;
    }
    view.context("no BGRA input view")
}

fn texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.context("CreateTexture2D returned nothing")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(r: RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn the_same_shape_fills_the_frame() {
        assert_eq!(
            rect(fit_rect((2560, 1440), (1920, 1080))),
            (0, 0, 1920, 1080)
        );
        assert_eq!(rect(fit_rect((800, 600), (800, 600))), (0, 0, 800, 600));
    }

    #[test]
    fn a_wider_window_gets_bars_above_and_below() {
        // 800x600 frame, the window resized to 960x360: 800x300, centred.
        assert_eq!(rect(fit_rect((960, 360), (800, 600))), (0, 150, 800, 450));
    }

    #[test]
    fn a_taller_window_gets_bars_at_the_sides() {
        assert_eq!(
            rect(fit_rect((500, 1000), (1920, 1080))),
            (690, 0, 1230, 1080)
        );
    }

    #[test]
    fn edges_land_on_even_pixels() {
        // Output sizes are always even (presets::fit); odd window sizes are not.
        let r = fit_rect((1001, 333), (1280, 720));
        for v in [r.left, r.top, r.right, r.bottom] {
            assert_eq!(v % 2, 0, "{:?}", rect(r));
        }
    }
}
