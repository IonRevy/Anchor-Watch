//! The sound board: short bites this user plays for every friend in their group, whether
//! anyone streams or not.
//!
//! Each bite is one Ogg Opus file (`aw-sound`) in the app's data folder,
//! `sounds\<id>.opus`, with its name, ID, age, icon and volume in its own tags, so the
//! folder is the whole board and nothing is kept beside it. Friends' bites are cached in
//! `sounds\friends\<node>-<id>-<age>.opus`, so a bite fetched once plays at once after.
//!
//! A button cut from a longer sound keeps that sound too, in `sounds\sources`
//! (`<id>-<age>.bin`, the file as it was dropped, and `<id>-<age>.json`, the part kept),
//! so the part and its length can be chosen again later. Sources stay on this PC: friends
//! only ever get the bite.
//!
//! IDs (`Chris_000`) come from the user's name. Each new bite gets a random age, and the
//! ages each ID has had are kept (`SOUND_AGES`), so a bite made on a deleted one's ID gets
//! another age and friends who muted the old one hear the new one. Mutes are kept per
//! friend, ID and age (`SOUND_MUTES`).
//!
//! Whenever the board changes, the node is given the bites (friends see them in its status
//! and fetch them ahead) and every window hears `sounds-changed`. The pages play bites
//! with Web Audio; the main window plays friends' when the node hears them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, anyhow, bail};
use aw_proto::limit::{self, Downloads};
use aw_proto::node::SoundCard;
use aw_sound::{MAX_GAIN, SoundInfo, SoundMeta};
use aw_transport::signal::SignalError;
use serde::{Deserialize, Serialize};
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager};

use crate::host::HostState;
use crate::settings::{SOUND_AGES, SOUND_MUTES, Settings};

/// The biggest audio file that can be dropped on the app to make a bite from.
const MAX_IMPORT_BYTES: u64 = 50 * 1024 * 1024;
/// Friends' bites, inside the sounds folder.
const FRIENDS: &str = "friends";
/// The sounds this user's buttons were cut from, inside the sounds folder.
const SOURCES: &str = "sources";
/// Every window hears this when the board or the mutes change.
const CHANGED: &str = "sounds-changed";

/// Every age each of this user's IDs has had, by ID.
type Ages = BTreeMap<String, Vec<u8>>;

pub struct SoundState {
    /// The sounds folder, or why there is none.
    dir: Result<PathBuf, String>,
    /// Held while bites are made, changed or deleted, or the mutes change, so two windows
    /// saving at once cannot take the same ID or lose each other's mute.
    changing: Mutex<()>,
    /// Which friends a button was copied from in the last ten seconds: one copy every ten seconds
    /// from each, as they would refuse a second.
    copies: Downloads,
}

impl SoundState {
    fn dir(&self) -> Result<PathBuf, String> {
        self.dir
            .clone()
            .map_err(|e| format!("The sound board has no folder: {e}"))
    }
}

/// Opens the sounds folder and gives the node the bites in it. Runs once at start, after
/// the host state and settings exist.
pub fn start(app: &AppHandle) {
    let dir = sounds_dir(crate::dev_var("AW_DATA_DIR").map(PathBuf::from), || {
        crate::folders::data()
    })
    .and_then(|dir| {
        for folder in [FRIENDS, SOURCES] {
            std::fs::create_dir_all(dir.join(folder))
                .map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        }
        Ok(dir)
    });
    match &dir {
        Ok(dir) => println!("sounds: {}", dir.display()),
        Err(e) => eprintln!("sounds: no folder: {e}"),
    }
    // Ages of bites already in the folder count as used, even if the settings were lost.
    if let Ok(dir) = &dir {
        let settings = app.state::<Settings>();
        let mut ages: Ages = settings.get(SOUND_AGES).unwrap_or_default();
        let own = aw_sound::list(dir);
        if merge_ages(&mut ages, own.iter().map(|(_, info)| &info.meta)) {
            settings.set(SOUND_AGES, &ages);
        }
        // Sources of buttons that are gone (their files were deleted by hand).
        let kept: Vec<String> = own.iter().map(|(_, info)| source_stem(&info.meta.id, info.meta.age).to_lowercase()).collect();
        for entry in std::fs::read_dir(dir.join(SOURCES)).into_iter().flatten().flatten() {
            let path = entry.path();
            let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !kept.contains(&stem) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    app.manage(SoundState {
        dir,
        changing: Mutex::new(()),
        copies: Downloads::new(),
    });
    publish(app);
}

/// Where bites live: `<AW_DATA_DIR>\sounds` when that is set (a test that keeps its
/// settings there), else the app data folder's.
fn sounds_dir(
    data_dir: Option<PathBuf>,
    app_data: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    match data_dir {
        Some(dir) => Ok(dir.join("sounds")),
        None => app_data().map(|dir| dir.join("sounds")),
    }
}

/// One of this user's bites, read from its file.
struct Own {
    info: SoundInfo,
    bytes: Vec<u8>,
    /// The file's modified time (ms), so pages know when to decode it again.
    version: u64,
}

fn modified_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// This user's bites with their files' bytes, sorted by ID.
fn load_own(dir: &Path) -> Vec<Own> {
    aw_sound::list(dir)
        .into_iter()
        .filter_map(|(path, _)| {
            let bytes = std::fs::read(&path).ok()?;
            // Read again from these very bytes, so the card always matches the file sent.
            let info = aw_sound::read(&bytes).ok()?;
            Some(Own {
                info,
                bytes,
                version: modified_ms(&path),
            })
        })
        .collect()
}

/// One of this user's bites by ID (in any case: Windows file names ignore it).
fn find_own(dir: &Path, id: &str) -> Result<Own> {
    let gone = || anyhow!("that sound button is gone");
    if !aw_sound::is_valid_id(id) {
        bail!("that is not a sound button's ID");
    }
    let path = aw_sound::path_for(dir, id);
    let bytes = std::fs::read(&path).map_err(|_| gone())?;
    let info = aw_sound::read(&bytes)?;
    if !info.meta.id.eq_ignore_ascii_case(id) {
        return Err(gone());
    }
    Ok(Own {
        info,
        bytes,
        version: modified_ms(&path),
    })
}

/// The part of its source a button keeps, in milliseconds from the source's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Crop {
    start_ms: u32,
    end_ms: u32,
}

fn source_stem(id: &str, age: u8) -> String {
    format!("{id}-{age:02}")
}

/// Where a button's source and the part kept of it are.
fn source_paths(dir: &Path, id: &str, age: u8) -> (PathBuf, PathBuf) {
    let stem = dir.join(SOURCES).join(source_stem(id, age));
    (stem.with_extension("bin"), stem.with_extension("json"))
}

/// The part a button keeps of its source, when it has one.
fn source_crop(dir: &Path, meta: &SoundMeta) -> Option<Crop> {
    let (sound, part) = source_paths(dir, &meta.id, meta.age);
    let crop: Crop = serde_json::from_slice(&std::fs::read(part).ok()?).ok()?;
    (crop.start_ms < crop.end_ms && sound.is_file()).then_some(crop)
}

fn forget_source(dir: &Path, meta: &SoundMeta) {
    let (sound, part) = source_paths(dir, &meta.id, meta.age);
    let _ = std::fs::remove_file(sound);
    let _ = std::fs::remove_file(part);
}

/// A check of a bite's bytes (FNV-1a), never 0: what its card says, so a friend can tell
/// a copy they kept from the bite as it is now.
fn mark_of(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0x811C_9DC5u32, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193))
        .max(1)
}

