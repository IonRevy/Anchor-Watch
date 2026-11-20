//! A small WHIP server that takes streams and counts what arrives: for tests, and for
//! trying the WHIP output without a real server
//! (`cargo run -p aw-transport --example whip-sink`). It answers like real ones do: an
//! ICE-lite answer, 201 Created with the session's address, DELETE to end it, and the
//! stream key checked as a Bearer token.
//!
//! Only built with the `test-sinks` feature, which this crate's tests and examples turn
//! on: the app is built without it.

use std::io::Read;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use aw_turn::crypto::same;
use serde::Serialize;
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use tiny_http::{Header, Method, Response, Server};

use crate::rtc;

/// The largest offer taken (real ones are a few KB); more is answered 413.
const MAX_OFFER: usize = 256 * 1024;
/// A session nothing arrives for in this long is over: its sender went away without
/// DELETE. A sender that is there is heard from every second or so, media or not.
const SILENCE: Duration = Duration::from_secs(15);

/// What arrived, over every session.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SinkStats {
    pub sessions: u32,
    /// Sessions ended with DELETE, each counted once however often it is asked.
    pub deleted: u32,
    /// Sessions that ended on their own: the sender went away without DELETE.
    pub lost: u32,
    /// POSTs turned away for a wrong or missing stream key.
    pub refused: u32,
    pub connected: u32,
    pub video_frames: u64,
    pub keyframes: u64,
    pub audio_packets: u64,
    /// All the Opus bytes: silence is a few bytes a packet, sound many more.
    pub audio_bytes: u64,
    /// Keyframe requests sent to the client.
    pub keyframe_requests: u32,
    /// The bytes of the last keyframe, to check the picture arrived whole.
    pub last_keyframe_bytes: usize,
}

pub struct WhipSink {
    http: Arc<Server>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    stats: Arc<Mutex<SinkStats>>,
    pub address: SocketAddr,
}

struct Session {
    stop: Arc<AtomicBool>,
    /// A DELETE came for it.
    deleted: bool,
}

impl WhipSink {
    /// Listens on `listen`; with `token`, only requests with `Bearer <token>` get in.
    pub fn start(listen: SocketAddr, token: Option<String>) -> Result<Self> {
        Self::start_with(listen, token, SILENCE)
    }

    /// As [`WhipSink::start`], giving up on a session after `silence` with nothing from
    /// its sender.
    fn start_with(listen: SocketAddr, token: Option<String>, silence: Duration) -> Result<Self> {
        let http =
            Server::http(listen).map_err(|e| anyhow!("could not listen on {listen}: {e}"))?;
        let address = http
            .server_addr()
            .to_ip()
            .ok_or_else(|| anyhow!("no IP address"))?;
        let http = Arc::new(http);
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(SinkStats::default()));
        let media_ip = if address.ip().is_unspecified() {
            rtc::host_ip()
        } else {
            address.ip()
        };
        let thread = {
            let (http, stop, stats) = (http.clone(), stop.clone(), stats.clone());
            thread::Builder::new()
                .name("whip sink".into())
                .spawn(move || {
                    let mut sessions: Vec<Session> = Vec::new();
                    while !stop.load(Ordering::Relaxed) {
                        let Ok(Some(mut request)) = http.recv_timeout(Duration::from_millis(100))
                        else {
                            continue;
                        };
                        let path = request.url().to_string();
                        let authorized = token.as_deref().is_none_or(|t| {
                            request.headers().iter().any(|h| {
                                h.field.equiv("Authorization") && bearer_is(h.value.as_str(), t)
                            })
                        });
                        let response = match (request.method(), path.as_str()) {
                            (Method::Post, "/whip/live") if !authorized => {
                                stats.lock().unwrap().refused += 1;
                                Response::from_string("wrong stream key").with_status_code(401)
                            }
                            (Method::Post, "/whip/live") => {
                                let offer = match request.body_length() {
                                    Some(n) if n > MAX_OFFER => None,
                                    _ => read_offer(request.as_reader()),
                                };
                                match offer.map(|o| open(&o, media_ip, silence, &stats, &stop)) {
                                    None => Response::from_string("the offer is too large")
                                        .with_status_code(413),
                                    Some(Ok((answer, session))) => {
                                        sessions.push(session);
                                        let id = sessions.len();
                                        Response::from_string(answer)
                                            .with_status_code(201)
                                            .with_header(header("Content-Type", "application/sdp"))
                                            .with_header(header(
                                                "Location",
                                                &format!("/whip/resource/{id}"),
                                            ))
                                    }
                                    Some(Err(e)) => Response::from_string(format!("{e:#}"))
                                        .with_status_code(400),
                                }
                            }
                            // Ending a session needs the key too, as the standard says.
                            (Method::Delete, p)
                                if p.starts_with("/whip/resource/") && !authorized =>
                            {
                                stats.lock().unwrap().refused += 1;
                                Response::from_string("wrong stream key").with_status_code(401)
                            }
                            (Method::Delete, p) if p.starts_with("/whip/resource/") => {
                                let index = p["/whip/resource/".len()..].parse::<usize>().ok();
                                match index.and_then(|i| sessions.get_mut(i.wrapping_sub(1))) {
                                    Some(s) => {
                                        s.stop.store(true, Ordering::Relaxed);
                                        if !s.deleted {
                                            s.deleted = true;
                                            stats.lock().unwrap().deleted += 1;
                                        }
                                        Response::from_string("").with_status_code(200)
                                    }
                                    None => Response::from_string("").with_status_code(404),
                                }
                            }
                            _ => Response::from_string("not found").with_status_code(404),
                        };
                        let _ = request.respond(response);
                    }
                    for s in &sessions {
                        s.stop.store(true, Ordering::Relaxed);
                    }
                })?
        };
        Ok(Self {
            http,
            stop,
            thread: Some(thread),
            stats,
            address,
        })
    }

    /// The endpoint to POST to.
    pub fn url(&self) -> String {
        format!("http://{}/whip/live", self.address)
    }

    pub fn stats(&self) -> SinkStats {
        self.stats.lock().unwrap().clone()
    }
}

