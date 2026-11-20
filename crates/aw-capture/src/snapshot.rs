//! Single pictures as small JPEGs: the channel thumbnails friends see.
//!
//! [`display`] and [`window`] open a capture just long enough for one picture, and without
//! Windows' yellow outline where that can be done (`capture::quietly`): before, every
//! thumbnail taken flashed it. [`jpeg`] turns a
//! picture the pipeline already has into one. Pictures stay in memory: nothing is
//! written to disk.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_B8G8R8X8_UNORM,
    DXGI_FORMAT_B8G8R8X8_UNORM_SRGB, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, IPropertyBag2, PROPBAG2,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_R4};
use windows::core::{Interface, PWSTR, w};

use crate::com::Com;
use crate::capture::{Capture, CaptureOptions, Target};
use crate::gpu::{Gpu, GpuPriority};

/// The box thumbnails fit inside.
pub const THUMBNAIL: (u32, u32) = (1280, 720);

/// JPEG quality, 0 to 1.
const QUALITY: f32 = 0.8;

/// How long [`display`] and [`window`] wait for a picture.
const FIRST_PICTURE_WAIT: Duration = Duration::from_secs(2);

/// A BGRA texture on `device` as a JPEG, shrunk to fit inside `max_width` x `max_height`
/// with its shape kept. Never made larger.
pub fn jpeg(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    max_width: u32,
    max_height: u32,
) -> Result<Vec<u8>> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    let picture = stage(device, texture, 0, desc.Width, desc.Height)?.read()?;
    encode(&picture, max_width, max_height)
}

/// The top-left `width` x `height` of a BGRA texture as a JPEG of that size.
pub fn jpeg_of(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let picture = read_back(device, texture, width, height)?;
    encode(&picture, picture.width, picture.height)
}

/// A BGRA picture already in memory as a JPEG of its own size.
pub fn jpeg_of_picture(picture: &Picture) -> Result<Vec<u8>> {
    encode(picture, picture.width, picture.height)
}

/// The top-left `width` x `height` of a BGRA texture, read back into memory.
pub fn read_back(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<Picture> {
    stage(device, texture, 0, width, height)?.read()
}

/// One picture of the monitor at `index` in [`crate::capture::monitors`] (None: the
/// primary one), as a JPEG that fits [`THUMBNAIL`].
pub fn display(index: Option<usize>) -> Result<Vec<u8>> {
    grab(Target::Monitor(index))
}

/// One picture of a window, by its handle from [`crate::capture::windows`], as a JPEG
/// that fits [`THUMBNAIL`].
pub fn window(handle: isize) -> Result<Vec<u8>> {
    grab(Target::Window(handle))
}

/// The size of a `size` picture shrunk to fit inside `bounds`, its shape kept: never
/// larger than the picture, never smaller than 1 x 1.
pub fn fit_inside(size: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
    let (width, height) = (size.0.max(1), size.1.max(1));
    let (max_width, max_height) = (bounds.0.max(1), bounds.1.max(1));
    if width <= max_width && height <= max_height {
        return (width, height);
    }
    let scale = (max_width as f64 / width as f64).min(max_height as f64 / height as f64);
    let shrink = |v: u32, max: u32| ((v as f64 * scale).round() as u32).clamp(1, max);
    (shrink(width, max_width), shrink(height, max_height))
}

/// Captures one picture on a GPU device of its own and makes the JPEG once the capture
/// is closed. Everything is let go in the order the video pipeline found safe: stop
/// capturing, let queued copies finish, release the capture, then the device.
fn grab(target: Target) -> Result<Vec<u8>> {
    let _com = Com::init();
    // Normal priority: a thumbnail is not worth getting ahead of a game.
    let gpu = Gpu::new(GpuPriority::Off)?;
    let give_up = Instant::now() + FIRST_PICTURE_WAIT;
    let mut attempts = 0;
    let picture = loop {
        attempts += 1;
        // One picture is no reason to show Windows' outline, whatever the switch says.
        let options = CaptureOptions { fps: 30 };
        let mut capture = crate::capture::quietly(|| Capture::open(&gpu, target, options))?;
        let staged = first_frame(&mut capture, &gpu.device, give_up);
        // Stopped before waiting for the copy: with a game running, a copy at normal
        // priority can wait for hundreds of milliseconds, and the border would show
        // all that time.
        capture.stop();
        let picture = staged.and_then(Staged::read);
        gpu.wait_idle(Duration::from_millis(500));
        drop(capture);
        let picture = picture?;
        // A window's first frame can be all transparent: Windows had not drawn it yet.
        if picture.pixels.iter().any(|&b| b != 0) {
            break picture;
        }
        if attempts == BLANK_ATTEMPTS || Instant::now() >= give_up {
            bail!("the window shows nothing to make a thumbnail from");
        }
    };
    let jpeg = encode(&picture, THUMBNAIL.0, THUMBNAIL.1);
    drop(gpu);
    jpeg
}

/// How many times [`grab`] captures again when it gets an all-transparent picture.
const BLANK_ATTEMPTS: u32 = 3;

/// Queues a copy of the first frame that has content (`take` skips those with none).
fn first_frame(capture: &mut Capture, device: &ID3D11Device, give_up: Instant) -> Result<Staged> {
    loop {
        if let Some(frame) = capture.take()? {
            return stage(
                device,
                &frame.texture,
                0,
                frame.content_width,
                frame.content_height,
            );
        }
        if capture.is_closed() {
            bail!("the window closed");
        }
        let left = give_up.saturating_duration_since(Instant::now());
        if left.is_zero() {
            bail!(
                "Windows sent no picture to make a thumbnail from within {} seconds (a minimized window sends none)",
                FIRST_PICTURE_WAIT.as_secs()
            );
        }
        capture.wait(left);
    }
}

/// A BGRA picture in memory, rows packed.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Blue, green, red, alpha for each pixel.
    pub pixels: Vec<u8>,
}

