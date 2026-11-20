//! A plugin's controller program while it runs: a native program that makes game
//! controllers on this PC (a `controller` part, role `game.controller`). The app tells it
//! which controllers there are and how each stands; what a controller is to the system (a
//! driver, a bus) is the program's business and the plugin's, never the app's.
//!
//! Messages are the check's framing (`check::read`, `check::write`) over the program's
//! standard input and output, and it is greeted as a check is (`hello`, then `ready` or
//! `unavailable`), so one program can be both. After that the app says, for controllers
//! numbered from 0:
//! - `plug` (`pad`, `kind`: `xbox` or `playstation`): one appears. The program answers
//!   `plugged` or `failed` with a reason;
//! - `state` (`pad` and the whole controller as it is now, see [`Report`]): sent whenever
//!   it changes, up to a few hundred times a second, and never answered;
//! - `unplug` (`pad`): it goes;
//! - `quit`: every controller goes and the program ends.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::API;
use crate::check::{self, ANSWER, Need};

/// How long the program has to exit once told to.
const EXIT: Duration = Duration::from_secs(2);

/// What a controller is to the games on this PC.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Xbox,
    Playstation,
}

/// A controller as it is now, in the layout web browsers call standard: the same for every
/// make, so an Xbox pad's A and a PlayStation pad's cross are both button 0.
///
/// `buttons`, bit by bit: 0 A or cross, 1 B or circle, 2 X or square, 3 Y or triangle, 4
/// and 5 the left and right bumpers, 6 and 7 the triggers as buttons, 8 back or share, 9
/// start or options, 10 and 11 the left and right sticks pressed, 12 to 15 the pad's up,
/// down, left and right, 16 the guide or PS button, 17 the touchpad pressed. `lt` and `rt`
/// are how far the triggers are pulled; the sticks are -32767 to 32767, right and down
/// being more.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    pub buttons: u32,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// What the app says to a controller program.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToController {
    Hello { api: u32, adapter: String, platform: String, settings: BTreeMap<String, f32> },
    Plug { pad: u32, kind: Kind },
    State { pad: u32, buttons: u32, lt: u8, rt: u8, lx: i16, ly: i16, rx: i16, ry: i16 },
    Unplug { pad: u32 },
    Quit,
}

/// What a controller program says.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromController {
    Ready {
        api: u32,
        #[serde(default)]
        parts: Vec<String>,
    },
    Unavailable {
        reason: String,
        #[serde(default)]
        parts: Vec<String>,
        #[serde(default)]
        needs: Vec<Need>,
    },
    Plugged { pad: u32 },
    Failed { pad: u32, reason: String },
}

/// Where a controller stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Pad {
    /// Sent `plug`, no answer yet.
    Plugging,
    Plugged,
    /// It could not be made, or the program stopped; the reason is the program's (or the app's).
    Failed(String),
}

type Pads = Arc<Mutex<HashMap<u32, Pad>>>;

/// A controller program, running.
pub struct Controllers {
    child: Mutex<Child>,
    to: Mutex<BufWriter<ChildStdin>>,
    pads: Pads,
    stopped: Arc<AtomicBool>,
}

