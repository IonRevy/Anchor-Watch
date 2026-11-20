//! Decoded NV12 pictures made BGRA on the GPU with the D3D11 video processor, into
//! textures the caller keeps: what screen capture gives, so the app's NV12 converter
//! (`aw_capture::nv12`) takes decoded pictures unchanged.

use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMF2DBuffer2, IMFMediaBuffer, MF2DBuffer_LockFlags_Read,
};
use windows::core::{IUnknown_Vtbl, Interface};

use crate::sps::Color;

/// BGRA textures kept for reuse. One is reused once the caller has let go of every
/// picture drawn into it; a caller that holds more gets new ones.
const POOL: usize = 8;

/// The decoder's output: the size of its pictures and the part of them that is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// The decoded size, often rounded up to whole macroblocks (1920x1088).
    pub frame: (u32, u32),
    /// The part shown: left, top, width, height.
    pub area: (u32, u32, u32, u32),
    /// Bytes per row of a picture in memory (software decoding).
    pub stride: Option<u32>,
}

impl Format {
    pub fn size(&self) -> (u32, u32) {
        (self.area.2, self.area.3)
    }
}

pub struct Converter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    processor: Option<Processor>,
    pool: Vec<ID3D11Texture2D>,
    pool_size: (u32, u32),
    /// For pictures decoded in memory: a texture they are written into, and the one the
    /// video processor reads them from.
    upload: Option<Upload>,
}

