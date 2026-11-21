//! Anchor Watch's diagnostic: for a PC the app crashes on. It runs what the app does
//! with the graphics card, the screen, the encoders and the sound, each check in a
//! process of its own so that one that crashes or freezes is named instead of ending the
//! whole run, gathers what the app and Windows wrote about earlier crashes, and saves it
//! all as `Anchor Watch diagnostic.txt` beside itself, to be sent back.
//!
//! It sends nothing anywhere and changes nothing on the PC.
//!
//! `cargo build --release -p aw-diagnose`, then hand out `target\release\aw-diagnose.exe`:
//! it needs no other file. `--no-open` leaves the report closed and does not wait for Enter.

#[cfg(windows)]
mod steps;

#[cfg(not(windows))]
fn main() {
    eprintln!("This diagnostic is for Windows.");
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--step") {
        let name = args.get(1).map(String::as_str).unwrap_or("");
        std::process::exit(steps::run(name, args.get(2).map(String::as_str)));
    }
    report::run(!args.iter().any(|a| a == "--no-open"));
}

#[cfg(windows)]
mod report {
    use std::fmt::Write as _;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::core::{HSTRING, PCWSTR};

    const REPORT: &str = "Anchor Watch diagnostic.txt";
    /// The app's executable, as Windows' crash records name it.
    const APP_EXE: &str = "anchor-watch.exe";
    /// The WebView2 Runtime's ID in Edge Update (the app looks for the same).
    const WEBVIEW2_KEY: &str = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    /// How long a check may take before it is called frozen and ended.
    const PATIENCE: Duration = Duration::from_secs(45);
    /// Programs that draw over other programs or load themselves into them: the usual
    /// difference between a PC an app crashes on and one it does not (lower case).
    const HOOKS: &[&str] = &[
        "rtss.exe",
        "msiafterburner.exe",
        "nvidia overlay.exe",
        "nvidia share.exe",
        "radeonsoftware.exe",
        "amdrsserv.exe",
        "gputweakiii.exe",
        "obs64.exe",
        "streamlabs obs.exe",
        "xsplit.core.exe",
        "discord.exe",
        "steam.exe",
        "overwolf.exe",
        "medal.exe",
        "bandicam.exe",
        "fraps.exe",
        "action.exe",
        "nahimicsvc64.exe",
        "nahimicsvc32.exe",
        "sonicstudio3.exe",
        "wallpaper64.exe",
        "wallpaper32.exe",
        "displayfusion.exe",
        "lightingservice.exe",
        "icue.exe",
        "citrix.exe",
        "duet.exe",
        "spacedesk.exe",
        "parsecd.exe",
        "sunshine.exe",
    ];

    enum State {
        Ok,
        Failed,
        Crashed(u32),
        Frozen,
    }

    struct Outcome {
        title: String,
        state: State,
        text: String,
    }

    impl Outcome {
        fn word(&self) -> String {
            match self.state {
                State::Ok => "OK".into(),
                State::Failed => "FAILED".into(),
                State::Crashed(code) => format!("CRASHED (0x{code:08X})"),
                State::Frozen => "FROZE".into(),
            }
        }
    }

    /// Runs one check in a process of its own and reads what it printed.
    fn check(title: &str, step: &str, arg: Option<&str>) -> Outcome {
        print!("  {title}... ");
        let _ = std::io::stdout().flush();
        let outcome = check_quietly(title, step, arg);
        println!("{}", outcome.word());
        outcome
    }