impl Controllers {
    /// Starts `program` in `folder` and says hello. An error says why it cannot work (its
    /// own reason when it answered `unavailable`).
    pub fn start(program: &Path, folder: &Path, adapter: &str, settings: &BTreeMap<String, f32>, log: impl Fn(&str) + Send + 'static) -> Result<Controllers> {
        let mut command = Command::new(program);
        command.current_dir(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().with_context(|| format!("{} would not start", program.display()))?;
        let stdin = child.stdin.take().context("no input to the program")?;
        let stdout = child.stdout.take().context("no output from the program")?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                    log(&line);
                }
            });
        }
        let pads: Pads = Arc::default();
        let stopped = Arc::new(AtomicBool::new(false));
        let (first, hello) = mpsc::sync_channel::<FromController>(1);
        {
            let (pads, stopped) = (pads.clone(), stopped.clone());
            std::thread::spawn(move || {
                let mut from = BufReader::new(stdout);
                let mut first = Some(first);
                let why = loop {
                    match check::read::<FromController>(&mut from) {
                        Ok(Some(m @ (FromController::Ready { .. } | FromController::Unavailable { .. }))) => {
                            if let Some(first) = first.take() {
                                let _ = first.send(m);
                            }
                        }
                        Ok(Some(FromController::Plugged { pad })) => {
                            if let Some(p) = pads.lock().unwrap().get_mut(&pad) {
                                *p = Pad::Plugged;
                            }
                        }
                        Ok(Some(FromController::Failed { pad, reason })) => {
                            if let Some(p) = pads.lock().unwrap().get_mut(&pad) {
                                *p = Pad::Failed(reason);
                            }
                        }
                        Ok(None) => break "The program that makes controllers stopped.".to_string(),
                        Err(e) => break format!("The program that makes controllers said something that could not be read: {e}"),
                    }
                };
                stopped.store(true, Ordering::Relaxed);
                for p in pads.lock().unwrap().values_mut() {
                    if !matches!(p, Pad::Failed(_)) {
                        *p = Pad::Failed(why.clone());
                    }
                }
            });
        }
        let controllers = Controllers { child: Mutex::new(child), to: Mutex::new(BufWriter::new(stdin)), pads, stopped };
        controllers.send(&ToController::Hello { api: API, adapter: adapter.to_string(), platform: crate::platform().to_string(), settings: settings.clone() })?;
        match hello.recv_timeout(ANSWER) {
            Ok(FromController::Ready { api, .. }) if api == API => Ok(controllers),
            Ok(FromController::Ready { api, .. }) => bail!("it is made for version {api} of the plugin format"),
            Ok(FromController::Unavailable { reason, .. }) => Err(anyhow!(reason)),
            Ok(_) => bail!("it answered hello with something else"),
            Err(_) => bail!("it did not answer within {} seconds", ANSWER.as_secs()),
        }
    }

    fn send(&self, message: &ToController) -> Result<()> {
        let mut to = self.to.lock().unwrap();
        check::write(&mut *to, message).and_then(|()| to.flush()).context("the program that makes controllers stopped listening")
    }

    /// Asks for controller `pad` as a `kind` one. The answer comes later ([`Self::pad`]).
    pub fn plug(&self, pad: u32, kind: Kind) {
        self.pads.lock().unwrap().insert(pad, Pad::Plugging);
        if let Err(e) = self.send(&ToController::Plug { pad, kind }) {
            self.pads.lock().unwrap().insert(pad, Pad::Failed(format!("{e:#}")));
        }
    }

    /// Controller `pad` as it is now. Nothing is said back; one that is not there is not told.
    pub fn state(&self, pad: u32, r: &Report) {
        if matches!(self.pads.lock().unwrap().get(&pad), Some(Pad::Failed(_)) | None) {
            return;
        }
        let _ = self.send(&ToController::State { pad, buttons: r.buttons, lt: r.lt, rt: r.rt, lx: r.lx, ly: r.ly, rx: r.rx, ry: r.ry });
    }

    /// Controller `pad` goes.
    pub fn unplug(&self, pad: u32) {
        if self.pads.lock().unwrap().remove(&pad).is_some() {
            let _ = self.send(&ToController::Unplug { pad });
        }
    }

    /// Where controller `pad` stands; None for one never asked for, or unplugged.
    pub fn pad(&self, pad: u32) -> Option<Pad> {
        self.pads.lock().unwrap().get(&pad).cloned()
    }

    /// The program is still there.
    pub fn running(&self) -> bool {
        !self.stopped.load(Ordering::Relaxed)
    }
}

/// Told to finish, then ended if it does not.
impl Drop for Controllers {
    fn drop(&mut self) {
        let _ = self.send(&ToController::Quit);
        let child = self.child.get_mut().unwrap();
        let deadline = Instant::now() + EXIT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_read_as_the_format_says() {
        let mut wire = Vec::new();
        check::write(&mut wire, &ToController::Plug { pad: 1, kind: Kind::Playstation }).unwrap();
        assert_eq!(&wire[4..], br#"{"type":"plug","pad":1,"kind":"playstation"}"#);
        let mut wire = Vec::new();
        check::write(&mut wire, &ToController::State { pad: 0, buttons: 0x1001, lt: 255, rt: 0, lx: -32767, ly: 0, rx: 12, ry: 32767 }).unwrap();
        assert_eq!(&wire[4..], br#"{"type":"state","pad":0,"buttons":4097,"lt":255,"rt":0,"lx":-32767,"ly":0,"rx":12,"ry":32767}"#);
        let failed = br#"{"type":"failed","pad":3,"reason":"no room for another"}"#;
        let mut framed = (failed.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(failed);
        assert_eq!(check::read::<FromController>(&mut &framed[..]).unwrap(), Some(FromController::Failed { pad: 3, reason: "no room for another".into() }));
        let ready = br#"{"type":"ready","api":1}"#;
        let mut framed = (ready.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(ready);
        assert_eq!(check::read::<FromController>(&mut &framed[..]).unwrap(), Some(FromController::Ready { api: 1, parts: vec![] }));
    }
}
