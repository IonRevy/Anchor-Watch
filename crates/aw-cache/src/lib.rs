//! Viewer rewind cache: an on-disk ring buffer of encoded frames in roughly two second
//! segments, indexed in SQLite by time and keyframe, with gap markers for reconnects.
//!
//! Everything a viewer receives is appended as it arrives ([`Cache::append_to`]); several
//! sessions can be recorded at once, one for each channel watched. Playback
//! reads it back from any keyframe ([`Cache::reader`]); a reader that catches up with the
//! recording says so, which is how playback hands over to the live stream. The oldest
//! segments are deleted once the cache holds more than its time or size limit.
//!
//! On disk, `<dir>/index.db` is the SQLite index and `<dir>/segments/<id>.awc` are the
//! segments. A segment file starts with `MAGIC`, then holds records:
//!
//! | bytes  | field                                                          |
//! |--------|----------------------------------------------------------------|
//! | 0..4   | payload length (u32, little-endian)                            |
//! | 4      | stream: 0 = video, 1.. = audio track + 1                       |
//! | 5      | flags: 1 = keyframe                                            |
//! | 6..8   | reserved                                                       |
//! | 8..16  | when it arrived, ms since the Unix epoch (f64)                 |
//! | 16..24 | when the host captured it, same clock (f64; NaN if unknown)    |
//! | 24..   | payload: H.264 Annex B, or one Opus packet                     |
//!
//! Times are arrival times on the viewer's clock, so playback paces records as they came
//! and audio and video keep the sync they had live.
//!
//! One app at a time uses a cache folder (a lock file says which). The cache is
//! disposable: an index it cannot open (damaged, or written by another version) is
//! deleted with every segment, and the cache starts empty.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

pub const STREAM_VIDEO: u8 = 0;
pub const FLAG_KEYFRAME: u8 = 1;

const MAGIC: &[u8; 8] = b"AWCACHE1";
const RECORD_HEADER: usize = 24;
/// A record longer than this is damage, not a frame.
const MAX_PAYLOAD: usize = 64 << 20;
/// A segment ends after this much time or this many bytes, whichever comes first.
const SEGMENT_MS: f64 = 2000.0;
const SEGMENT_BYTES: u64 = 16 << 20;

const SCHEMA_VERSION: u32 = 1;
const SCHEMA: &str = "
    CREATE TABLE session (
        id INTEGER PRIMARY KEY,
        host_name TEXT NOT NULL,
        code TEXT NOT NULL,
        tracks_json TEXT NOT NULL,
        started_ms REAL NOT NULL,
        ended_ms REAL
    );
    CREATE TABLE segment (
        id INTEGER PRIMARY KEY,
        session_id INTEGER NOT NULL REFERENCES session (id) ON DELETE CASCADE,
        start_ms REAL NOT NULL,
        end_ms REAL NOT NULL,
        bytes INTEGER NOT NULL,
        closed INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX segment_by_session ON segment (session_id, id);
    CREATE TABLE keyframe (
        id INTEGER PRIMARY KEY,
        session_id INTEGER NOT NULL REFERENCES session (id) ON DELETE CASCADE,
        segment_id INTEGER NOT NULL REFERENCES segment (id) ON DELETE CASCADE,
        byte_offset INTEGER NOT NULL,
        time_ms REAL NOT NULL
    );
    CREATE INDEX keyframe_by_time ON keyframe (session_id, time_ms);
    CREATE INDEX keyframe_by_segment ON keyframe (segment_id);
    CREATE TABLE gap (
        id INTEGER PRIMARY KEY,
        session_id INTEGER NOT NULL REFERENCES session (id) ON DELETE CASCADE,
        start_ms REAL NOT NULL,
        end_ms REAL
    );
    CREATE INDEX gap_by_session ON gap (session_id, start_ms);
";

/// One video picture or audio packet as it arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// When it arrived, ms since the Unix epoch on this machine's clock.
    pub time_ms: f64,
    /// When the host captured it, on this machine's clock; NaN if unknown.
    pub captured_ms: f64,
    /// 0 = video, 1.. = audio track + 1.
    pub stream: u8,
    pub flags: u8,
    pub data: Vec<u8>,
}

impl Record {
    pub fn is_keyframe(&self) -> bool {
        self.stream == STREAM_VIDEO && self.flags & FLAG_KEYFRAME != 0
    }

    /// Bytes it takes in a segment file.
    pub fn stored_len(&self) -> u64 {
        (RECORD_HEADER + self.data.len()) as u64
    }
}

/// Where a record starts in the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub segment: i64,
    pub offset: u64,
}

impl Position {
    /// Where the record after `record`, stored here, starts.
    pub fn after(self, record: &Record) -> Position {
        Position {
            segment: self.segment,
            offset: self.offset + record.stored_len(),
        }
    }
}

/// How much the cache keeps, over all sessions. The oldest segments go first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub max_ms: f64,
    pub max_bytes: u64,
}