/// A video processor set up for one input format.
struct Processor {
    format: Format,
    color: Option<(bool, bool)>,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

struct Upload {
    size: (u32, u32),
    staging: ID3D11Texture2D,
    texture: ID3D11Texture2D,
}

impl Converter {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let context = device.GetImmediateContext()?;
            let video_device: ID3D11VideoDevice = device.cast().context(
                "this D3D11 device has no video support (create it with \
                 D3D11_CREATE_DEVICE_VIDEO_SUPPORT)",
            )?;
            let video_context: ID3D11VideoContext = context.cast()?;
            // The decoder uses the device from its own threads.
            if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
                let _ = multithread.SetMultithreadProtected(true);
            }
            Ok(Self {
                device: device.clone(),
                context,
                video_device,
                video_context,
                processor: None,
                pool: Vec::new(),
                pool_size: (0, 0),
                upload: None,
            })
        }
    }

    /// Converts slice `slice` of a decoder texture into a new BGRA picture.
    pub fn convert(
        &mut self,
        input: &ID3D11Texture2D,
        slice: u32,
        format: &Format,
        color: Color,
    ) -> Result<ID3D11Texture2D> {
        self.prepare(format, color)?;
        let (width, height) = format.size();
        let target = self.target(width, height)?;
        let processor = self.processor.as_ref().context("no video processor")?;
        unsafe {
            let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: slice,
                    },
                },
            };
            let mut input_view = None;
            self.video_device
                .CreateVideoProcessorInputView(
                    input,
                    &processor.enumerator,
                    &input_desc,
                    Some(&mut input_view),
                )
                .context("the video processor cannot read the decoded picture")?;
            let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut output_view = None;
            self.video_device
                .CreateVideoProcessorOutputView(
                    &target,
                    &processor.enumerator,
                    &output_desc,
                    Some(&mut output_view),
                )
                .context("the video processor cannot write BGRA pictures")?;
            let output_view = output_view.context("no BGRA output view")?;

            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: null_mut(),
                pInputSurface: ManuallyDrop::new(input_view),
                ppFutureSurfaces: null_mut(),
                ppPastSurfacesRight: null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: null_mut(),
            }];
            let result = self.video_context.VideoProcessorBlt(
                &processor.processor,
                &output_view,
                0,
                &streams,
            );
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            result.context("NV12 to BGRA conversion failed")?;
            // Submit now: the caller may hand the picture to another queue right away.
            self.context.Flush();
        }
        Ok(target)
    }

    /// Copies a picture decoded in memory onto the GPU and converts it.
    pub fn convert_memory(
        &mut self,
        buffer: &IMFMediaBuffer,
        format: &Format,
        color: Color,
    ) -> Result<ID3D11Texture2D> {
        let texture = self.upload(buffer, format)?;
        self.convert(&texture, 0, format, color)
    }

    /// A video processor for `format`, with the colors set.
    fn prepare(&mut self, format: &Format, color: Color) -> Result<()> {
        if self.processor.as_ref().map(|p| p.format) != Some(*format) {
            self.processor = None;
            self.processor = Some(self.processor_for(format)?);
        }
        let processor = self.processor.as_mut().context("no video processor")?;
        let wanted = (color.is_bt709(format.size().1), color.full_range);
        if processor.color != Some(wanted) {
            // Bitfield layout: Usage(1) RGB_Range(1) YCbCr_Matrix(1) YCbCr_xvYCC(1)
            // Nominal_Range(2). Nominal range 1 is 16-235, 2 is 0-255.
            let (bt709, full) = wanted;
            let input = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (bt709 as u32) << 2 | (if full { 2 } else { 1 }) << 4,
            };
            // Full-range RGB, what capture gives.
            let output = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            unsafe {
                self.video_context.VideoProcessorSetStreamColorSpace(
                    &processor.processor,
                    0,
                    &input,
                );
                self.video_context
                    .VideoProcessorSetOutputColorSpace(&processor.processor, &output);
            }
            processor.color = Some(wanted);
        }
        Ok(())
    }

    fn processor_for(&self, format: &Format) -> Result<Processor> {
        let (width, height) = format.size();
        let rate = DXGI_RATIONAL {
            Numerator: 30,
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: format.frame.0,
            InputHeight: format.frame.1,
            OutputFrameRate: rate,
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        unsafe {
            let enumerator = self
                .video_device
                .CreateVideoProcessorEnumerator(&content)
                .with_context(|| {
                    format!("the GPU's video processor cannot take {width}x{height} pictures")
                })?;
            let processor = self.video_device.CreateVideoProcessor(&enumerator, 0)?;
            let vc = &self.video_context;
            let (left, top) = (format.area.0 as i32, format.area.1 as i32);
            let source = RECT {
                left,
                top,
                right: left + width as i32,
                bottom: top + height as i32,
            };
            let whole = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };
            vc.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // No driver "enhancements" (sharpening, noise reduction, upscaling).
            vc.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            vc.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&source));
            vc.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&whole));
            vc.VideoProcessorSetOutputTargetRect(&processor, true, Some(&whole));
            vc.VideoProcessorSetOutputAlphaFillMode(
                &processor,
                D3D11_VIDEO_PROCESSOR_ALPHA_FILL_MODE_OPAQUE,
                0,
            );
            Ok(Processor {
                format: *format,
                color: None,
                enumerator,
                processor,
            })
        }
    }

    /// A BGRA texture to draw the next picture into.
    fn target(&mut self, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        if self.pool_size != (width, height) {
            self.pool.clear();
            self.pool_size = (width, height);
        }
        if let Some(free) = self.pool.iter().find(|t| unused(t)) {
            return Ok(free.clone());
        }
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let texture = texture(
            &self.device,
            (width, height),
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            bind,
            0,
        )
        .context("the GPU cannot make BGRA textures for decoded pictures")?;
        if self.pool.len() < POOL {
            self.pool.push(texture.clone());
        }
        Ok(texture)
    }

    /// Writes an NV12 picture from memory into a texture the video processor can read.
    fn upload(&mut self, buffer: &IMFMediaBuffer, format: &Format) -> Result<ID3D11Texture2D> {
        let (width, height) = format.frame;
        // NV12 textures have even sides.
        let size = (width.next_multiple_of(2), height.next_multiple_of(2));
        if self.upload.as_ref().map(|u| u.size) != Some(size) {
            self.upload = None;
            let staging = texture(
                &self.device,
                size,
                DXGI_FORMAT_NV12,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_WRITE.0 as u32,
            )?;
            let gpu = texture(
                &self.device,
                size,
                DXGI_FORMAT_NV12,
                D3D11_USAGE_DEFAULT,
                // The video processor reads only textures it could also draw into.
                (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                0,
            )
            .context("the GPU cannot make NV12 textures")?;
            self.upload = Some(Upload {
                size,
                staging,
                texture: gpu,
            });
        }
        let upload = self.upload.as_ref().context("no upload texture")?;
        let chroma_rows = height.div_ceil(2) as usize;
        let row = width as usize;
        let chroma_row = row.next_multiple_of(2);
        unsafe {
            let locked = Locked::new(buffer, format.stride.unwrap_or(width), width)?;
            let pitch = locked.pitch;
            let needed = pitch
                .checked_mul(height as usize + chroma_rows - 1)
                .and_then(|n| n.checked_add(chroma_row));
            if pitch < chroma_row || needed.is_none_or(|n| n > locked.len) {
                bail!("the decoder gave a picture smaller than its size");
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&upload.staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))?;
            let dst = mapped.pData.cast::<u8>();
            let dst_pitch = mapped.RowPitch as usize;
            for y in 0..height as usize {
                std::ptr::copy_nonoverlapping(
                    locked.data.add(y * pitch),
                    dst.add(y * dst_pitch),
                    row,
                );
            }
            // The chroma plane follows the luma plane, in memory and in the mapped texture.
            let src_uv = locked.data.add(pitch * height as usize);
            let dst_uv = dst.add(dst_pitch * size.1 as usize);
            for y in 0..chroma_rows {
                std::ptr::copy_nonoverlapping(
                    src_uv.add(y * pitch),
                    dst_uv.add(y * dst_pitch),
                    chroma_row,
                );
            }
            self.context.Unmap(&upload.staging, 0);
            drop(locked);
            self.context.CopyResource(&upload.texture, &upload.staging);
        }
        Ok(upload.texture.clone())
    }

    #[cfg(test)]
    pub fn pooled(&self) -> usize {
        self.pool.len()
    }
}

