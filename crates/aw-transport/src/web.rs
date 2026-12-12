//! HTTP and HTTPS requests with Windows' own HTTP stack (WinHTTP): certificates are
//! checked by Windows and the system's proxy settings apply. For the rendezvous server
//! (which on the internet sits behind HTTPS), the WHIP output and the app's LLM requests.

use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

/// A server's base URL, split up: `https://rdv.example.com/anchor` or
/// `http://127.0.0.1:47900`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Any path before the API's own, without a trailing slash.
    pub prefix: String,
}

impl Server {
    pub fn parse(url: &str) -> Result<Self> {
        let url = url.trim().trim_end_matches('/');
        let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
            (true, rest)
        } else if let Some(rest) = url.strip_prefix("http://") {
            (false, rest)
        } else {
            bail!("a server address starts with https:// (or http:// for testing)");
        };
        let (authority, prefix) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, String::new()),
        };
        let usual = if secure { 443 } else { 80 };
        // An IPv6 address is written in brackets, with the port after them: `[::1]:47900`.
        let (host, port) = if let Some(inside) = authority.strip_prefix('[') {
            match inside.split_once(']') {
                Some((ip, "")) => (ip.to_string(), usual),
                Some((ip, after)) => (
                    ip.to_string(),
                    after
                        .strip_prefix(':')
                        .context("expected ':port' after the ']'")?
                        .parse::<u16>()
                        .context("the port is not a number")?,
                ),
                None => bail!("the server address has a '[' without a ']'"),
            }
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (
                    h.to_string(),
                    p.parse::<u16>().context("the port is not a number")?,
                ),
                None => (authority.to_string(), usual),
            }
        };
        if host.is_empty() {
            bail!("the server address has no host name");
        }
        Ok(Self {
            secure,
            host,
            port,
            prefix,
        })
    }

    /// For people: `rdv.example.com`, or with the port when it is not the usual one.
    pub fn display(&self) -> String {
        let usual = if self.secure { 443 } else { 80 };
        if self.port == usual {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut c_void);

// WinHTTP handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn new(raw: *mut c_void, what: &str) -> Result<Self> {
        if raw.is_null() {
            return Err(anyhow!(windows::core::Error::from_thread())).context(what.to_string());
        }
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// A WinHTTP session; one per client, reused for every request. Clones share it.
#[derive(Clone)]
pub struct Web {
    session: Arc<Handle>,
}

impl Web {
    pub fn new() -> Result<Self> {
        let session = unsafe {
            WinHttpOpen(
                w!("Anchor Watch"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        Ok(Self {
            session: Arc::new(Handle::new(
                session,
                "could not start Windows' HTTP client",
            )?),
        })
    }

    /// Sends one request with a JSON body (empty for none); returns the status and body.
    pub fn request(
        &self,
        server: &Server,
        method: &str,
        path: &str,
        body: &[u8],
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let answer = self.send(
            server,
            method,
            path,
            &[("Content-Type", "application/json")],
            body,
            timeout,
        )?;
        Ok((answer.status, answer.body))
    }

    /// Sends one request with these headers; returns the status, the body and the
    /// `Location` header, if there was one.
    pub fn send(
        &self,
        server: &Server,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        timeout: Duration,
    ) -> Result<Answer> {
        self.exchange(server, method, path, headers, body, timeout, None)
    }

    /// Fetches something large: the body of a successful answer goes to `piece` as it
    /// comes, and is not kept. Any other answer's body is returned as `send` does.
    /// Redirects are followed (Windows does), to another server too.
    pub fn download(
        &self,
        server: &Server,
        path: &str,
        headers: &[(&str, &str)],
        timeout: Duration,
        piece: &mut dyn FnMut(&[u8]) -> Result<()>,
    ) -> Result<Answer> {
        self.exchange(server, "GET", path, headers, &[], timeout, Some(piece))
    }

    #[allow(clippy::too_many_arguments)]
    fn exchange(
        &self,
        server: &Server,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        timeout: Duration,
        mut piece: Option<&mut dyn FnMut(&[u8]) -> Result<()>>,
    ) -> Result<Answer> {
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let unreachable = || format!("could not reach {}", server.display());
        unsafe {
            let connect = Handle::new(
                WinHttpConnect(self.session.0, &HSTRING::from(&server.host), server.port, 0),
                "could not prepare the connection",
            )?;
            let flags = if server.secure {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            };
            let request = Handle::new(
                WinHttpOpenRequest(
                    connect.0,
                    &HSTRING::from(method),
                    &HSTRING::from(format!("{}{path}", server.prefix)),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    flags,
                ),
                "could not prepare the request",
            )?;
            WinHttpSetTimeouts(request.0, ms, ms, ms, ms)?;
            let headers: Vec<u16> = headers
                .iter()
                .map(|(name, value)| format!("{name}: {value}\r\n"))
                .collect::<String>()
                .encode_utf16()
                .collect();
            WinHttpSendRequest(
                request.0,
                // An empty block with length 0 would be read as a null-terminated string
                // from a dangling pointer: none at all instead.
                (!headers.is_empty()).then_some(headers.as_slice()),
                (!body.is_empty()).then_some(body.as_ptr() as *const c_void),
                body.len() as u32,
                body.len() as u32,
                0,
            )
            .map_err(|e| anyhow!("{}: {}", unreachable(), describe(&e)))?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())
                .map_err(|e| anyhow!("{}: {}", unreachable(), describe(&e)))?;
            let mut status = 0u32;
            let mut size = 4u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut size,
                std::ptr::null_mut(),
            )?;
            let location = header(request.0, WINHTTP_QUERY_LOCATION);
            let mut response = Vec::new();
            // A download's pieces are handed on only when the server said yes.
            let piece = piece.as_mut().filter(|_| (200..300).contains(&status));
            if let Some(piece) = piece {
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let mut read = 0u32;
                    WinHttpReadData(request.0, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32, &mut read)
                        .map_err(|e| anyhow!("{}: {}", unreachable(), describe(&e)))?;
                    if read == 0 {
                        break;
                    }
                    piece(&buffer[..read as usize])?;
                }
                return Ok(Answer {
                    status: status as u16,
                    body: response,
                    location,
                });
            }
            loop {
                let mut available = 0u32;
                WinHttpQueryDataAvailable(request.0, &mut available)
                    .map_err(|e| anyhow!("{}: {}", unreachable(), describe(&e)))?;
                if available == 0 {
                    break;
                }
                let start = response.len();
                response.resize(start + available as usize, 0);
                let mut read = 0u32;
                WinHttpReadData(
                    request.0,
                    response[start..].as_mut_ptr() as *mut c_void,
                    available,
                    &mut read,
                )
                .map_err(|e| anyhow!("{}: {}", unreachable(), describe(&e)))?;
                response.truncate(start + read as usize);
                if response.len() > 1 << 20 {
                    bail!("the server's answer was too large");
                }
            }
            Ok(Answer {
                status: status as u16,
                body: response,
                location,
            })
        }
    }
}

/// WinHTTP's errors in words; their codes alone say little.
fn describe(e: &windows::core::Error) -> String {
    match e.code().0 as u32 & 0xFFFF {
        12002 => "it did not answer in time".into(),
        12007 => "that name was not found".into(),
        12029 => "the connection was refused or could not be made".into(),
        12030 | 12031 => "the connection was dropped".into(),
        12175 | 12038 | 12037 | 12045 => "its certificate was not accepted".into(),
        _ => format!("{e}"),
    }
}

/// What a server answered.
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
}

