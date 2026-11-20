//! JPEG pictures from MJPEG cameras, decoded by Windows (WIC) into BGRA textures.

use anyhow::{Context, Result, bail};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA,
    D3D11_USAGE_DEFAULT, ID3D11Device,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};

use crate::Picture;
use crate::convert::texture_with;
use crate::sps::MAX_SIDE;

/// The largest JPEG accepted. A 4K camera picture is a few MB.
const MAX_JPEG: usize = 64 << 20;

/// Decodes one JPEG picture (an MJPEG camera's frame) into a BGRA texture on `device`.
/// Only Windows' JPEG decoder is used, so other kinds of picture are refused rather
/// than decoded by whatever codec claims them.
///
/// Needs COM on the calling thread (`aw_encode::mf::MediaFoundation` starts it).
pub fn jpeg_picture(device: &ID3D11Device, jpeg: &[u8], time_us: i64) -> Result<Picture> {
    if jpeg.len() < 4 || jpeg[..2] != [0xff, 0xd8] {
        bail!("this is not a JPEG picture");
    }
    if jpeg.len() > MAX_JPEG {
        bail!("a JPEG picture of {} MB is too large", jpeg.len() >> 20);
    }
    let (width, height, pixels) = unsafe { decode(jpeg) }?;
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: width * 4,
        SysMemSlicePitch: 0,
    };
    let texture = texture_with(
        device,
        (width, height),
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_USAGE_DEFAULT,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        0,
        Some(&data),
    )
    .context("the GPU cannot make a texture for the picture")?;
    Ok(Picture {
        texture,
        width,
        height,
        time_us,
    })
}

/// Width, height and BGRA pixels.
unsafe fn decode(jpeg: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .context("could not start Windows' picture decoders (is COM started?)")?;
        let stream = factory.CreateStream()?;
        // The stream reads `jpeg` in place; it is dropped before this returns.
        stream.InitializeFromMemory(jpeg)?;
        let decoder = factory
            .CreateDecoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .context("Windows has no JPEG decoder")?;
        decoder
            .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
            .context("damaged JPEG: Windows cannot read it")?;
        let frame = decoder
            .GetFrame(0)
            .context("damaged JPEG: it holds no picture")?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            bail!("a JPEG picture of {width}x{height} is not accepted");
        }
        let bgra = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &frame)
            .context("Windows cannot make this JPEG BGRA")?;
        let stride = width * 4;
        let mut pixels = vec![0u8; stride as usize * height as usize];
        bgra.CopyPixels(std::ptr::null(), stride, &mut pixels)
            .context("damaged JPEG: Windows could not decode it")?;
        Ok((width, height, pixels))
    }
}
