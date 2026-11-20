//! AAC-LC encoding with the encoder built into Windows (Media Foundation's Microsoft AAC
//! encoder), for clips: 48 kHz stereo 16-bit PCM in, raw AAC frames of 1024 samples out.

use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use anyhow::{Context, Result, bail};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::GUID;

use crate::mf::{sample_bytes, stream_ids};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
/// Samples per channel in one AAC frame.
pub const FRAME_SAMPLES: u32 = 1024;
/// The bitrates the encoder offers, in bits per second.
pub const BITRATES: [u32; 4] = [96_000, 128_000, 160_000, 192_000];
/// Samples per channel the encoder puts before the first real sample (priming): one frame.
/// An MP4 edit list skips them. Windows' own AAC decoder drops one frame by itself, other
/// decoders (Chrome's, VLC's) do not. See the `priming_is_one_frame` test.
pub const ENCODER_DELAY: u32 = FRAME_SAMPLES;

/// One AAC track being encoded. Needs [`crate::mf::MediaFoundation`] started on this
/// thread.
pub struct AacEncoder {
    transform: IMFTransform,
    input_id: u32,
    output_id: u32,
    output_size: u32,
    provides_samples: bool,
    samples_in: u64,
}

impl AacEncoder {
    /// `bitrate` is one of [`BITRATES`].
    pub fn new(bitrate: u32) -> Result<Self> {
        if !BITRATES.contains(&bitrate) {
            bail!("the AAC encoder offers 96, 128, 160 or 192 kbit/s, not {bitrate} bit/s");
        }
        unsafe {
            let transform = create_transform(
                MFT_CATEGORY_AUDIO_ENCODER,
                &MFAudioFormat_PCM,
                &MFAudioFormat_AAC,
            )
            .context("Windows has no AAC encoder")?;
            let (input_id, output_id) = stream_ids(&transform);

            // The AAC encoder takes its output type first.
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            output.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            output.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
            output.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
            output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate / 8)?;
            // Raw AAC frames (no ADTS headers), AAC-LC.
            output.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            output.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
            transform
                .SetOutputType(output_id, &output, 0)
                .context("the AAC encoder rejected 48 kHz stereo")?;

            let input = pcm_type()?;
            transform
                .SetInputType(input_id, &input, 0)
                .context("the AAC encoder rejected 16-bit PCM")?;

            let info = transform.GetOutputStreamInfo(output_id)?;
            let provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                transform,
                input_id,
                output_id,
                output_size: info.cbSize.max(8192),
                provides_samples,
                samples_in: 0,
            })
        }
    }

    /// Encodes interleaved stereo samples and returns the AAC frames that came out.
    pub fn push(&mut self, pcm: &[i16]) -> Result<Vec<Vec<u8>>> {
        let mut frames = Vec::new();
        if pcm.is_empty() {
            return Ok(frames);
        }
        unsafe {
            let bytes = (pcm.len() * 2) as u32;
            let buffer = MFCreateMemoryBuffer(bytes)?;
            let mut ptr = null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, ptr, bytes as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            let frames_in = (pcm.len() / CHANNELS as usize) as u64;
            sample.SetSampleTime((self.samples_in * 10_000_000 / SAMPLE_RATE as u64) as i64)?;
            sample.SetSampleDuration((frames_in * 10_000_000 / SAMPLE_RATE as u64) as i64)?;
            loop {
                match self.transform.ProcessInput(self.input_id, &sample, 0) {
                    Ok(()) => break,
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        // Full: take what is ready, then offer the samples again.
                        let before = frames.len();
                        self.drain_into(&mut frames)?;
                        if frames.len() == before {
                            bail!("the AAC encoder takes no input and gives no output");
                        }
                    }
                    Err(e) => return Err(e).context("the AAC encoder rejected samples"),
                }
            }
            self.samples_in += frames_in;
        }
        self.drain_into(&mut frames)?;
        Ok(frames)
    }

    /// Flushes what the encoder still holds. It only gives whole frames, so pad the input
    /// with a frame of silence first to keep the last samples.
    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        let mut frames = Vec::new();
        self.drain_into(&mut frames)?;
        Ok(frames)
    }

    fn drain_into(&mut self, frames: &mut Vec<Vec<u8>>) -> Result<()> {
        while let Some(frame) = take_output(
            &self.transform,
            self.output_id,
            self.provides_samples,
            self.output_size,
        )? {
            if !frame.is_empty() {
                frames.push(frame);
            }
        }
        Ok(())
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

/// The AudioSpecificConfig of what [`AacEncoder`] makes, for the MP4 `esds` box, RTMP's
/// sequence header and SRT's ADTS: AAC-LC (object type 2), 48 kHz (frequency index 3),
/// 2 channels.
pub fn audio_specific_config() -> Vec<u8> {
    let bits: u16 = (2 << 11) | (3 << 7) | (2 << 3);
    bits.to_be_bytes().to_vec()
}

/// 48 kHz stereo 16-bit PCM.
fn pcm_type() -> Result<IMFMediaType> {
    unsafe {
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS * 2)?;
        pcm.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            SAMPLE_RATE * CHANNELS * 2,
        )?;
        Ok(pcm)
    }
}

