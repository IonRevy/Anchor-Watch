//! Windows' own TLS (Schannel).

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::ptr::null_mut;

use anyhow::{Result, bail};
use windows::Win32::Foundation::{
    SEC_E_INCOMPLETE_MESSAGE, SEC_E_OK, SEC_I_CONTEXT_EXPIRED, SEC_I_CONTINUE_NEEDED,
    SEC_I_INCOMPLETE_CREDENTIALS, SEC_I_RENEGOTIATE,
};
use windows::Win32::Security::Authentication::Identity::*;
use windows::Win32::Security::Credentials::SecHandle;
use windows::core::{HRESULT, HSTRING};

pub struct TlsStream {
    tcp: TcpStream,
    credentials: SecHandle,
    context: SecHandle,
    host: HSTRING,
    sizes: SecPkgContext_StreamSizes,
    /// Received and not yet decrypted.
    incoming: Vec<u8>,
    /// Decrypted and not yet read.
    plain: Vec<u8>,
    plain_read: usize,
    /// Encrypted and not yet sent.
    outgoing: Vec<u8>,
    outgoing_sent: usize,
    /// The server ended TLS (close_notify).
    ended: bool,
}

// The handles are used from one thread at a time.
unsafe impl Send for TlsStream {}

const FLAGS: ISC_REQ_FLAGS = ISC_REQ_FLAGS(
    ISC_REQ_SEQUENCE_DETECT.0
        | ISC_REQ_REPLAY_DETECT.0
        | ISC_REQ_CONFIDENTIALITY.0
        | ISC_REQ_ALLOCATE_MEMORY.0
        | ISC_REQ_STREAM.0,
);

impl TlsStream {
    /// The socket under the TLS, for its timeouts. Windows keeps a read timeout with
    /// the handle it was set on, so setting it on a clone of the socket changes nothing
    /// here.
    pub fn socket(&self) -> &TcpStream {
        &self.tcp
    }

    /// Makes TLS with `host` over `tcp` (blocking; give the socket timeouts first).
    pub fn connect(tcp: TcpStream, host: &str) -> Result<Self> {
        let mut credentials = SecHandle::default();
        let schannel = SCHANNEL_CRED {
            dwVersion: SCHANNEL_CRED_VERSION,
            dwFlags: SCH_CRED_AUTO_CRED_VALIDATION
                | SCH_CRED_NO_DEFAULT_CREDS
                | SCH_USE_STRONG_CRYPTO,
            ..Default::default()
        };
        unsafe {
            AcquireCredentialsHandleW(
                None,
                UNISP_NAME_W,
                SECPKG_CRED_OUTBOUND,
                None,
                Some(&schannel as *const _ as *const _),
                None,
                None,
                &mut credentials,
                None,
            )?;
        }
        let mut stream = Self {
            tcp,
            credentials,
            context: SecHandle::default(),
            host: HSTRING::from(host),
            sizes: SecPkgContext_StreamSizes::default(),
            incoming: Vec::new(),
            plain: Vec::new(),
            plain_read: 0,
            outgoing: Vec::new(),
            outgoing_sent: 0,
            ended: false,
        };
        stream.handshake(true)?;
        unsafe {
            QueryContextAttributesW(
                &stream.context,
                SECPKG_ATTR_STREAM_SIZES,
                &mut stream.sizes as *mut _ as *mut _,
            )?;
        }
        Ok(stream)
    }