fn card(info: &SoundInfo, bytes: &[u8]) -> SoundCard {
    SoundCard {
        mark: mark_of(bytes),
        id: info.meta.id.clone(),
        age: info.meta.age,
        name: info.meta.name.clone(),
        icon: info.meta.icon.clone(),
        gain: info.meta.gain,
        duration_ms: info.duration_ms,
    }
}

/// Gives the node this user's bites, so friends see the board in its status and can
/// fetch them.
fn publish(app: &AppHandle) {
    let Ok(dir) = app.state::<SoundState>().dir() else {
        return;
    };
    let sounds = load_own(&dir)
        .into_iter()
        .map(|own| (card(&own.info, &own.bytes), own.bytes))
        .collect();
    app.state::<HostState>().node().set_sounds(sounds);
}

/// The board changed: tells the node and every window.
fn board_changed(app: &AppHandle) {
    publish(app);
    let _ = app.emit(CHANGED, ());
}

/// Adds the ages of `bites` to `ages`. Returns whether anything was new.
fn merge_ages<'a>(ages: &mut Ages, bites: impl IntoIterator<Item = &'a SoundMeta>) -> bool {
    let mut changed = false;
    for meta in bites {
        changed |= record_age(ages, &meta.id, meta.age);
    }
    changed
}

/// Notes that `id` has had `age`. IDs are matched without regard to case, as their file
/// names are. Returns whether it was new.
fn record_age(ages: &mut Ages, id: &str, age: u8) -> bool {
    let key = ages
        .keys()
        .find(|k| k.eq_ignore_ascii_case(id))
        .cloned()
        .unwrap_or_else(|| id.to_string());
    let list = ages.entry(key).or_default();
    if list.contains(&age) {
        return false;
    }
    list.push(age);
    true
}

/// The ID and age of a new button: the user's lowest free ID, and an age that ID has
/// not had before.
fn new_button(user_name: &str, taken: &[&str], ages: &Ages) -> Result<(String, u8)> {
    let id = aw_sound::next_id(user_name, taken)?;
    let previous = ages
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&id))
        .map_or(&[][..], |(_, v)| v.as_slice());
    let age = aw_sound::new_age(previous);
    Ok((id, age))
}

/// Volumes are kept with two decimals in the file, so the card says what the file says.
fn tidy_gain(gain: f32) -> f32 {
    if !gain.is_finite() {
        return 1.0;
    }
    (gain.clamp(0.0, MAX_GAIN) * 100.0).round() / 100.0
}

/// Writes a bite whole: to a part file first, then over the old one, so a friend fetching
/// it or the folder being listed never sees half a file.
fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let part = path.with_extension("part");
    std::fs::write(&part, bytes).with_context(|| format!("could not write {}", part.display()))?;
    std::fs::rename(&part, path).with_context(|| format!("could not save {}", path.display()))
}

/// The cached file name of a friend's bite, or None if any part of it is not what a
/// node ID, a bite ID or an age looks like (they come from other PCs).
fn friend_file(node: &str, id: &str, age: u8) -> Option<String> {
    let ok = aw_proto::node::is_node_id(node) && aw_sound::is_valid_id(id) && age <= 99;
    ok.then(|| format!("{node}-{id}-{age:02}.opus"))
}

/// The node, ID and age a cached file name stands for.
fn parse_friend_file(name: &str) -> Option<(String, String, u8)> {
    let stem = name.strip_suffix(".opus")?;
    let (node, rest) = stem.split_once('-')?;
    let (id, age) = rest.rsplit_once('-')?;
    if age.len() != 2 {
        return None;
    }
    let age: u8 = age.parse().ok()?;
    // Only names this app would give, so nothing else in the folder is touched.
    (friend_file(node, id, age)? == name).then(|| (node.to_string(), id.to_string(), age))
}

/// Checks that bytes from a friend are a bite and the one that was asked for. With a
/// length or a mark (from their card), also that it is that long and those very bytes
/// (a bite cut again keeps its ID and age, and may keep its length).
fn check_bite(bytes: &[u8], id: &str, age: u8, duration_ms: Option<u32>, mark: Option<u32>) -> Result<SoundInfo> {
    let info = aw_sound::read(bytes)?;
    if !info.meta.id.eq_ignore_ascii_case(id) || info.meta.age != age {
        bail!("that sound button has changed since it was played");
    }
    if duration_ms.is_some_and(|d| d != info.duration_ms) {
        bail!("that sound button has been cropped again");
    }
    if mark.is_some_and(|m| m != 0 && m != mark_of(bytes)) {
        bail!("that sound button has been changed");
    }
    Ok(info)
}

/// A friend's card as shown: only cards that follow the rules bites follow.
fn valid_card(card: &SoundCard) -> bool {
    SoundMeta {
        id: card.id.clone(),
        age: card.age,
        name: card.name.clone(),
        icon: card.icon.clone(),
        gain: card.gain,
        picture: None,
    }
    .check()
    .is_ok()
        && card.duration_ms <= aw_sound::MAX_DURATION_MS
}

/// A friend's sound button this user muted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mute {
    node: String,
    id: String,
    age: u8,
}

