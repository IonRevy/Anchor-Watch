//! Prints what Windows' own MP4 reader finds in a clip, as JSON. `--tone <Hz>` also
//! measures one frequency in each audio track.
//!
//! cargo run -p aw-clip --example probe -- clip.mp4 [--tone 997]

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: probe <clip.mp4> [--tone <Hz>]");
        std::process::exit(2);
    };
    let tone = args
        .iter()
        .position(|a| a == "--tone")
        .and_then(|i| args.get(i + 1))
        .and_then(|hz| hz.to_str()?.parse().ok());
    match aw_clip::probe::probe(std::path::Path::new(path), true, tone) {
        Ok(probe) => println!("{}", serde_json::to_string_pretty(&probe).unwrap()),
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    }
}
