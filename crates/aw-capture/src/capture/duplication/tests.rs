mod handover;

use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use super::drawn::{Painter, Pool, Shared, target};
use super::screen::Duplicated;
use super::window::Windowed;
use super::ours;
use crate::capture::wgc::Graphics;
use crate::capture::windows;
use crate::gpu::{Gpu, GpuPriority};

#[test]
fn a_texture_that_is_out_or_was_sent_last_is_not_drawn_into() {
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let shared = Shared::default();
    let (arrived, arrivals) = mpsc::channel();
    let mut pool = Pool::new(&gpu.device);

    let first = pool.next((64, 32)).unwrap();
    pool.publish(first, &shared, &arrived);
    assert!(
        arrivals.try_recv().is_ok(),
        "a picture sent out is announced"
    );
    // Not taken yet: the next picture goes into another texture.
    let second = pool.next((64, 32)).unwrap();
    assert_ne!(second, first);

    let frame = ours(&shared).expect("the picture that was sent");
    assert_eq!((frame.content_width, frame.content_height), (64, 32));
    assert!(ours(&shared).is_none(), "a picture is handed out once");
    pool.publish(second, &shared, &arrived);
    // One is out, one was sent last: only the third is free.
    let third = pool.next((64, 32)).unwrap();
    assert!(third != first && third != second);
    pool.publish(third, &shared, &arrived);
    // The first is still out, the third was sent last.
    assert_eq!(pool.next((64, 32)).unwrap(), second);
    drop(frame);
    pool.publish(second, &shared, &arrived);
    assert_eq!(
        pool.next((64, 32)).unwrap(),
        first,
        "given back, it is free again"
    );

    // Another size: new textures, and a frame of the old size stays whole while out.
    let old = ours(&shared).unwrap();
    let resized = pool.next((128, 64)).unwrap();
    pool.publish(resized, &shared, &arrived);
    let new = ours(&shared).unwrap();
    assert_eq!((old.content_width, new.content_width), (64, 128));
}

#[test]
fn a_picture_is_wanted_again_only_shortly_before_the_next_is_taken() {
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let clock = crate::clock::Clock::new();
    let shared = Shared::default();
    let (arrived, _arrivals) = mpsc::channel();
    let mut pool = Pool::new(&gpu.device);
    shared.set_rate(50);
    assert!(shared.due(clock.now()), "the first picture is wanted at once");

    let slot = pool.next((64, 32)).unwrap();
    pool.publish(slot, &shared, &arrived);
    let taken_at = clock.now();
    let frame = ours(&shared).unwrap();
    // 50 a second: the next is wanted 18 ms (nine tenths of 20) after this one was taken.
    let wait = crate::clock::TICKS_PER_SEC / 50 * 9 / 10;
    assert!(!shared.due(taken_at));
    assert!(!shared.due(taken_at + wait / 2));
    assert!(shared.due(clock.now() + wait));
    drop(frame);

    // No rate given: every picture is wanted.
    let eager = Shared::default();
    let slot = pool.next((64, 32)).unwrap();
    pool.publish(slot, &eager, &arrived);
    drop(ours(&eager).unwrap());
    assert!(eager.due(clock.now()));
}

#[test]
fn the_pointer_is_drawn_where_it_points() {
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let mut painter = Painter::new(&gpu.device, &gpu.context).unwrap();
    let (texture, view, _) = target(&gpu.device, (128, 128)).unwrap();
    // Not a middle grey: the text pointer turns colors round, and grey stays grey.
    unsafe {
        gpu.context
            .ClearRenderTargetView(&view, &[0.8, 0.4, 0.2, 1.0])
    };
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) }.unwrap();
    // A picture whose middle is where the pointer points.
    let mut showing = false;
    painter.locked(|painter| {
        painter.pointer(&view, (at.x - 64, at.y - 64), |_| {
            showing = true;
            true
        })
    });
    if !showing {
        eprintln!("the pointer is hidden (a game has it): nothing to look at");
        return;
    }
    let picture = crate::snapshot::read_back(&gpu.device, &texture, 128, 128).unwrap();
    let changed: Vec<(usize, usize)> = picture
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(_, p)| p[0].abs_diff(51) > 2 || p[1].abs_diff(102) > 2 || p[2].abs_diff(204) > 2)
        .map(|(i, _)| (i % 128, i / 128))
        .collect();
    assert!(!changed.is_empty(), "no pointer was drawn");
    // All of it lies round the middle, and the picture's alpha is untouched.
    assert!(
        changed
            .iter()
            .all(|&(x, y)| x.abs_diff(64) <= 48 && y.abs_diff(64) <= 48)
    );
    assert!(
        picture
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255)
    );
    eprintln!(
        "the pointer changed {} pixels round the middle",
        changed.len()
    );
}

