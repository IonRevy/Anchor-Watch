//! macOS' own TLS (Secure Transport). It speaks TLS up to 1.2, which every RTMPS service
//! and camera takes; the system's newer TLS (the Network framework) owns its socket and
//! runs on queues of its own, where everything here is a socket the caller drives.
//!
//! Secure Transport reads and writes through two functions it is given. The write one
//! here never touches the socket: it keeps what was encrypted (`outgoing`), and the
//! stream sends that itself, so a socket that would block never leaves Secure Transport
//! half way through a record.

#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::net::TcpStream;

use anyhow::{Result, anyhow, bail};

type SslContext = *const c_void;
type Status = i32;

const kSSLClientSide: i32 = 1;
const kSSLStreamType: i32 = 0;
const kTLSProtocol12: i32 = 8;

const errSSLProtocol: Status = -9800;
const errSSLNegotiation: Status = -9801;
const errSSLWouldBlock: Status = -9803;
const errSSLClosedGraceful: Status = -9805;
const errSSLClosedAbort: Status = -9806;
const errSSLXCertChainInvalid: Status = -9807;
const errSSLBadCert: Status = -9808;
const errSSLUnknownRootCert: Status = -9812;
const errSSLNoRootCert: Status = -9813;
const errSSLCertExpired: Status = -9814;
const errSSLCertNotYetValid: Status = -9815;
const errSSLClosedNoNotify: Status = -9816;
const errSSLPeerHandshakeFail: Status = -9824;
const errSSLHostNameMismatch: Status = -9843;

type ReadFn = unsafe extern "C" fn(connection: *const c_void, data: *mut c_void, len: *mut usize) -> Status;
type WriteFn = unsafe extern "C" fn(connection: *const c_void, data: *const c_void, len: *mut usize) -> Status;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SSLCreateContext(allocator: *const c_void, side: i32, kind: i32) -> SslContext;
    fn SSLSetIOFuncs(context: SslContext, read: ReadFn, write: WriteFn) -> Status;
    fn SSLSetConnection(context: SslContext, connection: *const c_void) -> Status;
    fn SSLSetPeerDomainName(context: SslContext, name: *const u8, len: usize) -> Status;
    fn SSLSetProtocolVersionMin(context: SslContext, version: i32) -> Status;
    fn SSLHandshake(context: SslContext) -> Status;
    fn SSLRead(context: SslContext, data: *mut c_void, len: usize, processed: *mut usize) -> Status;
    fn SSLWrite(context: SslContext, data: *const c_void, len: usize, processed: *mut usize) -> Status;
    fn SSLClose(context: SslContext) -> Status;
}

/// The most taken into one write: a few records' worth, as on Windows.
const WRITE_MOST: usize = 64 * 1024;

/// What the two functions work on: the socket and what waits to go out on it.
struct Wire {
    tcp: TcpStream,
    /// Encrypted and not yet sent.
    outgoing: Vec<u8>,
    outgoing_sent: usize,
    /// Why the socket last gave nothing, for the caller to be told as the socket said it.
    error: Option<io::Error>,
}

