//! Lists what the app offers as audio sources: apps with sound, and inputs.
//!
//! cargo run -p aw-capture --example sources

fn main() -> anyhow::Result<()> {
    println!("Apps with sound:");
    for app in aw_capture::processes::audio_apps(std::process::id())? {
        let playing = if app.playing { "  (playing)" } else { "" };
        println!("  {} [{}, pid {}]{playing}", app.name, app.exe, app.root);
    }
    println!("Inputs:");
    for input in aw_capture::audio::input_devices()? {
        let default = if input.default { "  (default)" } else { "" };
        println!("  {}{default}", input.name);
    }
    Ok(())
}
