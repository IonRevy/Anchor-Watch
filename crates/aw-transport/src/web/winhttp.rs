//! Windows' own HTTP stack (WinHTTP): certificates are checked by Windows and the system's
//! proxy settings apply.

use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::{Answer, Server};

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