/// A response header's value, if the response has it.
unsafe fn header(request: *mut c_void, query: u32) -> Option<String> {
    let mut size = 0u32;
    unsafe {
        // The first call says how large the value is.
        let _ = WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            None,
            &mut size,
            std::ptr::null_mut(),
        );
        if size == 0 {
            return None;
        }
        let mut buffer = vec![0u16; size as usize / 2 + 1];
        WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr() as *mut c_void),
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()?;
        buffer.truncate(size as usize / 2);
        Some(String::from_utf16_lossy(&buffer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addresses_are_understood() {
        let s = Server::parse("https://rdv.example.com/").unwrap();
        assert_eq!(
            (s.secure, s.host.as_str(), s.port, s.prefix.as_str()),
            (true, "rdv.example.com", 443, "")
        );
        assert_eq!(s.display(), "rdv.example.com");
        let s = Server::parse("http://127.0.0.1:47900").unwrap();
        assert_eq!((s.secure, s.port), (false, 47900));
        assert_eq!(s.display(), "127.0.0.1:47900");
        let s = Server::parse(" https://example.com:8443/anchor ").unwrap();
        assert_eq!((s.port, s.prefix.as_str()), (8443, "/anchor"));
        assert!(Server::parse("rdv.example.com").is_err());
        assert!(Server::parse("https://").is_err());
        assert!(Server::parse("https://x:port").is_err());
        // IPv6 addresses, with and without a port.
        let s = Server::parse("https://[::1]").unwrap();
        assert_eq!((s.host.as_str(), s.port), ("::1", 443));
        let s = Server::parse("http://[::1]:47900/anchor").unwrap();
        assert_eq!(
            (s.host.as_str(), s.port, s.prefix.as_str()),
            ("::1", 47900, "/anchor")
        );
        assert!(Server::parse("https://[::1").is_err());
        assert!(Server::parse("https://[::1]x").is_err());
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
        let web = Web::new().unwrap();
        let server = Server::parse(&format!("http://127.0.0.1:{port}/base")).unwrap();
        let (status, body) = web
            .request(
                &server,
                "POST",
                "/v1/x",
                b"{\"a\":1}",
                Duration::from_secs(3),
            )
            .unwrap();
        assert_eq!(status, 201);
        assert_eq!(
            String::from_utf8(body).unwrap(),
            "{\"got\":{\"a\":1},\"path\":\"/base/v1/x\"}"
        );
    }

    #[test]
    fn nothing_listening_fails_quickly_with_the_server_named() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let server = Server::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let error = Web::new()
            .unwrap()
            .request(&server, "GET", "/", b"", Duration::from_secs(2))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains(&format!("could not reach 127.0.0.1:{port}")),
            "{error:#}"
        );
    }
}