/// Counts the pictures a capture sends in `seconds`, taking each as a share would.
fn count(shared: &Shared, arrivals: &mpsc::Receiver<()>, seconds: u64) -> (u32, (u32, u32)) {
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut pictures = 0;
    let mut size = (0, 0);
    while Instant::now() < until {
        let _ = arrivals.recv_timeout(Duration::from_millis(50));
        if let Some(frame) = ours(shared) {
            pictures += 1;
            size = (frame.content_width, frame.content_height);
            drop(frame);
        }
    }
    (pictures, size)
}

fn save(gpu: &Gpu, shared: &Shared, name: &str) {
    // The newest picture, as a file to look at.
    std::thread::sleep(Duration::from_millis(300));
    let Some(frame) = ours(shared) else {
        eprintln!("{name}: no picture to save");
        return;
    };
    let jpeg = crate::snapshot::jpeg(&gpu.device, &frame.texture, 1280, 720).unwrap();
    drop(frame);
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, jpeg).unwrap();
    eprintln!("saved {}", path.display());
}

#[test]
#[ignore = "captures the screen for ten seconds: run it by hand"]
fn the_primary_monitor_is_duplicated() {
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let (arrived, arrivals) = mpsc::channel();
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let mut screen = Duplicated::start(&gpu, monitor, 0, arrived).unwrap();
    let (pictures, size) = count(screen.shared(), &arrivals, 10);
    eprintln!(
        "desktop duplication: {pictures} pictures of {} x {} in 10 s ({:.1} a second)",
        size.0,
        size.1,
        pictures as f64 / 10.0
    );
    assert!(pictures > 0, "no picture of the screen came");
    assert_eq!(size, screen.size);
    save(&gpu, screen.shared(), "aw-duplicated.jpg");
    screen.stop();
    assert!(!screen.shared().closed.load(Ordering::Relaxed));
}

/// Pictures of the primary monitor in `seconds`, both ways at once: (duplicated, by
/// Windows Graphics Capture).
fn both(gpu: &Gpu, seconds: u64) -> (u32, u32) {
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let (arrived, arrivals) = mpsc::channel();
    let mut screen = Duplicated::start(gpu, monitor, 0, arrived.clone()).unwrap();
    let mut graphics = Graphics::of_monitor(&gpu.winrt_device, monitor, true, 0, arrived).unwrap();
    let until = Instant::now() + Duration::from_secs(seconds);
    let (mut duplicated, mut captured) = (0, 0);
    while Instant::now() < until {
        let _ = arrivals.recv_timeout(Duration::from_millis(50));
        if let Some(frame) = ours(screen.shared()) {
            duplicated += 1;
            drop(frame);
        }
        // Woken at each picture that comes in, so nearly every one is counted.
        if graphics.newest().unwrap().is_some() {
            captured += 1;
        }
    }
    screen.stop();
    graphics.stop();
    (duplicated, captured)
}

