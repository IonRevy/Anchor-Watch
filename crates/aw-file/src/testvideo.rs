//! Test videos with pictures and sound that can be checked and lined up: the picture
//! alternates red and blue every segment, and a tone plays during the blue ones only, so
//! a player's picture and sound show where in the file it is and whether they agree.
//! Written by Windows' own H.264 and AAC encoders into an MP4. For this crate's tests.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::HSTRING;

/// What to write.
#[derive(Debug, Clone)]
pub struct TestVideo {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub length: Duration,
    /// How long each color lasts.
    pub segment: Duration,
    pub sample_rate: u32,
    pub channels: u32,
    pub tone_hz: f64,
    /// The tone's peak, 0 to 1.
    pub tone_level: f32,
}

impl Default for TestVideo {
    fn default() -> Self {
        Self {
            width: 640,
            height: 360,
            fps: 30,
            length: Duration::from_secs(12),
            segment: Duration::from_secs(2),
            sample_rate: 48_000,
            channels: 2,
            tone_hz: 997.0,
            // -20 dBFS.
            tone_level: 0.1,
        }
    }
}

pub const RED: [u8; 3] = [230, 20, 20];
pub const BLUE: [u8; 3] = [20, 20, 230];

impl TestVideo {
    /// Red in even segments, blue (with the tone) in odd ones.
    pub fn color_at(&self, time: Duration) -> [u8; 3] {
        if self.toned(time) { BLUE } else { RED }
    }

    pub fn toned(&self, time: Duration) -> bool {
        (time.as_nanos() / self.segment.as_nanos().max(1)) % 2 == 1
    }

    /// Writes the video to `path`, replacing it.
    pub fn write(&self, path: &Path) -> Result<()> {
        let _ = std::fs::remove_file(path);
        unsafe { self.write_inner(path) }
            .with_context(|| format!("could not write a test video to {}", path.display()))
    }

    unsafe fn write_inner(&self, path: &Path) -> Result<()> {
        unsafe {
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None)?;
            let size = (self.width as u64) << 32 | self.height as u64;
            let rate = (self.fps as u64) << 32 | 1;

            let h264 = MFCreateMediaType()?;
            h264.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            h264.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            h264.SetUINT32(&MF_MT_AVG_BITRATE, 1_500_000)?;
            h264.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            h264.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            h264.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            h264.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            let video = writer.AddStream(&h264)?;
            let rgb = MFCreateMediaType()?;
            rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            rgb.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            rgb.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            rgb.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            rgb.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            rgb.SetUINT32(&MF_MT_DEFAULT_STRIDE, self.width * 4)?;
            writer.SetInputMediaType(video, &rgb, None)?;

            let aac = MFCreateMediaType()?;
            aac.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            aac.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            aac.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            aac.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.sample_rate)?;
            aac.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, self.channels)?;
            // 128 kbit/s.
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
            let audio = writer.AddStream(&aac)?;
            let pcm = MFCreateMediaType()?;
            pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.sample_rate)?;
            pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, self.channels)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2 * self.channels)?;
            pcm.SetUINT32(
                &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                2 * self.channels * self.sample_rate,
            )?;
            writer.SetInputMediaType(audio, &pcm, None)?;
            writer.BeginWriting()?;

            let frames = (self.length.as_secs_f64() * self.fps as f64).round() as u64;
            let frame_ticks = 10_000_000 / self.fps as i64;
            let mut audio_frames_written = 0u64;
            for i in 0..frames {
                let time = Duration::from_nanos(i * 1_000_000_000 / self.fps as u64);
                let [r, g, b] = self.color_at(time);
                let picture: Vec<u8> = [b, g, r, 255].repeat((self.width * self.height) as usize);
                writer.WriteSample(
                    video,
                    &sample(&picture, i as i64 * frame_ticks, frame_ticks)?,
                )?;

                // The sound up to the end of this picture, so the streams interleave.
                let until = ((i + 1) * self.sample_rate as u64) / self.fps as u64;
                let mut pcm = Vec::new();
                for n in audio_frames_written..until {
                    let t = Duration::from_nanos(n * 1_000_000_000 / self.sample_rate as u64);
                    let value = if self.toned(t) {
                        let phase = std::f64::consts::TAU * self.tone_hz * n as f64
                            / self.sample_rate as f64;
                        self.tone_level * phase.sin() as f32
                    } else {
                        0.0
                    };
                    let v = (value * 32767.0) as i16;
                    for _ in 0..self.channels {
                        pcm.extend_from_slice(&v.to_le_bytes());
                    }
                }
                let start = audio_frames_written as i64 * 10_000_000 / self.sample_rate as i64;
                let length =
                    (until - audio_frames_written) as i64 * 10_000_000 / self.sample_rate as i64;
                writer.WriteSample(audio, &sample(&pcm, start, length)?)?;
                audio_frames_written = until;
            }
            writer.Finalize()?;
            Ok(())
        }
    }
}

unsafe fn sample(bytes: &[u8], time: i64, duration: i64) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut ptr = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}
