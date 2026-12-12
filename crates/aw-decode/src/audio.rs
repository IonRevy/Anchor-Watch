//! What the AAC decoder needs around Windows' own: the stream's configuration read and
//! checked (from an AudioSpecificConfig or an ADTS header), and the decoded sound made
//! 48 kHz stereo, what every audio track in the app uses.
//!
//! The bytes come from the network, so every read is checked and every number bounded.

use anyhow::{Result, bail};
use aw_proto::bits::Bits;

/// Decoded sound made 48 kHz stereo (see `aw_encode::pcm`).
pub use aw_encode::pcm::Convert;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

/// Sample rates by the index AAC uses for them.
const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// The largest raw AAC frame: 6144 bits per channel, six channels, with room to spare.
pub const MAX_FRAME: usize = 8192;

/// An AAC stream's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AacConfig {
    /// 2 is AAC-LC; 5 and 29 are HE-AAC (v1 and v2).
    pub object_type: u32,
    /// The core sample rate.
    pub rate: u32,
    pub channels: u32,
    /// The AudioSpecificConfig the decoder is given.
    pub asc: Vec<u8>,
}

impl AacConfig {
    /// Reads an AudioSpecificConfig, as RTMP's sequence header and MP4's `esds` carry it.
    pub fn parse(asc: &[u8]) -> Result<Self> {
        if asc.len() < 2 {
            bail!("the AAC configuration is too short ({} bytes)", asc.len());
        }
        if asc.len() > 64 {
            bail!("the AAC configuration is too long ({} bytes)", asc.len());
        }
        let mut r = Bits::new(asc, "the AAC configuration");
        let mut object_type = r.bits(5)?;
        if object_type == 31 {
            object_type = 32 + r.bits(6)?;
        }
        let rate = match r.bits(4)? {
            15 => r.bits(24)?,
            i => *RATES
                .get(i as usize)
                .ok_or_else(|| anyhow::anyhow!("the AAC configuration has a bad sample rate"))?,
        };
        let channel_config = r.bits(4)?;
        let config = Self {
            object_type,
            rate,
            channels: channels(channel_config)?,
            asc: asc.to_vec(),
        };
        config.check()?;
        Ok(config)
    }

    /// The configuration an ADTS header describes.
    pub fn from_adts(header: &AdtsHeader) -> Result<Self> {
        let object_type = header.profile + 1;
        let config = Self {
            object_type,
            rate: RATES[header.rate_index as usize],
            channels: channels(header.channel_config)?,
            asc: ((object_type << 11 | header.rate_index << 7 | header.channel_config << 3) as u16)
                .to_be_bytes()
                .to_vec(),
        };
        config.check()?;
        Ok(config)
    }

    /// Windows' decoder plays AAC-LC and HE-AAC; say so in words a user can act on.
    fn check(&self) -> Result<()> {
        let name = match self.object_type {
            2 | 5 | 29 => return self.check_rate(),
            1 => "AAC Main",
            3 => "AAC SSR",
            4 => "AAC LTP",
            23 => "AAC-LD",
            39 => "AAC-ELD",
            42 => "xHE-AAC",
            _ => "an unusual AAC type",
        };
        bail!(
            "this sound is {name} (object type {}), which Windows' decoder cannot play. \
             Set the camera or the sending program to AAC-LC.",
            self.object_type
        )
    }

    fn check_rate(&self) -> Result<()> {
        if !(7_350..=96_000).contains(&self.rate) {
            bail!(
                "the AAC configuration has a bad sample rate ({} Hz)",
                self.rate
            );
        }
        Ok(())
    }
}

fn channels(config: u32) -> Result<u32> {
    match config {
        1..=6 => Ok(config),
        0 => bail!("the AAC configuration lays out its channels in a way that is not supported"),
        _ => bail!("AAC with more than 5.1 channels is not supported"),
    }
}

/// An ADTS frame header, as MPEG-TS sources put before each AAC frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdtsHeader {
    /// The object type less one: 1 is AAC-LC.
    pub profile: u32,
    pub rate_index: u32,
    pub channel_config: u32,
    pub header_len: usize,
    /// Header included.
    pub frame_len: usize,
}

