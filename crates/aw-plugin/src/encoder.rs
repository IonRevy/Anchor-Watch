//! A plugin's encoder program while it runs: a native program that encodes the pictures
//! the app lends it (an `encoder` part, role `video.h264-encoder`). The app knows what it
//! asks for (a size, a rate, a bit rate) and what comes back (H.264, picture by picture);
//! what does the encoding (a card maker's interface, a system's framework) is the
//! program's business and the plugin's, never the app's.
//!
//! One program runs for each stream. Messages are the check's framing (`check::read`,
//! `check::write`) over the program's standard input and output, and it is greeted as a
//! check is (`hello`, then `ready` or `unavailable`), so one program can be both. After
//! that the app says:
//! - `open` (the stream as [`Wanted`] has it, and `pictures`: the shared pictures, as
//!   handles in the program's process). Answered `opened`, or `failed` with a reason;
//! - `picture` (`n`, `slot`, `time`, `key`): the picture in `slot` is ready, to be a
//!   keyframe if `key`. Answered `encoded` (`n`, `time`, `key`, `bytes`), and the picture's
//!   `bytes` bytes follow that message as they are, with no framing of their own. Pictures
//!   are answered in the order they were sent, each one once;
//! - `quit`: the stream ends and the program with it.
//!
//! A program that cannot go on says `failed` with a reason, at any time; the stream is
//! over then.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufReader, BufWriter, Read};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::API;
use crate::check::{self, ANSWER, Need};

/// How long the program has to exit once told to.
const EXIT: Duration = Duration::from_secs(2);
/// No encoded picture is near this large; more means the stream is broken.
const LARGEST: usize = 64 << 20;

/// The stream the app asks for.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Wanted {
    /// `h264` or `hevc`: what the stream is encoded as. A part is only asked for what
    /// its role says it encodes.
    pub codec: String,
    /// The graphics card the pictures are on, as in `hello`.
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    /// Pictures a second, at most.
    pub fps: u32,
    pub kbps: u32,
    /// `constant`, `variable` (up to `peak_kbps`) or `quality` (`quality`, 1 to 100).
    pub rate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u32>,
    /// 0 is fastest, 100 the best pictures; left out, the encoder's own choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<u32>,
    /// The pictures are watched as they are made: the least delay comes first.
    #[serde(default)]
    pub least_delay: bool,
    /// Each picture is to be looked over once before it is encoded, where the encoder
    /// has such a pass.
    #[serde(default)]
    pub two_pass: bool,
    /// How many earlier pictures a picture may be made from; left out, the encoder's choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<u32>,
    /// `baseline`, `main` or `high`.
    pub profile: String,
    /// A keyframe every this many pictures (and whenever one is asked for).
    pub keyframe_every: u32,
    /// How far ahead of other programs' work on the card the app puts its own: `off`,
    /// `high` or `realtime`. The program does the same with its work.
    pub priority: String,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToEncoder<'a> {
    Hello {
        api: u32,
        adapter: &'a str,
        platform: &'a str,
        settings: &'a BTreeMap<String, f32>,
    },
    Open {
        #[serde(flatten)]
        wanted: &'a Wanted,
        pictures: Vec<u64>,
    },
    Picture {
        n: u64,
        slot: u32,
        time: i64,
        key: bool,
    },
    Quit,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromEncoder {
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
    Opened,
    Failed {
        reason: String,
    },
    Encoded {
        n: u64,
        time: i64,
        #[serde(default)]
        key: bool,
        bytes: usize,
    },
}

/// One picture, encoded.
#[derive(Debug, PartialEq)]
pub struct Picture {
    pub n: u64,
    pub time: i64,
    pub key: bool,
    /// Annex-B bytes, start codes included.
    pub data: Vec<u8>,
}

#[derive(Default)]
struct Heard {
    pictures: VecDeque<Picture>,
    /// Why the stream is over, once it is.
    failed: Option<String>,
}

/// An encoder program, running.
pub struct Program {
    child: Child,
    to: BufWriter<ChildStdin>,
    heard: Arc<Mutex<Heard>>,
    /// What it answers `hello` and `open` with.
    answers: Receiver<FromEncoder>,
}

impl Program {
    /// Starts `program` in `folder` and says hello. An error says why it cannot work (its
    /// own reason when it answered `unavailable`).
    pub fn start(program: &Path, folder: &Path, adapter: &str, settings: &BTreeMap<String, f32>, log: impl Fn(&str) + Send + 'static) -> Result<Program> {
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
        let heard: Arc<Mutex<Heard>> = Arc::default();
        let (answer, answers) = mpsc::channel::<FromEncoder>();
        {
            let heard = heard.clone();
            std::thread::spawn(move || {
                let mut from = BufReader::with_capacity(1 << 16, stdout);
                let why = loop {
                    match check::read::<FromEncoder>(&mut from) {
                        Ok(Some(FromEncoder::Encoded { n, time, key, bytes })) => {
                            if bytes > LARGEST {
                                break format!("The encoder program said a picture is {bytes} bytes.");
                            }
                            let mut data = vec![0u8; bytes];
                            if from.read_exact(&mut data).is_err() {
                                break "The encoder program stopped.".to_string();
                            }
                            heard.lock().unwrap().pictures.push_back(Picture { n, time, key, data });
                        }
                        Ok(Some(FromEncoder::Failed { reason })) => {
                            // While it is being opened, whoever opens it is waiting for this.
                            let _ = answer.send(FromEncoder::Failed { reason: reason.clone() });
                            break reason;
                        }
                        Ok(Some(other)) => {
                            let _ = answer.send(other);
                        }
                        Ok(None) => break "The encoder program stopped.".to_string(),
                        Err(e) => break format!("The encoder program said something that could not be read: {e}"),
                    }
                };
                heard.lock().unwrap().failed.get_or_insert(why);
            });
        }
        let mut started = Program { child, to: BufWriter::new(stdin), heard, answers };
        started.send(&ToEncoder::Hello { api: API, adapter, platform: crate::platform(), settings })?;
        match started.answers.recv_timeout(ANSWER) {
            Ok(FromEncoder::Ready { api, .. }) if api == API => Ok(started),
            Ok(FromEncoder::Ready { api, .. }) => bail!("it is made for version {api} of the plugin format"),
            Ok(FromEncoder::Unavailable { reason, .. }) => Err(anyhow!(reason)),
            Ok(_) => bail!("it answered hello with something else"),
            Err(_) => bail!("it did not answer within {} seconds", ANSWER.as_secs()),
        }
    }

