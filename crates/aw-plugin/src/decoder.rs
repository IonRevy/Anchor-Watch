//! A plugin's decoder program while it runs: a native program that decodes a video
//! stream the app has no decoder of its own for (a `decoder` part, role
//! `video.hevc-decoder`) into pictures the app lends it. As with an encoder, what does
//! the decoding is the program's business and the plugin's.
//!
//! One program runs for each stream. The framing and the greeting are the check's and
//! the encoder's (`hello`, then `ready` or `unavailable`), so one program can be all
//! three. After that the app says:
//! - `open_decoder` (`codec`, `adapter`, `width`, `height`, `priority`, and `pictures`:
//!   shared NV12 pictures of that size, as handles in the program's process). Answered
//!   `opened`, or `failed` with a reason;
//! - `packet` (`n`, `time`, `bytes`): one encoded picture, whose `bytes` bytes follow the
//!   message as they are. Answered with one `decoded` (`n`, `time`, `slot`) for each
//!   picture that came out, put in the lent picture `slot` under its lock, and then
//!   `took` (`n`, `pictures`). A slot is used again after the others have had their turn,
//!   so a picture is good until as many more have come as pictures were lent, less one;
//! - `quit`: the stream ends and the program with it.
//!
//! A program that cannot go on says `failed` with a reason, at any time (the stream
//! changed size, the card was lost); the stream is over then.

use std::collections::BTreeMap;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::API;
use crate::check::{self, ANSWER, Need};

/// How long the program has to exit once told to.
const EXIT: Duration = Duration::from_secs(2);
/// How long one encoded picture may take to come out decoded.
const PICTURE: Duration = Duration::from_secs(3);

/// The stream the app asks to have decoded.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Wanted {
    /// `hevc`.
    pub codec: String,
    /// The graphics card the lent pictures are on, as in `hello`.
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    /// `off`, `high` or `realtime`, as the app's own work on the card is put.
    pub priority: String,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToDecoder<'a> {
    Hello {
        api: u32,
        adapter: &'a str,
        platform: &'a str,
        settings: &'a BTreeMap<String, f32>,
    },
    OpenDecoder {
        #[serde(flatten)]
        wanted: &'a Wanted,
        pictures: Vec<u64>,
    },
    Packet {
        n: u64,
        time: i64,
        bytes: usize,
    },
    Quit,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromDecoder {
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
    Decoded {
        n: u64,
        time: i64,
        slot: u32,
    },
    Took {
        n: u64,
        #[serde(default)]
        pictures: u32,
    },
}

/// A picture that came out: which lent picture it is in, and its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoded {
    pub slot: u32,
    pub time: i64,
}

/// A decoder program, running.
pub struct Program {
    child: Child,
    to: BufWriter<ChildStdin>,
    answers: Receiver<Result<FromDecoder, String>>,
    sent: u64,
    /// Why the stream is over, once it is.
    failed: Option<String>,
}