/// A copy of part of a texture that the CPU can read, queued on the GPU.
struct Staged {
    context: ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    width: u32,
    height: u32,
}

/// Queues a copy of the top-left `width` x `height` of a BGRA texture (a window being
/// resized fills only part of its texture).
fn stage(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    subresource: u32,
    width: u32,
    height: u32,
) -> Result<Staged> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    let bgra = [
        DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8X8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_B8G8R8X8_UNORM_SRGB,
    ];
    if !bgra.contains(&desc.Format) || desc.SampleDesc.Count > 1 {
        bail!("a thumbnail can only be made from a BGRA picture");
    }
    let (width, height) = (width.min(desc.Width), height.min(desc.Height));
    if width == 0 || height == 0 {
        bail!("the picture is empty");
    }
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let area = D3D11_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: width,
        bottom: height,
        back: 1,
    };
    unsafe {
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .context("could not make room on the GPU for the thumbnail")?;
        let staging = staging.context("could not make room on the GPU for the thumbnail")?;
        let context = device.GetImmediateContext()?;
        context.CopySubresourceRegion(&staging, 0, 0, 0, 0, texture, subresource, Some(&area));
        // Submit the copy now, so reading it back only waits for the GPU.
        context.Flush();
        Ok(Staged {
            context,
            texture: staging,
            width,
            height,
        })
    }
}

impl Staged {
    /// Waits for the copy and reads it out. Polls rather than blocking in Map, which
    /// would hold the device's lock and stall a pipeline sharing it.
    fn read(self) -> Result<Picture> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let give_up = Instant::now() + Duration::from_secs(1);
        unsafe {
            loop {
                let flags = if Instant::now() < give_up {
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32
                } else {
                    0
                };
                match self
                    .context
                    .Map(&self.texture, 0, D3D11_MAP_READ, flags, Some(&mut mapped))
                {
                    Ok(()) => break,
                    Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => {
                        return Err(e).context("could not read the picture back from the GPU");
                    }
                }
            }
            let row = self.width as usize * 4;
            let mut pixels = Vec::with_capacity(row * self.height as usize);
            for y in 0..self.height as usize {
                let start = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(start, row));
            }
            self.context.Unmap(&self.texture, 0);
            Ok(Picture {
                width: self.width,
                height: self.height,
                pixels,
            })
        }
    }
}

/// Encodes a picture as a JPEG with Windows' own codec (WIC), shrunk to fit the box.
fn encode(picture: &Picture, max_width: u32, max_height: u32) -> Result<Vec<u8>> {
    let _com = Com::init();
    let (width, height) = fit_inside((picture.width, picture.height), (max_width, max_height));
    unsafe { encode_inner(picture, width, height) }.context("could not make the thumbnail")
}