    fn send(&mut self, message: &ToEncoder) -> Result<()> {
        check::write(&mut self.to, message).context("the encoder program stopped listening")
    }

    /// Asks for the stream, on `pictures` (handles in this process, which stay open here:
    /// the program gets copies of its own), and waits for its answer.
    pub fn open(&mut self, wanted: &Wanted, pictures: &[u64]) -> Result<()> {
        let lent = pictures.iter().map(|h| self.lend(*h)).collect::<Result<Vec<_>>>()?;
        self.send(&ToEncoder::Open { wanted, pictures: lent })?;
        match self.answers.recv_timeout(ANSWER) {
            Ok(FromEncoder::Opened) => Ok(()),
            Ok(FromEncoder::Failed { reason }) => Err(anyhow!(reason)),
            Ok(_) => bail!("it answered open with something else"),
            Err(_) => match self.failed() {
                Some(why) => Err(anyhow!(why)),
                None => bail!("it did not open the stream within {} seconds", ANSWER.as_secs()),
            },
        }
    }

    /// The picture in `slot` is ready: picture `n`, of time `time`, a keyframe if `key`.
    pub fn picture(&mut self, n: u64, slot: u32, time: i64, key: bool) -> Result<()> {
        self.send(&ToEncoder::Picture { n, slot, time, key })
    }

    /// The next encoded picture, if one has come.
    pub fn take(&self) -> Option<Picture> {
        self.heard.lock().unwrap().pictures.pop_front()
    }

    /// Why the stream is over, once it is: the program's own reason, or that it stopped.
    pub fn failed(&self) -> Option<String> {
        self.heard.lock().unwrap().failed.clone()
    }

    /// A handle of this process's, copied into the program's.
    #[cfg(windows)]
    fn lend(&self, handle: u64) -> Result<u64> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let process = HANDLE(self.child.as_raw_handle());
        let mut theirs = HANDLE::default();
        unsafe { DuplicateHandle(GetCurrentProcess(), HANDLE(handle as usize as *mut std::ffi::c_void), process, &mut theirs, 0, false, DUPLICATE_SAME_ACCESS) }
            .context("could not lend a picture to the encoder program")?;
        Ok(theirs.0 as usize as u64)
    }

    #[cfg(not(windows))]
    fn lend(&self, _handle: u64) -> Result<u64> {
        bail!("lending pictures to an encoder program is built for Windows only so far")
    }
}

/// Told to finish, then ended if it does not.
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.send(&ToEncoder::Quit);
        let deadline = Instant::now() + EXIT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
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
        let wanted = Wanted {
            codec: "h264".into(),
            adapter: "0x0000000000012345".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            kbps: 4000,
            rate: "constant".into(),
            peak_kbps: None,
            quality: None,
            speed: Some(0),
            least_delay: true,
            two_pass: false,
            references: Some(1),
            profile: "high".into(),
            keyframe_every: 600,
            priority: "realtime".into(),
        };
        let mut wire = Vec::new();
        check::write(&mut wire, &ToEncoder::Open { wanted: &wanted, pictures: vec![7, 8] }).unwrap();
        assert_eq!(
            std::str::from_utf8(&wire[4..]).unwrap(),
            r#"{"type":"open","codec":"h264","adapter":"0x0000000000012345","width":1920,"height":1080,"fps":60,"kbps":4000,"rate":"constant","speed":0,"least_delay":true,"two_pass":false,"references":1,"profile":"high","keyframe_every":600,"priority":"realtime","pictures":[7,8]}"#
        );
        let mut wire = Vec::new();
        check::write(&mut wire, &ToEncoder::Picture { n: 3, slot: 2, time: 500_000, key: true }).unwrap();
        assert_eq!(&wire[4..], br#"{"type":"picture","n":3,"slot":2,"time":500000,"key":true}"#);

        let read = |text: &str| {
            let mut framed = (text.len() as u32).to_le_bytes().to_vec();
            framed.extend_from_slice(text.as_bytes());
            check::read::<FromEncoder>(&mut &framed[..]).unwrap()
        };
        assert_eq!(read(r#"{"type":"opened"}"#), Some(FromEncoder::Opened));
        assert_eq!(read(r#"{"type":"encoded","n":3,"time":500000,"key":true,"bytes":1200}"#), Some(FromEncoder::Encoded { n: 3, time: 500_000, key: true, bytes: 1200 }));
        assert_eq!(read(r#"{"type":"failed","reason":"No."}"#), Some(FromEncoder::Failed { reason: "No.".into() }));
    }
}