/// The first synchronous transform in `category` from `input` to `output`.
unsafe fn create_transform(category: GUID, input: &GUID, output: &GUID) -> Result<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Audio,
        guidSubtype: *input,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Audio,
        guidSubtype: *output,
    };
    unsafe {
        let mut list: *mut Option<IMFActivate> = null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            category,
            MFT_ENUM_FLAG(
                MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
            ),
            Some(&input as *const _),
            Some(&output as *const _),
            &mut list,
            &mut count,
        )?;
        let mut found = Vec::new();
        if !list.is_null() {
            for slot in std::slice::from_raw_parts_mut(list, count as usize) {
                if let Some(activate) = slot.take() {
                    found.push(activate);
                }
            }
            CoTaskMemFree(Some(list as *const _));
        }
        let activate = found.into_iter().next().context("none registered")?;
        Ok(activate.ActivateObject()?)
    }
}

/// One output sample's bytes, or None when the transform wants more input.
fn take_output(
    transform: &IMFTransform,
    output_id: u32,
    provides_samples: bool,
    output_size: u32,
) -> Result<Option<Vec<u8>>> {
    unsafe {
        let own_sample = if provides_samples {
            None
        } else {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&MFCreateMemoryBuffer(output_size)?)?;
            Some(sample)
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: output_id,
            pSample: ManuallyDrop::new(own_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let result = transform.ProcessOutput(0, &mut buffers, &mut status);
        let sample = ManuallyDrop::take(&mut buffers[0].pSample);
        ManuallyDrop::drop(&mut buffers[0].pEvents);
        match result {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(e) => return Err(e).context("the audio transform failed"),
        }
        let sample = sample.context("the audio transform produced no sample")?;
        Ok(Some(sample_bytes(&sample)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mf::MediaFoundation;

    /// Windows' AAC decoder, to check what the encoder made.
    struct AacDecoder {
        transform: IMFTransform,
        input_id: u32,
        output_id: u32,
        provides_samples: bool,
    }

    impl AacDecoder {
        fn new() -> Self {
            unsafe {
                let transform = create_transform(
                    MFT_CATEGORY_AUDIO_DECODER,
                    &MFAudioFormat_AAC,
                    &MFAudioFormat_PCM,
                )
                .unwrap();
                let (input_id, output_id) = stream_ids(&transform);
                let input = MFCreateMediaType().unwrap();
                input
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                    .unwrap();
                input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).unwrap();
                input
                    .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)
                    .unwrap();
                input
                    .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)
                    .unwrap();
                input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).unwrap();
                // The tail of HEAACWAVEINFO (payload type raw, profile 0xFE "unspecified"),
                // then the AudioSpecificConfig.
                let mut user = vec![0u8; 12];
                user[2] = 0xFE;
                user.extend(audio_specific_config());
                input.SetBlob(&MF_MT_USER_DATA, &user).unwrap();
                transform.SetInputType(input_id, &input, 0).unwrap();
                transform
                    .SetOutputType(output_id, &pcm_type().unwrap(), 0)
                    .unwrap();
                let info = transform.GetOutputStreamInfo(output_id).unwrap();
                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .unwrap();
                Self {
                    transform,
                    input_id,
                    output_id,
                    provides_samples: info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                        != 0,
                }
            }
        }

        fn decode(&mut self, frames: &[Vec<u8>]) -> Vec<i16> {
            let mut pcm = Vec::new();
            for (i, frame) in frames.iter().enumerate() {
                unsafe {
                    let buffer = MFCreateMemoryBuffer(frame.len() as u32).unwrap();
                    let mut ptr = null_mut();
                    buffer.Lock(&mut ptr, None, None).unwrap();
                    std::ptr::copy_nonoverlapping(frame.as_ptr(), ptr, frame.len());
                    buffer.Unlock().unwrap();
                    buffer.SetCurrentLength(frame.len() as u32).unwrap();
                    let sample = MFCreateSample().unwrap();
                    sample.AddBuffer(&buffer).unwrap();
                    sample
                        .SetSampleTime(i as i64 * 1024 * 10_000_000 / 48_000)
                        .unwrap();
                    self.transform
                        .ProcessInput(self.input_id, &sample, 0)
                        .unwrap();
                }
                while let Some(bytes) = take_output(
                    &self.transform,
                    self.output_id,
                    self.provides_samples,
                    1 << 16,
                )
                .unwrap()
                {
                    pcm.extend(
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| i16::from_le_bytes(*b)),
                    );
                }
            }
            pcm
        }
    }

    #[test]
    fn audio_specific_config_is_aac_lc_48k_stereo() {
        assert_eq!(audio_specific_config(), [0x11, 0x90]);
    }

    #[test]
    fn a_second_of_sound_makes_about_47_frames() {
        let _mf = MediaFoundation::start().unwrap();
        let mut encoder = AacEncoder::new(192_000).unwrap();
        let tone: Vec<i16> = (0..48_000)
            .flat_map(|i| {
                let s =
                    ((i as f32 * 1000.0 * std::f32::consts::TAU / 48_000.0).sin() * 8000.0) as i16;
                [s, s]
            })
            .collect();
        let mut frames = Vec::new();
        for chunk in tone.chunks(960 * 2) {
            frames.extend(encoder.push(chunk).unwrap());
        }
        frames.extend(encoder.finish().unwrap());
        // 48 000 samples are 46.9 frames, plus the encoder's priming.
        assert!((47..=50).contains(&frames.len()), "{} frames", frames.len());
        let bytes: usize = frames.iter().map(Vec::len).sum();
        assert!(
            (15_000..=40_000).contains(&bytes),
            "{bytes} bytes for 1 s at 192 kbit/s"
        );
    }

    #[test]
    fn priming_is_one_frame() {
        let _mf = MediaFoundation::start().unwrap();
        let mut encoder = AacEncoder::new(192_000).unwrap();
        // Silence with one click at a known sample.
        const CLICK: usize = 10_000;
        let mut pcm = vec![0i16; 48_000 * 2];
        pcm[CLICK * 2] = 30_000;
        pcm[CLICK * 2 + 1] = 30_000;
        let mut frames = encoder.push(&pcm).unwrap();
        frames.extend(encoder.finish().unwrap());

        let decoded = AacDecoder::new().decode(&frames);
        let loudest = decoded
            .as_chunks::<2>()
            .0
            .iter()
            .enumerate()
            .max_by_key(|(_, s)| s[0].unsigned_abs())
            .map(|(i, _)| i)
            .unwrap();
        // Windows' decoder drops one frame, which is exactly the encoder's priming: the
        // click comes out where it went in. Other decoders need the edit list.
        assert_eq!(
            decoded.len() / 2,
            (frames.len() - 1) * FRAME_SAMPLES as usize
        );
        let delay = loudest as i64 - CLICK as i64 + (FRAME_SAMPLES - ENCODER_DELAY) as i64;
        assert!(delay.abs() <= 2, "the click moved by {delay} samples");
    }
}