impl Drop for WhipSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.http.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("valid header")
}

/// Whether an `Authorization` header's value is `Bearer <token>`: the scheme in any case
/// (RFC 9110, 11.1), the token compared without stopping at the first difference.
fn bearer_is(value: &str, token: &str) -> bool {
    let Some((scheme, given)) = value.trim_start().split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer")
        && same(given.trim_start_matches(' ').as_bytes(), token.as_bytes())
}

/// A request's body as the offer; `None` if it is larger than [`MAX_OFFER`], however
/// much more there is (the rest is not read).
fn read_offer(body: &mut dyn Read) -> Option<String> {
    let mut offer = Vec::new();
    let _ = body.take(MAX_OFFER as u64 + 1).read_to_end(&mut offer);
    (offer.len() <= MAX_OFFER).then(|| String::from_utf8_lossy(&offer).into_owned())
}

/// Answers an offer and starts receiving.
fn open(
    offer: &str,
    ip: IpAddr,
    silence: Duration,
    stats: &Arc<Mutex<SinkStats>>,
    stop_all: &Arc<AtomicBool>,
) -> Result<(String, Session)> {
    let offer = SdpOffer::from_sdp_string(offer).map_err(|e| anyhow!("not an SDP offer: {e}"))?;
    let socket = UdpSocket::bind((ip, 0))?;
    let local = socket.local_addr()?;
    let mut rtc = rtc::config().set_ice_lite(true).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp")?);
    let answer = rtc.sdp_api().accept_offer(offer)?;
    stats.lock().unwrap().sessions += 1;
    let stop = Arc::new(AtomicBool::new(false));
    {
        let (stats, stop, stop_all) = (stats.clone(), stop.clone(), stop_all.clone());
        socket.set_read_timeout(Some(Duration::from_millis(5)))?;
        thread::Builder::new()
            .name("whip sink session".into())
            .spawn(move || {
                let stopped = || stop.load(Ordering::Relaxed) || stop_all.load(Ordering::Relaxed);
                receive(rtc, &socket, local, silence, &stats, &stopped);
                // Not told to stop, so it ended on its own.
                if !stopped() {
                    stats.lock().unwrap().lost += 1;
                }
            })?;
    }
    Ok((
        answer.to_sdp_string(),
        Session {
            stop,
            deleted: false,
        },
    ))
}

