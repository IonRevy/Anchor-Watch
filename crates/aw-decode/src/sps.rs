//! What the decoder needs to know from an H.264 access unit before it goes in: that it
//! is Annex B at all, and that its sequence parameter set (read by `aw_proto::h264`)
//! describes pictures Windows' decoder can play.
//!
//! The bytes come from the network, so every read is checked and every number bounded:
//! a damaged or hostile parameter set gives an error, never a panic.

use anyhow::{Result, bail};
pub use aw_proto::h264::{Color, MAX_SIDE};
use aw_proto::h264::{NAL_SPS, Sps, nal_type, nal_units};

/// The largest access unit accepted. A 4K keyframe at a high bitrate is a few MB.
pub const MAX_ACCESS_UNIT: usize = 32 << 20;

/// What an access unit holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    /// Its first sequence parameter set, if it carries one.
    pub sps: Option<Sps>,
}

/// Checks that `annex_b` is H.264 in Annex B form that Windows' decoder can play, and
/// reads its sequence parameter set.
pub fn inspect(annex_b: &[u8]) -> Result<AccessUnit> {
    if annex_b.is_empty() {
        bail!("an empty H.264 access unit");
    }
    if annex_b.len() > MAX_ACCESS_UNIT {
        bail!(
            "an H.264 access unit of {} MB is too large",
            annex_b.len() >> 20
        );
    }
    // Annex B starts with a start code: two or more zero bytes, then a one.
    match annex_b.iter().position(|&b| b != 0) {
        Some(i) if i >= 2 && annex_b[i] == 1 => {}
        _ => bail!("this is not H.264: the data does not start with a start code"),
    }
    let mut sps = None;
    let units = nal_units(annex_b);
    if units.is_empty() {
        bail!("this is not H.264: there are no NAL units in the data");
    }
    for unit in units {
        if unit[0] & 0x80 != 0 {
            bail!("damaged H.264: a NAL unit has its forbidden bit set");
        }
        match nal_type(unit) {
            0 => bail!("damaged H.264: a NAL unit of type 0"),
            NAL_SPS if sps.is_none() => {
                let parsed = Sps::parse(unit)?;
                check_playable(&parsed)?;
                sps = Some(parsed);
            }
            _ => {}
        }
    }
    Ok(AccessUnit { sps })
}

/// Windows' decoder plays 8-bit 4:2:0 only; say so in words a user can act on.
pub fn check_playable(sps: &Sps) -> Result<()> {
    if sps.bit_depth > 8 {
        bail!(
            "this video uses {}-bit color, which Windows' H.264 decoder cannot play. \
             Set the camera or the sending program to 8-bit color (NV12).",
            sps.bit_depth
        );
    }
    if sps.chroma_format_idc > 1 {
        let format = if sps.chroma_format_idc == 2 {
            "4:2:2"
        } else {
            "4:4:4"
        };
        bail!(
            "this video uses {format} color, which Windows' H.264 decoder cannot play. \
             Set the camera or the sending program to 4:2:0 color (NV12)."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aw_proto::h264::testing::sps;

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for unit in units {
            out.extend([0, 0, 0, 1]);
            out.extend(*unit);
        }
        out
    }

    #[test]
    fn an_access_unit_with_an_sps_says_its_size() {
        let au = annex_b(&[
            &sps(100, 640, 360),
            &[0x68, 0xce, 0x3c, 0x80],
            &[0x65, 0x88],
        ]);
        let unit = inspect(&au).unwrap();
        let parsed = unit.sps.unwrap();
        assert_eq!((parsed.width, parsed.height), (640, 360));
        // A delta picture carries no SPS.
        assert_eq!(inspect(&annex_b(&[&[0x41, 0x9a]])).unwrap().sps, None);
    }

    #[test]
    fn data_without_a_start_code_is_refused() {
        assert!(inspect(&[]).is_err());
        assert!(inspect(&[0x65, 0x88, 0x84, 0x00]).is_err());
        assert!(inspect(&[0, 1, 0x65]).is_err());
        assert!(inspect(&[0, 0, 0, 0]).is_err());
    }

    #[test]
    fn a_set_forbidden_bit_is_refused() {
        assert!(inspect(&annex_b(&[&[0xe5, 0x88]])).is_err());
        assert!(inspect(&annex_b(&[&[0x00, 0x88]])).is_err());
    }

    #[test]
    fn ten_bit_and_four_four_four_are_refused_in_words() {
        let ten_bit = Sps {
            profile_idc: 110,
            width: 1920,
            height: 1080,
            chroma_format_idc: 1,
            bit_depth: 10,
            color: Color::default(),
        };
        let message = check_playable(&ten_bit).unwrap_err().to_string();
        assert!(message.contains("10-bit"), "{message}");
        let full_chroma = Sps {
            chroma_format_idc: 3,
            bit_depth: 8,
            ..ten_bit
        };
        let message = check_playable(&full_chroma).unwrap_err().to_string();
        assert!(message.contains("4:4:4"), "{message}");
    }
}
