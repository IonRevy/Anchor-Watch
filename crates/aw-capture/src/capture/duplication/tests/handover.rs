//! The one that matters for a window cut out of the screen: nothing that lies over it or
//! behind it may ever be in a picture. Run by hand, it puts windows of its own on the
//! screen: a red one, a green one on top of it that is captured, and a magenta one of
//! another program that is dragged, raised and shown over the green one, which is then
//! moved about itself. Every picture that comes is read back: red or magenta in any of
//! them fails the test.

use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, HDC, InvalidateRect,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GW_HWNDPREV,
    GWLP_USERDATA, GetClientRect, GetWindow, GetWindowLongPtrW, HWND_TOP, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WM_ERASEBKGND,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::w;

use super::super::ours;
use super::super::window::Windowed;
use crate::gpu::{Gpu, GpuPriority};
use crate::snapshot::{jpeg_of_picture, read_back};

/// Fills a window with the color kept in its user data.
unsafe extern "system" fn paint(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_ERASEBKGND {
            let mut all = RECT::default();
            let _ = GetClientRect(window, &mut all);
            let brush = CreateSolidBrush(COLORREF(GetWindowLongPtrW(window, GWLP_USERDATA) as u32));
            FillRect(HDC(w.0 as *mut _), &all, brush);
            let _ = DeleteObject(brush.into());
            return LRESULT(1);
        }
        DefWindowProcW(window, message, w, l)
    }
}

/// A plain rectangle of one color that never takes the keyboard.
fn plain(color: u32, at: (i32, i32), size: (i32, i32)) -> HWND {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(paint),
            lpszClassName: w!("aw-capture-test"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("aw-capture-test"),
            w!("aw-capture-test"),
            WS_POPUP,
            at.0,
            at.1,
            size.0,
            size.1,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        SetWindowLongPtrW(window, GWLP_USERDATA, color as isize);
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        window
    }
}

fn recolor(window: HWND, color: u32) {
    unsafe {
        SetWindowLongPtrW(window, GWLP_USERDATA, color as isize);
        let _ = InvalidateRect(Some(window), None, true);
    }
}

