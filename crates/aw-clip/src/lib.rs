//! Clip export: copies the video frames (H.264 or HEVC) without re-encoding, decodes the Opus tracks,
//! applies per-track gain, mixes, encodes AAC and muxes an MP4.
//!
//! A clip is cut from the rewind cache (`aw-cache`) by in and out points on the stream's
//! timeline. Video is copied from the keyframe before the in point, and the MP4's edit list
//! starts playback exactly at the in point, so nothing is re-encoded. Frames are timed by
//! when the host captured them, not when they arrived, so a clip plays smoother than the
//! network delivered it and its audio and video line up as they were captured.

pub use aw_proto::h264;
pub mod demux;
pub mod fmp4;
pub mod mix;
pub mod mp4;

#[cfg(windows)]
mod export;
#[cfg(windows)]
pub mod probe;

#[cfg(windows)]
pub use export::{ClipRequest, ClipResult, MAX_CLIP_MS, MIN_CLIP_MS, export};
