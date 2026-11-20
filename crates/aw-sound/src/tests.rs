use std::collections::HashSet;
use std::f32::consts::TAU;

use opus::Decoder;

use super::*;

fn meta() -> SoundMeta {
    SoundMeta {
        id: "Chris_000".into(),
        age: 7,
        name: "Airhorn".into(),
        icon: "📯".into(),
        gain: 1.5,
        picture: None,
    }
}

const GOOD_TAGS: [&str; 5] = [
    "TITLE=Airhorn",
    "ANCHOR_ID=Chris_000",
    "ANCHOR_AGE=07",
    "ANCHOR_ICON=📯",
    "ANCHOR_GAIN=1.50",
];

/// Interleaved stereo, the same tone on both sides.
fn tone(samples: usize, hz: f32, level: f32) -> Vec<f32> {
    (0..samples * 2)
        .map(|i| level * ((i / 2) as f32 * TAU * hz / 48_000.0).sin())
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}

/// Decodes a bite as a player does: every packet, then the pre-skip dropped and the end
/// trimmed to the last granule.
fn decode(bytes: &[u8]) -> Vec<f32> {
    let stream = parse(bytes).unwrap();
    let mut decoder = Decoder::new(48_000, Channels::Stereo).unwrap();
    let mut pcm = Vec::new();
    let mut buf = vec![0f32; 5760 * 2];
    for packet in &stream.audio {
        let n = decoder.decode_float(packet, &mut buf, false).unwrap();
        pcm.extend_from_slice(&buf[..n * 2]);
    }
    let end = stream.pages.last().unwrap().granule as usize;
    assert!(
        pcm.len() / 2 >= end,
        "the packets decode to fewer samples than the last granule says"
    );
    pcm[usize::from(stream.pre_skip) * 2..end * 2].to_vec()
}

/// Where each page starts and ends, walking the bytes as far as they look like pages.
fn page_spans(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut at = 0;
    while at + 27 <= bytes.len() && &bytes[at..at + 4] == b"OggS" {
        let count = usize::from(bytes[at + 26]);
        let Some(lacing) = bytes.get(at + 27..at + 27 + count) else {
            break;
        };
        let end = at + 27 + count + lacing.iter().map(|&l| usize::from(l)).sum::<usize>();
        if end > bytes.len() {
            break;
        }
        spans.push((at, end));
        at = end;
    }
    spans
}

/// Gives each page the right checksum, so a changed byte gets past the checksum and
/// reaches the parsing behind it.
fn fix_checksums(bytes: &mut [u8]) {
    for (start, end) in page_spans(bytes) {
        let sum = ogg::page_crc(&bytes[start..end]);
        bytes[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
    }
}

/// The same bite with its tags packet swapped for one made of `comments`.
fn with_comments(bytes: &[u8], comments: &[&str]) -> Vec<u8> {
    let comments: Vec<String> = comments.iter().map(|c| c.to_string()).collect();
    rebuild(&parse(bytes).unwrap(), &tags_packet("test", &comments))
}

/// A tags packet with comments that need not be text.
fn raw_tags(vendor_len: u32, count: u32, comments: &[&[u8]]) -> Vec<u8> {
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&vendor_len.to_le_bytes());
    tags.extend_from_slice(&b"test"[..vendor_len.min(4) as usize]);
    tags.extend_from_slice(&count.to_le_bytes());
    for comment in comments {
        tags.extend_from_slice(&(comment.len() as u32).to_le_bytes());
        tags.extend_from_slice(comment);
    }
    tags
}

/// The vendor string and comments of a tags packet.
fn comments(tags: &[u8]) -> (String, Vec<String>) {
    let mut rest = &tags[8..];
    let vendor_len = take_u32(&mut rest).unwrap() as usize;
    let vendor = String::from_utf8(take(&mut rest, vendor_len).unwrap().to_vec()).unwrap();
    let mut list = Vec::new();
    for _ in 0..take_u32(&mut rest).unwrap() {
        let len = take_u32(&mut rest).unwrap() as usize;
        list.push(String::from_utf8(take(&mut rest, len).unwrap().to_vec()).unwrap());
    }
    (vendor, list)
}

