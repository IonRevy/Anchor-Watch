//! What the app remembers between runs: the user's name, the channels, audio tracks and
//! a custom quality. One SQLite database (`aw-db`) per Windows user, at
//! `%APPDATA%\Anchor Watch\anchor-watch.db`.
//!
//! Saving is best effort. If the database cannot be opened or written, the app keeps
//! working from memory, and the console says why.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Result;
use aw_db::{AudioTrackRow, Clip, Db, EncoderProfile, NewClip};
use serde::Serialize;
use serde::de::DeserializeOwned;

const FILE_NAME: &str = "anchor-watch.db";
const MAX_NAME_CHARS: usize = 40;

/// A quality preset id, or `presets::CUSTOM_ID`.
pub const HOST_PRESET: &str = "host.preset";
/// Let people on other networks reach this PC: the router is asked to forward ports and
/// the node registers with the rendezvous server, live or not. Off until the user turns
/// it on.
pub const LIVE_INTERNET: &str = "live.internet";
/// The rendezvous server hosts register their code on and viewers find codes through,
/// like `https://rdv.example.com`. Not set: codes work on the LAN only.
pub const NET_RENDEZVOUS: &str = "net.rendezvous";
/// Whether friends are also found through the Mainline DHT (on unless switched off).
pub const NET_DHT: &str = "net.dht";
/// "Help friends connect": relay friends' calls and streams through this PC (off until
/// the user turns it on), and how many Mbit/s that may use in all.
pub const NET_RELAY: &str = "net.relay";
pub const NET_RELAY_CAP: &str = "net.relay_cap";
/// The biggest file this user sends in a chat, in bytes (100 MB unless changed).
pub const NET_FILE_LIMIT: &str = "net.file_limit";
/// The Studio's channels (`studio::ChannelConfig`), in order.
pub const STUDIO_CHANNELS: &str = "studio.channels";
/// External sources (`external::ExternalConfig`): RTMP and SRT senders with their keys,
/// IP camera links, GoPros by address.
pub const EXTERNAL_SOURCES: &str = "external.sources";
/// Every age each of this user's sound button IDs has had, so a new button on an old ID
/// never gets an age friends may have muted (`sounds`).
pub const SOUND_AGES: &str = "sound.ages";
/// Friends' sound buttons this user muted: friend, ID and age.
pub const SOUND_MUTES: &str = "sound.mutes";

pub struct Settings {
    db: Mutex<Db>,
}

impl Settings {
    /// Opens the database. `AW_DATA_DIR` puts it in another folder (a test uses a fresh
    /// one).
    pub fn open() -> Settings {
        let dir = match crate::dev_var("AW_DATA_DIR") {
            Some(dir) => Ok(PathBuf::from(dir)),
            None => crate::folders::data(),
        };
        let db = match dir {
            Ok(dir) => {
                let path = dir.join(FILE_NAME);
                match Db::open(&path) {
                    Ok(opened) => {
                        println!("settings: {}", path.display());
                        if let Some(aside) = opened.moved_aside {
                            eprintln!(
                                "settings: the saved settings were damaged or from another version, so this run starts from the defaults; the old file is {}",
                                aside.display()
                            );
                        }
                        opened.db
                    }
                    Err(e) => {
                        eprintln!(
                            "settings: could not open {}: {e:#}; nothing is kept after this run",
                            path.display()
                        );
                        in_memory()
                    }
                }
            }
            Err(e) => {
                eprintln!("settings: no app data folder: {e}; nothing is kept after this run");
                in_memory()
            }
        };
        Settings { db: Mutex::new(db) }
    }

