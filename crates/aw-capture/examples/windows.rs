//! Lists the windows the app offers as a video source.
//!
//! cargo run -p aw-capture --example windows

fn main() -> anyhow::Result<()> {
    let procs = aw_capture::processes::snapshot()?;
    for w in aw_capture::capture::windows(std::process::id()) {
        let exe = aw_capture::processes::exe_name(&procs, w.pid);
        let minimized = if w.minimized { "  (minimized)" } else { "" };
        println!("{}x{}  {}  [{exe}]{minimized}", w.width, w.height, w.title);
    }
    Ok(())
}
