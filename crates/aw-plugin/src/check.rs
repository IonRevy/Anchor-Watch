//! Asking a plugin's check program whether what the plugin needs is on this PC.
//!
//! The program is started with no arguments and no console window, in the folder it was
//! unpacked to. Messages go over its standard input and output: each a 4-byte
//! little-endian length, then that many bytes of UTF-8 JSON. Its standard error is its
//! log. The app says `hello`; the program answers `ready` or `unavailable` (naming the
//! dependencies that are missing); the app says `quit`. A helper program speaks the same
//! messages, so a plugin's helper can be its check too.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::API;

/// How long a check has to answer.
pub const ANSWER: Duration = Duration::from_secs(5);
/// How long it has to exit once told to.
const EXIT: Duration = Duration::from_secs(2);
/// No message is anywhere near this long; a length past it means the stream is broken.
const LONGEST: usize = 1 << 20;

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToProgram {
    /// `adapter` is the graphics card the app draws on: on Windows its LUID as `0x` and
    /// 16 hex digits, high part first. `settings` are the plugin's own, by key.
    Hello {
        api: u32,
        adapter: String,
        platform: String,
        settings: BTreeMap<String, f32>,
    },
    Quit,
}

/// A missing dependency: its id in plugin.toml, and the label of the one download that
/// fits this PC, if the program can tell.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Need {
    pub dependency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
    /// Everything it looked for is there.
    Ready {
        api: u32,
        #[serde(default)]
        parts: Vec<String>,
    },
    /// Something is missing. `reason` is shown to the user as it is; `needs` names what
    /// is missing; `parts`, if given, are the parts that cannot work (else every part the
    /// missing dependencies are for).
    Unavailable {
        reason: String,
        #[serde(default)]
        parts: Vec<String>,
        #[serde(default)]
        needs: Vec<Need>,
    },
}

pub fn read<T: DeserializeOwned>(from: &mut impl Read) -> std::io::Result<Option<T>> {
    let mut length = [0u8; 4];
    match from.read_exact(&mut length) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > LONGEST {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("a message of {length} bytes")));
    }
    let mut body = vec![0u8; length];
    from.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

pub fn write<T: Serialize>(to: &mut impl Write, message: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec(message).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    to.write_all(&(body.len() as u32).to_le_bytes())?;
    to.write_all(&body)?;
    to.flush()
}

/// Runs `program` (in `folder`) and returns its answer. Each line it writes to standard
/// error goes to `log`.
pub fn run(
    program: &Path,
    folder: &Path,
    adapter: &str,
    settings: &BTreeMap<String, f32>,
    log: impl Fn(&str) + Send + 'static,
) -> Result<Answer> {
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
    let mut stdin = child.stdin.take().context("no input to the check")?;
    let mut stdout = child.stdout.take().context("no output from the check")?;
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stderr).lines().map_while(Result::ok) {
                log(&line);
            }
        });
    }
    let (sent, answer) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(read::<Answer>(&mut stdout));
    });
    let hello = ToProgram::Hello {
        api: API,
        adapter: adapter.to_string(),
        platform: crate::platform().to_string(),
        settings: settings.clone(),
    };
    let outcome = match write(&mut stdin, &hello) {
        Err(e) => Err(anyhow!("it stopped before it was asked anything: {e}")),
        Ok(()) => match answer.recv_timeout(ANSWER) {
            Ok(Ok(Some(a))) => Ok(a),
            Ok(Ok(None)) => Err(anyhow!("it stopped without answering")),
            Ok(Err(e)) => Err(anyhow!("its answer could not be read: {e}")),
            Err(_) => Err(anyhow!("it did not answer within {} seconds", ANSWER.as_secs())),
        },
    };
    // Told to finish, then ended if it does not.
    let _ = write(&mut stdin, &ToProgram::Quit);
    drop(stdin);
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
    let answer = outcome?;
    if let Answer::Ready { api, .. } = &answer
        && *api != API
    {
        bail!("it is made for version {api} of the plugin format");
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wire_reads_as_the_format_says() {
        let mut wire = Vec::new();
        let settings = BTreeMap::from([("quality".to_string(), 1.0)]);
        write(&mut wire, &ToProgram::Hello { api: 1, adapter: "0x0000000000001234".into(), platform: "windows-x64".into(), settings }).unwrap();
        assert_eq!(&wire[4..], br#"{"type":"hello","api":1,"adapter":"0x0000000000001234","platform":"windows-x64","settings":{"quality":1.0}}"#);
        let answer = br#"{"type":"unavailable","reason":"no","needs":[{"dependency":"maker-runtime","download":"For Series 20 cards"}]}"#;
        let mut framed = (answer.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(answer);
        let read: Answer = read(&mut &framed[..]).unwrap().unwrap();
        assert_eq!(
            read,
            Answer::Unavailable {
                reason: "no".into(),
                parts: vec![],
                needs: vec![Need { dependency: "maker-runtime".into(), download: Some("For Series 20 cards".into()) }],
            }
        );
        assert!(super::read::<Answer>(&mut &u32::MAX.to_le_bytes()[..]).is_err());
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error() {
        let e = run(Path::new("Z:/no/such/check.exe"), Path::new("."), "0x0", &BTreeMap::new(), |_| {}).unwrap_err();
        assert!(e.to_string().contains("would not start"), "{e}");
    }
}
