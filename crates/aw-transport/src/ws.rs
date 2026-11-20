//! A WebSocket client (RFC 6455) over TCP or the system's TLS ([`crate::tls`]), for the
//! streaming services' event sockets. Our own code: the opening handshake with its
//! accept check, masked frames out, fragments put back together, pings answered, and
//! the closing handshake. No extensions and no subprotocols are asked for.
//!
//! [`WebSocket::read`] waits at most the time it is given, so one thread can read a
//! socket and still notice that it was asked to stop, or that the server went quiet.
//! Windows rounds a socket wait under half a second up to about that, so a short wait
//! can come back that much late.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use aw_turn::crypto::{base64, sha1};

use crate::tls::TlsStream;

/// The most one message may hold, fragments together. Chat and event messages are a few
/// kilobytes; a server that sends more than this is not one of ours.
pub const MOST_MESSAGE: usize = 1024 * 1024;
/// The most the answer to the opening request may hold.
const MOST_HEAD: usize = 16 * 1024;
/// The value every server adds to the key before hashing it (RFC 6455, 1.3).
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const CONTINUATION: u8 = 0x0;
const TEXT: u8 = 0x1;
const BINARY: u8 = 0x2;
const CLOSE: u8 = 0x8;
const PING: u8 = 0x9;
const PONG: u8 = 0xA;

/// A whole message from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
}

/// What [`WebSocket::read`] came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read1 {
    Message(Message),
    /// Nothing whole arrived within the wait.
    Nothing,
    /// The server closed the socket, with its code and reason when it gave them.
    Closed { code: Option<u16>, reason: String },
}

/// `ws://host[:port]/path` or `wss://host[:port]/path`, split up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// The path with its query, always starting with `/`.
    pub path: String,
}

impl Address {
    pub fn parse(url: &str) -> Result<Self> {
        let url = url.trim();
        let (secure, rest) = if let Some(rest) = url.strip_prefix("wss://") {
            (true, rest)
        } else if let Some(rest) = url.strip_prefix("ws://") {
            (false, rest)
        } else {
            bail!("a WebSocket address starts with ws:// or wss://");
        };
        let (authority, path) = match rest.find(['/', '?']) {
            Some(at) if rest.as_bytes()[at] == b'/' => (&rest[..at], rest[at..].to_string()),
            Some(at) => (&rest[..at], format!("/{}", &rest[at..])),
            None => (rest, "/".to_string()),
        };
        if authority.contains('@') {
            bail!("a WebSocket address cannot carry a user name");
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.ends_with(']') || !port.contains(']') => {
                let port: u16 = port.parse().context("the port is not a number")?;
                (host, port)
            }
            _ => (authority, if secure { 443 } else { 80 }),
        };
        if host.is_empty() || port == 0 {
            bail!("the WebSocket address has no host");
        }
        if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
            bail!("the WebSocket address has a space or control character in it");
        }
        Ok(Self {
            secure,
            host: host.to_string(),
            port,
            path,
        })
    }

    /// The `Host` header: the port only when it is not the scheme's own.
    fn host_header(&self) -> String {
        let usual = if self.secure { 443 } else { 80 };
        if self.port == usual {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream>),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Stream {
    /// The socket that is read. A read timeout has to be set on this very handle:
    /// Windows keeps it with the handle, not with the connection.
    fn socket(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.socket(),
        }
    }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.write_all(data),
            Stream::Tls(s) => {
                s.write_all(data)?;
                s.flush()
            }
        }
    }
}

/// An open WebSocket. Used from one thread.
pub struct WebSocket {
    stream: Stream,
    /// The same socket, for shutting it.
    tcp: TcpStream,
    frames: Frames,
    /// We sent our Close.
    closing: bool,
    /// The closing handshake is over, or the socket failed.
    done: bool,
}

impl WebSocket {
    /// Connects and does the opening handshake, each step within `timeout`.
    pub fn connect(url: &str, timeout: Duration) -> Result<Self> {
        Self::connect_with(url, &[], timeout)
    }