/// A small fixed random number generator, so garbled files are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
}

/// A folder in the temp folder that is removed again when the test ends, pass or fail.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let name = format!("aw-sound-test-{}-{}", std::process::id(), random_u32());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_bite_reads_back_with_its_details_and_length() {
    let bytes = encode(&tone(12_345, 440.0, 0.3), &meta()).unwrap();
    let info = read(&bytes).unwrap();
    assert_eq!(info.meta, meta());
    // 12 345 samples are 257.2 ms, rounded up.
    assert_eq!(info.duration_ms, 258);
}

#[test]
fn decoding_gives_back_exactly_as_many_samples() {
    for samples in [1, 959, 960, 961, 12_345, 48_000] {
        let bytes = encode(&tone(samples, 440.0, 0.3), &meta()).unwrap();
        assert_eq!(decode(&bytes).len(), samples * 2, "{samples} samples");
    }
}

#[test]
fn a_1_khz_tone_keeps_its_level() {
    let input = tone(48_000, 1000.0, 0.25);
    let output = decode(&encode(&input, &meta()).unwrap());
    // Leave out the first and last 20 ms, where the codec settles.
    let middle = 960 * 2..input.len() - 960 * 2;
    let db = 20.0 * (rms(&output[middle.clone()]) / rms(&input[middle])).log10();
    assert!(db.abs() < 1.0, "the level changed by {db:.2} dB");
}

#[test]
fn the_pre_skip_lines_the_sound_up_with_the_input() {
    // 100 ms of silence, then a tone. A wrong pre-skip would move it by 312 samples.
    let mut input = vec![0.0; 4800 * 2];
    input.extend(tone(9600, 1000.0, 0.5));
    let output = decode(&encode(&input, &meta()).unwrap());
    let onset = output.chunks(2).position(|s| s[0].abs() > 0.1).unwrap();
    assert!(
        onset.abs_diff(4800) <= 48,
        "the tone starts at sample {onset}, not 4800"
    );
}

#[test]
fn samples_that_are_not_numbers_become_silence() {
    let mut pcm = tone(960, 440.0, 0.3);
    pcm[10] = f32::NAN;
    pcm[11] = f32::INFINITY;
    let output = decode(&encode(&pcm, &meta()).unwrap());
    assert!(output.iter().all(|s| s.is_finite()));
}

#[test]
fn names_and_icons_keep_emoji_and_other_text() {
    let meta = SoundMeta {
        name: "  Ünïcødé 日本語 — 😂🔥 a=b  ".into(),
        icon: "👨‍👩‍👧".into(),
        ..meta()
    };
    let info = read(&encode(&tone(960, 440.0, 0.1), &meta).unwrap()).unwrap();
    assert_eq!(info.meta.name, "Ünïcødé 日本語 — 😂🔥 a=b");
    assert_eq!(info.meta.icon, "👨‍👩‍👧");
}

