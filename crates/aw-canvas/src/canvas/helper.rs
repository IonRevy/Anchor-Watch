//! Plugins' helper effects: a program of the plugin's own does the work, on pictures the
//! canvas shares with it on the graphics card.
//!
//! For each layer a helper effect is on there is a session: three pairs of pictures
//! (input, output) and a fence, made by the system's own part of the canvas (an
//! [`Exchange`]) and lent to the helper. Each frame of the program the canvas copies the
//! picture as the effects before left it into the next input, and its submission sets
//! the fence to `2n - 1`; then the helper is told about frame `n`, and sets the fence to
//! `2n` when it has written the output. The canvas never waits for it: it shows the
//! newest output the helper has finished, so the effect is a frame late. A frame is sent
//! only once the helper has finished the one before, since the fence only goes up (CUDA
//! and Vulkan refuse a signal lower than its value): a helper slower than the frame rate
//! skips frames. One that stays behind for about two seconds, or fails, stops on that
//! layer, and the picture goes on as if the effect were not there.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::effects::NONE;
use super::plugin::values;
use super::{Canvas, FULL, Pipe, Stage, Step, draw};
use crate::{Exchange, HelperState, PluginHelper};

/// Frames in a row a helper may be too far behind before its session is stopped.
const LATE: u32 = 120;

pub(super) type ExchangeMaker = Box<dyn FnMut((u32, u32)) -> anyhow::Result<Exchange> + Send>;

/// One layer's session with a helper.
struct Session {
    helper: Arc<PluginHelper>,
    id: u32,
    size: (u32, u32),
    exchange: Exchange,
    inputs: [wgpu::TextureView; 3],
    outputs: [(wgpu::TextureView, wgpu::BindGroup); 3],
    /// The last frame sent.
    sent: u64,
    /// The values the helper has.
    values: [f32; 12],
    /// Frames in a row it was too far behind to be sent another.
    late: u32,
    /// The program draw it was last drawn in.
    used: u64,
    stopped: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.helper.link.close(self.id);
    }
}

#[derive(Default)]
pub(super) struct Helpers {
    maker: Option<ExchangeMaker>,
    sessions: HashMap<(u64, String), Session>,
    /// Counts the program's draws.
    generation: u64,
    /// Frames to signal with the next submission and then send: by session, `n`, slot.
    due: Vec<((u64, String), u64, u32)>,
    /// Fence values the next submission waits for first, by session.
    waits: Vec<((u64, String), u64)>,
    /// Sessions that could not be made, so they are not tried every frame.
    refused: HashMap<(u64, String), String>,
}

impl Canvas {
    /// What makes the pictures and fence a helper shares (`Exchange`). Without it, helper
    /// effects do nothing.
    pub fn set_exchange_maker(&mut self, maker: impl FnMut((u32, u32)) -> anyhow::Result<Exchange> + Send + 'static) {
        self.helpers.maker = Some(Box::new(maker));
    }

    /// A program draw begins: sessions the last one did not draw are closed.
    pub(super) fn begin_program(&mut self) {
        self.keep_history = true;
        let h = &mut self.helpers;
        h.generation += 1;
        let keep = h.generation.saturating_sub(1);
        h.sessions.retain(|_, s| s.used >= keep);
    }

    /// Lets go of layer `key`'s sessions.
    pub(super) fn forget_helpers(&mut self, key: u64) {
        self.helpers.sessions.retain(|(k, _), _| *k != key);
        self.helpers.refused.retain(|(k, _), _| *k != key);
    }

    /// Before a submission: the fences it signals and waits for.
    pub(super) fn helpers_before_submit(&mut self) {
        let h = &self.helpers;
        for (id, value) in &h.waits {
            if let Some(s) = h.sessions.get(id) {
                s.exchange.fence.wait_next(&self.queue, *value);
            }
        }
        for (id, n, _) in &h.due {
            if let Some(s) = h.sessions.get(id) {
                s.exchange.fence.signal_next(&self.queue, 2 * n - 1);
            }
        }
    }

