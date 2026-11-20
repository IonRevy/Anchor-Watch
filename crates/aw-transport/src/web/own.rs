//! HTTP/1.1 written out, over TCP and the system's TLS: one connection a request, closed
//! after its answer. For systems with no HTTP stack that is called like a function
//! (macOS'); on Windows the tests run it beside WinHTTP.
//!
//! Redirects are not followed and the system's proxy settings do not apply: every server
//! the app speaks to is asked at the address it gave.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};

use super::{Answer, Server};
use crate::tls::TlsStream;

/// The largest answer taken, as with WinHTTP.
const MOST: usize = 1 << 20;

/// The HTTP client; one per user of it, as on Windows, though nothing is shared here.
#[derive(Clone)]
pub struct Web;

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

impl Web {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    /// Sends one request with a JSON body (empty for none); returns the status and body.
    pub fn request(&self, server: &Server, method: &str, path: &str, body: &[u8], timeout: Duration) -> Result<(u16, Vec<u8>)> {
        let answer = self.send(server, method, path, &[("Content-Type", "application/json")], body, timeout)?;
        Ok((answer.status, answer.body))
    }

    /// Sends one request with these headers; returns the status, the body and the
    /// `Location` header, if there was one.
    pub fn send(&self, server: &Server, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8], timeout: Duration) -> Result<Answer> {
        let unreachable = |why: String| anyhow!("could not reach {}: {why}", server.display());
        let mut stream = connect(server, timeout).map_err(unreachable)?;
        let request = request_text(server, method, path, headers, body.len());
        stream
            .write_all(request.as_bytes())
            .and_then(|()| stream.write_all(body))
            .and_then(|()| stream.flush())
            .map_err(|e| unreachable(describe(&e)))?;
        let mut raw = Vec::new();
        let mut part = [0u8; 16 * 1024];
        loop {
            let ended = match stream.read(&mut part) {
                Ok(0) => true,
                Ok(n) => {
                    raw.extend_from_slice(&part[..n]);
                    false
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(unreachable(describe(&e))),
            };
            match answer(&raw, method, ended) {
                Ok(Some(answer)) => return Ok(answer),
                Ok(None) => {}
                Err(Broken::TooLarge) => bail!("the server's answer was too large"),
                Err(Broken::Dropped) => return Err(unreachable("the connection was dropped".into())),
                Err(Broken::NotHttp) => return Err(unreachable("it did not answer in HTTP".into())),
            }
        }
    }
}

/// A socket's failure in words, as WinHTTP's are put.
fn describe(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => "it did not answer in time".into(),
        io::ErrorKind::ConnectionRefused => "the connection was refused or could not be made".into(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof => {
            "the connection was dropped".into()
        }
        _ => format!("{e}"),
    }
}

