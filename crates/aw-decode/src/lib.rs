//! Decoding for streams that come in from devices: a GoPro or an IP camera, or a program on
//! another PC sending RTMP or SRT, so they can become channels the app streams to
//! friends. The app encodes them again with its own hardware encoder, so this crate only
//! turns compressed media into pictures and sound:
//!
//! - [`H264Decoder`] decodes H.264 with Windows' own decoder, on the GPU (DXVA) where it
//!   can, into BGRA textures on the caller's device: the same kind of picture screen
//!   capture gives, so `aw_capture::nv12` takes them unchanged.
//! - [`AacDecoder`] decodes AAC (raw from RTMP, ADTS from MPEG-TS) to 48 kHz stereo
//!   `f32`, what every audio track uses.
//! - [`jpeg_picture`] decodes an MJPEG camera's frame into a BGRA texture.
//!
//! The bytes come from the network: data that is damaged, hostile or not what it claims
//! gives an error, never a crash or a hang, and the decoder stays usable for what
//! follows.
//!
//! Everything here needs COM on the calling thread; `aw_encode::mf::MediaFoundation`
//! starts it along with Media Foundation.

#![cfg_attr(not(windows), allow(dead_code))]

mod audio;
mod sps;

#[cfg(windows)]
mod aac;
#[cfg(windows)]
mod convert;
#[cfg(windows)]
mod h264;
#[cfg(windows)]
mod jpeg;
#[cfg(windows)]
mod mf;

#[cfg(windows)]
pub use aac::AacDecoder;
#[cfg(windows)]
pub use h264::H264Decoder;
#[cfg(windows)]
pub use jpeg::jpeg_picture;

/// The rate and channel count [`AacDecoder`] gives.
pub const SAMPLE_RATE: u32 = audio::RATE;
pub const CHANNELS: u32 = audio::CHANNELS as u32;

/// One decoded picture.
#[cfg(windows)]
pub struct Picture {
    /// BGRA (`DXGI_FORMAT_B8G8R8A8_UNORM`), on the device the decoder was given, the
    /// picture filling all of it. The decoder draws a later picture into it only once
    /// every copy of this handle has been dropped, so let it go once copied.
    pub texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// When it is shown, as given with the data it was decoded from.
    pub time_us: i64,
}

#[cfg(all(test, windows))]
mod tests;
