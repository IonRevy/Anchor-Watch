//! A plugin's dependency check, as small as one can be: a starting point to copy into a
//! plugin of your own. Anchor Watch starts it with no arguments, in the folder it was
//! unpacked to, says `hello`, reads one answer and says `quit` (Plugins/PLUGIN-FORMAT.md,
//! "The dependency check").
//!
//! This one looks for one file and names one dependency when it is not there. With an
//! `answer.json` beside it, it sends that answer instead, whatever it is: that is how the
//! app's missing-dependency window is tried on a PC that has everything.
//!
//! ```text
//! cargo build -p aw-plugin --example check_template
//! ```

use std::io::{BufReader, BufWriter};

use aw_plugin::check::{self, Answer, Need};
use serde_json::Value;

/// What this plugin needs: a file a maker's installer puts in place.
const LOOK_FOR: &str = r"C:\Program Files\Some Maker\Runtime\runtime.dll";
/// Its id in plugin.toml (`[[dependency]] id = ...`).
const DEPENDENCY: &str = "maker-runtime";

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FromApp {
    Hello {
        api: u32,
        #[allow(dead_code)]
        adapter: String,
        #[allow(dead_code)]
        platform: String,
    },
    Quit,
}

fn main() {
    let mut input = BufReader::new(std::io::stdin().lock());
    let mut output = BufWriter::new(std::io::stdout().lock());
    while let Ok(Some(message)) = check::read::<FromApp>(&mut input) {
        let FromApp::Hello { api, .. } = message else {
            break;
        };
        let answer = if let Ok(text) = std::fs::read_to_string("answer.json") {
            // Sent as it is written, so any answer can be tried.
            let value: Value = serde_json::from_str(&text).expect("answer.json is JSON");
            let _ = check::write(&mut output, &value);
            continue;
        } else if api != aw_plugin::API {
            Answer::Unavailable { reason: "This check is for another version of Anchor Watch.".into(), parts: vec![], needs: vec![] }
        } else if std::path::Path::new(LOOK_FOR).exists() {
            Answer::Ready { api: aw_plugin::API, parts: vec![] }
        } else {
            Answer::Unavailable {
                reason: "Install the maker's runtime.".into(),
                parts: vec![],
                needs: vec![Need { dependency: DEPENDENCY.into(), download: None }],
            }
        };
        // What is written to standard error goes to the app's log.
        eprintln!("answering {answer:?}");
        if check::write(&mut output, &answer).is_err() {
            break;
        }
    }
}
