//! Encoding: Media Foundation hardware H.264 encoders (NVENC, AMF, QSV) fed with D3D11
//! textures, a plugin's encoder program in their place where one takes the card
//! (`program::ProgramEncoder`), Windows' software H.264 encoder for PCs without one
//! (`h264::SwEncoder`),
//! Opus for audio tracks, Windows' AAC encoder for clips and for RTMP and SRT outputs,
//! and the conversion of decoded sound to the 48 kHz stereo all of them take (`pcm`).

#[cfg(windows)]
pub mod aac;
#[cfg(windows)]
pub mod h264;
#[cfg(windows)]
pub mod mf;
pub mod opus;
pub mod pcm;
#[cfg(windows)]
pub mod program;
#[cfg(windows)]
pub mod program_decoder;
#[cfg(windows)]
mod software;
