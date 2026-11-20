//! IP cameras by link: `http://` or `https://` (Windows' own TLS), giving MJPEG
//! (`multipart/x-mixed-replace`, a JPEG per part), MPEG-TS, or a single JPEG that is
//! fetched again a few times a second. A user name and password in the link are sent as
//! the camera asks (Basic or Digest). A camera that cannot be reached or stops sending is
//! tried again with a growing wait.
//!
//! Also the small HTTP client the GoPro control uses.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use super::demux::TsDemux;
use super::{Feed, Media, since_us};
use crate::srt::percent_decode;
use crate::tls::TlsStream;

/// Waits between tries, growing; back to the first after a good while of pictures.
const BACKOFF: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
    Duration::from_secs(30),
];
const CONNECT_LIMIT: Duration = Duration::from_secs(5);
/// A camera that sends nothing for this long has stopped.
const SILENCE: Duration = Duration::from_secs(10);
const MAX_HEADER: usize = 16 * 1024;
const MAX_PICTURE: usize = 16 << 20;
/// How often a camera that gives single pictures is asked for the next.
const SNAPSHOT_EVERY: Duration = Duration::from_millis(200);
const MAX_REDIRECTS: usize = 3;

/// A camera's link taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// The path and query, from the first `/`.
    pub path: String,
    pub user: Option<String>,
    pub password: Option<String>,
}

impl CameraUrl {
    pub fn parse(url: &str) -> Result<Self> {
        let url = url.trim();
        let lower = url.to_ascii_lowercase();
        let (tls, rest) = if let Some(rest) = lower.strip_prefix("https://") {
            (true, &url[url.len() - rest.len()..])
        } else if let Some(rest) = lower.strip_prefix("http://") {
            (false, &url[url.len() - rest.len()..])
        } else if lower.starts_with("rtsp://") {
            bail!(
                "RTSP links are not supported yet: use the camera's http:// link for MJPEG or MPEG-TS"
            );
        } else {
            bail!("a camera link starts with http:// or https://");
        };
        let (authority, path) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let path = if path.starts_with('?') {
            format!("/{path}")
        } else {
            path.split('#').next().unwrap_or("/").to_string()
        };
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((u, h)) => (Some(u), h),
            None => (None, authority),
        };
        let (user, password) = match userinfo {
            Some(u) => match u.split_once(':') {
                Some((user, pass)) => (Some(percent_decode(user)), Some(percent_decode(pass))),
                None => (Some(percent_decode(u)), None),
            },
            None => (None, None),
        };
        let default_port = if tls { 443 } else { 80 };
        let port_number = |p: &str| {
            p.parse::<u16>()
                .map_err(|_| anyhow!("\"{p}\" is not a port number"))
        };
        let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
            let (host, after) = v6
                .split_once(']')
                .ok_or_else(|| anyhow!("the link's IPv6 address has no closing bracket"))?;
            match after.strip_prefix(':') {
                Some(p) => (host, port_number(p)?),
                None => (host, default_port),
            }
        } else {
            match hostport.split_once(':') {
                Some((h, p)) => (h, port_number(p)?),
                None => (hostport, default_port),
            }
        };
        if host.is_empty() {
            bail!("the link has no camera address");
        }
        Ok(Self {
            tls,
            host: host.to_string(),
            port,
            path,
            user: user.filter(|u| !u.is_empty()),
            password,
        })
    }

    fn default_port(&self) -> u16 {
        if self.tls { 443 } else { 80 }
    }

    fn authority(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == self.default_port() {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// The link for people: the password left out.
    pub fn display(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        let user = match (&self.user, &self.password) {
            (Some(u), Some(_)) => format!("{u}:•••@"),
            (Some(u), None) => format!("{u}@"),
            _ => String::new(),
        };
        format!("{scheme}://{user}{}{}", self.authority(), self.path)
    }

    /// Where a redirect points, from this link.
    fn follow(&self, location: &str) -> Result<Self> {
        let lower = location.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let mut next = Self::parse(location)?;
            let same_camera = next.user.is_none() && next.host == self.host;
            // The password was given for an https:// link; it is not sent over plain
            // http:// behind the user's back.
            if same_camera && self.user.is_some() && self.tls && !next.tls {
                bail!(
                    "the camera sent the stream on from https:// to http://, where the password would go over the network unprotected; use the camera's http:// link if that is what you want"
                );
            }
            if same_camera {
                next.user = self.user.clone();
                next.password = self.password.clone();
            }
            return Ok(next);
        }
        let mut next = self.clone();
        next.path = if location.starts_with('/') {
            location.to_string()
        } else {
            let base = self.path.rsplit_once('/').map_or("", |(b, _)| b);
            format!("{base}/{location}")
        };
        Ok(next)
    }
}

