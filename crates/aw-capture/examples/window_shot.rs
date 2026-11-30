//! Saves a picture of a program's largest window as the screen has it, by the program's
//! process id: for looking at what a test copy of the app shows, native surfaces included.
//!
//! `cargo run --release -p aw-capture --example window_shot -- <pid> <jpeg out>`

use anyhow::{Context, Result};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let pid: u32 = args.get(1).context("window_shot <pid> <jpeg out>")?.parse()?;
    let out = args.get(2).context("window_shot <pid> <jpeg out>")?;
    let window = aw_capture::capture::windows(0)
        .into_iter()
        .filter(|w| w.pid == pid && !w.minimized)
        .max_by_key(|w| w.width as u64 * w.height as u64)
        .context("that program has no window to look at")?;
    std::fs::write(out, aw_capture::snapshot::window(window.handle)?)?;
    println!("{} ({}x{}) saved to {out}", window.title, window.width, window.height);
    Ok(())
}
