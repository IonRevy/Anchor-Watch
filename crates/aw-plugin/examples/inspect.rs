//! Opens a plugin (an `.awp` or its folder) the way Anchor Watch does and says what the
//! app would make of it; with `--check`, also runs its dependency check on this PC.
//!
//! ```text
//! cargo run -p aw-plugin --example inspect -- "Plugins/Webcam Image Denoise/webcam-denoise.awp" --check
//! ```

use std::path::PathBuf;

use aw_plugin::check::{self, Answer};
use aw_plugin::{Plugin, platform};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: inspect <plugin.awp or folder> [--check [adapter]]");
        std::process::exit(2);
    };
    let run_check = args.next().as_deref() == Some("--check");
    let adapter = args.next().unwrap_or_else(|| "0x0000000000000000".into());
    let p = match Plugin::open(&path) {
        Ok(p) => p,
        Err(r) => {
            println!("refused ({}): {}", r.name.or(r.id).unwrap_or_default(), r.reason);
            std::process::exit(1);
        }
    };
    let m = &p.manifest;
    println!("{} {} by {} ({})", m.plugin.name, m.plugin.version, m.plugin.author, m.plugin.id);
    println!("  {}", m.plugin.description);
    println!("  fingerprint {}", p.fingerprint);
    println!("  settings of its own: {}", m.plugin.setting.len());
    for part in m.parts_on(platform()) {
        println!("  {} {} ({}): {} settings", part.kind, part.id, part.name, part.settings.len());
        for r in part.roles {
            let sources = r.sources.as_ref().map_or("every source".to_string(), |s| s.join(", "));
            println!("    role {} ({sources})", r.name);
        }
    }
    let deps = m.dependencies_on(platform());
    for d in &deps {
        println!("  needs {} ({:?}): {}", d.id, d.kind, d.name);
    }
    if !run_check {
        return;
    }
    let Some(program) = m.check.get(platform()) else {
        println!("no check for {}", platform());
        return;
    };
    let cache = std::env::temp_dir().join("aw-plugin-inspect");
    let exe = p.program(&cache, program).expect("the check program unpacks");
    let folder = exe.parent().unwrap().to_path_buf();
    let defaults = m.plugin.setting.iter().map(|s| (s.key.clone(), s.default)).collect();
    match check::run(&exe, &folder, &adapter, &defaults, |line| eprintln!("  check: {line}")) {
        Ok(Answer::Ready { .. }) => println!("check: ready, nothing is missing"),
        Ok(Answer::Unavailable { reason, parts, needs }) => {
            println!("check: unavailable: {reason}");
            for n in needs {
                println!("  missing {} (download: {:?})", n.dependency, n.download);
            }
            if !parts.is_empty() {
                println!("  parts: {parts:?}");
            }
        }
        Err(e) => println!("check: did not work: {e:#}"),
    }
}
