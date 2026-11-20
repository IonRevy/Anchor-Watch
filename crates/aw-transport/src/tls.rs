//! TLS over TCP for RTMPS outputs and https cameras, with the system's own TLS: no
//! OpenSSL to ship, and the server's certificate is checked as the system checks it for
//! any app (its chain to a trusted root, its name, its dates). Schannel on Windows
//! (`schannel`), Secure Transport on a Mac (`apple`).
//!
//! [`TlsStream`] reads and writes like the socket under it. When the socket is switched
//! to non-blocking after the handshake, reads and writes say `WouldBlock` as the socket
//! does; a write takes its bytes once they are encrypted, and later writes wait until
//! those are out.

#[cfg(target_os = "macos")]
mod apple;
#[cfg(windows)]
mod schannel;

#[cfg(target_os = "macos")]
pub use apple::TlsStream;
#[cfg(windows)]
pub use schannel::TlsStream;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Read, Write};
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    /// TLS with a public web server, a request, and its answer read without blocking.
    /// Needs the internet: `cargo test -p aw-transport tls -- --ignored`.
    #[test]
    #[ignore]
    fn tls_reaches_a_web_server() {
        let tcp = TcpStream::connect("example.com:443").unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let raw = tcp.try_clone().unwrap();
        let mut tls = TlsStream::connect(tcp, "example.com").unwrap();
        tls.write_all(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
            .unwrap();
        tls.flush().unwrap();
        raw.set_nonblocking(true).unwrap();
        let (mut answer, mut buf) = (Vec::new(), [0u8; 4096]);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            match tls.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => answer.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("{e}"),
            }
        }
        let text = String::from_utf8_lossy(&answer);
        assert!(
            text.starts_with("HTTP/1.1 "),
            "{}",
            &text[..text.len().min(200)]
        );
        assert!(text.contains("Example Domain"), "the whole page came");

        // A name the server has no certificate for gets no connection.
        let tcp = TcpStream::connect("example.com:443").unwrap();
        let err = TlsStream::connect(tcp, "not-example.invalid")
            .err()
            .unwrap();
        println!("{err:#}");
    }
}