#[test]
#[ignore = "captures the screen and prints a window for half a minute: run it by hand"]
fn what_printing_a_window_costs_the_desktop() {
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let wanted = std::env::var("AW_TEST_WINDOW").unwrap_or_default();
    let window = windows(std::process::id())
        .into_iter()
        .find(|w| !w.minimized && w.title.contains(&wanted))
        .expect("no window to print");
    eprintln!(
        "alone: {:?} (duplicated, Windows Graphics Capture) in 8 s",
        both(&gpu, 8)
    );
    let (arrived, arrivals) = mpsc::channel();
    let mut printed = Windowed::start(&gpu, window.handle, 0, arrived).unwrap();
    let counter = std::thread::scope(|scope| {
        let shared = printed.shared();
        let counting = scope.spawn(move || count(shared, &arrivals, 8).0);
        let desktop = both(&gpu, 8);
        (desktop, counting.join().unwrap())
    });
    eprintln!(
        "while {:?} is printed: {:?} in 8 s, the window {} pictures",
        window.title, counter.0, counter.1
    );
    printed.stop();
    eprintln!("alone again: {:?} in 8 s", both(&gpu, 8));
}

#[test]
#[ignore = "captures every open window for five seconds each: run it by hand"]
fn open_windows_are_cut_out_of_the_screen_or_printed() {
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    for (i, window) in windows(std::process::id()).into_iter().enumerate() {
        if window.minimized {
            eprintln!("{:?}: minimized, left out", window.title);
            continue;
        }
        // AW_TEST_WINDOW: only windows with this in their title.
        if std::env::var("AW_TEST_WINDOW").is_ok_and(|wanted| !window.title.contains(&wanted)) {
            continue;
        }
        let (arrived, arrivals) = mpsc::channel();
        let mut capture = match Windowed::start(&gpu, window.handle, 0, arrived) {
            Ok(capture) => capture,
            Err(e) => {
                eprintln!("{:?}: {e:#}", window.title);
                continue;
            }
        };
        // The first half second it is printed whatever happens: it has to settle.
        let _ = count(capture.shared(), &arrivals, 1);
        let _ = capture.counts();
        let (pictures, size) = count(capture.shared(), &arrivals, 5);
        let (cut, printed) = capture.counts();
        let unfit = capture.shared().unfit.load(Ordering::Relaxed);
        eprintln!(
            "{:?}: {} x {}, in 5 s {cut} cut out of the screen ({:.1} a second) and {printed} printed, {pictures} taken{}",
            window.title,
            size.0,
            size.1,
            cut as f64 / 5.0,
            if unfit {
                "; prints black and is covered: Windows Graphics Capture would take over"
            } else {
                ""
            }
        );
        // Stopped first: reading a picture back holds the graphics device for a while.
        capture.stop();
        if !unfit {
            save(&gpu, capture.shared(), &format!("aw-window-{i}.jpg"));
        }
    }
}

#[test]
#[ignore = "captures a window and its screen for ten seconds: run it by hand"]
fn a_window_in_clear_view_keeps_up_with_its_screen() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    // AW_TEST_WINDOW: a window with this in its title; the game by default.
    let wanted = std::env::var("AW_TEST_WINDOW").unwrap_or("Fortnite".into());
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let window = windows(std::process::id())
        .into_iter()
        .find(|w| !w.minimized && w.title.contains(&wanted))
        .expect("no such window");
    let monitor =
        unsafe { MonitorFromWindow(HWND(window.handle as *mut _), MONITOR_DEFAULTTONEAREST) };
    let (arrived, arrivals) = mpsc::channel();
    // Both sit at one desk: the monitor is duplicated once.
    let mut screen = Duplicated::start(&gpu, monitor, 0, arrived.clone()).unwrap();
    let mut capture = Windowed::start(&gpu, window.handle, 0, arrived).unwrap();
    let take = |seconds: u64| {
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until {
            let _ = arrivals.recv_timeout(Duration::from_millis(50));
            for shared in [screen.shared(), capture.shared()] {
                if let Some(frame) = ours(shared) {
                    drop(frame);
                }
            }
        }
    };
    take(1);
    let _ = (
        capture.counts(),
        screen.shared().made.swap(0, Ordering::Relaxed),
    );
    take(8);
    let (cut, printed) = capture.counts();
    let whole = screen.shared().made.swap(0, Ordering::Relaxed);
    eprintln!(
        "{:?} in 8 s: {cut} cut out of the screen ({:.1} a second), {printed} printed; its screen {whole} ({:.1} a second)",
        window.title,
        cut as f64 / 8.0,
        whole as f64 / 8.0
    );
    capture.stop();
    screen.stop();
}
