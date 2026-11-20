//! A video file's pictures, one after another, decoded on the GPU: what plays over the
//! Studio's canvas while one scene takes another's place.
//!
//! Only the pictures: a file's sound is not read. They come as BGRA textures on the
//! caller's device, at the file's own size, each with the time it is shown at. Whether a
//! picture has see-through parts is not known: Windows' decoders give none for the
//! files that carry them (WebM with alpha, ProRes 4444), so every picture counts as solid.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HSTRING};

use crate::video::{VideoFrame, bgra_type, gpu_reader_attributes, gpu_texture};
use crate::{FIRST_VIDEO, duration, select_only, ticks, video_info};

/// Reads one file from its start; [`FileReader::rewind`] starts it again.
pub struct FileReader {
    reader: IMFSourceReader,
    _manager: IMFDXGIDeviceManager,
    size: (u32, u32),
    duration: Duration,
}

impl FileReader {
    /// Opens `path` to be decoded on `device`. Fails for a file Windows cannot play.
    pub fn open(path: &Path, device: &ID3D11Device) -> Result<Self> {
        if !path.is_file() {
            bail!("{} is not there any more", path.display());
        }
        let (attributes, manager) = gpu_reader_attributes(device, 0)?;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attributes)
                .with_context(|| format!("Windows cannot open {}", path.display()))?;
            select_only(&reader, FIRST_VIDEO)
                .with_context(|| format!("{} has no pictures", path.display()))?;
            let native = reader
                .GetNativeMediaType(FIRST_VIDEO, 0)
                .with_context(|| format!("{} has no pictures", path.display()))?;
            let info = video_info(&native)?;
            if info.width == 0 || info.height == 0 {
                bail!("{} does not say how large its pictures are", path.display());
            }
            let size = (info.width, info.height);
            reader
                .SetCurrentMediaType(FIRST_VIDEO, None, &bgra_type(size)?)
                .with_context(|| format!("Windows cannot decode {}", path.display()))?;
            Ok(Self {
                duration: duration(&reader).unwrap_or_default(),
                reader,
                _manager: manager,
                size,
            })
        }
    }

    /// How large the pictures are.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// How long the file says it is; zero if it does not say.
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// The next picture, waiting for the decoder; None at the end of the file.
    pub fn next_picture(&mut self) -> Result<Option<VideoFrame>> {
        loop {
            let mut flags = 0u32;
            let mut time = 0i64;
            let mut sample = None;
            unsafe {
                self.reader.ReadSample(
                    FIRST_VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                bail!("the file could not be read on");
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            // A gap, or the decoder saying its pictures changed: the next read has one.
            let Some(sample) = sample else {
                continue;
            };
            let Some(texture) = gpu_texture(&sample)? else {
                bail!("Windows decoded the file in memory, not on the graphics card");
            };
            return Ok(Some(VideoFrame::new(
                ticks(time),
                texture,
                self.size,
                sample,
            )));
        }
    }

    /// Back to the first picture.
    pub fn rewind(&mut self) -> Result<()> {
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))
                .context("the file could not be started again")
        }
    }
}

#[cfg(test)]
mod tests {
    use aw_encode::mf::MediaFoundation;

    use super::*;
    use crate::tests::{device, middle, near, temp_video};
    use crate::testvideo::{BLUE, RED, TestVideo};

    /// By hand: writes a test video (red and blue by turns, 4 seconds) where
    /// `AW_TEST_VIDEO` says, to try a video as a transition's cover in the app.
    #[test]
    #[ignore]
    fn write_a_test_video() {
        let _mf = MediaFoundation::start().unwrap();
        let path = std::env::var_os("AW_TEST_VIDEO").expect("AW_TEST_VIDEO names the file");
        let spec = TestVideo {
            width: 1280,
            height: 720,
            length: Duration::from_secs(4),
            segment: Duration::from_secs(1),
            ..Default::default()
        };
        spec.write(Path::new(&path)).unwrap();
    }

    #[test]
    fn a_file_is_read_picture_by_picture_and_again() {
        let _mf = MediaFoundation::start().unwrap();
        let spec = TestVideo {
            length: Duration::from_secs(4),
            ..Default::default()
        };
        let path = temp_video("file", &spec);
        let (device, context) = device();
        let mut reader = FileReader::open(&path, &device).unwrap();
        assert_eq!(reader.size(), (640, 360));
        assert!((reader.duration().as_secs_f64() - 4.0).abs() < 0.1);
        for round in 0..2 {
            let mut count = 0;
            let mut last = Duration::ZERO;
            while let Some(frame) = reader.next_picture().unwrap() {
                assert!(frame.time >= last, "{:?} after {last:?}", frame.time);
                last = frame.time;
                // Away from where the color changes.
                let into = frame.time.as_secs_f64() % 2.0;
                if into > 0.3 && into < 1.7 {
                    let want = spec.color_at(frame.time);
                    let found = middle(&device, &context, &frame);
                    assert!(
                        near(found, want),
                        "round {round} at {:?}: {found:?}",
                        frame.time
                    );
                    assert!(near(found, RED) || near(found, BLUE));
                }
                count += 1;
            }
            assert!(
                (110..=125).contains(&count),
                "round {round}: {count} pictures"
            );
            assert!(last.as_secs_f64() > 3.8, "{last:?}");
            reader.rewind().unwrap();
        }
        drop(reader);
        let _ = std::fs::remove_file(&path);
    }
}
