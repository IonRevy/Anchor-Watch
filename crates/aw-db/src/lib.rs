//! SQLite persistence: the schema and typed queries.
//!
//! It holds the user's profile (the name hosts and viewers see), small settings stored
//! as JSON by key, the custom quality (an encoder profile), the host's audio tracks and
//! the clips saved. The rewind cache keeps its own index (`aw-cache`).
//!
//! The schema version is SQLite's `user_version`. There is one schema, [`SCHEMA`], and
//! no path from any other: a database another version of Anchor Watch made is set
//! aside (`<name>.old`) and a new one started, as a damaged one is.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The number of the one schema this version reads and writes.
const SCHEMA_VERSION: u32 = 5;

/// The tables, as a new database gets them.
const SCHEMA: &str = "CREATE TABLE profile (
         id INTEGER PRIMARY KEY CHECK (id = 1),
         display_name TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         updated_at INTEGER NOT NULL
     );
     CREATE TABLE setting (
         key TEXT PRIMARY KEY,
         value_json TEXT NOT NULL,
         updated_at INTEGER NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE encoder_profile (
         id INTEGER PRIMARY KEY,
         name TEXT NOT NULL UNIQUE COLLATE NOCASE,
         max_height INTEGER NOT NULL CHECK (max_height > 0),
         fps INTEGER NOT NULL CHECK (fps > 0),
         bitrate_kbps INTEGER NOT NULL CHECK (bitrate_kbps > 0),
         created_at INTEGER NOT NULL,
         updated_at INTEGER NOT NULL
     );
     CREATE TABLE clip (
         id INTEGER PRIMARY KEY,
         path TEXT NOT NULL,
         host_name TEXT NOT NULL,
         in_ms REAL NOT NULL,
         duration_ms REAL NOT NULL,
         tracks_json TEXT NOT NULL,
         mixed INTEGER NOT NULL,
         bytes INTEGER NOT NULL,
         created_at INTEGER NOT NULL
     );
     CREATE TABLE audio_track (
         id INTEGER PRIMARY KEY,
         position INTEGER NOT NULL,
         name TEXT NOT NULL,
         kind TEXT NOT NULL CHECK (kind IN ('desktop', 'app', 'input')),
         target TEXT,
         send INTEGER NOT NULL DEFAULT 1,
         gain REAL NOT NULL DEFAULT 1.0
     );
     INSERT INTO audio_track (position, name, kind) VALUES
         (0, 'Desktop', 'desktop'),
         (1, 'Microphone', 'input');";

/// How long a write waits for another Anchor Watch window to finish its own.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

/// The database was written by another version of Anchor Watch, with tables this one
/// does not read.
#[derive(Debug)]
pub struct OtherSchema {
    pub found: u32,
    pub known: u32,
}

impl fmt::Display for OtherSchema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "saved by another version of Anchor Watch (schema {}, this version's is {})",
            self.found, self.known
        )
    }
}

impl std::error::Error for OtherSchema {}

/// One connection to the database. Not `Sync`: share it behind a `Mutex`.
pub struct Db {
    conn: Connection,
}

pub struct Opened {
    pub db: Db,
    /// Where a database file that could not be used (damaged, or another version's) was
    /// moved before a new one was started.
    pub moved_aside: Option<PathBuf>,
}

/// What feeds an audio track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackKind {
    /// Everything the PC plays, optionally hiding one app.
    Desktop,
    /// One app and its child processes.
    App,
    /// A microphone or other recording device.
    Input,
}

impl TrackKind {
    fn as_str(self) -> &'static str {
        match self {
            TrackKind::Desktop => "desktop",
            TrackKind::App => "app",
            TrackKind::Input => "input",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "desktop" => Some(TrackKind::Desktop),
            "app" => Some(TrackKind::App),
            "input" => Some(TrackKind::Input),
            _ => None,
        }
    }
}