/// What a session recorded, kept for the clip library.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub host_name: String,
    pub code: String,
    pub tracks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keyframe {
    pub position: Position,
    pub time_ms: f64,
}

/// A stretch with nothing recorded because the connection was down.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    pub start_ms: f64,
    /// None while the connection is still down.
    pub end_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    /// The earliest moment playback can start from (the oldest keyframe kept).
    pub start_ms: Option<f64>,
    /// The newest record.
    pub end_ms: Option<f64>,
    pub gaps: Vec<Gap>,
    /// What the whole cache takes on disk, every session included.
    pub bytes: u64,
}

pub struct Opened {
    pub cache: Arc<Cache>,
    /// Why the cache had to start empty, if it did.
    pub wiped: Option<String>,
}

pub struct Cache {
    dir: PathBuf,
    db: Mutex<Connection>,
    /// The sessions being recorded, in the order they began.
    heads: Mutex<Vec<Head>>,
    limits: Limits,
    /// Held for as long as the cache is open, so a second app uses its own folder.
    _lock: File,
}

/// A session being recorded.
struct Head {
    session: i64,
    segment: Option<OpenSegment>,
    last_ms: Option<f64>,
    /// A gap waiting for the next record to close it.
    gap: Option<i64>,
}

struct OpenSegment {
    id: i64,
    file: File,
    len: u64,
    start_ms: f64,
    end_ms: f64,
}

impl Cache {
    /// Opens the cache in `dir`, creating it if needed. Fails if another app has it open.
    pub fn open(dir: &Path, limits: Limits) -> Result<Opened> {
        fs::create_dir_all(dir.join("segments"))
            .with_context(|| format!("could not create {}", dir.display()))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        if lock.try_lock().is_err() {
            bail!("another Anchor Watch window is using {}", dir.display());
        }
        let (db, wiped) = match open_index(dir) {
            Ok(db) => (db, None),
            Err(e) => {
                wipe(dir)?;
                (open_index(dir)?, Some(format!("{e:#}")))
            }
        };
        let cache = Cache {
            dir: dir.to_owned(),
            db: Mutex::new(db),
            heads: Mutex::new(Vec::new()),
            limits,
            _lock: lock,
        };
        cache.recover()?;
        cache.evict(&[])?;
        Ok(Opened {
            cache: Arc::new(cache),
            wiped,
        })
    }

    /// Starts recording a new session, next to any others, and returns its id.
    pub fn begin(&self, info: &SessionInfo) -> Result<i64> {
        let tracks = serde_json::to_string(&info.tracks)?;
        let id = {
            let db = self.db.lock().unwrap();
            db.execute(
                "INSERT INTO session (host_name, code, tracks_json, started_ms) VALUES (?1, ?2, ?3, ?4)",
                params![info.host_name, info.code, tracks, now_ms()],
            )?;
            db.last_insert_rowid()
        };
        self.heads.lock().unwrap().push(Head {
            session: id,
            segment: None,
            last_ms: None,
            gap: None,
        });
        Ok(id)
    }

    /// The folder the cache is in.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Appends a record to the session begun last and returns where it starts.
    pub fn append(&self, record: &Record) -> Result<Position> {
        let session = self.recording().context("the cache is not recording")?;
        self.append_to(session, record)
    }

    /// Appends a record to `session`, which is being recorded, and returns where it starts.
    pub fn append_to(&self, session: i64, record: &Record) -> Result<Position> {
        let mut heads = self.heads.lock().unwrap();
        let head = heads
            .iter_mut()
            .find(|h| h.session == session)
            .context("the cache is not recording that")?;
        let roll = match &head.segment {
            None => true,
            Some(s) => record.time_ms - s.start_ms >= SEGMENT_MS || s.len >= SEGMENT_BYTES,
        };
        if roll {
            self.roll(head, record.time_ms)?;
        }
        let segment = head
            .segment
            .as_mut()
            .expect("a segment is open after a roll");
        let at = Position {
            segment: segment.id,
            offset: segment.len,
        };
        let mut bytes = Vec::with_capacity(RECORD_HEADER + record.data.len());
        bytes.extend_from_slice(&(record.data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[record.stream, record.flags, 0, 0]);
        bytes.extend_from_slice(&record.time_ms.to_le_bytes());
        bytes.extend_from_slice(&record.captured_ms.to_le_bytes());
        bytes.extend_from_slice(&record.data);
        if let Err(e) = segment.file.write_all(&bytes) {
            // Keep the file ending on a whole record, so readers never see half of one.
            let _ = segment.file.set_len(segment.len);
            let _ = segment.file.seek(SeekFrom::Start(segment.len));
            return Err(e.into());
        }
        segment.len += bytes.len() as u64;
        segment.end_ms = segment.end_ms.max(record.time_ms);
        head.last_ms = Some(
            head.last_ms
                .map_or(record.time_ms, |t| t.max(record.time_ms)),
        );

        let db = self.db.lock().unwrap();
        if let Some(gap) = head.gap.take() {
            db.execute(
                "UPDATE gap SET end_ms = MAX(start_ms, ?2) WHERE id = ?1",
                params![gap, record.time_ms],
            )?;
        }
        if record.is_keyframe() {
            db.execute(
                "INSERT INTO keyframe (session_id, segment_id, byte_offset, time_ms) VALUES (?1, ?2, ?3, ?4)",
                params![head.session, at.segment, at.offset as i64, record.time_ms],
            )?;
        }
        drop(db);
        if roll {
            self.evict(&heads)?;
        }
        Ok(at)
    }

    /// Marks the start of a gap in `session`: the connection dropped after its last
    /// record. The next record ends it.
    pub fn gap_started_in(&self, session: i64) -> Result<()> {
        let mut heads = self.heads.lock().unwrap();
        let Some(head) = heads.iter_mut().find(|h| h.session == session) else {
            return Ok(());
        };
        if head.gap.is_some() {
            return Ok(());
        }
        let start = head.last_ms.unwrap_or_else(now_ms);
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO gap (session_id, start_ms) VALUES (?1, ?2)",
            params![head.session, start],
        )?;
        head.gap = Some(db.last_insert_rowid());
        Ok(())
    }