/// A connection to the server, with TLS made if it is an https one. `timeout` is how
/// long each step may take: connecting, and every wait for the server after that.
fn connect(server: &Server, timeout: Duration) -> Result<Box<dyn Stream>, String> {
    let timeout = timeout.max(Duration::from_millis(1));
    let addresses = (server.host.as_str(), server.port).to_socket_addrs().map_err(|_| "that name was not found".to_string())?;
    let mut failure = "that name was not found".to_string();
    let mut tcp = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, timeout) {
            Ok(made) => {
                tcp = Some(made);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => failure = "it did not answer in time".into(),
            Err(_) => failure = "the connection was refused or could not be made".into(),
        }
    }
    let tcp = tcp.ok_or(failure)?;
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(timeout)).and_then(|()| tcp.set_write_timeout(Some(timeout))).map_err(|e| describe(&e))?;
    if !server.secure {
        return Ok(Box::new(tcp));
    }
    match TlsStream::connect(tcp, &server.host) {
        Ok(tls) => Ok(Box::new(tls)),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// The request's first line and headers, up to the empty line before the body.
fn request_text(server: &Server, method: &str, path: &str, headers: &[(&str, &str)], body: usize) -> String {
    let usual = if server.secure { 443 } else { 80 };
    // An IPv6 address goes in brackets, as in a URL.
    let mut host = if server.host.contains(':') { format!("[{}]", server.host) } else { server.host.clone() };
    if server.port != usual {
        host = format!("{host}:{}", server.port);
    }
    let mut target = format!("{}{path}", server.prefix);
    if target.is_empty() {
        target.push('/');
    }
    let mut text = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Anchor Watch\r\nAccept: */*\r\nConnection: close\r\n");
    // A method that carries a body says how long it is, also when it is empty.
    if body > 0 || matches!(method, "POST" | "PUT" | "PATCH") {
        text.push_str(&format!("Content-Length: {body}\r\n"));
    }
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    text
}

#[derive(Debug, PartialEq, Eq)]
enum Broken {
    /// The connection ended before the answer did.
    Dropped,
    NotHttp,
    TooLarge,
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|w| w == what)
}

/// The answer in `raw`, what came so far, if it is all there. `ended` says the server
/// closed the connection: the end of an answer that does not say its length, and the
/// loss of one that does and is not whole.
fn answer(raw: &[u8], method: &str, ended: bool) -> Result<Option<Answer>, Broken> {
    let mut raw = raw;
    loop {
        let Some(end) = find(raw, b"\r\n\r\n") else {
            return match (ended, raw.len() > 64 * 1024) {
                (_, true) => Err(Broken::NotHttp),
                (true, _) => Err(Broken::Dropped),
                (false, _) => Ok(None),
            };
        };
        let head = String::from_utf8_lossy(&raw[..end]);
        let body = &raw[end + 4..];
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.strip_prefix("HTTP/1."))
            .and_then(|line| line.split(' ').nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or(Broken::NotHttp)?;
        // "Carry on" and its like come before the answer proper.
        if (100..200).contains(&status) && status != 101 {
            raw = body;
            continue;
        }
        let header = |name: &str| {
            lines.clone().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_string())
            })
        };
        let whole = if method == "HEAD" || status == 204 || status == 304 {
            Some(Vec::new())
        } else if header("Transfer-Encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
            unchunked(body)?
        } else if let Some(length) = header("Content-Length") {
            let length = length.parse::<usize>().map_err(|_| Broken::NotHttp)?;
            if length > MOST {
                return Err(Broken::TooLarge);
            }
            body.get(..length).map(<[u8]>::to_vec)
        } else {
            ended.then(|| body.to_vec())
        };
        return match whole {
            Some(body) if body.len() > MOST => Err(Broken::TooLarge),
            Some(body) => Ok(Some(Answer { status, body, location: header("Location") })),
            None if ended => Err(Broken::Dropped),
            None if body.len() > MOST + 64 * 1024 => Err(Broken::TooLarge),
            None => Ok(None),
        };
    }
}

/// A body sent in chunks, put together, if its last chunk (the empty one) has come.
fn unchunked(mut body: &[u8]) -> Result<Option<Vec<u8>>, Broken> {
    let mut out = Vec::new();
    loop {
        let Some(line) = find(body, b"\r\n") else {
            return if body.len() > 64 { Err(Broken::NotHttp) } else { Ok(None) };
        };
        let size = std::str::from_utf8(&body[..line]).ok().and_then(|text| {
            // Anything after a ';' is an extension nobody uses.
            usize::from_str_radix(text.split(';').next()?.trim(), 16).ok()
        });
        let size = size.ok_or(Broken::NotHttp)?;
        if size == 0 {
            return Ok(Some(out));
        }
        if out.len() + size > MOST {
            return Err(Broken::TooLarge);
        }
        let start = line + 2;
        let Some(chunk) = body.get(start..start + size) else {
            return Ok(None);
        };
        // The chunk's own line end has to be there before the next size is read.
        if body.len() < start + size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(chunk);
        body = &body[start + size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(raw: &[u8]) -> Answer {
        answer(raw, "GET", false).unwrap().unwrap()
    }

    #[test]
    fn an_answer_is_whole_when_its_length_has_come() {
        let raw = b"HTTP/1.1 201 Created\r\ncontent-length: 5\r\nLocation: /here\r\n\r\nhello";
        let a = whole(raw);
        assert_eq!((a.status, &a.body[..], a.location.as_deref()), (201, &b"hello"[..], Some("/here")));
        // Every shorter piece of it is not yet an answer, and a lost one if it ended there.
        for cut in 0..raw.len() {
            assert!(answer(&raw[..cut], "GET", false).unwrap().is_none(), "cut at {cut}");
            assert_eq!(answer(&raw[..cut], "GET", true).err(), Some(Broken::Dropped), "cut at {cut}");
        }
    }

    #[test]
    fn an_answer_without_a_length_ends_with_the_connection() {
        let raw = b"HTTP/1.0 200 OK\r\n\r\nall of it";
        assert!(answer(raw, "GET", false).unwrap().is_none());
        assert_eq!(answer(raw, "GET", true).unwrap().unwrap().body, b"all of it");
    }

    #[test]
    fn chunks_are_put_together() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n6;x=y\r\npedia \r\nE\r\nin \r\n\r\nchunks.\r\n0\r\n\r\n";
        assert_eq!(whole(raw).body, b"Wikipedia in \r\n\r\nchunks.");
        for cut in 0..raw.len() - 4 {
            assert!(answer(&raw[..cut], "GET", false).unwrap().is_none(), "cut at {cut}");
        }
        assert_eq!(answer(&raw[..raw.len() - 6], "GET", true).err(), Some(Broken::Dropped));
        assert_eq!(answer(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", "GET", false).err(), Some(Broken::NotHttp));
    }

    #[test]
    fn what_is_not_an_answer_is_told_apart() {
        // "Carry on" first, then the answer.
        let a = whole(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        assert_eq!((a.status, a.body.len()), (404, 0));
        // No body where there can be none, whatever the headers say.
        assert_eq!(whole(b"HTTP/1.1 204 No Content\r\n\r\n").body, b"");
        assert_eq!(answer(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n", "HEAD", false).unwrap().unwrap().body, b"");
        assert_eq!(answer(b"SSH-2.0-OpenSSH\r\n\r\n", "GET", false).err(), Some(Broken::NotHttp));
        assert_eq!(answer(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n", "GET", false).err(), Some(Broken::TooLarge));
    }

    #[test]
    fn requests_are_written_as_servers_read_them() {
        let server = Server::parse("http://[::1]:47900/base").unwrap();
        assert_eq!(
            request_text(&server, "POST", "/v1/x", &[("Content-Type", "application/json")], 7),
            "POST /base/v1/x HTTP/1.1\r\nHost: [::1]:47900\r\nUser-Agent: Anchor Watch\r\nAccept: */*\r\nConnection: close\r\n\
             Content-Length: 7\r\nContent-Type: application/json\r\n\r\n"
        );
        let server = Server::parse("https://example.com").unwrap();
        let text = request_text(&server, "GET", "", &[], 0);
        assert!(text.starts_with("GET / HTTP/1.1\r\nHost: example.com\r\n"), "{text}");
        assert!(!text.contains("Content-Length"));
        assert!(request_text(&server, "POST", "/", &[], 0).contains("Content-Length: 0\r\n"));
    }

    #[test]
    fn requests_go_out_and_answers_come_back() {
        let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = http.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            let mut request = http.recv().unwrap();
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            let answer = format!("{{\"got\":{body},\"path\":\"{}\"}}", request.url());
            let _ = request.respond(tiny_http::Response::from_string(answer).with_status_code(201));
        });
        let server = Server::parse(&format!("http://127.0.0.1:{port}/base")).unwrap();
        let (status, body) = Web::new().unwrap().request(&server, "POST", "/v1/x", b"{\"a\":1}", Duration::from_secs(3)).unwrap();
        assert_eq!(status, 201);
        assert_eq!(String::from_utf8(body).unwrap(), "{\"got\":{\"a\":1},\"path\":\"/base/v1/x\"}");
    }

    #[test]
    fn nothing_listening_fails_quickly_with_the_server_named() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let server = Server::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let error = Web::new().unwrap().request(&server, "GET", "/", b"", Duration::from_secs(2)).unwrap_err();
        assert!(format!("{error:#}").contains(&format!("could not reach 127.0.0.1:{port}")), "{error:#}");
    }

    /// An https request to a public web server, certificate checked by the system.
    /// Needs the internet: `cargo test -p aw-transport own -- --ignored`.
    #[test]
    #[ignore]
    fn https_reaches_a_web_server() {
        let server = Server::parse("https://example.com").unwrap();
        let answer = Web::new().unwrap().send(&server, "GET", "/", &[], b"", Duration::from_secs(10)).unwrap();
        assert_eq!(answer.status, 200);
        assert!(String::from_utf8_lossy(&answer.body).contains("Example Domain"));
    }
}
