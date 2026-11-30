//! What the app needs from H.264 wherever it meets it: NAL units out of Annex B, the
//! length-prefixed form MP4 and FLV use, and what a sequence parameter set says (the
//! picture size, the color format, how the colors are meant).
//!
//! The bytes may come from another PC or a camera, so every read is checked and every
//! number bounded: a damaged or hostile stream gives an error, never a panic.

use anyhow::{Result, bail};

use crate::bits::Bits;

pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
pub const NAL_AUD: u8 = 9;
pub const NAL_IDR: u8 = 5;

/// The widest and tallest picture a sequence parameter set may describe (8K). A size
/// past this is a damaged or made-up parameter set, not a stream anyone could play.
pub const MAX_SIDE: u32 = 8192;

/// Where one NAL unit sits in Annex B data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NalSpan {
    /// Where its start code begins.
    pub at: usize,
    /// Where the unit itself begins, after the start code.
    pub body: usize,
    /// Where it ends: the next start code, or the end of the data.
    pub end: usize,
    /// Its type, from its first byte.
    pub kind: u8,
}

/// The NAL units in Annex B data, in order, found one at a time: asking for the first
/// reads no further than the second start code.
pub fn nal_spans(annex_b: &[u8]) -> impl Iterator<Item = NalSpan> + '_ {
    let mut next = start_code(annex_b, 0);
    std::iter::from_fn(move || {
        loop {
            let (at, body) = next?;
            next = start_code(annex_b, body);
            let end = next.map_or(annex_b.len(), |(at, _)| at);
            if body < end {
                return Some(NalSpan {
                    at,
                    body,
                    end,
                    kind: annex_b[body] & 0x1f,
                });
            }
        }
    })
}

/// The first start code at or after `from`: where it begins (a four-byte one begins one
/// zero earlier) and where the unit after it begins.
fn start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let i = from + data.get(from..)?.windows(3).position(|w| w == [0, 0, 1])?;
    let at = if i > from && data[i - 1] == 0 {
        i - 1
    } else {
        i
    };
    Some((at, i + 3))
}

/// The NAL units in an Annex B access unit, without start codes.
pub fn nal_units(annex_b: &[u8]) -> Vec<&[u8]> {
    nal_spans(annex_b)
        .filter_map(|span| {
            // Zeros before the next start code, or at the end, are padding.
            let unit = &annex_b[span.body..span.end];
            let len = unit.iter().rposition(|&b| b != 0)? + 1;
            Some(&unit[..len])
        })
        .collect()
}

pub fn nal_type(unit: &[u8]) -> u8 {
    unit.first().map_or(0, |b| b & 0x1f)
}

/// An access unit as an MP4 sample or FLV video tag: each NAL unit after its length (4
/// bytes). Parameter sets and access unit delimiters are left out: parameter sets go in
/// the `avcC` box (MP4) or the sequence header (FLV).
pub fn to_sample(annex_b: &[u8]) -> Vec<u8> {
    let mut sample = Vec::with_capacity(annex_b.len() + 16);
    for unit in nal_units(annex_b) {
        if matches!(nal_type(unit), NAL_SPS | NAL_PPS | NAL_AUD) {
            continue;
        }
        sample.extend_from_slice(&(unit.len() as u32).to_be_bytes());
        sample.extend_from_slice(unit);
    }
    sample
}

/// The first SPS and PPS in an access unit, if it carries both.
pub fn parameter_sets(annex_b: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let units = nal_units(annex_b);
    let sps = units.iter().find(|u| nal_type(u) == NAL_SPS)?;
    let pps = units.iter().find(|u| nal_type(u) == NAL_PPS)?;
    Some((sps.to_vec(), pps.to_vec()))
}

/// The displayed picture size from a sequence parameter set (cropping applied).
pub fn picture_size(sps: &[u8]) -> Result<(u32, u32)> {
    Sps::parse(sps).map(|sps| (sps.width, sps.height))
}

/// How the colors of a stream are meant, from its VUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color {
    /// BT.709 (true) or BT.601 (false); None when the stream does not say.
    pub bt709: Option<bool>,
    /// Full range (0-255) rather than the usual limited range (16-235).
    pub full_range: bool,
}

impl Color {
    /// BT.709 or BT.601 for a picture this tall: what the stream says, else what players
    /// guess (HD is BT.709).
    pub fn is_bt709(&self, height: u32) -> bool {
        self.bt709.unwrap_or(height >= 720)
    }
}