fn pump() {
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// A magenta window of another program (PowerShell), found by its title.
fn foreign(at: (i32, i32), size: (i32, i32)) -> (Child, HWND) {
    let script = format!(
        r#"Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing @"
using System.Windows.Forms;
public class Quiet : Form {{
  protected override bool ShowWithoutActivation {{ get {{ return true; }} }}
  protected override CreateParams CreateParams {{ get {{ CreateParams p = base.CreateParams; p.ExStyle |= 0x08000080; return p; }} }}
}}
"@
$f = New-Object Quiet
$f.Text = 'aw-capture-cover'
$f.FormBorderStyle = 'None'
$f.ShowInTaskbar = $false
$f.BackColor = [System.Drawing.Color]::FromArgb(255, 0, 255)
$f.StartPosition = 'Manual'
$f.Location = New-Object System.Drawing.Point({}, {})
$f.Size = New-Object System.Drawing.Size({}, {})
[System.Windows.Forms.Application]::Run($f)"#,
        at.0, at.1, size.0, size.1
    );
    let file = std::env::temp_dir().join("aw-capture-cover.ps1");
    std::fs::write(&file, script).unwrap();
    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&file)
        .creation_flags(0x0800_0000) // no console window
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until {
        pump();
        if let Ok(window) = unsafe { FindWindowW(None, w!("aw-capture-cover")) }
            && !window.is_invalid()
        {
            return (child, window);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("the covering window did not come up");
}

fn place(window: HWND, after: HWND, at: Option<(i32, i32)>) {
    let (x, y) = at.unwrap_or((0, 0));
    let flags = SWP_NOACTIVATE
        | SWP_NOSIZE
        | if at.is_none() {
            SWP_NOMOVE
        } else {
            Default::default()
        };
    unsafe {
        let _ = SetWindowPos(window, Some(after), x, y, 0, 0, flags);
    }
}

enum Step {
    /// Says what comes next.
    Phase(&'static str),
    /// Moves the covering window, leaving it where it is in the pile.
    Cover(i32, i32),
    /// Puts the covering window over the captured one, or just under it.
    Raise(bool),
    /// Shows or hides the covering window.
    Show(bool),
    /// Moves the captured window.
    Target(i32, i32),
}

const GREEN: [u32; 2] = [0x0000_c800, 0x0000_ff00];

#[test]
#[ignore = "puts windows of its own on the screen for half a minute: run it by hand"]
fn a_window_cut_out_of_the_screen_never_shows_what_is_over_or_behind_it() {
    // Where on the desktop, e.g. AW_TEST_AT=-1900,100 for a monitor to the left.
    let at: Vec<i32> = std::env::var("AW_TEST_AT")
        .unwrap_or("60,60".into())
        .split(',')
        .map(|n| n.trim().parse().unwrap())
        .collect();
    let (x0, y0) = (at[0], at[1]);
    let gpu = Gpu::new(GpuPriority::Off).unwrap();
    let backdrop = plain(0x0000_00ff, (x0, y0), (760, 520));
    let target = plain(GREEN[0], (x0 + 80, y0 + 110), (400, 300));
    let away = (x0 + 520, y0 + 130);
    let over = (x0 + 150, y0 + 150);
    // AW_TEST_OWN_COVER=1 makes the covering window the test's own instead: that counts
    // as the captured app's own popup, which belongs to its picture, so the pictures must
    // then show it. It is the check that this test sees a covering window when one is in
    // a picture.
    let own = std::env::var_os("AW_TEST_OWN_COVER").is_some();
    let (mut child, cover) = if own {
        (None, plain(0x00ff_00ff, away, (220, 260)))
    } else {
        let (child, cover) = foreign(away, (220, 260));
        (Some(child), cover)
    };
    place(backdrop, HWND_TOP, None);
    place(target, HWND_TOP, None);
    place(cover, HWND_TOP, None);
    pump();

    // What happens when, in milliseconds from the start.
    let mut script: Vec<(u64, Step)> = vec![(0, Step::Phase("left alone"))];
    let mut t = 3000;
    script.push((t, Step::Phase("the other window dragged over it and back")));
    for i in 0..=45 {
        script.push((t + i * 16, Step::Cover(away.0 - i as i32 * 10, away.1)));
    }
    t += 46 * 16 + 800;
    for i in 0..=45 {
        script.push((
            t + i * 16,
            Step::Cover(away.0 - (45 - i as i32) * 10, away.1),
        ));
    }
    t += 46 * 16 + 1500;
    script.push((
        t,
        Step::Phase("the other window raised over it and put back under"),
    ));
    script.push((t, Step::Raise(false)));
    script.push((t, Step::Cover(over.0, over.1)));
    for _ in 0..3 {
        t += 1300;
        script.push((t, Step::Raise(true)));
        t += 700;
        script.push((t, Step::Raise(false)));
    }
    t += 1300;
    script.push((t, Step::Phase("the other window shown over it and hidden")));
    script.push((t, Step::Show(false)));
    script.push((t, Step::Raise(true)));
    for _ in 0..3 {
        t += 1300;
        script.push((t, Step::Show(true)));
        t += 600;
        script.push((t, Step::Show(false)));
    }
    t += 1300;
    script.push((t, Step::Phase("moved about itself")));
    for i in 0..40 {
        script.push((t + i * 30, Step::Target(x0 + 80 + i as i32 * 6, y0 + 110)));
    }
    t += 40 * 30 + 1500;
    let end = t;

    let (arrived, arrivals) = mpsc::channel();
    let mut windowed = Windowed::start(&gpu, target.0 as isize, 0, arrived).unwrap();
    let folder = std::env::temp_dir().join("aw-handover");
    let _ = std::fs::create_dir_all(&folder);
    let start = Instant::now();
    let mut next = 0;
    let mut shade = 0;
    let mut last_shade = Instant::now();
    let mut phase = "";
    // Per phase: pictures cut out, pictures printed, and the worst picture's count of
    // pixels that are the covering window's or the backdrop's.
    let mut tally: Vec<(&str, u32, u32, usize, usize)> = Vec::new();
    let mut saved = 0;
    let mut last_step = 0u64;
    loop {
        let now = start.elapsed().as_millis() as u64;
        if now >= end {
            break;
        }
        while next < script.len() && script[next].0 <= now {
            match script[next].1 {
                Step::Phase(name) => {
                    phase = name;
                    tally.push((name, 0, 0, 0, 0));
                    let _ = windowed.counts();
                }
                Step::Cover(x, y) => unsafe {
                    let _ = SetWindowPos(
                        cover,
                        None,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOACTIVATE
                            | SWP_NOSIZE
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                },
                Step::Raise(up) => {
                    // Whichever is to be under goes right below the other: a program
                    // that is not in front cannot lift another's window to the top.
                    if up {
                        place(target, cover, None);
                    } else {
                        place(cover, target, None);
                    }
                    pump();
                    let mut over = false;
                    let mut higher = unsafe { GetWindow(target, GW_HWNDPREV) };
                    while let Ok(window) = higher {
                        if window.is_invalid() {
                            break;
                        }
                        over |= window == cover;
                        higher = unsafe { GetWindow(window, GW_HWNDPREV) };
                    }
                    assert_eq!(over, up, "the covering window is not where it was put");
                    last_step = now;
                }
                Step::Show(on) => unsafe {
                    let _ = ShowWindow(cover, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    last_step = now;
                },
                Step::Target(x, y) => place(target, HWND_TOP, Some((x, y))),
            }
            next += 1;
        }
        // The captured window changes all the time, as a video would.
        if last_shade.elapsed() >= Duration::from_millis(16) {
            shade ^= 1;
            recolor(target, GREEN[shade]);
            last_shade = Instant::now();
        }
        pump();
        let _ = arrivals.recv_timeout(Duration::from_millis(2));
        let Some(frame) = ours(windowed.shared()) else {
            continue;
        };
        let cut = windowed.cropping();
        let picture = read_back(
            &gpu.device,
            &frame.texture,
            frame.content_width,
            frame.content_height,
        )
        .unwrap();
        drop(frame);
        let (mut magenta, mut red) = (0, 0);
        for p in picture.pixels.as_chunks::<4>().0 {
            let (b, g, r) = (p[0], p[1], p[2]);
            if r > 180 && b > 180 && g < 90 {
                magenta += 1;
            } else if r > 180 && g < 90 && b < 90 {
                red += 1;
            }
        }
        let row = tally.last_mut().unwrap();
        let (cropped, printed) = windowed.counts();
        row.1 += cropped;
        row.2 += printed;
        row.3 = row.3.max(magenta);
        row.4 = row.4.max(red);
        // The pictures round each raising and showing, and any that is wrong, are kept.
        let near_step = last_step > 0 && now + 100 >= last_step && now <= last_step + 700;
        if (magenta > 0 || red > 0 || near_step) && saved < 400 {
            saved += 1;
            let name = format!(
                "{now:06}-{}-{}{}.jpg",
                if cut { "cut" } else { "printed" },
                phase.split(' ').take(4).collect::<Vec<_>>().join("-"),
                if magenta > 0 || red > 0 { "-WRONG" } else { "" }
            );
            let _ = std::fs::write(folder.join(name), jpeg_of_picture(&picture).unwrap());
        }
    }
    windowed.stop();
    if let Some(child) = &mut child {
        let _ = child.kill();
        let _ = child.wait();
    }
    unsafe {
        if own {
            let _ = DestroyWindow(cover);
        }
        let _ = DestroyWindow(target);
        let _ = DestroyWindow(backdrop);
    }
    eprintln!("pictures kept in {}", folder.display());
    let mut wrong = 0;
    for (name, cropped, printed, magenta, red) in &tally {
        eprintln!(
            "{name}: {cropped} cut out of the screen, {printed} printed; most pixels of the other window in a picture {magenta}, of what is behind {red}"
        );
        wrong += magenta + red;
    }
    assert_eq!(
        wrong, 0,
        "a picture showed what is over or behind the window"
    );
}