unsafe fn encode_inner(picture: &Picture, width: u32, height: u32) -> Result<Vec<u8>> {
    unsafe {
        let factory = wic()?;
        let bitmap = factory.CreateBitmapFromMemory(
            picture.width,
            picture.height,
            &GUID_WICPixelFormat32bppBGRA,
            picture.width * 4,
            &picture.pixels,
        )?;
        let source: IWICBitmapSource = if (width, height) == (picture.width, picture.height) {
            bitmap.cast()?
        } else {
            // Fant averages every pixel it shrinks away, so small text stays readable.
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&bitmap, width, height, WICBitmapInterpolationModeFant)?;
            scaler.cast()?
        };
        // JPEG has no alpha.
        let bgr = factory.CreateFormatConverter()?;
        bgr.Initialize(
            &source,
            &GUID_WICPixelFormat24bppBGR,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;

        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut options = None;
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.context("WIC made no JPEG frame")?;
        let options = options.context("WIC gave no JPEG options")?;
        set_quality(&options, QUALITY)?;
        frame.Initialize(&options)?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(&bgr, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        read_all(&stream)
    }
}

unsafe fn set_quality(options: &IPropertyBag2, quality: f32) -> Result<()> {
    let name = PROPBAG2 {
        pstrName: PWSTR(w!("ImageQuality").as_ptr() as *mut u16),
        ..Default::default()
    };
    let value = VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_R4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { fltVal: quality },
            }),
        },
    };
    unsafe { options.Write(1, &name, &value)? };
    Ok(())
}

unsafe fn read_all(stream: &IStream) -> Result<Vec<u8>> {
    unsafe {
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0u8; stat.cbSize as usize];
        let mut read = 0u32;
        stream
            .Read(
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
                Some(&mut read),
            )
            .ok()?;
        bytes.truncate(read as usize);
        Ok(bytes)
    }
}

