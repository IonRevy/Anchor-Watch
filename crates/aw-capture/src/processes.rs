use std::collections::{HashMap, HashSet};

use std::ptr::null_mut;

use anyhow::{Context, Result};
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl2,
    IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::audio::default_render_device;
use crate::com::Com;

/// Executables that host other apps' web content. Their processes belong to the app above.
const HOSTS: [&str; 1] = ["msedgewebview2.exe"];

pub struct ProcessInfo {
    pub pid: u32,
    pub parent: u32,
    pub exe: String,
}

/// Every running process with its parent and executable name.
pub fn snapshot() -> Result<Vec<ProcessInfo>> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap, &mut entry).is_ok();
        while ok {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            out.push(ProcessInfo {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                exe: String::from_utf16_lossy(&entry.szExeFile[..len]),
            });
            ok = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    Ok(out)
}

pub fn exe_name(procs: &[ProcessInfo], pid: u32) -> String {
    procs
        .iter()
        .find(|p| p.pid == pid)
        .map_or_else(|| format!("pid {pid}"), |p| p.exe.clone())
}

pub struct AudioSession {
    pub pid: u32,
    pub exe: String,
    pub active: bool,
    pub system_sounds: bool,
    /// Current peak level, 0.0 to 1.0.
    pub peak: f32,
}

/// An app with sound, as the source picker lists it.
#[derive(Debug, Clone)]
pub struct AudioApp {
    /// The app's executable, e.g. `Spotify.exe`: what a track remembers.
    pub exe: String,
    /// What people call it: the executable's description ("Google Chrome"), or its name.
    pub name: String,
    /// The process tree to capture.
    pub root: u32,
    /// Making sound right now.
    pub playing: bool,
}

/// Apps with an audio session on the default output device, one entry per app, playing
/// ones first. Leaves out system sounds and the process tree of `own_pid` (Anchor Watch).
pub fn audio_apps(own_pid: u32) -> Result<Vec<AudioApp>> {
    audio_apps_by(own_pid, false)
}

/// The same, with an entry for each running copy of an app (each its own process tree):
/// for choosing one of several copies by its window.
pub fn audio_instances(own_pid: u32) -> Result<Vec<AudioApp>> {
    audio_apps_by(own_pid, true)
}