    /// The user's name if they chose one, else their Windows user name, else `fallback`.
    pub fn name_or(&self, fallback: &str) -> String {
        self.read(|db| db.display_name())
            .or_else(|| std::env::var("USERNAME").ok())
            .map(|n| clean_name(&n))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| fallback.into())
    }

    pub fn set_name(&self, name: &str) {
        self.write("your name", |db| db.set_display_name(name));
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.read(|db| db.setting(key))
    }

    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) {
        self.write(key, |db| db.set_setting(key, value));
    }

    /// A setting that holds a secret (a stream key, a passphrase): read back from what
    /// [`Settings::set_sealed`] wrote. Anything else under the key reads as not set.
    pub fn get_sealed<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let hex: String = self.get(key)?;
        if hex.len() % 2 != 0 || !hex.is_ascii() {
            return None;
        }
        let bytes = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect::<Option<Vec<u8>>>()?;
        let plain = aw_social::crypto::unprotect(&bytes).ok()?;
        serde_json::from_slice(&plain).ok()
    }

    /// Saves a setting that holds a secret: sealed for this Windows user (DPAPI, as the
    /// identity file is) and kept as hex, so the database file alone gives nothing away.
    pub fn set_sealed<T: Serialize + ?Sized>(&self, key: &str, value: &T) {
        let sealed = serde_json::to_vec(value).map_err(|e| e.to_string()).and_then(|plain| aw_social::crypto::protect(&plain).map_err(|e| format!("{e:#}")));
        match sealed {
            Ok(bytes) => self.set(key, &bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()),
            Err(e) => eprintln!("settings: could not seal {key}, so it is not saved: {e}"),
        }
    }

    pub fn encoder_profile(&self, name: &str) -> Option<EncoderProfile> {
        self.read(|db| db.encoder_profile(name))
    }

    pub fn save_encoder_profile(&self, profile: &EncoderProfile) {
        self.write(&profile.name, |db| db.save_encoder_profile(profile));
    }

    pub fn audio_tracks(&self) -> Vec<AudioTrackRow> {
        self.read(|db| db.audio_tracks().map(Some))
            .unwrap_or_default()
    }

    /// Returns the new track's id.
    pub fn add_audio_track(&self, track: &AudioTrackRow) -> Option<i64> {
        self.read(|db| db.add_audio_track(track).map(Some))
    }

    pub fn update_audio_track(&self, track: &AudioTrackRow) {
        self.write("the track", |db| db.update_audio_track(track).map(drop));
    }

    pub fn remove_audio_track(&self, id: i64) {
        self.write("the track list", |db| db.remove_audio_track(id).map(drop));
    }

    /// Records a saved clip, for the clip library. Returns its id.
    pub fn add_clip(&self, clip: &NewClip) -> Option<i64> {
        self.read(|db| db.add_clip(clip).map(Some))
    }

    /// Records a clip file found in the clips folder, saved when the file was.
    pub fn adopt_clip(&self, clip: &NewClip, created_at: i64) {
        self.write("the clip list", |db| {
            db.add_clip_at(clip, created_at).map(drop)
        });
    }

    pub fn clips(&self) -> Vec<Clip> {
        self.read(|db| db.clips().map(Some)).unwrap_or_default()
    }

    pub fn clip(&self, id: i64) -> Option<Clip> {
        self.read(|db| db.clip(id))
    }

    pub fn delete_clip(&self, id: i64) {
        self.write("the clip list", |db| db.delete_clip(id).map(drop));
    }

    fn read<T>(&self, query: impl FnOnce(&Db) -> Result<Option<T>>) -> Option<T> {
        query(&self.db.lock().unwrap()).unwrap_or_else(|e| {
            eprintln!("settings: could not read: {e:#}");
            None
        })
    }

    fn write(&self, what: &str, change: impl FnOnce(&Db) -> Result<()>) {
        if let Err(e) = change(&self.db.lock().unwrap()) {
            eprintln!("settings: could not save {what}: {e:#}");
        }
    }
}

fn in_memory() -> Db {
    Db::open_in_memory().expect("an in-memory database always opens")
}

/// The rendezvous server to use: `AW_RENDEZVOUS` (debug builds), else the setting.
pub fn rendezvous_url(settings: &Settings) -> Option<String> {
    crate::dev_var_str("AW_RENDEZVOUS")
        .or_else(|| settings.get::<String>(NET_RENDEZVOUS))
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
}

/// Names as people see them: single spaces, no control or invisible characters, 40
/// characters at most.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !is_invisible(*c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME_CHARS)
        .collect()
}

/// A character that shows nothing but can change how what is around it reads: the
/// control characters, and the invisible ones that flip text direction, join or split
/// words, or hide (zero-width spaces, the byte order mark, soft hyphen). The same list
/// as aw-social's.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200C}'
                | '\u{200E}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// The Claude model `/claude` asks (`llm`).
pub const LLM_CLAUDE_MODEL: &str = "llm.claude_model";
/// The OpenAI model `/gpt` asks.
pub const LLM_GPT_MODEL: &str = "llm.gpt_model";

#[cfg(test)]
mod tests {
    use super::clean_name;

    #[test]
    fn names_are_tidied() {
        assert_eq!(clean_name("  Chris   B \t"), "Chris B");
        assert_eq!(clean_name("a\u{7}b"), "ab");
        assert_eq!(clean_name(&"x".repeat(100)).len(), 40);
        assert_eq!(clean_name("   "), "");
    }
}
