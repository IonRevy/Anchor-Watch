//! Media pipelines that run on their own threads and hand results to the UI.

#[cfg(windows)]
pub mod audio;
pub mod frame;
pub mod meter;
#[cfg(windows)]
pub mod outlet;
#[cfg(windows)]
pub mod output;
#[cfg(windows)]
pub mod scene;
#[cfg(windows)]
pub mod video;