#[test]
fn the_headers_and_pages_follow_rfc_7845() {
    let bytes = encode(&tone(48_000, 440.0, 0.3), &meta()).unwrap();
    let pages = ogg::pages(&bytes).unwrap();
    let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio).unwrap();
    let lookahead = encoder.get_lookahead().unwrap() as u64;

    // OpusHead alone on the first page: version 1, stereo, the encoder's lookahead as
    // pre-skip, 48 kHz, no output gain, mapping family 0.
    let head = pages[0];
    assert_eq!(
        (head.flags, head.granule, head.lacing),
        (FIRST, 0, &[19][..])
    );
    assert_eq!(&head.data[..8], b"OpusHead");
    assert_eq!(&head.data[8..10], &[1, 2]);
    assert_eq!(
        u64::from(u16::from_le_bytes([head.data[10], head.data[11]])),
        lookahead
    );
    assert_eq!(&head.data[12..16], &48_000u32.to_le_bytes());
    assert_eq!(&head.data[16..], &[0, 0, 0]);

    // OpusTags alone on the second page.
    let tags = pages[1];
    assert_eq!((tags.flags, tags.granule), (0, 0));
    assert!(tags.lacing.last().is_some_and(|&l| l < 255));
    let (vendor, list) = comments(tags.data);
    assert!(vendor.starts_with("libopus"), "vendor {vendor}");
    let mut want: Vec<&str> = GOOD_TAGS.to_vec();
    want.push("ENCODER=Anchor Watch");
    assert_eq!(list, want);

    // Sound pages: each granule counts 960 samples a packet, at most 50 packets a page,
    // and the last packet alone on the last page ends the stream at pre-skip plus the
    // real length.
    for samples in [4_800, 48_000, 100_000] {
        let bytes = encode(&tone(samples, 440.0, 0.3), &meta()).unwrap();
        let pages = ogg::pages(&bytes).unwrap();
        let audio = &pages[2..];
        let mut packets = 0;
        for (i, page) in audio.iter().enumerate() {
            let on_page = page.lacing.iter().filter(|&&l| l < 255).count() as u64;
            assert!((1..=50).contains(&on_page));
            packets += on_page;
            if i + 1 < audio.len() {
                assert_eq!((page.flags, page.granule), (0, packets * 960));
            } else {
                assert_eq!(on_page, 1);
                let end = lookahead + samples as u64;
                assert_eq!((page.flags, page.granule), (LAST, end));
            }
        }
        assert_eq!(packets, (samples as u64 + lookahead).div_ceil(960));
        for (i, page) in pages.iter().enumerate() {
            assert_eq!(page.sequence, i as u32);
            assert_eq!(page.serial, pages[0].serial);
        }
    }
}

#[test]
fn the_checksum_is_oggs_crc_32() {
    // CRC-32/CKSUM's check value without its final xor.
    assert_eq!(ogg::crc(0, b"123456789"), 0x765E_7680 ^ 0xFFFF_FFFF);
}

#[test]
fn every_page_checksum_matches() {
    let bytes = encode(&tone(48_000 * 3, 440.0, 0.3), &meta()).unwrap();
    let spans = page_spans(&bytes);
    assert_eq!(spans.last().unwrap().1, bytes.len());
    assert!(spans.len() > 4);
    for (start, end) in spans {
        let stored = u32::from_le_bytes(bytes[start + 22..start + 26].try_into().unwrap());
        assert_eq!(ogg::page_crc(&bytes[start..end]), stored, "page at {start}");
    }
}

#[test]
fn retagging_keeps_the_sound_byte_for_byte() {
    let before = encode(&tone(30_000, 440.0, 0.3), &meta()).unwrap();
    let new = SoundMeta {
        name: "A much longer name than before 🎺🎺🎺".into(),
        icon: "🎺".into(),
        gain: 0.25,
        ..meta()
    };
    let after = retag(&before, &new).unwrap();
    let info = read(&after).unwrap();
    assert_eq!(info.meta, new);
    assert_eq!(info.duration_ms, read(&before).unwrap().duration_ms);

    let (a, b) = (parse(&before).unwrap(), parse(&after).unwrap());
    assert_eq!(a.audio, b.audio);
    assert_eq!(a.serial, b.serial);
    let (pages_a, pages_b) = (&a.pages[a.audio_from..], &b.pages[b.audio_from..]);
    assert_eq!(pages_a.len(), pages_b.len());
    for (x, y) in pages_a.iter().zip(pages_b) {
        assert_eq!(
            (x.flags, x.granule, x.lacing, x.data),
            (y.flags, y.granule, y.lacing, y.data)
        );
    }
    for (i, page) in b.pages.iter().enumerate() {
        assert_eq!(page.sequence, i as u32);
    }
    // Putting the old tags back gives the old file.
    assert_eq!(retag(&after, &meta()).unwrap(), before);
}