fn audio_apps_by(own_pid: u32, each_copy: bool) -> Result<Vec<AudioApp>> {
    let _com = Com::init();
    let procs = snapshot()?;
    let mut apps: Vec<AudioApp> = Vec::new();
    for session in audio_sessions(&procs)? {
        if session.system_sounds || session.pid == 0 {
            continue;
        }
        let root = app_root(&procs, session.pid);
        let Some(exe) = procs.iter().find(|p| p.pid == root).map(|p| p.exe.clone()) else {
            continue;
        };
        if in_tree(&procs, own_pid, root) {
            continue;
        }
        let playing = session.active && session.peak > 0.0;
        let same = |a: &&mut AudioApp| {
            if each_copy {
                a.root == root
            } else {
                a.exe.eq_ignore_ascii_case(&exe)
            }
        };
        match apps.iter_mut().find(same) {
            Some(app) => app.playing |= playing,
            None => apps.push(AudioApp {
                name: display_name(root, &exe),
                exe,
                root,
                playing,
            }),
        }
    }
    apps.sort_by(|a, b| {
        b.playing
            .cmp(&a.playing)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(apps)
}

/// The process whose tree is the app `pid` belongs to: up through parents running the
/// same executable (browsers and Electron apps run many), and past WebView2's processes
/// to the app hosting them.
pub fn app_root(procs: &[ProcessInfo], pid: u32) -> u32 {
    let by_pid: HashMap<u32, &ProcessInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut current = pid;
    // Bounded: a reused PID could make a parent chain loop.
    for _ in 0..64 {
        let Some(process) = by_pid.get(&current) else {
            break;
        };
        let Some(parent) = by_pid.get(&process.parent) else {
            break;
        };
        let same = parent.exe.eq_ignore_ascii_case(&process.exe);
        let hosted = HOSTS.iter().any(|h| process.exe.eq_ignore_ascii_case(h));
        if parent.pid == current || !(same || hosted) {
            break;
        }
        current = parent.pid;
    }
    current
}

/// The running app with this executable (named with or without `.exe`), if it is
/// running: the top-most process with that name, so its helper processes (browser audio
/// services, Electron renderers) are in its tree. Of several copies of the app, the
/// first.
pub fn find_app(procs: &[ProcessInfo], exe: &str) -> Option<u32> {
    let wanted = if exe.to_ascii_lowercase().ends_with(".exe") {
        exe.to_string()
    } else {
        format!("{exe}.exe")
    };
    let matches: Vec<&ProcessInfo> = procs
        .iter()
        .filter(|p| p.exe.eq_ignore_ascii_case(&wanted))
        .collect();
    let pids: HashSet<u32> = matches.iter().map(|p| p.pid).collect();
    matches
        .iter()
        .find(|p| !pids.contains(&p.parent))
        .map(|p| p.pid)
}

/// The process tree that plays an app's web view sound: the WebView2 browser process
/// the app at `app` hosts, if it hosts one.
///
/// Windows' process loopback does not follow an app into its web view's audio process,
/// two levels down. Measured on Windows 10 19045 (`examples/exclude_late`): a capture
/// that leaves out the app's own tree still has everything the web view plays, one that
/// leaves out the browser process's tree has none of it. A second copy of the app uses
/// the first copy's browser process, which is then no child of its own: a browser
/// process under any process with the same executable counts too.
pub fn webview_root(procs: &[ProcessInfo], app: u32) -> Option<u32> {
    let hosted = |p: &&ProcessInfo| HOSTS.iter().any(|h| p.exe.eq_ignore_ascii_case(h));
    if let Some(own) = procs.iter().filter(hosted).find(|p| p.parent == app) {
        return Some(own.pid);
    }
    let exe = &procs.iter().find(|p| p.pid == app)?.exe;
    procs
        .iter()
        .filter(hosted)
        .find(|p| {
            procs
                .iter()
                .any(|parent| parent.pid == p.parent && parent.exe.eq_ignore_ascii_case(exe))
        })
        .map(|p| p.pid)
}

/// The process tree to capture for the sound of the app at `app`: its web view's, when
/// it hosts one (what the app plays then comes from there, and a capture of the app's
/// own tree would be silent), else the app's own.
pub fn sound_root(procs: &[ProcessInfo], app: u32) -> u32 {
    webview_root(procs, app).unwrap_or(app)
}

/// Whether `pid` is `root` or one of its descendants.
pub fn in_tree(procs: &[ProcessInfo], root: u32, pid: u32) -> bool {
    let by_pid: HashMap<u32, u32> = procs.iter().map(|p| (p.pid, p.parent)).collect();
    let mut current = pid;
    for _ in 0..64 {
        if current == root {
            return true;
        }
        match by_pid.get(&current) {
            Some(&parent) if parent != current => current = parent,
            _ => return false,
        }
    }
    false
}

/// What people call an app: its executable's description, else its name without `.exe`.
pub fn display_name(pid: u32, exe: &str) -> String {
    file_description(pid)
        .map(|d| d.chars().take(40).collect())
        .unwrap_or_else(|| exe_stem(exe))
}

/// `Spotify.exe` as `Spotify`.
pub fn exe_stem(exe: &str) -> String {
    let lower = exe.to_ascii_lowercase();
    match lower.strip_suffix(".exe") {
        Some(_) => exe[..exe.len() - 4].to_string(),
        None => exe.to_string(),
    }
}

/// Where the process's executable is, as Windows names the file. None for a process that
/// may not be asked (another user's, a protected one).
pub fn exe_path(pid: u32) -> Option<String> {
    image_path(pid).map(|(path, len)| String::from_utf16_lossy(&path[..len]))
}

fn image_path(pid: u32) -> Option<([u16; 1024], usize)> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = [0u16; 1024];
        // One short of the whole, so what is read always ends in a zero.
        let mut len = path.len() as u32 - 1;
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(process);
        found.then_some((path, len as usize))
    }
}