/// Whether the button `id` with `age` from `node` is muted. Another age is another button.
fn is_muted(mutes: &[Mute], node: &str, id: &str, age: u8) -> bool {
    mutes
        .iter()
        .any(|m| m.node == node && m.id.eq_ignore_ascii_case(id) && m.age == age)
}

/// Mutes or unmutes one button. Muting it drops mutes of its older ages, which are gone.
fn set_mute(mutes: &mut Vec<Mute>, node: &str, id: &str, age: u8, muted: bool) {
    mutes.retain(|m| !(m.node == node && m.id.eq_ignore_ascii_case(id)));
    if muted {
        mutes.push(Mute {
            node: node.to_string(),
            id: id.to_string(),
            age,
        });
    }
}

/// What a friend online now offers: their node ID and their buttons' IDs and ages.
type Offer<'a> = (&'a str, Vec<(&'a str, u8)>);

fn offers_has<'a>(offers: &'a [Offer<'a>], node: &str) -> Option<&'a [(&'a str, u8)]> {
    offers
        .iter()
        .find(|(n, _)| *n == node)
        .map(|(_, list)| list.as_slice())
}

/// Drops mutes of buttons that friends online now no longer have (deleted, or replaced by
/// a new age). Returns whether any went.
fn prune_mutes(mutes: &mut Vec<Mute>, offers: &[Offer<'_>]) -> bool {
    let before = mutes.len();
    mutes.retain(|m| {
        offers_has(offers, &m.node).is_none_or(|list| {
            list.iter()
                .any(|(id, age)| id.eq_ignore_ascii_case(&m.id) && *age == m.age)
        })
    });
    mutes.len() != before
}

/// Cached files of friends' bites that friends online now no longer have.
fn stale_friend_files(names: &[String], offers: &[Offer<'_>]) -> Vec<String> {
    names
        .iter()
        .filter(|name| match parse_friend_file(name) {
            Some((node, id, age)) => offers_has(offers, &node).is_some_and(|list| {
                !list
                    .iter()
                    .any(|(i, a)| i.eq_ignore_ascii_case(&id) && *a == age)
            }),
            None => false,
        })
        .cloned()
        .collect()
}

/// What audio a file holds, from its first bytes; None when it is not audio the page can
/// decode.
fn sniff_audio(head: &[u8]) -> Option<&'static str> {
    let at = |i: usize, magic: &[u8]| head.get(i..i + magic.len()) == Some(magic);
    if at(0, b"RIFF") && at(8, b"WAVE") {
        return Some("WAV");
    }
    if at(0, b"OggS") {
        return Some("Ogg");
    }
    if at(0, b"fLaC") {
        return Some("FLAC");
    }
    if at(0, b"ID3") {
        return Some("MP3");
    }
    if at(4, b"ftyp") {
        return Some("M4A");
    }
    if at(0, &[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("WebM");
    }
    match head {
        // ADTS AAC: sync word, layer 00.
        [0xFF, b, ..] if b & 0xF6 == 0xF0 => Some("AAC"),
        // An MPEG audio frame: sync bits, a version and a layer that are not reserved.
        [0xFF, b, ..] if b & 0xE0 == 0xE0 && b & 0x18 != 0x08 && b & 0x06 != 0 => Some("MP3"),
        _ => None,
    }
}

fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

/// A dropped file's bytes, if it is audio and not too big to make a bite from.
fn read_audio(path: &Path) -> Result<Vec<u8>> {
    let name = file_label(path);
    let meta = std::fs::metadata(path).with_context(|| format!("could not open {name}"))?;
    if !meta.is_file() {
        bail!("{name} is a folder, not a sound file");
    }
    if meta.len() > MAX_IMPORT_BYTES {
        bail!(
            "{name} is bigger than 50 MB. A sound button keeps 15 seconds at most, so cut it shorter first."
        );
    }
    let bytes = std::fs::read(path).with_context(|| format!("could not read {name}"))?;
    if sniff_audio(&bytes).is_none() {
        bail!("{name} is not a sound file. Drop an MP3, WAV, M4A, Ogg or FLAC file.");
    }
    Ok(bytes)
}

/// The details `add_sound` gets before the samples.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Upload {
    name: String,
    icon: String,
    gain: f32,
    /// A new crop of this bite: the same ID and age with new sound.
    #[serde(default)]
    replace: Option<String>,
    /// The part of its source the samples are, when the button keeps (or is to keep) one.
    #[serde(default)]
    crop: Option<Crop>,
    /// How many bytes at the end of the body are the source: the sound it was cut from,
    /// as the file was. 0 when none is sent (there is none, or it is kept already).
    #[serde(default)]
    source: usize,
}

/// Samples per channel in the longest bite (15 s at 48 kHz).
const MAX_UPLOAD_SAMPLES: u64 =
    aw_sound::MAX_DURATION_MS as u64 * aw_encode::opus::RATE as u64 / 1000;

/// Takes apart `add_sound`'s body: the length of a JSON header (u32, little-endian), the
/// header, then 48 kHz stereo samples (f32, little-endian, interleaved), then the source
/// when the header says how long one is. Raw bytes, as 15 s of samples would be megabytes
/// of JSON.
fn parse_upload(body: &[u8]) -> Result<(Upload, Vec<f32>, &[u8])> {
    let cut = || anyhow!("the sound did not arrive whole");
    let (len, rest) = body.split_first_chunk::<4>().ok_or_else(cut)?;
    let len = u32::from_le_bytes(*len) as usize;
    let (header, rest) = rest.split_at_checked(len).ok_or_else(cut)?;
    let upload: Upload =
        serde_json::from_slice(header).context("the sound's details did not arrive whole")?;
    if upload.source as u64 > MAX_IMPORT_BYTES {
        bail!("the sound it is cut from is bigger than 50 MB");
    }
    let (samples, source) = rest
        .split_at_checked(rest.len().checked_sub(upload.source).ok_or_else(cut)?)
        .ok_or_else(cut)?;
    if !source.is_empty() && sniff_audio(source).is_none() {
        bail!("the sound it is cut from is not a sound file");
    }
    let (frames, left) = samples.as_chunks::<8>();
    if !left.is_empty() {
        bail!("the sound is not stereo: its samples do not pair up");
    }
    // Checked before the samples are copied, so an overlong body is refused at once
    // instead of being decoded first (`aw_sound::encode` checks the length again).
    if frames.len() as u64 > MAX_UPLOAD_SAMPLES {
        bail!("the sound is longer than 15 seconds");
    }
    let pcm = frames
        .iter()
        .flat_map(|f| {
            let (a, b) = f.split_at(4);
            [
                f32::from_le_bytes([a[0], a[1], a[2], a[3]]),
                f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            ]
        })
        .collect();
    Ok((upload, pcm, source))
}

/// One of this user's buttons, for the page.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnBite {
    id: String,
    age: u8,
    name: String,
    icon: String,
    gain: f32,
    duration_ms: u32,
    /// Changes whenever the file does.
    version: u64,
    /// The part kept of the sound it was cut from, when that sound is kept: the part and
    /// its length can then be chosen again.
    source: Option<Crop>,
}

fn own_view(dir: &Path, info: &SoundInfo, version: u64) -> OwnBite {
    let meta = &info.meta;
    OwnBite {
        source: source_crop(dir, meta),
        id: meta.id.clone(),
        age: meta.age,
        name: meta.name.clone(),
        icon: meta.icon.clone(),
        gain: meta.gain,
        duration_ms: info.duration_ms,
        version,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardView {
    bites: Vec<OwnBite>,
    mutes: Vec<Mute>,
    /// Why there is no board, when the folder cannot be used.
    error: Option<String>,
}

/// A friend's sound board, from their status.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendBoard {
    node: String,
    name: String,
    online: bool,
    sounds: Vec<FriendSound>,
}

/// One of a friend's buttons, and whether this user muted it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendSound {
    #[serde(flatten)]
    card: SoundCard,
    muted: bool,
}

fn mutes(settings: &Settings) -> Vec<Mute> {
    settings.get(SOUND_MUTES).unwrap_or_default()
}

/// This user's board: their buttons and their mutes.
#[tauri::command(async)]
pub fn sound_board(app: AppHandle) -> BoardView {
    let settings = app.state::<Settings>();
    let (bites, error) = match app.state::<SoundState>().dir() {
        Ok(dir) => (
            aw_sound::list(&dir)
                .iter()
                .map(|(path, info)| own_view(&dir, info, modified_ms(path)))
                .collect(),
            None,
        ),
        Err(e) => (Vec::new(), Some(e)),
    };
    BoardView {
        bites,
        mutes: mutes(&settings),
        error,
    }
}

/// The picture one of this user's buttons carries (a small WebP), when its icon is a sticker.
#[tauri::command(async)]
pub fn sound_bite_icon(app: AppHandle, id: String) -> Result<Response, String> {
    let dir = app.state::<SoundState>().dir()?;
    let own = find_own(&dir, &id).map_err(|e| format!("{e:#}"))?;
    own.info
        .meta
        .picture
        .map(Response::new)
        .ok_or_else(|| "that sound button has no picture".into())
}

/// One of this user's bites (Ogg Opus bytes), to play here.
#[tauri::command(async)]
pub fn sound_bite(app: AppHandle, id: String) -> Result<Response, String> {
    let dir = app.state::<SoundState>().dir()?;
    let own = find_own(&dir, &id).map_err(|e| format!("{e:#}"))?;
    Ok(Response::new(own.bytes))
}

/// The sound one of this user's buttons was cut from (the file as it was dropped), to
/// choose the part kept again.
#[tauri::command(async)]
pub fn sound_source(app: AppHandle, id: String) -> Result<Response, String> {
    let dir = app.state::<SoundState>().dir()?;
    let own = find_own(&dir, &id).map_err(|e| format!("{e:#}"))?;
    let (sound, _) = source_paths(&dir, &own.info.meta.id, own.info.meta.age);
    std::fs::read(sound)
        .map(Response::new)
        .map_err(|_| "that sound button was not cut from a longer sound".into())
}

/// Friends' boards, from their status. Also forgets mutes and cached files of buttons
/// that friends online now no longer have.
#[tauri::command(async)]
pub fn friend_sounds(app: AppHandle) -> Vec<FriendBoard> {
    let members = app.state::<HostState>().node().members();
    let boards: Vec<(String, String, bool, Vec<SoundCard>)> = members
        .into_iter()
        .filter_map(|m| {
            let cards = m.status?.sounds.into_iter().filter(valid_card).collect();
            Some((m.card.id, m.card.name, m.online, cards))
        })
        .collect();
    let offers: Vec<Offer<'_>> = boards
        .iter()
        .filter(|(_, _, online, _)| *online)
        .map(|(node, _, _, cards)| {
            let list = cards.iter().map(|c| (c.id.as_str(), c.age)).collect();
            (node.as_str(), list)
        })
        .collect();

    let settings = app.state::<Settings>();
    let state = app.state::<SoundState>();
    let muted = {
        let _changing = state.changing.lock().unwrap();
        let mut muted = mutes(&settings);
        if prune_mutes(&mut muted, &offers) {
            settings.set(SOUND_MUTES, &muted);
            let _ = app.emit(CHANGED, ());
        }
        muted
    };
    if let Ok(dir) = state.dir() {
        let dir = dir.join(FRIENDS);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        for name in stale_friend_files(&names, &offers) {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
    drop(offers);
    boards
        .into_iter()
        .filter(|(_, _, _, cards)| !cards.is_empty())
        .map(|(node, name, online, cards)| FriendBoard {
            sounds: cards
                .into_iter()
                .map(|card| FriendSound {
                    muted: is_muted(&muted, &node, &card.id, card.age),
                    card,
                })
                .collect(),
            node,
            name,
            online,
        })
        .collect()
}

/// A friend's bite (Ogg Opus bytes): from the cache, or fetched from them and cached. It
/// must be the bite with that ID and age; `duration_ms`, `icon` and `mark` (from their
/// card) tell a cached copy of an older crop, or one from before it changed.
fn friend_bytes(
    app: &AppHandle,
    member: &str,
    id: &str,
    age: u8,
    duration_ms: Option<u32>,
    icon: Option<&str>,
    mark: Option<u32>,
) -> Result<Vec<u8>, String> {
    let file = friend_file(member, id, age).ok_or("that is not a friend's sound button")?;
    let path = app.state::<SoundState>().dir()?.join(FRIENDS).join(file);
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(info) = check_bite(&bytes, id, age, duration_ms, mark)
        && icon.is_none_or(|icon| icon == info.meta.icon)
    {
        return Ok(bytes);
    }
    let bytes = app
        .state::<HostState>()
        .node()
        .fetch_bite(member, id, false)
        .map_err(|e| e.to_string())?;
    check_bite(&bytes, id, age, None, None).map_err(|e| format!("{e:#}"))?;
    if let Err(e) = write_file(&path, &bytes) {
        eprintln!("sounds: could not cache a friend's bite: {e:#}");
    }
    Ok(bytes)
}

/// A friend's bite, to play here; see [`friend_bytes`].
#[tauri::command]
pub async fn friend_bite(
    app: AppHandle,
    member: String,
    id: String,
    age: u8,
    duration_ms: Option<u32>,
    icon: Option<String>,
    mark: Option<u32>,
) -> Result<Response, String> {
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        friend_bytes(&app, &member, &id, age, duration_ms, icon.as_deref(), mark)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Response::new(bytes))
}

/// The picture a friend's button carries in its file (a small WebP): the sticker they
/// chose as its icon.
#[tauri::command]
pub async fn friend_bite_icon(
    app: AppHandle,
    member: String,
    id: String,
    age: u8,
    duration_ms: Option<u32>,
    icon: Option<String>,
    mark: Option<u32>,
) -> Result<Response, String> {
    let picture = tauri::async_runtime::spawn_blocking(move || {
        let bytes = friend_bytes(&app, &member, &id, age, duration_ms, icon.as_deref(), mark)?;
        let info = check_bite(&bytes, &id, age, None, None).map_err(|e| format!("{e:#}"))?;
        info.meta
            .picture
            .ok_or_else(|| "that sound button has no picture".to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Response::new(picture))
}

/// The bytes of an audio file dropped on the app, to make a bite from. Refuses anything
/// over 50 MB or not audio, and any file the host did not drop on a window (`dropped`).
#[tauri::command]
pub async fn read_audio_file(path: String) -> Result<Response, String> {
    crate::dropped::chosen(Path::new(&path))?;
    let bytes = tauri::async_runtime::spawn_blocking(move || read_audio(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    Ok(Response::new(bytes))
}

/// Makes a bite from 48 kHz stereo samples (the body: see `parse_upload`): a new button
/// with the next free ID and a new age, or with `replace`, a new crop of that button with
/// its ID and age.
#[tauri::command]
pub async fn add_sound(app: AppHandle, request: Request<'_>) -> Result<OwnBite, String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("the sound did not arrive as samples".into());
    };
    let (upload, pcm, source) = parse_upload(body).map_err(|e| format!("{e:#}"))?;
    let source = source.to_vec();
    let bite = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || save_upload(&app, upload, &pcm, &source)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))?;
    board_changed(&app);
    Ok(bite)
}

/// A name or icon as typed, without the characters that show nothing but change how
/// the text around them reads (line breaks, direction marks and the like), trimmed.
fn plain_text(text: &str) -> String {
    text.chars()
        .filter(|c| !aw_sound::is_text_control(*c))
        .collect::<String>()
        .trim()
        .to_string()
}

/// The picture a button with this icon carries in its file: for a sticker icon
/// (`s:<name>`), the sticker's 64 px picture, or, once that sticker is gone, the picture
/// the button already carried for the same icon. An emoji icon has none.
fn icon_picture(app: &AppHandle, icon: &str, old: Option<&SoundMeta>) -> Option<Vec<u8>> {
    let name = icon.strip_prefix(STICKER_ICON)?;
    crate::stickers::small(app, name)
        .filter(|picture| {
            picture.len() <= aw_sound::MAX_PICTURE_BYTES && aw_sound::is_webp(picture)
        })
        .or_else(|| {
            old.filter(|o| o.icon == icon)
                .and_then(|o| o.picture.clone())
        })
}

/// How the page writes a sticker as a button's icon.
const STICKER_ICON: &str = "s:";

fn save_upload(app: &AppHandle, upload: Upload, pcm: &[f32], source: &[u8]) -> Result<OwnBite> {
    let state = app.state::<SoundState>();
    let dir = state.dir().map_err(|e| anyhow!(e))?;
    let _changing = state.changing.lock().unwrap();
    let settings = app.state::<Settings>();
    let mut ages: Ages = settings.get(SOUND_AGES).unwrap_or_default();
    let (id, age) = match &upload.replace {
        Some(id) => {
            let old = find_own(&dir, id)?;
            (old.info.meta.id, old.info.meta.age)
        }
        None => {
            let own = aw_sound::list(&dir);
            merge_ages(&mut ages, own.iter().map(|(_, info)| &info.meta));
            let taken: Vec<&str> = own.iter().map(|(_, info)| info.meta.id.as_str()).collect();
            new_button(&app.state::<HostState>().name(), &taken, &ages)?
        }
    };
    let meta = SoundMeta {
        id,
        age,
        name: plain_text(&upload.name),
        icon: plain_text(&upload.icon),
        gain: tidy_gain(upload.gain),
        picture: icon_picture(app, &plain_text(&upload.icon), None),
    };
    let bytes = aw_sound::encode(pcm, &meta)?;
    let path = aw_sound::path_for(&dir, &meta.id);
    write_file(&path, &bytes)?;
    if record_age(&mut ages, &meta.id, meta.age) {
        settings.set(SOUND_AGES, &ages);
    }
    // The sound it was cut from: kept with the part these samples are, so the part can be
    // chosen again. One sent now replaces the one kept; with none sent, the one kept
    // stays and only the part changes. A button that is its whole sound keeps none.
    let (sound, part) = source_paths(&dir, &meta.id, meta.age);
    match upload.crop.filter(|c| c.start_ms < c.end_ms) {
        Some(crop) if !source.is_empty() || sound.is_file() => {
            if !source.is_empty() {
                write_file(&sound, source)?;
            }
            write_file(&part, &serde_json::to_vec(&crop)?)?;
        }
        _ => forget_source(&dir, &meta),
    }
    find_own(&dir, &meta.id).map(|own| own_view(&dir, &own.info, own.version))
}

/// Gives one of this user's buttons a new name, icon or volume. The sound stays as it is.
#[tauri::command(async)]
pub fn edit_sound(
    app: AppHandle,
    id: String,
    name: String,
    icon: String,
    gain: f32,
) -> Result<OwnBite, String> {
    let edit = || -> Result<OwnBite> {
        let state = app.state::<SoundState>();
        let dir = state.dir().map_err(|e| anyhow!(e))?;
        let _changing = state.changing.lock().unwrap();
        let old = find_own(&dir, &id)?;
        let meta = SoundMeta {
            id: old.info.meta.id.clone(),
            age: old.info.meta.age,
            name: plain_text(&name),
            icon: plain_text(&icon),
            gain: tidy_gain(gain),
            picture: icon_picture(&app, &plain_text(&icon), Some(&old.info.meta)),
        };
        let bytes = aw_sound::retag(&old.bytes, &meta)?;
        write_file(&aw_sound::path_for(&dir, &meta.id), &bytes)?;
        find_own(&dir, &meta.id).map(|own| own_view(&dir, &own.info, own.version))
    };
    let bite = edit().map_err(|e| format!("{e:#}"))?;
    board_changed(&app);
    Ok(bite)
}

/// A friend's button as a new one of this user's: the same sound, name, icon and volume
/// under an ID and age of their own. The file is asked for again, as a copy, which the
/// friend gives once every ten seconds; not asked for at all when the last copy from them
/// was less than ten seconds ago.
fn copy_bite(app: &AppHandle, member: &str, id: &str, age: u8) -> Result<OwnBite> {
    if friend_file(member, id, age).is_none() {
        bail!("that is not a friend's sound button");
    }
    let state = app.state::<SoundState>();
    let dir = state.dir().map_err(|e| anyhow!(e))?;
    if let Err(wait) = state.copies.once(member) {
        bail!("{}", limit::wait_text(wait));
    }
    let host = app.state::<HostState>();
    let bytes = host.node().fetch_bite(member, id, true).map_err(|e| {
        // Nothing was copied if they never answered: the wait does not start.
        if matches!(e, SignalError::Unreachable(_)) {
            state.copies.release(member);
        }
        anyhow!("{e}")
    })?;
    let theirs = check_bite(&bytes, id, age, None, None)?;

    let _changing = state.changing.lock().unwrap();
    let settings = app.state::<Settings>();
    let mut ages: Ages = settings.get(SOUND_AGES).unwrap_or_default();
    let own = aw_sound::list(&dir);
    merge_ages(&mut ages, own.iter().map(|(_, info)| &info.meta));
    let taken: Vec<&str> = own.iter().map(|(_, info)| info.meta.id.as_str()).collect();
    let (id, age) = new_button(&host.name(), &taken, &ages)?;
    // The picture a sticker icon carries comes along in the file, so the button looks
    // the same here without the friend's sticker.
    let meta = SoundMeta {
        id,
        age,
        ..theirs.meta
    };
    meta.check()?;
    let bytes = aw_sound::retag(&bytes, &meta)?;
    write_file(&aw_sound::path_for(&dir, &meta.id), &bytes)?;
    if record_age(&mut ages, &meta.id, meta.age) {
        settings.set(SOUND_AGES, &ages);
    }
    find_own(&dir, &meta.id).map(|own| own_view(&dir, &own.info, own.version))
}

/// Copies a friend's button to this user's board; see [`copy_bite`].
#[tauri::command]
pub async fn copy_friend_sound(
    app: AppHandle,
    member: String,
    id: String,
    age: u8,
) -> Result<OwnBite, String> {
    let bite = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        move || copy_bite(&app, &member, &id, age)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))?;
    board_changed(&app);
    Ok(bite)
}

/// How long until another button can be copied from each friend, in seconds, for those
/// who have to wait.
#[tauri::command]
pub fn sound_copy_waits(app: AppHandle, members: Vec<String>) -> BTreeMap<String, u64> {
    let state = app.state::<SoundState>();
    members
        .into_iter()
        .filter_map(|m| {
            let wait = state.copies.wait(&m)?;
            Some((m, wait.as_secs_f64().ceil() as u64))
        })
        .collect()
}

/// Deletes one of this user's buttons. Its age stays used, so a new button on its ID is
/// a new button to friends.
#[tauri::command(async)]
pub fn delete_sound(app: AppHandle, id: String) -> Result<(), String> {
    let delete = || -> Result<()> {
        let state = app.state::<SoundState>();
        let dir = state.dir().map_err(|e| anyhow!(e))?;
        let _changing = state.changing.lock().unwrap();
        let own = find_own(&dir, &id)?;
        let path = aw_sound::path_for(&dir, &own.info.meta.id);
        std::fs::remove_file(&path).with_context(|| format!("could not delete {}", path.display()))?;
        forget_source(&dir, &own.info.meta);
        Ok(())
    };
    delete().map_err(|e| format!("{e:#}"))?;
    board_changed(&app);
    Ok(())
}

/// Plays one of this user's bites for every friend online (the page plays it here).
#[tauri::command]
pub fn play_sound(app: AppHandle, id: String, age: u8) -> Result<(), String> {
    if !aw_sound::is_valid_id(&id) || age > 99 {
        return Err("that is not a sound button".into());
    }
    app.state::<HostState>().node().play_sound(&id, age);
    Ok(())
}

/// Mutes or unmutes a friend's button. The mutes after.
#[tauri::command(async)]
pub fn set_sound_mute(
    app: AppHandle,
    member: String,
    id: String,
    age: u8,
    muted: bool,
) -> Result<Vec<Mute>, String> {
    if friend_file(&member, &id, age).is_none() {
        return Err("that is not a friend's sound button".into());
    }
    let settings = app.state::<Settings>();
    let state = app.state::<SoundState>();
    let list = {
        let _changing = state.changing.lock().unwrap();
        let mut list = mutes(&settings);
        set_mute(&mut list, &member, &id, age, muted);
        settings.set(SOUND_MUTES, &list);
        list
    };
    let _ = app.emit(CHANGED, ());
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: &str = "a1b2c3d4e5f60708";
    const KAI: &str = "0f0e0d0c0b0a0908";

    fn meta(id: &str, age: u8) -> SoundMeta {
        SoundMeta {
            id: id.into(),
            age,
            name: "Airhorn".into(),
            icon: "📯".into(),
            gain: 1.5,
            picture: None,
        }
    }

    /// 0.1 s of a quiet tone, stereo.
    fn pcm() -> Vec<f32> {
        (0..4800)
            .flat_map(|i| {
                let s = (i as f32 * 0.05).sin() * 0.2;
                [s, s]
            })
            .collect()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aw-sounds-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_folder_follows_the_data_dir() {
        let app_data = || Ok(PathBuf::from(r"C:\AppData\com.anchorwatch.app"));
        assert_eq!(
            sounds_dir(Some(PathBuf::from(r"D:\test")), app_data),
            Ok(PathBuf::from(r"D:\test\sounds"))
        );
        assert_eq!(
            sounds_dir(None, app_data),
            Ok(PathBuf::from(r"C:\AppData\com.anchorwatch.app\sounds"))
        );
        assert!(sounds_dir(None, || Err("no folder".into())).is_err());
    }

    #[test]
    fn ages_are_kept_per_id_and_never_reused() {
        let mut ages = Ages::new();
        assert!(record_age(&mut ages, "Chris_000", 47));
        assert!(!record_age(&mut ages, "chris_000", 47));
        assert!(record_age(&mut ages, "CHRIS_000", 12));
        assert_eq!(ages.len(), 1);
        assert_eq!(ages["Chris_000"], vec![47, 12]);

        // Chris_000 has had every age but 42: a new button on it gets 42.
        ages.insert("Chris_000".into(), (0..100).filter(|a| *a != 42).collect());
        for _ in 0..20 {
            assert_eq!(
                new_button("Chris", &[], &ages).unwrap(),
                ("Chris_000".into(), 42)
            );
        }
        // Taken IDs are skipped, matched without regard to case.
        let (id, _) = new_button("Chris B", &["chrisb_000", "ChrisB_001"], &ages).unwrap();
        assert_eq!(id, "ChrisB_002");
        let (id, _) = new_button("Émile", &[], &ages).unwrap();
        assert_eq!(id, "mile_000");
    }

    #[test]
    fn folder_ages_are_merged() {
        let mut ages = Ages::new();
        let bites = [meta("Chris_000", 3), meta("Chris_001", 9)];
        assert!(merge_ages(&mut ages, &bites));
        assert!(!merge_ages(&mut ages, &bites));
        assert_eq!(ages["Chris_001"], vec![9]);
    }

    #[test]
    fn friend_files_are_named_safely() {
        assert_eq!(
            friend_file(ANA, "Ana_003", 7).as_deref(),
            Some("a1b2c3d4e5f60708-Ana_003-07.opus")
        );
        assert_eq!(friend_file("../../x", "Ana_003", 7), None);
        assert_eq!(friend_file(ANA, "..\\Ana", 7), None);
        assert_eq!(friend_file(ANA, "Ana_003", 100), None);
        assert_eq!(
            parse_friend_file("a1b2c3d4e5f60708-Ana_003-07.opus"),
            Some((ANA.into(), "Ana_003".into(), 7))
        );
        assert_eq!(parse_friend_file("a1b2c3d4e5f60708-Ana_003-7.opus"), None);
        assert_eq!(parse_friend_file("a1b2c3d4e5f60708-Ana_003-07.part"), None);
        assert_eq!(parse_friend_file("notes.txt"), None);
    }

    #[test]
    fn mutes_go_by_friend_id_and_age() {
        let mut mutes = Vec::new();
        set_mute(&mut mutes, ANA, "Ana_000", 47, true);
        assert!(is_muted(&mutes, ANA, "Ana_000", 47));
        assert!(is_muted(&mutes, ANA, "ana_000", 47));
        // The same ID with another age is a new button, and another friend's is theirs.
        assert!(!is_muted(&mutes, ANA, "Ana_000", 48));
        assert!(!is_muted(&mutes, KAI, "Ana_000", 47));
        // Muting the new one replaces the old mute.
        set_mute(&mut mutes, ANA, "Ana_000", 48, true);
        assert_eq!(mutes.len(), 1);
        assert!(is_muted(&mutes, ANA, "Ana_000", 48));
        set_mute(&mut mutes, ANA, "Ana_000", 48, false);
        assert!(mutes.is_empty());
    }

    #[test]
    fn mutes_and_cached_files_of_gone_buttons_are_dropped() {
        let mut mutes = Vec::new();
        set_mute(&mut mutes, ANA, "Ana_000", 47, true);
        set_mute(&mut mutes, ANA, "Ana_001", 5, true);
        set_mute(&mut mutes, KAI, "Kai_000", 1, true);
        // Ana replaced Ana_000 (new age) and still has Ana_001; Kai is away.
        let offers: Vec<Offer<'_>> = vec![(ANA, vec![("Ana_000", 80), ("Ana_001", 5)])];
        assert!(prune_mutes(&mut mutes, &offers));
        assert!(!is_muted(&mutes, ANA, "Ana_000", 47));
        assert!(is_muted(&mutes, ANA, "Ana_001", 5));
        assert!(is_muted(&mutes, KAI, "Kai_000", 1));
        assert!(!prune_mutes(&mut mutes, &offers));

        let names: Vec<String> = [
            friend_file(ANA, "Ana_000", 47),
            friend_file(ANA, "Ana_000", 80),
            friend_file(ANA, "Ana_001", 5),
            friend_file(KAI, "Kai_000", 1),
        ]
        .into_iter()
        .flatten()
        .chain(["readme.txt".to_string()])
        .collect();
        assert_eq!(
            stale_friend_files(&names, &offers),
            vec!["a1b2c3d4e5f60708-Ana_000-47.opus".to_string()]
        );
    }

    #[test]
    fn bites_from_friends_must_be_the_one_asked_for() {
        let bytes = aw_sound::encode(&pcm(), &meta("Ana_000", 47)).unwrap();
        let info = check_bite(&bytes, "Ana_000", 47, None, None).unwrap();
        assert!(check_bite(&bytes, "Ana_000", 47, Some(info.duration_ms), None).is_ok());
        assert!(check_bite(&bytes, "Ana_000", 48, None, None).is_err());
        assert!(check_bite(&bytes, "Ana_001", 47, None, None).is_err());
        assert!(check_bite(&bytes, "Ana_000", 47, Some(info.duration_ms + 20), None).is_err());
        assert!(check_bite(b"OggS not really", "Ana_000", 47, None, None).is_err());

        let mut c = card(&info, &bytes);
        // Another part of the same length is other bytes: the mark tells them apart. A
        // card that says no mark (0) is taken as it is.
        assert!(check_bite(&bytes, "Ana_000", 47, Some(info.duration_ms), Some(c.mark)).is_ok());
        assert!(check_bite(&bytes, "Ana_000", 47, Some(info.duration_ms), Some(c.mark ^ 1)).is_err());
        assert!(check_bite(&bytes, "Ana_000", 47, Some(info.duration_ms), Some(0)).is_ok());
        assert!(valid_card(&c));
        c.gain = 3.0;
        assert!(!valid_card(&c));
        c.gain = 1.0;
        c.name = "x".repeat(200);
        assert!(!valid_card(&c));
    }

    #[test]
    fn the_folder_is_the_board() {
        let dir = temp_dir("board");
        for (id, age) in [("Chris_001", 9), ("Chris_000", 47)] {
            let bytes = aw_sound::encode(&pcm(), &meta(id, age)).unwrap();
            write_file(&aw_sound::path_for(&dir, id), &bytes).unwrap();
        }
        // Not bites, or not named after the ID inside: skipped.
        std::fs::write(dir.join("Chris_002.opus"), b"nonsense").unwrap();
        let other = aw_sound::encode(&pcm(), &meta("Chris_005", 1)).unwrap();
        std::fs::write(dir.join("Chris_003.opus"), other).unwrap();

        let own = load_own(&dir);
        let ids: Vec<&str> = own.iter().map(|o| o.info.meta.id.as_str()).collect();
        assert_eq!(ids, ["Chris_000", "Chris_001"]);
        assert!(own.iter().all(|o| o.version > 0));
        assert!(!dir.join("Chris_000.part").exists());
        assert_eq!(find_own(&dir, "chris_001").unwrap().info.meta.age, 9);
        assert!(find_own(&dir, "Chris_004").is_err());
        assert!(find_own(&dir, "..\\Chris_001").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn samples_arrive_with_their_details() {
        let header = r#"{"name":"Airhorn","icon":"📯","gain":1.5}  "#.as_bytes();
        let mut body = (header.len() as u32).to_le_bytes().to_vec();
        body.extend_from_slice(header);
        for s in [0.5f32, -0.5, 0.25, -0.25] {
            body.extend_from_slice(&s.to_le_bytes());
        }
        let (upload, pcm, source) = parse_upload(&body).unwrap();
        assert_eq!(upload.name, "Airhorn");
        assert_eq!(upload.icon, "📯");
        assert_eq!(upload.replace, None);
        assert_eq!(upload.crop, None);
        assert_eq!(pcm, [0.5, -0.5, 0.25, -0.25]);
        assert!(source.is_empty());

        // With the sound it was cut from after the samples, and the part kept.
        {
        let header = r#"{"name":"Airhorn","icon":"📯","gain":1,"crop":{"startMs":500,"endMs":1700},"source":9} "#.as_bytes();
        let mut with_source = (header.len() as u32).to_le_bytes().to_vec();
        with_source.extend_from_slice(header);
        for s in [0.5f32, -0.5] {
            with_source.extend_from_slice(&s.to_le_bytes());
        }
        with_source.extend_from_slice(b"OggS\x00more");
        let (upload, pcm, source) = parse_upload(&with_source).unwrap();
        assert_eq!(upload.crop, Some(Crop { start_ms: 500, end_ms: 1700 }));
        assert_eq!(pcm, [0.5, -0.5]);
        assert_eq!(source, b"OggS\x00more");
        // A source that is no sound, or longer than the body, is refused.
        let at = with_source.len() - 9;
        with_source[at..at + 4].copy_from_slice(b"%PDF");
        assert!(parse_upload(&with_source).is_err());
        assert!(parse_upload(&with_source[..at + 4]).is_err());
        }

        // Half a stereo frame, a cut header, nothing at all.
        let mut odd = body.clone();
        odd.extend_from_slice(&1.0f32.to_le_bytes());
        assert!(parse_upload(&odd).is_err());
        assert!(parse_upload(&body[..10]).is_err());
        assert!(parse_upload(&[]).is_err());
        let mut long = body.clone();
        long[..4].copy_from_slice(&9999u32.to_le_bytes());
        assert!(parse_upload(&long).is_err());

        // More than 15 seconds of samples is refused before any of it is copied.
        let mut too_long = (header.len() as u32).to_le_bytes().to_vec();
        too_long.extend_from_slice(header);
        too_long.resize(too_long.len() + (MAX_UPLOAD_SAMPLES as usize + 1) * 8, 0);
        let error = parse_upload(&too_long).unwrap_err().to_string();
        assert!(error.contains("15 seconds"), "{error}");
        let mut just_fits = (header.len() as u32).to_le_bytes().to_vec();
        just_fits.extend_from_slice(header);
        just_fits.resize(just_fits.len() + MAX_UPLOAD_SAMPLES as usize * 8, 0);
        assert!(parse_upload(&just_fits).is_ok());
    }

    #[test]
    fn volumes_are_tidied() {
        assert_eq!(tidy_gain(1.234), 1.23);
        assert_eq!(tidy_gain(5.0), 2.0);
        assert_eq!(tidy_gain(-1.0), 0.0);
        assert_eq!(tidy_gain(f32::NAN), 1.0);
    }

    #[test]
    fn audio_files_are_told_from_others() {
        let wav = [b"RIFF".as_slice(), &[0; 4], b"WAVEfmt "].concat();
        assert_eq!(sniff_audio(&wav), Some("WAV"));
        assert_eq!(sniff_audio(b"ID3\x04\x00"), Some("MP3"));
        assert_eq!(sniff_audio(&[0xFF, 0xFB, 0x90, 0x00]), Some("MP3"));
        assert_eq!(sniff_audio(&[0xFF, 0xF1, 0x50, 0x80]), Some("AAC"));
        assert_eq!(sniff_audio(b"OggS\x00\x02"), Some("Ogg"));
        assert_eq!(sniff_audio(b"fLaC\x00"), Some("FLAC"));
        assert_eq!(sniff_audio(b"\x00\x00\x00\x20ftypM4A "), Some("M4A"));
        assert_eq!(sniff_audio(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(sniff_audio(b"%PDF-1.7"), None);
        assert_eq!(sniff_audio(&[0xFF, 0xD8, 0xFF, 0xE0]), None);
        assert_eq!(sniff_audio(&[]), None);

        let dir = temp_dir("import");
        let png = dir.join("picture.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nmore").unwrap();
        let error = format!("{:#}", read_audio(&png).unwrap_err());
        assert!(error.contains("picture.png is not a sound file"), "{error}");
        let ogg = dir.join("horn.ogg");
        std::fs::write(
            &ogg,
            aw_sound::encode(&pcm(), &meta("Chris_000", 1)).unwrap(),
        )
        .unwrap();
        assert!(read_audio(&ogg).is_ok());
        assert!(read_audio(&dir).is_err());
        assert!(read_audio(&dir.join("missing.mp3")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
