//! Quality presets: the only encoder choice most hosts ever make. The three built-in
//! presets live here; a host who wants something else edits them into a Custom preset,
//! which is saved as an encoder profile (`aw-db`).

use std::borrow::Cow;

use aw_db::EncoderProfile;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub id: Cow<'static, str>,
    pub label: Cow<'static, str>,
    pub description: Cow<'static, str>,
    /// Streams are scaled down to this height; never up.
    pub max_height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

/// A preset's bitrate is for its largest picture at 60 fps. A lower frame rate lowers it
/// (the share picker works that out), and under a preset that goes above 1080p a smaller
/// picture lowers it too ([`bitrate_for`]), so the picture looks as good at every size.
pub const PRESETS: [Preset; 3] = [
    Preset {
        id: Cow::Borrowed("low-latency"),
        label: Cow::Borrowed("Low latency"),
        description: Cow::Borrowed(
            "720p at 60 fps, 3 Mbit/s: light on the network, so frames arrive sooner.",
        ),
        max_height: 720,
        fps: 60,
        bitrate_kbps: 3_000,
    },
    Preset {
        id: Cow::Borrowed("balanced"),
        label: Cow::Borrowed("Balanced"),
        description: Cow::Borrowed("1080p at 60 fps, 8 Mbit/s."),
        max_height: 1080,
        fps: 60,
        bitrate_kbps: 8_000,
    },
    Preset {
        id: Cow::Borrowed("quality"),
        label: Cow::Borrowed("Quality"),
        description: Cow::Borrowed(
            "Your screen's own size, up to 4K, at 60 fps: 18 Mbit/s at 4K, less for a smaller screen. Needs a fast network.",
        ),
        max_height: 2160,
        fps: 60,
        bitrate_kbps: 18_000,
    },
];

pub const DEFAULT_PRESET: &str = "low-latency";

/// The Custom preset's id, and the name of the encoder profile that stores it.
pub const CUSTOM_ID: &str = "custom";
pub const CUSTOM_PROFILE: &str = "Custom";

/// What a Custom preset may ask of the encoder. Wider than the share picker offers, so
/// the picker can offer more without a schema change.
pub const HEIGHTS: std::ops::RangeInclusive<u32> = 240..=4320;
const FPS: std::ops::RangeInclusive<u32> = 5..=240;
const BITRATES_KBPS: std::ops::RangeInclusive<u32> = 500..=100_000;

pub fn find(id: &str) -> Option<Preset> {
    PRESETS.iter().find(|p| p.id == id).cloned()
}

/// A Custom preset from its saved profile.
pub fn custom(profile: &EncoderProfile) -> Preset {
    Preset {
        id: Cow::Borrowed(CUSTOM_ID),
        label: Cow::Borrowed("Custom"),
        description: Cow::Owned(format!(
            "Up to {}p at {} fps, {} Mbit/s. Your own settings.",
            profile.max_height,
            profile.fps,
            mbps(profile.bitrate_kbps)
        )),
        max_height: profile.max_height,
        fps: profile.fps,
        bitrate_kbps: profile.bitrate_kbps,
    }
}

/// Checks custom settings before they are saved, in words for the page.
pub fn check_custom(max_height: u32, fps: u32, bitrate_kbps: u32) -> Result<(), String> {
    if !HEIGHTS.contains(&max_height) {
        return Err(format!(
            "The size must be between {}p and {}p.",
            HEIGHTS.start(),
            HEIGHTS.end()
        ));
    }
    if !FPS.contains(&fps) {
        return Err(format!(
            "The frame rate must be between {} and {} fps.",
            FPS.start(),
            FPS.end()
        ));
    }
    if !BITRATES_KBPS.contains(&bitrate_kbps) {
        return Err(format!(
            "The bitrate must be between {} and {} Mbit/s.",
            mbps(*BITRATES_KBPS.start()),
            mbps(*BITRATES_KBPS.end())
        ));
    }
    Ok(())
}

fn mbps(kbps: u32) -> String {
    let mbps = kbps as f64 / 1000.0;
    if kbps.is_multiple_of(1000) {
        format!("{mbps:.0}")
    } else {
        format!("{mbps:.1}")
    }
}

/// The encoded size for a capture of `width`x`height` under a preset's height limit:
/// scaled down to fit, aspect ratio kept, never scaled up, always even (NV12 needs it).
pub fn fit(width: u32, height: u32, max_height: u32) -> (u32, u32) {
    if height <= max_height {
        return (width & !1, height & !1);
    }
    let scaled_width = (width as u64 * max_height as u64 / height as u64) as u32;
    (scaled_width & !1, max_height & !1)
}