    /// Runs the handshake until it is done: from the start, or again when the server
    /// asks (renegotiation, TLS 1.3's messages after the handshake).
    fn handshake(&mut self, first: bool) -> Result<()> {
        let mut first = first;
        // The client speaks first; a renegotiation starts from what was received.
        let mut need_more = false;
        loop {
            if need_more {
                let mut buf = [0u8; 16 * 1024];
                let n = self.tcp.read(&mut buf)?;
                if n == 0 {
                    bail!("the server closed the connection during the TLS handshake");
                }
                self.incoming.extend_from_slice(&buf[..n]);
            }
            let mut input = [
                SecBuffer {
                    cbBuffer: self.incoming.len() as u32,
                    BufferType: SECBUFFER_TOKEN,
                    pvBuffer: self.incoming.as_mut_ptr() as *mut _,
                },
                SecBuffer {
                    cbBuffer: 0,
                    BufferType: SECBUFFER_EMPTY,
                    pvBuffer: null_mut(),
                },
            ];
            let input_desc = SecBufferDesc {
                ulVersion: SECBUFFER_VERSION,
                cBuffers: 2,
                pBuffers: input.as_mut_ptr(),
            };
            let mut output = [
                SecBuffer {
                    cbBuffer: 0,
                    BufferType: SECBUFFER_TOKEN,
                    pvBuffer: null_mut(),
                },
                SecBuffer {
                    cbBuffer: 0,
                    BufferType: SECBUFFER_ALERT,
                    pvBuffer: null_mut(),
                },
            ];
            let mut output_desc = SecBufferDesc {
                ulVersion: SECBUFFER_VERSION,
                cBuffers: 2,
                pBuffers: output.as_mut_ptr(),
            };
            let mut attributes = 0u32;
            let status = unsafe {
                InitializeSecurityContextW(
                    Some(&self.credentials),
                    (!first).then_some(&self.context as *const _),
                    Some(self.host.as_ptr()),
                    FLAGS,
                    0,
                    0,
                    (!first).then_some(&input_desc as *const _),
                    0,
                    Some(&mut self.context),
                    Some(&mut output_desc),
                    &mut attributes,
                    None,
                )
            };
            first = false;
            for b in &output {
                if !b.pvBuffer.is_null() {
                    if b.BufferType == SECBUFFER_TOKEN && b.cbBuffer > 0 {
                        let token = unsafe {
                            std::slice::from_raw_parts(b.pvBuffer as *const u8, b.cbBuffer as usize)
                        };
                        let sent = self.tcp.write_all(token);
                        unsafe {
                            let _ = FreeContextBuffer(b.pvBuffer);
                        }
                        sent?;
                    } else {
                        unsafe {
                            let _ = FreeContextBuffer(b.pvBuffer);
                        }
                    }
                }
            }
            match status {
                SEC_E_OK | SEC_I_CONTINUE_NEEDED => {
                    self.keep_extra(&input[1]);
                    if status == SEC_E_OK {
                        return Ok(());
                    }
                    need_more = self.incoming.is_empty();
                }
                SEC_E_INCOMPLETE_MESSAGE => need_more = true,
                // The server would like a client certificate; carry on without one.
                SEC_I_INCOMPLETE_CREDENTIALS => need_more = false,
                e => bail!(describe(e)),
            }
        }
    }

    /// Keeps the bytes Schannel did not use (the start of the next message).
    fn keep_extra(&mut self, extra: &SecBuffer) {
        if extra.BufferType == SECBUFFER_EXTRA && extra.cbBuffer > 0 {
            let n = extra.cbBuffer as usize;
            self.incoming.drain(..self.incoming.len() - n);
        } else {
            self.incoming.clear();
        }
    }

