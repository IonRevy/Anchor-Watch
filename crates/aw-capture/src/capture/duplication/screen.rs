//! A whole monitor captured with Desktop Duplication, which draws no outline round it:
//! each picture is the desk's copy of the desktop with the mouse pointer drawn on
//! (Desktop Duplication leaves it out).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;

use anyhow::Result;
use windows::Win32::Graphics::Gdi::HMONITOR;

use super::desk::{self, Gear, Seat, View, Watcher};
use super::drawn::{Painter, Pool, Shared, near, pointer_at};
use crate::clock::Clock;
use crate::gpu::Gpu;

pub(crate) struct Duplicated {
    shared: Arc<Shared>,
    seat: Option<Seat>,
    pub size: (u32, u32),
}

impl Duplicated {
    /// Fails if the monitor is not on the graphics card `gpu` is on, or Windows will not
    /// duplicate it: Windows Graphics Capture is then the way.
    /// `fps` is how many pictures a second are taken: no more are drawn.
    pub fn start(gpu: &Gpu, monitor: HMONITOR, fps: u32, arrived: Sender<()>) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        shared.set_rate(fps);
        let watcher = Whole {
            pool: Pool::new(&gpu.device),
            pointer_drawn: false,
            missed: false,
            clock: Clock::new(),
            shared: shared.clone(),
            arrived,
        };
        let (seat, area) = desk::sit(&Gear::of(gpu), monitor, Box::new(watcher))?;
        Ok(Self {
            shared,
            seat: Some(seat),
            size: (
                (area.right - area.left).max(1) as u32,
                (area.bottom - area.top).max(1) as u32,
            ),
        })
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    pub fn stop(&mut self) {
        self.seat = None;
    }
}

/// Hands out the whole monitor.
struct Whole {
    pool: Pool,
    pointer_drawn: bool,
    /// The screen changed while no picture was wanted.
    missed: bool,
    clock: Clock,
    shared: Arc<Shared>,
    arrived: Sender<()>,
}

impl Watcher for Whole {
    fn changed(&mut self, view: &View<'_>, painter: &mut Painter) {
        let area = view.area;
        // The pointer moved on another monitor, and was not on this picture before.
        if !view.desktop && !self.pointer_drawn && !pointer_at().is_some_and(|p| near(p, &area)) {
            return;
        }
        // Drawn only when a picture is wanted; the change is drawn once one is.
        if !self.shared.due(self.clock.now()) {
            self.missed = true;
            return;
        }
        self.missed = false;
        let size = (
            (area.right - area.left).max(1) as u32,
            (area.bottom - area.top).max(1) as u32,
        );
        let Ok(index) = self.pool.next(size) else {
            return;
        };
        let (out, out_view) = (
            self.pool.texture(index).clone(),
            self.pool.view(index).clone(),
        );
        let mut drawn = false;
        painter.locked(|painter| {
            unsafe { painter.context().CopyResource(&out, view.clean) };
            painter.pointer(&out_view, (area.left, area.top), |point| {
                drawn = near(point, &area);
                drawn
            });
        });
        self.pointer_drawn = drawn;
        self.pool.publish(index, &self.shared, &self.arrived);
    }

    fn pending(&self) -> bool {
        self.missed && self.shared.due(self.clock.now())
    }

    fn gone(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        let _ = self.arrived.send(());
    }
}
