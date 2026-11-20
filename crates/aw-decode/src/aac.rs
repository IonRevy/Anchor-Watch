//! AAC from cameras and other PCs (RTMP and MPEG-TS), decoded by Windows' own decoder
//! and made 48 kHz stereo `f32`.

use anyhow::{Context, Result, bail};
use windows::Win32::Media::MediaFoundation::*;

use crate::audio::{ADTS_HEADER, AacConfig, AdtsHeader, Convert, MAX_FRAME};
use crate::mf::{Output, Platform, Transform, memory_sample, output_types, sample_bytes, take_all};

/// Samples per channel in one AAC frame.
const FRAME_SAMPLES: u64 = 1024;

/// Decodes one AAC stream. Sound comes out as 48 kHz stereo, interleaved: other rates are
/// resampled, mono is doubled and 5.1 is mixed down.
///
/// Windows' decoder leaves out the first frame's worth of sound (the encoder's priming),
/// so a stream starts 1024 samples short.
///
/// Needs COM on the calling thread (`aw_encode::mf::MediaFoundation` starts it).
pub struct AacDecoder {
    /// Frames arrive with ADTS headers.
    adts: bool,
    /// None until the first ADTS header says what the stream is.
    inner: Option<Inner>,
    /// The start of an ADTS frame whose end has not arrived yet.
    carry: Vec<u8>,
    _platform: Platform,
}

/// Windows' decoder set up for one configuration.
struct Inner {
    /// Declared first so it shuts down first.
    mft: Transform,
    config: AacConfig,
    pcm: Pcm,
    convert: Convert,
    frames_in: u64,
}

/// What the decoder gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pcm {
    rate: u32,
    channels: u32,
    /// 32-bit float rather than 16-bit integer samples.
    float: bool,
}

impl AacDecoder {
    /// For raw AAC frames, as RTMP (FLV) carries them, described by the
    /// AudioSpecificConfig from the stream's sequence header.
    pub fn new(audio_specific_config: &[u8]) -> Result<Self> {
        let platform = Platform::start()?;
        let config = AacConfig::parse(audio_specific_config)?;
        Ok(Self {
            adts: false,
            inner: Some(Inner::new(config)?),
            carry: Vec::new(),
            _platform: platform,
        })
    }

    /// For AAC frames with ADTS headers, as MPEG-TS sources (SRT) carry them. The
    /// configuration comes from the first header, and a later one that differs starts
    /// the decoder again.
    pub fn adts() -> Result<Self> {
        Ok(Self {
            adts: true,
            inner: None,
            carry: Vec::new(),
            _platform: Platform::start()?,
        })
    }

    /// Decodes one frame (with ADTS: one or more whole frames, or a frame split across
    /// calls). Returns the sound that is ready, 48 kHz stereo interleaved.
    ///
    /// Data that is not AAC gives an error and leaves the decoder usable.
    pub fn decode(&mut self, frame: &[u8]) -> Result<Vec<f32>> {
        if self.adts {
            return self.decode_adts(frame);
        }
        self.inner
            .as_mut()
            .context("the AAC decoder has no configuration")?
            .decode(frame)
    }

    fn decode_adts(&mut self, data: &[u8]) -> Result<Vec<f32>> {
        let mut buffer = std::mem::take(&mut self.carry);
        buffer.extend_from_slice(data);
        let mut sound = Vec::new();
        let mut rest = &buffer[..];
        while !rest.is_empty() {
            if rest.len() < ADTS_HEADER {
                // A header cut short: keep it if it starts like one.
                if rest[0] != 0xff || rest.get(1).is_some_and(|b| b & 0xf6 != 0xf0) {
                    bail!("this is not AAC in ADTS form: there is no sync word");
                }
                self.carry = rest.to_vec();
                break;
            }
            let header = AdtsHeader::parse(rest)?;
            if rest.len() < header.frame_len {
                self.carry = rest.to_vec();
                break;
            }
            let config = AacConfig::from_adts(&header)?;
            if self.inner.as_ref().map(|i| &i.config) != Some(&config) {
                self.inner = None;
                self.inner = Some(Inner::new(config)?);
            }
            let inner = self.inner.as_mut().context("no AAC decoder")?;
            sound.extend(inner.decode(&rest[header.header_len..header.frame_len])?);
            rest = &rest[header.frame_len..];
        }
        Ok(sound)
    }
}