    /// What a session recorded, once it is known (the host's name comes with the join).
    pub fn describe(&self, session: i64, info: &SessionInfo) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE session SET host_name = ?2, code = ?3, tracks_json = ?4 WHERE id = ?1",
            params![
                session,
                info.host_name,
                info.code,
                serde_json::to_string(&info.tracks)?
            ],
        )?;
        Ok(())
    }

    /// Stops recording `session`, if it is being recorded. It stays in the cache until it
    /// is evicted.
    pub fn end(&self, session: i64) -> Result<()> {
        let mut heads = self.heads.lock().unwrap();
        let Some(index) = heads.iter().position(|h| h.session == session) else {
            return Ok(());
        };
        let mut head = heads.remove(index);
        drop(heads);
        let db = self.db.lock().unwrap();
        if let Some(segment) = head.segment.take() {
            close_segment(&db, &segment)?;
        }
        db.execute(
            "UPDATE session SET ended_ms = ?2 WHERE id = ?1",
            params![head.session, head.last_ms.unwrap_or_else(now_ms)],
        )?;
        // A gap still open when the viewer left is just the end of the session.
        if let Some(gap) = head.gap {
            db.execute("DELETE FROM gap WHERE id = ?1", [gap])?;
        }
        Ok(())
    }

    /// What `session` recorded: its host, code and audio tracks.
    pub fn session_info(&self, session: i64) -> Result<Option<SessionInfo>> {
        let row = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT host_name, code, tracks_json FROM session WHERE id = ?1",
                [session],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.map(|(host_name, code, tracks)| SessionInfo {
            host_name,
            code,
            tracks: serde_json::from_str(&tracks).unwrap_or_default(),
        }))
    }

    /// The session begun last that is still being recorded, if any.
    pub fn recording(&self) -> Option<i64> {
        self.heads.lock().unwrap().last().map(|h| h.session)
    }

    /// Reads `session` from `from` onwards.
    pub fn reader(self: &Arc<Self>, session: i64, from: Position) -> Reader {
        Reader {
            cache: self.clone(),
            session,
            segment: from.segment,
            offset: from.offset.max(MAGIC.len() as u64),
            file: None,
        }
    }

    /// The latest keyframe at or before `time_ms`; or, when there is none (that moment
    /// was evicted, or came before the first picture), the first one after it.
    pub fn keyframe_near(&self, session: i64, time_ms: f64) -> Result<Option<Keyframe>> {
        let db = self.db.lock().unwrap();
        let read = |r: &rusqlite::Row<'_>| {
            Ok(Keyframe {
                position: Position {
                    segment: r.get(0)?,
                    offset: r.get::<_, i64>(1)? as u64,
                },
                time_ms: r.get(2)?,
            })
        };
        let before = db
            .query_row(
                "SELECT segment_id, byte_offset, time_ms FROM keyframe
                 WHERE session_id = ?1 AND time_ms <= ?2 ORDER BY time_ms DESC LIMIT 1",
                params![session, time_ms],
                read,
            )
            .optional()?;
        if before.is_some() {
            return Ok(before);
        }
        Ok(db
            .query_row(
                "SELECT segment_id, byte_offset, time_ms FROM keyframe
                 WHERE session_id = ?1 ORDER BY time_ms LIMIT 1",
                [session],
                read,
            )
            .optional()?)
    }

    pub fn timeline(&self, session: i64) -> Result<Timeline> {
        let (open_bytes, recording_end) = {
            let heads = self.heads.lock().unwrap();
            let open_bytes = open_bytes(&heads);
            let end = heads
                .iter()
                .find(|h| h.session == session)
                .map(|h| h.last_ms);
            (open_bytes, end)
        };
        let db = self.db.lock().unwrap();
        let start_ms: Option<f64> = db.query_row(
            "SELECT MIN(time_ms) FROM keyframe WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )?;
        let end_ms = match recording_end {
            Some(end) => end,
            None => db
                .query_row(
                    "SELECT ended_ms FROM session WHERE id = ?1",
                    [session],
                    |r| r.get(0),
                )
                .optional()?
                .flatten(),
        };
        let mut statement =
            db.prepare("SELECT start_ms, end_ms FROM gap WHERE session_id = ?1 ORDER BY start_ms")?;
        let gaps = statement
            .query_map([session], |r| {
                Ok(Gap {
                    start_ms: r.get(0)?,
                    end_ms: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|g| match (start_ms, g.end_ms) {
                (Some(start), Some(end)) => end > start,
                _ => true,
            })
            .collect();
        let closed: i64 = db.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM segment WHERE closed = 1",
            [],
            |r| r.get(0),
        )?;
        Ok(Timeline {
            start_ms,
            end_ms,
            gaps,
            bytes: closed as u64 + open_bytes,
        })
    }

    fn segment_path(&self, id: i64) -> PathBuf {
        self.dir.join("segments").join(format!("{id:010}.awc"))
    }

    /// Closes the open segment and opens a new one starting at `start_ms`.
    fn roll(&self, head: &mut Head, start_ms: f64) -> Result<()> {
        let db = self.db.lock().unwrap();
        if let Some(old) = head.segment.take() {
            close_segment(&db, &old)?;
        }
        db.execute(
            "INSERT INTO segment (session_id, start_ms, end_ms, bytes) VALUES (?1, ?2, ?2, 0)",
            params![head.session, start_ms],
        )?;
        let id = db.last_insert_rowid();
        let path = self.segment_path(id);
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .and_then(|mut f| f.write_all(MAGIC).map(|()| f));
        let file = match file {
            Ok(file) => file,
            Err(e) => {
                db.execute("DELETE FROM segment WHERE id = ?1", [id])?;
                return Err(e).with_context(|| format!("could not create {}", path.display()));
            }
        };
        head.segment = Some(OpenSegment {
            id,
            file,
            len: MAGIC.len() as u64,
            start_ms,
            end_ms: start_ms,
        });
        Ok(())
    }

    /// Deletes the oldest closed segments while the cache is over its limits, then any
    /// session with nothing left (other than those being recorded, `heads`).
    fn evict(&self, heads: &[Head]) -> Result<()> {
        let limits = self.limits;
        let db = self.db.lock().unwrap();
        let open_bytes = open_bytes(heads);
        let newest: Option<f64> = match heads.iter().filter_map(|h| h.last_ms).reduce(f64::max) {
            Some(t) => Some(t),
            None => db.query_row("SELECT MAX(end_ms) FROM segment", [], |r| r.get(0))?,
        };
        let closed: i64 = db.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM segment WHERE closed = 1",
            [],
            |r| r.get(0),
        )?;
        let mut total = closed as u64 + open_bytes;
        loop {
            let oldest: Option<(i64, f64, i64)> = db
                .query_row(
                    "SELECT id, end_ms, bytes FROM segment WHERE closed = 1 ORDER BY id LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((id, end_ms, bytes)) = oldest else {
                break;
            };
            let too_old = newest.is_some_and(|newest| newest - end_ms > limits.max_ms);
            if total <= limits.max_bytes && !too_old {
                break;
            }
            db.execute("DELETE FROM segment WHERE id = ?1", [id])?;
            // A reader may still have it open; it is deleted once they let go.
            let _ = fs::remove_file(self.segment_path(id));
            total = total.saturating_sub(bytes as u64);
        }
        // The ids are this cache's own row numbers, so they go into the statement as they are.
        let recording = heads
            .iter()
            .map(|h| h.session.to_string())
            .collect::<Vec<_>>()
            .join(",");
        db.execute(
            &format!(
                "DELETE FROM session WHERE id NOT IN ({recording})
                 AND NOT EXISTS (SELECT 1 FROM segment WHERE segment.session_id = session.id)"
            ),
            [],
        )?;
        Ok(())
    }

    /// Tidies up after an app that stopped without closing the cache: open segments keep
    /// their whole records, sessions and gaps get an end, and files and rows that lost
    /// their other half go.
    fn recover(&self) -> Result<()> {
        let db = self.db.lock().unwrap();
        let open: Vec<(i64, f64)> = db
            .prepare("SELECT id, start_ms FROM segment WHERE closed = 0")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, start_ms) in open {
            let path = self.segment_path(id);
            match scan(&path) {
                Ok((len, last_ms)) => {
                    OpenOptions::new().write(true).open(&path)?.set_len(len)?;
                    db.execute(
                        "UPDATE segment SET closed = 1, bytes = ?2, end_ms = ?3 WHERE id = ?1",
                        params![id, len as i64, last_ms.unwrap_or(start_ms).max(start_ms)],
                    )?;
                }
                Err(_) => {
                    db.execute("DELETE FROM segment WHERE id = ?1", [id])?;
                    let _ = fs::remove_file(&path);
                }
            }
        }
        db.execute(
            "UPDATE session SET ended_ms = COALESCE(
                 (SELECT MAX(end_ms) FROM segment WHERE segment.session_id = session.id),
                 started_ms)
             WHERE ended_ms IS NULL",
            [],
        )?;
        db.execute("DELETE FROM gap WHERE end_ms IS NULL", [])?;

        let known: HashSet<i64> = db
            .prepare("SELECT id FROM segment")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut present = HashSet::new();
        for entry in fs::read_dir(self.dir.join("segments"))? {
            let path = entry?.path();
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<i64>().ok());
            match id {
                Some(id) if known.contains(&id) => {
                    present.insert(id);
                }
                _ => {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        for id in known.difference(&present) {
            db.execute("DELETE FROM segment WHERE id = ?1", [id])?;
        }
        Ok(())
    }
}

/// What the segments still being written take on disk.
fn open_bytes(heads: &[Head]) -> u64 {
    heads
        .iter()
        .filter_map(|h| h.segment.as_ref())
        .map(|s| s.len)
        .sum()
}

/// Reads one session's records in order, across segments, up to what has been recorded.
pub struct Reader {
    cache: Arc<Cache>,
    session: i64,
    segment: i64,
    offset: u64,
    file: Option<File>,
}

impl Reader {
    /// Where the next record starts.
    pub fn position(&self) -> Position {
        Position {
            segment: self.segment,
            offset: self.offset,
        }
    }

    /// The next record and where it starts, or None once the reader has caught up with
    /// the recording (or reached the end of an ended session). A reader that caught up
    /// can be asked again later.
    pub fn next_record(&mut self) -> Result<Option<(Position, Record)>> {
        loop {
            // The open segment may only be read as far as whole records were written.
            let written = {
                let heads = self.cache.heads.lock().unwrap();
                heads
                    .iter()
                    .filter_map(|h| h.segment.as_ref())
                    .find(|s| s.id == self.segment)
                    .map(|s| s.len)
            };
            if written.is_some_and(|len| self.offset >= len) {
                return Ok(None);
            }
            if self.file.is_none() {
                match File::open(self.cache.segment_path(self.segment)) {
                    Ok(mut file) => {
                        file.seek(SeekFrom::Start(self.offset))?;
                        self.file = Some(file);
                    }
                    // Evicted: carry on from the next segment.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        if !self.advance()? {
                            return Ok(None);
                        }
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            let file = self.file.as_mut().expect("opened above");
            match read_record(file)? {
                Some(record) => {
                    let at = self.position();
                    self.offset += record.stored_len();
                    return Ok(Some((at, record)));
                }
                None if written.is_some() => return Ok(None),
                None => {
                    if !self.advance()? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// Moves on to the session's next segment. False if there is none yet.
    fn advance(&mut self) -> Result<bool> {
        let next: Option<i64> = self
            .cache
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT id FROM segment WHERE session_id = ?1 AND id > ?2 ORDER BY id LIMIT 1",
                params![self.session, self.segment],
                |r| r.get(0),
            )
            .optional()?;
        let Some(next) = next else {
            return Ok(false);
        };
        self.segment = next;
        self.offset = MAGIC.len() as u64;
        self.file = None;
        Ok(true)
    }
}

fn open_index(dir: &Path) -> Result<Connection> {
    let mut conn = Connection::open(dir.join("index.db"))?;
    conn.busy_timeout(Duration::from_secs(2))?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    match version {
        0 => {
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {}
        other => bail!("the cache index has schema {other}; this version knows {SCHEMA_VERSION}"),
    }
    tx.commit()?;
    Ok(conn)
}

/// Deletes the index and every segment, keeping the folder and its lock file.
fn wipe(dir: &Path) -> Result<()> {
    for name in ["index.db", "index.db-wal", "index.db-shm"] {
        let path = dir.join(name);
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("could not delete {}", path.display()))?;
        }
    }
    let segments = dir.join("segments");
    if segments.exists() {
        fs::remove_dir_all(&segments)?;
    }
    fs::create_dir_all(&segments)?;
    Ok(())
}

fn close_segment(db: &Connection, segment: &OpenSegment) -> Result<()> {
    db.execute(
        "UPDATE segment SET end_ms = ?2, bytes = ?3, closed = 1 WHERE id = ?1",
        params![segment.id, segment.end_ms, segment.len as i64],
    )?;
    Ok(())
}

/// Reads the record at the file's position. None at the end of the file, at a record cut
/// short (an app that stopped mid-write), or at one whose length cannot be right (a
/// damaged file): what follows in that segment cannot be found, so it ends there and
/// reading goes on with the next one.
fn read_record(file: &mut File) -> Result<Option<Record>> {
    let mut header = [0u8; RECORD_HEADER];
    if !read_full(file, &mut header)? {
        return Ok(None);
    }
    let len = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    if len > MAX_PAYLOAD {
        return Ok(None);
    }
    let mut data = vec![0u8; len];
    if !read_full(file, &mut data)? {
        return Ok(None);
    }
    Ok(Some(Record {
        time_ms: f64::from_le_bytes(header[8..16].try_into().unwrap()),
        captured_ms: f64::from_le_bytes(header[16..24].try_into().unwrap()),
        stream: header[4],
        flags: header[5],
        data,
    }))
}

/// Fills `buf`. False if the file ended first.
fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => return Ok(false),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// The length of a segment file's whole records, and the last record's time.
fn scan(path: &Path) -> Result<(u64, Option<f64>)> {
    let mut file = File::open(path)?;
    let mut magic = [0u8; MAGIC.len()];
    if !read_full(&mut file, &mut magic)? || &magic != MAGIC {
        bail!("{} is not a cache segment", path.display());
    }
    let mut len = MAGIC.len() as u64;
    let mut last = None;
    while let Ok(Some(record)) = read_record(&mut file) {
        len += record.stored_len();
        last = Some(record.time_ms);
    }
    Ok((len, last))
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: f64 = 1_790_000_000_000.0;
    const PLENTY: Limits = Limits {
        max_ms: 3_600_000.0,
        max_bytes: 1 << 30,
    };

    /// A fresh folder for one test's cache.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("aw-cache-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn info() -> SessionInfo {
        SessionInfo {
            host_name: "Chris".into(),
            code: "K7Q-4MZ".into(),
            tracks: vec!["Desktop".into(), "Microphone \"mic\"".into()],
        }
    }

    fn video(at: f64, keyframe: bool) -> Record {
        Record {
            time_ms: T0 + at,
            captured_ms: T0 + at - 10.0,
            stream: STREAM_VIDEO,
            flags: if keyframe { FLAG_KEYFRAME } else { 0 },
            data: vec![keyframe as u8; if keyframe { 3000 } else { 300 }],
        }
    }

    fn audio(at: f64) -> Record {
        Record {
            time_ms: T0 + at,
            captured_ms: f64::NAN,
            stream: 1,
            flags: 0,
            data: vec![7; 40],
        }
    }

    /// Video every 50 ms with a keyframe every second, audio every 20 ms, for `ms`.
    fn stream(from_ms: u32, ms: u32) -> Vec<Record> {
        let mut records = Vec::new();
        for t in (from_ms..from_ms + ms).step_by(10) {
            if t % 50 == 0 {
                records.push(video(t as f64, t % 1000 == 0));
            }
            if t % 20 == 0 {
                records.push(audio(t as f64));
            }
        }
        records
    }

    fn read_all(reader: &mut Reader) -> Vec<Record> {
        let mut records = Vec::new();
        while let Some((_, record)) = reader.next_record().unwrap() {
            records.push(record);
        }
        records
    }

    fn same(a: &[Record], b: &[Record]) -> bool {
        // NaN capture times compare unequal, so compare their bits.
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| {
                x.time_ms == y.time_ms
                    && x.captured_ms.to_bits() == y.captured_ms.to_bits()
                    && (x.stream, x.flags, &x.data) == (y.stream, y.flags, &y.data)
            })
    }

    fn segment_files(dir: &Path) -> usize {
        fs::read_dir(dir.join("segments")).unwrap().count()
    }

    #[test]
    fn records_read_back_in_order_across_segments() {
        let dir = TempDir::new("round-trip");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let session = cache.begin(&info()).unwrap();
        let records = stream(0, 7000);
        let mut first = None;
        for r in &records {
            let at = cache.append(r).unwrap();
            first.get_or_insert(at);
        }
        cache.end(session).unwrap();
        assert_eq!(segment_files(&dir.0), 4, "7 s in 2 s segments");

        let mut reader = cache.reader(session, first.unwrap());
        assert!(same(&read_all(&mut reader), &records));
    }

    #[test]
    fn a_reader_follows_the_recording() {
        let dir = TempDir::new("tail");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let session = cache.begin(&info()).unwrap();
        let start = cache.append(&video(0.0, true)).unwrap();
        cache.append(&audio(10.0)).unwrap();
        let mut reader = cache.reader(session, start);
        assert_eq!(read_all(&mut reader).len(), 2);
        assert!(reader.next_record().unwrap().is_none(), "caught up");

        // More arrives, including a new segment: the reader picks it up.
        let more = [video(50.0, false), video(2500.0, true), audio(2510.0)];
        for r in &more {
            cache.append(r).unwrap();
        }
        assert!(same(&read_all(&mut reader), &more));
        let after = reader.position();
        cache.append(&video(2550.0, false)).unwrap();
        assert_eq!(read_all(&mut reader).len(), 1);
        assert!(reader.position().offset > after.offset);
    }

    #[test]
    fn positions_resume_where_reading_stopped() {
        let dir = TempDir::new("resume");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let session = cache.begin(&info()).unwrap();
        let records = stream(0, 3000);
        let mut positions = Vec::new();
        for r in &records {
            positions.push(cache.append(r).unwrap());
        }
        // Resume right after record 100, as playback does after a pause.
        let resume = positions[100].after(&records[100]);
        let mut reader = cache.reader(session, resume);
        assert!(same(&read_all(&mut reader), &records[101..]));
    }

    #[test]
    fn keyframes_are_found_by_time() {
        let dir = TempDir::new("keyframes");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let session = cache.begin(&info()).unwrap();
        for r in stream(0, 3000) {
            cache.append(&r).unwrap();
        }
        let at = |t: f64| {
            cache
                .keyframe_near(session, T0 + t)
                .unwrap()
                .unwrap()
                .time_ms
                - T0
        };
        assert_eq!(at(1500.0), 1000.0);
        assert_eq!(at(2000.0), 2000.0);
        assert_eq!(at(99_999.0), 2000.0);
        assert_eq!(
            at(-5000.0),
            0.0,
            "before the first picture: the first keyframe"
        );

        // Reading from a keyframe starts with that keyframe.
        let k = cache.keyframe_near(session, T0 + 1500.0).unwrap().unwrap();
        let (_, first) = cache
            .reader(session, k.position)
            .next_record()
            .unwrap()
            .unwrap();
        assert!(first.is_keyframe());
        assert_eq!(first.time_ms, T0 + 1000.0);
    }

    #[test]
    fn gaps_end_with_the_next_record() {
        let dir = TempDir::new("gaps");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let session = cache.begin(&info()).unwrap();
        cache.append(&video(0.0, true)).unwrap();
        cache.append(&video(500.0, false)).unwrap();
        cache.gap_started_in(session).unwrap();
        cache.gap_started_in(session).unwrap();
        let open = cache.timeline(session).unwrap();
        assert_eq!(
            open.gaps,
            vec![Gap {
                start_ms: T0 + 500.0,
                end_ms: None
            }]
        );
        cache.append(&video(4500.0, true)).unwrap();
        let timeline = cache.timeline(session).unwrap();
        assert_eq!(
            timeline.gaps,
            vec![Gap {
                start_ms: T0 + 500.0,
                end_ms: Some(T0 + 4500.0)
            }]
        );
        assert_eq!(timeline.start_ms, Some(T0));
        assert_eq!(timeline.end_ms, Some(T0 + 4500.0));

        // Leaving while disconnected: no gap at the end.
        cache.gap_started_in(session).unwrap();
        cache.end(session).unwrap();
        assert_eq!(cache.timeline(session).unwrap().gaps.len(), 1);
    }

    #[test]
    fn old_segments_are_evicted_by_age() {
        let dir = TempDir::new("age");
        let limits = Limits {
            max_ms: 3000.0,
            max_bytes: 1 << 30,
        };
        let cache = Cache::open(&dir.0, limits).unwrap().cache;
        let session = cache.begin(&info()).unwrap();
        for r in stream(0, 12_000) {
            cache.append(&r).unwrap();
        }
        let timeline = cache.timeline(session).unwrap();
        let kept = timeline.end_ms.unwrap() - timeline.start_ms.unwrap();
        assert!(
            (3000.0..=6000.0).contains(&kept),
            "kept {kept} ms of a 3 s limit (2 s segments)"
        );
        assert!(segment_files(&dir.0) <= 4);
        // Reading from a keyframe that was evicted skips ahead to what is left.
        let mut reader = cache.reader(
            session,
            Position {
                segment: 1,
                offset: 0,
            },
        );
        let (_, first) = reader.next_record().unwrap().unwrap();
        assert!(first.time_ms >= timeline.start_ms.unwrap() - SEGMENT_MS);
    }

    #[test]
    fn two_sessions_record_side_by_side() {
        let dir = TempDir::new("pair");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let a = cache.begin(&info()).unwrap();
        let b = cache.begin(&info()).unwrap();
        // Interleaved, as two watched channels arrive; b starts a second later.
        let (first, second) = (stream(0, 5000), stream(1000, 5000));
        for (ra, rb) in first.iter().zip(&second) {
            cache.append_to(a, ra).unwrap();
            cache.append_to(b, rb).unwrap();
        }
        for (session, records) in [(a, &first), (b, &second)] {
            let timeline = cache.timeline(session).unwrap();
            assert_eq!(timeline.start_ms, Some(records[0].time_ms));
            assert_eq!(timeline.end_ms, Some(records.last().unwrap().time_ms));
            let start = cache
                .keyframe_near(session, records[0].time_ms)
                .unwrap()
                .unwrap();
            let mut reader = cache.reader(session, start.position);
            let mut read = Vec::new();
            while let Some((_, record)) = reader.next_record().unwrap() {
                read.push(record);
            }
            assert_eq!(read.len(), records.len());
            // Not `==`: a sound's capture time is unknown (NaN), which never equals itself.
            let same = |a: &Record, b: &Record| {
                a.time_ms == b.time_ms
                    && a.stream == b.stream
                    && a.flags == b.flags
                    && a.data == b.data
            };
            let differs = read
                .iter()
                .zip(records.iter())
                .position(|(a, b)| !same(a, b));
            assert_eq!(differs, None, "each session reads back its own records");
        }
        // Ending one leaves the other recording.
        cache.end(a).unwrap();
        cache.append_to(b, &video(9000.0, true)).unwrap();
        assert!(cache.append_to(a, &video(9000.0, true)).is_err());
        assert_eq!(cache.timeline(b).unwrap().end_ms, Some(T0 + 9000.0));
    }

    #[test]
    fn old_segments_are_evicted_by_size_older_sessions_first() {
        let dir = TempDir::new("size");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let old = cache.begin(&info()).unwrap();
        for r in stream(0, 6000) {
            cache.append(&r).unwrap();
        }
        cache.end(old).unwrap();
        let new = cache.begin(&info()).unwrap();
        for r in stream(10_000, 6000) {
            cache.append(&r).unwrap();
        }
        let both = cache.timeline(new).unwrap().bytes;
        drop(cache);

        // Opened with room for a little over one session: the older one goes, entirely.
        let limits = Limits {
            max_ms: PLENTY.max_ms,
            max_bytes: both * 6 / 10,
        };
        let cache = Cache::open(&dir.0, limits).unwrap().cache;
        let timeline = cache.timeline(new).unwrap();
        assert!(timeline.bytes <= both * 6 / 10);
        assert_eq!(
            timeline.start_ms,
            Some(T0 + 10_000.0),
            "the new session is whole"
        );
        assert_eq!(cache.timeline(old).unwrap().start_ms, None);
        let sessions: i64 = cache
            .db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM session", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sessions, 1);
    }

    #[test]
    fn a_crash_leaves_a_readable_cache() {
        let dir = TempDir::new("crash");
        let records = stream(0, 3000);
        let (session, first) = {
            let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
            let session = cache.begin(&info()).unwrap();
            let first = records
                .iter()
                .map(|r| cache.append(r).unwrap())
                .next()
                .unwrap();
            for r in &records[1..] {
                cache.append(r).unwrap();
            }
            (session, first)
            // Dropped without end(), as if the app was killed.
        };
        // ...in the middle of writing a record.
        let newest = fs::read_dir(dir.0.join("segments"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .max()
            .unwrap();
        OpenOptions::new()
            .append(true)
            .open(&newest)
            .unwrap()
            .write_all(&[200, 0, 0, 0, 0, 0])
            .unwrap();
        fs::write(dir.0.join("segments").join("stray.awc"), b"junk").unwrap();

        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let timeline = cache.timeline(session).unwrap();
        assert_eq!(timeline.end_ms, Some(records.last().unwrap().time_ms));
        assert!(same(&read_all(&mut cache.reader(session, first)), &records));
        assert!(!dir.0.join("segments").join("stray.awc").exists());
    }

    #[test]
    fn a_damaged_index_starts_the_cache_afresh() {
        let dir = TempDir::new("damaged");
        {
            let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
            let session = cache.begin(&info()).unwrap();
            cache.append(&video(0.0, true)).unwrap();
            cache.end(session).unwrap();
        }
        for name in ["index.db-wal", "index.db-shm"] {
            let _ = fs::remove_file(dir.0.join(name));
        }
        fs::write(dir.0.join("index.db"), "not a database ".repeat(300)).unwrap();
        let opened = Cache::open(&dir.0, PLENTY).unwrap();
        assert!(opened.wiped.is_some());
        assert_eq!(segment_files(&dir.0), 0);
        let session = opened.cache.begin(&info()).unwrap();
        opened.cache.append(&video(0.0, true)).unwrap();
        assert_eq!(opened.cache.timeline(session).unwrap().start_ms, Some(T0));
    }

    #[test]
    fn sessions_are_described_once_known() {
        let dir = TempDir::new("describe");
        let cache = Cache::open(&dir.0, PLENTY).unwrap().cache;
        let session = cache
            .begin(&SessionInfo {
                host_name: String::new(),
                code: "K7Q-4MZ".into(),
                tracks: Vec::new(),
            })
            .unwrap();
        cache.describe(session, &info()).unwrap();
        let described = cache.session_info(session).unwrap().unwrap();
        assert_eq!(described.host_name, "Chris");
        assert_eq!(described.tracks, info().tracks);
        assert!(cache.session_info(session + 1).unwrap().is_none());
    }

    #[test]
    fn one_app_at_a_time() {
        let dir = TempDir::new("lock");
        let first = Cache::open(&dir.0, PLENTY).unwrap();
        assert!(Cache::open(&dir.0, PLENTY).is_err());
        drop(first);
        assert!(Cache::open(&dir.0, PLENTY).is_ok());
    }
}