impl Program {
    /// Starts `program` in `folder` and says hello. An error says why it cannot work.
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
        let (answer, answers) = mpsc::channel();
        std::thread::spawn(move || {
            let mut from = BufReader::with_capacity(1 << 16, stdout);
            loop {
                let heard = match check::read::<FromDecoder>(&mut from) {
                    Ok(Some(message)) => Ok(message),
                    Ok(None) => Err("The decoder program stopped.".to_string()),
                    Err(e) => Err(format!("The decoder program said something that could not be read: {e}")),
                };
                let over = heard.is_err();
                if answer.send(heard).is_err() || over {
                    return;
                }
            }
        });
        let mut started = Program { child, to: BufWriter::new(stdin), answers, sent: 0, failed: None };
        started.send(&ToDecoder::Hello { api: API, adapter, platform: crate::platform(), settings })?;
        match started.answers.recv_timeout(ANSWER) {
            Ok(Ok(FromDecoder::Ready { api, .. })) if api == API => Ok(started),
            Ok(Ok(FromDecoder::Ready { api, .. })) => bail!("it is made for version {api} of the plugin format"),
            Ok(Ok(FromDecoder::Unavailable { reason, .. })) => Err(anyhow!(reason)),
            Ok(Ok(_)) => bail!("it answered hello with something else"),
            Ok(Err(why)) => Err(anyhow!(why)),
            Err(_) => bail!("it did not answer within {} seconds", ANSWER.as_secs()),
        }
    }

    fn send(&mut self, message: &ToDecoder) -> Result<()> {
        check::write(&mut self.to, message).context("the decoder program stopped listening")
    }

    /// Asks for the stream, decoded into `pictures` (handles in this process, which stay
    /// open here: the program gets copies of its own), and waits for its answer.
    pub fn open(&mut self, wanted: &Wanted, pictures: &[u64]) -> Result<()> {
        let lent = pictures.iter().map(|h| self.lend(*h)).collect::<Result<Vec<_>>>()?;
        self.send(&ToDecoder::OpenDecoder { wanted, pictures: lent })?;
        match self.answers.recv_timeout(ANSWER) {
            Ok(Ok(FromDecoder::Opened)) => Ok(()),
            Ok(Ok(FromDecoder::Failed { reason })) | Ok(Err(reason)) => Err(anyhow!(reason)),
            Ok(Ok(_)) => bail!("it answered open with something else"),
            Err(_) => bail!("it did not open the stream within {} seconds", ANSWER.as_secs()),
        }
    }

    /// Hands over one encoded picture and waits for what it gives: the pictures that
    /// came out, in the order they are shown (none while the decoder is still filling).
    /// An error is the end of the stream.
    pub fn decode(&mut self, data: &[u8], time: i64) -> Result<Vec<Decoded>> {
        if let Some(why) = &self.failed {
            bail!("{why}");
        }
        let n = self.sent;
        self.sent += 1;
        let result = (|| -> Result<Vec<Decoded>> {
            self.send(&ToDecoder::Packet { n, time, bytes: data.len() })?;
            self.to.write_all(data).and_then(|()| self.to.flush()).context("the decoder program stopped listening")?;
            let mut out = Vec::new();
            let deadline = Instant::now() + PICTURE;
            loop {
                match self.answers.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(Ok(FromDecoder::Decoded { slot, time, .. })) => out.push(Decoded { slot, time }),
                    Ok(Ok(FromDecoder::Took { n: took, .. })) if took == n => return Ok(out),
                    Ok(Ok(FromDecoder::Failed { reason })) | Ok(Err(reason)) => bail!("{reason}"),
                    Ok(Ok(_)) => {}
                    Err(_) => bail!("The decoder program did not decode a picture in {} seconds.", PICTURE.as_secs()),
                }
            }
        })();
        if let Err(e) = &result {
            self.failed = Some(format!("{e:#}"));
        }
        result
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
            .context("could not lend a picture to the decoder program")?;
        Ok(theirs.0 as usize as u64)
    }

    #[cfg(not(windows))]
    fn lend(&self, _handle: u64) -> Result<u64> {
        bail!("lending pictures to a decoder program is built for Windows only so far")
    }
}

/// Told to finish, then ended if it does not.
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.send(&ToDecoder::Quit);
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
        let wanted = Wanted { codec: "hevc".into(), adapter: "0x0000000000012345".into(), width: 1920, height: 1080, priority: "high".into() };
        let mut wire = Vec::new();
        check::write(&mut wire, &ToDecoder::OpenDecoder { wanted: &wanted, pictures: vec![7, 8] }).unwrap();
        assert_eq!(
            std::str::from_utf8(&wire[4..]).unwrap(),
            r#"{"type":"open_decoder","codec":"hevc","adapter":"0x0000000000012345","width":1920,"height":1080,"priority":"high","pictures":[7,8]}"#
        );
        let mut wire = Vec::new();
        check::write(&mut wire, &ToDecoder::Packet { n: 3, time: 99, bytes: 1200 }).unwrap();
        assert_eq!(std::str::from_utf8(&wire[4..]).unwrap(), r#"{"type":"packet","n":3,"time":99,"bytes":1200}"#);
        let read = |text: &str| {
            let mut wire = (text.len() as u32).to_le_bytes().to_vec();
            wire.extend_from_slice(text.as_bytes());
            check::read::<FromDecoder>(&mut &wire[..]).unwrap().unwrap()
        };
        assert_eq!(read(r#"{"type":"decoded","n":3,"time":99,"slot":1}"#), FromDecoder::Decoded { n: 3, time: 99, slot: 1 });
        assert_eq!(read(r#"{"type":"took","n":3,"pictures":1}"#), FromDecoder::Took { n: 3, pictures: 1 });
        assert_eq!(read(r#"{"type":"failed","reason":"The card was lost."}"#), FromDecoder::Failed { reason: "The card was lost.".into() });
    }
}
