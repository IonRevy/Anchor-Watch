//! Sending the stream to a WHIP server (RFC 9725): MediaMTX, Cloudflare Stream, Broadcast
//! Box, and the services that take WebRTC ingest, alongside the stream to viewers.
//!
//! WHIP is one HTTP request: the host POSTs an SDP offer (with the stream key as a Bearer
//! token), the server answers with its SDP and the address of the new session, and a
//! DELETE to that address ends it. Media is plain WebRTC: the same H.264 the viewers get,
//! and one Opus track (the app mixes the tracks that are sent). When the connection
//! drops, it is made again with the same backoff viewers use; a server that refuses the
//! key or the path is not asked again.

use std::collections::VecDeque;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;
use str0m::change::SdpAnswer;
use str0m::media::{Direction, Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::AbsCaptureTime;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

use crate::host::{AudioFrame, VideoFrame};
use crate::output::{Failure, Gate, Link, Media, Meter, Pacer, Shared, next_media};
use crate::rtc::{self, Datagram, H264_PROFILE_HIGH};
use crate::web::{Server, Web};

/// How long a new session has to connect.
const CONNECT_LIMIT: Duration = Duration::from_secs(10);

/// Where to send, and the stream key.
#[derive(Debug, Clone)]
pub struct WhipConfig {
    pub url: String,
    pub token: Option<String>,
}

pub(crate) struct Session {
    web: Web,
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    datagrams: Receiver<Datagram>,
    reader_stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    /// Where the session lives on the server: DELETE ends it.
    resource: Option<(Server, String)>,
    /// The stream key as the server takes it, sent with every request about the session.
    bearer: Option<String>,
    video_mid: Mid,
    audio_mid: Mid,
    video_pt: Option<Pt>,
    opus_pt: Option<Pt>,
    connected: bool,
    gate: Gate,
    meter: Meter,
    /// What str0m wants sent, waiting for the pacer.
    paced: VecDeque<(Vec<u8>, SocketAddr)>,
    pacer: Pacer,
    started: Instant,
}

impl Session {
    /// Makes the offer, asks the server, and takes its answer.
    pub(crate) fn open(config: &WhipConfig, server: &Server, web: &Web) -> Result<Self, Failure> {
        let retry = |e: anyhow::Error| Failure::Retry(format!("{e:#}"));
        // The local address the server is reached from.
        let remote = (server.host.as_str(), server.port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.find(|a| a.is_ipv4()));
        let ip = remote.and_then(rtc::route_to).unwrap_or_else(rtc::host_ip);
        let socket = UdpSocket::bind((ip, 0))
            .context("could not open a socket")
            .map_err(retry)?;
        let local = socket.local_addr().map_err(|e| retry(e.into()))?;

        let mut rtc = rtc::config().build(Instant::now());
        rtc.add_local_candidate(
            Candidate::host(local, "udp").map_err(|e| retry(anyhow::anyhow!("{e}")))?,
        );
        let mut api = rtc.sdp_api();
        let video_mid = api.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let audio_mid = api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        let (offer, pending) = api
            .apply()
            .ok_or_else(|| Failure::Retry("nothing to offer".into()))?;

        let mut headers = vec![("Content-Type", "application/sdp")];
        let bearer = config.token.as_ref().map(|t| format!("Bearer {t}"));
        if let Some(b) = &bearer {
            headers.push(("Authorization", b));
        }
        let answer = web
            .send(
                server,
                "POST",
                "",
                &headers,
                offer.to_sdp_string().as_bytes(),
                Duration::from_secs(10),
            )
            .map_err(retry)?;
        match answer.status {
            200 | 201 => {}
            401 | 403 => {
                return Err(Failure::Refused(format!(
                    "the server refused the stream key (HTTP {})",
                    answer.status
                )));
            }
            404 => {
                return Err(Failure::Refused(
                    "the server has no such stream path (HTTP 404)".into(),
                ));
            }
            s if (400..500).contains(&s) => {
                return Err(Failure::Refused(format!(
                    "the server refused the stream (HTTP {s}: {})",
                    String::from_utf8_lossy(&answer.body).trim()
                )));
            }
            s => return Err(Failure::Retry(format!("the server answered HTTP {s}"))),
        }
        let sdp = String::from_utf8_lossy(&answer.body).into_owned();
        let parsed = SdpAnswer::from_sdp_string(&sdp)
            .map_err(|e| Failure::Retry(format!("the server's answer is not SDP: {e}")))?;
        rtc.sdp_api()
            .accept_answer(pending, parsed)
            .map_err(|e| Failure::Retry(format!("could not use the server's answer: {e}")))?;
        let resource = answer
            .location
            .and_then(|location| resource(server, &location));
        // The key goes only to the server it was meant for, should the session's address
        // point somewhere else.
        let bearer = bearer.filter(|_| {
            resource.as_ref().is_none_or(|(r, _)| {
                r.secure == server.secure && r.host == server.host && r.port == server.port
            })
        });

        let reader_stop = Arc::new(AtomicBool::new(false));
        let (tx, datagrams) = mpsc::channel();
        let reader = rtc::spawn_reader(
            socket.try_clone().map_err(|e| retry(e.into()))?,
            reader_stop.clone(),
            "whip reader",
            move |d| tx.send(d).is_ok(),
        )
        .map_err(retry)?;
        Ok(Self {
            web: web.clone(),
            rtc,
            socket,
            local,
            datagrams,
            reader_stop,
            reader: Some(reader),
            resource,
            bearer,
            video_mid,
            audio_mid,
            video_pt: None,
            opus_pt: None,
            connected: false,
            gate: Gate::default(),
            meter: Meter::default(),
            paced: VecDeque::new(),
            pacer: Pacer::default(),
            started: Instant::now(),
        })
    }
}

impl Link for Session {
    fn run(&mut self, rx: &Receiver<Media>, stop: &AtomicBool, shared: &Shared) -> Option<String> {
        while !stop.load(Ordering::Relaxed) {
            if let Err(reason) = self.drive(shared) {
                return Some(reason);
            }
            if !self.connected && self.started.elapsed() > CONNECT_LIMIT {
                return Some("could not connect to the server".into());
            }
            while let Ok(d) = self.datagrams.try_recv() {
                let Ok(contents) = d.contents.as_slice().try_into() else {
                    continue;
                };
                let input = Input::Receive(
                    d.at,
                    Receive {
                        proto: Protocol::Udp,
                        source: d.source,
                        destination: self.local,
                        contents,
                    },
                );
                if let Err(e) = self.rtc.handle_input(input) {
                    return Some(format!("{e}"));
                }
            }
            self.send_paced();
            match next_media(rx, !self.paced.is_empty()) {
                Ok(Media::Video(frame, at)) => self.send_video(&frame, at, shared),
                Ok(Media::Audio(frame, at)) => self.send_audio(&frame, at),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
            if let Err(e) = self.rtc.handle_input(Input::Timeout(Instant::now())) {
                return Some(format!("{e}"));
            }
            self.meter.publish(shared);
        }
        None
    }

    /// Ends the session on the server (best effort) and stops reading.
    fn close(&mut self) {
        if let Some((server, path)) = self.resource.take() {
            let mut headers = Vec::new();
            if let Some(b) = self.bearer.as_deref() {
                headers.push(("Authorization", b));
            }
            let _ = self.web.send(
                &server,
                "DELETE",
                &path,
                &headers,
                b"",
                Duration::from_secs(2),
            );
        }
        self.rtc.disconnect();
        self.reader_stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.reader.take() {
            let _ = t.join();
        }
    }

    fn sent_media(&self) -> bool {
        self.meter.sent_media
    }
}

impl Session {
    /// Sends what str0m wanted sent, as fast as the pacer allows.
    fn send_paced(&mut self) {
        while !self.paced.is_empty() && self.pacer.ready() {
            let (packet, to) = self.paced.pop_front().unwrap();
            self.pacer.sent(packet.len());
            let _ = self.socket.send_to(&packet, to);
        }
    }

    /// Runs str0m until it wants input: queues what it wants sent, handles its events.
    fn drive(&mut self, shared: &Shared) -> Result<(), String> {
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(_)) => return Ok(()),
                Ok(Output::Transmit(t)) => {
                    self.paced.push_back((t.contents.to_vec(), t.destination));
                }
                Ok(Output::Event(event)) => match event {
                    Event::Connected => {
                        self.connected = true;
                        shared.want_keyframe();
                        shared.sending();
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        return Err("the connection to the server was lost".into());
                    }
                    Event::KeyframeRequest(_) => shared.keyframe_requested(),
                    _ => {}
                },
                Err(e) => return Err(format!("{e}")),
            }
        }
    }

    fn send_video(&mut self, frame: &VideoFrame, at: Instant, shared: &Shared) {
        if !self.connected || !self.gate.video(frame, at, shared, &mut self.meter) {
            return;
        }
        let Some(writer) = self.rtc.writer(self.video_mid) else {
            return;
        };
        let pt = match self.video_pt {
            Some(pt) => pt,
            None => match rtc::choose_h264(writer.payload_params(), H264_PROFILE_HIGH) {
                Some(pt) => *self.video_pt.insert(pt),
                None => return,
            },
        };
        let writer = match frame.captured {
            Some(capture_time) => writer.abs_capture_time(AbsCaptureTime {
                capture_time,
                clock_offset: None,
            }),
            None => writer,
        };
        let rtp = (at.saturating_duration_since(self.started).as_nanos() * 9 / 100_000) as u64;
        if writer
            .write(
                pt,
                at,
                MediaTime::new(rtp, Frequency::NINETY_KHZ),
                frame.data.clone(),
            )
            .is_ok()
        {
            self.meter.frame(frame.data.len());
            self.pacer.media(frame.data.len());
        }
    }

    fn send_audio(&mut self, frame: &AudioFrame, at: Instant) {
        if !self.connected || !self.gate.audio(at) {
            return;
        }
        let Some(writer) = self.rtc.writer(self.audio_mid) else {
            return;
        };
        let pt = match self.opus_pt {
            Some(pt) => pt,
            None => match rtc::opus_pt(writer.payload_params()) {
                Some(pt) => *self.opus_pt.insert(pt),
                None => return,
            },
        };
        let time = MediaTime::new(frame.rtp_time, Frequency::FORTY_EIGHT_KHZ);
        if writer
            .write(pt, Instant::now(), time, frame.data.clone())
            .is_ok()
        {
            self.meter.bytes(frame.data.len());
            self.pacer.media(frame.data.len());
        }
    }
}