/// The bitrate for a `width`x`height` picture under a preset of `bitrate_kbps` and
/// `max_height`.
///
/// Up to 1080p a preset has one bitrate. A preset that goes higher states the bitrate
/// for its largest picture (16:9 at `max_height`); a smaller picture gets less, by its
/// number of pixels, down to what a 1080p picture gets. The curve is the one on which
/// 18 Mbit/s at 4K is 8 Mbit/s at 1080p (a quarter of the pixels), the Balanced
/// preset's bitrate: bits grow more slowly than pixels for the same look. Rounded to
/// 0.1 Mbit/s, and never under 1 Mbit/s.
pub fn bitrate_for(bitrate_kbps: u32, max_height: u32, width: u32, height: u32) -> u32 {
    const FLOOR_HEIGHT: u32 = 1080;
    if max_height <= FLOOR_HEIGHT {
        return bitrate_kbps;
    }
    let pixels_16_9 = |h: u32| (h as f64 * 16.0 / 9.0) * h as f64;
    let full = pixels_16_9(max_height);
    let pixels = (width as f64 * height as f64).clamp(pixels_16_9(FLOOR_HEIGHT), full);
    // ln(8/18) / ln(1/4)
    const CURVE: f64 = 0.584_962_5;
    let scaled = bitrate_kbps as f64 * (pixels / full).powf(CURVE);
    (((scaled / 100.0).round() as u32) * 100).clamp(1_000.min(bitrate_kbps), bitrate_kbps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_gives_smaller_screens_fewer_bits() {
        let quality = find("quality").unwrap();
        let at = |w, h| bitrate_for(quality.bitrate_kbps, quality.max_height, w, h);
        assert_eq!(at(3840, 2160), 18_000);
        assert_eq!(at(3440, 1440), 13_300);
        assert_eq!(at(2560, 1440), 11_200);
        // 1080p gets what Balanced gives it, and nothing smaller gets less.
        assert_eq!(at(1920, 1080), 8_000);
        assert_eq!(at(1280, 720), 8_000);
        // Nothing gets more than the preset says.
        assert_eq!(at(5120, 2160), 18_000);
    }

    #[test]
    fn presets_up_to_1080p_have_one_bitrate() {
        for id in ["low-latency", "balanced"] {
            let p = find(id).unwrap();
            assert_eq!(
                bitrate_for(p.bitrate_kbps, p.max_height, 1280, 720),
                p.bitrate_kbps
            );
            assert_eq!(
                bitrate_for(p.bitrate_kbps, p.max_height, 640, 360),
                p.bitrate_kbps
            );
        }
    }

    #[test]
    fn scales_down_keeping_aspect() {
        assert_eq!(fit(2560, 1440, 1080), (1920, 1080));
        assert_eq!(fit(3840, 2160, 1440), (2560, 1440));
        assert_eq!(fit(3440, 1440, 1080), (2580, 1080));
    }

    #[test]
    fn never_scales_up() {
        assert_eq!(fit(1366, 1024, 1080), (1366, 1024));
        assert_eq!(fit(1920, 1080, 1440), (1920, 1080));
    }

    #[test]
    fn always_even() {
        assert_eq!(fit(1365, 767, 1080), (1364, 766));
    }

    #[test]
    fn finds_presets_by_id() {
        assert_eq!(find(DEFAULT_PRESET).unwrap().label, "Low latency");
        assert!(find("nope").is_none());
        assert!(find(CUSTOM_ID).is_none(), "Custom comes from the database");
    }

    #[test]
    fn custom_presets_describe_themselves() {
        let preset = custom(&EncoderProfile {
            name: CUSTOM_PROFILE.into(),
            max_height: 720,
            fps: 30,
            bitrate_kbps: 4_500,
        });
        assert_eq!(preset.id, CUSTOM_ID);
        assert_eq!(
            preset.description,
            "Up to 720p at 30 fps, 4.5 Mbit/s. Your own settings."
        );
        assert_eq!(
            (preset.max_height, preset.fps, preset.bitrate_kbps),
            (720, 30, 4_500)
        );
    }

    #[test]
    fn custom_settings_are_checked() {
        assert!(check_custom(1080, 120, 12_000).is_ok());
        assert!(check_custom(100, 60, 6_000).is_err());
        assert!(check_custom(1080, 1_000, 6_000).is_err());
        assert_eq!(
            check_custom(1080, 60, 200).unwrap_err(),
            "The bitrate must be between 0.5 and 100 Mbit/s."
        );
    }
}