/// A byte stream to the camera: TCP, or TLS over it.
trait Wire: Read + Write + Send {}
impl<T: Read + Write + Send> Wire for T {}

/// An answer's status and headers, and the body's first bytes.
struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    wire: Box<dyn Wire>,
    tcp: TcpStream,
    /// Body bytes that came with the headers.
    early: Vec<u8>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn body(self, stop: Option<Arc<AtomicBool>>) -> Body {
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let length = self
            .header("content-length")
            .and_then(|v| v.trim().parse::<u64>().ok());
        Body {
            wire: self.wire,
            tcp: self.tcp,
            early: self.early,
            early_at: 0,
            chunked,
            chunk_left: 0,
            length,
            done: false,
            stop,
            quiet_since: None,
        }
    }
}

/// A response's body, read as it comes: chunked or not, to its length or the end.
struct Body {
    wire: Box<dyn Wire>,
    tcp: TcpStream,
    early: Vec<u8>,
    early_at: usize,
    chunked: bool,
    chunk_left: u64,
    length: Option<u64>,
    done: bool,
    stop: Option<Arc<AtomicBool>>,
    quiet_since: Option<Instant>,
}

impl Body {
    /// Raw bytes from the connection, the early ones first. Waits through short read
    /// timeouts until something comes, the camera is silent too long, or it stops.
    fn raw(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.early_at < self.early.len() {
            let n = buf.len().min(self.early.len() - self.early_at);
            buf[..n].copy_from_slice(&self.early[self.early_at..self.early_at + n]);
            self.early_at += n;
            return Ok(n);
        }
        loop {
            if self
                .stop
                .as_ref()
                .is_some_and(|s| s.load(Ordering::Relaxed))
            {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
            }
            match self.wire.read(buf) {
                Ok(n) => {
                    self.quiet_since = None;
                    return Ok(n);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    let since = *self.quiet_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > SILENCE {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the camera stopped sending",
                        ));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn raw_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut have = 0;
        while have < buf.len() {
            match self.raw(&mut buf[have..])? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => have += n,
            }
        }
        Ok(())
    }

    fn line(&mut self) -> io::Result<String> {
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        loop {
            self.raw_exact(&mut b)?;
            if b[0] == b'\n' {
                break;
            }
            line.push(b[0]);
            if line.len() > 1024 {
                return Err(io::Error::other("a chunk header is too long"));
            }
        }
        Ok(String::from_utf8_lossy(&line).trim().to_string())
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.chunked {
            if self.chunk_left == 0 {
                let mut size = self.line()?;
                if size.is_empty() {
                    // The end of the previous chunk.
                    size = self.line()?;
                }
                let hex = size.split(';').next().unwrap_or("").trim();
                self.chunk_left = u64::from_str_radix(hex, 16)
                    .map_err(|_| io::Error::other("a chunk size could not be read"))?;
                if self.chunk_left == 0 {
                    self.done = true;
                    return Ok(0);
                }
            }
            let want = buf.len().min(self.chunk_left as usize);
            let n = self.raw(&mut buf[..want])?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.chunk_left -= n as u64;
            return Ok(n);
        }
        let want = match self.length {
            Some(0) => {
                self.done = true;
                return Ok(0);
            }
            Some(left) => buf.len().min(left as usize),
            None => buf.len(),
        };
        let n = self.raw(&mut buf[..want])?;
        if let Some(left) = &mut self.length {
            *left -= n as u64;
        }
        if n == 0 {
            self.done = true;
        }
        Ok(n)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        let _ = self.tcp.shutdown(Shutdown::Both);
    }
}

fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => {
            "the connection was refused (check the address and port)".into()
        }
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
            if e.to_string().contains("stopped sending") {
                "the camera stopped sending".into()
            } else {
                "the camera did not answer in time".into()
            }
        }
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
            "the camera dropped the connection".into()
        }
        io::ErrorKind::UnexpectedEof => "the camera closed the connection".into(),
        _ => e.to_string(),
    }
}