/// What a sequence parameter set says about its pictures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sps {
    pub profile_idc: u32,
    /// The displayed size, cropping applied.
    pub width: u32,
    pub height: u32,
    /// 0 monochrome, 1 4:2:0, 2 4:2:2, 3 4:4:4.
    pub chroma_format_idc: u32,
    pub bit_depth: u32,
    pub color: Color,
}

impl Sps {
    /// Reads a sequence parameter set NAL unit (header byte included). Every number in
    /// it is checked before it is used: a size past [`MAX_SIDE`], a crop wider than the
    /// picture, or a field out of its range is an error, never a wrapped-around size.
    pub fn parse(nal: &[u8]) -> Result<Self> {
        if nal_type(nal) != NAL_SPS || nal.len() < 4 {
            bail!("damaged H.264: not a sequence parameter set, or one that is too short");
        }
        let rbsp = unescape(&nal[1..]);
        let mut r = Bits::new(&rbsp, "damaged H.264: the sequence parameter set");
        let profile_idc = r.bits(8)?;
        r.bits(16)?; // constraint flags, level_idc
        if r.ue()? > 31 {
            bail!("damaged H.264: a sequence parameter set with a bad id");
        }
        let mut chroma_format_idc = 1;
        let mut separate_color_plane = false;
        let mut bit_depth = 8;
        if matches!(
            profile_idc,
            100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
        ) {
            chroma_format_idc = r.ue()?;
            if chroma_format_idc > 3 {
                bail!("damaged H.264: a sequence parameter set with a bad color format");
            }
            if chroma_format_idc == 3 {
                separate_color_plane = r.bit()?;
            }
            let luma = r.ue()?;
            let chroma = r.ue()?;
            if luma > 6 || chroma > 6 {
                bail!("damaged H.264: a sequence parameter set with a bad bit depth");
            }
            bit_depth = 8 + luma.max(chroma);
            r.bit()?; // qpprime_y_zero_transform_bypass_flag
            if r.bit()? {
                // seq_scaling_matrix_present_flag: skip the scaling lists.
                let lists = if chroma_format_idc == 3 { 12 } else { 8 };
                for i in 0..lists {
                    if r.bit()? {
                        skip_scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        if r.ue()? > 12 {
            bail!("damaged H.264: a sequence parameter set with a bad frame number size");
        }
        match r.ue()? {
            0 => {
                if r.ue()? > 12 {
                    bail!("damaged H.264: a sequence parameter set with a bad picture order");
                }
            }
            1 => {
                r.bit()?; // delta_pic_order_always_zero_flag
                r.se()?; // offset_for_non_ref_pic
                r.se()?; // offset_for_top_to_bottom_field
                let cycle = r.ue()?;
                if cycle > 255 {
                    bail!("damaged H.264: a sequence parameter set with a bad picture order");
                }
                for _ in 0..cycle {
                    r.se()?;
                }
            }
            2 => {}
            _ => bail!("damaged H.264: a sequence parameter set with a bad picture order"),
        }
        r.ue()?; // max_num_ref_frames
        r.bit()?; // gaps_in_frame_num_value_allowed_flag
        let width_mbs = r.ue()? as u64 + 1;
        let height_map_units = r.ue()? as u64 + 1;
        let frame_mbs_only = r.bit()?;
        if !frame_mbs_only {
            r.bit()?; // mb_adaptive_frame_field_flag
        }
        r.bit()?; // direct_8x8_inference_flag
        let mut crop = [0u64; 4]; // left, right, top, bottom
        if r.bit()? {
            for c in &mut crop {
                *c = r.ue()? as u64;
            }
        }
        let field_factor = if frame_mbs_only { 1 } else { 2 };
        let chroma_array_type = if separate_color_plane {
            0
        } else {
            chroma_format_idc
        };
        let (crop_x, crop_y) = match chroma_array_type {
            1 => (2, 2 * field_factor),
            2 => (2, field_factor),
            _ => (1, field_factor),
        };
        // Every term is at most 2^32 before multiplying, so u64 cannot overflow.
        let coded_w = width_mbs * 16;
        let coded_h = field_factor * height_map_units * 16;
        let crop_w = crop_x * (crop[0] + crop[1]);
        let crop_h = crop_y * (crop[2] + crop[3]);
        if crop_w >= coded_w || crop_h >= coded_h {
            bail!("damaged H.264: a sequence parameter set that crops away the whole picture");
        }
        let (width, height) = (coded_w - crop_w, coded_h - crop_h);
        if coded_w > MAX_SIDE as u64 || coded_h > MAX_SIDE as u64 {
            bail!("this H.264 is {width}x{height}, larger than the {MAX_SIDE}x{MAX_SIDE} accepted");
        }
        let color = if r.bit()? {
            // A VUI that cannot be read is treated as missing: some encoders cut it short.
            vui_color(&mut r).unwrap_or_default()
        } else {
            Color::default()
        };
        Ok(Self {
            profile_idc,
            width: width as u32,
            height: height as u32,
            chroma_format_idc,
            bit_depth,
            color,
        })
    }
}

/// The color description in a VUI; the rest of it is skipped.
fn vui_color(r: &mut Bits) -> Result<Color> {
    let mut color = Color::default();
    if r.bit()? {
        // aspect_ratio_info_present_flag
        if r.bits(8)? == 255 {
            r.bits(32)?; // sar_width, sar_height
        }
    }
    if r.bit()? {
        r.bit()?; // overscan_appropriate_flag
    }
    if r.bit()? {
        // video_signal_type_present_flag
        r.bits(3)?; // video_format
        color.full_range = r.bit()?;
        if r.bit()? {
            r.bits(16)?; // color_primaries, transfer_characteristics
            color.bt709 = match r.bits(8)? {
                // BT.709, and BT.2020 (rare in 8-bit; BT.709 is the closer of the two).
                1 | 9 | 10 => Some(true),
                // BT.601 (625 and 525 lines), SMPTE 240M.
                5..=7 => Some(false),
                _ => None,
            };
        }
    }
    Ok(color)
}

fn skip_scaling_list(r: &mut Bits, size: usize) -> Result<()> {
    let (mut last, mut next) = (8i64, 8i64);
    for _ in 0..size {
        if next != 0 {
            let delta = r.se()?;
            if !(-128..=127).contains(&delta) {
                bail!("damaged H.264: a sequence parameter set with a bad scaling list");
            }
            next = (last + delta + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Ok(())
}

/// Removes emulation prevention bytes (the 3 in 00 00 03).
pub(crate) fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Test helpers for this crate and the ones that use it.
#[doc(hidden)]
pub mod testing {
    /// Writes the bits of a sequence parameter set.
    #[derive(Default)]
    struct Writer {
        bits: Vec<bool>,
    }

    impl Writer {
        fn bits(&mut self, value: u32, n: u32) {
            for i in (0..n).rev() {
                self.bits.push(value >> i & 1 == 1);
            }
        }

        fn ue(&mut self, value: u32) {
            let v = value as u64 + 1;
            let len = 64 - v.leading_zeros();
            self.bits(0, len - 1);
            self.bits(v as u32, len);
        }

        fn bytes(mut self) -> Vec<u8> {
            self.bits.push(true); // rbsp_stop_one_bit
            while !self.bits.len().is_multiple_of(8) {
                self.bits.push(false);
            }
            self.bits
                .chunks(8)
                .map(|c| c.iter().fold(0u8, |b, &bit| b << 1 | bit as u8))
                .collect()
        }
    }

    /// A progressive 4:2:0 SPS for `width` x `height` (cropped from whole macroblocks).
    pub fn sps(profile_idc: u32, width: u32, height: u32) -> Vec<u8> {
        let mbs_w = width.div_ceil(16);
        let mbs_h = height.div_ceil(16);
        let (crop_r, crop_b) = ((mbs_w * 16 - width) / 2, (mbs_h * 16 - height) / 2);
        let crop = (crop_r > 0 || crop_b > 0).then_some([0, crop_r, 0, crop_b]);
        sps_fields(profile_idc, 1, 2, mbs_w - 1, mbs_h - 1, crop)
    }

    /// A progressive SPS with the given raw fields, for testing what a damaged or
    /// made-up one does: `chroma_format_idc` (written for profile 100 only), the picture
    /// order type, the size in macroblocks minus one, and the crop (left, right, top,
    /// bottom) if any.
    pub fn sps_fields(
        profile_idc: u32,
        chroma_format_idc: u32,
        poc_type: u32,
        mbs_w_minus1: u32,
        mbs_h_minus1: u32,
        crop: Option<[u32; 4]>,
    ) -> Vec<u8> {
        let mut w = Writer::default();
        w.bits(profile_idc, 8);
        w.bits(0, 8); // constraint flags
        w.bits(42, 8); // level 4.2
        w.ue(0); // sps id
        if profile_idc == 100 {
            w.ue(chroma_format_idc);
            if chroma_format_idc == 3 {
                w.bits(0, 1); // separate_color_plane_flag
            }
            w.ue(0);
            w.ue(0);
            w.bits(0, 1);
            w.bits(0, 1); // no scaling matrix
        }
        w.ue(0); // log2_max_frame_num_minus4
        w.ue(poc_type);
        if poc_type == 0 {
            w.ue(0); // log2_max_pic_order_cnt_lsb_minus4
        }
        w.ue(1); // max_num_ref_frames
        w.bits(0, 1);
        w.ue(mbs_w_minus1);
        w.ue(mbs_h_minus1);
        w.bits(1, 1); // frame_mbs_only
        w.bits(1, 1); // direct_8x8_inference
        match crop {
            Some(c) => {
                w.bits(1, 1);
                for v in c {
                    w.ue(v);
                }
            }
            None => w.bits(0, 1),
        }
        w.bits(0, 1); // no VUI
        let mut nal = vec![0x67];
        nal.extend(w.bytes());
        nal
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{sps, sps_fields};
    use super::*;

    #[test]
    fn picture_sizes_come_from_the_sps() {
        assert_eq!(picture_size(&sps(100, 1920, 1080)).unwrap(), (1920, 1080));
        assert_eq!(picture_size(&sps(100, 2560, 1440)).unwrap(), (2560, 1440));
        assert_eq!(picture_size(&sps(66, 1280, 720)).unwrap(), (1280, 720));
        assert_eq!(picture_size(&sps(100, 2580, 1080)).unwrap(), (2580, 1080));
        assert!(picture_size(&[0x68, 1, 2, 3]).is_err());
        // The other picture order types and color formats read the same size.
        assert_eq!(
            picture_size(&sps_fields(100, 1, 0, 119, 67, None)).unwrap(),
            (1920, 1088)
        );
        assert_eq!(
            picture_size(&sps_fields(100, 3, 2, 119, 67, None)).unwrap(),
            (1920, 1088)
        );
    }

    /// A parameter set from another PC or a camera may say anything: sizes that would
    /// wrap around, crops wider than the picture, fields out of range. Each is an error,
    /// never a panic or an absurd size.
    #[test]
    fn hostile_sizes_are_refused_without_panicking() {
        let huge = u32::MAX - 1;
        // 2^28 macroblocks wide: times 16 wraps a 32-bit number to 0.
        assert!(picture_size(&sps_fields(66, 1, 2, 1 << 28, 67, None)).is_err());
        assert!(picture_size(&sps_fields(66, 1, 2, huge, huge, None)).is_err());
        // Just past 8K is refused; 8K itself is not.
        assert!(picture_size(&sps_fields(66, 1, 2, 512, 269, None)).is_err());
        assert_eq!(
            picture_size(&sps_fields(66, 1, 2, 511, 269, None)).unwrap(),
            (8192, 4320)
        );
        // A crop wider than the picture (which would wrap below zero).
        assert!(picture_size(&sps_fields(66, 1, 2, 119, 67, Some([0, 960, 0, 0]))).is_err());
        assert!(picture_size(&sps_fields(66, 1, 2, 119, 67, Some([huge, huge, 0, 0]))).is_err());
        assert!(picture_size(&sps_fields(66, 1, 2, 119, 67, Some([0, 0, huge, 1]))).is_err());
        // A crop that leaves one pixel is still a picture.
        assert_eq!(
            picture_size(&sps_fields(66, 1, 2, 0, 0, Some([0, 7, 0, 7]))).unwrap(),
            (2, 2)
        );
        // Fields out of their range.
        assert!(picture_size(&sps_fields(100, 4, 2, 119, 67, None)).is_err());
        assert!(picture_size(&sps_fields(66, 1, 3, 119, 67, None)).is_err());
        // Random bytes never panic.
        let mut seed: u32 = 7;
        for _ in 0..2000 {
            let mut bytes = vec![0x67];
            for _ in 0..24 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                bytes.push((seed >> 16) as u8);
            }
            if let Ok((w, h)) = picture_size(&bytes) {
                assert!(
                    w >= 1 && h >= 1 && w <= MAX_SIDE && h <= MAX_SIDE,
                    "{w}x{h}"
                );
            }
        }
    }

    #[test]
    fn the_color_format_and_depth_come_from_the_sps() {
        for (profile, w, h) in [(100, 1920, 1080), (66, 1280, 720), (100, 2580, 1080)] {
            let parsed = Sps::parse(&sps(profile, w, h)).unwrap();
            assert_eq!((parsed.width, parsed.height), (w, h));
            assert_eq!((parsed.chroma_format_idc, parsed.bit_depth), (1, 8));
            assert_eq!(parsed.color, Color::default());
        }
    }

    #[test]
    fn a_truncated_sps_is_refused_without_panicking() {
        let full = sps(100, 1920, 1080);
        for len in 0..full.len() - 1 {
            let mut cut = full[..len].to_vec();
            if cut.is_empty() {
                cut.push(0x67);
            }
            assert!(Sps::parse(&cut).is_err(), "{len} bytes parsed");
        }
    }

    #[test]
    fn hostile_bit_patterns_are_refused_without_panicking() {
        // All ones after the header: every number zero, every flag set, scaling lists
        // that run past the end.
        assert!(Sps::parse(&[0x67, 0x64, 0x00, 0x2a, 0xff, 0xff, 0xff, 0xff]).is_err());
        // Long runs of zeros: numbers past 2^31 or the end of the data.
        let mut zeros = vec![0x67, 0x42, 0x00, 0x2a];
        zeros.extend([0x80, 0, 0, 0, 0, 0, 0, 0, 0x01, 0xff, 0xff]);
        assert!(Sps::parse(&zeros).is_err());
        // Every byte pattern of a short SPS: none may panic.
        for a in 0..=255u8 {
            for b in (0..=255u8).step_by(7) {
                let _ = Sps::parse(&[0x67, 0x64, 0x00, 0x2a, a, b, a ^ b, 0x80]);
                let _ = Sps::parse(&[0x67, 0x42, 0x00, 0x1e, a, b, !a, b]);
            }
        }
    }

    #[test]
    fn hd_without_a_color_description_is_taken_as_bt709() {
        let unknown = Color::default();
        assert!(unknown.is_bt709(1080));
        assert!(!unknown.is_bt709(480));
        let said = Color {
            bt709: Some(false),
            full_range: false,
        };
        assert!(!said.is_bt709(1080));
    }

    #[test]
    fn nal_units_are_found_one_at_a_time_with_their_start_codes() {
        // A four-byte start code, a three-byte one, an empty unit, then the last.
        let data = [
            0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0, 0, 0, 1, 0x65, 2,
        ];
        let spans: Vec<NalSpan> = nal_spans(&data).collect();
        assert_eq!(
            spans
                .iter()
                .map(|s| (s.at, s.body, s.end, s.kind))
                .collect::<Vec<_>>(),
            [(0, 4, 6, 9), (6, 9, 11, 7), (14, 18, 20, 5)]
        );
        // The spans cover the data they came from, start codes included.
        assert_eq!(&data[spans[1].at..spans[1].end], [0, 0, 1, 0x67, 1]);
        assert_eq!(nal_spans(&data).next().map(|s| s.kind), Some(NAL_AUD));
        assert_eq!(nal_spans(&[1, 2, 3, 0, 0]).next(), None);
        assert_eq!(nal_spans(&[0, 0, 1]).next(), None);
        // Padding zeros are not part of a unit.
        assert_eq!(
            nal_units(&[0, 0, 1, 0x41, 7, 0, 0, 0, 0, 1, 0x41, 8, 0]),
            [[0x41, 7], [0x41, 8]]
        );
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(
            unescape(&[0, 0, 3, 1, 0, 0, 3, 0, 5]),
            [0, 0, 1, 0, 0, 0, 5]
        );
    }

    #[test]
    fn access_units_become_length_prefixed_samples() {
        let sps = sps(100, 1920, 1080);
        let mut au = vec![0, 0, 0, 1, 0x09, 0xf0]; // access unit delimiter
        au.extend([0, 0, 0, 1]);
        au.extend(&sps);
        au.extend([0, 0, 1, 0x68, 0xce, 0x3c, 0x80]); // PPS
        au.extend([0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00, 0x00, 0x03, 0x01]); // IDR slice
        let units = nal_units(&au);
        assert_eq!(
            units.iter().map(|u| nal_type(u)).collect::<Vec<_>>(),
            [9, 7, 8, 5]
        );
        let (s, p) = parameter_sets(&au).unwrap();
        assert_eq!((s, p), (sps.clone(), vec![0x68, 0xce, 0x3c, 0x80]));
        let sample = to_sample(&au);
        assert_eq!(&sample[..4], &7u32.to_be_bytes());
        assert_eq!(&sample[4..], &[0x65, 0x88, 0x84, 0x00, 0x00, 0x03, 0x01]);
    }
}