    /// As [`connect`](Self::connect), with more request headers (name, value).
    pub fn connect_with(url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<Self> {
        let address = Address::parse(url)?;
        let mut last = anyhow!("{} has no address", address.host);
        let mut tcp = None;
        let addresses = (address.host.trim_matches(['[', ']']), address.port)
            .to_socket_addrs()
            .with_context(|| format!("could not find {}", address.host))?;
        for a in addresses {
            match TcpStream::connect_timeout(&a, timeout) {
                Ok(s) => {
                    tcp = Some(s);
                    break;
                }
                Err(e) => last = anyhow!("could not reach {}: {e}", address.host),
            }
        }
        let Some(tcp) = tcp else { return Err(last) };
        tcp.set_nodelay(true).ok();
        tcp.set_read_timeout(Some(timeout))?;
        tcp.set_write_timeout(Some(timeout))?;
        let own = tcp.try_clone()?;
        let mut stream = if address.secure {
            Stream::Tls(Box::new(TlsStream::connect(tcp, &address.host)?))
        } else {
            Stream::Plain(tcp)
        };

        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("no random numbers: {e}"))?;
        let key = base64(&nonce);
        let mut request = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n",
            address.path,
            address.host_header()
        );
        for (name, value) in headers {
            if name.bytes().chain(value.bytes()).any(|b| b == b'\r' || b == b'\n') {
                bail!("a request header has a line break in it");
            }
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream.send(request.as_bytes())?;

        // The answer's head, and whatever frames came right behind it.
        let started = Instant::now();
        let mut head = Vec::new();
        let end = loop {
            if let Some(at) = find(&head, b"\r\n\r\n") {
                break at + 4;
            }
            if head.len() > MOST_HEAD {
                bail!("the server's answer to the WebSocket request is too long");
            }
            if started.elapsed() > timeout {
                bail!("the server did not answer the WebSocket request in time");
            }
            let mut buf = [0u8; 4096];
            match stream.read(&mut buf) {
                Ok(0) => bail!("the server closed the connection before answering"),
                Ok(n) => head.extend_from_slice(&buf[..n]),
                Err(e) if waiting(&e) => {
                    bail!("the server did not answer the WebSocket request in time")
                }
                Err(e) => return Err(e.into()),
            }
        };
        check_answer(&head[..end], &key)?;
        let mut frames = Frames::default();
        frames.feed(&head[end..]);
        Ok(Self {
            stream,
            tcp: own,
            frames,
            closing: false,
            done: false,
        })
    }