/// Connects and sends a GET, answering the camera's request for a password once.
fn request(url: &CameraUrl, read_timeout: Duration) -> Result<(Response, CameraUrl)> {
    let mut url = url.clone();
    let mut auth: Option<String> = None;
    let mut asked_auth = false;
    for _ in 0..=MAX_REDIRECTS + 1 {
        let response = send_get(&url, auth.as_deref(), read_timeout)?;
        match response.status {
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .header("location")
                    .ok_or_else(|| anyhow!("the camera sent a redirect without an address"))?;
                url = url.follow(location)?;
                auth = None;
                asked_auth = false;
            }
            401 if !asked_auth => {
                asked_auth = true;
                let (Some(user), password) = (&url.user, &url.password) else {
                    bail!(
                        "the camera wants a user name and password: put them in the link, as in http://user:password@camera/..."
                    );
                };
                let challenge = response.header("www-authenticate").unwrap_or("Basic");
                auth = Some(authorization(
                    challenge,
                    user,
                    password.as_deref().unwrap_or(""),
                    &url.path,
                )?);
            }
            _ => return Ok((response, url)),
        }
    }
    bail!("the camera redirected too many times")
}

fn send_get(url: &CameraUrl, auth: Option<&str>, read_timeout: Duration) -> Result<Response> {
    let addresses: Vec<_> = (url.host.as_str(), url.port)
        .to_socket_addrs()
        .map_err(|_| anyhow!("could not find {}", url.host))?
        .collect();
    let mut last = None;
    let mut tcp = None;
    for a in &addresses {
        match TcpStream::connect_timeout(a, CONNECT_LIMIT) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last = Some(e),
        }
    }
    let tcp = tcp.ok_or_else(|| {
        anyhow!(
            "could not reach the camera: {}",
            last.map_or_else(|| format!("could not find {}", url.host), |e| describe(&e))
        )
    })?;
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(CONNECT_LIMIT))?;
    tcp.set_write_timeout(Some(CONNECT_LIMIT))?;
    let raw = tcp.try_clone()?;
    let mut wire: Box<dyn Wire> = if url.tls {
        Box::new(TlsStream::connect(tcp, &url.host).map_err(|e| {
            anyhow!(
                "could not make a secure connection to the camera: {e:#} (a camera with its own certificate works by its http:// link)"
            )
        })?)
    } else {
        Box::new(tcp)
    };
    let mut head = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: AnchorWatch/1\r\nAccept: */*\r\nConnection: close\r\n",
        url.path,
        url.authority()
    );
    if let Some(auth) = auth {
        head.push_str(&format!("Authorization: {auth}\r\n"));
    }
    head.push_str("\r\n");
    wire.write_all(head.as_bytes())
        .and_then(|()| wire.flush())
        .map_err(|e| anyhow!("could not ask the camera: {}", describe(&e)))?;
    // The status line and headers.
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if got.len() > MAX_HEADER {
            bail!("the camera's answer could not be read");
        }
        match wire.read(&mut buf) {
            Ok(0) => bail!("the camera closed the connection without answering"),
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => bail!("the camera did not answer: {}", describe(&e)),
        }
    };
    let text = String::from_utf8_lossy(&got[..end]).into_owned();
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        bail!("the camera does not answer as a web server at that address");
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("the camera's answer could not be read"))?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .collect();
    raw.set_read_timeout(Some(read_timeout))?;
    Ok(Response {
        status,
        headers,
        wire,
        tcp: raw,
        early: got[end + 4..].to_vec(),
    })
}

/// An Authorization header for the camera's challenge: Digest (MD5) or Basic.
fn authorization(challenge: &str, user: &str, password: &str, uri: &str) -> Result<String> {
    let lower = challenge.trim_start().to_ascii_lowercase();
    if !lower.starts_with("digest") {
        let token = aw_turn::crypto::base64(format!("{user}:{password}").as_bytes());
        return Ok(format!("Basic {token}"));
    }
    let params = digest_params(&challenge.trim_start()[6..]);
    let get = |k: &str| {
        params
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
    };
    let realm = get("realm").unwrap_or("");
    let nonce =
        get("nonce").ok_or_else(|| anyhow!("the camera's password request could not be read"))?;
    let algorithm = get("algorithm").unwrap_or("MD5");
    if !algorithm.eq_ignore_ascii_case("MD5") && !algorithm.eq_ignore_ascii_case("MD5-sess") {
        bail!("the camera asks for a password in a way this does not do ({algorithm})");
    }
    let hex = |b: [u8; 16]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let md5 = |s: &str| hex(aw_turn::crypto::md5(s.as_bytes()));
    let mut cnonce_bytes = [0u8; 8];
    let _ = getrandom::fill(&mut cnonce_bytes);
    let cnonce: String = cnonce_bytes.iter().map(|x| format!("{x:02x}")).collect();
    let nc = "00000001";
    let mut ha1 = md5(&format!("{user}:{realm}:{password}"));
    if algorithm.eq_ignore_ascii_case("MD5-sess") {
        ha1 = md5(&format!("{ha1}:{nonce}:{cnonce}"));
    }
    let ha2 = md5(&format!("GET:{uri}"));
    let qop = get("qop").map(|q| q.split(',').any(|o| o.trim().eq_ignore_ascii_case("auth")));
    let mut header = format!(
        "Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", algorithm={algorithm}"
    );
    let response = if qop == Some(true) {
        header.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""));
        md5(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"))
    } else {
        md5(&format!("{ha1}:{nonce}:{ha2}"))
    };
    header.push_str(&format!(", response=\"{response}\""));
    if let Some(opaque) = get("opaque") {
        header.push_str(&format!(", opaque=\"{opaque}\""));
    }
    Ok(header)
}

/// `name="value", name=value` pairs.
fn digest_params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('=') else {
            break;
        };
        let name = name.trim().trim_start_matches(',').trim().to_string();
        let after = after.trim_start();
        let (value, next) = if let Some(quoted) = after.strip_prefix('"') {
            match quoted.find('"') {
                Some(end) => (quoted[..end].to_string(), &quoted[end + 1..]),
                None => (quoted.to_string(), ""),
            }
        } else {
            match after.find(',') {
                Some(end) => (after[..end].trim().to_string(), &after[end..]),
                None => (after.trim().to_string(), ""),
            }
        };
        out.push((name, value));
        rest = next.trim_start().trim_start_matches(',').trim_start();
    }
    out
}

/// A GET for a short answer (the GoPro's control): its status and body.
pub(crate) fn get(url: &CameraUrl, timeout: Duration) -> Result<(u16, Vec<u8>)> {
    let (response, _) = request(url, timeout)?;
    let status = response.status;
    let mut body = response.body(None);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > 1 << 20 {
                    bail!("the answer was too long");
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => bail!("{}", describe(&e)),
        }
    }
    Ok((status, out))
}

/// Reads an IP camera until dropped, into `feed`.
pub struct HttpCamera {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl HttpCamera {
    /// A link that cannot be used is an error now; a camera that cannot be reached is
    /// tried again and again (the feed says why meanwhile).
    pub fn start(url: &str, feed: Arc<Feed>) -> Result<Self> {
        let url = CameraUrl::parse(url)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("ip camera".into())
                .spawn(move || run(&url, &feed, &stop))?
        };
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for HttpCamera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

enum Ended {
    /// The stream ended or broke after pictures came; `reason` if it broke.
    Stream {
        flowed: Duration,
        reason: Option<String>,
    },
    /// One picture: ask again soon.
    Snapshot,
    Stopped,
}

fn run(url: &CameraUrl, feed: &Arc<Feed>, stop: &Arc<AtomicBool>) {
    let mut attempt = 0usize;
    // The feed's session and when it began: pictures are timed from then, so a camera
    // asked for one picture after another gets times that go on, not ones that start
    // again with every picture.
    let mut session: Option<(u64, Instant)> = None;
    while !stop.load(Ordering::Relaxed) {
        let wait = match read_camera(url, feed, stop, &mut session) {
            Ok(Ended::Stopped) => break,
            Ok(Ended::Snapshot) => {
                attempt = 0;
                SNAPSHOT_EVERY
            }
            Ok(Ended::Stream { flowed, reason }) => {
                if let Some((s, _)) = session.take() {
                    feed.end(s, reason);
                }
                if flowed > Duration::from_secs(10) {
                    attempt = 0;
                }
                let w = BACKOFF[attempt.min(BACKOFF.len() - 1)];
                attempt += 1;
                w
            }
            Err(e) => {
                if let Some((s, _)) = session.take() {
                    feed.end(s, None);
                }
                feed.fail(format!("{e:#}"));
                let w = BACKOFF[attempt.min(BACKOFF.len() - 1)];
                attempt += 1;
                w
            }
        };
        let until = Instant::now() + wait;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
    }
    if let Some((s, _)) = session {
        feed.end(s, None);
    }
}

/// One connection to the camera: what it gives, read until it ends.
fn read_camera(
    url: &CameraUrl,
    feed: &Arc<Feed>,
    stop: &Arc<AtomicBool>,
    session: &mut Option<(u64, Instant)>,
) -> Result<Ended> {
    let (response, url) = request(url, Duration::from_millis(500))?;
    match response.status {
        200 => {}
        401 | 403 => bail!(
            "the camera refused the user name and password ({})",
            response.status
        ),
        404 => bail!("the camera has nothing at that link (404): check the path"),
        s => bail!("the camera answered {s} instead of a picture"),
    }
    let kind = response
        .header("content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    let (_, started) = *session.get_or_insert_with(|| (feed.begin(&url.display()), Instant::now()));
    if kind.starts_with("multipart/") {
        let boundary = kind_param(response.header("content-type").unwrap_or(""), "boundary");
        let mut body = response.body(Some(stop.clone()));
        let reason = mjpeg(&mut body, boundary.as_deref(), feed, started).err();
        if stop.load(Ordering::Relaxed) {
            return Ok(Ended::Stopped);
        }
        return Ok(Ended::Stream {
            flowed: started.elapsed(),
            reason: reason.map(|e| format!("{e:#}")),
        });
    }
    if kind.starts_with("image/jpeg") || kind.starts_with("image/jpg") {
        let mut body = response.body(Some(stop.clone()));
        let mut jpeg = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            match body.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => jpeg.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => bail!("{}", describe(&e)),
            }
            if jpeg.len() > MAX_PICTURE {
                bail!("the camera's picture is too large");
            }
        }
        if jpeg.starts_with(&[0xff, 0xd8]) {
            feed.clear_failure();
            feed.push(Media::Jpeg {
                data: jpeg.into(),
                time_us: since_us(started),
            });
        }
        return Ok(Ended::Snapshot);
    }
    if kind.contains("mpegurl") {
        bail!("HLS (.m3u8) links are not supported: use the camera's MJPEG or MPEG-TS link");
    }
    if kind.starts_with("text/html") {
        bail!(
            "the link is a web page, not the camera's video: find its MJPEG or MPEG-TS link (often ending in /video, .mjpg or .ts)"
        );
    }
    // MPEG-TS, or a stream of unknown type that turns out to be one.
    let mut body = response.body(Some(stop.clone()));
    let reason = transport_stream(&mut body, feed).err();
    if stop.load(Ordering::Relaxed) {
        return Ok(Ended::Stopped);
    }
    Ok(Ended::Stream {
        flowed: started.elapsed(),
        reason: reason.map(|e| format!("{e:#}")),
    })
}

/// A parameter of a Content-Type, e.g. the boundary.
fn kind_param(content_type: &str, name: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case(name)
            .then(|| v.trim().trim_matches('"').to_string())
    })
}

/// JPEG pictures, one per part, until the stream ends.
fn mjpeg(body: &mut Body, boundary: Option<&str>, feed: &Feed, started: Instant) -> Result<()> {
    // Cameras disagree on whether the header's boundary has the leading dashes. One with
    // line breaks or other control characters in it is not a real boundary: the pictures
    // are then found by their JPEG markers instead.
    let marker = boundary
        .map(|b| b.trim_start_matches('-').as_bytes().to_vec())
        .filter(|b| !b.is_empty() && b.iter().all(|c| !c.is_ascii_control()));
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut first = true;
    loop {
        let n = body.read(&mut chunk).map_err(|e| anyhow!(describe(&e)))?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        loop {
            let Some(picture) = next_part(&mut buf, marker.as_deref())? else {
                break;
            };
            if picture.starts_with(&[0xff, 0xd8]) {
                if first {
                    feed.clear_failure();
                    first = false;
                }
                feed.push(Media::Jpeg {
                    data: picture.into(),
                    time_us: since_us(started),
                });
            }
        }
        if buf.len() > MAX_PICTURE {
            bail!("the camera sent a picture that is too large, or not JPEG pictures");
        }
    }
}

/// Takes one whole part's body out of `buf`, if one is there. Parts are found by their
/// headers' end and Content-Length, or else by the next boundary; without a boundary,
/// by the JPEG markers.
fn next_part(buf: &mut Vec<u8>, marker: Option<&[u8]>) -> Result<Option<Vec<u8>>> {
    let Some(marker) = marker else {
        let Some(start) = find(buf, &[0xff, 0xd8], 0) else {
            // Nothing of a picture yet, unless its first byte is the last one here and
            // its second comes with the next read.
            let keep = usize::from(buf.last() == Some(&0xff));
            buf.drain(..buf.len() - keep);
            return Ok(None);
        };
        let Some(end) = find(buf, &[0xff, 0xd9], start + 2) else {
            return Ok(None);
        };
        let picture = buf[start..end + 2].to_vec();
        buf.drain(..end + 2);
        return Ok(Some(picture));
    };
    let Some(at) = find(buf, marker, 0) else {
        // Keep the end, in case the boundary is cut in two.
        if buf.len() > marker.len() + 4 {
            let keep = buf.len() - marker.len() - 4;
            buf.drain(..keep);
        }
        return Ok(None);
    };
    // The headers end after the boundary, never inside it.
    let after = at + marker.len();
    let Some(header_end) = find(buf, b"\r\n\r\n", after).map(|i| i + 4).or_else(|| {
        // Some cameras end headers with bare newlines.
        find(buf, b"\n\n", after).map(|i| i + 2)
    }) else {
        return Ok(None);
    };
    let headers = String::from_utf8_lossy(&buf[after..header_end]).to_ascii_lowercase();
    let length = headers.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim() == "content-length").then(|| v.trim().parse::<usize>().ok())?
    });
    if let Some(length) = length {
        if length > MAX_PICTURE {
            bail!("the camera sent a picture that is too large");
        }
        if buf.len() < header_end + length {
            return Ok(None);
        }
        let picture = buf[header_end..header_end + length].to_vec();
        buf.drain(..header_end + length);
        return Ok(Some(picture));
    }
    let Some(next) = find(buf, marker, header_end) else {
        return Ok(None);
    };
    let mut end = next;
    // The dashes and line break before the next boundary are not the picture's.
    while end > header_end && matches!(buf[end - 1], b'-') {
        end -= 1;
    }
    while end > header_end && matches!(buf[end - 1], b'\r' | b'\n') {
        end -= 1;
    }
    let picture = buf[header_end..end].to_vec();
    buf.drain(..end);
    Ok(Some(picture))
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() || from > hay.len() - needle.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// An MPEG transport stream, until it ends.
fn transport_stream(body: &mut Body, feed: &Feed) -> Result<()> {
    let mut demux = TsDemux::default();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut read = 0usize;
    let mut first = true;
    let mut reported = (false, false);
    loop {
        let n = body.read(&mut chunk).map_err(|e| anyhow!(describe(&e)))?;
        if n == 0 {
            return Ok(());
        }
        read += n;
        for media in demux.push(&chunk[..n]) {
            if first {
                feed.clear_failure();
                first = false;
            }
            feed.push(media);
        }
        if !demux.has_tables() && read > 2 << 20 {
            bail!("the link does not give MJPEG or an MPEG-TS stream");
        }
        if let Some(problem) = demux.problem.clone().filter(|_| !reported.0) {
            reported.0 = true;
            feed.fail(problem);
        }
        if let Some(note) = demux.note.clone().filter(|_| !reported.1) {
            reported.1 = true;
            feed.set_note(Some(note));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_links_are_taken_apart() {
        let u = CameraUrl::parse("http://192.168.1.20/video.mjpg").unwrap();
        assert_eq!(
            (u.tls, u.host.as_str(), u.port, u.path.as_str()),
            (false, "192.168.1.20", 80, "/video.mjpg")
        );
        let u = CameraUrl::parse("HTTPS://admin:p%40ss:w@cam.local:8443/stream?ch=1#x").unwrap();
        assert_eq!(
            (u.tls, u.port, u.path.as_str()),
            (true, 8443, "/stream?ch=1")
        );
        assert_eq!(
            (u.user.as_deref(), u.password.as_deref()),
            (Some("admin"), Some("p@ss:w"))
        );
        assert_eq!(u.display(), "https://admin:•••@cam.local:8443/stream?ch=1");
        let u = CameraUrl::parse("http://[fe80::1]:81").unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.path.as_str()),
            ("fe80::1", 81, "/")
        );
        assert_eq!(u.display(), "http://[fe80::1]:81/");
        let u = CameraUrl::parse("http://cam?action=stream").unwrap();
        assert_eq!(u.path, "/?action=stream");
        assert!(
            CameraUrl::parse("rtsp://cam/live")
                .unwrap_err()
                .to_string()
                .contains("RTSP")
        );
        assert!(CameraUrl::parse("ftp://cam").is_err());
        assert!(CameraUrl::parse("http://:80/x").is_err());
        let next = CameraUrl::parse("http://u:p@cam/a/b")
            .unwrap()
            .follow("c?d=1")
            .unwrap();
        assert_eq!(
            (next.path.as_str(), next.user.as_deref()),
            ("/a/c?d=1", Some("u"))
        );
    }

    #[test]
    fn a_password_does_not_follow_a_redirect_from_https_to_http() {
        let secure = CameraUrl::parse("https://u:p@cam/a").unwrap();
        let refused = secure.follow("http://cam/b").unwrap_err().to_string();
        assert!(refused.contains("https:// to http://"), "{refused}");
        assert_eq!(
            secure.follow("https://cam/b").unwrap().user.as_deref(),
            Some("u")
        );
        assert_eq!(secure.follow("http://other/b").unwrap().user, None);
        assert!(
            CameraUrl::parse("https://cam/a")
                .unwrap()
                .follow("http://cam/b")
                .is_ok(),
            "no password: nothing to protect"
        );
        let plain = CameraUrl::parse("http://u:p@cam/a").unwrap();
        for location in ["http://cam/b", "https://cam/b"] {
            assert_eq!(
                plain.follow(location).unwrap().user.as_deref(),
                Some("u"),
                "{location}"
            );
        }
    }

    #[test]
    fn digest_answers_as_rfc_2617_says() {
        // RFC 2617's own example, with its client nonce.
        let params = digest_params(
            "realm=\"testrealm@host.com\", qop=\"auth,auth-int\", nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"",
        );
        assert_eq!(params.len(), 4);
        assert_eq!(params[1], ("qop".into(), "auth,auth-int".into()));
        let hex = |b: [u8; 16]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let md5 = |s: &str| hex(aw_turn::crypto::md5(s.as_bytes()));
        let ha1 = md5("Mufasa:testrealm@host.com:Circle Of Life");
        let ha2 = md5("GET:/dir/index.html");
        let response = md5(&format!(
            "{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:00000001:0a4f113b:auth:{ha2}"
        ));
        assert_eq!(response, "6629fae49393a05397450978507c4ef1");
        let header = authorization(
            "Digest realm=\"r\", nonce=\"n\", qop=\"auth\"",
            "u",
            "p",
            "/x",
        )
        .unwrap();
        assert!(header.starts_with("Digest username=\"u\", realm=\"r\", nonce=\"n\", uri=\"/x\""));
        assert!(header.contains("qop=auth") && header.contains("response=\""));
        assert_eq!(
            authorization("Basic realm=\"cam\"", "admin", "1234", "/").unwrap(),
            "Basic YWRtaW46MTIzNA=="
        );
    }

    #[test]
    fn mjpeg_parts_are_found_with_or_without_lengths() {
        let pic = |n: u8| {
            let mut p = vec![0xff, 0xd8, 0xff, 0xe0, n, n];
            p.extend([0xff, 0xd9]);
            p
        };
        let mut stream = Vec::new();
        stream.extend(b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 8\r\n\r\n");
        stream.extend(pic(1));
        stream.extend(b"\r\n--frame\r\nContent-Type: image/jpeg\r\n\r\n");
        stream.extend(pic(2));
        stream.extend(b"\r\n--frame\r\n");
        let mut buf = Vec::new();
        let mut got = Vec::new();
        for piece in stream.chunks(5) {
            buf.extend_from_slice(piece);
            while let Some(p) = next_part(&mut buf, Some(b"frame")).unwrap() {
                got.push(p);
            }
        }
        assert_eq!(got, [pic(1), pic(2)]);
        // No boundary given: the JPEG markers.
        let mut buf = [pic(3), pic(4)].concat();
        assert_eq!(next_part(&mut buf, None).unwrap(), Some(pic(3)));
        assert_eq!(next_part(&mut buf, None).unwrap(), Some(pic(4)));
        // A boundary with a line break in it cannot make the headers end inside it.
        let mut buf = b"a\n\nbX".to_vec();
        assert_eq!(next_part(&mut buf, Some(b"a\n\nb")).unwrap(), None);
        let mut buf = b"--a\n\nb\r\n\r\n".to_vec();
        buf.extend(pic(5));
        buf.extend(b"\r\n--a\n\nb\r\n");
        assert_eq!(next_part(&mut buf, Some(b"a\n\nb")).unwrap(), Some(pic(5)));
        assert_eq!(
            kind_param(
                "multipart/x-mixed-replace; boundary=\"--myboundary\"",
                "boundary"
            )
            .as_deref(),
            Some("--myboundary")
        );
    }
}
