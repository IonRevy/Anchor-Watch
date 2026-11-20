//! HTTP and HTTPS requests, for the rendezvous server (which on the internet sits behind
//! HTTPS), the WHIP output and the app's LLM requests.
//!
//! - Windows (`winhttp`): Windows' own HTTP stack. Certificates are checked by Windows and
//!   the system's proxy settings apply.
//! - macOS (`own`): HTTP/1.1 written out, over TCP and the system's TLS (`crate::tls`),
//!   which checks certificates as macOS does. The system's proxy settings do not apply.

use anyhow::{Context, Result, bail};

#[cfg(any(target_os = "macos", test))]
mod own;
#[cfg(windows)]
mod winhttp;

#[cfg(target_os = "macos")]
pub use own::Web;
#[cfg(windows)]
pub use winhttp::Web;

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

/// What a server answered.
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
    pub location: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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