    /// The next whole message, waiting at most `wait` for it. Pings are answered and
    /// pongs dropped on the way.
    pub fn read(&mut self, wait: Duration) -> Result<Read1> {
        if self.done {
            bail!("the WebSocket is closed");
        }
        let until = Instant::now() + wait;
        loop {
            while let Some(frame) = self.frames.next().inspect_err(|_| self.fail())? {
                match frame {
                    Frame::Message(m) => return Ok(Read1::Message(m)),
                    Frame::Ping(data) => self.send_frame(PONG, &data)?,
                    Frame::Pong => {}
                    Frame::Close { code, reason } => {
                        // Answer with the same code, unless the Close was ours coming back.
                        if !self.closing {
                            let body = code.map(|c| c.to_be_bytes().to_vec()).unwrap_or_default();
                            let _ = self.send_frame(CLOSE, &body);
                        }
                        self.fail();
                        return Ok(Read1::Closed { code, reason });
                    }
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(Read1::Nothing);
            }
            // A zero timeout would mean "wait for ever" to the socket.
            self.stream
                .socket()
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            let mut buf = [0u8; 16 * 1024];
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.fail();
                    return Ok(Read1::Closed {
                        code: None,
                        reason: String::new(),
                    });
                }
                Ok(n) => self.frames.feed(&buf[..n]),
                Err(e) if waiting(&e) => return Ok(Read1::Nothing),
                Err(e) => {
                    self.fail();
                    return Err(e.into());
                }
            }
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<()> {
        self.send_frame(TEXT, text.as_bytes())
    }

    pub fn send_binary(&mut self, data: &[u8]) -> Result<()> {
        self.send_frame(BINARY, data)
    }

    /// An unasked Pong: a keepalive that servers which refuse other messages still take.
    pub fn send_pong(&mut self) -> Result<()> {
        self.send_frame(PONG, &[])
    }

    /// Starts the closing handshake (code 1000). The server's Close then comes out of
    /// [`read`](Self::read); a caller that will not read again can just drop the socket.
    pub fn close(&mut self) -> Result<()> {
        if self.closing || self.done {
            return Ok(());
        }
        self.send_frame(CLOSE, &1000u16.to_be_bytes())?;
        self.closing = true;
        Ok(())
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        if self.done {
            bail!("the WebSocket is closed");
        }
        if self.closing && opcode != CLOSE {
            bail!("the WebSocket is closing");
        }
        let mut mask = [0u8; 4];
        getrandom::fill(&mut mask).map_err(|e| anyhow!("no random numbers: {e}"))?;
        let frame = encode(opcode, payload, mask);
        if let Err(e) = self.stream.send(&frame) {
            self.fail();
            return Err(e.into());
        }
        Ok(())
    }

    fn fail(&mut self) {
        self.done = true;
        let _ = self.tcp.shutdown(std::net::Shutdown::Both);
    }
}

/// A read that ran out of time, as Windows (`TimedOut`) and Unix (`WouldBlock`) say it.
fn waiting(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// What the server must answer to `key`.
fn accept_for(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

/// Checks the answer to the opening request: 101, the upgrade headers, and the accept
/// value made from our key.
fn check_answer(head: &[u8], key: &str) -> Result<()> {
    let head = std::str::from_utf8(head).context("the server's answer is not text")?;
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let mut parts = status.split(' ');
    let version = parts.next().unwrap_or_default();
    let code = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        bail!("the server did not answer as a web server");
    }
    if code != "101" {
        bail!("the server refused the WebSocket (HTTP {code})");
    }
    let (mut upgrade, mut connection, mut accept) = (false, false, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
            "connection" => {
                connection = value
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
            }
            "sec-websocket-accept" => accept = Some(value.to_string()),
            "sec-websocket-extensions" if !value.is_empty() => {
                bail!("the server turned on a WebSocket extension that was not asked for")
            }
            _ => {}
        }
    }
    if !upgrade || !connection {
        bail!("the server did not switch to WebSocket");
    }
    if accept.as_deref() != Some(accept_for(key).as_str()) {
        bail!("the server's WebSocket answer does not match the request");
    }
    Ok(())
}

/// One client frame: final, masked.
fn encode(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | opcode);
    match payload.len() {
        n if n < 126 => frame.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    frame
}

#[derive(Debug, PartialEq, Eq)]
enum Frame {
    Message(Message),
    Ping(Vec<u8>),
    Pong,
    Close { code: Option<u16>, reason: String },
}

/// Bytes from the server in, whole frames out, with a fragmented message put together.
#[derive(Default)]
struct Frames {
    buf: Vec<u8>,
    /// A message whose last fragment has not come: its opcode and what came so far.
    partial: Option<(u8, Vec<u8>)>,
}

impl Frames {
    fn feed(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// The next whole frame in the buffer, `None` when more bytes are needed.
    fn next(&mut self) -> Result<Option<Frame>> {
        loop {
            let Some((fin, opcode, payload)) = self.take()? else {
                return Ok(None);
            };
            match opcode {
                PING => return Ok(Some(Frame::Ping(payload))),
                PONG => return Ok(Some(Frame::Pong)),
                CLOSE => {
                    if payload.len() == 1 {
                        bail!("the server sent a broken Close");
                    }
                    let code = (payload.len() >= 2)
                        .then(|| u16::from_be_bytes([payload[0], payload[1]]));
                    let reason = String::from_utf8_lossy(payload.get(2..).unwrap_or_default())
                        .into_owned();
                    return Ok(Some(Frame::Close { code, reason }));
                }
                TEXT | BINARY => {
                    if self.partial.is_some() {
                        bail!("the server started a message inside another");
                    }
                    if fin {
                        return Ok(Some(Frame::Message(message(opcode, payload)?)));
                    }
                    self.partial = Some((opcode, payload));
                }
                CONTINUATION => {
                    let Some((first, mut whole)) = self.partial.take() else {
                        bail!("the server continued a message it never started");
                    };
                    if whole.len() + payload.len() > MOST_MESSAGE {
                        bail!("the server sent a message that is too long");
                    }
                    whole.extend_from_slice(&payload);
                    if fin {
                        return Ok(Some(Frame::Message(message(first, whole)?)));
                    }
                    self.partial = Some((first, whole));
                }
                other => bail!("the server sent an unknown kind of frame ({other:#x})"),
            }
        }
    }

    /// Cuts one frame off the front of the buffer: final?, opcode, payload.
    fn take(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>> {
        let b = &self.buf;
        if b.len() < 2 {
            return Ok(None);
        }
        if b[0] & 0x70 != 0 {
            bail!("the server used a WebSocket extension that was not asked for");
        }
        let (fin, opcode) = (b[0] & 0x80 != 0, b[0] & 0x0f);
        if b[1] & 0x80 != 0 {
            bail!("the server masked a frame");
        }
        let (length, head) = match b[1] & 0x7f {
            126 => {
                if b.len() < 4 {
                    return Ok(None);
                }
                (u16::from_be_bytes([b[2], b[3]]) as u64, 4)
            }
            127 => {
                if b.len() < 10 {
                    return Ok(None);
                }
                (u64::from_be_bytes(b[2..10].try_into().unwrap()), 10)
            }
            n => (n as u64, 2),
        };
        if opcode >= 0x8 && (!fin || length > 125) {
            bail!("the server sent a broken control frame");
        }
        if length > MOST_MESSAGE as u64 {
            bail!("the server sent a message that is too long");
        }
        let length = length as usize;
        if b.len() < head + length {
            return Ok(None);
        }
        let payload = b[head..head + length].to_vec();
        self.buf.drain(..head + length);
        Ok(Some((fin, opcode, payload)))
    }
}

fn message(opcode: u8, payload: Vec<u8>) -> Result<Message> {
    Ok(if opcode == TEXT {
        Message::Text(String::from_utf8(payload).context("the server sent text that is not UTF-8")?)
    } else {
        Message::Binary(payload)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    /// A server frame: unmasked.
    fn server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut f = vec![if fin { 0x80 } else { 0 } | opcode];
        match payload.len() {
            n if n < 126 => f.push(n as u8),
            n if n <= u16::MAX as usize => {
                f.push(126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(payload);
        f
    }

    /// Reads one client frame off a socket: opcode and unmasked payload.
    fn client_frame(s: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut h = [0u8; 2];
        s.read_exact(&mut h).unwrap();
        assert!(h[1] & 0x80 != 0, "a client frame must be masked");
        let length = match h[1] & 0x7f {
            126 => {
                let mut l = [0u8; 2];
                s.read_exact(&mut l).unwrap();
                u16::from_be_bytes(l) as usize
            }
            127 => {
                let mut l = [0u8; 8];
                s.read_exact(&mut l).unwrap();
                u64::from_be_bytes(l) as usize
            }
            n => n as usize,
        };
        let mut mask = [0u8; 4];
        s.read_exact(&mut mask).unwrap();
        let mut payload = vec![0u8; length];
        s.read_exact(&mut payload).unwrap();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        (h[0] & 0x0f, payload)
    }

    /// A one-connection server: does the handshake (answering `accept`, or the right
    /// value when `None`), then hands the socket to `then`.
    fn server(
        accept: Option<&'static str>,
        then: impl FnOnce(TcpStream) + Send + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while find(&head, b"\r\n\r\n").is_none() {
                let mut b = [0u8; 1024];
                let n = s.read(&mut b).unwrap();
                head.extend_from_slice(&b[..n]);
            }
            let head = String::from_utf8(head).unwrap();
            assert!(head.starts_with("GET /chat?x=1 HTTP/1.1\r\n"));
            let key = head
                .lines()
                .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap();
            let accept = accept.map(str::to_string).unwrap_or_else(|| accept_for(key));
            s.write_all(
                format!(
                    "HTTP/1.1 101 Switching Protocols\r\nupgrade: WebSocket\r\n\
                     Connection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
            then(s);
        });
        format!("ws://127.0.0.1:{port}/chat?x=1")
    }

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn the_accept_value_is_the_rfcs() {
        // The example in RFC 6455, 1.3.
        assert_eq!(
            accept_for("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn addresses_are_split() {
        let a = Address::parse("wss://eventsub.wss.twitch.tv/ws?keepalive_timeout_seconds=30")
            .unwrap();
        assert!(a.secure);
        assert_eq!(a.host, "eventsub.wss.twitch.tv");
        assert_eq!(a.port, 443);
        assert_eq!(a.path, "/ws?keepalive_timeout_seconds=30");
        assert_eq!(a.host_header(), "eventsub.wss.twitch.tv");
        let a = Address::parse("ws://127.0.0.1:9001").unwrap();
        assert_eq!((a.port, a.path.as_str()), (9001, "/"));
        assert_eq!(a.host_header(), "127.0.0.1:9001");
        let a = Address::parse("ws://host?x=1").unwrap();
        assert_eq!(a.path, "/?x=1");
        assert!(Address::parse("https://host/").is_err());
        assert!(Address::parse("ws://user@host/").is_err());
        assert!(Address::parse("ws:///path").is_err());
        assert!(Address::parse("ws://host/a b").is_err());
    }

    #[test]
    fn text_goes_both_ways() {
        let url = server(None, |mut s| {
            let (opcode, payload) = client_frame(&mut s);
            assert_eq!(opcode, TEXT);
            s.write_all(&server_frame(true, TEXT, &payload)).unwrap();
            // A long one, to use the 16-bit and 64-bit lengths.
            let (_, payload) = client_frame(&mut s);
            s.write_all(&server_frame(true, BINARY, &payload)).unwrap();
            let (_, payload) = client_frame(&mut s);
            s.write_all(&server_frame(true, BINARY, &payload)).unwrap();
        });
        let mut ws = WebSocket::connect(&url, WAIT).unwrap();
        ws.send_text("héllo").unwrap();
        assert_eq!(
            ws.read(WAIT).unwrap(),
            Read1::Message(Message::Text("héllo".into()))
        );
        for size in [300usize, 70_000] {
            let data: Vec<u8> = (0..size).map(|i| i as u8).collect();
            ws.send_binary(&data).unwrap();
            assert_eq!(ws.read(WAIT).unwrap(), Read1::Message(Message::Binary(data)));
        }
    }

    #[test]
    fn fragments_are_joined_and_pings_answered_between_them() {
        let url = server(None, |mut s| {
            let mut out = server_frame(false, TEXT, b"one ");
            out.extend(server_frame(true, PING, b"hi"));
            out.extend(server_frame(false, CONTINUATION, b"two "));
            out.extend(server_frame(true, CONTINUATION, b"three"));
            // In small pieces, so frames arrive split.
            for piece in out.chunks(3) {
                s.write_all(piece).unwrap();
                s.flush().unwrap();
            }
            assert_eq!(client_frame(&mut s), (PONG, b"hi".to_vec()));
        });
        let mut ws = WebSocket::connect(&url, WAIT).unwrap();
        assert_eq!(
            ws.read(WAIT).unwrap(),
            Read1::Message(Message::Text("one two three".into()))
        );
    }

    #[test]
    fn a_quiet_socket_gives_nothing_and_stays_open() {
        let url = server(None, |mut s| {
            // Longer than the half second Windows makes of a short wait.
            thread::sleep(Duration::from_millis(1200));
            s.write_all(&server_frame(true, TEXT, b"late")).unwrap();
            thread::sleep(Duration::from_millis(200));
        });
        let mut ws = WebSocket::connect(&url, WAIT).unwrap();
        assert_eq!(ws.read(Duration::from_millis(50)).unwrap(), Read1::Nothing);
        assert_eq!(
            ws.read(WAIT).unwrap(),
            Read1::Message(Message::Text("late".into()))
        );
    }

    #[test]
    fn the_servers_close_is_answered() {
        let url = server(None, |mut s| {
            let mut body = 4004u16.to_be_bytes().to_vec();
            body.extend_from_slice(b"reconnect");
            s.write_all(&server_frame(true, CLOSE, &body)).unwrap();
            assert_eq!(client_frame(&mut s), (CLOSE, 4004u16.to_be_bytes().to_vec()));
        });
        let mut ws = WebSocket::connect(&url, WAIT).unwrap();
        assert_eq!(
            ws.read(WAIT).unwrap(),
            Read1::Closed {
                code: Some(4004),
                reason: "reconnect".into()
            }
        );
        assert!(ws.read(WAIT).is_err());
        assert!(ws.send_text("x").is_err());
    }

    #[test]
    fn our_close_is_sent_once() {
        let url = server(None, |mut s| {
            assert_eq!(client_frame(&mut s), (CLOSE, 1000u16.to_be_bytes().to_vec()));
            s.write_all(&server_frame(true, CLOSE, &1000u16.to_be_bytes()))
                .unwrap();
            // Nothing more may come: the client must not answer its own Close.
            let mut b = [0u8; 1];
            assert_eq!(s.read(&mut b).unwrap_or(0), 0);
        });
        let mut ws = WebSocket::connect(&url, WAIT).unwrap();
        ws.close().unwrap();
        assert!(ws.send_text("x").is_err());
        assert!(matches!(
            ws.read(WAIT).unwrap(),
            Read1::Closed {
                code: Some(1000),
                ..
            }
        ));
    }

    #[test]
    fn a_dropped_connection_reads_as_closed() {
        let url = server(None, drop);
        let mut ws = WebSocket::connect(&url, WAIT).unwrap();
        assert_eq!(
            ws.read(WAIT).unwrap(),
            Read1::Closed {
                code: None,
                reason: String::new()
            }
        );
    }

    #[test]
    fn a_wrong_accept_is_refused() {
        let url = server(Some("AAAAAAAAAAAAAAAAAAAAAAAAAAA="), |_| {});
        assert!(WebSocket::connect(&url, WAIT).is_err());
    }

    #[test]
    fn answers_that_are_not_an_upgrade_are_refused() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let ok = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept_for(key)
        );
        assert!(check_answer(ok.as_bytes(), key).is_ok());
        assert!(check_answer(ok.replace("101", "403").as_bytes(), key).is_err());
        assert!(check_answer(ok.replace("Upgrade: websocket\r\n", "").as_bytes(), key).is_err());
        assert!(check_answer(ok.replace("Connection: Upgrade\r\n", "").as_bytes(), key).is_err());
        let extended = ok.replace(
            "\r\n\r\n",
            "\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n",
        );
        assert!(check_answer(extended.as_bytes(), key).is_err());
        assert!(check_answer(b"\xff\xfe", key).is_err());
    }

    #[test]
    fn broken_frames_are_refused() {
        let refuse = |bytes: &[u8]| {
            let mut f = Frames::default();
            f.feed(bytes);
            assert!(f.next().is_err(), "{bytes:02x?}");
        };
        refuse(&[0x81, 0x80, 0, 0, 0, 0]); // masked by the server
        refuse(&[0xC1, 0x00]); // a reserved bit
        refuse(&[0x83, 0x00]); // an unknown opcode
        refuse(&[0x09, 0x00]); // a fragmented ping
        refuse(&[0x80, 0x00]); // a continuation of nothing
        refuse(&[0x88, 0x01, 0x03]); // a Close with half a code
        refuse(&[0x81, 0x02, 0xff, 0xfe]); // text that is not UTF-8
        let mut long = vec![0x82, 127];
        long.extend_from_slice(&(MOST_MESSAGE as u64 + 1).to_be_bytes());
        refuse(&long);
        let mut ping = vec![0x89, 126, 0, 126];
        ping.extend_from_slice(&[0; 126]);
        refuse(&ping);
        let mut nested = server_frame(false, TEXT, b"a");
        nested.extend(server_frame(true, TEXT, b"b"));
        refuse(&nested);

        // Fragments may not add up past the limit either.
        let mut f = Frames::default();
        f.feed(&server_frame(false, BINARY, &vec![0; MOST_MESSAGE]));
        assert_eq!(f.next().unwrap(), None);
        f.feed(&server_frame(true, CONTINUATION, &[0]));
        assert!(f.next().is_err());
    }

    #[test]
    fn random_bytes_never_panic() {
        // xorshift64 with a fixed seed: the same inputs every run.
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..20_000 {
            let mut f = Frames::default();
            let length = (next() % 40) as usize;
            let mut bytes: Vec<u8> = (0..length).map(|_| next() as u8).collect();
            // Often a believable start, so the parser gets past the first checks.
            if next() % 2 == 0 && bytes.len() >= 2 {
                bytes[0] &= 0x8f;
                bytes[1] &= 0x7f;
            }
            for piece in bytes.chunks(1 + (next() % 7) as usize) {
                f.feed(piece);
                while let Ok(Some(_)) = f.next() {}
            }
            let _ = check_answer(&bytes, "key");
            let _ = Address::parse(&String::from_utf8_lossy(&bytes));
        }
    }

    /// The real thing: Twitch's event socket says welcome within its ten seconds.
    /// Needs the internet: `cargo test -p aw-transport ws -- --ignored`.
    #[test]
    #[ignore]
    fn twitch_says_welcome() {
        let mut ws = WebSocket::connect("wss://eventsub.wss.twitch.tv/ws", WAIT).unwrap();
        let Read1::Message(Message::Text(text)) = ws.read(WAIT).unwrap() else {
            panic!("no welcome");
        };
        assert!(text.contains("session_welcome"), "{text}");
    }
}
