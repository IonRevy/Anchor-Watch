//! Video and audio capture sources.
//!
//! Windows back end: Windows Graphics Capture (and, without its outline on Windows 10,
//! Desktop Duplication) for displays, a GPU BGRA to NV12
//! converter feeding the encoder, and WASAPI loopback plus process loopback for audio
//! (process loopback is what makes audio masking possible).

#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod clock;
#[cfg(windows)]
mod com;
#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod gpu;
#[cfg(windows)]
pub mod nv12;
#[cfg(windows)]
pub mod processes;
#[cfg(windows)]
pub mod snapshot;
#[cfg(windows)]
pub mod surface;
