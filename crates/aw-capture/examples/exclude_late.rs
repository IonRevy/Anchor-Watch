//! What does process loopback count as a process's tree?
//!
//! `exclude_late <pid> <seconds> [webview]` captures three things side by side: the whole
//! device, everything except `<pid>`'s tree, and only `<pid>`'s tree. It prints how strong
//! a 997 Hz tone is in each, twice a second. With `webview`, the tree is that of the
//! WebView2 browser process the app at `<pid>` hosts (`processes::webview_root`).
//!
//! Play the tone from the process in question (the app's `AW_TONE` switch, or an
//! oscillator in a web view) while this runs. Measured on Windows 10 19045:
//! - a child started after the capture did is left out like any other;
//! - a web view's sound is NOT left out with its app's tree (its audio process is two
//!   levels down), but is with its browser process's tree.
#[cfg(windows)]
fn main() {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use aw_capture::audio::{RATE, Source, capture_stream};
    use aw_capture::processes;

    let mut args = std::env::args().skip(1);
    let mut pid: u32 = args.next().and_then(|a| a.parse().ok()).expect("pid");
    let seconds: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(10);
    if args.next().as_deref() == Some("webview") {
        let procs = processes::snapshot().expect("processes");
        let root = processes::webview_root(&procs, pid);
        println!("web view under {pid}: {root:?}");
        pid = root.expect("the app hosts no web view");
    }
    let until = Instant::now() + Duration::from_secs(seconds);
    let window = RATE as usize / 2;

    let run = move |source: Source| {
        let out = Arc::new(Mutex::new(Vec::<f64>::new()));
        let levels = out.clone();
        let handle = std::thread::spawn(move || {
            let mut held: Vec<f32> = Vec::new();
            let result = capture_stream(
                source,
                10,
                || Instant::now() >= until,
                |packet| {
                    held.extend(packet.samples.chunks(2).map(|c| c[0]));
                    while held.len() >= window {
                        let rest = held.split_off(window);
                        levels.lock().unwrap().push(tone(&held, 997.0));
                        held = rest;
                    }
                },
            );
            if let Err(e) = result {
                eprintln!("{e:#}");
            }
        });
        (handle, out)
    };
    fn tone(samples: &[f32], hz: f64) -> f64 {
        // Goertzel: the amplitude of one frequency.
        let w = std::f64::consts::TAU * hz / aw_capture::audio::RATE as f64;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in samples {
            let s0 = x as f64 + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
        2.0 * power.max(0.0).sqrt() / samples.len() as f64
    }

    let runs = [
        run(Source::WholeDevice),
        run(Source::ExcludeTree(pid)),
        run(Source::IncludeTree(pid)),
    ];
    let columns: Vec<Vec<f64>> = runs
        .into_iter()
        .map(|(handle, levels)| {
            handle.join().unwrap();
            levels.lock().unwrap().clone()
        })
        .collect();
    println!("half-second   whole-device   all-but-tree   only-tree");
    for i in 0..columns.iter().map(Vec::len).max().unwrap_or(0) {
        let at = |c: usize| columns[c].get(i).copied().unwrap_or(f64::NAN);
        println!(
            "{i:>6}        {:>10.6}     {:>10.6}   {:>10.6}",
            at(0),
            at(1),
            at(2)
        );
    }
}

#[cfg(not(windows))]
fn main() {}
