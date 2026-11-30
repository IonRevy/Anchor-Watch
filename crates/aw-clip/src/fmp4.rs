//! An MP4 made of fragments: a short header that describes the tracks, then pieces that
//! each carry a stretch of pictures and sound with the time they belong at.
//!
//! The web view's player takes a video this way a piece at a time (Media Source
//! Extensions), so a clip that is still being converted can start playing with its first
//! piece, and a jump is answered with the piece for that moment. `mp4` writes the other
//! kind, a whole file with its index at the end.
//!
//! One H.264 video track (track 1) and, when the clip has sound, one AAC track (track 2).

/// What the header says of the video track.
pub struct VideoHead<'a> {
    pub sps: &'a [u8],
    pub pps: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// Units of time a second.
    pub timescale: u32,
}

/// What the header says of the audio track.
pub struct AudioHead<'a> {
    pub sample_rate: u32,
    pub channels: u16,
    /// AAC's AudioSpecificConfig.
    pub specific_config: &'a [u8],
    pub bitrate: u32,
    pub timescale: u32,
}

/// One sample of a piece: its bytes, how long it lasts in its track's time, and whether
/// decoding can start at it.
pub struct Piece<'a> {
    pub data: &'a [u8],
    pub duration: u32,
    pub sync: bool,
}

fn bx(b: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let at = b.len();
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(kind);
    body(b);
    let size = (b.len() - at) as u32;
    b[at..at + 4].copy_from_slice(&size.to_be_bytes());
}

fn full(b: &mut Vec<u8>, kind: &[u8; 4], version: u8, flags: u32, body: impl FnOnce(&mut Vec<u8>)) {
    bx(b, kind, |b| {
        b.extend_from_slice(&(u32::from(version) << 24 | flags).to_be_bytes());
        body(b);
    });
}

fn u16_(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_be_bytes());
}

fn u32_(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_be_bytes());
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

fn descriptor(b: &mut Vec<u8>, tag: u8, body: &[u8]) {
    b.push(tag);
    b.push(body.len() as u8);
    b.extend_from_slice(body);
}

/// A track, with the description `entry` writes and no samples of its own: they come in
/// the pieces.
fn trak(b: &mut Vec<u8>, id: u32, timescale: u32, video: Option<(u32, u32)>, entry: impl FnOnce(&mut Vec<u8>)) {
    bx(b, b"trak", |b| {
        full(b, b"tkhd", 0, 3, |b| {
            b.extend_from_slice(&[0; 8]);
            u32_(b, id);
            b.extend_from_slice(&[0; 4 + 4 + 8 + 2 + 2]);
            u16_(b, if video.is_some() { 0 } else { 0x0100 });
            u16_(b, 0);
            MATRIX.iter().for_each(|m| u32_(b, *m));
            let (w, h) = video.unwrap_or((0, 0));
            u32_(b, w << 16);
            u32_(b, h << 16);
        });
        bx(b, b"mdia", |b| {
            full(b, b"mdhd", 0, 0, |b| {
                b.extend_from_slice(&[0; 8]);
                u32_(b, timescale);
                u32_(b, 0);
                u16_(b, 0x55c4); // "und"
                u16_(b, 0);
            });
            full(b, b"hdlr", 0, 0, |b| {
                u32_(b, 0);
                b.extend_from_slice(if video.is_some() { b"vide" } else { b"soun" });
                b.extend_from_slice(&[0; 12]);
                b.extend_from_slice(b"Anchor Watch\0");
            });
            bx(b, b"minf", |b| {
                if video.is_some() {
                    full(b, b"vmhd", 0, 1, |b| b.extend_from_slice(&[0; 8]));
                } else {
                    full(b, b"smhd", 0, 0, |b| b.extend_from_slice(&[0; 4]));
                }
                bx(b, b"dinf", |b| {
                    full(b, b"dref", 0, 0, |b| {
                        u32_(b, 1);
                        full(b, b"url ", 0, 1, |_| {});
                    });
                });
                bx(b, b"stbl", |b| {
                    full(b, b"stsd", 0, 0, |b| {
                        u32_(b, 1);
                        entry(b);
                    });
                    full(b, b"stts", 0, 0, |b| u32_(b, 0));
                    full(b, b"stsc", 0, 0, |b| u32_(b, 0));
                    full(b, b"stsz", 0, 0, |b| b.extend_from_slice(&[0; 8]));
                    full(b, b"stco", 0, 0, |b| u32_(b, 0));
                });
            });
        });
    });
}

