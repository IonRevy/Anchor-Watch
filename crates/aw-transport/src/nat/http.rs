//! A minimal HTTP/1.1 client for talking to routers: GET a device description, POST a
//! SOAP request. Routers answer with a length, chunked, or by closing the connection.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

const MAX_RESPONSE: u64 = 512 * 1024;

/// A URL split into what a request needs: `http://192.168.1.1:5000/ctl/IPConn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub addr: SocketAddr,
    pub path: String,
}

impl Url {
    /// A host name in the URL is taken to mean `fallback` (the router that gave us the
    /// URL): some routers name themselves in their URLs (`http://fritz.box:49000/...`).
    /// The name is never looked up: the description and its controls have to be on the
    /// router that answered anyway, a lookup would block discovery while the resolver
    /// takes its time, and on a PC whose DNS resolves the name to something else it
    /// would only point us away from the router.
    pub fn parse(url: &str, fallback: Option<IpAddr>) -> Result<Self> {
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| anyhow!("not an http URL: {url}"))?;
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        // An IPv6 address is written in brackets; otherwise the port follows the last ':'.
        let (name, port) = if host.starts_with('[') {
            match host.rsplit_once("]:") {
                Some((ip, port)) => (ip.trim_start_matches('['), port),
                None => (host.trim_matches(['[', ']']), "80"),
            }
        } else {
            host.rsplit_once(':').unwrap_or((host, "80"))
        };
        let port: u16 = port
            .parse()
            .with_context(|| format!("the port in '{host}' is not a number"))?;
        let addr = match name.parse::<IpAddr>() {
            Ok(ip) => SocketAddr::new(ip, port),
            Err(_) => match fallback {
                Some(ip) => SocketAddr::new(ip, port),
                None => bail!("could not work out the router's address from '{host}'"),
            },
        };
        Ok(Self {
            addr,
            path: path.to_string(),
        })
    }

    /// `relative` (a path, or a full URL) resolved against this URL.
    pub fn join(&self, relative: &str) -> Result<Self> {
        if relative.starts_with("http://") {
            return Self::parse(relative, Some(self.addr.ip()));
        }
        let path = if relative.starts_with('/') {
            relative.to_string()
        } else {
            let dir = &self.path[..self.path.rfind('/').map_or(0, |i| i + 1)];
            format!("{}{relative}", if dir.is_empty() { "/" } else { dir })
        };
        Ok(Self {
            addr: self.addr,
            path,
        })
    }
}

/// Sends one request and returns the status and body.
pub fn request(
    url: &Url,
    method: &str,
    headers: &[(&str, &str)],
    body: &str,
    timeout: Duration,
) -> Result<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(&url.addr, timeout)
        .with_context(|| format!("could not reach {}", url.addr))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
        url.path,
        url.addr,
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    let mut response = Vec::new();
    stream.take(MAX_RESPONSE).read_to_end(&mut response)?;
    parse(&response)
}

fn parse(response: &[u8]) -> Result<(u16, String)> {
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("the router's answer had no end of headers")?;
    let head = String::from_utf8_lossy(&response[..split]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .context("the router's answer had no status")?;
    let mut body = response[split + 4..].to_vec();
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
            chunked = true;
        } else if name.eq_ignore_ascii_case("content-length")
            && let Ok(len) = value.parse::<usize>()
        {
            body.truncate(len);
        }
    }
    if chunked {
        body = dechunk(&body)?;
    }
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("a chunk had no size line")?;
        let size_text = String::from_utf8_lossy(&data[..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .context("a chunk size was not a number")?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size {
            bail!("a chunk was cut short");
        }
        out.extend_from_slice(&data[..size]);
        data = data.get(size + 2..).unwrap_or(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_resolve_like_a_browser_would() {
        let base = Url::parse("http://192.168.1.1:5000/rootDesc.xml", None).unwrap();
        assert_eq!(base.addr, "192.168.1.1:5000".parse().unwrap());
        assert_eq!(base.join("/ctl/IPConn").unwrap().path, "/ctl/IPConn");
        assert_eq!(base.join("ctl/IPConn").unwrap().path, "/ctl/IPConn");
        let deep = Url::parse("http://10.0.0.1/upnp/desc.xml", None).unwrap();
        assert_eq!(deep.addr.port(), 80);
        assert_eq!(deep.join("control/wan").unwrap().path, "/upnp/control/wan");
        assert_eq!(
            deep.join("http://10.0.0.1:49000/x").unwrap().addr.port(),
            49000
        );
        assert!(Url::parse("https://router.local/", None).is_err());
        // A router that names itself: the router's address stands in for the name, and
        // the name is never looked up, so no DNS answer can change the outcome.
        let named = Url::parse(
            "http://fritz.box:49000/desc.xml",
            Some("192.168.178.1".parse().unwrap()),
        )
        .unwrap();
        assert_eq!(named.addr, "192.168.178.1:49000".parse().unwrap());
        assert!(Url::parse("http://fritz.box:49000/desc.xml", None).is_err());
        let unknown = Url::parse(
            "http://no-such-router.invalid:49000/desc.xml",
            Some("192.168.1.1".parse().unwrap()),
        )
        .unwrap();
        assert_eq!(unknown.addr, "192.168.1.1:49000".parse().unwrap());
        assert!(Url::parse("http://no-such-router.invalid:49000/desc.xml", None).is_err());
        assert_eq!(
            unknown
                .join("http://no-such-router.invalid/ctl")
                .unwrap()
                .addr,
            "192.168.1.1:80".parse().unwrap()
        );
        let v6 = Url::parse("http://[::1]:49000/x", None).unwrap();
        assert_eq!(v6.addr, "[::1]:49000".parse().unwrap());
        assert_eq!(Url::parse("http://[::1]/x", None).unwrap().addr.port(), 80);
    }

    #[test]
    fn reads_lengths_chunks_and_closed_connections() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello, and more";
        assert_eq!(parse(plain).unwrap(), (200, "hello".into()));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n7;x=1\r\n, world\r\n0\r\n\r\n";
        assert_eq!(parse(chunked).unwrap(), (200, "hello, world".into()));
        let closed = b"HTTP/1.0 500 Internal Server Error\r\n\r\n<errorCode>718</errorCode>";
        assert_eq!(parse(closed).unwrap().0, 500);
    }
}
