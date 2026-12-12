//! Receiving with synthetic senders: the crate's own RTMP and SRT outputs as
//! senders, transport streams from `TsMuxer` (and one written by hand with other packet
//! IDs and B-frame times), small fake web servers for an MJPEG camera, a TS camera and a
//! GoPro's control.

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::demux::TsDemux;
use super::*;
use crate::host::{AudioFrame, VideoFrame};
use crate::output::{Output, OutputConfig, OutputState};
use crate::rtmp::RtmpConfig;
use crate::srt::SrtConfig;
use crate::ts::{AUDIO_PID, TsMuxer, VIDEO_PID};

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn until(limit: Duration, test: impl Fn() -> bool) -> Option<Duration> {
    let started = Instant::now();
    while started.elapsed() < limit {
        if test() {
            return Some(started.elapsed());
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

fn keyframe(width: u32, height: u32) -> Vec<u8> {
    let mut f = vec![0, 0, 0, 1];
    f.extend(aw_proto::h264::testing::sps(100, width, height));
    f.extend([0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80]);
    f.extend([0, 0, 0, 1, 0x65]);
    f.extend((0..20_000).map(|i| (i % 200 + 16) as u8));
    f
}

fn delta(n: u32) -> Vec<u8> {
    let mut f = vec![0, 0, 0, 1, 0x41];
    f.extend((0..2_000).map(|i| ((i + n) % 200 + 16) as u8));
    f
}

/// Feeds an output as the pipelines would (50 pictures a second, a sound frame with
/// each) until dropped.
struct Feeder {
    going: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Feeder {
    fn start(output: Arc<Output>, keyframe_wanted: Arc<AtomicBool>) -> Self {
        let going = Arc::new(AtomicBool::new(true));
        let thread = {
            let going = going.clone();
            thread::spawn(move || {
                let mut n = 0u32;
                while going.load(Ordering::Relaxed) {
                    let key = keyframe_wanted.swap(false, Ordering::Relaxed);
                    output.video(VideoFrame {
                        data: if key { keyframe(1280, 720) } else { delta(n) },
                        keyframe: key,
                        captured: Some(SystemTime::now()),
                    });
                    output.audio(AudioFrame {
                        data: vec![0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c],
                        rtp_time: n as u64 * 960,
                        captured: Some(SystemTime::now()),
                    });
                    n += 1;
                    thread::sleep(Duration::from_millis(20));
                }
            })
        };
        Self {
            going,
            thread: Some(thread),
        }
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        self.going.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn failed_reason(output: &Output) -> Option<String> {
    match output.status().state {
        OutputState::Failed { reason } => Some(reason),
        _ => None,
    }
}

#[test]
fn keys_are_found_however_senders_wrap_them() {
    let keys = Keys::default();
    let feed = Feed::new();
    let key = new_key();
    assert_eq!(key.len(), 20);
    assert_ne!(key, new_key());
    keys.add(&key, feed.clone(), None);
    for presented in [
        key.clone(),
        format!("{key}?bandwidth=6000"),
        format!("live/{key}"),
        format!("publish:{key}"),
        format!("#!::r={key},m=publish"),
    ] {
        let found = keys.find(&presented).expect(&presented);
        assert!(Arc::ptr_eq(&found.feed, &feed));
    }
    assert!(keys.find("").is_none());
    assert!(keys.find(&key[..19]).is_none());
    assert!(keys.find("publish:somethingelse").is_none());
    keys.remove(&key);
    assert!(keys.find(&key).is_none() && keys.0.lock().unwrap().by_key.is_empty());
    // A source that asks for no key takes whatever is presented, but not a known key's sender.
    let open = Feed::new();
    keys.add(&key, feed.clone(), None);
    keys.add_open(open.clone(), None);
    assert!(Arc::ptr_eq(&keys.find("").unwrap().feed, &open));
    assert!(Arc::ptr_eq(&keys.find("live/anything").unwrap().feed, &open));
    assert!(Arc::ptr_eq(&keys.find(&key).unwrap().feed, &feed));
    keys.remove_open(&open);
    assert!(keys.find("").is_none());
}

#[test]
fn a_new_subscriber_starts_at_the_latest_keyframe() {
    let feed = Feed::new();
    let unit = |data: Vec<u8>, t: i64, key: bool| Media::H264 {
        data: data.into(),
        time_us: t,
        keyframe: key,
    };
    // Pictures before any keyframe are no use to a decoder starting now.
    feed.push(unit(delta(0), 0, false));
    assert!(feed.keyframe().is_none());
    feed.push(unit(keyframe(640, 360), 20_000, true));
    for n in 1..8 {
        feed.push(unit(delta(n), 20_000 + n as i64 * 20_000, false));
    }
    let mut sub = feed.subscribe(Want::Video);
    let mut sound = feed.subscribe(Want::Audio);
    let got = sub.drain();
    assert_eq!(got.len(), 8);
    assert!(matches!(&got[0], Media::H264 { keyframe: true, .. }));
    feed.push(Media::Aac {
        data: vec![1, 2].into(),
        time_us: 0,
        config: AacConfig::Adts,
    });
    assert_eq!(sub.drain().len(), 0, "sound goes to sound subscribers");
    assert_eq!(sound.drain().len(), 1);
    feed.push(unit(keyframe(1280, 720), 180_000, true));
    assert_eq!(feed.subscribe(Want::Video).drain().len(), 1);
    let status = feed.status();
    assert_eq!(status.state, FeedState::Receiving);
    let video = status.video.unwrap();
    assert_eq!((video.width, video.height, video.fps), (1280, 720, 50));
    assert!(status.has_audio);
    assert_eq!(
        (status.video_units, status.keyframes, status.audio_units),
        (10, 2, 1)
    );
    // A failure shows until the next sender connects.
    feed.fail("the picture is HEVC");
    assert_eq!(feed.status().state, FeedState::Failed);
    let s = feed.begin("10.0.0.2:5000");
    assert_eq!(feed.status().state, FeedState::Receiving);
    let newer = feed.begin("10.0.0.2:5001");
    assert!(!feed.is_current(s) && feed.is_current(newer));
    feed.end(s, Some("old".into()));
    assert_eq!(
        feed.status().from.as_deref(),
        Some("10.0.0.2:5001"),
        "an old session ending changes nothing"
    );
}

#[test]
fn jpeg_sizes_are_read_from_the_frame_header() {
    assert_eq!(jpeg_size(&jpeg(640, 480, 0)), Some((640, 480)));
    assert_eq!(jpeg_size(&[0xff, 0xd8, 0xff]), None);
    assert_eq!(jpeg_size(b"not a jpeg"), None);
}

/// A JPEG's markers (not a decodable picture): an APP0 segment, then a baseline frame
/// header saying the size.
fn jpeg(width: u16, height: u16, n: u8) -> Vec<u8> {
    let mut j = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, n, n];
    j.extend([0xff, 0xc0, 0, 17, 8]);
    j.extend(height.to_be_bytes());
    j.extend(width.to_be_bytes());
    j.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    j.extend([0xff, 0xd9]);
    j
}

/// The sender: the crate's RTMP output publishes with the source's key.
#[test]
fn rtmp_publishers_are_taken_by_their_key() {
    let keys = Keys::default();
    let feed = Feed::new();
    let key = new_key();
    keys.add(&key, feed.clone(), None);
    let server = RtmpServer::start(LOCAL, 0, keys.clone()).unwrap();
    let url = format!("rtmp://127.0.0.1:{}/live", server.port());
    let wanted = Arc::new(AtomicBool::new(false));
    let output = Arc::new(
        Output::start(
            OutputConfig::Rtmp(RtmpConfig {
                url: url.clone(),
                key: key.clone(),
            }),
            wanted.clone(),
        )
        .unwrap(),
    );
    let mut sound = feed.subscribe(Want::Audio);
    let feeder = Feeder::start(output.clone(), wanted);
    let flowing = until(Duration::from_secs(8), || {
        let s = feed.status();
        s.video_units >= 60 && s.audio_units >= 40
    });
    let status = feed.status();
    println!("rtmp ingest: flowing after {flowing:?}: {status:?}");
    assert!(flowing.is_some(), "{status:?} {:?}", output.status());
    assert_eq!(status.state, FeedState::Receiving);
    assert!(
        status
            .from
            .as_deref()
            .is_some_and(|f| f.starts_with("127.0.0.1:"))
    );
    let video = status.video.unwrap();
    assert_eq!((video.width, video.height), (1280, 720));
    assert!((45..=55).contains(&video.fps), "{video:?}");
    assert!(status.has_audio && status.keyframes >= 1);
    // A decoder starting now gets the keyframe first, with its parameter sets.
    let mut sub = feed.subscribe(Want::Video);
    match sub.drain().first() {
        Some(Media::H264 { data, keyframe, .. }) => {
            assert!(*keyframe);
            assert_eq!(h264_size(data), Some((1280, 720)));
        }
        other => panic!("{other:?}"),
    }
    match sound.drain().first() {
        Some(Media::Aac { data, config, .. }) => {
            assert_eq!(config, &AacConfig::Raw(vec![0x11, 0x90].into()));
            assert_eq!(data[..], [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c]);
        }
        other => panic!("{other:?}"),
    }
    drop(feeder);
    drop(output);
    assert!(
        until(Duration::from_secs(3), || feed.status().from.is_none()).is_some(),
        "the publisher's leaving was not noticed"
    );

    // Another key is refused, and the sender is told it is the key.
    let wrong = Output::start(
        OutputConfig::Rtmp(RtmpConfig {
            url,
            key: "not-the-right-key".into(),
        }),
        Arc::default(),
    )
    .unwrap();
    assert!(until(Duration::from_secs(5), || failed_reason(&wrong).is_some()).is_some());
    let reason = failed_reason(&wrong).unwrap();
    assert!(reason.contains("stream key"), "{reason}");
    assert_eq!(feed.status().sessions, 1);
}

/// The sender is the SRT output: the stream ID is the key, encrypted with the passphrase.
#[test]
fn srt_callers_are_taken_by_stream_id_and_passphrase() {
    let keys = Keys::default();
    let feed = Feed::new();
    let key = new_key();
    keys.add(&key, feed.clone(), Some("correct horse battery".into()));
    let server = SrtServer::start(LOCAL, 0, keys).unwrap();
    let url = format!("srt://127.0.0.1:{}", server.port());
    let caller = |stream_id: &str, passphrase: &str| {
        let wanted = Arc::new(AtomicBool::new(false));
        let output = Arc::new(
            Output::start(
                OutputConfig::Srt(SrtConfig {
                    url: url.clone(),
                    stream_id: Some(stream_id.into()),
                    passphrase: Some(passphrase.into()),
                }),
                wanted.clone(),
            )
            .unwrap(),
        );
        (output, wanted)
    };
    let (output, wanted) = caller(&key, "correct horse battery");
    let mut sound = feed.subscribe(Want::Audio);
    let feeder = Feeder::start(output.clone(), wanted);
    let flowing = until(Duration::from_secs(8), || {
        let s = feed.status();
        s.video_units >= 60 && s.audio_units >= 40
    });
    let status = feed.status();
    println!("srt ingest: flowing after {flowing:?}: {status:?}");
    assert!(flowing.is_some(), "{status:?} {:?}", output.status());
    let video = status.video.unwrap();
    assert_eq!((video.width, video.height), (1280, 720));
    assert!((45..=55).contains(&video.fps), "{video:?}");
    match sound.drain().first() {
        Some(Media::Aac { data, config, .. }) => {
            assert_eq!(config, &AacConfig::Adts);
            assert_eq!(data[..2], [0xff, 0xf1], "ADTS");
        }
        other => panic!("{other:?}"),
    }
    drop(feeder);
    drop(output);
    // Its goodbye is one UDP packet, which can be lost: then 5 s of silence tell.
    assert!(until(Duration::from_secs(8), || feed.status().from.is_none()).is_some());

    let (wrong_id, _) = caller("publish:someone-else", "correct horse battery");
    let (wrong_pass, _) = caller(&key, "not the passphrase");
    assert!(
        until(Duration::from_secs(6), || failed_reason(&wrong_id)
            .is_some()
            && failed_reason(&wrong_pass).is_some())
        .is_some(),
        "{:?} {:?}",
        wrong_id.status(),
        wrong_pass.status()
    );
    let (id, pass) = (
        failed_reason(&wrong_id).unwrap(),
        failed_reason(&wrong_pass).unwrap(),
    );
    assert!(id.contains("stream ID"), "{id}");
    assert!(pass.contains("passphrase"), "{pass}");
    assert_eq!(feed.status().sessions, 1);
}

/// One TS packet's worth of a PES or table, written by hand.
fn ts_packets(pid: u16, data: &[u8], counter: &mut u8, random_access: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = data;
    let mut first = true;
    while first || !rest.is_empty() {
        let mut field = Vec::new();
        if first && random_access {
            field.push(0x40);
        }
        let room = 184 - if field.is_empty() { 0 } else { 1 + field.len() };
        let take = rest.len().min(room);
        let mut has_field = !field.is_empty();
        if take < room {
            let short = room - take;
            if has_field {
                field.extend(std::iter::repeat_n(0xff, short));
            } else {
                has_field = true;
                if short > 1 {
                    field.push(0);
                    field.extend(std::iter::repeat_n(0xff, short - 2));
                }
            }
        }
        out.push(0x47);
        out.push(if first { 0x40 } else { 0 } | (pid >> 8) as u8);
        out.push(pid as u8);
        out.push(if has_field { 0x30 } else { 0x10 } | *counter);
        *counter = (*counter + 1) & 15;
        if has_field {
            out.push(field.len() as u8);
            out.extend(&field);
        }
        out.extend(&rest[..take]);
        rest = &rest[take..];
        first = false;
    }
    out
}

/// What other muxers write: the tables at other packet IDs, pictures with both a
/// presentation and a decode time (B-frames), times running across the 33-bit wrap.
#[test]
fn any_transport_stream_is_read_by_its_tables() {
    let (pmt_pid, video_pid, audio_pid) = (0x20, 0x31, 0x32);
    let mut stream = Vec::new();
    let mut counters = [0u8; 4];
    let mut pat = Vec::new();
    pat.extend(1u16.to_be_bytes());
    pat.extend((0xe000u16 | pmt_pid).to_be_bytes());
    let mut table = vec![0];
    table.extend(crate::ts::section(0x00, 1, &pat));
    stream.extend(ts_packets(0, &table, &mut counters[0], false));
    let mut pmt = Vec::new();
    pmt.extend((0xe000u16 | video_pid).to_be_bytes());
    pmt.extend(0xf000u16.to_be_bytes());
    for (kind, pid) in [(0x1b, video_pid), (0x0f, audio_pid)] {
        pmt.push(kind);
        pmt.extend((0xe000u16 | pid).to_be_bytes());
        pmt.extend(0xf000u16.to_be_bytes());
    }
    let mut table = vec![0];
    table.extend(crate::ts::section(0x02, 1, &pmt));
    stream.extend(ts_packets(pmt_pid, &table, &mut counters[1], false));
    let start = (1u64 << 33) - 9000; // 0.1 s before the wrap
    let pes = |stream_id: u8, pts: u64, dts: Option<u64>, body: &[u8], bounded: bool| {
        let header_len = if dts.is_some() { 10 } else { 5 };
        let mut p = vec![0, 0, 1, stream_id];
        let length = if bounded {
            3 + header_len + body.len()
        } else {
            0
        };
        p.extend((length as u16).to_be_bytes());
        p.extend([
            0x84,
            if dts.is_some() { 0xc0 } else { 0x80 },
            header_len as u8,
        ]);
        let pts = pts & ((1 << 33) - 1);
        p.extend(crate::ts::timestamp(
            if dts.is_some() { 0x30 } else { 0x20 },
            pts,
        ));
        if let Some(dts) = dts {
            p.extend(crate::ts::timestamp(0x10, dts & ((1 << 33) - 1)));
        }
        p.extend(body);
        p
    };
    // I P B: shown at +2, +4, +3 frames of 3000 ticks; decoded at +0, +1, +2.
    let frames = [
        (keyframe(1920, 1080), 2, true),
        (delta(1), 4, false),
        (delta(2), 3, false),
    ];
    for (i, (au, shown, key)) in frames.iter().enumerate() {
        let pts = start + shown * 3000;
        let dts = start + i as u64 * 3000;
        stream.extend(ts_packets(
            video_pid,
            &pes(0xe0, pts, Some(dts), au, false),
            &mut counters[2],
            *key,
        ));
        let adts = crate::ts::adts(&[i as u8; 100]);
        stream.extend(ts_packets(
            audio_pid,
            &pes(0xc0, start + i as u64 * 1920, None, &adts, true),
            &mut counters[3],
            false,
        ));
    }
    // The last picture ends when the next one starts.
    stream.extend(ts_packets(
        video_pid,
        &pes(0xe0, start + 5 * 3000, None, &delta(3), false),
        &mut counters[2],
        false,
    ));
    let mut demux = TsDemux::default();
    let mut got = Vec::new();
    for piece in stream.chunks(1000) {
        got.extend(demux.push(piece));
    }
    assert!(demux.has_tables() && demux.problem.is_none());
    let video: Vec<_> = got.iter().filter(|m| m.is_video()).collect();
    let audio: Vec<_> = got.iter().filter(|m| !m.is_video()).collect();
    assert_eq!((video.len(), audio.len()), (3, 3));
    let base = (start as i64) * 100 / 9;
    let times: Vec<i64> = video.iter().map(|m| (m.time_us() - base) / 1000).collect();
    assert_eq!(
        times,
        [66, 133, 100],
        "presentation times in ms, across the wrap"
    );
    assert!(matches!(video[0], Media::H264 { keyframe: true, .. }));
    assert!(matches!(
        video[1],
        Media::H264 {
            keyframe: false,
            ..
        }
    ));
    assert_eq!((audio[2].time_us() - base) / 1000, 42);
    match audio[1] {
        Media::Aac { data, .. } => assert_eq!(data[..], crate::ts::adts(&[1u8; 100])[..]),
        _ => unreachable!(),
    }

    // HEVC is named, not shown.
    let mut pmt = Vec::new();
    pmt.extend((0xe000u16 | video_pid).to_be_bytes());
    pmt.extend(0xf000u16.to_be_bytes());
    pmt.extend([
        0x24,
        0xe0 | (video_pid >> 8) as u8,
        video_pid as u8,
        0xf0,
        0,
    ]);
    let mut table = vec![0];
    table.extend(crate::ts::section(0x02, 1, &pmt));
    let mut hevc = Vec::new();
    hevc.extend(ts_packets(pmt_pid, &table, &mut counters[1], false));
    let mut demux2 = TsDemux::default();
    demux2.push(&stream[..376]);
    demux2.push(&hevc);
    assert!(
        demux2
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("HEVC")),
        "{:?}",
        demux2.problem
    );
}

/// The app's own muxer, cut into datagrams as a GoPro sends them.
#[test]
fn udp_transport_streams_go_to_their_source() {
    let udp = UdpTsListener::start(LOCAL, 0).unwrap();
    let feed = Feed::new();
    let route = udp.add(None, feed.clone());
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = format!("127.0.0.1:{}", udp.port());
    let mut mux = TsMuxer::default();
    for n in 0..40u32 {
        let au = if n.is_multiple_of(20) {
            keyframe(1920, 1080)
        } else {
            delta(n)
        };
        let mut ts = mux.video(&au, n.is_multiple_of(20), n as u64 * 3000);
        ts.extend(mux.audio(&[n as u8; 200], n as u64 * 1920));
        for d in ts.chunks(1316) {
            sender.send_to(d, &target).unwrap();
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        until(Duration::from_secs(3), || feed.status().video_units >= 38).is_some(),
        "{:?}",
        feed.status()
    );
    let status = feed.status();
    assert_eq!(status.state, FeedState::Receiving);
    assert_eq!(
        status.video.map(|v| (v.width, v.height)),
        Some((1920, 1080))
    );
    assert!(status.audio_units >= 38 && status.from.is_some());
    udp.remove(route);
    assert!(
        feed.status().from.is_none(),
        "removing the route ends its session"
    );
    assert!(udp.is_empty());
}

#[test]
fn a_udp_source_with_an_address_takes_nothing_from_other_senders() {
    let udp = UdpTsListener::start(LOCAL, 0).unwrap();
    let feed = Feed::new();
    let route = udp.add(Some("10.1.2.3".parse().unwrap()), feed.clone());
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = format!("127.0.0.1:{}", udp.port());
    let mut mux = TsMuxer::default();
    let ts = mux.video(&keyframe(1280, 720), true, 0);
    for d in ts.chunks(1316) {
        sender.send_to(d, &target).unwrap();
    }
    thread::sleep(Duration::from_millis(300));
    assert!(
        feed.status().from.is_none(),
        "the only source, but not this sender's: {:?}",
        feed.status()
    );
    udp.remove(route);
    // A source given no address takes whoever comes first.
    let feed = Feed::new();
    let route = udp.add(None, feed.clone());
    for d in ts.chunks(1316) {
        sender.send_to(d, &target).unwrap();
    }
    assert!(
        until(Duration::from_secs(3), || feed.status().from.is_some()).is_some(),
        "{:?}",
        feed.status()
    );
    udp.remove(route);
    assert!(udp.is_empty());
}

/// A fake web server: `answer` writes the response to each connection, numbered.
fn web_server(
    answer: impl Fn(usize, String, TcpStream) + Send + Sync + 'static,
) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let answer = Arc::new(answer);
    {
        let count = count.clone();
        thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(socket) = socket else { break };
                let n = count.fetch_add(1, Ordering::SeqCst);
                let answer = answer.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(socket.try_clone().unwrap());
                    let mut head = String::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        head.push_str(&line);
                    }
                    answer(n, head, socket);
                });
            }
        });
    }
    (port, count)
}