/// Runs one session, counting what arrives, until `stopped` says so, ICE says the
/// sender is gone, or nothing has come from it for `silence`.
fn receive(
    mut rtc: Rtc,
    socket: &UdpSocket,
    local: SocketAddr,
    silence: Duration,
    stats: &Mutex<SinkStats>,
    stopped: &dyn Fn() -> bool,
) {
    let mut video: Option<Mid> = None;
    let mut first_media: Option<Instant> = None;
    let mut asked = false;
    let mut heard = Instant::now();
    let mut buf = vec![0u8; 2048];
    while !stopped() {
        loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(_)) => break,
                Ok(Output::Transmit(t)) => {
                    let _ = socket.send_to(&t.contents, t.destination);
                }
                Ok(Output::Event(event)) => match event {
                    Event::Connected => stats.lock().unwrap().connected += 1,
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => return,
                    Event::MediaAdded(m) if m.kind == MediaKind::Video => video = Some(m.mid),
                    Event::MediaData(data) => {
                        first_media.get_or_insert_with(Instant::now);
                        let mut s = stats.lock().unwrap();
                        if data.params.spec().codec == Codec::Opus {
                            s.audio_packets += 1;
                            s.audio_bytes += data.data.len() as u64;
                        } else {
                            s.video_frames += 1;
                            if data.is_keyframe() {
                                s.keyframes += 1;
                                s.last_keyframe_bytes = data.data.len();
                            }
                        }
                    }
                    _ => {}
                },
                Err(_) => return,
            }
        }
        if heard.elapsed() > silence {
            return;
        }
        // Once media flows, ask for a keyframe, as servers do when a player joins.
        if !asked
            && first_media.is_some_and(|t| t.elapsed() > Duration::from_secs(1))
            && let Some(mid) = video
            && let Some(mut writer) = rtc.writer(mid)
            && writer
                .request_keyframe(None, KeyframeRequestKind::Pli)
                .is_ok()
        {
            asked = true;
            stats.lock().unwrap().keyframe_requests += 1;
        }
        let input = match socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                heard = Instant::now();
                match buf[..n].try_into() {
                    Ok(contents) => Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: local,
                            contents,
                        },
                    ),
                    Err(_) => continue,
                }
            }
            Err(_) => Input::Timeout(Instant::now()),
        };
        if rtc.handle_input(input).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use str0m::media::Direction;

    use super::*;
    use crate::web::{Server, Web};

    /// An offer as the WHIP output makes it.
    fn offer() -> String {
        let mut rtc = rtc::config().build(Instant::now());
        let mut api = rtc.sdp_api();
        api.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        api.apply().unwrap().0.to_sdp_string()
    }

    /// One request to the sink: the status it answered, and the session's address if it
    /// gave one.
    fn ask(
        sink: &WhipSink,
        method: &str,
        path: &str,
        authorization: Option<&str>,
        body: &[u8],
    ) -> (u16, Option<String>) {
        let server = Server::parse(&format!("http://{}", sink.address)).unwrap();
        let mut headers = vec![("Content-Type", "application/sdp")];
        if let Some(a) = authorization {
            headers.push(("Authorization", a));
        }
        let answer = Web::new()
            .unwrap()
            .send(
                &server,
                method,
                path,
                &headers,
                body,
                Duration::from_secs(5),
            )
            .unwrap();
        (answer.status, answer.location)
    }

    fn sink(token: Option<&str>, silence: Duration) -> WhipSink {
        WhipSink::start_with(
            "127.0.0.1:0".parse().unwrap(),
            token.map(String::from),
            silence,
        )
        .unwrap()
    }

    fn until(limit: Duration, test: impl Fn() -> bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            if test() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn the_stream_key_is_a_bearer_token_with_the_scheme_in_any_case() {
        assert!(bearer_is("Bearer key", "key"));
        assert!(bearer_is("bearer key", "key"));
        assert!(bearer_is("BEARER   key", "key"));
        for wrong in [
            "",
            "key",
            "Bearer",
            "Bearer ",
            "Bearer ke",
            "Bearer keys",
            "Bearer Key",
            "Bearer key x",
            "Basic key",
            "Bearerkey",
        ] {
            assert!(!bearer_is(wrong, "key"), "{wrong:?}");
        }

        let sink = sink(Some("key"), SILENCE);
        let offer = offer();
        for wrong in [None, Some("Bearer not the key"), Some("Basic key")] {
            let (status, _) = ask(&sink, "POST", "/whip/live", wrong, offer.as_bytes());
            assert_eq!(status, 401, "{wrong:?}");
        }
        let stats = sink.stats();
        assert_eq!((stats.refused, stats.sessions), (3, 0));
        for right in ["Bearer key", "bearer key", "BEARER key"] {
            let (status, at) = ask(&sink, "POST", "/whip/live", Some(right), offer.as_bytes());
            assert_eq!(status, 201, "{right:?}");
            assert!(at.is_some_and(|a| a.starts_with("/whip/resource/")));
        }
        let stats = sink.stats();
        assert_eq!((stats.refused, stats.sessions), (3, 3));
        // Ending a session takes the key as well.
        let (status, _) = ask(&sink, "DELETE", "/whip/resource/1", Some("Bearer no"), b"");
        assert_eq!(status, 401);
        let (status, _) = ask(&sink, "DELETE", "/whip/resource/1", Some("bearer key"), b"");
        assert_eq!(status, 200);
        let stats = sink.stats();
        assert_eq!((stats.refused, stats.deleted), (4, 1));
    }

    #[test]
    fn an_offer_too_large_is_refused_unread() {
        // As a body of unknown length comes (chunked): no more than the limit and one
        // byte is taken from one that never ends.
        let mut endless = std::io::repeat(b'a');
        assert!(read_offer(&mut endless).is_none());
        let mut body = std::io::repeat(b'a').take(MAX_OFFER as u64);
        assert_eq!(read_offer(&mut body).map(|o| o.len()), Some(MAX_OFFER));
        let mut body = std::io::repeat(b'a').take(MAX_OFFER as u64 + 1);
        assert!(read_offer(&mut body).is_none());

        // And over HTTP, where the length is said first.
        let sink = sink(None, SILENCE);
        let mut large = offer().into_bytes();
        large.resize(MAX_OFFER + 1, b' ');
        let (status, _) = ask(&sink, "POST", "/whip/live", None, &large);
        assert_eq!(status, 413);
        // At the limit it is read, and refused only for what it says.
        let (status, _) = ask(&sink, "POST", "/whip/live", None, &vec![b'a'; MAX_OFFER]);
        assert_eq!(status, 400);
        assert_eq!(sink.stats().sessions, 0);
        // The sink is still there for an offer of a real size.
        let (status, _) = ask(&sink, "POST", "/whip/live", None, offer().as_bytes());
        assert_eq!(status, 201);
        assert_eq!(sink.stats().sessions, 1);
    }

    #[test]
    fn a_session_deleted_twice_is_counted_once() {
        let sink = sink(None, SILENCE);
        let offer = offer();
        let (_, first) = ask(&sink, "POST", "/whip/live", None, offer.as_bytes());
        let (_, second) = ask(&sink, "POST", "/whip/live", None, offer.as_bytes());
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_ne!(first, second);
        for _ in 0..3 {
            let (status, _) = ask(&sink, "DELETE", &first, None, b"");
            assert_eq!(status, 200);
        }
        assert_eq!(sink.stats().deleted, 1);
        let (status, _) = ask(&sink, "DELETE", "/whip/resource/3", None, b"");
        assert_eq!(status, 404);
        assert_eq!(sink.stats().deleted, 1);
        let (status, _) = ask(&sink, "DELETE", &second, None, b"");
        assert_eq!(status, 200);
        let stats = sink.stats();
        assert_eq!((stats.sessions, stats.deleted, stats.lost), (2, 2, 0));
    }

    #[test]
    fn a_session_whose_sender_went_away_ends_on_its_own() {
        let sink = sink(None, Duration::from_millis(300));
        let (status, at) = ask(&sink, "POST", "/whip/live", None, offer().as_bytes());
        assert_eq!(status, 201);
        // Nothing is ever sent to it.
        assert!(
            until(Duration::from_secs(5), || sink.stats().lost == 1),
            "{:?}",
            sink.stats()
        );
        // A DELETE that comes late is still answered, and does not count it lost again.
        let (status, _) = ask(&sink, "DELETE", &at.unwrap(), None, b"");
        assert_eq!(status, 200);
        thread::sleep(Duration::from_millis(100));
        let stats = sink.stats();
        assert_eq!((stats.sessions, stats.deleted, stats.lost), (1, 1, 1));
    }
}