impl Wire {
    /// Sends what is encrypted and waiting; `WouldBlock` if the socket would not take
    /// it all.
    fn send_outgoing(&mut self) -> io::Result<()> {
        while self.outgoing_sent < self.outgoing.len() {
            match self.tcp.write(&self.outgoing[self.outgoing_sent..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => self.outgoing_sent += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.outgoing.clear();
        self.outgoing_sent = 0;
        Ok(())
    }
}

/// Whether the socket only has nothing right now (non-blocking, or its timeout ran out).
fn would_block(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// Secure Transport asks for exactly `*len` bytes; fewer come with `errSSLWouldBlock`.
unsafe extern "C" fn read_wire(connection: *const c_void, data: *mut c_void, len: *mut usize) -> Status {
    // SAFETY: `connection` is the `Wire` the stream owns, used by this thread alone while
    // the stream is inside a call to Secure Transport; `data` holds `*len` bytes.
    let (wire, buffer) = unsafe { (&mut *(connection as *mut Wire), std::slice::from_raw_parts_mut(data as *mut u8, *len)) };
    // What it wrote before asking (its side of the handshake) has to be out first, or
    // the answer waited for here never comes.
    match wire.send_outgoing() {
        Ok(()) => {}
        Err(e) if would_block(&e) => {}
        Err(e) => {
            wire.error = Some(e);
            unsafe { *len = 0 };
            return errSSLClosedAbort;
        }
    }
    let mut got = 0;
    let status = loop {
        if got == buffer.len() {
            break 0;
        }
        match wire.tcp.read(&mut buffer[got..]) {
            Ok(0) => break errSSLClosedGraceful,
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                let status = if would_block(&e) { errSSLWouldBlock } else { errSSLClosedAbort };
                wire.error = Some(e);
                break status;
            }
        }
    };
    unsafe { *len = got };
    status
}

/// Takes all of it, always: it is sent by the stream.
unsafe extern "C" fn write_wire(connection: *const c_void, data: *const c_void, len: *mut usize) -> Status {
    // SAFETY: as in `read_wire`.
    let (wire, bytes) = unsafe { (&mut *(connection as *mut Wire), std::slice::from_raw_parts(data as *const u8, *len)) };
    wire.outgoing.extend_from_slice(bytes);
    0
}

pub struct TlsStream {
    context: SslContext,
    /// Owned (a `Box`), and only ever reached through this pointer: Secure Transport's
    /// functions use it while a method here is running.
    wire: *mut Wire,
}

// The context and the wire are used from one thread at a time.
unsafe impl Send for TlsStream {}

impl TlsStream {
    /// The socket under the TLS, for its timeouts.
    pub fn socket(&self) -> &TcpStream {
        // The wire lives as long as this stream, and nothing changes its socket.
        unsafe { &(*self.wire).tcp }
    }

    /// Makes TLS with `host` over `tcp` (blocking; give the socket timeouts first).
    pub fn connect(tcp: TcpStream, host: &str) -> Result<Self> {
        let context = unsafe { SSLCreateContext(std::ptr::null(), kSSLClientSide, kSSLStreamType) };
        if context.is_null() {
            bail!("macOS could not start TLS");
        }
        let wire = Box::into_raw(Box::new(Wire { tcp, outgoing: Vec::new(), outgoing_sent: 0, error: None }));
        // From here on dropping it frees both.
        let stream = Self { context, wire };
        let set = |status: Status| if status == 0 { Ok(()) } else { Err(anyhow!(describe(status))) };
        unsafe {
            set(SSLSetIOFuncs(context, read_wire, write_wire))?;
            set(SSLSetConnection(context, wire as *const c_void))?;
            // The name the certificate must be for; with it set, the chain, the name and
            // the dates are checked during the handshake.
            set(SSLSetPeerDomainName(context, host.as_ptr(), host.len()))?;
            set(SSLSetProtocolVersionMin(context, kTLSProtocol12))?;
        }
        loop {
            let status = unsafe { SSLHandshake(context) };
            // SAFETY: Secure Transport has returned, so nothing else holds the wire.
            let wire = unsafe { &mut *wire };
            match status {
                0 => {
                    // The handshake's last message, which nothing was read after.
                    wire.send_outgoing()?;
                    return Ok(stream);
                }
                errSSLWouldBlock => {
                    // The socket's timeout ran out, on a socket that blocks.
                    if let Some(e) = wire.error.take() {
                        return Err(anyhow!(e).context("the server did not answer the TLS handshake in time"));
                    }
                }
                errSSLClosedGraceful | errSSLClosedNoNotify | errSSLClosedAbort => {
                    match wire.error.take() {
                        Some(e) => return Err(e.into()),
                        None => bail!("the server closed the connection during the TLS handshake"),
                    }
                }
                status => bail!(describe(status)),
            }
        }
    }

    fn wire(&mut self) -> &mut Wire {
        // SAFETY: owned by this stream, and Secure Transport is not running: it only
        // does inside the calls this stream makes.
        unsafe { &mut *self.wire }
    }
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut read = 0usize;
        let status = unsafe { SSLRead(self.context, buf.as_mut_ptr() as *mut c_void, buf.len(), &mut read) };
        let wire = self.wire();
        // Anything it wrote meanwhile (an alert, its side of a renegotiation).
        match wire.send_outgoing() {
            Err(e) if !would_block(&e) => return Err(e),
            _ => {}
        }
        let error = wire.error.take();
        if read > 0 {
            return Ok(read);
        }
        match status {
            // Nothing read and no error: only when the peer sent an empty record.
            0 => Err(io::ErrorKind::Interrupted.into()),
            errSSLWouldBlock => Err(error.unwrap_or_else(|| io::ErrorKind::WouldBlock.into())),
            errSSLClosedGraceful | errSSLClosedNoNotify => Ok(0),
            errSSLClosedAbort => match error {
                Some(e) => Err(e),
                None => Ok(0),
            },
            status => Err(io::Error::other(describe(status))),
        }
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.wire().send_outgoing()?;
        if buf.is_empty() {
            return Ok(0);
        }
        let take = buf.len().min(WRITE_MOST);
        let mut written = 0usize;
        // It cannot be held up: everything it encrypts is kept in `outgoing`.
        let status = unsafe { SSLWrite(self.context, buf.as_ptr() as *const c_void, take, &mut written) };
        if status != 0 {
            return Err(io::Error::other(describe(status)));
        }
        match self.wire().send_outgoing() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            other => other?,
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.wire().send_outgoing()
    }
}

impl Drop for TlsStream {
    fn drop(&mut self) {
        unsafe {
            // Says goodbye (close_notify), if the socket takes it at once.
            SSLClose(self.context);
            let _ = (*self.wire).send_outgoing();
            CFRelease(self.context);
            drop(Box::from_raw(self.wire));
        }
    }
}

/// A TLS failure in words.
fn describe(status: Status) -> String {
    match status {
        errSSLXCertChainInvalid | errSSLUnknownRootCert | errSSLNoRootCert | errSSLBadCert => "the server's certificate is not trusted".into(),
        errSSLHostNameMismatch => "the server's certificate is for another name".into(),
        errSSLCertExpired | errSSLCertNotYetValid => "the server's certificate has expired".into(),
        errSSLProtocol => "the server refused the secure connection, or does not speak TLS on this port".into(),
        errSSLNegotiation => "the server offered no encryption macOS accepts".into(),
        errSSLPeerHandshakeFail => "the server ended the handshake".into(),
        code => format!("TLS error {code}"),
    }
}