impl Inner {
    fn new(config: AacConfig) -> Result<Self> {
        let mut mft = Transform::create(&CLSID_MSAACDecMFT, "AAC decoder")?;
        unsafe {
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, config.rate)?;
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, config.channels)?;
            // Raw frames; the ADTS headers are taken off here.
            input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            // The tail of HEAACWAVEINFO (payload type raw, profile 0xFE "unspecified"),
            // then the AudioSpecificConfig.
            let mut user = vec![0u8; 12];
            user[2] = 0xfe;
            user.extend(&config.asc);
            input.SetBlob(&MF_MT_USER_DATA, &user)?;
            mft.transform
                .SetInputType(mft.input_id, &input, 0)
                .with_context(|| {
                    format!(
                        "Windows' AAC decoder refused this sound ({} Hz, {} channels)",
                        config.rate, config.channels
                    )
                })?;
        }
        let pcm = choose_output(&mut mft)?;
        mft.begin()?;
        Ok(Self {
            mft,
            convert: Convert::new(pcm.rate, pcm.channels),
            config,
            pcm,
            frames_in: 0,
        })
    }

    /// Decodes one raw AAC frame.
    fn decode(&mut self, frame: &[u8]) -> Result<Vec<f32>> {
        if frame.is_empty() {
            bail!("an empty AAC frame");
        }
        if frame.len() > MAX_FRAME {
            bail!("{} bytes is too large to be an AAC frame", frame.len());
        }
        let rate = self.config.rate as u64;
        let time = self.frames_in * FRAME_SAMPLES * 10_000_000 / rate;
        let duration = FRAME_SAMPLES * 10_000_000 / rate;
        let sample = memory_sample(frame, time as i64, duration as i64)?;
        let mut sound = Vec::new();
        let mut fed = false;
        for _ in 0..8 {
            if self
                .mft
                .input(&sample)
                .context("Windows' AAC decoder refused the frame")?
            {
                fed = true;
                break;
            }
            // Full: take what is ready, then offer the frame again.
            if self.take(&mut sound)? == 0 {
                break;
            }
        }
        if !fed {
            bail!("the AAC decoder takes no data and gives no sound");
        }
        self.frames_in += 1;
        self.take(&mut sound)?;
        Ok(sound)
    }

    fn take(&mut self, sound: &mut Vec<f32>) -> Result<usize> {
        let mut changed = None;
        let mut pcm = self.pcm;
        let convert = &mut self.convert;
        let handled = take_all(
            &mut self.mft,
            |mft, output| {
                match output {
                    Output::Sample(sample) => {
                        let bytes = sample_bytes(&sample)?;
                        sound.extend(convert.push(&samples(&bytes, pcm.float)));
                    }
                    Output::FormatChanged => {
                        pcm = choose_output(mft)?;
                        *convert = Convert::new(pcm.rate, pcm.channels);
                        changed = Some(pcm);
                    }
                    Output::NeedInput => {}
                }
                Ok(())
            },
            "AAC decoder",
        )?;
        if let Some(pcm) = changed {
            self.pcm = pcm;
        }
        Ok(handled)
    }
}

/// Picks float output if the decoder offers it, and stereo if it mixes down itself.
fn choose_output(mft: &mut Transform) -> Result<Pcm> {
    let mut best: Option<(u32, IMFMediaType, Pcm)> = None;
    for t in output_types(mft) {
        let read = || -> windows::core::Result<Pcm> {
            unsafe {
                let subtype = t.GetGUID(&MF_MT_SUBTYPE)?;
                let bits = t.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)?;
                Ok(Pcm {
                    rate: t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
                    channels: t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?,
                    float: match (subtype, bits) {
                        (s, 32) if s == MFAudioFormat_Float => true,
                        (s, 16) if s == MFAudioFormat_PCM => false,
                        _ => return Err(windows::core::Error::empty()),
                    },
                })
            }
        };
        let Ok(pcm) = read() else { continue };
        if pcm.rate == 0 || !(1..=8).contains(&pcm.channels) {
            continue;
        }
        let score = pcm.float as u32 * 2 + (pcm.channels == 2) as u32;
        if best.as_ref().is_none_or(|(s, ..)| score > *s) {
            best = Some((score, t, pcm));
        }
    }
    let (_, output, pcm) = best.context("Windows' AAC decoder offers no PCM sound")?;
    unsafe {
        mft.transform
            .SetOutputType(mft.output_id, &output, 0)
            .context("Windows' AAC decoder refused PCM output")?;
    }
    mft.refresh()?;
    Ok(pcm)
}

fn samples(bytes: &[u8], float: bool) -> Vec<f32> {
    if float {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    } else {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
            .collect()
    }
}
