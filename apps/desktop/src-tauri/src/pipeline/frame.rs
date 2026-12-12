//! The binary message that carries one encoded video picture or audio packet to the web
//! view, for the Studio's preview and a watched stream's player alike.
//!
//! Layout (little-endian), mirrored in `src/lib/decoder.ts`:
//! | bytes  | field                                                        |
//! |--------|--------------------------------------------------------------|
//! | 0..4   | sequence number (u32), counted per stream                    |
//! | 4      | flags: 1 = keyframe, 2 = repeat of an unchanged screen,      |
//! |        | 4 = preroll (decode only, do not show), 8 = jump (see below) |
//! | 5      | stream: 0 = video, 1.. = audio track (1 = the first track),  |
//! |        | 255 = a batch (see below)                                    |
//! | 6..8   | padding                                                      |
//! | 8..16  | when it was captured, ms since the Unix epoch (f64; NaN if unknown) |
//! | 16..24 | when the message was sent, same clock (f64)                  |
//! | 24..   | H.264 or HEVC Annex B, or one Opus packet                    |
//!
//! A jump marks where Watch playback starts afresh (a seek, or back to live). On video it
//! is a keyframe, and older pictures still waiting to be decoded can go. Each audio
//! track's first packet after it carries it too, and the track restarts its timing there,
//! so the silence while a seek decodes ahead is not counted as a dropout.
//!
//! A batch carries many messages in one, since each message to the web view has a fixed
//! cost and a seek can need hundreds of preroll pictures at once. Its payload is the
//! messages back to back, each after its length (u32).

pub const HEADER_LEN: usize = 24;
pub const FLAG_KEYFRAME: u8 = 1;
pub const FLAG_REPEAT: u8 = 2;
pub const FLAG_PREROLL: u8 = 4;
pub const FLAG_JUMP: u8 = 8;
pub const STREAM_VIDEO: u8 = 0;
pub const STREAM_BATCH: u8 = 255;

/// The stream number for audio track `track` (0-based).
pub fn stream_audio(track: usize) -> u8 {
    1 + track as u8
}

pub fn encode(
    seq: u32,
    flags: u8,
    stream: u8,
    captured_ms: f64,
    sent_ms: f64,
    payload: &[u8],
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(HEADER_LEN + payload.len());
    msg.extend_from_slice(&seq.to_le_bytes());
    msg.extend_from_slice(&[flags, stream, 0, 0]);
    msg.extend_from_slice(&captured_ms.to_le_bytes());
    msg.extend_from_slice(&sent_ms.to_le_bytes());
    msg.extend_from_slice(payload);
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout() {
        let msg = encode(
            7,
            FLAG_KEYFRAME | FLAG_REPEAT,
            stream_audio(1),
            1234.5,
            1240.25,
            &[0, 0, 1, 0x65],
        );
        assert_eq!(msg.len(), HEADER_LEN + 4);
        assert_eq!(u32::from_le_bytes(msg[0..4].try_into().unwrap()), 7);
        assert_eq!(msg[4], 3);
        assert_eq!(msg[5], 2);
        assert_eq!(f64::from_le_bytes(msg[8..16].try_into().unwrap()), 1234.5);
        assert_eq!(f64::from_le_bytes(msg[16..24].try_into().unwrap()), 1240.25);
        assert_eq!(&msg[24..], &[0, 0, 1, 0x65]);
    }
}
