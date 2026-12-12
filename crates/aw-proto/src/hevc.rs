//! HEVC (H.265) as shares, clips and the Studio's recordings carry it: an Annex B
//! stream's NAL units, its parameter sets, and what an MP4's `hvcC` box says of them.
//!
//! The app makes and shows HEVC only through plugins (an encoder part, a decoder part);
//! nothing here decodes it. As with H.264, every number read from a parameter set is checked
//! before it is used.

use anyhow::{Result, bail};

use crate::bits::Bits;
use crate::h264::{MAX_SIDE, nal_units, unescape};

pub const NAL_IDR_W_RADL: u8 = 19;
pub const NAL_IDR_N_LP: u8 = 20;
pub const NAL_VPS: u8 = 32;
pub const NAL_SPS: u8 = 33;
pub const NAL_PPS: u8 = 34;
pub const NAL_AUD: u8 = 35;

/// The kind of a NAL unit: the six bits after the first of its two header bytes.
pub fn nal_type(unit: &[u8]) -> u8 {
    unit.first().map_or(0, |b| (b >> 1) & 0x3f)
}

/// The first VPS, SPS and PPS in an access unit, if it carries all three.
pub fn parameter_sets(annex_b: &[u8]) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    let units = nal_units(annex_b);
    let find = |kind| units.iter().find(|u| u.len() > 2 && nal_type(u) == kind).map(|u| u.to_vec());
    Some((find(NAL_VPS)?, find(NAL_SPS)?, find(NAL_PPS)?))
}

/// An access unit as an MP4 sample: each NAL unit after its length (4 bytes). Parameter
/// sets and access unit delimiters are left out: the parameter sets go in the `hvcC` box.
pub fn to_sample(annex_b: &[u8]) -> Vec<u8> {
    let mut sample = Vec::with_capacity(annex_b.len() + 16);
    for unit in nal_units(annex_b) {
        if matches!(nal_type(unit), NAL_VPS | NAL_SPS | NAL_PPS | NAL_AUD) {
            continue;
        }
        sample.extend_from_slice(&(unit.len() as u32).to_be_bytes());
        sample.extend_from_slice(unit);
    }
    sample
}

/// What a sequence parameter set says that a file's header repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sps {
    /// The displayed picture (the conformance window applied).
    pub width: u32,
    pub height: u32,
    pub profile_space: u8,
    pub high_tier: bool,
    pub profile_idc: u8,
    pub compatibility: u32,
    pub constraints: [u8; 6],
    pub level_idc: u8,
    pub chroma_format_idc: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub temporal_id_nested: bool,
    /// How many temporal layers the stream has (1 to 7).
    pub temporal_layers: u8,
}

impl Sps {
    /// Reads a sequence parameter set NAL unit (its two header bytes included).
    pub fn parse(nal: &[u8]) -> Result<Self> {
        if nal_type(nal) != NAL_SPS || nal.len() < 15 {
            bail!("damaged HEVC: not a sequence parameter set, or one that is too short");
        }
        let rbsp = unescape(&nal[2..]);
        let mut r = Bits::new(&rbsp, "damaged HEVC: the sequence parameter set");
        r.bits(4)?; // the video parameter set it belongs to
        let sub_layers = r.bits(3)?;
        if sub_layers > 6 {
            bail!("damaged HEVC: a sequence parameter set with too many layers");
        }
        let temporal_id_nested = r.bit()?;
        let profile_space = r.bits(2)? as u8;
        let high_tier = r.bit()?;
        let profile_idc = r.bits(5)? as u8;
        let compatibility = r.bits(32)?;
        let mut constraints = [0u8; 6];
        for byte in &mut constraints {
            *byte = r.bits(8)? as u8;
        }
        let level_idc = r.bits(8)? as u8;
        // Each lower layer may say its own profile and level: skipped.
        let mut present = Vec::new();
        for _ in 0..sub_layers {
            present.push((r.bit()?, r.bit()?));
        }
        if sub_layers > 0 {
            for _ in sub_layers..8 {
                r.bits(2)?;
            }
        }
        for (profile, level) in present {
            if profile {
                r.bits(32)?;
                r.bits(32)?;
                r.bits(24)?;
            }
            if level {
                r.bits(8)?;
            }
        }
        if r.ue()? > 15 {
            bail!("damaged HEVC: a sequence parameter set with a bad id");
        }
        let chroma_format_idc = r.ue()?;
        if chroma_format_idc > 3 {
            bail!("damaged HEVC: a sequence parameter set with a bad color format");
        }
        let separate_planes = chroma_format_idc == 3 && r.bit()?;
        let coded_width = r.ue()?;
        let coded_height = r.ue()?;
        if !(1..=MAX_SIDE).contains(&coded_width) || !(1..=MAX_SIDE).contains(&coded_height) {
            bail!("damaged HEVC: a picture of {coded_width} by {coded_height}");
        }
        let (mut width, mut height) = (coded_width, coded_height);
        if r.bit()? {
            // The window is counted in color samples: two pixels each where color is halved.
            let (unit_x, unit_y) = match (chroma_format_idc, separate_planes) {
                (1, _) => (2, 2),
                (2, _) => (2, 1),
                _ => (1, 1),
            };
            let (left, right, top, bottom) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
            let across = left.checked_add(right).and_then(|v| v.checked_mul(unit_x));
            let down = top.checked_add(bottom).and_then(|v| v.checked_mul(unit_y));
            match (across, down) {
                (Some(across), Some(down)) if across < coded_width && down < coded_height => {
                    width -= across;
                    height -= down;
                }
                _ => bail!("damaged HEVC: a window larger than the picture"),
            }
        }
        let bit_depth_luma_minus8 = r.ue()?;
        let bit_depth_chroma_minus8 = r.ue()?;
        if bit_depth_luma_minus8 > 8 || bit_depth_chroma_minus8 > 8 {
            bail!("damaged HEVC: a sequence parameter set with a bad bit depth");
        }
        Ok(Self {
            width,
            height,
            profile_space,
            high_tier,
            profile_idc,
            compatibility,
            constraints,
            level_idc,
            chroma_format_idc: chroma_format_idc as u8,
            bit_depth_luma_minus8: bit_depth_luma_minus8 as u8,
            bit_depth_chroma_minus8: bit_depth_chroma_minus8 as u8,
            temporal_id_nested,
            temporal_layers: sub_layers as u8 + 1,
        })
    }
}

