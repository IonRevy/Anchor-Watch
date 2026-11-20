//! Capture without Windows' outline on Windows 10, where Windows Graphics Capture cannot
//! leave it out: a monitor with Desktop Duplication (`desk`, `screen`), and a window cut
//! out of its monitor's duplication while nothing covers it, printed by Windows while
//! something does (`window`). Pictures are drawn into textures of our own (`drawn`) and
//! handed out from there.

mod desk;
mod drawn;
mod screen;
mod window;

pub(super) use drawn::Shared;
pub(super) use screen::Duplicated;
pub(super) use window::Windowed;

use super::{Frame, Held};

/// The newest picture of a capture that hands out textures of its own.
pub(super) fn ours(shared: &Shared) -> Option<Frame> {
    let published = shared.take()?;
    Some(Frame {
        texture: published.texture,
        content_width: published.width,
        content_height: published.height,
        held: Held::Ours(published.held),
    })
}

#[cfg(test)]
mod tests;
