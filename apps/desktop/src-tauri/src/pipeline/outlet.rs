//! Where encoded media goes while the host is live, and to an output (WHIP, RTMP, SRT).
//! Pipelines check it for every packet, so going live or ending, or starting an output,
//! never restarts capture.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use aw_transport::host::{AudioFrame, MediaSender};
use aw_transport::output::Output;

#[derive(Clone)]
pub struct LiveLink {
    /// Changes with every Go Live, so tracks know to start a fresh encoder.
    pub generation: u64,
    pub media: MediaSender,
    /// The channels live now: the audio tracks go with every one.
    pub channels: Arc<Mutex<Vec<u32>>>,
    /// When this live session started. Audio RTP time counts from here, so it keeps
    /// going up when a picture restarts for a quality or source change.
    pub started: Instant,
}

impl LiveLink {
    /// One track's packet, for the viewers of every live channel.
    pub fn audio(&self, track: usize, frame: AudioFrame) {
        let channels = self.channels.lock().unwrap().clone();
        for channel in channels {
            self.media.audio(channel, track, frame.clone());
        }
    }
}

#[derive(Default)]
pub struct Outlet {
    link: Mutex<Option<LiveLink>>,
    /// The outputs that run, and the channel they send: one encoded picture goes to
    /// every one of them.
    outputs: Mutex<(u32, Vec<Arc<Output>>)>,
}

impl Outlet {
    pub fn get(&self) -> Option<LiveLink> {
        self.link.lock().unwrap().clone()
    }

    pub fn set(&self, link: Option<LiveLink>) {
        *self.link.lock().unwrap() = link;
    }

    /// The outputs channel `channel`'s pictures also go to, while any run.
    pub fn outputs_for(&self, channel: u32) -> Vec<Arc<Output>> {
        let outputs = self.outputs.lock().unwrap();
        if outputs.0 == channel {
            outputs.1.clone()
        } else {
            Vec::new()
        }
    }

    /// The outputs that run from now on, and the channel they send; none: an empty list.
    pub fn set_outputs(&self, channel: u32, outputs: Vec<Arc<Output>>) {
        *self.outputs.lock().unwrap() = (channel, outputs);
    }
}