/// The header: what a player is given first, once.
pub fn header(video: &VideoHead, audio: Option<&AudioHead>) -> Vec<u8> {
    let mut b = Vec::new();
    bx(&mut b, b"ftyp", |b| {
        b.extend_from_slice(b"isom");
        u32_(b, 0x200);
        for brand in [b"isom", b"iso5", b"iso6", b"avc1", b"mp41"] {
            b.extend_from_slice(brand);
        }
    });
    bx(&mut b, b"moov", |b| {
        full(b, b"mvhd", 0, 0, |b| {
            b.extend_from_slice(&[0; 8]);
            u32_(b, 1000);
            u32_(b, 0);
            u32_(b, 0x0001_0000);
            u16_(b, 0x0100);
            b.extend_from_slice(&[0; 10]);
            MATRIX.iter().for_each(|m| u32_(b, *m));
            b.extend_from_slice(&[0; 24]);
            u32_(b, 3);
        });
        trak(b, 1, video.timescale, Some((video.width, video.height)), |b| {
            bx(b, b"avc1", |b| {
                b.extend_from_slice(&[0; 6]);
                u16_(b, 1);
                b.extend_from_slice(&[0; 16]);
                u16_(b, video.width as u16);
                u16_(b, video.height as u16);
                u32_(b, 0x0048_0000);
                u32_(b, 0x0048_0000);
                u32_(b, 0);
                u16_(b, 1);
                b.extend_from_slice(&[0; 32]);
                u16_(b, 0x0018);
                u16_(b, 0xffff);
                bx(b, b"avcC", |b| {
                    b.push(1);
                    b.extend_from_slice(video.sps.get(1..4).unwrap_or(&[100, 0, 40]));
                    b.push(0xff); // 4-byte NAL lengths
                    b.push(0xe1);
                    u16_(b, video.sps.len() as u16);
                    b.extend_from_slice(video.sps);
                    b.push(1);
                    u16_(b, video.pps.len() as u16);
                    b.extend_from_slice(video.pps);
                    if matches!(video.sps.get(1), Some(100 | 110 | 122 | 144)) {
                        b.extend_from_slice(&[0xfd, 0xf8, 0xf8, 0]);
                    }
                });
            });
        });
        if let Some(a) = audio {
            trak(b, 2, a.timescale, None, |b| {
                bx(b, b"mp4a", |b| {
                    b.extend_from_slice(&[0; 6]);
                    u16_(b, 1);
                    b.extend_from_slice(&[0; 8]);
                    u16_(b, a.channels);
                    u16_(b, 16);
                    u32_(b, 0);
                    u32_(b, a.sample_rate << 16);
                    full(b, b"esds", 0, 0, |b| {
                        let mut decoder_config = vec![0x40, 0x15, 0, 0, 0];
                        decoder_config.extend_from_slice(&a.bitrate.to_be_bytes());
                        decoder_config.extend_from_slice(&a.bitrate.to_be_bytes());
                        descriptor(&mut decoder_config, 0x05, a.specific_config);
                        let mut es = vec![0, 0, 0];
                        descriptor(&mut es, 0x04, &decoder_config);
                        descriptor(&mut es, 0x06, &[0x02]);
                        descriptor(b, 0x03, &es);
                    });
                });
            });
        }
        bx(b, b"mvex", |b| {
            for id in std::iter::once(1).chain(audio.map(|_| 2)) {
                full(b, b"trex", 0, 0, |b| {
                    u32_(b, id);
                    u32_(b, 1);
                    b.extend_from_slice(&[0; 12]);
                });
            }
        });
    });
    b
}