/// The shortest ADTS header (no checksum).
pub const ADTS_HEADER: usize = 7;

impl AdtsHeader {
    /// Reads the header at the start of `data`, which must hold at least
    /// [`ADTS_HEADER`] bytes.
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < ADTS_HEADER {
            bail!("an ADTS header cut short");
        }
        if data[0] != 0xff || data[1] & 0xf6 != 0xf0 {
            bail!("this is not AAC in ADTS form: there is no sync word");
        }
        let protection_absent = data[1] & 1 == 1;
        let header_len = if protection_absent { 7 } else { 9 };
        let profile = (data[2] >> 6) as u32;
        let rate_index = (data[2] >> 2 & 0xf) as u32;
        if rate_index as usize >= RATES.len() {
            bail!("damaged ADTS: a bad sample rate");
        }
        let channel_config = ((data[2] & 1) << 2 | data[3] >> 6) as u32;
        let frame_len =
            ((data[3] & 3) as usize) << 11 | (data[4] as usize) << 3 | (data[5] >> 5) as usize;
        if frame_len <= header_len {
            bail!("damaged ADTS: a frame of {frame_len} bytes");
        }
        if data[6] & 3 != 0 {
            bail!("ADTS frames holding several AAC frames are not supported");
        }
        Ok(Self {
            profile,
            rate_index,
            channel_config,
            header_len,
            frame_len,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// An ADTS header for a frame of `payload` bytes.
    pub(crate) fn adts(profile: u32, rate_index: u32, channels: u32, payload: usize) -> [u8; 7] {
        let len = payload + 7;
        [
            0xff,
            0xf1,
            (profile << 6 | rate_index << 2 | channels >> 2) as u8,
            ((channels & 3) << 6) as u8 | (len >> 11) as u8,
            (len >> 3) as u8,
            ((len & 7) << 5) as u8 | 0x1f,
            0xfc,
        ]
    }

    #[test]
    fn the_app_s_own_configuration_is_aac_lc_48k_stereo() {
        let config = AacConfig::parse(&[0x11, 0x90]).unwrap();
        assert_eq!(
            (config.object_type, config.rate, config.channels),
            (2, 48_000, 2)
        );
        // 44.1 kHz mono.
        let config = AacConfig::parse(&[0x12, 0x08]).unwrap();
        assert_eq!((config.rate, config.channels), (44_100, 1));
    }

    #[test]
    fn bad_configurations_are_refused_in_words() {
        assert!(AacConfig::parse(&[]).is_err());
        assert!(AacConfig::parse(&[0x11]).is_err());
        // AAC Main.
        let message = AacConfig::parse(&[0x09, 0x90]).unwrap_err().to_string();
        assert!(message.contains("AAC Main"), "{message}");
        // Sample rate index 13 is reserved.
        assert!(AacConfig::parse(&[0x16, 0x90]).is_err());
        // Channel configuration 0 (a program config element) and 7.1.
        assert!(AacConfig::parse(&[0x11, 0x80]).is_err());
        assert!(AacConfig::parse(&[0x11, 0xb8]).is_err());
        // An explicit rate cut short.
        assert!(AacConfig::parse(&[0x17, 0x80]).is_err());
    }

    #[test]
    fn adts_headers_give_the_same_configuration() {
        let header = AdtsHeader::parse(&adts(1, 3, 2, 300)).unwrap();
        assert_eq!((header.header_len, header.frame_len), (7, 307));
        let config = AacConfig::from_adts(&header).unwrap();
        assert_eq!(config.asc, [0x11, 0x90]);
    }

    #[test]
    fn data_without_a_sync_word_is_not_adts() {
        assert!(AdtsHeader::parse(&[0x21, 0x10, 0x05, 0x00, 0x00, 0x00, 0x00]).is_err());
        assert!(AdtsHeader::parse(&[0xff, 0xf1]).is_err());
        // A frame shorter than its own header.
        let mut short = adts(1, 3, 2, 0);
        short[4] = 0;
        short[5] = 0x1f;
        assert!(AdtsHeader::parse(&short).is_err());
    }
}