    /// Decrypts one record from `incoming` if it is all there. False if more is needed.
    fn decrypt(&mut self) -> io::Result<bool> {
        let mut buffers = [
            SecBuffer {
                cbBuffer: self.incoming.len() as u32,
                BufferType: SECBUFFER_DATA,
                pvBuffer: self.incoming.as_mut_ptr() as *mut _,
            },
            SecBuffer::default(),
            SecBuffer::default(),
            SecBuffer::default(),
        ];
        let desc = SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 4,
            pBuffers: buffers.as_mut_ptr(),
        };
        let status = unsafe { DecryptMessage(&self.context, &desc, 0, None) };
        match status {
            SEC_E_OK | SEC_I_RENEGOTIATE => {
                for b in &buffers {
                    if b.BufferType == SECBUFFER_DATA && b.cbBuffer > 0 {
                        let data = unsafe {
                            std::slice::from_raw_parts(b.pvBuffer as *const u8, b.cbBuffer as usize)
                        };
                        self.plain.extend_from_slice(data);
                    }
                }
                let extra = buffers
                    .iter()
                    .find(|b| b.BufferType == SECBUFFER_EXTRA)
                    .copied()
                    .unwrap_or_default();
                self.keep_extra(&extra);
                if status == SEC_I_RENEGOTIATE {
                    self.handshake(false).map_err(io::Error::other)?;
                }
                Ok(true)
            }
            SEC_E_INCOMPLETE_MESSAGE => Ok(false),
            SEC_I_CONTEXT_EXPIRED => {
                self.ended = true;
                Ok(true)
            }
            e => Err(io::Error::other(describe(e))),
        }
    }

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

    fn encrypt(&mut self, data: &[u8]) -> io::Result<()> {
        let (header, trailer) = (self.sizes.cbHeader as usize, self.sizes.cbTrailer as usize);
        let max = (self.sizes.cbMaximumMessage as usize).max(1);
        for chunk in data.chunks(max) {
            let mut record = vec![0u8; header + chunk.len() + trailer];
            record[header..header + chunk.len()].copy_from_slice(chunk);
            let base = record.as_mut_ptr();
            let mut buffers = [
                SecBuffer {
                    cbBuffer: header as u32,
                    BufferType: SECBUFFER_STREAM_HEADER,
                    pvBuffer: base as *mut _,
                },
                SecBuffer {
                    cbBuffer: chunk.len() as u32,
                    BufferType: SECBUFFER_DATA,
                    pvBuffer: unsafe { base.add(header) } as *mut _,
                },
                SecBuffer {
                    cbBuffer: trailer as u32,
                    BufferType: SECBUFFER_STREAM_TRAILER,
                    pvBuffer: unsafe { base.add(header + chunk.len()) } as *mut _,
                },
                SecBuffer::default(),
            ];
            let desc = SecBufferDesc {
                ulVersion: SECBUFFER_VERSION,
                cBuffers: 4,
                pBuffers: buffers.as_mut_ptr(),
            };
            let status = unsafe { EncryptMessage(&self.context, 0, &desc, 0) };
            if status != SEC_E_OK {
                return Err(io::Error::other(describe(status)));
            }
            let length = (buffers[0].cbBuffer + buffers[1].cbBuffer + buffers[2].cbBuffer) as usize;
            self.outgoing.extend_from_slice(&record[..length]);
        }
        Ok(())
    }
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.plain_read < self.plain.len() {
                let n = buf.len().min(self.plain.len() - self.plain_read);
                buf[..n].copy_from_slice(&self.plain[self.plain_read..self.plain_read + n]);
                self.plain_read += n;
                if self.plain_read == self.plain.len() {
                    self.plain.clear();
                    self.plain_read = 0;
                }
                return Ok(n);
            }
            if self.ended {
                return Ok(0);
            }
            if !self.incoming.is_empty() && self.decrypt()? {
                continue;
            }
            let mut more = [0u8; 16 * 1024];
            let n = self.tcp.read(&mut more)?;
            if n == 0 {
                return Ok(0);
            }
            self.incoming.extend_from_slice(&more[..n]);
        }
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.send_outgoing()?;
        let n = buf
            .len()
            .min(4 * self.sizes.cbMaximumMessage.max(1) as usize);
        self.encrypt(&buf[..n])?;
        match self.send_outgoing() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            other => other?,
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_outgoing()
    }
}

impl Drop for TlsStream {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteSecurityContext(&self.context);
            let _ = FreeCredentialsHandle(&self.credentials);
        }
    }
}

/// A TLS failure in words.
fn describe(status: HRESULT) -> String {
    match status.0 as u32 {
        0x8009_0325 => "the server's certificate is not trusted".into(),
        0x8009_0322 => "the server's certificate is for another name".into(),
        0x8009_0328 => "the server's certificate has expired".into(),
        0x8009_0326 => {
            "the server refused the secure connection, or does not speak TLS on this port".into()
        }
        0x8009_0331 => "the server offered no encryption Windows accepts".into(),
        0x8009_0327 => "the server ended the handshake".into(),
        code => format!("TLS error {code:#010x}"),
    }
}