/// Test helpers for this crate and the ones that use it.
#[doc(hidden)]
pub mod testing {
    /// The parameter sets NVIDIA's encoder wrote for a 1280 by 720 stream (Main profile,
    /// level 4): VPS, SPS, PPS.
    pub const VPS_720: &[u8] = &[
        0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0x97,
        0x02, 0x40,
    ];
    pub const SPS_720: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0xa0, 0x02, 0x80, 0x80,
        0x2e, 0x1f, 0x13, 0x96, 0x5d, 0x29, 0x08, 0x46, 0x45, 0xff, 0x8c, 0x05, 0xa8, 0x08, 0x08, 0x08, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20,
        0x00, 0x00, 0x07, 0x81,
    ];
    pub const PPS_720: &[u8] = &[0x44, 0x01, 0xc0, 0x93, 0x7c, 0x0c, 0xc9];

    /// A keyframe's access unit: the parameter sets and one slice of `slice` bytes.
    pub fn keyframe(slice: usize) -> Vec<u8> {
        let mut data = Vec::new();
        for unit in [VPS_720, SPS_720, PPS_720] {
            data.extend([0, 0, 0, 1]);
            data.extend(unit);
        }
        data.extend([0, 0, 0, 1, 0x26, 0x01]);
        data.extend(std::iter::repeat_n(0xaf, slice));
        data
    }

    /// Another picture's access unit: one slice of `slice` bytes.
    pub fn picture(slice: usize) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 1, 0x02, 0x01];
        data.extend(std::iter::repeat_n(0xd0, slice));
        data
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn an_encoders_sequence_parameter_set_is_read() {
        let sps = Sps::parse(SPS_720).unwrap();
        assert_eq!((sps.width, sps.height), (1280, 720));
        assert_eq!((sps.profile_space, sps.high_tier, sps.profile_idc), (0, false, 1));
        assert_eq!(sps.compatibility, 0x6000_0000);
        assert_eq!(sps.constraints, [0x90, 0, 0, 0, 0, 0]);
        assert_eq!(sps.level_idc, 120);
        assert_eq!((sps.chroma_format_idc, sps.bit_depth_luma_minus8, sps.bit_depth_chroma_minus8), (1, 0, 0));
        assert_eq!((sps.temporal_id_nested, sps.temporal_layers), (true, 1));
    }

    #[test]
    fn parameter_sets_are_found_and_left_out_of_samples() {
        let key = keyframe(40);
        let (vps, sps, pps) = parameter_sets(&key).unwrap();
        assert_eq!((vps.as_slice(), sps.as_slice(), pps.as_slice()), (VPS_720, SPS_720, PPS_720));
        let sample = to_sample(&key);
        assert_eq!(&sample[..4], &42u32.to_be_bytes());
        assert_eq!(nal_type(&sample[4..]), NAL_IDR_W_RADL);
        assert_eq!(sample.len(), 4 + 42);
        assert!(parameter_sets(&picture(10)).is_none());
        // An H.264 keyframe has none of HEVC's.
        let mut h264 = vec![0, 0, 0, 1];
        h264.extend(crate::h264::testing::sps(100, 1280, 720));
        h264.extend([0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65, 0x88]);
        assert!(parameter_sets(&h264).is_none());
        assert!(crate::h264::parameter_sets(&key).is_none());
    }

    #[test]
    fn damaged_sets_are_refused_without_panicking() {
        assert!(Sps::parse(PPS_720).is_err());
        for end in 0..SPS_720.len() {
            let _ = Sps::parse(&SPS_720[..end]);
        }
        for at in 2..SPS_720.len() {
            for bit in 0..8 {
                let mut bent = SPS_720.to_vec();
                bent[at] ^= 1 << bit;
                if let Ok(sps) = Sps::parse(&bent) {
                    assert!(sps.width >= 1 && sps.width <= MAX_SIDE && sps.height >= 1 && sps.height <= MAX_SIDE);
                }
            }
        }
    }
}