/// An MJPEG camera behind a password: asked once without, then with it; it ends its
/// stream, and is reconnected to.
#[test]
fn mjpeg_cameras_are_read_and_reconnected_to() {
    let (port, connections) = web_server(|_, head, mut s| {
        if !head.contains("Authorization: Basic YWRtaW46c2VjcmV0") {
            let _ = s.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"cam\"\r\nContent-Length: 0\r\n\r\n",
            );
            return;
        }
        let _ = s.write_all(
            b"HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=--myboundary\r\n\r\n",
        );
        for n in 0..10u8 {
            let picture = jpeg(640, 480, n);
            let part = if n.is_multiple_of(2) {
                format!(
                    "--myboundary\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                    picture.len()
                )
            } else {
                "--myboundary\r\nContent-Type: image/jpeg\r\n\r\n".to_string()
            };
            let _ = s.write_all(part.as_bytes());
            let _ = s.write_all(&picture);
            let _ = s.write_all(b"\r\n");
            thread::sleep(Duration::from_millis(30));
        }
        let _ = s.write_all(b"--myboundary\r\n");
    });
    let feed = Feed::new();
    let camera = HttpCamera::start(
        &format!("http://admin:secret@127.0.0.1:{port}/video.mjpg"),
        feed.clone(),
    )
    .unwrap();
    let mut sub = feed.subscribe(Want::Video);
    assert!(
        until(Duration::from_secs(5), || feed.status().video_units >= 9).is_some(),
        "{:?}",
        feed.status()
    );
    let status = feed.status();
    assert_eq!(status.video.map(|v| (v.width, v.height)), Some((640, 480)));
    let pictures = sub.drain();
    assert!(pictures.len() >= 9);
    match &pictures[3] {
        Media::Jpeg { data, .. } => assert_eq!(data[..], jpeg(640, 480, 3)[..]),
        other => panic!("{other:?}"),
    }
    // The stream ended: the camera is asked again (after a second's wait).
    assert!(
        until(Duration::from_secs(5), || feed.status().video_units >= 19).is_some(),
        "{:?}",
        feed.status()
    );
    assert!(
        connections.load(Ordering::SeqCst) >= 4,
        "401, stream, 401, stream"
    );
    assert_eq!(feed.status().sessions, 2);
    drop(camera);

    // Wrong password: said in words.
    let (port, _) = web_server(|_, _, mut s| {
        let _ = s.write_all(
            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\", qop=\"auth\"\r\nContent-Length: 0\r\n\r\n",
        );
    });
    let feed = Feed::new();
    let _camera = HttpCamera::start(
        &format!("http://admin:wrong@127.0.0.1:{port}/"),
        feed.clone(),
    )
    .unwrap();
    assert!(
        until(Duration::from_secs(3), || feed.status().state
            == FeedState::Failed)
        .is_some()
    );
    let error = feed.status().error.unwrap();
    assert!(error.contains("user name and password"), "{error}");
    // Nothing listening.
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let feed = Feed::new();
    let _camera = HttpCamera::start(&format!("http://127.0.0.1:{closed}/"), feed.clone()).unwrap();
    assert!(
        until(Duration::from_secs(8), || feed.status().state
            == FeedState::Failed)
        .is_some()
    );
    let error = feed.status().error.unwrap();
    assert!(error.contains("could not reach the camera"), "{error}");
    assert!(HttpCamera::start("ftp://camera", Feed::new()).is_err());
}

