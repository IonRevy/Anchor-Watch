//! A plugin's helper while it runs: a native program the app starts for the parts it
//! carries, lends shared pictures and a fence to, and sends frames to.
//!
//! Messages are the check's framing (`check::read`, `check::write`) over the program's
//! standard input and output. One thread reads what the helper says and keeps each
//! session's state; whoever draws asks for it without waiting.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, BufWriter};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::API;
use crate::check::{self, ANSWER, Need};

/// How long a helper has to exit once told to.
const EXIT: Duration = Duration::from_secs(2);

/// One input and output picture, as handles in the helper's process.
#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
pub struct Pair {
    pub input: u64,
    pub output: u64,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToHelper {
    /// As for the check: `settings` are the plugin's own, by key.
    Hello {
        api: u32,
        adapter: String,
        platform: String,
        settings: BTreeMap<String, f32>,
    },
    /// The plugin's own settings changed: all of them, by key. Sent only to a plugin that
    /// has some.
    Configure { settings: BTreeMap<String, f32> },
    /// A source turned a part on: the pictures and the fence are handles already in the
    /// helper's process; `settings` are every value, in order.
    Open {
        session: u32,
        part: String,
        width: u32,
        height: u32,
        pictures: Vec<Pair>,
        fence: u64,
        settings: Vec<f32>,
    },
    /// One of the filter's values changed, by its position.
    Set { session: u32, setting: u32, value: f32 },
    /// The input in `slot` is ready once the fence reaches `2n - 1`; the helper signals
    /// `2n` when the output is written.
    Frame { session: u32, n: u64, slot: u32 },
    Close { session: u32 },
    /// A part's texts (`[[source.text]]`), all of them, by key: at the start, and when
    /// the user changes one.
    Texts { part: String, texts: BTreeMap<String, String> },
    /// Something happened on the stream (a chat message, a subscription, money): the
    /// same shape an automation is told. Only to a plugin with `stream_events`.
    Event { event: serde_json::Value },
    /// The stream's running totals, at the start and whenever they change. Only to a
    /// plugin with `stream_events`.
    Totals { totals: serde_json::Value },
    /// A picture an event named (an emote, a badge) is on this PC now: `path` is a file
    /// the helper may read, a PNG, GIF, JPEG or WebP. Only to a plugin with
    /// `stream_events`.
    Resource { url: String, path: String },
    Quit,
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromHelper {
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
    Opened { session: u32 },
    Failed { session: u32, reason: String },
    /// Whether what it draws is changing by itself. While it says no, the canvas is not
    /// drawn again for its sake, and it is sent no frames; it says yes again when it has
    /// something new to show (an event came). A helper that never says is taken to be.
    Animating { on: bool },
}

/// Where a session stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Session {
    /// Sent `open`, no answer yet.
    Opening,
    Open,
    /// It could not open, or stopped; the reason is the helper's (or the app's).
    Failed(String),
}

type Sessions = Arc<Mutex<HashMap<u32, Session>>>;

/// A helper, running.
pub struct Helper {
    child: Mutex<Child>,
    to: Mutex<BufWriter<ChildStdin>>,
    sessions: Sessions,
    /// The parts it said it can run here.
    pub parts: Vec<String>,
    next: AtomicU32,
    animating: Arc<std::sync::atomic::AtomicBool>,
}

impl Helper {
    /// Starts `program` in `folder` and says hello. An error says why it cannot work
    /// (its own reason when it answered `unavailable`).
    pub fn start(
        program: &Path,
        folder: &Path,
        adapter: &str,
        settings: &BTreeMap<String, f32>,
        log: impl Fn(&str) + Send + 'static,
    ) -> Result<Helper> {
        let mut command = Command::new(program);
        command
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().with_context(|| format!("{} would not start", program.display()))?;
        let stdin = child.stdin.take().context("no input to the helper")?;
        let stdout = child.stdout.take().context("no output from the helper")?;
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                    log(&line);
                }
            });
        }
        let sessions: Sessions = Arc::default();
        let animating = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (first, hello) = mpsc::sync_channel::<FromHelper>(1);
        {
            let sessions = sessions.clone();
            let animating = animating.clone();
            std::thread::spawn(move || {
                let mut from = BufReader::new(stdout);
                let mut first = Some(first);
                let why = loop {
                    match check::read::<FromHelper>(&mut from) {
                        Ok(Some(m @ (FromHelper::Ready { .. } | FromHelper::Unavailable { .. }))) => {
                            if let Some(first) = first.take() {
                                let _ = first.send(m);
                            }
                        }
                        Ok(Some(FromHelper::Opened { session })) => {
                            if let Some(s) = sessions.lock().unwrap().get_mut(&session) {
                                *s = Session::Open;
                            }
                        }
                        Ok(Some(FromHelper::Failed { session, reason })) => {
                            if let Some(s) = sessions.lock().unwrap().get_mut(&session) {
                                *s = Session::Failed(reason);
                            }
                        }
                        Ok(Some(FromHelper::Animating { on })) => animating.store(on, Ordering::Relaxed),
                        Ok(None) => break "The helper stopped.".to_string(),
                        Err(e) => break format!("The helper said something that could not be read: {e}"),
                    }
                };
                for s in sessions.lock().unwrap().values_mut() {
                    if !matches!(s, Session::Failed(_)) {
                        *s = Session::Failed(why.clone());
                    }
                }
            });
        }
        let mut helper = Helper {
            child: Mutex::new(child),
            to: Mutex::new(BufWriter::new(stdin)),
            sessions,
            parts: Vec::new(),
            next: AtomicU32::new(1),
            animating,
        };
        helper.send(&ToHelper::Hello {
            api: API,
            adapter: adapter.to_string(),
            platform: crate::platform().to_string(),
            settings: settings.clone(),
        })?;
        match hello.recv_timeout(ANSWER) {
            Ok(FromHelper::Ready { api, parts }) if api == API => {
                helper.parts = parts;
                Ok(helper)
            }
            Ok(FromHelper::Ready { api, .. }) => bail!("it is made for version {api} of the plugin format"),
            Ok(FromHelper::Unavailable { reason, .. }) => Err(anyhow!(reason)),
            Ok(_) => bail!("it answered hello with something else"),
            Err(_) => bail!("it did not answer within {} seconds", ANSWER.as_secs()),
        }
    }

    pub fn send(&self, message: &ToHelper) -> Result<()> {
        check::write(&mut *self.to.lock().unwrap(), message).context("the helper stopped listening")
    }

    /// Asks it to open a session of `part` on these pictures and fence (handles in this
    /// process, which stay open here: the helper gets copies of its own). The answer
    /// comes later (`session`).
    pub fn open(&self, part: &str, size: (u32, u32), pictures: [(u64, u64); 3], fence: u64, settings: &[f32]) -> Result<u32> {
        let session = self.next.fetch_add(1, Ordering::Relaxed);
        let lent = pictures
            .iter()
            .map(|(input, output)| Ok(Pair { input: self.lend(*input)?, output: self.lend(*output)? }))
            .collect::<Result<Vec<_>>>()?;
        let fence = self.lend(fence)?;
        self.sessions.lock().unwrap().insert(session, Session::Opening);
        let sent = self.send(&ToHelper::Open {
            session,
            part: part.to_string(),
            width: size.0,
            height: size.1,
            pictures: lent,
            fence,
            settings: settings.to_vec(),
        });
        if let Err(e) = sent {
            self.sessions.lock().unwrap().insert(session, Session::Failed(format!("{e:#}")));
        }
        Ok(session)
    }

    pub fn session(&self, session: u32) -> Session {
        self.sessions.lock().unwrap().get(&session).cloned().unwrap_or(Session::Failed("The session is closed.".into()))
    }

    /// Marks a session as failed (the app gave up on it) and closes it in the helper.
    pub fn fail(&self, session: u32, reason: &str) {
        self.sessions.lock().unwrap().insert(session, Session::Failed(reason.to_string()));
        let _ = self.send(&ToHelper::Close { session });
    }

    pub fn close(&self, session: u32) {
        self.sessions.lock().unwrap().remove(&session);
        let _ = self.send(&ToHelper::Close { session });
    }

    /// Whether what it draws is changing by itself (it said so, or never said).
    pub fn animating(&self) -> bool {
        self.animating.load(Ordering::Relaxed)
    }

    /// Whether its process is still there.
    pub fn running(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }

    /// Sessions open or opening.
    pub fn sessions(&self) -> usize {
        self.sessions.lock().unwrap().values().filter(|s| !matches!(s, Session::Failed(_))).count()
    }

    /// A handle of this process's, copied into the helper's.
    #[cfg(windows)]
    fn lend(&self, handle: u64) -> Result<u64> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let child = self.child.lock().unwrap();
        let process = HANDLE(child.as_raw_handle());
        let mut theirs = HANDLE::default();
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                HANDLE(handle as usize as *mut std::ffi::c_void),
                process,
                &mut theirs,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .context("could not lend a picture to the helper")?;
        Ok(theirs.0 as usize as u64)
    }

    #[cfg(not(windows))]
    fn lend(&self, _handle: u64) -> Result<u64> {
        bail!("lending pictures to a helper is built for Windows only so far")
    }
}

/// Told to finish, then ended if it does not.
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.send(&ToHelper::Quit);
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
        check::write(&mut wire, &ToHelper::Frame { session: 2, n: 7, slot: 0 }).unwrap();
        assert_eq!(&wire[4..], br#"{"type":"frame","session":2,"n":7,"slot":0}"#);
        let mut wire = Vec::new();
        let open = ToHelper::Open {
            session: 1,
            part: "maxine".into(),
            width: 1280,
            height: 720,
            pictures: vec![Pair { input: 1, output: 2 }],
            fence: 3,
            settings: vec![1.0],
        };
        check::write(&mut wire, &open).unwrap();
        assert!(std::str::from_utf8(&wire[4..]).unwrap().starts_with(r#"{"type":"open","session":1,"part":"maxine""#));
        let failed = br#"{"type":"failed","session":4,"reason":"too tall"}"#;
        let mut framed = (failed.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(failed);
        assert_eq!(
            check::read::<FromHelper>(&mut &framed[..]).unwrap(),
            Some(FromHelper::Failed { session: 4, reason: "too tall".into() })
        );
    }
}