    /// After it: the helpers are told about their frames.
    pub(super) fn helpers_after_submit(&mut self) {
        let h = &mut self.helpers;
        h.waits.clear();
        for (id, n, slot) in h.due.drain(..) {
            if let Some(s) = h.sessions.get(&id) {
                s.helper.link.frame(s.id, n, slot);
            }
        }
    }

    /// Helper effect `part`, the `n`th of layer `key`'s effects, on `stage`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn helper_effect(
        &mut self,
        key: u64,
        n: usize,
        part: &str,
        given: &BTreeMap<String, f32>,
        stage: &Stage,
        helper: Arc<PluginHelper>,
        steps: &mut Vec<Step>,
    ) -> Option<Stage> {
        let size = stage.content;
        let id = (key, format!("{n}/{part}"));
        let (flat, count) = values(&helper.settings, given);
        // A session for another size or another run of the helper is opened afresh.
        if self.helpers.sessions.get(&id).is_some_and(|s| s.size != size || s.helper.version != helper.version) {
            self.helpers.sessions.remove(&id);
            self.helpers.refused.remove(&id);
        }
        if !self.helpers.sessions.contains_key(&id) {
            // Only the program opens sessions; a preview shows what the program has.
            if !self.keep_history || self.helpers.refused.contains_key(&id) {
                return None;
            }
            let made = match self.helpers.maker.as_mut() {
                Some(maker) => maker(size),
                None => Err(anyhow::anyhow!("this canvas cannot share pictures with a helper")),
            };
            let exchange = match made {
                Ok(e) => e,
                Err(e) => {
                    let why = format!("The pictures for the helper could not be made: {e:#}");
                    eprintln!("canvas: {part}: {why}");
                    helper.link.stopped(0, &why);
                    self.helpers.refused.insert(id, why);
                    return None;
                }
            };
            let Some(session) = helper.link.open(size, exchange.handles, exchange.fence_handle, &flat[..count]) else {
                self.helpers.refused.insert(id, "the helper could not be asked".into());
                return None;
            };
            let view = |t: &wgpu::Texture| t.create_view(&Default::default());
            let inputs = [view(&exchange.inputs[0]), view(&exchange.inputs[1]), view(&exchange.inputs[2])];
            let output = |i: usize| {
                let v = view(&exchange.outputs[i]);
                let bind = self.bind(&v, &self.white);
                (v, bind)
            };
            let outputs = [output(0), output(1), output(2)];
            let made = Session {
                helper: helper.clone(),
                id: session,
                size,
                exchange,
                inputs,
                outputs,
                sent: 0,
                values: flat,
                late: 0,
                used: self.helpers.generation,
                stopped: false,
            };
            self.helpers.sessions.insert(id.clone(), made);
        }
        let program = self.keep_history;
        let generation = self.helpers.generation;
        let s = self.helpers.sessions.get_mut(&id).expect("made above");
        if program {
            s.used = generation;
        }
        if s.stopped {
            return None;
        }
        match s.helper.link.state(s.id) {
            HelperState::Opening => return None,
            HelperState::Failed(why) => {
                eprintln!("canvas: {part} stopped on a layer: {why}");
                s.helper.link.stopped(s.id, &why);
                s.stopped = true;
                return None;
            }
            HelperState::Open => {}
        }
        for i in 0..count {
            if s.values[i] != flat[i] {
                s.helper.link.set(s.id, i as u32, flat[i]);
                s.values[i] = flat[i];
            }
        }
        let done = s.exchange.fence.completed() / 2;
        if program {
            let next = s.sent + 1;
            // The next frame goes once the helper has finished the last: the fence only
            // goes up (CUDA and Vulkan refuse a signal lower than its value), so `2n + 1`
            // must not be signalled before the helper's `2n`.
            if done >= s.sent {
                let slot = ((next - 1) % 3) as usize;
                let input = s.inputs[slot].clone();
                s.sent = next;
                s.late = 0;
                steps.push(draw(&input, size, Pipe::Copy, stage, FULL, (0, 0, size.0, size.1), NONE, None));
                self.helpers.due.push((id.clone(), next, slot as u32));
            } else {
                s.late += 1;
                if s.late > LATE {
                    let why = "The helper stopped keeping up with the picture.";
                    eprintln!("canvas: {part}: {why}");
                    s.helper.link.stopped(s.id, why);
                    s.stopped = true;
                    return None;
                }
            }
        }
        let s = &self.helpers.sessions[&id];
        if done == 0 {
            return None;
        }
        let (view, bind) = s.outputs[((done - 1) % 3) as usize].clone();
        self.helpers.waits.push((id, 2 * done));
        Some(Stage {
            view,
            bind,
            size,
            content: size,
            opaque: false,
            premultiplied: s.helper.premultiplied,
            work: None,
            pad: stage.pad,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::{Effect, ExchangeFence, Filter, HelperLink, LayerSpec, Picture, PluginPart, PluginValue, adapters, open};

    /// A fence on the processor: a submission's signal counts as done at once.
    struct CpuFence(Arc<AtomicU64>, Arc<Mutex<Vec<u64>>>);

    impl ExchangeFence for CpuFence {
        fn completed(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
        fn signal_next(&self, _: &wgpu::Queue, value: u64) {
            self.1.lock().unwrap().push(value);
        }
        fn wait_next(&self, _: &wgpu::Queue, _: u64) {}
    }

    /// A helper played by the test: each frame it copies the input into the output with
    /// the graphics card and sets the fence.
    struct Fake {
        device: wgpu::Device,
        queue: wgpu::Queue,
        pictures: Mutex<Option<([wgpu::Texture; 3], [wgpu::Texture; 3], (u32, u32))>>,
        fence: Arc<AtomicU64>,
        frames: Mutex<Vec<(u64, u32)>>,
        sets: Mutex<Vec<(u32, f32)>>,
        /// Frames it holds back, as a slow helper would.
        hold: Mutex<bool>,
    }

    impl HelperLink for Fake {
        fn open(&self, _: (u32, u32), _: [(u64, u64); 3], _: u64, values: &[f32]) -> Option<u32> {
            assert_eq!(values, &[1.0]);
            Some(7)
        }
        fn state(&self, _: u32) -> HelperState {
            HelperState::Open
        }
        fn set(&self, _: u32, setting: u32, value: f32) {
            self.sets.lock().unwrap().push((setting, value));
        }
        fn frame(&self, session: u32, n: u64, slot: u32) {
            assert_eq!(session, 7);
            self.frames.lock().unwrap().push((n, slot));
            if *self.hold.lock().unwrap() {
                return;
            }
            let pictures = self.pictures.lock().unwrap();
            let (inputs, outputs, size) = pictures.as_ref().unwrap();
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_texture(
                inputs[slot as usize].as_image_copy(),
                outputs[slot as usize].as_image_copy(),
                wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            );
            self.queue.submit([encoder.finish()]);
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            self.fence.store(2 * n, Ordering::SeqCst);
        }
        fn close(&self, _: u32) {}
        fn stopped(&self, _: u32, _: &str) {}
    }

    fn picture(device: &wgpu::Device, size: (u32, u32), usage: wgpu::TextureUsages) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: crate::FORMAT,
            usage,
            view_formats: &[],
        })
    }

    fn red_at(p: &Picture) -> i32 {
        p.pixels[(((p.height / 2) * p.width + p.width / 2) * 4 + 2) as usize] as i32
    }

    #[test]
    fn a_helper_gets_frames_and_its_output_is_shown_a_frame_late() {
        let adapter = adapters().into_iter().next().expect("a graphics card");
        let (device, queue) = open(&adapter).unwrap();
        let mut c = Canvas::new(device.clone(), queue.clone(), 64, 64, Filter::Fast).unwrap();
        let fence = Arc::new(AtomicU64::new(0));
        let signals = Arc::new(Mutex::new(Vec::new()));
        let fake = Arc::new(Fake {
            device: device.clone(),
            queue: queue.clone(),
            pictures: Mutex::new(None),
            fence: fence.clone(),
            frames: Mutex::new(Vec::new()),
            sets: Mutex::new(Vec::new()),
            hold: Mutex::new(false),
        });
        let (made_fence, made_signals, made_fake) = (fence.clone(), signals.clone(), fake.clone());
        c.set_exchange_maker(move |size| {
            use wgpu::TextureUsages as U;
            let d = &made_fake.device;
            let make = |usage| [picture(d, size, usage), picture(d, size, usage), picture(d, size, usage)];
            let inputs = make(U::RENDER_ATTACHMENT | U::COPY_SRC);
            let outputs = make(U::TEXTURE_BINDING | U::COPY_DST);
            *made_fake.pictures.lock().unwrap() = Some((inputs.clone(), outputs.clone(), size));
            Ok(Exchange {
                inputs,
                outputs,
                handles: [(1, 2); 3],
                fence_handle: 3,
                fence: Box::new(CpuFence(made_fence.clone(), made_signals.clone())),
                keep: Box::new(()),
            })
        });
        let link: Arc<dyn HelperLink> = fake.clone();
        let part = PluginPart::Helper(Arc::new(PluginHelper {
            version: "1".into(),
            link,
            settings: vec![PluginValue { key: "amount".into(), default: 1.0, min: 0.0, max: 1.0 }],
            premultiplied: false,
        }));
        c.set_plugin_loader(move |id| (id == "test/helper").then(|| part.clone()));
        c.upload(1, 32, 32, &[0, 0, 200, 255].repeat(32 * 32)).unwrap();
        let target = c.new_target();
        let view = target.create_view(&Default::default());
        let draw = |c: &mut Canvas, settings: &[(&str, f32)]| {
            let effects = [Effect::Plugin { part: "test/helper".into(), settings: settings.iter().map(|(k, v)| (k.to_string(), *v)).collect() }];
            c.render(&[LayerSpec { key: 1, effects: &effects, place: None }], &view).unwrap();
            c.read(&target, 64, 64).unwrap()
        };
        // The first frame: nothing from the helper yet, so the picture as it is.
        assert!((red_at(&draw(&mut c, &[])) - 200).abs() <= 2);
        assert_eq!(*fake.frames.lock().unwrap(), vec![(1, 0)]);
        assert_eq!(*signals.lock().unwrap(), vec![1]);
        // Then what the helper drew, and the slots go round.
        for _ in 0..4 {
            assert!((red_at(&draw(&mut c, &[])) - 200).abs() <= 2);
        }
        assert_eq!(fake.frames.lock().unwrap().iter().map(|f| f.1).collect::<Vec<_>>(), vec![0, 1, 2, 0, 1]);
        // A value changed is sent once.
        draw(&mut c, &[("amount", 0.5)]);
        draw(&mut c, &[("amount", 0.5)]);
        assert_eq!(*fake.sets.lock().unwrap(), vec![(0, 0.5)]);
        // A helper that has not finished its frame is sent no other.
        *fake.hold.lock().unwrap() = true;
        let before = fake.frames.lock().unwrap().len();
        for _ in 0..6 {
            draw(&mut c, &[("amount", 0.5)]);
        }
        assert_eq!(fake.frames.lock().unwrap().len(), before + 1);
        // The effect gone from the layer: its session is closed with the next draw.
        c.render(&[LayerSpec { key: 1, effects: &[], place: None }], &view).unwrap();
        c.render(&[LayerSpec { key: 1, effects: &[], place: None }], &view).unwrap();
        assert!(c.helpers.sessions.is_empty());
    }
}
