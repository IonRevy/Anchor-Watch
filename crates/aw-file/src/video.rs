//! Pictures decoded on the GPU: the picture a reader hands out, and the source reader
//! set-up (decoding and conversion to BGRA on the caller's device) that cameras
//! (`camera`) are read with.

use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

/// One picture. Holding it keeps its texture from being reused by the decoder, so let it
/// go once copied.
pub struct VideoFrame {
    /// When it is shown, from when the camera started sending pictures.
    pub time: Duration,
    pub texture: ID3D11Texture2D,
    /// The decoder may hand out slices of one texture array.
    pub subresource: u32,
    pub width: u32,
    pub height: u32,
    _sample: IMFSample,
}

impl VideoFrame {
    pub(crate) fn new(
        time: Duration,
        (texture, subresource): (ID3D11Texture2D, u32),
        (width, height): (u32, u32),
        sample: IMFSample,
    ) -> Self {
        Self {
            time,
            texture,
            subresource,
            width,
            height,
            _sample: sample,
        }
    }
}

/// Source reader settings that decode pictures on `device` (DXVA where it can) and have
/// Windows' video processor turn them into BGRA there too. `extra` leaves room for more
/// settings. The manager must live as long as the reader.
///
/// Hardware transforms (`MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`) are left off. With
/// them on, setting the BGRA output took Media Foundation 8.9 s on the test PC (a
/// Logitech BRIO sending NV12, RTX 2070) against 24 ms without, for the same pictures on
/// the same device: Windows' own decoders and video processor already work on the GPU
/// through the device manager.
pub(crate) fn gpu_reader_attributes(
    device: &ID3D11Device,
    extra: u32,
) -> Result<(IMFAttributes, IMFDXGIDeviceManager)> {
    unsafe {
        let mut token = 0u32;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.context("no DXGI device manager")?;
        manager.ResetDevice(device, token)?;

        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 2 + extra)?;
        let attributes = attributes.context("no attributes")?;
        attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
        // Decoder output (NV12 and the like) converted to BGRA, on the GPU.
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        Ok((attributes, manager))
    }
}

/// The picture type readers are asked for: BGRA, `width` by `height` (the video
/// processor scales to it).
pub(crate) fn bgra_type((width, height): (u32, u32)) -> Result<IMFMediaType> {
    unsafe {
        let bgra = MFCreateMediaType()?;
        bgra.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        bgra.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)?;
        bgra.SetUINT64(&MF_MT_FRAME_SIZE, (width as u64) << 32 | height as u64)?;
        Ok(bgra)
    }
}

/// The GPU texture (and slice of it) that holds a sample's picture, or None if the
/// picture is in memory.
pub(crate) fn gpu_texture(sample: &IMFSample) -> Result<Option<(ID3D11Texture2D, u32)>> {
    unsafe {
        let buffer = sample.GetBufferByIndex(0)?;
        let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() else {
            return Ok(None);
        };
        let mut raw = std::ptr::null_mut();
        dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
        let texture = ID3D11Texture2D::from_raw(raw);
        Ok(Some((texture, dxgi.GetSubresourceIndex()?)))
    }
}