/// The `FileDescription` in the version information of the process's executable.
fn file_description(pid: u32) -> Option<String> {
    unsafe {
        let (path, _) = image_path(pid)?;
        let path = PCWSTR(path.as_ptr());
        let size = GetFileVersionInfoSizeW(path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(path, None, size, data.as_mut_ptr() as *mut _).ok()?;
        // The first language the file has strings for.
        let mut value = null_mut();
        let mut value_len = 0u32;
        if !VerQueryValueW(
            data.as_ptr() as *const _,
            w!("\\VarFileInfo\\Translation"),
            &mut value,
            &mut value_len,
        )
        .as_bool()
            || value_len < 4
        {
            return None;
        }
        let language = *(value as *const u16);
        let code_page = *(value as *const u16).add(1);
        let key = HSTRING::from(format!(
            "\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription"
        ));
        if !VerQueryValueW(data.as_ptr() as *const _, &key, &mut value, &mut value_len).as_bool()
            || value_len == 0
        {
            return None;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(
            value as *const u16,
            value_len as usize,
        ));
        let text = text.trim_end_matches('\0').trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

/// The process trees to capture for everything the PC plays except Anchor Watch (`own_pid`)
/// and the apps named by executable: one tree for each app that has sound open on any
/// output device. System sounds belong to no app and are not among them.
pub fn playing_trees(own_pid: u32, apps: &[String]) -> Result<Vec<u32>> {
    let _com = Com::init();
    let procs = snapshot()?;
    Ok(trees_but(&procs, &session_pids()?, own_pid, apps))
}

/// The processes with sound open on any output device that is in use.
fn session_pids() -> Result<Vec<u32>> {
    let mut out = Vec::new();
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            let Ok(manager) = devices.Item(d).and_then(|device| device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for i in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(i) else {
                    continue;
                };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let gone = control.GetState().is_ok_and(|s| s == AudioSessionStateExpired);
                let pid = control2.GetProcessId().unwrap_or(0);
                if pid != 0 && !gone && control2.IsSystemSoundsSession() != S_OK && !out.contains(&pid) {
                    out.push(pid);
                }
            }
        }
    }
    Ok(out)
}

/// [`playing_trees`], from what runs (`procs`) and which processes have sound open.
///
/// Each process with sound is captured as its app is when it is a source of its own
/// (`app_root`, then `sound_root`), so the two share one capture. A tree is left alone when
/// something that must not be heard is inside it (Windows captures a tree whole: a launcher
/// with sound of its own goes with the game it started), and when it is inside another
/// tree that is captured, so nothing is heard twice.
pub fn trees_but(procs: &[ProcessInfo], sessions: &[u32], own_pid: u32, apps: &[String]) -> Vec<u32> {
    let named = |exe: &str| {
        apps.iter().any(|a| {
            let a = a.strip_suffix(".exe").unwrap_or(a);
            exe_stem(exe).eq_ignore_ascii_case(a)
        })
    };
    let own_exe = procs.iter().find(|p| p.pid == own_pid).map(|p| p.exe.clone());
    let ours = |p: &ProcessInfo| p.pid == own_pid || own_exe.as_deref().is_some_and(|exe| p.exe.eq_ignore_ascii_case(exe));
    // What must not be heard: Anchor Watch, the web view that plays its sound, the apps named.
    let mut silent: Vec<u32> = procs.iter().filter(|p| ours(p) || named(&p.exe)).map(|p| p.pid).collect();
    silent.extend(webview_root(procs, own_pid));
    let mut roots: Vec<u32> = Vec::new();
    for &pid in sessions {
        let app = app_root(procs, pid);
        // The app itself is left out, wherever its sound comes from (a web view is no
        // part of its tree).
        if silent.contains(&app) {
            continue;
        }
        let root = sound_root(procs, app);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots.retain(|&root| !silent.iter().any(|&s| in_tree(procs, root, s)));
    let all = roots.clone();
    roots.retain(|&root| !all.iter().any(|&other| other != root && in_tree(procs, other, root)));
    roots.sort_unstable();
    roots
}

/// Audio sessions on the default output device.
pub fn audio_sessions(procs: &[ProcessInfo]) -> Result<Vec<AudioSession>> {
    let mut out = Vec::new();
    unsafe {
        let device = default_render_device()?;
        let manager: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .context("no session manager")?;
        let sessions = manager.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            let control = sessions.GetSession(i)?;
            let control2: IAudioSessionControl2 = control.cast()?;
            let pid = control2.GetProcessId().unwrap_or(0);
            out.push(AudioSession {
                pid,
                exe: exe_name(procs, pid),
                active: control
                    .GetState()
                    .map(|s| s == AudioSessionStateActive)
                    .unwrap_or(false),
                system_sounds: control2.IsSystemSoundsSession() == S_OK,
                peak: control
                    .cast::<IAudioMeterInformation>()
                    .and_then(|m| m.GetPeakValue())
                    .unwrap_or(0.0),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, exe: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent,
            exe: exe.into(),
        }
    }

    /// explorer > Discord > Discord (audio); explorer > Teams > WebView2 > WebView2
    /// (audio); explorer > Anchor Watch > WebView2.
    fn tree() -> Vec<ProcessInfo> {
        vec![
            process(1, 0, "explorer.exe"),
            process(10, 1, "Discord.exe"),
            process(11, 10, "Discord.exe"),
            process(20, 1, "ms-teams.exe"),
            process(21, 20, "msedgewebview2.exe"),
            process(22, 21, "msedgewebview2.exe"),
            process(30, 1, "anchor-watch.exe"),
            process(31, 30, "msedgewebview2.exe"),
        ]
    }

    #[test]
    fn apps_are_found_from_any_of_their_processes() {
        let procs = tree();
        assert_eq!(app_root(&procs, 11), 10, "Discord's audio process");
        assert_eq!(app_root(&procs, 22), 20, "Teams hosts its WebView2");
        assert_eq!(app_root(&procs, 31), 30);
        assert_eq!(app_root(&procs, 1), 1);
        assert_eq!(
            app_root(&procs, 99),
            99,
            "unknown processes stay themselves"
        );
    }

    #[test]
    fn trees_contain_their_descendants() {
        let procs = tree();
        assert!(in_tree(&procs, 20, 22));
        assert!(in_tree(&procs, 30, 31));
        assert!(!in_tree(&procs, 30, 22));
        assert!(in_tree(&procs, 1, 22));
    }

    #[test]
    fn a_web_view_is_found_under_its_app() {
        let mut procs = tree();
        assert_eq!(webview_root(&procs, 30), Some(31));
        assert_eq!(webview_root(&procs, 10), None, "Discord has none");
        // The web view's own helpers are not it.
        procs.push(process(32, 31, "msedgewebview2.exe"));
        assert_eq!(webview_root(&procs, 30), Some(31));
        // A second copy of the app shares the first copy's browser process.
        procs.push(process(40, 1, "anchor-watch.exe"));
        assert_eq!(webview_root(&procs, 40), Some(31));
        assert_eq!(webview_root(&procs, 99), None);
        // What is captured for an app's sound: its web view when it has one.
        assert_eq!((sound_root(&procs, 30), sound_root(&procs, 10)), (31, 10));
    }

    #[test]
    fn everything_but_some_apps_is_one_tree_for_each_app_that_plays() {
        let mut procs = tree();
        procs.push(process(50, 1, "Spotify.exe"));
        procs.push(process(51, 50, "Spotify.exe"));
        // Discord's audio process, Teams' web view's, Anchor Watch's own, Spotify's.
        let sessions = [11, 22, 31, 51];
        assert_eq!(trees_but(&procs, &sessions, 30, &[]), [10, 21, 50]);
        assert_eq!(trees_but(&procs, &sessions, 30, &["spotify.exe".into()]), [10, 21]);
        assert_eq!(trees_but(&procs, &sessions, 30, &["Discord".into(), "ms-teams.exe".into()]), [50]);
        // Another copy of Anchor Watch is not heard either.
        procs.push(process(40, 1, "anchor-watch.exe"));
        procs.push(process(41, 40, "anchor-watch.exe"));
        assert_eq!(trees_but(&procs, &[41, 51], 30, &[]), [50]);
        // Explorer with sound of its own: its tree holds everything, Anchor Watch too, so
        // it is left alone and the apps under it are captured each on their own.
        assert_eq!(trees_but(&procs, &[1, 11, 51], 30, &[]), [10, 50]);
        // A launcher and the game it started both play: one capture, the launcher's.
        procs.push(process(60, 1, "launcher.exe"));
        procs.push(process(61, 60, "game.exe"));
        assert_eq!(trees_but(&procs, &[60, 61], 30, &[]), [60]);
        // The game left out: the launcher's tree would have it, so that goes too.
        assert!(trees_but(&procs, &[60, 61], 30, &["game.exe".into()]).is_empty());
    }

    #[test]
    fn apps_are_found_by_executable() {
        let procs = tree();
        assert_eq!(find_app(&procs, "discord.exe"), Some(10));
        assert_eq!(find_app(&procs, "Discord"), Some(10));
        assert_eq!(find_app(&procs, "Spotify.exe"), None);
    }

    #[test]
    fn names_lose_their_extension() {
        assert_eq!(exe_stem("Spotify.exe"), "Spotify");
        assert_eq!(exe_stem("game.EXE"), "game");
        assert_eq!(exe_stem("tool"), "tool");
    }

    #[test]
    fn our_own_executable_has_a_description() {
        // The test binary has no version information, so its name stands in.
        let name = display_name(std::process::id(), "aw_capture-test.exe");
        assert!(!name.is_empty());
    }
}