#[test]
fn tags_too_long_for_one_page_still_read_and_pages_stay_in_order() {
    let bytes = encode(&tone(9600, 440.0, 0.3), &meta()).unwrap();
    let padding = format!("PADDING={}", "x".repeat(70_000));
    let mut list = GOOD_TAGS.to_vec();
    list.push(&padding);
    let long = with_comments(&bytes, &list);
    let stream = parse(&long).unwrap();
    // The head, two pages of tags, then the sound.
    assert_eq!(stream.audio_from, 3);
    assert!(stream.pages[2].has(CONTINUED));
    assert_eq!(stream.info.meta, meta());
    assert_eq!(stream.audio, parse(&bytes).unwrap().audio);
    let short = retag(&long, &meta()).unwrap();
    assert_eq!(parse(&short).unwrap().audio_from, 2);
}

#[test]
fn encode_refuses_empty_odd_or_too_long_sound() {
    assert!(encode(&[], &meta()).is_err());
    assert!(encode(&[0.0; 3], &meta()).is_err());
    let too_long = vec![0.0; (MAX_SAMPLES as usize + 1) * 2];
    let error = encode(&too_long, &meta()).unwrap_err();
    assert!(error.to_string().contains("15 seconds"), "{error}");
}

#[test]
fn exactly_15_seconds_is_allowed_and_more_is_refused_on_reading() {
    let bytes = encode(&vec![0.0; MAX_SAMPLES as usize * 2], &meta()).unwrap();
    assert_eq!(read(&bytes).unwrap().duration_ms, MAX_DURATION_MS);
    let longer = write_stream(&vec![0.0; (MAX_SAMPLES as usize + 1) * 2], &meta()).unwrap();
    let error = read(&longer).unwrap_err();
    assert!(error.to_string().contains("15 seconds"), "{error}");
}

#[test]
fn details_that_break_the_rules_are_refused() {
    let bad = [
        SoundMeta {
            name: "   ".into(),
            ..meta()
        },
        SoundMeta {
            name: "x".repeat(41),
            ..meta()
        },
        SoundMeta {
            name: "two\nlines".into(),
            ..meta()
        },
        SoundMeta {
            icon: "😂".repeat(9),
            ..meta()
        },
        SoundMeta {
            icon: "\u{7}".into(),
            ..meta()
        },
        // A right-to-left override and an isolate mark: they turn text around.
        SoundMeta {
            name: "a\u{202E}b".into(),
            ..meta()
        },
        SoundMeta {
            icon: "\u{2067}".into(),
            ..meta()
        },
        SoundMeta {
            gain: 2.01,
            ..meta()
        },
        SoundMeta {
            gain: -0.1,
            ..meta()
        },
        SoundMeta {
            gain: f32::NAN,
            ..meta()
        },
        SoundMeta {
            gain: f32::INFINITY,
            ..meta()
        },
        SoundMeta { age: 100, ..meta() },
        SoundMeta {
            id: "Chris 000".into(),
            ..meta()
        },
    ];
    let pcm = tone(960, 440.0, 0.1);
    let good = encode(&pcm, &meta()).unwrap();
    for meta in bad {
        assert!(meta.check().is_err(), "{meta:?}");
        assert!(encode(&pcm, &meta).is_err(), "{meta:?}");
        assert!(retag(&good, &meta).is_err(), "{meta:?}");
    }
    let edges = [
        SoundMeta {
            name: "é".repeat(40),
            ..meta()
        },
        SoundMeta {
            icon: String::new(),
            ..meta()
        },
        SoundMeta {
            icon: "🏴󠁧󠁢󠁳󠁣󠁴󠁿".into(),
            ..meta()
        },
        SoundMeta {
            gain: 0.0,
            ..meta()
        },
        SoundMeta {
            gain: -0.0,
            ..meta()
        },
        SoundMeta {
            gain: MAX_GAIN,
            ..meta()
        },
        SoundMeta { age: 0, ..meta() },
        SoundMeta { age: 99, ..meta() },
    ];
    for meta in edges {
        let back = read(&encode(&pcm, &meta).unwrap()).unwrap().meta;
        assert_eq!(back, meta);
    }
}