/// One of the host's audio tracks, in the order viewers get them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrackRow {
    /// Assigned when the track is added.
    pub id: i64,
    /// What viewers see.
    pub name: String,
    pub kind: TrackKind,
    /// App: its executable (`Spotify.exe`). Input: the device's Windows id, or None for
    /// whichever Windows uses by default. Desktop: None.
    pub target: Option<String>,
    /// Viewers get this track.
    pub send: bool,
    /// Level applied before sending: 1.0 leaves it as captured.
    pub gain: f32,
}

/// A clip as saved: where the file is and what went into it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewClip {
    pub path: String,
    pub host_name: String,
    /// Where the clip starts on the stream's timeline, ms since the Unix epoch.
    pub in_ms: f64,
    pub duration_ms: f64,
    /// Each audio track and the level it went in at.
    pub tracks: Vec<ClipTrack>,
    /// One mixed track, or each on its own.
    pub mixed: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipTrack {
    pub name: String,
    pub volume: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub id: i64,
    #[serde(flatten)]
    pub clip: NewClip,
    /// When it was saved, ms since the Unix epoch.
    pub created_at: i64,
}

/// Encoder settings saved under a name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderProfile {
    pub name: String,
    /// Pictures are scaled down to this height, never up.
    pub max_height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

