//! aw-denoise as a WebAssembly module, for the web page's audio thread: the call's
//! microphone is opened by the page, so its noise is taken out there.
//!
//! The page makes one [`Denoiser`] for a microphone, writes each block of samples the
//! audio thread hands it (128 at a time) into the denoiser's buffer, calls
//! [`aw_denoise_process`] and reads the block back. The sound comes out one frame
//! (10 ms) late for the gathering into frames, and one more for the suppressor itself.

use aw_denoise::Stream;

pub struct Denoiser {
    stream: Stream,
    buffer: Vec<f32>,
}

/// A denoiser for one channel at 48 kHz, with room for `block` samples at a time.
#[unsafe(no_mangle)]
pub extern "C" fn aw_denoise_new(block: usize) -> *mut Denoiser {
    Box::into_raw(Box::new(Denoiser {
        stream: Stream::rnnoise(),
        buffer: vec![0.0; block],
    }))
}

/// Where the page writes a block and reads it back: `block` samples from -1 to 1.
///
/// # Safety
/// `denoiser` is one [`aw_denoise_new`] gave that has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aw_denoise_buffer(denoiser: *mut Denoiser) -> *mut f32 {
    unsafe { (*denoiser).buffer.as_mut_ptr() }
}

/// Suppresses the noise in the buffer's first `samples` samples, in place.
///
/// # Safety
/// `denoiser` is one [`aw_denoise_new`] gave that has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aw_denoise_process(denoiser: *mut Denoiser, samples: usize) {
    let denoiser = unsafe { &mut *denoiser };
    let samples = samples.min(denoiser.buffer.len());
    denoiser.stream.process(&mut denoiser.buffer[..samples]);
}

/// # Safety
/// `denoiser` is one [`aw_denoise_new`] gave, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aw_denoise_free(denoiser: *mut Denoiser) {
    drop(unsafe { Box::from_raw(denoiser) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_through_the_buffer_are_what_a_stream_gives() {
        const BLOCK: usize = 128;
        let (mut seed, mut low) = (0x2545_f491u32, 0.0f32);
        let sound: Vec<f32> = (0..BLOCK * 200)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                low = low * 0.9 + (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * 0.01;
                low + 0.1 * (i as f32 * 0.02).sin()
            })
            .collect();
        let mut wanted = sound.clone();
        let mut stream = Stream::rnnoise();
        for block in wanted.chunks_mut(BLOCK) {
            stream.process(block);
        }

        let mut got = Vec::new();
        unsafe {
            let denoiser = aw_denoise_new(BLOCK);
            for block in sound.chunks(BLOCK) {
                let buffer = std::slice::from_raw_parts_mut(aw_denoise_buffer(denoiser), BLOCK);
                buffer.copy_from_slice(block);
                aw_denoise_process(denoiser, BLOCK);
                got.extend_from_slice(std::slice::from_raw_parts(
                    aw_denoise_buffer(denoiser),
                    BLOCK,
                ));
            }
            // More than the buffer holds is not read.
            aw_denoise_process(denoiser, BLOCK * 10);
            aw_denoise_free(denoiser);
        }
        assert_eq!(got, wanted);
        assert!(got[2000..].iter().any(|s| *s != 0.0));
    }
}