/// The session's address from a `Location` header: a full URL, or a path on the server.
fn resource(server: &Server, location: &str) -> Option<(Server, String)> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let parsed = Server::parse(location).ok()?;
        let path = parsed.prefix.clone();
        return Some((
            Server {
                prefix: String::new(),
                ..parsed
            },
            path,
        ));
    }
    let path = if location.starts_with('/') {
        location.to_string()
    } else {
        let base = server.prefix.rsplit_once('/').map_or("", |(b, _)| b);
        format!("{base}/{location}")
    };
    Some((
        Server {
            prefix: String::new(),
            ..server.clone()
        },
        path,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_addresses_resolve_against_the_endpoint() {
        let endpoint = Server::parse("https://live.example.com/whip/endpoint/abc").unwrap();
        let (server, path) = resource(&endpoint, "/whip/resource/1").unwrap();
        assert_eq!(
            (server.host.as_str(), server.prefix.as_str(), path.as_str()),
            ("live.example.com", "", "/whip/resource/1")
        );
        let (_, path) = resource(&endpoint, "resource/2").unwrap();
        assert_eq!(path, "/whip/endpoint/resource/2");
        let (server, path) = resource(&endpoint, "https://other.example.com:8443/r/3").unwrap();
        assert_eq!(
            (server.host.as_str(), server.port, path.as_str()),
            ("other.example.com", 8443, "/r/3")
        );
    }
}