impl Db {
    /// Opens the database at `path`, creating it and its folder if needed. A file that is
    /// not a SQLite database, or is damaged, is renamed to `<name>.broken`, and one made
    /// by another version of the app to `<name>.old`; a new database is started in its
    /// place: losing settings is better than an app that cannot start.
    pub fn open(path: &Path) -> Result<Opened> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("could not create {}", dir.display()))?;
        }
        match Self::open_file(path) {
            Ok(db) => Ok(Opened {
                db,
                moved_aside: None,
            }),
            Err(e) if is_damaged(&e) || e.downcast_ref::<OtherSchema>().is_some() => {
                let suffix = if is_damaged(&e) { ".broken" } else { ".old" };
                let aside = move_aside(path, suffix)?;
                let db = Self::open_file(path)?;
                Ok(Opened {
                    db,
                    moved_aside: Some(aside),
                })
            }
            Err(e) => Err(e),
        }
    }

    /// A database that lasts as long as this value, for tests and for a run that has no
    /// file to keep one in.
    pub fn open_in_memory() -> Result<Db> {
        Self::setup(Connection::open_in_memory()?)
    }

    fn open_file(path: &Path) -> Result<Db> {
        let conn =
            Connection::open(path).with_context(|| format!("could not open {}", path.display()))?;
        Self::setup(conn)
    }

    fn setup(mut conn: Connection) -> Result<Db> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // WAL lets one window read while another writes, and NORMAL is safe with WAL while
        // skipping a disk sync per write. An in-memory database stays "memory".
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        prepare(&mut conn)?;
        Ok(Db { conn })
    }

    // -----------------------------------------------------------------------------
    // Profile

    /// The name this user goes by, as hosts and viewers see it. None until one is set.
    pub fn display_name(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT display_name FROM profile WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_display_name(&self, name: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO profile (id, display_name, created_at, updated_at) VALUES (1, ?1, ?2, ?2)
             ON CONFLICT (id) DO UPDATE
             SET display_name = excluded.display_name, updated_at = excluded.updated_at",
            params![name, now_ms()],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------------
    // Settings

    /// A setting, or None if it was never set or no longer reads as a `T` (another
    /// version of the app stored something else under the key).
    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM setting WHERE key = ?1",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
    }

    pub fn set_setting<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        let json = serde_json::to_string(value)?;
        self.conn.execute(
            "INSERT INTO setting (key, value_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE
             SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![key, json, now_ms()],
        )?;
        Ok(())
    }

    /// Puts every preference back to what a new database has: settings, saved encoder
    /// settings and audio tracks go. The name and the list of clips stay.
    pub fn reset_preferences(&self) -> Result<()> {
        self.conn.execute_batch(
            "BEGIN;
             DELETE FROM setting;
             DELETE FROM encoder_profile;
             DELETE FROM audio_track;
             COMMIT;",
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------------
    // Encoder profiles

    /// The profile with this name, ignoring case.
    pub fn encoder_profile(&self, name: &str) -> Result<Option<EncoderProfile>> {
        Ok(self
            .conn
            .query_row(
                "SELECT name, max_height, fps, bitrate_kbps FROM encoder_profile WHERE name = ?1",
                [name],
                read_encoder_profile,
            )
            .optional()?)
    }

    /// Saves a profile, replacing the one with the same name (ignoring case).
    pub fn save_encoder_profile(&self, profile: &EncoderProfile) -> Result<()> {
        self.conn.execute(
            "INSERT INTO encoder_profile (name, max_height, fps, bitrate_kbps, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (name) DO UPDATE
             SET name = excluded.name, max_height = excluded.max_height, fps = excluded.fps,
                 bitrate_kbps = excluded.bitrate_kbps, updated_at = excluded.updated_at",
            params![
                profile.name,
                profile.max_height,
                profile.fps,
                profile.bitrate_kbps,
                now_ms()
            ],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------------
    // Clips

    pub fn add_clip(&self, clip: &NewClip) -> Result<i64> {
        self.add_clip_at(clip, now_ms())
    }

    /// The same, saved at `created_at` (ms since the Unix epoch): for a clip file found
    /// in the clips folder that this database has no row for.
    pub fn add_clip_at(&self, clip: &NewClip, created_at: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO clip (path, host_name, in_ms, duration_ms, tracks_json, mixed, bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                clip.path,
                clip.host_name,
                clip.in_ms,
                clip.duration_ms,
                serde_json::to_string(&clip.tracks)?,
                clip.mixed,
                clip.bytes as i64,
                created_at
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Every clip saved, newest first.
    pub fn clips(&self) -> Result<Vec<Clip>> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {CLIP_COLUMNS} FROM clip ORDER BY created_at DESC, id DESC"
        ))?;
        let clips = statement
            .query_map([], read_clip)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(clips)
    }

    pub fn clip(&self, id: i64) -> Result<Option<Clip>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {CLIP_COLUMNS} FROM clip WHERE id = ?1"),
                [id],
                read_clip,
            )
            .optional()?)
    }

    /// Forgets a clip (its file is the caller's business). False if there was none.
    pub fn delete_clip(&self, id: i64) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM clip WHERE id = ?1", [id])? > 0)
    }

    // -----------------------------------------------------------------------------
    // Audio tracks

    /// The host's audio tracks in order.
    pub fn audio_tracks(&self) -> Result<Vec<AudioTrackRow>> {
        let mut statement = self.conn.prepare(
            "SELECT id, name, kind, target, send, gain FROM audio_track
             ORDER BY position, id",
        )?;
        let tracks = statement
            .query_map([], |r| {
                let kind: String = r.get(2)?;
                Ok(AudioTrackRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    // The table's CHECK allows only these kinds: anything else is a
                    // damaged row, not a desktop track.
                    kind: TrackKind::parse(&kind).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            format!("unknown audio track kind {kind:?}").into(),
                        )
                    })?,
                    target: r.get(3)?,
                    send: r.get(4)?,
                    gain: r.get::<_, f64>(5)? as f32,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(tracks)
    }

    /// Adds a track after the others and returns its id (`track.id` is ignored).
    pub fn add_audio_track(&self, track: &AudioTrackRow) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO audio_track (position, name, kind, target, send, gain)
             VALUES ((SELECT COALESCE(MAX(position), -1) + 1 FROM audio_track), ?1, ?2, ?3, ?4, ?5)",
            params![
                track.name,
                track.kind.as_str(),
                track.target,
                track.send,
                track.gain as f64
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Saves a track's settings (its place in the order stays).
    pub fn update_audio_track(&self, track: &AudioTrackRow) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE audio_track SET name = ?2, kind = ?3, target = ?4, send = ?5,
                 gain = ?6 WHERE id = ?1",
            params![
                track.id,
                track.name,
                track.kind.as_str(),
                track.target,
                track.send,
                track.gain as f64
            ],
        )?;
        Ok(changed > 0)
    }

    pub fn remove_audio_track(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM audio_track WHERE id = ?1", [id])?
            > 0)
    }
}

