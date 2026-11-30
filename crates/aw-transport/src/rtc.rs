//! Pieces shared by the WebRTC host and viewer: configuration, addresses, and a thread
//! that reads the UDP socket so the session thread can wait on one channel for both
//! network input and media to send.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use str0m::RtcConfig;
use str0m::format::{Codec, PayloadParams};
use str0m::media::Pt;
use str0m::rtp::Extension;

/// H.264 High, which the hardware encoders produce.
pub const H264_PROFILE_HIGH: u8 = 100;

/// One received datagram, handed from the reader thread to the session thread.
pub struct Datagram {
    pub contents: Vec<u8>,
    pub source: SocketAddr,
    /// The address of the socket it arrived on (there may be one per address family).
    pub local: SocketAddr,
    pub at: Instant,
}

/// Both ends use the same configuration so the extensions line up.
pub fn config() -> RtcConfig {
    str0m::crypto::from_feature_flags().install_process_default();
    RtcConfig::new()
        .clear_codecs()
        .enable_h264(true)
        // HEVC too: a share goes out in it when the one sharing encodes it (a plugin's
        // encoder) and the one watching can decode it (a plugin's decoder).
        .enable_h265(true)
        .enable_opus(true, false)
        // The host stamps every frame with its capture time, so the viewer can show how
        // far behind the host's screen it is.
        .set_extension(14, Extension::AbsoluteCaptureTime)
        // A keyframe can span hundreds of packets; str0m must be able to hold all of
        // them while it reassembles the frame (the default of 30 is for small frames).
        .set_reordering_size_video(4096)
}

/// The address other machines would reach us on: the interface the OS routes outbound
/// traffic through. No packet is sent. Falls back to loopback without a network.
pub fn host_ip() -> IpAddr {
    route_to(SocketAddr::from(([8, 8, 8, 8], 80))).unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
}

/// The local address the OS would use to reach `remote`. No packet is sent.
pub fn route_to(remote: SocketAddr) -> Option<IpAddr> {
    let any = if remote.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = UdpSocket::bind(any).ok()?;
    socket.connect(remote).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

/// This PC's IPv6 address on the internet, if it has one: the one the OS would send
/// from to a public IPv6 host, when that is not a private or link-local address. Two
/// PCs that both have one reach each other without any router in the way.
pub fn host_ip6() -> Option<IpAddr> {
    let remote: SocketAddr = "[2001:4860:4860::8888]:80".parse().ok()?;
    route_to(remote).filter(|ip| match ip {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            // Not a private or local one, and not a tunnel (Teredo 2001:0::/32, 6to4
            // 2002::/16), which other PCs mostly cannot reach from outside.
            !crate::nat::is_local_network(*ip) && !(s[0] == 0x2001 && s[1] == 0) && s[0] != 0x2002
        }
        IpAddr::V4(_) => false,
    })
}

/// Reads datagrams until `stop` is set or `deliver` returns false.
pub fn spawn_reader(
    socket: UdpSocket,
    stop: Arc<AtomicBool>,
    name: &str,
    mut deliver: impl FnMut(Datagram) -> bool + Send + 'static,
) -> Result<JoinHandle<()>> {
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    let local = socket.local_addr()?;
    Ok(thread::Builder::new().name(name.into()).spawn(move || {
        let mut buf = vec![0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            match socket.recv_from(&mut buf) {
                Ok((n, source)) => {
                    let datagram = Datagram {
                        contents: buf[..n].to_vec(),
                        source,
                        local,
                        at: Instant::now(),
                    };
                    if !deliver(datagram) {
                        break;
                    }
                }
                // ConnectionReset: Windows reports ICMP "port unreachable" from an
                // earlier send, e.g. to a viewer that has gone. Not fatal.
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionReset
                    ) => {}
                Err(_) => break,
            }
        }
    })?)
}

/// The negotiated H.264 payload type for `profile_idc` with packetization-mode=1, or any
/// H.264 with packetization-mode=1 if that profile was not offered.
pub fn choose_h264<'a>(
    params: impl Iterator<Item = &'a PayloadParams>,
    profile_idc: u8,
) -> Option<Pt> {
    let mut fallback = None;
    for p in params {
        let spec = p.spec();
        if spec.codec != Codec::H264 || spec.format.packetization_mode != Some(1) {
            continue;
        }
        let plid = spec.format.profile_level_id.unwrap_or(0);
        if (plid >> 16) as u8 == profile_idc {
            return Some(p.pt());
        }
        fallback.get_or_insert(p.pt());
    }
    fallback
}

/// The negotiated HEVC payload type, if the other end takes HEVC.
pub fn choose_h265<'a>(mut params: impl Iterator<Item = &'a PayloadParams>) -> Option<Pt> {
    params.find(|p| p.spec().codec == Codec::H265).map(|p| p.pt())
}

pub fn opus_pt<'a>(mut params: impl Iterator<Item = &'a PayloadParams>) -> Option<Pt> {
    params
        .find(|p| p.spec().codec == Codec::Opus)
        .map(|p| p.pt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_found_for_either_address_family() {
        let v4 = route_to("8.8.8.8:80".parse().unwrap());
        assert!(v4.is_none_or(|ip| ip.is_ipv4()));
        let v6 = route_to("[2001:4860:4860::8888]:80".parse().unwrap());
        assert!(v6.is_none_or(|ip| ip.is_ipv6()));
        // A global IPv6 address, when this PC has one, is never a private or local one.
        if let Some(ip) = host_ip6() {
            assert!(ip.is_ipv6());
            assert!(!crate::nat::is_local_network(ip));
            println!("this PC's IPv6 address on the internet: {ip}");
        } else {
            println!("this PC has no IPv6 address on the internet");
        }
    }
}