/// A camera giving MPEG-TS, chunked.
#[test]
fn transport_stream_cameras_are_read_over_http() {
    let (port, _) = web_server(|_, _, mut s| {
        let _ = s.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        let mut mux = TsMuxer::default();
        for n in 0..50u32 {
            let au = if n.is_multiple_of(25) {
                keyframe(1280, 720)
            } else {
                delta(n)
            };
            let mut ts = mux.video(&au, n.is_multiple_of(25), n as u64 * 3000);
            ts.extend(mux.audio(&[7u8; 150], n as u64 * 1920));
            for chunk in ts.chunks(1000) {
                let _ = s.write_all(format!("{:x}\r\n", chunk.len()).as_bytes());
                let _ = s.write_all(chunk);
                let _ = s.write_all(b"\r\n");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = s.write_all(b"0\r\n\r\n");
        thread::sleep(Duration::from_secs(2));
    });
    let feed = Feed::new();
    let _camera =
        HttpCamera::start(&format!("http://127.0.0.1:{port}/live.ts"), feed.clone()).unwrap();
    assert!(
        until(Duration::from_secs(5), || feed.status().video_units >= 48).is_some(),
        "{:?}",
        feed.status()
    );
    let status = feed.status();
    assert_eq!(status.video.map(|v| (v.width, v.height)), Some((1280, 720)));
    assert!(
        status.audio_units >= 48 && status.error.is_none(),
        "{status:?}"
    );
}

/// The GoPro's side of Open GoPro, as far as this uses it: camera info, USB control,
/// webcam start (then MPEG-TS to the port asked for), keep-alive, stop and exit.
#[test]
fn a_gopro_is_named_and_started_as_a_webcam() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let sending = Arc::new(AtomicBool::new(false));
    let (port, _) = {
        let (calls, sending) = (calls.clone(), sending.clone());
        web_server(move |_, head, mut s| {
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            calls.lock().unwrap().push(path.clone());
            let body = if path == "/gopro/camera/info" {
                r#"{"info":{"model_number":65,"model_name":"HERO13 Black","firmware_version":"H24.01.01.10.00"}}"#.to_string()
            } else if let Some(port) = path.strip_prefix("/gopro/webcam/start?port=") {
                let target = format!("127.0.0.1:{port}");
                sending.store(true, Ordering::SeqCst);
                let sending = sending.clone();
                thread::spawn(move || {
                    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
                    let mut mux = TsMuxer::default();
                    let mut n = 0u32;
                    while sending.load(Ordering::SeqCst) {
                        let au = if n.is_multiple_of(30) {
                            keyframe(1920, 1080)
                        } else {
                            delta(n)
                        };
                        for d in mux
                            .video(&au, n.is_multiple_of(30), n as u64 * 3000)
                            .chunks(1316)
                        {
                            let _ = socket.send_to(d, &target);
                        }
                        n += 1;
                        thread::sleep(Duration::from_millis(33));
                    }
                });
                r#"{"status":2,"error":0}"#.to_string()
            } else if path == "/gopro/webcam/stop" {
                sending.store(false, Ordering::SeqCst);
                r#"{"status":1,"error":0}"#.to_string()
            } else {
                "{}".to_string()
            };
            let _ = s.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        })
    };
    let address = format!("127.0.0.1:{port}");
    let camera = gopro::GoPro::new(&address).unwrap();
    assert_eq!(camera.address(), address);
    assert_eq!(camera.model_name().unwrap(), "HERO13 Black");
    assert_eq!(
        gopro::GoPro::new("172.25.190.51").unwrap().address(),
        "172.25.190.51:8080"
    );

    let udp = Arc::new(UdpTsListener::start(LOCAL, 0).unwrap());
    let feed = Feed::new();
    let source = gopro::GoProSource::start(&address, udp.clone(), feed.clone()).unwrap();
    assert!(
        until(Duration::from_secs(5), || feed.status().video_units >= 20).is_some(),
        "{:?} {:?}",
        feed.status(),
        calls.lock().unwrap()
    );
    assert_eq!(
        feed.status().video.map(|v| (v.width, v.height)),
        Some((1920, 1080))
    );
    drop(source);
    let calls = calls.lock().unwrap().clone();
    println!("gopro calls: {calls:?}");
    assert!(calls.contains(&"/gopro/camera/control/wired_usb?p=1".to_string()));
    assert!(calls.contains(&format!("/gopro/webcam/start?port={}", udp.port())));
    assert!(calls.ends_with(&[
        "/gopro/webcam/stop".to_string(),
        "/gopro/webcam/exit".to_string()
    ]));
    assert!(udp.is_empty());
    assert!(!sending.load(Ordering::SeqCst));
}

#[test]
fn ts_ids_match_what_the_muxer_writes() {
    // The muxer's own IDs are found through its tables, like anyone else's.
    let mut mux = TsMuxer::default();
    let mut demux = TsDemux::default();
    let mut got = demux.push(&mux.video(&keyframe(640, 360), true, 0));
    got.extend(demux.push(&mux.audio(&[1; 10], 0)));
    got.extend(demux.push(&mux.video(&delta(1), false, 3000)));
    assert_eq!((VIDEO_PID, AUDIO_PID), (0x100, 0x101));
    assert_eq!(
        got.len(),
        2,
        "the keyframe and the sound; the last picture is still open"
    );
}