/// Makes the tables in a new database; any other database must be at this version's
/// schema already.
fn prepare(conn: &mut Connection) -> Result<()> {
    // IMMEDIATE takes the write lock before reading the version, so two windows opening a
    // new database at the same moment cannot both make the tables.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let found: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    match found {
        SCHEMA_VERSION => {}
        0 => {
            tx.execute_batch(SCHEMA)
                .context("could not make the database's tables")?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        _ => {
            return Err(OtherSchema {
                found,
                known: SCHEMA_VERSION,
            }
            .into());
        }
    }
    tx.commit()?;
    Ok(())
}

const CLIP_COLUMNS: &str =
    "id, path, host_name, in_ms, duration_ms, tracks_json, mixed, bytes, created_at";

fn read_clip(r: &Row<'_>) -> rusqlite::Result<Clip> {
    Ok(Clip {
        id: r.get(0)?,
        clip: NewClip {
            path: r.get(1)?,
            host_name: r.get(2)?,
            in_ms: r.get(3)?,
            duration_ms: r.get(4)?,
            tracks: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
            mixed: r.get(6)?,
            bytes: r.get::<_, i64>(7)? as u64,
        },
        created_at: r.get(8)?,
    })
}

fn read_encoder_profile(row: &Row<'_>) -> rusqlite::Result<EncoderProfile> {
    Ok(EncoderProfile {
        name: row.get(0)?,
        max_height: row.get(1)?,
        fps: row.get(2)?,
        bitrate_kbps: row.get(3)?,
    })
}

/// SQLite said the file is not a database, or is damaged.
fn is_damaged(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .and_then(|e| e.sqlite_error_code())
            .is_some_and(|code| {
                matches!(code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
            })
    })
}