fn wic() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .context("Windows' picture codecs (WIC) are not available")
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_DEFAULT,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R8G8B8A8_UNORM};
    use windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand;
    use windows::core::GUID;

    use super::*;
    use crate::capture::monitors;

    const RED: [u8; 4] = [0, 0, 255, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    /// A texture in four blocks: red and green on top, blue and white below.
    fn blocks(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> ID3D11Texture2D {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let color = match (x < width / 2, y < height / 2) {
                    (true, true) => RED,
                    (false, true) => GREEN,
                    (true, false) => BLUE,
                    (false, false) => WHITE,
                };
                pixels.extend_from_slice(&color);
            }
        }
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
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
                .unwrap();
        }
        texture.unwrap()
    }

    /// A JPEG decoded back with WIC: its container, size and BGRA pixels.
    fn decode(bytes: &[u8]) -> (GUID, u32, u32, Vec<u8>) {
        let _com = Com::init();
        unsafe {
            let factory = wic().unwrap();
            let stream = factory.CreateStream().unwrap();
            stream.InitializeFromMemory(bytes).unwrap();
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .unwrap();
            let container = decoder.GetContainerFormat().unwrap();
            let frame = decoder.GetFrame(0).unwrap();
            let (mut width, mut height) = (0, 0);
            frame.GetSize(&mut width, &mut height).unwrap();
            let bgra = factory.CreateFormatConverter().unwrap();
            bgra.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .unwrap();
            let mut pixels = vec![0u8; (width * height * 4) as usize];
            bgra.CopyPixels(std::ptr::null(), width * 4, &mut pixels)
                .unwrap();
            (container, width, height, pixels)
        }
    }

    fn at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        pixels[i..i + 4].try_into().unwrap()
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter()
            .zip(b)
            .all(|(x, y)| (*x as i32 - y as i32).abs() < 40)
    }

    #[test]
    fn a_texture_becomes_a_jpeg_that_fits_the_box_with_its_shape_and_colors() {
        let gpu = Gpu::new(GpuPriority::Off).unwrap();
        let texture = blocks(&gpu.device, 400, 200, DXGI_FORMAT_B8G8R8A8_UNORM);
        let bytes = jpeg(&gpu.device, &texture, 100, 100).unwrap();
        let (container, width, height, pixels) = decode(&bytes);
        assert_eq!(container, GUID_ContainerFormatJpeg);
        assert_eq!((width, height), (100, 50), "2:1 kept");
        for (x, y, want) in [
            (25, 12, RED),
            (75, 12, GREEN),
            (25, 37, BLUE),
            (75, 37, WHITE),
        ] {
            let got = at(&pixels, width, x, y);
            assert!(near(got, want), "({x}, {y}): {got:?}, not {want:?}");
        }
    }

    #[test]
    fn a_small_picture_is_never_made_bigger() {
        let gpu = Gpu::new(GpuPriority::Off).unwrap();
        let texture = blocks(&gpu.device, 400, 200, DXGI_FORMAT_B8G8R8X8_UNORM);
        let (_, width, height, pixels) = decode(&jpeg(&gpu.device, &texture, 1280, 720).unwrap());
        assert_eq!((width, height), (400, 200));
        assert!(near(at(&pixels, width, 300, 150), WHITE));
    }

    #[test]
    fn only_the_part_of_a_texture_holding_the_picture_is_taken() {
        // A window being resized: its picture fills the top-left of the texture.
        let gpu = Gpu::new(GpuPriority::Off).unwrap();
        let texture = blocks(&gpu.device, 400, 200, DXGI_FORMAT_B8G8R8A8_UNORM);
        let picture = stage(&gpu.device, &texture, 0, 200, 100)
            .unwrap()
            .read()
            .unwrap();
        let (_, width, height, pixels) = decode(&encode(&picture, 1280, 720).unwrap());
        assert_eq!((width, height), (200, 100));
        for (x, y) in [(0, 0), (199, 0), (0, 99), (199, 99), (100, 50)] {
            assert!(near(at(&pixels, width, x, y), RED), "({x}, {y})");
        }
    }

    #[test]
    fn a_texture_that_is_not_bgra_is_refused_in_words() {
        let gpu = Gpu::new(GpuPriority::Off).unwrap();
        let texture = blocks(&gpu.device, 64, 64, DXGI_FORMAT_R8G8B8A8_UNORM);
        let error = jpeg(&gpu.device, &texture, 1280, 720).err().unwrap();
        assert_eq!(
            error.to_string(),
            "a thumbnail can only be made from a BGRA picture"
        );
    }

    #[test]
    fn pictures_shrink_to_fit_the_box_with_their_shape_kept() {
        assert_eq!(fit_inside((2560, 1440), THUMBNAIL), (1280, 720));
        assert_eq!(fit_inside((1920, 1200), THUMBNAIL), (1152, 720));
        assert_eq!(fit_inside((3440, 1440), THUMBNAIL), (1280, 536));
        assert_eq!(fit_inside((1080, 1920), THUMBNAIL), (405, 720));
        assert_eq!(fit_inside((800, 600), THUMBNAIL), (800, 600));
        assert_eq!(fit_inside((1280, 720), THUMBNAIL), (1280, 720));
        assert_eq!(fit_inside((10_000, 1), THUMBNAIL), (1280, 1));
        assert_eq!(fit_inside((0, 0), THUMBNAIL), (1, 1));
    }

    #[test]
    #[ignore = "takes a picture of the screen: run it by hand"]
    fn the_primary_display_comes_out_as_a_thumbnail() {
        let primary = monitors().into_iter().find(|m| m.primary).unwrap();
        let started = Instant::now();
        let bytes = display(None).unwrap();
        let took = started.elapsed();
        let (container, width, height, pixels) = decode(&bytes);
        assert_eq!(container, GUID_ContainerFormatJpeg);
        // A real picture, not one flat color from a texture already handed back.
        let luma: Vec<u32> = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[b, g, r, _]| (*b as u32 + 6 * *g as u32 + 3 * *r as u32) / 10)
            .collect();
        let (darkest, brightest) = (luma.iter().min().unwrap(), luma.iter().max().unwrap());
        assert!(
            brightest - darkest > 30,
            "flat picture: {darkest}..{brightest}"
        );
        // Monitor sizes can be scaled for DPI here; the shape is the same either way.
        assert!(width <= THUMBNAIL.0 && height <= THUMBNAIL.1);
        assert!(
            width == THUMBNAIL.0 || height == THUMBNAIL.1,
            "{width}x{height}"
        );
        let shape = |w: u32, h: u32| w as f64 / h as f64;
        assert!((shape(width, height) - shape(primary.width, primary.height)).abs() < 0.01);
        println!(
            "{}x{} monitor: {width}x{height} JPEG, {} KB, in {took:?}",
            primary.width,
            primary.height,
            bytes.len() / 1024
        );
    }
}
