//! Cameras as a stream source, and what a video file holds, through Media Foundation's
//! source reader.
//!
//! - [`CameraReader`] reads a webcam (or a virtual camera): Windows decodes its pictures
//!   and its video processor turns them into BGRA, as D3D11 textures on the caller's
//!   device: the same kind of picture screen capture gives, so the rest of the pipeline
//!   is unchanged. Newest picture only. [`cameras`] lists them.
//! - [`FileReader`] reads a video file's pictures the same way, one after another, for
//!   the Studio to play over its canvas.
//! - [`probe`] says how long a video file is without decoding it: any container and codec
//!   Windows plays (MP4, MOV, MKV, AVI, WMV; HEVC and VP9 with the extensions from the
//!   Microsoft Store).
//! - `testvideo` writes the videos the tests read (test builds only).
//!
//! Everything here needs Media Foundation started on the calling thread
//! (`aw_encode::mf::MediaFoundation`), except [`cameras`], which starts it itself.

#![cfg(windows)]

pub mod camera;
pub mod file;
#[cfg(test)]
mod testvideo;
pub mod video;

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VT_UI8;
use windows::core::HSTRING;

pub use camera::{CameraInfo, CameraReader, cameras};
pub use file::FileReader;
pub use video::VideoFrame;

/// What is known of a file Windows can open as a video.
#[derive(Debug, Clone, PartialEq)]
pub struct FileInfo {
    pub duration: Duration,
}

/// A picture stream's size and rate.
#[derive(Debug, Clone, Copy, PartialEq)]
struct VideoInfo {
    width: u32,
    height: u32,
    /// Pictures per second, as the stream declares it.
    fps: f64,
}

/// How long `path` is. Fails for a file Windows cannot open as a video.
pub fn probe(path: &Path) -> Result<FileInfo> {
    let reader = open(path)?;
    Ok(FileInfo {
        duration: duration(&reader).unwrap_or_default(),
    })
}

const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn open(path: &Path) -> Result<IMFSourceReader> {
    if !path.is_file() {
        anyhow::bail!("{} is not there any more", path.display());
    }
    unsafe { MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None) }
        .with_context(|| format!("Windows cannot open {}", path.display()))
}

/// Reads only `stream`.
fn select_only(reader: &IMFSourceReader, stream: u32) -> Result<()> {
    unsafe {
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(stream, true)?;
    }
    Ok(())
}

fn video_info(media_type: &IMFMediaType) -> Result<VideoInfo> {
    unsafe {
        let size = media_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let rate = media_type
            .GetUINT64(&MF_MT_FRAME_RATE)
            .unwrap_or(30 << 32 | 1);
        let (num, den) = ((rate >> 32) as f64, (rate as u32).max(1) as f64);
        Ok(VideoInfo {
            width: (size >> 32) as u32,
            height: size as u32,
            fps: if num > 0.0 { num / den } else { 30.0 },
        })
    }
}

fn duration(reader: &IMFSourceReader) -> Option<Duration> {
    let value = unsafe {
        reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
    }
    .ok()?;
    let inner = unsafe { &value.Anonymous.Anonymous };
    (inner.vt == VT_UI8).then(|| ticks(unsafe { inner.Anonymous.uhVal } as i64))
}

fn ticks(t: i64) -> Duration {
    Duration::from_nanos(t.max(0) as u64 * 100)
}

#[cfg(test)]
mod tests;