/// A media buffer locked for reading, unlocked when dropped.
struct Locked<'a> {
    buffer: &'a IMFMediaBuffer,
    two_d: Option<IMF2DBuffer2>,
    data: *const u8,
    pitch: usize,
    /// Bytes readable from `data`.
    len: usize,
}

impl<'a> Locked<'a> {
    /// `stride` is the row length of a plain memory buffer, `width` of a packed one.
    unsafe fn new(buffer: &'a IMFMediaBuffer, stride: u32, width: u32) -> Result<Self> {
        unsafe {
            if let Ok(two_d) = buffer.cast::<IMF2DBuffer2>() {
                let (mut scan0, mut start) = (null_mut(), null_mut());
                let (mut pitch, mut len) = (0i32, 0u32);
                if two_d
                    .Lock2DSize(
                        MF2DBuffer_LockFlags_Read,
                        &mut scan0,
                        &mut pitch,
                        &mut start,
                        &mut len,
                    )
                    .is_ok()
                {
                    let before = (scan0 as usize).saturating_sub(start as usize);
                    let locked = Self {
                        buffer,
                        two_d: Some(two_d),
                        data: scan0,
                        pitch: pitch.max(0) as usize,
                        len: (len as usize).saturating_sub(before),
                    };
                    if pitch <= 0 {
                        bail!("the decoder gave a picture stored upside down");
                    }
                    return Ok(locked);
                }
            }
            // Locking a 2D buffer this way packs its rows: no padding between them.
            let packed = buffer.cast::<IMF2DBuffer>().is_ok();
            let mut ptr = null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut ptr, None, Some(&mut len))?;
            Ok(Self {
                buffer,
                two_d: None,
                data: ptr,
                pitch: if packed { width } else { stride } as usize,
                len: len as usize,
            })
        }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = match &self.two_d {
                Some(two_d) => two_d.Unlock2D(),
                None => self.buffer.Unlock(),
            };
        }
    }
}

/// True when nothing but the pool holds this texture, so it can be drawn into again.
fn unused(texture: &ID3D11Texture2D) -> bool {
    // COM offers no other way to read a reference count: AddRef and Release return it.
    unsafe {
        let raw = texture.as_raw();
        let vtable = &**(raw as *const *const IUnknown_Vtbl);
        (vtable.AddRef)(raw);
        (vtable.Release)(raw) == 1
    }
}

pub fn texture(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    usage: D3D11_USAGE,
    bind: u32,
    cpu: u32,
) -> Result<ID3D11Texture2D> {
    texture_with(device, (width, height), format, usage, bind, cpu, None)
}

pub fn texture_with(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    format: DXGI_FORMAT,
    usage: D3D11_USAGE,
    bind: u32,
    cpu: u32,
    data: Option<&D3D11_SUBRESOURCE_DATA>,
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
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe {
        device.CreateTexture2D(&desc, data.map(|d| d as *const _), Some(&mut texture))?;
    }
    texture.context("CreateTexture2D returned nothing")
}