    fn check_quietly(title: &str, step: &str, arg: Option<&str>) -> Outcome {
        let failed = |text: String| Outcome {
            title: title.into(),
            state: State::Failed,
            text,
        };
        let out = std::env::temp_dir().join(format!("aw-diagnose-{}-{step}{}.txt", std::process::id(), arg.unwrap_or("")));
        let opened = std::fs::File::create(&out).and_then(|f| Ok((f.try_clone()?, f)));
        let (stdout, stderr) = match opened {
            Ok(pair) => pair,
            Err(e) => return failed(format!("The check's output file could not be made: {e}")),
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => return failed(format!("The diagnostic could not find itself: {e}")),
        };
        let mut command = Command::new(exe);
        command.arg("--step").arg(step).args(arg).stdin(Stdio::null()).stdout(stdout).stderr(stderr);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => return failed(format!("The check could not be started: {e}")),
        };
        let begun = Instant::now();
        let state = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    break match status.code() {
                        Some(0) => State::Ok,
                        Some(1) => State::Failed,
                        Some(code) => State::Crashed(code as u32),
                        None => State::Crashed(0),
                    };
                }
                Ok(None) if begun.elapsed() > PATIENCE => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break State::Frozen;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => break State::Crashed(0),
            }
        };
        let mut text = std::fs::read(&out).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let _ = std::fs::remove_file(&out);
        match state {
            State::Frozen => {
                let _ = writeln!(text, "FROZE: not done after {} s, ended. The last line above is how far it got.", PATIENCE.as_secs());
            }
            // 101 is a Rust panic: its message is in the text already.
            State::Crashed(code) if code != 101 && !text.contains("CRASH:") => {
                let _ = writeln!(text, "CRASH: the check ended with code 0x{code:08X}.");
            }
            _ => {}
        }
        Outcome {
            title: title.into(),
            state,
            text,
        }
    }

    fn reg(root: HKEY, key: &str, value: &str) -> Option<String> {
        let (key, value) = (HSTRING::from(key), HSTRING::from(value));
        let mut buf = [0u16; 256];
        let mut bytes = (buf.len() * 2) as u32;
        unsafe {
            RegGetValueW(
                root,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        let len = (bytes as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').to_string())
    }

    fn reg_number(root: HKEY, key: &str, value: &str) -> Option<u32> {
        let (key, value) = (HSTRING::from(key), HSTRING::from(value));
        let mut number = 0u32;
        let mut bytes = 4u32;
        unsafe {
            RegGetValueW(
                root,
                PCWSTR(key.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut number).cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        Some(number)
    }

    /// A command's output as text, whatever code page it wrote in.
    fn output_of(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// A Unix time as "2026-11-21 14:03 UTC".
    fn date(secs: u64) -> String {
        let days = (secs / 86_400) as i64;
        // Civil date from days since 1970 (Howard Hinnant's algorithm).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!("{year}-{month:02}-{day:02} {:02}:{:02} UTC", secs % 86_400 / 3_600, secs % 3_600 / 60)
    }

    fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    }

    fn windows_and_pc() -> String {
        let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let get = |value| reg(HKEY_LOCAL_MACHINE, key, value).unwrap_or_default();
        let build: u32 = get("CurrentBuild").parse().unwrap_or(0);
        // The registry still says "Windows 10" on Windows 11.
        let name = if build >= 22_000 { get("ProductName").replace("Windows 10", "Windows 11") } else { get("ProductName") };
        let patch = reg_number(HKEY_LOCAL_MACHINE, key, "UBR").unwrap_or(0);
        let edition = get("EditionID");
        let mut text = format!("Windows: {name} {} (build {build}.{patch}, edition {edition})\n", get("DisplayVersion"));
        if edition.ends_with('N') || edition.contains("N_") {
            text += "  An N edition: it has no video encoders or decoders until the Media Feature Pack is installed.\n";
        }
        let processor = reg(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default();
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
        let _ = writeln!(text, "Processor: {} ({threads} threads)", processor.trim());
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
            let _ = writeln!(
                text,
                "Memory: {} MB, {} MB free; with the page file {} MB, {} MB free",
                memory.ullTotalPhys >> 20,
                memory.ullAvailPhys >> 20,
                memory.ullTotalPageFile >> 20,
                memory.ullAvailPageFile >> 20
            );
        }
        text
    }

    fn webview2() -> (bool, String) {
        let places = [
            (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\WOW6432Node\{WEBVIEW2_KEY}")),
            (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\{WEBVIEW2_KEY}")),
            (HKEY_CURRENT_USER, format!(r"Software\{WEBVIEW2_KEY}")),
        ];
        let version = places.iter().find_map(|(root, key)| reg(*root, key, "pv").filter(|v| !v.is_empty() && v != "0.0.0.0"));
        match version {
            Some(v) => (true, format!("WebView2 Runtime {v}\n")),
            None => (false, "The WebView2 Runtime is not installed: the app's window cannot be drawn without it.\n".into()),
        }
    }

    fn folder(variable: &str) -> Option<PathBuf> {
        std::env::var_os(variable).filter(|v| !v.is_empty()).map(|base| PathBuf::from(base).join("Anchor Watch"))
    }

    /// The last `lines` lines of a text file.
    fn tail(path: &Path, lines: usize) -> Option<String> {
        let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
        let all: Vec<&str> = text.lines().collect();
        Some(all[all.len().saturating_sub(lines)..].join("\n"))
    }

    /// What the app itself wrote about its runs.
    fn app_files() -> String {
        let mut text = String::new();
        let Some(data) = folder("APPDATA") else {
            return "Windows did not say where %APPDATA% is.\n".into();
        };
        if !data.is_dir() {
            let _ = writeln!(text, "{} is not there: the app never got as far as making it on this PC.", data.display());
        }
        if let Some(local) = folder("LOCALAPPDATA") {
            let web = local.join("EBWebView");
            let _ = writeln!(text, "The web view's folder {} {}.", web.display(), if web.is_dir() { "is there" } else { "is not there" });
        }
        match std::fs::read_to_string(data.join("running.txt")) {
            Ok(note) => {
                let _ = writeln!(text, "running.txt (the app runs now, or its last run did not close itself): {}", note.trim());
            }
            Err(_) => text += "No running.txt: the app is not running and its last run closed itself (or it never ran).\n",
        }
        match tail(&data.join("crash.log"), 150) {
            Some(log) => {
                let _ = writeln!(text, "\ncrash.log, its last 150 lines (times are Unix time; now is {}):\n{log}", now());
            }
            None => text += "No crash.log: the app has logged no crash here.\n",
        }
        text
    }

    /// The programs of [`HOOKS`] that run now.
    fn hooks() -> String {
        let Some(list) = output_of("tasklist", &["/fo", "csv", "/nh"]) else {
            return "The running programs could not be listed.\n".into();
        };
        let mut found: Vec<String> = list
            .lines()
            .filter_map(|line| line.split('"').nth(1))
            .filter(|name| HOOKS.contains(&name.to_lowercase().as_str()))
            .map(str::to_string)
            .collect();
        found.sort();
        found.dedup();
        if found.is_empty() { "None of the ones looked for.\n".into() } else { format!("{}\n", found.join(", ")) }
    }

    /// Windows' own records of crashes and hangs of `exe`, newest first.
    fn events(exe: &str, most: u32) -> String {
        let query = format!(
            "*[System[Provider[@Name='Application Error' or @Name='Application Hang' or @Name='Windows Error Reporting']] and EventData[Data='{exe}']]"
        );
        let found = output_of("wevtutil", &["qe", "Application", &format!("/c:{most}"), "/rd:true", "/f:text", &format!("/q:{query}")]);
        match found {
            // Without the lines that name the PC and the user.
            Some(text) if !text.trim().is_empty() => text
                .lines()
                .filter(|line| !["Computer:", "User:", "User Name:"].iter().any(|name| line.trim_start().starts_with(name)))
                .map(|line| format!("{}\n", line.trim_end()))
                .collect(),
            Some(_) => format!("Windows has no record of {exe} crashing or hanging.\n"),
            None => "Windows' event log could not be read.\n".into(),
        }
    }

    /// Text from a file Windows wrote: UTF-16 with its mark, or else whatever it is.
    fn decode(bytes: &[u8]) -> String {
        match bytes.strip_prefix(&[0xFF, 0xFE]) {
            Some(rest) => String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
            None => String::from_utf8_lossy(bytes).into_owned(),
        }
    }

    /// One of Windows' crash reports (a folder with a `Report.wer`): which files that are
    /// not Windows' own were loaded in the app when it crashed, and whether a dump is
    /// kept. A crash inside a Windows file is often the doing of another program's file
    /// loaded into the app; this is the list of them.
    fn crash_report(folder: &Path) -> String {
        let mut text = format!("{}\n", folder.display());
        let Ok(bytes) = std::fs::read(folder.join("Report.wer")) else {
            return text + "  Its Report.wer could not be read.\n";
        };
        let report = decode(&bytes);
        let modules: Vec<&str> = report
            .lines()
            .filter(|line| line.starts_with("LoadedModule["))
            .filter_map(|line| line.split_once('=').map(|(_, path)| path.trim()))
            .collect();
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
        let others: Vec<&&str> = modules.iter().filter(|path| !path.to_lowercase().starts_with(&windows)).collect();
        let _ = writeln!(text, "  {} files loaded, {} of them not Windows' own:", modules.len(), others.len());
        for path in others {
            let _ = writeln!(text, "    {path}");
        }
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_lowercase().ends_with("dmp") {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let _ = writeln!(text, "  A dump is kept: {name} ({} KB). It would say exactly where the crash came from.", size >> 10);
            }
        }
        text
    }

    /// The newest crash reports Windows keeps of `exe`, under `roots`.
    fn crash_reports(roots: &[PathBuf], exe: &str, most: usize) -> String {
        let mut found: Vec<(std::time::SystemTime, PathBuf)> = roots
            .iter()
            .flat_map(|root| std::fs::read_dir(root).into_iter().flatten().flatten())
            .filter(|entry| entry.file_name().to_string_lossy().to_lowercase().contains(&format!("_{exe}_")))
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0));
        if found.is_empty() {
            return format!("Windows keeps no crash report of {exe} (or they cannot be read).\n");
        }
        found.iter().take(most).map(|(_, folder)| crash_report(folder)).collect()
    }

    /// Where Windows keeps crash reports: for the whole PC and for this user, sent or not.
    fn report_roots() -> Vec<PathBuf> {
        ["ProgramData", "LOCALAPPDATA"]
            .iter()
            .filter_map(|variable| std::env::var_os(variable))
            .flat_map(|base| {
                let wer = PathBuf::from(base).join(r"Microsoft\Windows\WER");
                [wer.join("ReportArchive"), wer.join("ReportQueue")]
            })
            .collect()
    }

    #[cfg(test)]
    #[test]
    fn crash_reports_list_what_is_not_windows() {
        let root = std::env::temp_dir().join(format!("aw-diagnose-test-{}", std::process::id()));
        let folder = root.join("AppCrash_anchor-watch.exe_1234_5678");
        std::fs::create_dir_all(&folder).unwrap();
        let wer = "Version=1\r\nLoadedModule[0]=C:\\Users\\x\\Downloads\\anchor-watch.exe\r\nLoadedModule[1]=C:\\WINDOWS\\System32\\KERNELBASE.dll\r\nLoadedModule[2]=C:\\Program Files\\Some Maker\\hook64.dll\r\n";
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(wer.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(folder.join("Report.wer"), bytes).unwrap();
        std::fs::write(folder.join("memory.hdmp"), [0u8; 2048]).unwrap();
        let text = crash_reports(&[root.clone(), root.join("missing")], "anchor-watch.exe", 2);
        let _ = std::fs::remove_dir_all(&root);
        assert!(text.contains("3 files loaded, 2 of them not Windows' own"), "{text}");
        assert!(text.contains("hook64.dll") && !text.contains("KERNELBASE"), "{text}");
        assert!(text.contains("memory.hdmp (2 KB)"), "{text}");
    }

    pub fn run(open: bool) {
        println!("Anchor Watch diagnostic\n\nThis checks what Anchor Watch needs from this PC. It takes about a minute, sends\nnothing anywhere and changes nothing. The screen is captured for a few seconds and\nthe microphone is listened to for one; nothing of either is kept.\n");
        let mut outcomes = vec![
            check("Graphics cards", "cards", None),
            check("Direct3D 11 device", "device", None),
            check("Screen capture", "screen", None),
            check("Studio canvas (Direct3D 12)", "canvas", None),
            check("Sound devices and capture", "audio", None),
            check("Opus encoder", "opus", None),
            check("Video encoders", "encoders", None),
        ];
        let encoders: Vec<String> = outcomes
            .last()
            .map(|o| o.text.lines().filter(|l| l.starts_with("ENCODER ")).map(str::to_string).collect())
            .unwrap_or_default();
        for (n, line) in encoders.iter().enumerate() {
            let name = line.split_once(": ").map(|(_, name)| name).unwrap_or(line);
            outcomes.push(check(&format!("Encode and decode: {name}"), "encoder", Some(&n.to_string())));
        }
        println!("  Gathering what the app and Windows wrote...");
        let (webview_ok, webview) = webview2();

        let mut text = format!(
            "Anchor Watch diagnostic {}, made {}\n\nSUMMARY\n",
            env!("CARGO_PKG_VERSION"),
            date(now())
        );
        let _ = writeln!(text, "  {:<22}WebView2 Runtime", if webview_ok { "OK" } else { "MISSING" });
        for o in &outcomes {
            let _ = writeln!(text, "  {:<22}{}", o.word(), o.title);
        }
        let _ = write!(text, "\n== This PC\n{}{webview}", windows_and_pc());
        for o in &outcomes {
            let _ = write!(text, "\n== {}: {}\n{}", o.title, o.word(), o.text);
        }
        let _ = write!(text, "\n== Programs running that draw over or load into other programs\n{}", hooks());
        let _ = write!(text, "\n== What the app wrote\n{}", app_files());
        let _ = write!(text, "\n== Windows' records of the app\n{}", events(APP_EXE, 8));
        let _ = write!(text, "\n== What was loaded in the app when it crashed (Windows' crash reports)\n{}", crash_reports(&report_roots(), APP_EXE, 2));
        let _ = write!(text, "\n== Windows' records of the web view\n{}", events("msedgewebview2.exe", 4));
        // Paths lose the user's name.
        if let Some(home) = std::env::var_os("USERPROFILE").and_then(|h| h.into_string().ok()).filter(|h| !h.is_empty()) {
            text = text.replace(&home, "%USERPROFILE%");
        }
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");

        let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(REPORT)));
        let places = beside.into_iter().chain([std::env::temp_dir().join(REPORT)]);
        let mut saved = None;
        for place in places {
            if std::fs::write(&place, &text).is_ok() {
                saved = Some(place);
                break;
            }
        }
        match &saved {
            Some(path) => {
                println!("\nDone. The report is in\n  {}\nPlease send that file back.", path.display());
                if open {
                    let _ = Command::new("notepad.exe").arg(path).spawn();
                }
            }
            None => println!("\nThe report could not be saved, so here it is. Please copy and send it back.\n\n{text}"),
        }
        if open {
            println!("\nPress Enter to close.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
    }
}