#[test]
fn read_refuses_things_that_are_not_bites() {
    let bytes = encode(&tone(960, 440.0, 0.1), &meta()).unwrap();
    let fixed: [&[u8]; 5] = [
        b"",
        b"OggS",
        b"RIFF\x24\0\0\0WAVEfmt ",
        &[0xFF; 1000],
        &bytes[..27],
    ];
    for case in fixed {
        assert!(read(case).is_err());
    }
    // The same file twice is two streams.
    assert!(read(&[bytes.clone(), bytes.clone()].concat()).is_err());
    // Another codec: the first packet is not OpusHead.
    let mut vorbis = bytes.clone();
    vorbis[28..36].copy_from_slice(b"\x01vorbisX");
    fix_checksums(&mut vorbis);
    assert!(read(&vorbis).is_err());
    // Random bytes, some dressed up with an Ogg start.
    let mut rng = Lcg(7);
    for round in 0..200 {
        let len = rng.next() as usize % 3000;
        let mut junk: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if round % 2 == 0 && len >= 4 {
            junk[..4].copy_from_slice(b"OggS");
        }
        assert!(read(&junk).is_err());
    }
}

#[test]
fn read_refuses_every_cut_short_copy() {
    let bytes = encode(&tone(4800, 440.0, 0.3), &meta()).unwrap();
    for len in 0..bytes.len() {
        assert!(
            read(&bytes[..len]).is_err(),
            "{len} of {} bytes",
            bytes.len()
        );
    }
}

#[test]
fn read_refuses_every_changed_byte() {
    let bytes = encode(&tone(4800, 440.0, 0.3), &meta()).unwrap();
    for at in 0..bytes.len() {
        let mut changed = bytes.clone();
        changed[at] ^= 0x5A;
        assert!(read(&changed).is_err(), "byte {at}");
    }
}

#[test]
fn read_survives_garbled_files_with_good_checksums() {
    let bytes = encode(&tone(4800, 440.0, 0.3), &meta()).unwrap();
    let headers_end = page_spans(&bytes)[1].1;
    let mut rng = Lcg(42);
    let mut refused = 0;
    for _ in 0..3000 {
        let mut garbled = bytes.clone();
        for _ in 0..1 + rng.next() % 4 {
            let range = if rng.next().is_multiple_of(4) {
                garbled.len()
            } else {
                headers_end
            };
            let at = rng.next() as usize % range;
            garbled[at] = rng.next() as u8;
        }
        if rng.next().is_multiple_of(8) {
            garbled.truncate(rng.next() as usize % garbled.len());
        }
        fix_checksums(&mut garbled);
        refused += usize::from(read(&garbled).is_err());
        let _ = retag(&garbled, &meta());
    }
    assert!(
        refused > 1000,
        "only {refused} of 3000 garbled files were refused"
    );
}

#[test]
fn read_refuses_tags_whose_lengths_run_past_the_end() {
    let stream_bytes = encode(&tone(960, 440.0, 0.1), &meta()).unwrap();
    let stream = parse(&stream_bytes).unwrap();
    let id: &[u8] = b"ANCHOR_ID=Chris_000";
    let cases = [
        raw_tags(u32::MAX, 0, &[]),
        raw_tags(4, u32::MAX, &[id]),
        {
            let mut tags = raw_tags(4, 1, &[]);
            tags.extend_from_slice(&u32::MAX.to_le_bytes());
            tags
        },
        b"OpusTags".to_vec(),
        b"OpusTag".to_vec(),
    ];
    for tags in cases {
        assert!(read(&rebuild(&stream, &tags)).is_err());
    }
}

#[test]
fn read_refuses_oversized_files() {
    let error = read(&vec![0; MAX_BYTES + 1]).unwrap_err();
    assert!(error.to_string().contains("512 KB"), "{error}");
    let bytes = encode(&tone(960, 440.0, 0.1), &meta()).unwrap();
    let padding = format!("PADDING={}", "x".repeat(MAX_BYTES));
    let mut list = GOOD_TAGS.to_vec();
    list.push(&padding);
    assert!(read(&with_comments(&bytes, &list)).is_err());
    let mut junk_after = bytes.clone();
    junk_after.extend_from_slice(b"junk");
    assert!(read(&junk_after).is_err());
}

