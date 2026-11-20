//! COM for a thread of this crate's.

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// COM for the calling thread while this lives. A thread that already has COM keeps
/// what it has, in whichever mode: either works for what this crate does.
pub(crate) struct Com(bool);

impl Com {
    pub(crate) fn init() -> Self {
        // S_FALSE (already started here) also counts, and needs its own uninitialize.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}
