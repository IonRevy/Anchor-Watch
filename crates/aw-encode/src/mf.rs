//! What everything that uses Media Foundation shares (the encoders here, and the
//! decoders, the clip reader, the cameras and the app's pipelines through this crate):
//! starting it on a thread, a transform's stream IDs, and a sample's bytes.

use std::ptr::null_mut;

use anyhow::{Context, Result};
use windows::Win32::Media::MediaFoundation::{
    IMFSample, IMFTransform, MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Media Foundation (and COM) for the calling thread, from `start` until dropped. Drop
/// it on the thread that started it, after everything made with it.
pub struct MediaFoundation {
    com: bool,
}

impl MediaFoundation {
    pub fn start() -> Result<Self> {
        // S_FALSE (already initialized here) also counts, and needs its own uninitialize.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            if com {
                unsafe { CoUninitialize() };
            }
            return Err(e).context("could not start Media Foundation");
        }
        Ok(Self { com })
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

/// A transform's input and output stream IDs. Transforms with one fixed input and
/// output stream may not implement `GetStreamIDs`; theirs are both 0.
pub fn stream_ids(transform: &IMFTransform) -> (u32, u32) {
    let mut input = [0u32];
    let mut output = [0u32];
    match unsafe { transform.GetStreamIDs(&mut input, &mut output) } {
        Ok(()) => (input[0], output[0]),
        Err(_) => (0, 0),
    }
}

/// A sample's bytes, copied out.
pub fn sample_bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut ptr = null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut ptr, None, Some(&mut len))?;
        let bytes = std::slice::from_raw_parts(ptr, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}