#[test]
fn read_refuses_tags_that_break_the_rules() {
    let bytes = encode(&tone(960, 440.0, 0.1), &meta()).unwrap();
    let swap = |line: &str| -> Vec<String> {
        let key = line.split('=').next().unwrap();
        GOOD_TAGS
            .iter()
            .map(|t| {
                if t.split('=').next() == Some(key) {
                    line
                } else {
                    t
                }
            })
            .map(String::from)
            .collect()
    };
    let long_title = format!("TITLE={}", "x".repeat(41));
    let mut cases: Vec<Vec<String>> = [
        long_title.as_str(),
        "ANCHOR_GAIN=2.50",
        "ANCHOR_GAIN=-1.00",
        "ANCHOR_GAIN=NaN",
        "ANCHOR_GAIN=inf",
        "ANCHOR_GAIN=loud",
        "ANCHOR_GAIN=",
        "ANCHOR_AGE=7",
        "ANCHOR_AGE=100",
        "ANCHOR_AGE=+7",
        "ANCHOR_AGE=",
        "ANCHOR_ID=Chris_00",
        "ANCHOR_ID=Chr is_000",
        "ANCHOR_ID=../../x_000",
        "ANCHOR_ID=",
        "TITLE=",
        "TITLE=   ",
        "ANCHOR_ICON=😂😂😂😂😂😂😂😂😂",
    ]
    .iter()
    .map(|line| swap(line))
    .collect();
    for missing in 0..GOOD_TAGS.len() {
        let mut list: Vec<String> = GOOD_TAGS.iter().map(|t| t.to_string()).collect();
        list.remove(missing);
        cases.push(list);
    }
    let mut twice: Vec<String> = GOOD_TAGS.iter().map(|t| t.to_string()).collect();
    twice.push("anchor_id=Chris_001".into());
    cases.push(twice);
    for list in cases {
        let file = rebuild(&parse(&bytes).unwrap(), &tags_packet("test", &list));
        assert!(read(&file).is_err(), "{list:?}");
    }

    let not_text: [&[u8]; 5] = [
        b"TITLE=Air\xFFhorn",
        b"ANCHOR_ID=Chris_000",
        b"ANCHOR_AGE=07",
        b"ANCHOR_ICON=x",
        b"ANCHOR_GAIN=1.50",
    ];
    let file = rebuild(&parse(&bytes).unwrap(), &raw_tags(4, 5, &not_text));
    assert!(read(&file).is_err());

    // Field names ignore case, and other fields are left alone.
    let lower = with_comments(
        &bytes,
        &[
            "title=Airhorn",
            "Anchor_Id=Chris_000",
            "anchor_age=07",
            "ANCHOR_icon=📯",
            "anchor_gain=1.50",
            "ARTIST=someone",
            "no equals sign",
        ],
    );
    assert_eq!(read(&lower).unwrap().meta, meta());
}

#[test]
fn read_refuses_a_file_that_sets_its_own_loudness() {
    let mut bytes = encode(&tone(960, 440.0, 0.1), &meta()).unwrap();
    // OpusHead starts at byte 28; its output gain, Q7.8 dB, at 16–17. This is +127 dB.
    bytes[28 + 16..28 + 18].copy_from_slice(&0x7F00i16.to_le_bytes());
    fix_checksums(&mut bytes);
    assert!(read(&bytes).is_err());
}

#[test]
fn read_refuses_a_length_that_does_not_match_the_sound() {
    let bytes = encode(&tone(48_000, 440.0, 0.3), &meta()).unwrap();
    let spans = page_spans(&bytes);
    let stream = parse(&bytes).unwrap();
    let end = stream.pages.last().unwrap().granule;
    let decoded = stream.audio.len() as u64 * 960;
    let set_granule = |page: usize, granule: u64| {
        let mut changed = bytes.clone();
        let at = spans[page].0 + 6;
        changed[at..at + 8].copy_from_slice(&granule.to_le_bytes());
        fix_checksums(&mut changed);
        changed
    };
    let last = spans.len() - 1;
    assert!(read(&set_granule(last, end)).is_ok());
    assert!(read(&set_granule(last, decoded)).is_ok());
    // Longer than the packets, trimming a whole packet or more, or no position at all.
    for granule in [
        decoded + 1,
        decoded - 960,
        0,
        u64::from(stream.pre_skip),
        u64::MAX,
    ] {
        assert!(
            read(&set_granule(last, granule)).is_err(),
            "granule {granule}"
        );
    }
    // A page in the middle that does not count its packets.
    assert!(read(&set_granule(2, 960)).is_err());
    // Header pages have no position.
    assert!(read(&set_granule(1, 5)).is_err());
}