/// Renames a database that cannot be used, and the journal files beside it, to
/// `<name><suffix>`.
fn move_aside(path: &Path, suffix: &str) -> Result<PathBuf> {
    let with_suffix = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let aside = with_suffix(suffix);
    // One set aside before goes: there is one of each, the latest.
    let _ = std::fs::remove_file(&aside);
    std::fs::rename(path, &aside)
        .with_context(|| format!("could not move {} aside", path.display()))?;
    for journal in ["-wal", "-shm"] {
        let from = with_suffix(journal);
        if from.exists() {
            let _ = std::fs::rename(&from, with_suffix(&format!("{suffix}{journal}")));
        }
    }
    Ok(aside)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// A fresh folder for one test's database files.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("aw-db-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("anchor-watch.db")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn profile(name: &str, max_height: u32, fps: u32, bitrate_kbps: u32) -> EncoderProfile {
        EncoderProfile {
            name: name.into(),
            max_height,
            fps,
            bitrate_kbps,
        }
    }

    fn user_version(path: &Path) -> u32 {
        Connection::open(path)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn display_name_is_unset_then_kept() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.display_name().unwrap(), None);
        db.set_display_name("Chris").unwrap();
        db.set_display_name("Chris B").unwrap();
        assert_eq!(db.display_name().unwrap().as_deref(), Some("Chris B"));
    }

    #[test]
    fn settings_round_trip_as_json() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.setting::<String>("host.preset").unwrap(), None);
        db.set_setting("host.preset", "balanced").unwrap();
        assert_eq!(
            db.setting::<String>("host.preset").unwrap().as_deref(),
            Some("balanced")
        );

        let volumes = BTreeMap::from([("Desktop".to_string(), 0.5), ("Microphone".into(), 1.0)]);
        db.set_setting("watch.volumes", &volumes).unwrap();
        db.set_setting("watch.volumes", &volumes).unwrap();
        assert_eq!(
            db.setting::<BTreeMap<String, f64>>("watch.volumes")
                .unwrap(),
            Some(volumes)
        );
    }

    #[test]
    fn a_setting_of_another_shape_reads_as_unset() {
        let db = Db::open_in_memory().unwrap();
        db.set_setting("host.preset", &42).unwrap();
        assert_eq!(db.setting::<String>("host.preset").unwrap(), None);
    }

    #[test]
    fn encoder_profiles_are_saved_by_name() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.encoder_profile("Custom").unwrap(), None);
        db.save_encoder_profile(&profile("Custom", 720, 30, 4_000))
            .unwrap();
        db.save_encoder_profile(&profile("Fast", 1080, 120, 12_000))
            .unwrap();
        // The same name in another case replaces, it does not add.
        db.save_encoder_profile(&profile("custom", 1440, 60, 20_000))
            .unwrap();

        let saved: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM encoder_profile", [], |r| r.get(0))
            .unwrap();
        assert_eq!(saved, 2);
        assert_eq!(
            db.encoder_profile("CUSTOM").unwrap(),
            Some(profile("custom", 1440, 60, 20_000))
        );
        assert_eq!(
            db.encoder_profile("Fast").unwrap(),
            Some(profile("Fast", 1080, 120, 12_000))
        );
        assert_eq!(db.encoder_profile("Slow").unwrap(), None);
    }

    #[test]
    fn encoder_profiles_refuse_zero_values() {
        let db = Db::open_in_memory().unwrap();
        assert!(
            db.save_encoder_profile(&profile("Bad", 1080, 0, 6_000))
                .is_err()
        );
    }

    #[test]
    fn a_file_keeps_everything_across_opens() {
        let dir = TempDir::new("reopen");
        {
            let opened = Db::open(&dir.file()).unwrap();
            assert!(opened.moved_aside.is_none());
            opened.db.set_display_name("Chris").unwrap();
            opened.db.set_setting("host.preset", "quality").unwrap();
            opened
                .db
                .save_encoder_profile(&profile("Custom", 720, 30, 4_000))
                .unwrap();
        }
        let db = Db::open(&dir.file()).unwrap().db;
        assert_eq!(db.display_name().unwrap().as_deref(), Some("Chris"));
        assert_eq!(
            db.setting::<String>("host.preset").unwrap().as_deref(),
            Some("quality")
        );
        assert_eq!(
            db.encoder_profile("Custom").unwrap(),
            Some(profile("Custom", 720, 30, 4_000))
        );
        drop(db);
        assert_eq!(user_version(&dir.file()), SCHEMA_VERSION);
    }

    #[test]
    fn two_windows_share_one_file() {
        let dir = TempDir::new("shared");
        let host = Db::open(&dir.file()).unwrap().db;
        let viewer = Db::open(&dir.file()).unwrap().db;
        host.set_display_name("Chris").unwrap();
        assert_eq!(viewer.display_name().unwrap().as_deref(), Some("Chris"));
        viewer
            .set_setting("watch.volumes", &BTreeMap::from([("Desktop", 0.25)]))
            .unwrap();
        assert_eq!(
            host.setting::<BTreeMap<String, f64>>("watch.volumes")
                .unwrap(),
            Some(BTreeMap::from([("Desktop".to_string(), 0.25)]))
        );
    }

    #[test]
    fn clips_are_kept_newest_first() {
        let db = Db::open_in_memory().unwrap();
        let clip = |path: &str| NewClip {
            path: path.into(),
            host_name: "Chris".into(),
            in_ms: 1_790_000_000_000.0,
            duration_ms: 30_000.0,
            tracks: vec![
                ClipTrack {
                    name: "Desktop".into(),
                    volume: 1.0,
                },
                ClipTrack {
                    name: "Microphone".into(),
                    volume: 0.5,
                },
            ],
            mixed: true,
            bytes: 12_345_678,
        };
        let first = db.add_clip(&clip("a.mp4")).unwrap();
        let second = db.add_clip(&clip("b.mp4")).unwrap();
        let clips = db.clips().unwrap();
        assert_eq!(
            clips.iter().map(|c| c.id).collect::<Vec<_>>(),
            [second, first]
        );
        assert_eq!(clips[1].clip, clip("a.mp4"));
        assert_eq!(db.clip(second).unwrap().unwrap().clip, clip("b.mp4"));

        assert!(db.delete_clip(first).unwrap());
        assert!(!db.delete_clip(first).unwrap());
        assert!(db.clip(first).unwrap().is_none());
        assert_eq!(db.clips().unwrap().len(), 1);
    }

    #[test]
    fn audio_tracks_start_as_desktop_and_microphone() {
        let db = Db::open_in_memory().unwrap();
        let tracks = db.audio_tracks().unwrap();
        let summary: Vec<(&str, TrackKind, bool)> = tracks
            .iter()
            .map(|t| (t.name.as_str(), t.kind, t.send))
            .collect();
        assert_eq!(
            summary,
            [
                ("Desktop", TrackKind::Desktop, true),
                ("Microphone", TrackKind::Input, true)
            ]
        );
        assert_eq!((tracks[1].target.as_deref(), tracks[1].gain), (None, 1.0));
    }

    #[test]
    fn audio_tracks_are_added_changed_and_removed_in_order() {
        let db = Db::open_in_memory().unwrap();
        let game = AudioTrackRow {
            id: 0,
            name: "Game".into(),
            kind: TrackKind::App,
            target: Some("FortniteClient-Win64-Shipping.exe".into()),
            send: true,
            gain: 0.8,
        };
        let id = db.add_audio_track(&game).unwrap();
        let mut tracks = db.audio_tracks().unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[2], AudioTrackRow { id, ..game.clone() });

        let mut desktop = tracks.remove(0);
        desktop.name = "Everything".into();
        desktop.send = false;
        assert!(db.update_audio_track(&desktop).unwrap());
        let tracks = db.audio_tracks().unwrap();
        assert_eq!(tracks[0], desktop, "kept its place");

        assert!(db.remove_audio_track(tracks[1].id).unwrap());
        assert!(!db.remove_audio_track(tracks[1].id).unwrap());
        let names: Vec<String> = db
            .audio_tracks()
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["Everything", "Game"]);
        // Added after the others, even after a removal.
        db.add_audio_track(&AudioTrackRow {
            name: "Mic 2".into(),
            ..game
        })
        .unwrap();
        assert_eq!(db.audio_tracks().unwrap()[2].name, "Mic 2");
    }

    #[test]
    fn a_clip_found_as_a_file_keeps_the_file_s_time() {
        let db = Db::open_in_memory().unwrap();
        let clip = NewClip {
            path: "C:/Videos/Anchor Clips/Chris.mp4".into(),
            host_name: "Chris".into(),
            in_ms: 0.0,
            duration_ms: 12_000.0,
            tracks: Vec::new(),
            mixed: true,
            bytes: 1_000,
        };
        let id = db.add_clip_at(&clip, 1_700_000_000_000).unwrap();
        assert_eq!(db.clip(id).unwrap().unwrap().created_at, 1_700_000_000_000);
    }

    #[test]
    fn a_database_of_another_version_is_set_aside_and_a_new_one_started() {
        for other in [4, 99] {
            let dir = TempDir::new(&format!("other-{other}"));
            {
                let conn = Connection::open(dir.file()).unwrap();
                conn.execute_batch(&format!(
                    "CREATE TABLE theirs (x); PRAGMA user_version = {other};"
                ))
                .unwrap();
            }
            let opened = Db::open(&dir.file()).unwrap();
            let aside = opened.moved_aside.clone().expect("moved aside");
            assert_eq!(aside, dir.0.join("anchor-watch.db.old"));
            assert_eq!(user_version(&aside), other);
            // The new one is this version's, with its two tracks.
            assert_eq!(opened.db.audio_tracks().unwrap().len(), 2);
            drop(opened);
            assert_eq!(user_version(&dir.file()), SCHEMA_VERSION);
        }
    }

    #[test]
    fn a_damaged_file_is_moved_aside_and_replaced() {
        let dir = TempDir::new("damaged");
        let junk = vec![0xAB_u8; 4096];
        std::fs::write(dir.file(), &junk).unwrap();

        let opened = Db::open(&dir.file()).unwrap();
        let aside = opened
            .moved_aside
            .clone()
            .expect("the damaged file is moved aside");
        assert_eq!(aside, dir.0.join("anchor-watch.db.broken"));
        assert_eq!(std::fs::read(&aside).unwrap(), junk);
        opened.db.set_display_name("Chris").unwrap();
        assert_eq!(opened.db.display_name().unwrap().as_deref(), Some("Chris"));
    }
}