/// One piece: `video` from the moment `video_at` (in the video track's time) and `audio`
/// from `audio_at` (in the audio track's). `number` counts the pieces, from 1.
pub fn piece(number: u32, video: &[Piece], video_at: u64, audio: &[Piece], audio_at: u64) -> Vec<u8> {
    let mut b = Vec::new();
    // Where each track's "its samples start here" has to be filled in, once the size of
    // the box they are counted from is known.
    let mut offsets = Vec::new();
    bx(&mut b, b"moof", |b| {
        full(b, b"mfhd", 0, 0, |b| u32_(b, number));
        for (id, samples, at) in [(1u32, video, video_at), (2, audio, audio_at)] {
            if samples.is_empty() {
                continue;
            }
            bx(b, b"traf", |b| {
                // Offsets are counted from the start of this piece.
                full(b, b"tfhd", 0, 0x02_0000, |b| u32_(b, id));
                full(b, b"tfdt", 1, 0, |b| b.extend_from_slice(&at.to_be_bytes()));
                // Each sample says its own length, size and whether decoding starts at it.
                full(b, b"trun", 0, 0x00_0701, |b| {
                    u32_(b, samples.len() as u32);
                    offsets.push(b.len());
                    u32_(b, 0);
                    for s in samples {
                        u32_(b, s.duration);
                        u32_(b, s.data.len() as u32);
                        u32_(b, if s.sync { 0x0200_0000 } else { 0x0101_0000 });
                    }
                });
            });
        }
    });
    let mut data_at = b.len() as u32 + 8;
    let mut places = offsets.into_iter();
    for samples in [video, audio] {
        if samples.is_empty() {
            continue;
        }
        let place = places.next().expect("one for each track that has samples");
        b[place..place + 4].copy_from_slice(&data_at.to_be_bytes());
        data_at += samples.iter().map(|s| s.data.len() as u32).sum::<u32>();
    }
    bx(&mut b, b"mdat", |b| {
        for s in video.iter().chain(audio) {
            b.extend_from_slice(s.data);
        }
    });
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxes(data: &[u8]) -> Vec<(String, std::ops::Range<usize>)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + 8 <= data.len() {
            let size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            out.push((String::from_utf8_lossy(&data[at + 4..at + 8]).into_owned(), at + 8..at + size));
            at += size;
        }
        assert_eq!(at, data.len(), "the boxes add up to the bytes");
        out
    }

    #[test]
    fn the_header_describes_both_tracks_and_says_pieces_follow() {
        let sps = aw_proto::h264::testing::sps(100, 1280, 720);
        let video = VideoHead { sps: &sps, pps: &[0x68, 0xce, 0x3c, 0x80], width: 1280, height: 720, timescale: 90_000 };
        let audio = AudioHead { sample_rate: 48_000, channels: 2, specific_config: &[0x11, 0x90], bitrate: 160_000, timescale: 48_000 };
        let head = header(&video, Some(&audio));
        let top = boxes(&head);
        assert_eq!(top.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["ftyp", "moov"]);
        let moov = boxes(&head[top[1].1.clone()]);
        assert_eq!(moov.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["mvhd", "trak", "trak", "mvex"]);
        assert!(head.windows(4).any(|w| w == b"avcC") && head.windows(4).any(|w| w == b"esds"));
        // Without sound: one track, one `trex`.
        let alone = header(&video, None);
        assert_eq!(boxes(&alone[boxes(&alone)[1].1.clone()]).len(), 3);
        assert!(!alone.windows(4).any(|w| w == b"mp4a"));
    }

    #[test]
    fn a_piece_says_where_each_tracks_samples_lie() {
        let v = [Piece { data: &[1; 30], duration: 1500, sync: true }, Piece { data: &[2; 20], duration: 1500, sync: false }];
        let a = [Piece { data: &[3; 10], duration: 1024, sync: true }];
        let made = piece(7, &v, 180_000, &a, 96_000);
        let top = boxes(&made);
        assert_eq!(top.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["moof", "mdat"]);
        let mdat = top[1].1.clone();
        assert_eq!(mdat.len(), 60);
        // Each track's samples start where its `trun` says, counted from the piece's start.
        let truns: Vec<usize> = made.windows(4).enumerate().filter(|(_, w)| *w == b"trun").map(|(i, _)| i).collect();
        let offset = |trun: usize| u32::from_be_bytes(made[trun + 12..trun + 16].try_into().unwrap()) as usize;
        assert_eq!(offset(truns[0]), mdat.start);
        assert_eq!(made[offset(truns[0])], 1);
        assert_eq!(offset(truns[1]), mdat.start + 50);
        assert_eq!(made[offset(truns[1])], 3);
        // The times the pieces belong at.
        let tfdt = made.windows(4).position(|w| w == b"tfdt").unwrap();
        assert_eq!(u64::from_be_bytes(made[tfdt + 8..tfdt + 16].try_into().unwrap()), 180_000);
        // A piece with no sound has one track.
        assert_eq!(piece(8, &v, 0, &[], 0).windows(4).filter(|w| *w == b"traf").count(), 1);
    }
}