#[test]
fn id_prefixes_keep_only_ascii_letters_and_digits() {
    assert_eq!(id_prefix("Chris"), "Chris");
    assert_eq!(id_prefix("Zoë the 3rd!"), "Zothe3rd");
    assert_eq!(id_prefix("xX_Sniper_Xx"), "xXSniperXx");
    assert_eq!(
        id_prefix("ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        "ABCDEFGHIJKLMNOPQRST"
    );
    assert_eq!(id_prefix(""), "User");
    assert_eq!(id_prefix("日本 🎮 !!"), "User");
}

#[test]
fn next_id_takes_the_lowest_free_number() {
    assert_eq!(next_id("Chris", &[]).unwrap(), "Chris_000");
    let taken = ["Chris_000", "Chris_002", "Other_001"];
    assert_eq!(next_id("Chris", &taken).unwrap(), "Chris_001");
    // IDs are file names, and Windows ignores case in those.
    assert_eq!(next_id("Chris", &["chris_000"]).unwrap(), "Chris_001");
    assert_eq!(next_id("!!!", &["User_000"]).unwrap(), "User_001");
    assert!(is_valid_id(
        &next_id("Zoë the 3rd with a very long name", &[]).unwrap()
    ));
}

#[test]
fn next_id_fails_when_all_1000_are_taken() {
    let all: Vec<String> = (0..1000).map(|n| format!("Chris_{n:03}")).collect();
    let taken: Vec<&str> = all.iter().map(String::as_str).collect();
    assert!(next_id("Chris", &taken).is_err());
    assert_eq!(next_id("Chris", &taken[1..]).unwrap(), "Chris_000");
    assert_eq!(next_id("Chris", &taken[..999]).unwrap(), "Chris_999");
}

#[test]
fn valid_ids_look_like_user_name_000() {
    for id in [
        "Chris_000",
        "User_999",
        "a_123",
        "A1b2C3_042",
        "ABCDEFGHIJKLMNOPQRST_000",
    ] {
        assert!(is_valid_id(id), "{id}");
    }
    for id in [
        "",
        "_000",
        "Chris",
        "Chris_",
        "Chris_00",
        "Chris_0000",
        "Chris_00a",
        "Chris-000",
        "Chr is_000",
        "Chr_is_000",
        "ABCDEFGHIJKLMNOPQRSTU_000",
        "Zoë_000",
        "Chris_٠٠٠",
        "Chris_000\n",
        "Chris_000.opus",
        "../x_000",
    ] {
        assert!(!is_valid_id(id), "{id:?}");
    }
}

#[test]
fn new_ages_avoid_the_ages_an_id_had_before() {
    let all_but_42: Vec<u8> = (0..100).filter(|&a| a != 42).collect();
    for _ in 0..50 {
        assert_eq!(new_age(&all_but_42), 42);
    }
    let first_half: Vec<u8> = (0..50).collect();
    for _ in 0..200 {
        assert!((50..100).contains(&new_age(&first_half)));
    }
}

#[test]
fn new_ages_repeat_only_when_all_100_are_used() {
    let all: Vec<u8> = (0..100).collect();
    for _ in 0..200 {
        assert!(new_age(&all) < 100);
    }
    // Numbers over 99 in the history are not ages and do not count.
    let with_junk: Vec<u8> = (0..100).filter(|&a| a != 7).chain([100, 255]).collect();
    assert_eq!(new_age(&with_junk), 7);
}

#[test]
fn new_ages_are_random() {
    let ages: HashSet<u8> = (0..300).map(|_| new_age(&[])).collect();
    assert!(ages.len() > 50, "only {} different ages in 300", ages.len());
    assert!(ages.iter().all(|&a| a < 100));
}

#[test]
fn list_reads_the_bites_in_a_folder_sorted_by_id() {
    let dir = TempDir::new();
    let pcm = tone(960, 440.0, 0.1);
    let second = SoundMeta {
        id: "Chris_001".into(),
        name: "Second".into(),
        ..meta()
    };
    let third = SoundMeta {
        id: "Chris_003".into(),
        ..meta()
    };
    std::fs::write(
        path_for(&dir.0, "Chris_001"),
        encode(&pcm, &second).unwrap(),
    )
    .unwrap();
    std::fs::write(
        path_for(&dir.0, "Chris_000"),
        encode(&pcm, &meta()).unwrap(),
    )
    .unwrap();
    // Skipped: not a bite, the wrong extension, named after another ID, a folder.
    std::fs::write(dir.0.join("Chris_002.opus"), b"not a sound").unwrap();
    std::fs::write(dir.0.join("Chris_003.txt"), encode(&pcm, &third).unwrap()).unwrap();
    std::fs::write(dir.0.join("copy.opus"), encode(&pcm, &meta()).unwrap()).unwrap();
    std::fs::create_dir(dir.0.join("Chris_004.opus")).unwrap();

    let found = list(&dir.0);
    let ids: Vec<&str> = found
        .iter()
        .map(|(_, info)| info.meta.id.as_str())
        .collect();
    assert_eq!(ids, ["Chris_000", "Chris_001"]);
    assert_eq!(found[1].0, path_for(&dir.0, "Chris_001"));
    assert_eq!(found[1].1.meta, second);
    assert!(list(&dir.0.join("missing")).is_empty());
}

#[test]
fn details_serialize_in_camel_case() {
    let info = SoundInfo {
        meta: meta(),
        duration_ms: 1500,
    };
    let json = serde_json::to_value(&info).unwrap();
    let want = serde_json::json!({
        "meta": { "id": "Chris_000", "age": 7, "name": "Airhorn", "icon": "📯", "gain": 1.5 },
        "durationMs": 1500,
    });
    assert_eq!(json, want);
    let back: SoundInfo = serde_json::from_value(json).unwrap();
    assert_eq!(back, info);
}

/// A picture that passes for WebP: the header and some bytes after it.
fn webp(len: usize) -> Vec<u8> {
    let mut picture = b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec();
    picture.extend((0..len).map(|i| (i * 7 % 251) as u8));
    picture
}

#[test]
fn a_picture_travels_in_the_tags_and_survives_retagging() {
    for len in [0, 1, 2, 3, 2000, 40_000] {
        let with = SoundMeta {
            picture: Some(webp(len)),
            ..meta()
        };
        let bytes = encode(&tone(30_000, 440.0, 0.3), &with).unwrap();
        assert_eq!(read(&bytes).unwrap().meta, with, "{len} bytes");
        // Taken away again by a retag without one, and put back by one with.
        let without = retag(&bytes, &meta()).unwrap();
        assert_eq!(read(&without).unwrap().meta.picture, None);
        let back = retag(&without, &with).unwrap();
        assert_eq!(read(&back).unwrap().meta, with);
    }
}

#[test]
fn pictures_that_break_the_rules_are_refused_or_left_out() {
    let too_big = SoundMeta {
        picture: Some(webp(MAX_PICTURE_BYTES)),
        ..meta()
    };
    assert!(too_big.check().is_err());
    let not_webp = SoundMeta {
        picture: Some(b"<svg onload=alert(1)>".to_vec()),
        ..meta()
    };
    assert!(not_webp.check().is_err());
    // Cover art another tool wrote (not a WebP of ours) reads as no picture.
    let bytes = encode(&tone(30_000, 440.0, 0.3), &meta()).unwrap();
    let mut tags = GOOD_TAGS.to_vec();
    tags.push("METADATA_BLOCK_PICTURE=AAAAAwAAAAlpbWFnZS9wbmc=");
    let other = with_comments(&bytes, &tags);
    assert_eq!(read(&other).unwrap().meta.picture, None);
}
